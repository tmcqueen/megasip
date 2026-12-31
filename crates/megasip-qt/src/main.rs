//! MegaSIP: a voice-only softphone for Linux desktops and Windows,
//! built in Rust, inspired by MicroSIP.

// A release build on Windows is a GUI app: no console window behind it.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use megasip_qt::{
    accounticon, agents, appcpp, cli, config, db, engine, ipc, logging, mcp, media, SOURCE,
    START_ACCOUNT, START_DIAL, START_ERROR,
};

const HELP: &str = "MegaSIP - SIP softphone

Usage:
  megasip                       open a window with no account active
  megasip -a, --account <name>  open a window with that account active (its short name);
                                if another window already has it, that window comes to the front
                                and makes the call (with --source, for that call only)
  megasip --source <what>       send <what> instead of the microphone: a .wav, .ogg or .mp3 file,
                                milli (1004 Hz test tone), pink, white (noise) or tone:<hz>
  megasip --tls-ca <pem-path>   trust extra root CA certificate(s) from a PEM file for SIP over TLS
  megasip --tls-ca-only         trust only the custom TLS CA certificate(s) (exclude built-in roots)
  megasip --outbound            enable RFC 5626 SIP Outbound (auto-enables RFC 3327 Path)
  megasip --outbound-proxy <uri>
                                configure an RFC 5626 outbound proxy flow (repeat for dual/multi-flow;
                                implies --outbound)
  megasip --sip-instance <urn>  override the RFC 5626 +sip.instance URN (e.g. urn:uuid:...)
  megasip --path                advertise RFC 3327 Supported: path on REGISTER
                                (--outbound, --outbound-proxy, --sip-instance and --path
                                need -a, and apply only to that account)
  megasip --minimized           start in the system tray
  megasip <number|uri>          call a number, sip: / tel: / callto: link
  megasip --answer              answer the ringing call
  megasip --hangup              hang up all calls
  megasip --quit                quit every MegaSIP window
  megasip --cli -a <name>       no window: commands on stdin, events as JSON on stdout
  megasip --mcp                 an MCP server on stdin/stdout for an AI agent: it lists the open
                                MegaSIP windows (sessions) and joins them, then places calls, sends
                                DTMF, pulls call quality reports and changes settings (never
                                account passwords); emergency numbers refused
  megasip --mcp --session <id>  the same, joining that window's session (the id is under the
                                agent button at the top of the window); repeat it, or give
                                ids with commas, to join several windows at once
  megasip --mcp -a <name>       an MCP server for one account: the window that has it, else a
                                phone with no window
  megasip --mcp-allow <prefix>  with --mcp: only call numbers or URIs starting with <prefix>
                                (repeat for more)
  megasip --socket unix://<path>
                                with --mcp: serve MCP on a Unix socket that MegaSIP makes at
                                <path> (which must not exist yet) instead of stdin/stdout; one
                                agent per socket, and the file is deleted when the agent
                                disconnects or MegaSIP exits (not after a crash or kill -9).
                                Exits with code 2 if the path exists or can't be used.
                                Linux and other Unix only for now
  megasip --agents              print the instructions for AI agents
  megasip --debug               log at debug level to stdout (command line, hand-off, window)
  megasip -v, --version         print the version

Environment: MEGASIP_LOG=debug for SIP traces on stderr, MEGASIP_AUDIO_LOG=info for audio.";

