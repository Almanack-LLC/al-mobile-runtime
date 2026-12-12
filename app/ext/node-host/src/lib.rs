//! Starts the embedded Node.js (nodejs-mobile) once per process and hands TSX
//! the address and token of its local bridge. Design: docs/architecture.md
//! section 4.2.

use nsh_core::prelude::*;

#[cfg(target_os = "android")]
mod android;

#[native_module("node-host")]
fn native(registry: &mut Registry) {
    registry.module::<NodeHost>();
}

/// The embedded Node.js runtime.
#[module]
pub struct NodeHost;

#[module]
impl NodeHost {
    /// Starts Node (once per process) and resolves the JSON
    /// `{"port":…,"token":"…"}` of its local bridge. Later and concurrent
    /// calls get the same result; a failure before Node was started may be
    /// retried, one after it is permanent.
    pub async fn start() -> Result<String, String> {
        blocking(start_blocking).await.map_err(|e| format!("node-host: {e}"))?
    }
}

#[cfg(target_os = "android")]
fn start_blocking() -> Result<String, String> {
    android::start()
}

#[cfg(not(target_os = "android"))]
fn start_blocking() -> Result<String, String> {
    Err("node-host: the embedded Node runs on Android only".to_owned())
}
