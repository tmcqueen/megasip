//! Qt/QML frontend library for MegaSIP (shared between the `megasip` binary and
//! integration tests so `cxx-qt` generated C++ glue resolves its Rust bridge symbols).

pub mod appcpp;
pub mod bridge;

// The toolkit-independent modules live in `megasip-core`; re-exported here so this crate's
// code keeps addressing them as `crate::config`, `crate::engine` and so on.
pub use megasip_core::{
    accounticon, agents, cli, config, controller, db, debug, engine, ipc, logging, mcp, media,
    onnx, secrets, speech, store, update, SOURCE,
};

use std::sync::OnceLock;

/// The account this window activates at start (`-a`), as an account id.
pub static START_ACCOUNT: OnceLock<String> = OnceLock::new();
/// A number to dial once the window is up (and its account registered).
pub static START_DIAL: OnceLock<String> = OnceLock::new();
/// An error to show in the window once it is up.
pub static START_ERROR: OnceLock<String> = OnceLock::new();
