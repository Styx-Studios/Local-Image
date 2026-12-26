# AGENTS.md — LocalImage

100% local and offline image viewer, part of João's Local suite.
Pure Rust + egui, single-crate app. No account, no telemetry, no dependency on third-party servers.

## How work reaches `main` (common to every Local app)

This repository is one of the Local apps. The suite-wide rules live in the maintainer's private
`dev-notes` repository (`AGENTS.md`, `MEMORY.md`, `docs/git-protocol.md`, `docs/planos/padrao-craft.md`).
**If you are an agent and that repository is not on this machine, stop and ask the maintainer before
changing anything:** the rules below are the summary, not the whole.

- **Never in the main checkout.** Work in a worktree `<root>/worktree-claude/<repo>-<topic>` on a
  branch `claude/<topic>`, created from an up-to-date `origin/main`; push the branch. The main
  checkout stays clean on `main`. Nothing is committed directly to `main`.
- **Commits:** in Portuguese, one intent per commit, no `Co-Authored-By`. Everything published in the
  repository (README, ROADMAP, docs, code comments, this file) is in English.
- **Local gate before every push:** `cargo xtask ci` (format, clippy with `-D warnings` over the whole
  workspace, build, the layering gate, unit and kittest tests, the app's own checks, `cargo deny`,
  the `local-libs` mirror check). Never
  `cargo fmt --all`: it reformats the vendored code in `libs/`. Changed `packaging/`? The gate still
  runs: tests read the `.wxs`, `.desktop` and metainfo files.
- **Release only through `release.sh`** (`Styx-Studios-Crates/scripts/release.sh <app> <branch> <X.Y.Z>`
  in `dev-notes`): it merges the green branch, bumps the version, waits for CI on `main` and pushes
  the tag; GitHub Actions builds and publishes. Never create a tag or a release by hand. Changes that
  do not alter the binary (docs, this file, README, workflows, `deny.toml`) need no release: open a
  pull request from the `claude/<topic>` branch, wait for green CI and merge it; no version bump, no tag.
- **Delivery standard** for code and UI:
  - a clean-context review of each unit before the next one;
  - a test that fails without the change for every bug, and a test for every new function;
    `cargo test` never reads or writes the user's real settings, files or AI connections;
  - UI: a visual pass in light and dark, at the window's minimum width and at about 1100 px, using
    mouse **and** keyboard;
  - accessibility: every new or touched control has a name, the right role and works from the
    keyboard (visible focus, Tab order, Enter/Space, Esc), with an automatic kittest check on the
    AccessKit tree;
  - docs that the change made false (README, ROADMAP, this file) fixed in the same change.
- **Dependencies:** every added, removed or updated dependency needs the committed `Cargo.lock` and a
  line in the suite's dependency inventory (kept in a private repository of the organization). No git dependencies.
- **Shared code** (`craft-a11y`, `craft-desktop-theme`, `craft-i18n`, `craft-icons`, `craft-mcp`,
  `craft-palette`, `craft-platform`, `craft-update`, under `libs/craft-libs/crates/`): these are
  mirrors of `Styx-Studios/local-libs`. Change them at the source and sync; `scripts/check-mirror.sh`
  fails otherwise.
- **Secrets:** never read, copy or print keys, keystores, passphrases or `.env` files.

## Rules
- **No git sources:** no dependency may point to `git+` (CI checks it).
  Everything comes from crates.io (pinned by the lock).
- **Disk:** on the maintainer's workstation the `target/` policy of `dev-notes` (`MEMORY.md` §4) applies; elsewhere, `cargo clean` when done.

## Structure
- `src/` — single-crate app (`src/pickers.rs`: async native picker, modelled on local-pdf;
  also `src/i18n.rs`, `src/prefs.rs`, `src/theme.rs`, `src/shell.rs` and
  `i18n/locales/<code>/*.tsv`)
- `src/system.rs`: whatever reaches the person's computer (settings folder, updater, opening a page or a video, the
  folder dialog) is in `src/system/real.rs`, which the test program does not compile; the tests get
  `src/system/double.rs`. `src/system_tests.rs` refuses a way to the system anywhere else, and a test that starts a
  program, opens the real channel or makes a temporary folder outside `src/scratch.rs` (whose folders go with the
  test, also when it fails). A new way to the system goes into both files
- `src/main.rs`: the first statement of `main` is `let opengl = craft_platform::graphics::answer_opengl_probe();`, and
  nothing goes before it: to try the OpenGL driver, the app starts a copy of itself, and that copy runs whatever comes
  first. `main_answers_the_opengl_probe_first` refuses anything else there, and `tests/opengl_probe_copy.rs`
  (Windows) runs the program as that copy. The window opens through `craft_platform::graphics::Launch` (`opening()`),
  never `eframe::run_native`: backends, second start, translated message and a non-zero exit code when nothing opens,
  and `graphics.log` in the settings folder. `creator()` owns the settings, the file, the control channel and the
  roots: `Launch` runs it once at most, and drops it, with the channel and its token file, when no window opens
