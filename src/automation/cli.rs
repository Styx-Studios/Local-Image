//! The command line of Local Image: `mcp` (the MCP server on stdio), `run` (a script of commands,
//! headless), `commands` (the catalogue) and the usage. Anything else is the window, as always.
//!
//! The plumbing is the suite's `craft-mcp`: the server, the script steps with `"$N"` references and
//! the `--automation-read-root`/`--automation-write-root` flags. The commands are Local Image's
//! ([`super::catalogue`]), so the CLI, the MCP server and the palette reach the same ids.

use std::ffi::OsString;
use std::io::Write;
use std::path::Path;

use craft_mcp::automation::RootFlags;
use craft_mcp::control_auth::{ChannelName, ClientTokenFlags, ConnectError};
use craft_mcp::remote::{Target, reach_app_with_variable};
use serde_json::{Value, json};

use super::catalogue;
use super::control::channel_name;
use super::mcp::{Automation, Backend};
use super::session::Session;

/// How the command line is used.
pub const USAGE: &str = "\
local-image — Local Image from the command line

USAGE:
  local-image [FILE…]                          open the window (files go to the viewer, as `Abrir com`)
  local-image --control PORT [--control-token TOKEN] [--automation-read-root DIR]... [--automation-write-root DIR]...
                                               open the window with a loopback control channel on PORT
                                               (127.0.0.1, 1 to 65535), for `mcp --connect PORT`. Every
                                               connection must send the channel's token first: TOKEN
                                               (at least 16 bytes; LOCALIMAGE_CONTROL_TOKEN also sets it
                                               and, unlike an argument, does not show in the process
                                               list), else a random one the app writes to
                                               control-PORT.token in %USERPROFILE%\\.localimage on
                                               Windows (readable by you, the administrators and SYSTEM),
                                               else in $XDG_RUNTIME_DIR/localimage or ~/.cache/localimage
                                               (yours only). The app removes the file when it closes;
                                               after a crash or a kill it stays until the next run on
                                               that port replaces it. Without a token the channel does
                                               not open.
  local-image mcp [--connect PORT|HOST:PORT [--control-token TOKEN | --control-token-file FILE] | --headless]
                  [--automation-read-root DIR]... [--automation-write-root DIR]...
                                               run the MCP server on stdio. --connect takes PORT
                                               (loopback) or HOST:PORT; a host that isn't loopback is
                                               refused, and the app there must answer. Its token is
                                               TOKEN, else the one in FILE, else
                                               LOCALIMAGE_CONTROL_TOKEN, else the file the app
                                               generated for that port (the same user on this machine
                                               needs no flag). The token flags need --connect.
                                               Without --connect: the app at 127.0.0.1:7979 when its
                                               generated file for that port is there (only that file's
                                               token is sent; never the flags or the variable).
                                               Otherwise a headless session, with the reason on
                                               stderr: no such file, nothing listening there, or
                                               something there that is not this app's channel. It is
                                               an error instead when LOCALIMAGE_CONTROL_TOKEN is not a
                                               token, the file cannot be read, or the app is busy
                                               (or takes the token and closes without a word).
                                               Errors go to stderr; stdout carries only JSON-RPC.
                                               The root flags confine the files the commands
                                               read and write (a kind left out grants none of its
                                               access) and imply a headless session: a running app
                                               enforces its own.
  local-image run [--in FILE] [--cmd ID [--params JSON] | --script FILE|-]...
                                               headless batch: open FILE (or its folder), run the
                                               commands in order and print one JSON result per step.
                                               --script (or --commands) reads a JSON array of
                                               {\"command\": ID, \"params\": {…}} objects, or one per
                                               line; a parameter that is exactly \"$N.path\" takes
                                               that value from step N's result.
  local-image commands [--search TEXT]         print the command catalogue as JSON; --search keeps
                                               the ids, labels or menus containing TEXT.
  local-image --help | --version

Every command the palette has is reachable by id here and through MCP: see `local-image commands`.
";

/// Run the command line when `args` ask for it; `None` means the window (the default).
/// `token_variable` is the value of `LOCALIMAGE_CONTROL_TOKEN`, which `main` took out of the
/// environment (`mcp --connect` sends it).
pub fn run(args: &[String], token_variable: Option<OsString>) -> Option<i32> {
    if args.first().map(String::as_str) == Some("mcp") {
        // `mcp`'s stdout is its client's JSON-RPC channel: its errors go to stderr, as its other
        // messages do.
        return Some(match mcp(&args[1..], token_variable) {
            Ok(()) => 0,
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "local-image: {e}");
                1
            }
        });
    }
    let outcome = match args.first().map(String::as_str) {
        Some("run") => batch(&args[1..]),
        Some("commands") => commands(&args[1..]),
        Some("-h" | "--help" | "help") => help(),
        Some("-V" | "--version") => {
            let mut out = output();
            let _ = writeln!(out, "local-image {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        _ => return None,
    };
    Some(match outcome {
        Ok(()) => 0,
        Err(e) => {
            let mut out = output();
            let _ = writeln!(out, "local-image: {e}");
            1
        }
    })
}

fn help() -> Result<(), String> {
    let mut out = output();
    let _ = write!(out, "{USAGE}");
    Ok(())
}

/// `mcp [--connect … [--control-token …|--control-token-file …] | --headless] [roots…]`: the
/// MCP server on stdio.
fn mcp(args: &[String], token_variable: Option<OsString>) -> Result<(), String> {
    let chosen = backend(args, |name, connect, tokens| reach_app_with_variable(name, connect, tokens, token_variable))?;
    let mut out = std::io::stderr();
    if let Some(why) = &chosen.headless_because {
        let _ = writeln!(out, "local-image: headless ({why})");
    }
    let _ = writeln!(out, "local-image: MCP server on stdio ({})", chosen.backend.describe());
    let mut server = craft_mcp::Server::new(Automation::new(chosen.backend));
    server.serve(std::io::stdin().lock(), std::io::stdout().lock()).map_err(|e| e.to_string())
}

/// Where `mcp`'s calls go.
struct Chosen {
    backend: Box<dyn Backend>,
    /// Why there is no app to drive, when `mcp` went headless on its own (not for `--headless`).
    headless_because: Option<String>,
}

/// `mcp`'s backend from its arguments, the app reached through `reach` (the suite's
/// [`reach_app_with_variable`]; tests give the same decision over a temporary folder and a free port).
fn backend(
    args: &[String],
    reach: impl FnOnce(&ChannelName, Option<&str>, ClientTokenFlags) -> Result<Target, ConnectError>,
) -> Result<Chosen, String> {
    let (tokens, args) = ClientTokenFlags::take(args.to_vec())?;
    let (flags, rest) = RootFlags::take(&args)?;
    let mut connect: Option<String> = None;
    let mut headless = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--connect" => connect = Some(it.next().ok_or("--connect needs an address")?.clone()),
            other if other.starts_with("--connect=") => connect = Some(other.trim_start_matches("--connect=").to_string()),
            "--headless" => headless = true,
            other => return Err(format!("unknown mcp option `{other}`")),
        }
    }
    let roots = flags.roots()?;
    if headless && connect.is_some() {
        return Err("use either --connect or --headless".into());
    }
    if roots.is_some() && connect.is_some() {
        return Err("--automation-read-root and --automation-write-root confine the headless server; a running app enforces its own roots: start it with `local-image --control PORT --automation-read-root DIR`".into());
    }
    if headless || roots.is_some() {
        tokens.refuse_if_chosen("a headless session has no control channel")?;
        return Ok(Chosen { backend: Box::new(Session::new(roots)), headless_because: None });
    }
    match reach(&channel_name()?, connect.as_deref(), tokens) {
        Ok(Target::App(remote)) => Ok(Chosen { backend: Box::new(remote), headless_because: None }),
        Ok(Target::Headless { why }) => Ok(Chosen { backend: Box::new(Session::new(None)), headless_because: Some(why) }),
        Err(e) if e.nobody_listening() => Err(format!("{e} (start the app with `local-image --control PORT`)")),
        Err(e) => Err(e.to_string()),
    }
}

