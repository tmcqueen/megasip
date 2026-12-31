//! MegaSIP's toolkit-independent core: the SIP engine, media, settings, the account lock
//! table, IPC between windows, secrets, logging and the headless `--cli` mode. Frontends
//! (today the Qt app in `megasip-qt`) build on this crate.

pub mod accounticon;
pub mod agents;
pub mod cli;
pub mod config;
pub mod controller;
pub mod db;
pub mod debug;
pub mod engine;
pub mod ipc;
pub mod logging;
pub mod mcp;
pub mod media;
pub mod onnx;
pub mod secrets;
pub mod speech;
pub mod store;
pub mod update;

use std::path::PathBuf;
use std::sync::OnceLock;

/// `--source`: what to send instead of the microphone.
pub static SOURCE: OnceLock<media::source::Source> = OnceLock::new();

/// `--tls-ca` / `--tls-ca-only`: process-wide CLI TLS overrides, applied in memory without
/// mutating `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TlsCliOverrides {
    pub tls_ca: Option<PathBuf>,
    pub tls_ca_only: bool,
}

/// Process-wide CLI TLS overrides set at startup.
pub static TLS_CLI: OnceLock<TlsCliOverrides> = OnceLock::new();

/// `--outbound`, `--outbound-proxy`, `--sip-instance`, `--path`: process-wide CLI SIP
/// overrides applied in memory without mutating `settings.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SipCliOverrides {
    /// Id of the `-a` account they apply to; other accounts keep their own settings.
    pub account: String,
    pub outbound: bool,
    pub outbound_proxies: Vec<String>,
    pub sip_instance: Option<String>,
    pub path: bool,
}

/// Process-wide CLI SIP overrides set at startup.
pub static SIP_CLI: OnceLock<SipCliOverrides> = OnceLock::new();
