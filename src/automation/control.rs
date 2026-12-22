//! The running app's control channel (`local-image --control PORT`): one JSON request per line
//! (`{"id": ., "method": ., "params": .}`), one JSON reply per line
//! (`{"id": ., "ok": true, "result": .}` or `{"id": ., "ok": false, "error": .}`). It is the
//! protocol [`craft_mcp::remote::Remote`] speaks, so `local-image mcp --connect PORT` drives the
//! window through it and an agent sees the same commands the palette has.
//!
//! The listener is loopback only (`127.0.0.1`) and exists only while the app is started with
//! `--control`. Reaching the port is not enough to drive the window: every connection goes through
//! the suite's gate (`craft_mcp::control_auth::Gate`), and its first line must be
//! `{"id": ., "method": "auth", "params": {"token": .}}` with the run's token. A connection that
//! does not send it is answered `authentication required` (or `busy`, when the gate's places are
//! taken) and closed before any line it sent runs; at most [`craft_mcp::control_auth::AuthLimits`]
//! `max_authenticated` (8) connections are served at once. The token is the one given with
//! `--control-token`, else `LOCALIMAGE_CONTROL_TOKEN`, else a random one written for the real port
//! to `control-PORT.token` in the user's folder ([`Control::start`]). When no token can be set up
//! the channel does not open. What the commands may touch is confined by
//! `--automation-read-root`/`--automation-write-root` when they are given.
//!
//! Requests are answered by the window's own frame ([`Control::pump`]): the connection threads only
//! queue them, so the commands run with the app's state and the window stays responsive.

use std::ffi::OsString;
use std::io::{BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};

use craft_mcp::control_auth::{AcceptLoop, AuthLimits, ChannelName, Gate, GateEvent, ServerToken, Token};
use craft_mcp::jsonrpc::{read_line_capped, write_line};
use serde_json::{Value, json};

/// The control channel's name in the suite's scheme: it names the token folder (`.localimage`,
/// `localimage`) and the variable a chosen token may come from (`LOCALIMAGE_CONTROL_TOKEN`). The
/// binary is `local-image`, but a channel name has no hyphen; `localslides` and `localsheets` are
/// spelled the same way.
pub const CHANNEL: &str = "localimage";

/// [`CHANNEL`] as the suite's [`ChannelName`]. (Not `channel`: that is `mpsc::channel` here.)
pub fn channel_name() -> Result<ChannelName, String> {
    ChannelName::new(CHANNEL)
}

/// The variable a chosen token may come from: [`CHANNEL`]'s (`ChannelName::env_var`).
pub const TOKEN_VARIABLE: &str = "LOCALIMAGE_CONTROL_TOKEN";

/// Take `LOCALIMAGE_CONTROL_TOKEN` out of this process's environment and return it parsed: unset or
/// blank is `None`, anything else must be a token (the error names the variable, never its value).
///
/// The window calls it first thing in `main`, so the token never reaches a process the app starts
/// (the system's opener through `ShellExecuteW` or `xdg-open`, the updater's helper, the native
/// file picker): they inherit this process's environment.
///
/// # Safety
///
/// No other thread may read or write the environment while it runs (`std::env::remove_var`). On
/// Windows that always holds; elsewhere call it while the process is still single-threaded.
pub unsafe fn take_token_variable() -> Result<Option<Token>, String> {
    let raw = std::env::var_os(TOKEN_VARIABLE);
    if raw.is_some() {
        // SAFETY: the caller guarantees no other thread touches the environment now.
        unsafe { std::env::remove_var(TOKEN_VARIABLE) };
    }
    parse_token_variable(TOKEN_VARIABLE, raw)
}

