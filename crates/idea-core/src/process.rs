//! Tracks game processes started by the launcher (port of `ProcessManager.ts`).

use crate::launcher::{is_process_active, InstanceProcessState, ProcessStatus};
use anyhow::{anyhow, bail, Result};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use tokio::process::Child;
use tokio_util::sync::CancellationToken;

pub type StateCallback = Arc<dyn Fn(InstanceProcessState) + Send + Sync>;

struct Entry {
    state: InstanceProcessState,
    pid: Option<u32>,
    cancel: CancellationToken,
    generation: u64,
}

#[derive(Clone)]
pub struct ProcessManager {
    entries: Arc<Mutex<HashMap<String, Entry>>>,
    on_change: StateCallback,
    generation: Arc<std::sync::atomic::AtomicU64>,
}

/// Kills a process and its children. Only pids created by the launcher are passed here.
pub async fn kill_process_tree(pid: u32) -> Result<()> {
    #[cfg(windows)]
    {
        let mut command = tokio::process::Command::new("taskkill.exe");
        command.args(["/PID", &pid.to_string(), "/T", "/F"]);
        crate::util::hide_window(&mut command);
        let status = command.status().await?;
        if !status.success() {
            bail!("無法結束遊戲程序（taskkill {status}）");
        }
    }
    #[cfg(not(windows))]
    {
        let status = tokio::process::Command::new("kill")
            .args(["-KILL", "--", &format!("-{pid}")])
            .status()
            .await?;
        if !status.success() {
            bail!("無法結束遊戲程序");
        }
    }
    Ok(())
}

impl ProcessManager {
    pub fn new(on_change: StateCallback) -> Self {
        Self { entries: Arc::default(), on_change, generation: Arc::default() }
    }

    pub fn states(&self) -> Vec<InstanceProcessState> {
        self.entries.lock().unwrap().values().map(|e| e.state.clone()).collect()
    }

    pub fn is_active(&self, id: &str) -> bool {
        is_process_active(self.entries.lock().unwrap().get(id).map(|e| &e.state))
    }

    fn update(&self, id: &str, generation: u64, patch: impl FnOnce(&mut InstanceProcessState)) {
        let state = {
            let mut entries = self.entries.lock().unwrap();
            let Some(entry) = entries.get_mut(id) else { return };
            if entry.generation != generation {
                return;
            }
            patch(&mut entry.state);
            entry.state.clone()
        };
        (self.on_change)(state);
    }

