//! Background download queue (port of `DownloadQueue.ts`).
//! Runs one job at a time; a job waiting for manual files releases the queue.

use super::security::SecurityFinding;
use super::types::{DownloadStatus, DownloadTask, RestrictedDownload, TaskKind};
use anyhow::{anyhow, bail, Result};
use futures::future::BoxFuture;
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Debug, thiserror::Error)]
#[error("等待手動下載檔案")]
pub struct AwaitingDownloadFiles;

/// Pauses a job until the user has looked at its security findings.
#[derive(Debug, thiserror::Error)]
#[error("等待確認安全檢查結果")]
pub struct AwaitingSecurityReview;

pub type WorkFn = Arc<dyn Fn(JobContext) -> BoxFuture<'static, Result<Option<String>>> + Send + Sync>;
pub type CleanupFn = Box<dyn FnOnce() -> BoxFuture<'static, Result<()>> + Send>;
pub type ChangedFn = Arc<dyn Fn(Vec<DownloadTask>) + Send + Sync>;

struct Entry {
    task: DownloadTask,
    cancel: CancellationToken,
    work: WorkFn,
    cleanup: Option<CleanupFn>,
}

#[derive(Clone)]
pub struct DownloadQueue {
    entries: Arc<Mutex<Vec<Entry>>>,
    running: Arc<Mutex<bool>>,
    changed: ChangedFn,
}

/// Handle given to running work.
#[derive(Clone)]
pub struct JobContext {
    pub id: String,
    pub cancel: CancellationToken,
    queue: DownloadQueue,
}

impl JobContext {
    pub fn check(&self) -> Result<()> {
        crate::util::check_cancel(&self.cancel)
    }
    pub fn update(&self, patch: impl FnOnce(&mut DownloadTask)) -> Result<()> {
        self.check()?;
        self.queue.update(&self.id, patch)
    }
    /// Marks the job as no longer cancelable (final commit phase).
    pub fn commit(&self) -> Result<()> {
        self.check()?;
        self.queue.update(&self.id, |t| t.cancelable = false)
    }
    pub fn require_files(&self, files: Vec<RestrictedDownload>) -> Result<()> {
        self.check()?;
        let missing = files.iter().filter(|f| !f.received).count();
        let total = files.len();
        self.queue.update(&self.id, |t| t.restricted_files = files)?;
        if missing > 0 {
            self.queue.update(&self.id, |t| {
                t.message = format!("共 {total} 個檔案需由 CurseForge 下載，尚缺 {missing} 個")
            })?;
            return Err(AwaitingDownloadFiles.into());
        }
        Ok(())
    }
    pub fn require_review(&self, findings: Vec<SecurityFinding>) -> Result<()> {
        self.check()?;
        let files: std::collections::HashSet<&String> = findings.iter().map(|f| &f.path).collect();
        let message = format!("安全檢查發現 {} 個可疑檔案，尚未安裝，請確認是否繼續", files.len());
        self.queue.update(&self.id, |t| {
            t.message = message;
            t.current_file = None;
            t.security_findings = findings;
        })?;
        Err(AwaitingSecurityReview.into())
    }
}

impl DownloadQueue {
    pub fn new(changed: ChangedFn) -> Self {
        Self { entries: Arc::default(), running: Arc::default(), changed }
    }

    pub fn snapshot(&self) -> Vec<DownloadTask> {
        self.entries.lock().unwrap().iter().map(|e| e.task.clone()).collect()
    }

    pub fn get(&self, id: &str) -> Result<DownloadTask> {
        self.entries
            .lock()
            .unwrap()
            .iter()
            .find(|e| e.task.id == id)
            .map(|e| e.task.clone())
            .ok_or_else(|| anyhow!("找不到下載項目"))
    }

    fn publish(&self) {
        (self.changed)(self.snapshot());
    }

    pub fn enqueue(&self, name: &str, kind: TaskKind, work: WorkFn, cleanup: Option<CleanupFn>) -> Result<String> {
        let id = uuid::Uuid::new_v4().to_string();
        {
            let mut entries = self.entries.lock().unwrap();
            if entries.len() >= 100 {
                match entries.iter().position(|e| e.task.status.is_terminal()) {
                    Some(index) => {
                        entries.remove(index);
                    }
                    None => bail!("下載佇列已滿，請等待目前項目完成"),
                }
            }
            let now = crate::util::now_ms();
            entries.push(Entry {
                task: DownloadTask {
                    id: id.clone(),
                    name: name.to_string(),
                    kind,
                    status: DownloadStatus::Queued,
                    message: "已加入下載佇列".into(),
                    percent: 0.0,
                    completed_files: 0,
                    total_files: 0,
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    current_file: None,
                    created_at: now,
                    updated_at: now,
                    instance_id: None,
                    directory: None,
                    restricted_files: vec![],
                    security_findings: vec![],
                    cancelable: true,
                },
                cancel: CancellationToken::new(),
                work,
                cleanup,
            });
        }
        self.publish();
        self.spawn_drain();
        Ok(id)
    }