/// The token a variable `var` holding `raw` names: `None` when unset or blank.
fn parse_token_variable(var: &str, raw: Option<OsString>) -> Result<Option<Token>, String> {
    let Some(raw) = raw else { return Ok(None) };
    let raw = raw.into_string().map_err(|_| format!("{var} is not valid text"))?;
    if raw.trim().is_empty() {
        return Ok(None);
    }
    Token::parse(&raw).map(Some).map_err(|e| format!("{var}: {e}"))
}

/// Longest accepted request line: parameters carry paths, not documents.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;
/// Most requests one frame runs: a client flooding the port must not freeze the window.
pub const MAX_PER_FRAME: usize = 64;

/// One request waiting for the window's frame.
pub struct Request {
    pub method: String,
    pub params: Value,
    pub reply: Sender<Result<Value, String>>,
}

/// The listening control channel of a running app.
///
/// It owns the run's [`ServerToken`] and the gate's [`AcceptLoop`]. The app keeps the `Control` in
/// its state, which the main thread drops when the window closes: the loop stops, the port closes
/// and the token file is removed. Nothing removes the file when the process is killed, when the
/// session ends under it or when it panics (the release build aborts on a panic): the file then
/// stays until the next run on the same port replaces it. The app has no `std::process::exit`
/// after the channel opens; one added later must drop the `Control` first.
pub struct Control {
    port: u16,
    requests: Receiver<Request>,
    // Field order is drop order: the loop stops before the token file goes.
    _accepting: AcceptLoop,
    token: ServerToken,
}

impl Control {
    /// Listen on `127.0.0.1:port` with the run's token: `chosen` (from `--control-token`, else
    /// `LOCALIMAGE_CONTROL_TOKEN`, which `main` took out of the environment), else a generated one
    /// written to the user's folder (`%USERPROFILE%\.localimage` on Windows,
    /// `$XDG_RUNTIME_DIR/localimage` or `~/.cache/localimage` elsewhere) for the real port. Fails
    /// when the port is taken, so a second app started with the same port does not silently steal
    /// the requests, and when no token can be set up: the channel never opens without one.
    pub fn start(port: u16, chosen: Option<Token>) -> Result<Self, String> {
        let name = channel_name()?;
        // `chosen` already carries the variable (taken out of the environment), so `establish`
        // finds it unset and goes on to the user's folder.
        Self::start_with(port, AuthLimits::default(), |listener| ServerToken::establish(&name, listener, chosen))
    }

    /// [`Control::start`] with the gate's `limits` and the token set up by `establish` on the bound
    /// listener (tests: short limits, and `TestTokenDir::establish` on a temporary folder, never the
    /// user's own).
    pub fn start_with(port: u16, limits: AuthLimits, establish: impl FnOnce(&TcpListener) -> std::io::Result<ServerToken>) -> Result<Self, String> {
        let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e} (choose another port)"))?;
        let port = listener.local_addr().map_err(|e| format!("control listener: {e}"))?.port();
        // The listener is dropped (the port closed) when this fails: no channel without a token.
        let token = establish(&listener)
            .map_err(|e| format!("cannot set up the control token for 127.0.0.1:{port}: {e} (the control channel stays closed)"))?;
        for stale in token.stale_files() {
            // A file an earlier run left, which a client may still read; never a token.
            eprintln!("local-image: {stale}");
        }
        let gate = Gate::with_limits(token.token().clone(), limits).on_event(report);
        let refusing = gate.clone();
        let (tx, requests) = channel();
        let accepting = gate
            .spawn(listener, move |reader, writer| serve_client(&refusing, reader, writer, &tx))
            .map_err(|e| format!("cannot start the control listener: {e}"))?;
        Ok(Self { port, requests, _accepting: accepting, token })
    }

    /// The file the generated token was written to; `None` for a token the user chose.
    pub fn token_file(&self) -> Option<&Path> {
        self.token.file()
    }

    /// The port the channel listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Answer the requests that arrived, in order, and return how many ran. Each is dispatched with
    /// the window's state; the client gets the result on its line.
    pub fn pump(&mut self, mut dispatch: impl FnMut(&str, &Value) -> Result<Value, String>) -> usize {
        let mut served = 0;
        while served < MAX_PER_FRAME {
            match self.requests.try_recv() {
                Ok(request) => {
                    let outcome = dispatch(&request.method, &request.params);
                    // The caller may have given up (its own timeout) and dropped the receiver:
                    // there is nobody left to tell, which is not this app's error.
                    let _ = request.reply.send(outcome);
                    served += 1;
                }
                Err(TryRecvError::Empty | TryRecvError::Disconnected) => break,
            }
        }
        served
    }
}

