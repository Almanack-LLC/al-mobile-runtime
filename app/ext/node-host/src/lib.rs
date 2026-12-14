//! Starts the embedded Node.js (nodejs-mobile) once per process and bridges
//! TSX to its app-private Unix domain socket. Spec: openspec/specs/node-host/.

use nsh_core::prelude::*;

#[cfg(target_os = "android")]
mod android;

#[native_module("node-host")]
fn native(registry: &mut Registry) {
    registry.module::<NodeHost>();
}

/// The embedded Node.js runtime and its Unix-socket local bridge.
#[module]
pub struct NodeHost;

#[module]
impl NodeHost {
    /// Starts Node (once per process) and resolves the JSON `{"socket":"…"}`
    /// of its local bridge. The per-launch token stays inside Rust.
    pub async fn start() -> Result<String, String> {
        blocking(start_blocking).await.map_err(|e| format!("node-host: {e}"))?
    }

    /// Connects to Node's Unix domain socket and completes the token handshake,
    /// replacing any previous connection.
    pub async fn connect() -> Result<(), String> {
        blocking(connect_blocking).await.map_err(|e| format!("node-host: {e}"))?
    }

    /// Reads the next NDJSON line from Node, or `null` on EOF/disconnect.
    pub async fn read() -> Result<Option<String>, String> {
        blocking(read_blocking).await.map_err(|e| format!("node-host: {e}"))?
    }

    /// Sends one NDJSON line (<= 64 KiB, no embedded newlines) to Node.
    pub async fn write(line: String) -> Result<(), String> {
        blocking(move || write_blocking(line)).await.map_err(|e| format!("node-host: {e}"))?
    }

    /// Closes the active Unix socket connection, if any.
    pub async fn close() -> Result<(), String> {
        blocking(close_blocking).await.map_err(|e| format!("node-host: {e}"))?
    }
}

#[cfg(target_os = "android")]
fn start_blocking() -> Result<String, String> {
    android::start()
}

#[cfg(target_os = "android")]
fn connect_blocking() -> Result<(), String> {
    android::connect()
}

#[cfg(target_os = "android")]
fn read_blocking() -> Result<Option<String>, String> {
    android::read()
}

#[cfg(target_os = "android")]
fn write_blocking(line: String) -> Result<(), String> {
    android::write(line)
}

#[cfg(target_os = "android")]
fn close_blocking() -> Result<(), String> {
    android::close()
}

#[cfg(not(target_os = "android"))]
fn start_blocking() -> Result<String, String> {
    Err("node-host: the embedded Node runs on Android only".to_owned())
}

#[cfg(not(target_os = "android"))]
fn connect_blocking() -> Result<(), String> {
    Err("node-host: the embedded Node runs on Android only".to_owned())
}

#[cfg(not(target_os = "android"))]
fn read_blocking() -> Result<Option<String>, String> {
    Err("node-host: the embedded Node runs on Android only".to_owned())
}

#[cfg(not(target_os = "android"))]
fn write_blocking(_line: String) -> Result<(), String> {
    Err("node-host: the embedded Node runs on Android only".to_owned())
}

#[cfg(not(target_os = "android"))]
fn close_blocking() -> Result<(), String> {
    Ok(())
}