/// `--session a,b`: the ids, without blanks.
fn split_ids(v: &str) -> Vec<String> {
    v.split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn fail(msg: &str) -> ! {
    eprintln!("megasip: {msg}");
    std::process::exit(2);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cli_mode = false;
    let mut mcp_mode = false;
    let mut mcp_allow: Vec<String> = Vec::new();
    let mut minimized = false;
    let mut account: Option<String> = None;
    let mut source: Option<String> = None;
    let mut tls_ca: Option<String> = None;
    let mut tls_ca_only = false;
    let mut outbound = false;
    let mut outbound_proxies: Vec<String> = Vec::new();
    let mut sip_instance: Option<String> = None;
    let mut path = false;
    let mut sessions: Vec<String> = Vec::new();
    let mut socket: Option<String> = None;
    let mut request: Option<String> = None;
    let mut debug = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .unwrap_or_else(|| fail(&format!("{flag} needs a value")))
        };
        match a.as_str() {
            "-h" | "--help" => {
                println!("{HELP}");
                return;
            }
            "-v" | "--version" => {
                println!("megasip {}", env!("CARGO_PKG_VERSION"));
                return;
            }
            "--agents" => {
                print!("{}", agents::INSTRUCTIONS);
                return;
            }
            "--cli" => cli_mode = true,
            "--mcp" => mcp_mode = true,
            "--mcp-allow" => mcp_allow.push(value("--mcp-allow")),
            "--debug" => debug = true,
            "--minimized" | "-m" => minimized = true,
            "-a" | "--account" => account = Some(value("--account")),
            "--source" => source = Some(value("--source")),
            "--tls-ca" => tls_ca = Some(value("--tls-ca")),
            "--tls-ca-only" => tls_ca_only = true,
            "--outbound" => outbound = true,
            "--outbound-proxy" => outbound_proxies.push(value("--outbound-proxy")),
            "--sip-instance" => sip_instance = Some(value("--sip-instance")),
            "--path" => path = true,
            "--session" => sessions.extend(split_ids(&value("--session"))),
            "--socket" => socket = Some(value("--socket")),
            s if s.starts_with("--socket=") => socket = Some(s["--socket=".len()..].to_string()),
            s if s.starts_with("--session=") => {
                sessions.extend(split_ids(&s["--session=".len()..]))
            }
            s if s.starts_with("--account=") => account = Some(s["--account=".len()..].to_string()),
            s if s.starts_with("--source=") => source = Some(s["--source=".len()..].to_string()),
            s if s.starts_with("--tls-ca=") => tls_ca = Some(s["--tls-ca=".len()..].to_string()),
            s if s.starts_with("--outbound-proxy=") => {
                outbound_proxies.push(s["--outbound-proxy=".len()..].to_string())
            }
            s if s.starts_with("--sip-instance=") => {
                sip_instance = Some(s["--sip-instance=".len()..].to_string())
            }
            "--answer" => request = Some("answer".into()),
            "--hangup" => request = Some("hangup".into()),
            "--quit" => request = Some("quit".into()),
            s if !s.starts_with('-') => request = Some(format!("dial {s}")),
            s => fail(&format!("unknown option {s} (see --help)")),
        }
    }
    if let Some(s) = &source {
        match media::source::Source::parse(s) {
            Ok(src) => {
                let _ = SOURCE.set(src);
            }
            Err(e) => fail(&e),
        }
    }
    if let Some(path) = &tls_ca {
        if let Err(e) = engine::transport::validate_tls_ca_file(std::path::Path::new(path)) {
            fail(&format!("--tls-ca {path}: {e}"));
        }
    }
    if tls_ca.is_some() || tls_ca_only {
        let _ = megasip_core::TLS_CLI.set(megasip_core::TlsCliOverrides {
            tls_ca: tls_ca.map(std::path::PathBuf::from),
            tls_ca_only,
        });
    }
    if outbound_proxies.iter().any(|p| p.trim().is_empty()) {
        fail("--outbound-proxy needs a non-empty proxy URI");
    }
    let sip_instance = sip_instance.map(|raw| {
        let norm = config::normalize_instance_id(&raw);
        if norm.is_empty() {
            fail("--sip-instance needs a non-empty URI (e.g. urn:uuid:...)");
        }
        norm
    });
    // These belong to the -a account, so are set once settings are loaded.
    let sip_flags = outbound || !outbound_proxies.is_empty() || sip_instance.is_some() || path;
    if sip_flags && account.is_none() {
        fail("--outbound, --outbound-proxy, --sip-instance and --path need -a <account>");
    }

    if mcp_mode && debug && socket.is_none() {
        fail("--debug logs to stdout, which --mcp uses; set MEGASIP_LOG=debug for logs on stderr");
    }
    if mcp_mode && cli_mode {
        fail("--mcp and --cli don't go together");
    }
    if !mcp_allow.is_empty() && !mcp_mode {
        fail("--mcp-allow needs --mcp");
    }
    if !sessions.is_empty() && !mcp_mode {
        fail("--session needs --mcp");
    }
    if socket.is_some() && !mcp_mode {
        fail("--socket needs --mcp");
    }
    // Parsed now, bound just before serving (so a bad path still exits with code 2 before
    // anything else starts).
    let endpoint = match &socket {
        None => mcp::transport::Endpoint::Stdio,
        Some(url) => mcp::transport::Endpoint::parse(url).unwrap_or_else(|e| fail(&e)),
    };
    if !sessions.is_empty() && account.is_some() {
        fail(
            "--session and -a don't go together: a session is a window, which has its own account",
        );
    }

    let mut settings = config::Settings::load();
    if let Some(name) = account.as_deref().filter(|_| sip_flags) {
        let id = settings
            .find_account(name)
            .unwrap_or_else(|| fail(&format!("no account named \"{name}\"")))
            .id
            .clone();
        let _ = megasip_core::SIP_CLI.set(megasip_core::SipCliOverrides {
            account: id.clone(),
            outbound: outbound || !outbound_proxies.is_empty(),
            outbound_proxies,
            sip_instance,
            path,
        });
        if let Some(a) = settings.accounts.iter_mut().find(|a| a.id == id) {
            if a.effective_outbound() && a.effective_instance_id().is_empty() {
                match config::Settings::persist_instance_id(&id) {
                    Ok(instance) => a.instance_id = instance,
                    Err(e) => eprintln!(
                        "megasip: couldn't save instanceId, it will change on restart: {e}"
                    ),
                }
            }
        }
    }
    if debug {
        logging::enable_debug_stdout();
        logging::init(&settings);
        tracing::debug!(
            "megasip {} pid {} args {args:?}",
            env!("CARGO_PKG_VERSION"),
            std::process::id()
        );
        tracing::debug!(
            "parsed: account={account:?} source={source:?} request={request:?} cli={cli_mode} minimized={minimized}"
        );
        tracing::debug!(
            "settings {}: accounts {:?}, default {:?}",
            config::Settings::path().display(),
            settings
                .accounts
                .iter()
                .map(|a| format!("{} (short {:?}, id {})", a.title(), a.short_name, a.id))
                .collect::<Vec<_>>(),
            settings.default_account
        );
        tracing::debug!(
            "XDG_RUNTIME_DIR={:?}; this process's socket would be {}",
            std::env::var("XDG_RUNTIME_DIR").ok(),
            ipc::path_for(std::process::id()).display()
        );
    }
    let db = db::open();
    match &db {
        Ok(_) => tracing::debug!("opened {}", db::path().display()),
        Err(e) => tracing::debug!("couldn't open {}: {e}", db::path().display()),
    }

    if cli_mode {
        logging::init(&settings);
        let name = account.unwrap_or_else(|| fail("--cli needs -a <account>"));
        let acc = settings
            .find_account(&name)
            .cloned()
            .unwrap_or_else(|| fail(&format!("no account named \"{name}\"")));
        if acc.effective_tls_ca_only(&settings) && acc.effective_tls_ca(&settings).is_none() {
            fail(
                "--tls-ca-only (or tlsCaOnly in settings) requires --tls-ca <pem-path> or tlsCa in settings",
            );
        }
        let mut c = db.unwrap_or_else(|e| fail(&format!("can't open the database: {e}")));
        match db::acquire(&mut c, &acc.id) {
            Ok(Ok(())) => {}
            Ok(Err(pid)) => fail(&format!("{} is already active (pid {pid})", acc.title())),
            Err(e) => fail(&format!("can't lock the account: {e}")),
        }
        logging::set_log_name(Some(&acc.short_name));
        cli::run(settings, acc.id, c);
        return;
    }

    if mcp_mode && account.is_none() {
        // The session hub: no window, no account; it joins the windows that are open.
        logging::init(&settings);
        drop(db);
        let bound = mcp::transport::bind(&endpoint).unwrap_or_else(|e| fail(&e));
        if !bound.is_stdio() {
            // SIGINT/SIGTERM: exit, which deletes the socket file (see transport::cleanup).
            let _ = ctrlc::set_handler(|| std::process::exit(0));
        }
        let policy = mcp::DialPolicy { allow: mcp_allow };
        match mcp::run_hub(policy, sessions, bound) {
            Ok(code) => std::process::exit(code),
            Err(e) => fail(&format!("can't start: {e}")),
        }
    }

    if mcp_mode {
        logging::init(&settings);
        let name = account.unwrap_or_else(|| fail("--mcp needs -a <account>"));
        let acc = settings
            .find_account(&name)
            .cloned()
            .unwrap_or_else(|| fail(&format!("no account named \"{name}\"")));
        let policy = mcp::DialPolicy { allow: mcp_allow };
        let bound = mcp::transport::bind(&endpoint).unwrap_or_else(|e| fail(&e));
        // A window has the account: talk to that window, so the agent drives what's on
        // screen (and Agent Training can be shown).
        let holder = db
            .as_ref()
            .ok()
            .and_then(|c| db::holder(c, &acc.id).ok().flatten())
            .filter(|pid| *pid != std::process::id());
        drop(db);
        if let Some(pid) = holder {
            if sip_flags {
                fail(&format!(
                    "{} is active in another MegaSIP (pid {pid}); quit it to use the SIP flags",
                    acc.title()
                ));
            }
            tracing::debug!("--mcp: pid {pid} has {}; bridging to it", acc.id);
            if !bound.is_stdio() {
                let _ = ctrlc::set_handler(|| std::process::exit(0));
            }
            match mcp::bridge(pid, &policy, bound) {
                Ok(()) => std::process::exit(0),
                Err(e) => fail(&format!(
                    "{} is active in another MegaSIP (pid {pid}), which didn't take this agent: {e}",
                    acc.title()
                )),
            }
        }
        logging::set_log_name(Some(&acc.short_name));
        // SIGTERM/SIGINT: hang up and un-register, as a window does.
        let _ = ctrlc::set_handler(|| {
            if !ipc::send_self("quit") {
                std::process::exit(0);
            }
            std::thread::sleep(std::time::Duration::from_secs(3));
            std::process::exit(0);
        });
        match mcp::run(acc.id.clone(), policy, bound) {
            Ok(code) => std::process::exit(code),
            Err(e) => fail(&format!("can't start: {e}")),
        }
    }

    // Hand the request to running windows where that's what it means.
    let me = std::process::id();
    let live: Vec<db::Instance> = match &db {
        Ok(c) => db::live(c)
            .unwrap_or_default()
            .into_iter()
            .filter(|i| i.pid != me)
            .collect(),
        Err(e) => {
            eprintln!("megasip: can't open the database ({e}); starting without the other windows");
            Vec::new()
        }
    };
    if live.is_empty() {
        tracing::debug!("no other MegaSIP is running (per megasip.db)");
    }
    for i in &live {
        tracing::debug!(
            "running: pid {} account {:?} socket {} (exists: {})",
            i.pid,
            i.account_id,
            ipc::path_for(i.pid).display(),
            ipc::path_for(i.pid).exists()
        );
    }
    let dial = request
        .as_deref()
        .and_then(|r| r.strip_prefix("dial "))
        .map(str::to_string);
    if matches!(request.as_deref(), Some("answer" | "hangup" | "quit")) {
        for i in &live {
            ipc::send_to(i.pid, request.as_deref().unwrap_or_default());
        }
        tracing::debug!("sent {request:?} to {} window(s); exiting", live.len());
        return;
    }
    if let Some(name) = &account {
        match settings.find_account(name) {
            None => {
                tracing::debug!("-a {name:?}: no account by that short name or name");
                let _ = START_ERROR.set(format!("No account named \"{name}\""));
            }
            Some(acc) => {
                tracing::debug!("-a {name:?} is account {} (id {})", acc.title(), acc.id);
                if let Some(holder) = live
                    .iter()
                    .find(|i| i.account_id.as_deref() == Some(acc.id.as_str()))
                {
                    if sip_flags {
                        fail(&format!(
                            "{} is active in another MegaSIP (pid {}); quit it to use the SIP flags",
                            acc.title(),
                            holder.pid
                        ));
                    }
                    // That window places the call (and switches to --source first).
                    let src = SOURCE.get().map(|s| s.arg());
                    let lines = ipc::handoff_lines(dial.as_deref(), src.as_deref());
                    tracing::debug!("pid {} has that account: handing it {lines:?}", holder.pid);
                    if !ipc::send_lines_to(holder.pid, &lines) {
                        fail(&format!(
                            "{} is active in another MegaSIP (pid {}) that isn't taking calls from the command line (a --cli session?)",
                            acc.title(),
                            holder.pid
                        ));
                    }
                    tracing::debug!("handed off to pid {}; exiting", holder.pid);
                    return;
                }
                tracing::debug!("no running window has it: opening a window with it");
                let _ = START_ACCOUNT.set(acc.id.clone());
            }
        }
    } else if source.is_none() {
        if let Some(d) = &dial {
            let target = live
                .iter()
                .find(|i| i.account_id.as_deref() == Some(settings.default_account.as_str()))
                .or_else(|| live.iter().find(|i| i.account_id.is_some()))
                .or_else(|| live.first());
            if let Some(t) = target {
                tracing::debug!("no -a: handing \"dial {d}\" to pid {}", t.pid);
                if ipc::send_to(t.pid, &format!("dial {d}")) {
                    return;
                }
            }
        } else if let Some(idle) = live.iter().find(|i| i.account_id.is_none()) {
            tracing::debug!("no -a: bringing idle window pid {} to the front", idle.pid);
            if ipc::send_to(idle.pid, "show") {
                return;
            }
        }
    } else {
        tracing::debug!("no -a but --source: opening a new window for it");
    }
    if let Some(d) = dial {
        tracing::debug!("this window will dial {d:?} once it is up");
        let _ = START_DIAL.set(d);
    }
    drop(db);

    logging::init(&settings);
    ipc::listen();
    // SIGTERM/SIGINT (logout, kill): hang up and un-register like MicroSIP does on exit.
    let _ = ctrlc::set_handler(|| {
        if !ipc::send_self("quit") {
            std::process::exit(0);
        }
        std::thread::sleep(std::time::Duration::from_secs(3));
        std::process::exit(0);
    });
    // A window opened with an account that has its own icon shows up as that account in
    // the taskbar from the start.
    let identity = accounticon::identity_for(
        START_ACCOUNT
            .get()
            .and_then(|id| settings.accounts.iter().find(|a| &a.id == id)),
    );
    tracing::debug!("app_id {} icon {:?}", identity.app_id, identity.icon);
    let code = appcpp::ffi::run_qt_app(
        &identity.app_id,
        &identity.icon_str(),
        minimized || settings.start_minimized,
    );
    ipc::cleanup();
    std::process::exit(code);
}