- Command line: `src/automation/launch.rs` (the window) and `src/automation/cli.rs` (`mcp`, `run`, `commands`, help).
  Arguments are `OsString`: a file name need not be text. What begins with `-` is an option until `--`; one the app
  does not have is exit code 2 and no window (a single `-` first looks for a file of that name in the current
  folder). An unknown option is told by `control_auth::option_name`, and a stray argument, a port, a token, `--params`
  or a root that begins with `-` without repeating it: it may be the control token. A folder that can't be a root, and
  the file or command id that `run` could not use, are repeated
- `config.json` is written by `prefs::Store`: only what changed in this window, over what the file has now, under
  `config.lock`, through `files::replace` (temporary file in the same folder and rename; the clean export uses it
  too; it tries again for a moment when another program holds the file). What this version doesn't know in the file
  (a field, a theme, a language) stays there until that choice is changed. A failed save is told once, stays pending
  and is tried by the next one
- Closing: the updater closes the app without asking, so its card is drawn by `update_step` with
  `show_if(ctx, !self.work_in_progress())`. Anything new that a close would cut goes into `work_in_progress`, with a
  test in `src/ui_tests/closing.rs`; today: an export being written (5 minutes at most), the folder dialog, a reply of
  the control channel (10 seconds at most). `on_session_end` (Windows signing out or shutting down) tries a failed
  save again and waits 2 seconds at most for an export; it opens no dialog and must not panic (release builds abort)
- Keyboard: under a modal (`top_modal_layer()`: the update card, the Settings) the app reads no key and `Ctrl+K` opens
  nothing. A new shortcut goes after that check and into `src/ui_tests/keys.rs`. The EXIF panel is not a modal: the
  shortcuts work with it open
- Suite shell = `src/shell.rs` + craft-icons + craft-palette + craft-desktop-theme
  (mirrors of local-libs)
- `icons/` — app icons (1024 PNG master)
- `assets/app-icon/hicolor/` — committed icon tree (generated by `packaging/icons.sh`)
- `packaging/windows/package.ps1` + `local-image.wxs` — per-machine MSI (WiX v5, Program
  Files\Local Image) and portable zip
- `packaging/linux/` — `package.sh` (AppImage + FHS tar + install.sh + deb/rpm),
  `local-image.desktop`, `local-image.metainfo.xml.in`, `nfpm.yaml`, `postinst.sh`
- `packaging/arch/PKGBUILD` — Arch package built from the release's FHS tarball

## Build
```
cargo build --locked                       # debug
cargo test --locked                        # tests
cargo xtask ci                             # the local gate: the same as CI (fmt, clippy, build, assets, layers, tests, cargo-deny,
                                           # local-libs mirrors)
cargo xtask assets                         # every image/icon/font file is attributed in assets/ATTRIBUTION.md; no Adobe assets
cargo xtask layers                         # the crate layering rule (xtask/src/layers.rs)
cargo xtask version set X.Y.Z              # bump (Cargo.toml + lock); release.sh runs it
cargo xtask check                          # checks the Cargo.toml version
```


## Agent-native (MCP)
Every app command is reachable by an agent. The server is `local-image mcp` (stdio), on top of the
suite's `craft-mcp` (`libs/craft-libs/crates/mcp`, source `local-libs` — mirror, do not edit), with
three tools: `command_list` (the catalogue: id, label, menu, `appOnly` and the parameter schema),
`command_run` (one id with `params`) and `command_batch` (steps in order, with `"$N.path"` pulling the
result of an earlier step). Without an MCP client: `local-image commands [--search TEXT]` prints the
catalogue and `local-image run --script job.json` runs the same steps. The catalogue is
`src/automation/catalogue.rs` — the palette commands plus `file.open` and `image.info`, which the app already
had outside it (the "Open with"/args path and the footer numbers). No new actions.

The commands are the same headless and in the window (`src/automation/session.rs`, one implementation
for both). What needs the window (viewport, dialogs, updater, quit) says `appOnly` and the
headless server refuses it, pointing to live mode.

Live mode: `local-image --control PORT` (1 to 65535) opens the JSON channel on `127.0.0.1` and
`local-image mcp --connect PORT` connects MCP to it (bare port = loopback; a host that is not loopback is
refused before connecting). The channel is authenticated with the suite's `craft_mcp::control_auth`
(`src/automation/control.rs`; the rules are the README of `libs/craft-libs/crates/mcp`):

- **Handshake.** The first line of every connection must be `{"id":…,"method":"auth","params":{"token":"…"}}`.
  A wrong or missing token, or no line within 10 s, is answered `authentication required` and closed before any
  line it sent runs. Two refusals say `busy` instead: a connection still waiting when the gate needs its place
  (16 waiting at once; the oldest gives way), and a ninth authenticated connection (8 are served at once).