    pub fn update(&self, id: &str, patch: impl FnOnce(&mut DownloadTask)) -> Result<()> {
        {
            let mut entries = self.entries.lock().unwrap();
            let entry = entries.iter_mut().find(|e| e.task.id == id).ok_or_else(|| anyhow!("找不到下載項目"))?;
            let created = entry.task.created_at;
            patch(&mut entry.task);
            entry.task.id = id.to_string();
            entry.task.created_at = created;
            entry.task.updated_at = crate::util::now_ms();
            entry.task.percent = entry.task.percent.clamp(0.0, 100.0);
        }
        self.publish();
        Ok(())
    }

    /// Continues a job whose security findings the user accepted.
    pub fn accept_review(&self, id: &str) -> Result<()> {
        let task = self.get(id)?;
        if task.status != DownloadStatus::Waiting || task.security_findings.is_empty() {
            bail!("此項目目前不需要確認");
        }
        self.update(id, |t| {
            t.security_findings.clear();
            t.status = DownloadStatus::Queued;
            t.message = "已確認，等待接續安裝".into();
        })?;
        self.spawn_drain();
        Ok(())
    }

    pub fn resume(&self, id: &str) -> Result<()> {
        if self.get(id)?.status != DownloadStatus::Waiting {
            bail!("此項目目前不在等待檔案");
        }
        self.update(id, |t| {
            t.status = DownloadStatus::Queued;
            t.message = "本機檔案已就緒，等待接續安裝".into();
        })?;
        self.spawn_drain();
        Ok(())
    }

    fn take_cleanup(&self, id: &str) -> Option<CleanupFn> {
        self.entries.lock().unwrap().iter_mut().find(|e| e.task.id == id).and_then(|e| e.cleanup.take())
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        let (status, cancelable, token) = {
            let entries = self.entries.lock().unwrap();
            let entry = entries.iter().find(|e| e.task.id == id).ok_or_else(|| anyhow!("找不到下載項目"))?;
            (entry.task.status, entry.task.cancelable, entry.cancel.clone())
        };
        if status.is_terminal() {
            return Ok(());
        }
        if !cancelable {
            bail!("正在完成檔案提交，請稍候");
        }
        let idle = matches!(status, DownloadStatus::Queued | DownloadStatus::Waiting);
        token.cancel();
        self.update(id, |t| {
            t.status = DownloadStatus::Canceling;
            t.message = "正在停止下載並清理檔案…".into();
            t.cancelable = false;
        })?;
        if idle {
            let cleanup = self.take_cleanup(id);
            let result = match cleanup {
                Some(c) => c().await,
                None => Ok(()),
            };
            match result {
                Ok(()) => self.update(id, |t| {
                    t.status = DownloadStatus::Canceled;
                    t.message = "已取消下載".into();
                    t.current_file = None;
                    t.directory = None;
                })?,
                Err(e) => self.update(id, |t| {
                    t.status = DownloadStatus::Failed;
                    t.message = format!("已停止下載，但清理失敗：{e}");
                })?,
            }
        }
        Ok(())
    }

    fn spawn_drain(&self) {
        let this = self.clone();
        tokio::spawn(async move { this.drain().await });
    }