    /// Runs `spawn` and tracks the resulting child until it exits.
    /// `server` is the server the game will join, reported in the state.
    pub async fn launch<F, Fut>(&self, id: &str, server: Option<String>, spawn: F) -> Result<()>
    where
        F: FnOnce(CancellationToken) -> Fut,
        Fut: Future<Output = Result<Child>>,
    {
        let generation = self.generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let cancel = CancellationToken::new();
        let state = {
            let mut entries = self.entries.lock().unwrap();
            if is_process_active(entries.get(id).map(|e| &e.state)) {
                bail!("此實例已在啟動或執行中");
            }
            let state = InstanceProcessState {
                instance_id: id.to_string(),
                status: ProcessStatus::Starting,
                pid: None,
                started_at: crate::util::now_iso(),
                exit_code: None,
                error: None,
                stopped: None,
                server,
            };
            entries.insert(
                id.to_string(),
                Entry { state: state.clone(), pid: None, cancel: cancel.clone(), generation },
            );
            state
        };
        (self.on_change)(state);

        let spawned = tokio::select! {
            result = spawn(cancel.clone()) => result,
            _ = cancel.cancelled() => Err(anyhow!("啟動已取消")),
        };
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                let aborted = cancel.is_cancelled();
                self.update(id, generation, |s| {
                    s.status = if aborted { ProcessStatus::Exited } else { ProcessStatus::Failed };
                    s.stopped = Some(aborted);
                    s.error = (!aborted).then(|| error.to_string());
                });
                return Err(error);
            }
        };
        let Some(pid) = child.id() else {
            self.update(id, generation, |s| {
                s.status = ProcessStatus::Failed;
                s.error = Some("無法建立遊戲程序".into());
            });
            bail!("無法建立遊戲程序");
        };
        if let Some(entry) = self.entries.lock().unwrap().get_mut(id) {
            if entry.generation == generation {
                entry.pid = Some(pid);
            }
        }
        let aborted = cancel.is_cancelled();
        self.update(id, generation, |s| {
            s.pid = Some(pid);
            s.status = if aborted { ProcessStatus::Stopping } else { ProcessStatus::Running };
        });
        if aborted {
            let _ = kill_process_tree(pid).await;
        }

        let this = self.clone();
        let id = id.to_string();
        tokio::spawn(async move {
            let status = child.wait().await;
            let stopped = cancel.is_cancelled();
            let code = status.as_ref().ok().and_then(|s| s.code());
            let success = status.as_ref().map(|s| s.success()).unwrap_or(false);
            this.update(&id, generation, |s| {
                if s.status == ProcessStatus::Failed {
                    return;
                }
                let failed = !stopped && !success;
                s.status = if failed { ProcessStatus::Failed } else { ProcessStatus::Exited };
                s.exit_code = Some(code);
                s.stopped = Some(stopped);
                s.error = failed.then(|| {
                    format!("遊戲意外結束（退出碼 {}）", code.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into()))
                });
            });
        });
        Ok(())
    }

    pub async fn stop(&self, id: &str) -> Result<()> {
        let (pid, cancel, generation, previous) = {
            let entries = self.entries.lock().unwrap();
            let entry = entries.get(id).filter(|e| is_process_active(Some(&e.state)));
            let Some(entry) = entry else { bail!("此實例沒有執行中的程序") };
            if entry.state.status == ProcessStatus::Stopping {
                return Ok(());
            }
            (entry.pid, entry.cancel.clone(), entry.generation, entry.state.status)
        };
        self.update(id, generation, |s| s.status = ProcessStatus::Stopping);
        cancel.cancel();
        let Some(pid) = pid else { return Ok(()) };
        if let Err(error) = kill_process_tree(pid).await {
            // Keep the process controllable after a failed kill.
            if let Some(entry) = self.entries.lock().unwrap().get_mut(id) {
                if entry.generation == generation {
                    entry.cancel = CancellationToken::new();
                }
            }
            self.update(id, generation, |s| {
                if is_process_active(Some(s)) {
                    s.status = previous;
                }
            });
            return Err(error);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (ProcessManager, Arc<Mutex<Vec<InstanceProcessState>>>) {
        let seen = Arc::new(Mutex::new(vec![]));
        let sink = seen.clone();
        (ProcessManager::new(Arc::new(move |s| sink.lock().unwrap().push(s))), seen)
    }

    #[tokio::test]
    async fn failed_spawn_marks_failed() {
        let (pm, seen) = manager();
        let err = pm.launch("a", None, |_| async { Err(anyhow!("no java")) }).await.unwrap_err();
        assert_eq!(err.to_string(), "no java");
        let last = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.status, ProcessStatus::Failed);
        assert!(!pm.is_active("a"));
    }

    #[tokio::test]
    async fn tracks_exit() {
        let (pm, seen) = manager();
        let program = if cfg!(windows) { ("cmd", vec!["/C", "exit 0"]) } else { ("sh", vec!["-c", "exit 0"]) };
        pm.launch("b", None, |_| async move { Ok(tokio::process::Command::new(program.0).args(program.1).spawn()?) })
            .await
            .unwrap();
        for _ in 0..100 {
            if !pm.is_active("b") {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let last = seen.lock().unwrap().last().cloned().unwrap();
        assert_eq!(last.status, ProcessStatus::Exited);
        assert!(pm.launch("b", None, |_| async { Err(anyhow!("x")) }).await.is_err());
    }

    #[tokio::test]
    async fn stop_without_process_fails() {
        let (pm, _) = manager();
        assert!(pm.stop("none").await.is_err());
    }
}