- **The token.** `--control-token TOKEN` (at least 16 bytes of UTF-8), else `LOCALIMAGE_CONTROL_TOKEN`, else a
  random one written to `control-PORT.token` for the port the listener really has, in `%USERPROFILE%\.localimage`
  on Windows (the profile's ACL: the user, the administrators and `SYSTEM` can read it) or
  `$XDG_RUNTIME_DIR/localimage` / `~/.cache/localimage` elsewhere (0600 in a 0700 folder). The channel name is
  `localimage` (`control::CHANNEL`). When no token can be set up (an invalid variable, no user folder, a folder
  that is a link) the app does not start, as with a taken port; the reason goes to stderr.
- **The variable never reaches a child.** `main` takes `LOCALIMAGE_CONTROL_TOKEN` out of its own environment right
  after the OpenGL probe, in every mode (`var_os` and `remove_var`, before any thread exists), and hands the value
  over: to the window's channel (`ServerToken::establish_with_variable`) and to `mcp`
  (`reach_app_with_variable`). The system's opener (`ShellExecuteW`, `xdg-open`, which also gets `env_remove`),
  the updater's helper and the file picker never inherit it. An invalid value is an error only where the suite's
  lib says so: with `--control` and no `--control-token`, and in `mcp` when it looks for an app and no token flag was
  given (`--headless`, the root flags and the token flags never read it). On Linux the
  process's initial environment stays readable in `/proc/PID/environ` by the same user.
- **The file's life.** The `Control` (in `ImageApp`) owns the `ServerToken` and the gate's `AcceptLoop`; the main
  thread drops it when the window closes, which stops the channel and removes the file. Nothing removes it when
  the process is killed, the session ends under it, or a panic aborts the release build (`panic = "abort"`): the
  file then stays until the next run on the same port replaces it (or, with a chosen token, removes it).
  When no window opens, `Launch` drops what would have made the app, and the file goes too. Nothing calls
  `std::process::exit` after the channel opens; an exit path added there must drop the `Control` first.
- **Idle connections.** An authenticated connection that sends nothing for 600 s is closed by the app without a
  word; `Remote` (the `mcp` bridge) notices and reconnects, with the token, at its next call.
- **The client.** `mcp --connect PORT` sends `--control-token TOKEN`, else the token in `--control-token-file FILE`,
  else `LOCALIMAGE_CONTROL_TOKEN`, else the file the app generated for that port, so an agent of the same user
  needs no flag when the app's token was generated (a token chosen with the flag or the variable writes no file:
  the client then needs it too). The token flags need `--connect`. `mcp` without `--connect` drives the app at
  127.0.0.1:7979 only when this app's generated file for that port is there, sending only that file's token.
  Otherwise it runs headless, with the reason on stderr (`local-image: headless (…)`): no such file, nothing
  listening there, or something there that is not this app's channel. It is an error instead when the variable
  is not a token, the file cannot be read, or the app is busy (or takes the token and closes without a word).
  Every `mcp` error goes to stderr: stdout is the client's JSON-RPC channel. "start the app with
  `--control PORT`" is said only when nothing listens at a port given with `--connect`.
- **Gate events** (`on_event`) run on the gate's threads, the accepting one included: the callback only
  `try_send`s the two worth saying (a failing listener, no thread for a connection) to a bounded channel, and a
  `control-log` thread writes them, so a full stderr pipe never blocks the accept loop (nor the window's close,
  which waits for it). After the channel opens, every message uses `let _ = writeln!(stderr)`, never
  `eprintln!`, which panics on a failed write (an abort in the release build, leaving the token file).
- **Tests** never touch the real profile, variable or port 7979: `craft_mcp::control_auth::testing::TestTokenDir`
  (dev-dependency feature `testing`) for the server's token, the client's lookup, `mcp`'s decision
  (`TestTokenDir::reach_app`, with a free port as the default one) and the isolated child in
  `tests/agent_native.rs`, whose `binary()` is always isolated; the gate's limits are short in tests. The window's
  own binary is started with `--control` only on the two paths that end before the window (an invalid variable; a
  port the test holds, where the app stops before it looks at any token), each under a deadline that kills it if it
  goes on. A test never starts it with a file or an option it does not have: the parser is tested as a function. A
  channel that opens leads to the window, so the binary's
  open channel is left to the pass in a window.

`--automation-read-root DIR`/`--automation-write-root DIR` (repeatable,
`--flag=DIR`) confine the files the commands read and write; a kind without a root grants none
of that access and, with no flag at all, there is no confinement (the user's app). With an app running,
the flags go to the app (`local-image --control PORT --automation-read-root DIR …`). All three paths
have tests in `tests/agent_native.rs`. On Windows the binary is a GUI-subsystem binary: `commands`/`run` must
have their output redirected (`> out.json`) or come from an MCP client, which already pipes them; the same goes
for the control channel's messages on stderr (a token that cannot be set up is not shown in a window).

## Upstream and the `<root>/storytold` folder

Mentions of `storytold/*` in code, docs and attributions (NOTICE/ATTRIBUTION) are historical reference and
a license obligation — nothing is read from that folder in build, test or release.
