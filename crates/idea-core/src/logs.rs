//! In-memory launcher log (port of `LogStore.ts` + `logging.ts`).

use crate::events::{emit, names, SharedSink};
use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub const LOG_LIMIT: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherLog {
    pub id: u64,
    pub timestamp: String,
    pub level: LogLevel,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    pub message: String,
}

static SECRET_RE: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r#"(?i)(Bearer\s+|(?:access_token|refresh_token|accessToken|refreshToken|x-api-key|minecraftAccessToken)["'\s:=]+)[^\s,"'}]+"#).unwrap()
});
static API_KEY_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"\$2[aby]\$\d{2}\$[./A-Za-z0-9]{53}").unwrap());

pub fn redact(message: &str) -> String {
    let message = SECRET_RE.replace_all(message, "${1}[已隱藏]");
    let message = API_KEY_RE.replace_all(&message, "[已隱藏 API key]");
    message.chars().take(16000).collect()
}

#[derive(Default)]
struct Inner {
    entries: std::collections::VecDeque<LauncherLog>,
    sequence: u64,
    pending: Vec<LauncherLog>,
    flush_scheduled: bool,
}

/// Thread-safe log store that batches change notifications every 100 ms.
#[derive(Clone)]
pub struct Logs {
    inner: Arc<Mutex<Inner>>,
    sink: SharedSink,
}

impl Logs {
    pub fn new(sink: SharedSink) -> Self {
        Self { inner: Arc::default(), sink }
    }

    pub fn append(
        &self,
        message: &str,
        source: &str,
        level: LogLevel,
        source_id: Option<&str>,
    ) -> LauncherLog {
        let mut inner = self.inner.lock().unwrap();
        inner.sequence += 1;
        let entry = LauncherLog {
            id: inner.sequence,
            timestamp: crate::util::now_iso(),
            level,
            source: source.to_string(),
            source_id: source_id.map(str::to_string),
            message: redact(message),
        };
        inner.entries.push_back(entry.clone());
        while inner.entries.len() > LOG_LIMIT {
            inner.entries.pop_front();
        }
        entry
    }

    /// Appends and schedules a batched `logs:changed` notification.
    pub fn write(&self, message: impl AsRef<str>, source: &str, level: LogLevel, source_id: Option<&str>) {
        let entry = self.append(message.as_ref(), source, level, source_id);
        match level {
            LogLevel::Error => log::error!("[{source}] {}", entry.message),
            LogLevel::Warn => log::warn!("[{source}] {}", entry.message),
            LogLevel::Info => log::info!("[{source}] {}", entry.message),
        }
        let schedule = {
            let mut inner = self.inner.lock().unwrap();
            inner.pending.push(entry);
            !std::mem::replace(&mut inner.flush_scheduled, true)
        };
        if schedule {
            let this = self.clone();
            let flush = move || {
                let batch = {
                    let mut inner = this.inner.lock().unwrap();
                    inner.flush_scheduled = false;
                    std::mem::take(&mut inner.pending)
                };
                emit(this.sink.as_ref(), names::LOGS_CHANGED, &batch);
            };
            match tokio::runtime::Handle::try_current() {
                Ok(handle) => {
                    handle.spawn(async move {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                        flush();
                    });
                }
                Err(_) => flush(),
            }
        }
    }

    pub fn info(&self, message: impl AsRef<str>, source: &str) {
        self.write(message, source, LogLevel::Info, None);
    }
    pub fn warn(&self, message: impl AsRef<str>, source: &str) {
        self.write(message, source, LogLevel::Warn, None);
    }
    pub fn error(&self, message: impl AsRef<str>, source: &str) {
        self.write(message, source, LogLevel::Error, None);
    }

    pub fn snapshot(&self) -> Vec<LauncherLog> {
        self.inner.lock().unwrap().entries.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::NullSink;

    #[test]
    fn redacts_tokens_and_limits_size() {
        let logs = Logs::new(Arc::new(NullSink));
        let entry = logs.append(
            "Bearer abc.def accessToken: xyz x-api-key=$2a$10$abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0",
            "t",
            LogLevel::Info,
            None,
        );
        assert!(!entry.message.contains("abc.def"));
        assert!(!entry.message.contains("xyz"));
        assert!(entry.message.contains("[已隱藏]"));
        for _ in 0..LOG_LIMIT + 5 {
            logs.append("x", "t", LogLevel::Info, None);
        }
        assert_eq!(logs.snapshot().len(), LOG_LIMIT);
    }
}