/// `run [--in FILE] [--cmd ID [--params JSON] | --script FILE|-]…`: a headless script of commands.
fn batch(args: &[String]) -> Result<(), String> {
    let (flags, rest) = RootFlags::take(args)?;
    let mut session = Session::new(flags.roots()?);
    let mut input: Option<String> = None;
    let mut steps: Vec<(String, Value)> = vec![];
    // The step of the `--cmd` just given, which the next `--params` fills.
    let mut params_for: Option<usize> = None;
    let mut stdin_read = false;
    let mut it = rest.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--in" | "-i" => input = Some(it.next().cloned().ok_or("--in needs a file")?),
            "--cmd" | "-c" => {
                steps.push((it.next().cloned().ok_or("--cmd needs a command id")?, json!({})));
                params_for = Some(steps.len() - 1);
            }
            "--params" | "-p" => {
                let raw = it.next().cloned().ok_or("--params needs JSON")?;
                let params: Value = serde_json::from_str(&raw).map_err(|e| format!("--params {raw}: {e}"))?;
                if !params.is_object() {
                    return Err(format!("--params must be a JSON object, got {raw}"));
                }
                match params_for.and_then(|i| steps.get_mut(i)) {
                    Some((_, slot)) => *slot = params,
                    None => return Err("--params must follow a --cmd".into()),
                }
            }
            "--script" | "--commands" => {
                let flag = arg.clone();
                let source = it.next().cloned().ok_or(format!("{flag} needs a file, or - for standard input"))?;
                if source == "-" && std::mem::replace(&mut stdin_read, true) {
                    return Err(format!("{flag} - is given twice: standard input is read once"));
                }
                let text = craft_mcp::script::read_source(&source, craft_mcp::script::MAX_SOURCE_BYTES).map_err(|e| format!("{flag} {e}"))?;
                let parsed = craft_mcp::script::parse_commands(&format!("{flag} {source}"), &text, steps.len())?;
                steps.extend(parsed.into_iter().map(|c| (c.id, c.params)));
                params_for = None;
            }
            other => return Err(format!("unknown run option `{other}`")),
        }
    }
    let mut out = output();
    let mut printed = |value: &Value| {
        let _ = writeln!(out, "{value}");
    };
    if let Some(path) = &input {
        let opened = if Path::new(path).is_dir() {
            session.call("command.execute", &json!({"command": "file.open_folder", "params": {"path": path}}))
        } else {
            session.call("command.execute", &json!({"command": "file.open", "params": {"path": path}}))
        }
        .map_err(|e| format!("open {path}: {e}"))?;
        printed(&json!({"step": "open", "path": path, "result": opened}));
    }
    let mut results: Vec<Value> = vec![];
    for (n, (id, params)) in steps.into_iter().enumerate() {
        let params = craft_mcp::script::resolve(&params, &results).map_err(|e| format!("step {n} ({id}): {e}"))?;
        let result = session.call("command.execute", &json!({"command": id, "params": params})).map_err(|e| format!("step {n} ({id}): {e}"))?;
        printed(&json!({"step": "cmd", "command": id, "result": result}));
        results.push(result);
    }
    Ok(())
}