    async fn drain(&self) {
        {
            let mut running = self.running.lock().unwrap();
            if *running {
                return;
            }
            *running = true;
        }
        loop {
            let next = {
                let entries = self.entries.lock().unwrap();
                entries
                    .iter()
                    .find(|e| e.task.status == DownloadStatus::Queued)
                    .map(|e| (e.task.id.clone(), e.cancel.clone(), e.work.clone(), e.task.instance_id.clone()))
            };
            let Some((id, cancel, work, previous_instance)) = next else { break };
            let ctx = JobContext { id: id.clone(), cancel: cancel.clone(), queue: self.clone() };
            let _ = self.update(&id, |t| {
                t.status = DownloadStatus::Preparing;
                t.message = "檢查版本與必要依賴…".into();
            });
            let result = work(ctx).await;
            let canceled = cancel.is_cancelled();
            let paused = !canceled && matches!(&result, Err(e) if e.is::<AwaitingDownloadFiles>() || e.is::<AwaitingSecurityReview>());
            if paused {
                let _ = self.update(&id, |t| t.status = DownloadStatus::Waiting);
                continue;
            }
            let _ = self.update(&id, |t| t.cancelable = false);
            let cleanup = self.take_cleanup(&id);
            let cleaned = match cleanup {
                Some(c) => c().await,
                None => Ok(()),
            };
            let _ = self.update(&id, |t| {
                t.cancelable = false;
                t.directory = None;
                t.current_file = None;
                if let Err(e) = &cleaned {
                    t.status = DownloadStatus::Failed;
                    t.message = format!("工作已停止，但暫存檔清理失敗：{e}");
                    return;
                }
                if canceled {
                    t.status = DownloadStatus::Canceled;
                    t.message = "已取消下載".into();
                    return;
                }
                match &result {
                    Ok(instance) => {
                        t.status = DownloadStatus::Complete;
                        t.message = "安裝完成".into();
                        t.percent = 100.0;
                        t.instance_id = instance.clone().or(previous_instance.clone());
                    }
                    Err(e) => {
                        t.status = DownloadStatus::Failed;
                        t.message = format!("{e:#}");
                    }
                }
            });
        }
        *self.running.lock().unwrap() = false;
        // A job may have been queued between the last check and the flag reset.
        if self.entries.lock().unwrap().iter().any(|e| e.task.status == DownloadStatus::Queued) {
            self.spawn_drain();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    fn queue() -> DownloadQueue {
        DownloadQueue::new(Arc::new(|_| {}))
    }

    async fn wait_for(q: &DownloadQueue, id: &str, status: DownloadStatus) -> DownloadTask {
        for _ in 0..200 {
            let task = q.get(id).unwrap();
            if task.status == status {
                return task;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("timeout waiting for {status:?}: {:?}", q.get(id).unwrap());
    }

    #[tokio::test]
    async fn completes_and_cleans_up() {
        let q = queue();
        let cleaned = Arc::new(Mutex::new(false));
        let flag = cleaned.clone();
        let id = q
            .enqueue(
                "a",
                TaskKind::Mod,
                Arc::new(|ctx: JobContext| async move {
                    ctx.update(|t| t.percent = 50.0)?;
                    Ok(Some("inst".into()))
                }
                .boxed()),
                Some(Box::new(move || async move {
                    *flag.lock().unwrap() = true;
                    Ok(())
                }
                .boxed())),
            )
            .unwrap();
        let task = wait_for(&q, &id, DownloadStatus::Complete).await;
        assert_eq!(task.instance_id.as_deref(), Some("inst"));
        assert_eq!(task.percent, 100.0);
        assert!(*cleaned.lock().unwrap());
    }

    #[tokio::test]
    async fn waits_for_files_and_resumes() {
        let q = queue();
        let attempts = Arc::new(Mutex::new(0));
        let counter = attempts.clone();
        let id = q
            .enqueue(
                "b",
                TaskKind::Modpack,
                Arc::new(move |ctx: JobContext| {
                    let counter = counter.clone();
                    async move {
                        let n = {
                            let mut c = counter.lock().unwrap();
                            *c += 1;
                            *c
                        };
                        ctx.require_files(vec![RestrictedDownload {
                            project_id: 1,
                            file_id: 2,
                            project_name: "p".into(),
                            file_name: "f.jar".into(),
                            version: "v".into(),
                            url: "https://www.curseforge.com/x/download/2".into(),
                            received: n > 1,
                        }])?;
                        Ok(None)
                    }
                    .boxed()
                }),
                None,
            )
            .unwrap();
        let task = wait_for(&q, &id, DownloadStatus::Waiting).await;
        assert_eq!(task.restricted_files.len(), 1);
        q.resume(&id).unwrap();
        wait_for(&q, &id, DownloadStatus::Complete).await;
        assert_eq!(*attempts.lock().unwrap(), 2);
    }

    #[tokio::test]
    async fn waits_for_security_review() {
        let q = queue();
        let id = {
            let accepted = Arc::new(Mutex::new(false));
            q.enqueue(
                "s",
                TaskKind::Modpack,
                Arc::new(move |ctx: JobContext| {
                    let accepted = accepted.clone();
                    async move {
                        if !std::mem::replace(&mut *accepted.lock().unwrap(), true) {
                            ctx.require_review(vec![SecurityFinding {
                                path: "mods/a.jar".into(),
                                severity: super::super::security::Severity::Known,
                                reason: "x".into(),
                                location: None,
                                sha256: "h".into(),
                            }])?;
                        }
                        Ok(None)
                    }
                    .boxed()
                }),
                None,
            )
            .unwrap()
        };
        let task = wait_for(&q, &id, DownloadStatus::Waiting).await;
        assert_eq!(task.security_findings.len(), 1);
        q.accept_review(&id).unwrap();
        let task = wait_for(&q, &id, DownloadStatus::Complete).await;
        assert!(task.security_findings.is_empty());
        assert!(q.accept_review(&id).is_err());
    }

    #[tokio::test]
    async fn cancels_running_job() {
        let q = queue();
        let id = q
            .enqueue(
                "c",
                TaskKind::Mod,
                Arc::new(|ctx: JobContext| async move {
                    ctx.cancel.cancelled().await;
                    Err(crate::util::Canceled("x".into()).into())
                }
                .boxed()),
                None,
            )
            .unwrap();
        wait_for(&q, &id, DownloadStatus::Preparing).await;
        q.cancel(&id).await.unwrap();
        wait_for(&q, &id, DownloadStatus::Canceled).await;
    }

    #[tokio::test]
    async fn reports_failures() {
        let q = queue();
        let id = q
            .enqueue("d", TaskKind::Mod, Arc::new(|_| async { Err(anyhow!("壞掉了")) }.boxed()), None)
            .unwrap();
        let task = wait_for(&q, &id, DownloadStatus::Failed).await;
        assert_eq!(task.message, "壞掉了");
    }
}
