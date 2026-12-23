use serde::Serialize;
use std::sync::Arc;

/// Event names kept identical to the Electron IPC channels so the UI shim can
/// subscribe with the same identifiers.
pub mod names {
    pub const LOGS_CHANGED: &str = "logs:changed";
    pub const DOWNLOADS_CHANGED: &str = "downloads:changed";
    pub const PROCESS_STATE: &str = "instance-process-state";
    pub const INSTALL_PROGRESS: &str = "install-progress";
    pub const SAVES_PROGRESS: &str = "saves:progress";
    pub const INSTANCE_LOG: &str = "instance-log";
}

/// Receives notifications produced by the core (log batches, download queue
/// snapshots, process states ...). The Tauri layer forwards them to webviews.
pub trait EventSink: Send + Sync + 'static {
    fn emit_json(&self, event: &str, payload: serde_json::Value);
}

pub type SharedSink = Arc<dyn EventSink>;

pub fn emit<T: Serialize>(sink: &dyn EventSink, event: &str, payload: &T) {
    match serde_json::to_value(payload) {
        Ok(value) => sink.emit_json(event, value),
        Err(error) => log::warn!("failed to serialize event {event}: {error}"),
    }
}

/// A sink that drops everything; handy for tests and headless use.
pub struct NullSink;
impl EventSink for NullSink {
    fn emit_json(&self, _event: &str, _payload: serde_json::Value) {}
}