/// `commands [--search TEXT]`: the catalogue as JSON.
fn commands(args: &[String]) -> Result<(), String> {
    let mut search: Option<String> = None;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--search" => search = Some(it.next().cloned().ok_or("--search needs text")?),
            other => return Err(format!("unknown commands option `{other}`")),
        }
    }
    let list = Value::Array(catalogue::search(search.as_deref(), false));
    let mut out = output();
    let _ = writeln!(out, "{}", serde_json::to_string_pretty(&list).unwrap_or_default());
    Ok(())
}

/// Where the command line writes: standard output when it was given to us (a pipe, a file, the
/// MCP client), else the console the shell that started us owns — the Windows build is a GUI
/// binary, which would otherwise write nowhere.
#[cfg(windows)]
fn output() -> Box<dyn Write> {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleOutputCP};
    // SAFETY: console calls of this process only; a failed attach leaves the Rust stdout.
    let inherited = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) }.is_ok();
    if !inherited {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            let _ = SetConsoleOutputCP(65001);
        }
    }
    if !inherited && let Ok(file) = std::fs::OpenOptions::new().write(true).open("CONOUT$") {
        return Box::new(file);
    }
    Box::new(std::io::stdout())
}

#[cfg(not(windows))]
fn output() -> Box<dyn Write> {
    Box::new(std::io::stdout())
}

#[cfg(test)]
#[path = "cli_tests.rs"]
mod tests;