/// What the user needs to hear from the gate: the listener failing, or the machine out of threads.
/// Floods and handshakes are routine and not logged. Runs on the gate's threads: it never blocks
/// on anything but stderr and never panics (a failed write is dropped; the release build aborts on
/// a panic).
fn report(event: GateEvent) {
    let worth_saying = match &event {
        GateEvent::AcceptFailed { retry_in, .. } => !retry_in.is_zero(),
        GateEvent::NoThread { .. } => true,
        _ => false,
    };
    if worth_saying {
        let _ = writeln!(std::io::stderr(), "local-image: control: {event:?}");
    }
}

/// Answer one authenticated client: one request per line, one reply per line, until it hangs up
/// or stays idle past the gate's idle timeout (600 s; the read fails and the connection closes
/// without a word). `reader` may already hold a request sent in the same write as the token.
fn serve_client(gate: &Gate, mut reader: BufReader<TcpStream>, mut writer: TcpStream, tx: &Sender<Request>) {
    let mut line = Vec::new();
    loop {
        line.clear();
        match read_line_capped(&mut reader, &mut line, MAX_LINE_BYTES) {
            Ok(true) => {}
            _ => return,
        }
        if line.len() > MAX_LINE_BYTES {
            gate.refuse_and_close(&mut reader, &mut writer, "request line too long");
            return;
        }
        let request = match std::str::from_utf8(&line).map_err(|_| "the request is not UTF-8".to_string()).and_then(parse) {
            Ok(request) => request,
            Err(why) => {
                gate.refuse_and_close(&mut reader, &mut writer, &why);
                return;
            }
        };
        let (reply_tx, reply_rx) = channel();
        let queued = Request { method: request.method, params: request.params, reply: reply_tx };
        if tx.send(queued).is_err() {
            gate.refuse_and_close(&mut reader, &mut writer, "the app is closing");
            return;
        }
        let outcome = match reply_rx.recv() {
            Ok(outcome) => outcome,
            Err(_) => {
                gate.refuse_and_close(&mut reader, &mut writer, "the app closed the request");
                return;
            }
        };
        let body = match outcome {
            Ok(result) => json!({"id": request.id, "ok": true, "result": result}),
            Err(error) => json!({"id": request.id, "ok": false, "error": error}),
        };
        if write_line(&mut writer, &body.to_string()).is_err() {
            return;
        }
    }
}

struct Parsed {
    id: Value,
    method: String,
    params: Value,
}

/// One request line: `{"id": ., "method": ., "params": .}`. The id goes back untouched; without one
/// the client could not match the reply, so it is required.
fn parse(line: &str) -> Result<Parsed, String> {
    let value: Value = serde_json::from_str(line.trim()).map_err(|e| format!("bad request JSON: {e}"))?;
    let Value::Object(mut object) = value else { return Err("a request must be a JSON object".into()) };
    let id = object.remove("id").ok_or("missing `id`")?;
    if !(id.is_string() || id.is_number()) {
        return Err("`id` must be a string or a number".into());
    }
    let method = object.remove("method").and_then(|m| m.as_str().map(str::to_string)).ok_or("missing string `method`")?;
    let params = object.remove("params").unwrap_or(Value::Null);
    Ok(Parsed { id, method, params })
}

#[cfg(test)]
#[path = "control_tests.rs"]
mod tests;
