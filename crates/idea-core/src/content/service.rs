//! Content service: background jobs, CurseForge installs and modpack imports
//! (port of `ContentService.ts`). File dialogs and the restricted-download
//! browser live in the UI layer and call the methods below with paths.

use super::curseforge::CurseForgeClient;
use super::installer::*;
use super::pack::{inspect_pack_archive, safe_relative_path, PackPlan};
use super::queue::{AwaitingSecurityReview, DownloadQueue, JobContext, WorkFn};
use super::security::{scan_directory, scan_pack_overrides, summarize, FileScan, PackSecurity};
use super::settings::{DownloadSettings, DownloadSettingsStore};
use super::types::*;
use crate::events::{emit, names, SharedSink};
use crate::instances::{CreateInstancePayload, InstanceService};
use crate::launcher::{Loader, SettingKey};
use crate::logs::{LogLevel, Logs};
use anyhow::{anyhow, bail, Result};
use futures::future::BoxFuture;
use futures::FutureExt;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct WorkState {
    icon: Option<String>,
    root: PathBuf,
    concurrency: usize,
    cancel: Option<CancellationToken>,
    directory: Option<PathBuf>,
    manual: HashMap<u64, PathBuf>,
    cached: HashMap<u64, PathBuf>,
    received: HashMap<u64, u64>,
    files: Option<Vec<InstallFile>>,
    archive: Option<PathBuf>,
    plan: Option<PackPlan>,
    /// SHA-256 of files whose findings the user already accepted.
    accepted: HashSet<String>,
    /// The staging folder is complete and its findings were shown.
    reviewed: bool,
    base_bytes: u64,
    base_files: u64,
}

type State = Arc<Mutex<WorkState>>;
type RunFn = Arc<dyn Fn(State, JobContext) -> BoxFuture<'static, Result<Option<String>>> + Send + Sync>;

struct Preview {
    path: PathBuf,
    directory: PathBuf,
    plan: PackPlan,
    flagged: HashSet<String>,
    /// CurseForge details that are already known.
    files: Option<Vec<InstallFile>>,
    created: Instant,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallContentPayload {
    pub project_id: u64,
    pub file_id: u64,
    pub instance_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub kind: Option<ContentKind>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuePackPayload {
    pub project_id: u64,
    pub file_id: u64,
    pub name: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueueInstancePayload {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub loader: Option<Loader>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportInstanceRequest {
    pub launcher: crate::import::ImportLauncher,
    pub source_path: String,
    pub name: String,
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportInstancesPayload {
    pub instances: Vec<ImportInstanceRequest>,
    /// Groups to create (with their collapsed state) before importing.
    #[serde(default)]
    pub groups: Vec<crate::groups::InstanceGroup>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TaskRef {
    pub task_id: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SelectResult {
    pub matched: usize,
    pub rejected: Vec<String>,
}

/// Called when a task ends so the UI can close its restricted-download window.
pub type FinishHook = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Clone)]
pub struct ContentService {
    pub client: CurseForgeClient,
    pub settings: Arc<DownloadSettingsStore>,
    pub queue: DownloadQueue,
    instances: InstanceService,
    states: Arc<Mutex<HashMap<String, State>>>,
    previews: Arc<Mutex<HashMap<String, Preview>>>,
    logs: Logs,
    finish_hook: Arc<Mutex<Option<FinishHook>>>,
}

/// Exports of packs with many own files can pass 700 MB.
const MAX_PACK_SIZE: u64 = 2 * 1024 * 1024 * 1024;
const PREVIEW_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

impl ContentService {
    pub fn new(client: CurseForgeClient, instances: InstanceService, sink: SharedSink, logs: Logs) -> Self {
        let paths = instances.paths.clone();
        let states: Arc<Mutex<HashMap<String, State>>> = Arc::default();
        let finish_hook: Arc<Mutex<Option<FinishHook>>> = Arc::default();
        let messages: Arc<Mutex<HashMap<String, String>>> = Arc::default();
        let queue = {
            let (states, finish_hook, logs) = (states.clone(), finish_hook.clone(), logs.clone());
            DownloadQueue::new(Arc::new(move |tasks: Vec<DownloadTask>| {
                {
                    let mut seen = messages.lock().unwrap();
                    for task in &tasks {
                        let value = format!("{:?}:{}", task.status, task.message);
                        if seen.get(&task.id) != Some(&value) {
                            seen.insert(task.id.clone(), value);
                            let level = if task.status == DownloadStatus::Failed { LogLevel::Error } else { LogLevel::Info };
                            logs.write(&task.message, &format!("下載 · {}", task.name), level, Some(&task.id));
                        }
                    }
                }
                if let Some(hook) = finish_hook.lock().unwrap().clone() {
                    for task in &tasks {
                        if task.status.is_terminal() || task.status == DownloadStatus::Canceling {
                            hook(&task.id);
                        }
                    }
                }
                {
                    let ids: std::collections::HashSet<&String> = tasks.iter().map(|t| &t.id).collect();
                    states.lock().unwrap().retain(|id, _| ids.contains(id));
                }
                emit(sink.as_ref(), names::DOWNLOADS_CHANGED, &tasks);
            }))
        };
        Self {
            client,
            settings: Arc::new(DownloadSettingsStore::new(paths.download_settings(), paths.default_downloads().to_path_buf())),
            queue,
            instances,
            states,
            previews: Arc::default(),
            logs,
            finish_hook,
        }
    }

    pub fn set_finish_hook(&self, hook: FinishHook) {
        *self.finish_hook.lock().unwrap() = Some(hook);
    }

    // ----------------------------------------------------------- helpers --

    async fn allocate(state: &State, ctx: &JobContext) -> Result<PathBuf> {
        let (existing, root) = {
            let s = state.lock().unwrap();
            (s.directory.clone(), s.root.clone())
        };
        let directory = match existing {
            Some(d) => d,
            None => {
                tokio::fs::create_dir_all(&root).await?;
                let dir = root.join(format!("IdeaLauncher-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
                tokio::fs::create_dir(&dir).await?;
                state.lock().unwrap().directory = Some(dir.clone());
                dir
            }
        };
        let display = directory.to_string_lossy().into_owned();
        ctx.update(|t| t.directory = Some(display))?;
        Ok(directory)
    }

    fn require_files(state: &State, ctx: &JobContext) -> Result<()> {
        let list = {
            let s = state.lock().unwrap();
            restricted_downloads(s.files.as_deref().unwrap_or_default(), &s.manual)?
        };
        ctx.require_files(list)
    }

    async fn fetch_artifact(
        &self,
        state: &State,
        item: &InstallFile,
        mut progress: impl FnMut(u64) + Send,
    ) -> Result<Vec<u8>> {
        let (local, directory, cancel) = {
            let s = state.lock().unwrap();
            (
                s.cached.get(&item.file.id).or_else(|| s.manual.get(&item.file.id)).cloned(),
                s.directory.clone(),
                s.cancel.clone(),
            )
        };
        if let Some(path) = local {
            let data = tokio::fs::read(&path).await?;
            verify_curse_file(item, &data)?;
            progress(data.len() as u64);
            return Ok(data);
        }
        let data = fetch_curse_file(&self.client, item, |r, _| progress(r), cancel.as_ref()).await?;
        if let Some(token) = &cancel {
            crate::util::check_cancel(token)?;
        }
        let name = safe_relative_path(&item.file.file_name)?;
        if name.contains('/') {
            bail!("下載檔名不正確");
        }
        let directory = directory.ok_or_else(|| anyhow!("下載資料夾尚未建立"))?;
        let path = directory.join("files").join(item.file.id.to_string()).join(name);
        tokio::fs::create_dir_all(path.parent().unwrap()).await?;
        tokio::fs::write(&path, &data).await?;
        state.lock().unwrap().cached.insert(item.file.id, path);
        Ok(data)
    }

    fn byte_reporter(state: &State, ctx: &JobContext) -> BytesFn {
        let last = Arc::new(Mutex::new(None::<Instant>));
        let (state, ctx) = (state.clone(), ctx.clone());
        Arc::new(move |received, total, current, completed, total_files| {
            {
                let mut last = last.lock().unwrap();
                if last.map_or(false, |l| l.elapsed().as_millis() < 120) && received < total {
                    return;
                }
                *last = Some(Instant::now());
            }
            let (base_bytes, base_files) = {
                let s = state.lock().unwrap();
                (s.base_bytes, s.base_files)
            };
            let bytes = base_bytes + received;
            let all = base_bytes + total;
            let _ = ctx.update(|t| {
                t.status = DownloadStatus::Downloading;
                t.message = "正在下載內容…".into();
                t.current_file = Some(current.clone()).filter(|c| !c.is_empty());
                t.downloaded_bytes = bytes;
                t.total_bytes = all;
                t.completed_files = base_files + completed as u64;
                t.total_files = base_files + total_files as u64;
                t.percent = if all > 0 { (bytes as f64 / all as f64 * 89.0).min(89.0) } else { 0.0 };
            });
        })
    }

    async fn resolve_pack_files(&self, plan: &PackPlan) -> Result<Vec<InstallFile>> {
        let mut files = vec![];
        for chunk in plan.curse_files.chunks(5) {
            let batch = futures::future::try_join_all(chunk.iter().map(|r| async move {
                let (project, file) =
                    tokio::try_join!(self.client.project(r.project_id), self.client.file(r.project_id, r.file_id))?;
                if project.kind == ContentKind::Modpack {
                    bail!("模組包不可包含另一個模組包");
                }
                Ok(InstallFile { project, file })
            }))
            .await?;
            files.extend(batch);
        }
        Ok(files)
    }

    async fn run_pack(&self, state: State, ctx: JobContext, name: String) -> Result<Option<String>> {
        let directory = Self::allocate(&state, &ctx).await?;
        let archive = state.lock().unwrap().archive.clone().ok_or_else(|| anyhow!("找不到模組包檔案"))?;
        let existing_plan = state.lock().unwrap().plan.clone();
        let plan = match existing_plan {
            Some(p) => p,
            None => {
                let a = archive.clone();
                let p = tokio::task::spawn_blocking(move || inspect_pack_archive(&a)).await??;
                state.lock().unwrap().plan = Some(p.clone());
                p
            }
        };
        let existing_files = state.lock().unwrap().files.clone();
        let files = match existing_files {
            Some(f) => f,
            None => {
                let f = self.resolve_pack_files(&plan).await?;
                state.lock().unwrap().files = Some(f.clone());
                f
            }
        };
        let content_bytes: u64 = files.iter().map(|i| i.file.file_length).sum::<u64>()
            + plan.remote_files.iter().map(|f| f.file_size).sum::<u64>();
        let (base_bytes, base_files, concurrency, icon) = {
            let s = state.lock().unwrap();
            (s.base_bytes, s.base_files, s.concurrency, s.icon.clone())
        };
        let total_files = base_files + files.len() as u64 + plan.remote_files.len() as u64;
        ctx.update(|t| {
            t.total_bytes = base_bytes + content_bytes;
            t.total_files = total_files;
        })?;
        Self::require_files(&state, &ctx)?;
        let staging = directory.join(".pack-staging");
        let result: Result<Option<String>> = async {
            let this = self.clone();
            let fetch_state = state.clone();
            let fetch: FetchFile = Arc::new(move |item, mut progress| {
                let this = this.clone();
                let state = fetch_state.clone();
                async move { this.fetch_artifact(&state, &item, move |r| progress(r)).await }.boxed()
            });
            let reviewed = state.lock().unwrap().reviewed;
            if !reviewed {
                populate_pack(
                    &archive,
                    &plan,
                    &staging,
                    PopulateOptions {
                        concurrency,
                        cancel: ctx.cancel.clone(),
                        curse_files: files.clone(),
                        on_bytes: Self::byte_reporter(&state, &ctx),
                        fetch_file: fetch,
                    },
                )
                .await?;
                self.review_staging(&state, &ctx, &staging).await?;
            }
            ctx.update(|t| {
                t.status = DownloadStatus::Installing;
                t.message = "安裝 Minecraft 與指定載入器…".into();
                t.percent = 90.0;
                t.current_file = None;
                t.completed_files = total_files;
                t.downloaded_bytes = base_bytes + content_bytes;
            })?;
            let commit_ctx = ctx.clone();
            let staging_copy = staging.clone();
            let plan_icon = plan.icon.clone();
            let progress_ctx = ctx.clone();
            let record = self
                .instances
                .create(
                    CreateInstancePayload {
                        name: name.clone(),
                        version: plan.minecraft_version.clone(),
                        loader: Some(plan.loader),
                        loader_version: plan.loader_version.clone(),
                    },
                    ctx.cancel.clone(),
                    concurrency,
                    Some(Box::new(move |mut instance| {
                        async move {
                            commit_ctx.commit()?;
                            commit_ctx.update(|t| {
                                t.message = "套用模組包檔案…".into();
                                t.percent = 99.0;
                            })?;
                            let target = PathBuf::from(&instance.game_path);
                            let source = staging_copy.clone();
                            tokio::task::spawn_blocking(move || crate::util::copy_dir_all(&source, &target)).await??;
                            instance.icon = icon
                                .or(plan_icon)
                                .or_else(|| crate::images::local_instance_icon(&staging_copy));
                            Ok(instance)
                        }
                        .boxed()
                    })),
                    Some(Arc::new(move |percent| {
                        let _ = progress_ctx.update(|t| {
                            t.status = DownloadStatus::Installing;
                            t.percent = (90.0 + percent * 0.09).min(99.0);
                        });
                    })),
                )
                .await?;
            Ok(Some(record.id))
        }
        .await;
        // While the user decides, the checked files stay exactly as they are.
        if !matches!(&result, Err(e) if e.is::<AwaitingSecurityReview>()) {
            let _ = tokio::fs::remove_dir_all(&staging).await;
        }
        result
    }

    /// Checks everything about to be installed and pauses the job when
    /// something looks like malware.
    async fn review_staging(&self, state: &State, ctx: &JobContext, staging: &Path) -> Result<()> {
        ctx.update(|t| {
            t.message = "檢查檔案安全性…".into();
            t.current_file = None;
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let (root, flag) = (staging.to_path_buf(), stop.clone());
        let work = tokio::task::spawn_blocking(move || scan_directory(&root, &flag));
        tokio::pin!(work);
        let scans: Vec<FileScan> = tokio::select! {
            scans = &mut work => scans??,
            _ = ctx.cancel.cancelled() => {
                stop.store(true, Ordering::Relaxed);
                // Wait for the readers so that the folder can be deleted.
                let _ = work.await;
                return ctx.check();
            }
        };
        for scan in scans.iter().filter(|s| s.incomplete) {
            self.logs.write(&format!("安全檢查無法完整讀取：{}", scan.path), "安全檢查", LogLevel::Warn, Some(&ctx.id));
        }
        let accepted = state.lock().unwrap().accepted.clone();
        let findings: Vec<_> =
            scans.into_iter().flat_map(|s| s.findings).filter(|f| !accepted.contains(&f.sha256)).collect();
        if findings.is_empty() {
            return Ok(());
        }
        for f in &findings {
            self.logs.write(&format!("{}：{}", f.path, f.reason), "安全檢查", LogLevel::Warn, Some(&ctx.id));
        }
        state.lock().unwrap().reviewed = true;
        ctx.require_review(findings)
    }

    async fn enqueue(
        &self,
        name: &str,
        kind: TaskKind,
        run: RunFn,
        on_cleanup: Option<Box<dyn FnOnce() -> BoxFuture<'static, Result<()>> + Send>>,
    ) -> Result<TaskRef> {
        let preferences = self.settings.read().await?;
        let state: State = Arc::new(Mutex::new(WorkState {
            root: PathBuf::from(&preferences.directory),
            concurrency: preferences.concurrency,
            ..Default::default()
        }));
        let work: WorkFn = {
            let state = state.clone();
            Arc::new(move |ctx: JobContext| {
                state.lock().unwrap().cancel = Some(ctx.cancel.clone());
                run(state.clone(), ctx)
            })
        };
        let id_slot: Arc<Mutex<Option<String>>> = Arc::default();
        let cleanup = {
            let state = state.clone();
            let hook = self.finish_hook.clone();
            let states = self.states.clone();
            let id_slot = id_slot.clone();
            Box::new(move || {
                async move {
                    let id = id_slot.lock().unwrap().clone();
                    if let (Some(id), Some(hook)) = (&id, hook.lock().unwrap().clone()) {
                        hook(id);
                    }
                    let (directory, root) = {
                        let s = state.lock().unwrap();
                        (s.directory.clone(), s.root.clone())
                    };
                    if let Some(directory) = directory {
                        let inside = directory.parent() == Some(root.as_path())
                            && directory.file_name().map_or(false, |n| n.to_string_lossy().starts_with("IdeaLauncher-"));
                        if !inside {
                            bail!("拒絕清理非任務下載資料夾");
                        }
                        let mut last = None;
                        for _ in 0..5 {
                            match tokio::fs::remove_dir_all(&directory).await {
                                Ok(()) => {
                                    last = None;
                                    break;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                                    last = None;
                                    break;
                                }
                                Err(e) => {
                                    last = Some(e);
                                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                                }
                            }
                        }
                        if let Some(e) = last {
                            return Err(e.into());
                        }
                        state.lock().unwrap().directory = None;
                    }
                    if let Some(id) = id {
                        states.lock().unwrap().remove(&id);
                    }
                    if let Some(extra) = on_cleanup {
                        extra().await?;
                    }
                    Ok(())
                }
                .boxed()
            })
        };
        let id = self.queue.enqueue(name, kind, work, Some(cleanup))?;
        *id_slot.lock().unwrap() = Some(id.clone());
        self.states.lock().unwrap().insert(id.clone(), state);
        Ok(TaskRef { task_id: id })
    }

    // ------------------------------------------------------ public API ---

    pub fn downloads(&self) -> Vec<DownloadTask> {
        self.queue.snapshot()
    }

    pub async fn cancel(&self, id: &str) -> Result<()> {
        self.queue.cancel(id).await
    }

    /// Installs despite the findings the task is waiting on.
    pub fn accept_security(&self, id: &str) -> Result<()> {
        self.queue.accept_review(id)
    }

    pub async fn download_settings(&self) -> Result<DownloadSettings> {
        self.settings.read().await
    }
    pub async fn set_concurrency(&self, value: usize) -> Result<DownloadSettings> {
        self.settings.set_concurrency(value).await
    }
    pub async fn save_directory(&self, directory: &str) -> Result<DownloadSettings> {
        self.settings.save(directory, None).await
    }
    pub async fn reset_directory(&self) -> Result<DownloadSettings> {
        self.settings.reset().await
    }

    pub async fn open_directory(&self, id: Option<&str>) -> Result<()> {
        let directory = match id {
            Some(id) => self.queue.get(id)?.directory.ok_or_else(|| anyhow!("下載資料夾尚未建立"))?,
            None => self.settings.read().await?.directory,
        };
        tokio::fs::create_dir_all(&directory).await?;
        crate::util::open_path(Path::new(&directory)).map_err(|_| anyhow!("無法開啟下載資料夾"))
    }

    pub async fn enqueue_instance(&self, payload: EnqueueInstancePayload) -> Result<TaskRef> {
        let name = payload.name.trim().to_string();
        if name.is_empty() || payload.name.chars().count() > 120 {
            bail!("實例名稱或版本不正確");
        }
        let instances = self.instances.clone();
        let task_name = name.clone();
        let run: RunFn = Arc::new(move |state, ctx| {
            let instances = instances.clone();
            let payload = payload.clone();
            let name = name.clone();
            async move {
                ctx.update(|t| {
                    t.status = DownloadStatus::Installing;
                    t.message = "正在背景安裝實例…".into();
                })?;
                let concurrency = state.lock().unwrap().concurrency;
                let commit_ctx = ctx.clone();
                let progress_ctx = ctx.clone();
                let record = instances
                    .create(
                        CreateInstancePayload {
                            name,
                            version: payload.version,
                            loader: Some(payload.loader.unwrap_or_default()),
                            loader_version: None,
                        },
                        ctx.cancel.clone(),
                        concurrency,
                        Some(Box::new(move |instance| {
                            async move {
                                commit_ctx.commit()?;
                                Ok(instance)
                            }
                            .boxed()
                        })),
                        Some(Arc::new(move |percent| {
                            let _ = progress_ctx.update(|t| {
                                t.percent = percent;
                                t.status = DownloadStatus::Installing;
                            });
                        })),
                    )
                    .await?;
                Ok(Some(record.id))
            }
            .boxed()
        });
        self.enqueue(&task_name, TaskKind::Instance, run, None).await
    }

    /// Imports instances of other launchers: one background task each, which
    /// installs the same Minecraft and loader version and then copies the
    /// game directory. Groups are created first so they keep their order.
    pub async fn import_instances(&self, payload: ImportInstancesPayload) -> Result<Vec<TaskRef>> {
        if payload.instances.is_empty() {
            bail!("請至少選擇一個實例");
        }
        self.instances.ensure_groups(payload.groups.clone()).await?;
        let mut refs = vec![];
        for request in payload.instances {
            let name = request.name.trim().to_string();
            if name.is_empty() || name.chars().count() > 120 {
                bail!("請輸入 1–120 字的實例名稱");
            }
            let source = PathBuf::from(&request.source_path);
            let launcher = request.launcher;
            let plan = {
                let source = source.clone();
                tokio::task::spawn_blocking(move || crate::import::plan(launcher, &source)).await??
            };
            let group = match request.group.as_deref() {
                Some(g) => crate::groups::normalize_group_name(g)?,
                None => None,
            };
            let instances = self.instances.clone();
            let task_name = name.clone();
            let run: RunFn = Arc::new(move |state, ctx| {
                let (instances, plan, name, group) = (instances.clone(), plan.clone(), name.clone(), group.clone());
                async move {
                    ctx.update(|t| {
                        t.status = DownloadStatus::Installing;
                        t.message = format!("匯入中：安裝 Minecraft {}（{}）…", plan.minecraft_version, plan.loader.as_str());
                    })?;
                    let concurrency = state.lock().unwrap().concurrency;
                    let commit_ctx = ctx.clone();
                    let progress_ctx = ctx.clone();
                    let (game_dir, icon, launch) = (plan.game_dir.clone(), plan.icon.clone(), plan.launch.clone());
                    let record = instances
                        .create(
                            CreateInstancePayload {
                                name,
                                version: plan.minecraft_version.clone(),
                                loader: Some(plan.loader),
                                loader_version: plan.loader_version.clone(),
                            },
                            ctx.cancel.clone(),
                            concurrency,
                            Some(Box::new(move |mut instance| {
                                async move {
                                    commit_ctx.commit()?;
                                    if let Some(source) = game_dir {
                                        commit_ctx.update(|t| {
                                            t.message = "複製遊戲檔案（模組、設定、存檔）…".into();
                                            t.percent = 99.0;
                                        })?;
                                        let target = PathBuf::from(&instance.game_path);
                                        tokio::task::spawn_blocking(move || crate::import::copy_game_dir(&source, &target))
                                            .await??;
                                    }
                                    instance.icon = icon;
                                    instance.group = group;
                                    if let Some((min, max)) = launch.memory {
                                        instance.min_memory = min;
                                        instance.max_memory = max;
                                        instance.inherited_settings.retain(|k| *k != SettingKey::Memory);
                                    }
                                    if let Some(args) = launch.jvm_args {
                                        instance.jvm_args = args;
                                        instance.inherited_settings.retain(|k| *k != SettingKey::JvmArgs);
                                    }
                                    Ok(instance)
                                }
                                .boxed()
                            })),
                            Some(Arc::new(move |percent| {
                                let _ = progress_ctx.update(|t| {
                                    t.percent = (percent * 0.98).min(98.0);
                                    t.status = DownloadStatus::Installing;
                                });
                            })),
                        )
                        .await?;
                    Ok(Some(record.id))
                }
                .boxed()
            });
            refs.push(self.enqueue(&task_name, TaskKind::Instance, run, None).await?);
        }
        Ok(refs)
    }

    pub fn configured(&self) -> bool {
        self.client.configured()
    }

    pub async fn search(&self, query: ContentSearch) -> Result<ContentPage<ContentProject>> {
        self.client.search(&query).await
    }

    pub async fn files(
        &self,
        project_id: u64,
        index: Option<u32>,
        game_version: Option<String>,
        loader: Option<Loader>,
    ) -> Result<ContentPage<ContentFile>> {
        self.client.files(project_id, index.unwrap_or(0), game_version.as_deref(), loader).await
    }

    // ------------------------------------------------- installed content --

    /// Mods, resource packs and shader packs inside an instance.
    pub async fn local_content(&self, instance_id: &str) -> Result<Vec<super::local::LocalContent>> {
        let instance = self.instances.read_instance(instance_id).await?;
        let root = self.instances.instance_path(&instance.id)?;
        tokio::task::spawn_blocking(move || super::local::list(&root)).await?
    }

    pub async fn set_content_enabled(&self, payload: super::local::ToggleContentPayload) -> Result<String> {
        self.instances
            .with_content_lock(&payload.instance_id, |instance| async move {
                let root = self.instances.instance_path(&instance.id)?;
                tokio::task::spawn_blocking(move || super::local::set_enabled(&root, &payload.path, payload.enabled))
                    .await?
            })
            .await
    }

    pub async fn remove_content(&self, payload: super::local::RemoveContentPayload) -> Result<()> {
        if payload.paths.is_empty() || payload.paths.len() > 1000 {
            bail!("請選擇要移除的內容");
        }
        self.instances
            .with_content_lock(&payload.instance_id, |instance| async move {
                let root = self.instances.instance_path(&instance.id)?;
                let count = payload.paths.len();
                tokio::task::spawn_blocking(move || super::local::remove(&root, &payload.paths)).await??;
                self.logs.info(format!("已將 {count} 個內容移到資源回收筒"), &instance.name);
                Ok(())
            })
            .await
    }

    /// Newer CurseForge files for the content this launcher installed.
    pub async fn content_updates(&self, instance_id: &str) -> Result<Vec<super::local::ContentUpdate>> {
        let instance = self.instances.read_instance(instance_id).await?;
        let root = self.instances.instance_path(&instance.id)?;
        let target = InstanceTarget { minecraft_version: instance.minecraft_version.clone(), loader: instance.loader };
        super::local::check_updates(&self.client, &root, &target).await
    }

    /// Returns the validated CurseForge page URL for the UI to open.
    pub async fn project_url(&self, id: u64) -> Result<String> {
        let project = self.client.project(positive_id(id)?).await?;
        let url = url::Url::parse(&project.website_url).map_err(|_| anyhow!("專案網址不正確"))?;
        if url.scheme() != "https" || !matches!(url.host_str(), Some("curseforge.com" | "www.curseforge.com")) {
            bail!("專案網址不正確");
        }
        Ok(url.to_string())
    }

    pub async fn install(&self, payload: InstallContentPayload) -> Result<TaskRef> {
        positive_id(payload.project_id)?;
        positive_id(payload.file_id)?;
        let name: String = payload.name.clone().unwrap_or_default().chars().take(200).collect();
        let name = if name.is_empty() { "內容安裝".to_string() } else { name };
        let kind: TaskKind = payload.kind.unwrap_or(ContentKind::Mod).into();
        let this = self.clone();
        let run: RunFn = Arc::new(move |state, ctx| {
            let this = this.clone();
            let payload = payload.clone();
            async move { this.run_install(state, ctx, payload).await }.boxed()
        });
        self.enqueue(&name, kind, run, None).await
    }

    async fn run_install(&self, state: State, ctx: JobContext, payload: InstallContentPayload) -> Result<Option<String>> {
        Self::allocate(&state, &ctx).await?;
        if state.lock().unwrap().files.is_none() {
            let (project, file, instance) = tokio::try_join!(
                self.client.project(payload.project_id),
                self.client.file(payload.project_id, payload.file_id),
                self.instances.read_instance(&payload.instance_id),
            )?;
            if project.kind == ContentKind::Modpack {
                bail!("模組包須使用新實例安裝");
            }
            let target = InstanceTarget { minecraft_version: instance.minecraft_version.clone(), loader: instance.loader };
            let (pname, pkind) = (project.name.clone(), project.kind);
            let files = resolve_required_files(&self.client, InstallFile { project, file }, &target).await?;
            state.lock().unwrap().files = Some(files);
            ctx.update(|t| {
                t.name = pname;
                t.kind = pkind.into();
                t.instance_id = Some(instance.id.clone());
            })?;
        }
        let files = state.lock().unwrap().files.clone().unwrap_or_default();
        let total: u64 = files.iter().map(|i| i.file.file_length).sum();
        ctx.update(|t| {
            t.total_bytes = total;
            t.total_files = files.len() as u64;
        })?;
        Self::require_files(&state, &ctx)?;
        let concurrency = state.lock().unwrap().concurrency;
        let this = self.clone();
        self.instances
            .with_content_lock(&payload.instance_id, |instance| async move {
                let target = InstanceTarget { minecraft_version: instance.minecraft_version.clone(), loader: instance.loader };
                if files.iter().any(|i| !is_file_compatible(&i.file, &target, i.project.kind)) {
                    bail!("此實例已不符合所選檔案版本");
                }
                let game = PathBuf::from(&instance.game_path);
                let staging = game.join(format!(".content-stage-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]));
                tokio::fs::create_dir_all(&staging).await?;
                let result = async {
                    let report = Self::byte_reporter(&state, &ctx);
                    let received: Arc<Mutex<HashMap<u64, u64>>> = Arc::default();
                    let completed = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                    let count = files.len();
                    crate::util::parallel_each(files.clone(), concurrency, Some(&ctx.cancel), |item, _| {
                        let (this, state, report, received, completed, staging) =
                            (this.clone(), state.clone(), report.clone(), received.clone(), completed.clone(), staging.clone());
                        async move {
                            let id = item.file.id;
                            let name = item.file.file_name.clone();
                            let data = this
                                .fetch_artifact(&state, &item, |r| {
                                    let sum = {
                                        let mut m = received.lock().unwrap();
                                        m.insert(id, r);
                                        m.values().sum::<u64>()
                                    };
                                    report(sum, total, name.clone(), completed.load(std::sync::atomic::Ordering::SeqCst), count);
                                })
                                .await?;
                            tokio::fs::write(staging.join(id.to_string()), data).await?;
                            completed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            Ok(())
                        }
                    })
                    .await?;
                    ctx.update(|t| {
                        t.status = DownloadStatus::Installing;
                        t.message = "將已驗證的檔案安裝至實例…".into();
                        t.percent = 95.0;
                        t.completed_files = count as u64;
                        t.downloaded_bytes = total;
                    })?;
                    ctx.commit()?;
                    let (g, s, f) = (game.clone(), staging.clone(), files.clone());
                    tokio::task::spawn_blocking(move || commit_content_files(&g, &s, &f)).await??;
                    Ok(Some(instance.id.clone()))
                }
                .await;
                let _ = tokio::fs::remove_dir_all(&staging).await;
                result
            })
            .await
    }

    pub async fn enqueue_pack(&self, payload: EnqueuePackPayload) -> Result<TaskRef> {
        positive_id(payload.project_id)?;
        positive_id(payload.file_id)?;
        let name = payload.name.trim().to_string();
        if name.is_empty() || payload.name.chars().count() > 120 {
            bail!("請輸入 1–120 字的實例名稱");
        }
        let task_name = name.clone();
        let this = self.clone();
        let run: RunFn = Arc::new(move |state, ctx| {
            let this = this.clone();
            let payload = payload.clone();
            let name = name.clone();
            async move {
                Self::allocate(&state, &ctx).await?;
                let missing = state.lock().unwrap().archive.is_none();
                if missing {
                    let (project, file) = tokio::try_join!(
                        this.client.project(payload.project_id),
                        this.client.file(payload.project_id, payload.file_id)
                    )?;
                    if project.kind != ContentKind::Modpack {
                        bail!("此專案不是模組包");
                    }
                    if let Some(icon) = &project.icon {
                        match project_icon(icon, &ctx.cancel).await {
                            Ok(icon) => state.lock().unwrap().icon = icon,
                            Err(_) => {
                                ctx.check()?;
                                this.logs.write("無法取得模組包封面，將使用包內圖示或預設圖像", &project.name, LogLevel::Warn, None);
                            }
                        }
                    }
                    let item = InstallFile { project, file: file.clone() };
                    state.lock().unwrap().files = Some(vec![item.clone()]);
                    ctx.update(|t| {
                        t.total_bytes = file.file_length;
                        t.total_files = 1;
                    })?;
                    Self::require_files(&state, &ctx)?;
                    let report = Self::byte_reporter(&state, &ctx);
                    let fname = file.file_name.clone();
                    let length = file.file_length;
                    this.fetch_artifact(&state, &item, |r| report(r, length, fname.clone(), 0, 1)).await?;
                    {
                        let mut s = state.lock().unwrap();
                        s.archive = s.cached.get(&file.id).or_else(|| s.manual.get(&file.id)).cloned();
                        s.base_bytes = file.file_length;
                        s.base_files = 1;
                        s.files = None;
                    }
                }
                this.run_pack(state, ctx, name).await
            }
            .boxed()
        });
        self.enqueue(&task_name, TaskKind::Modpack, run, None).await
    }

    async fn clean_preview(&self, token: &str) {
        let preview = self.previews.lock().unwrap().remove(token);
        if let Some(p) = preview {
            let _ = tokio::fs::remove_dir_all(&p.directory).await;
        }
    }

    /// Validates a user-chosen archive and keeps a private copy for import.
    pub async fn prepare_pack(&self, selected: &Path) -> Result<PackPreview> {
        self.expire_previews().await?;
        if tokio::fs::metadata(selected).await?.len() > MAX_PACK_SIZE {
            bail!("模組包超過 2 GB 限制");
        }
        self.add_preview(|path| async move {
            tokio::fs::copy(selected, &path).await?;
            let (plan, scans) = tokio::task::spawn_blocking(move || {
                let plan = inspect_pack_archive(&path)?;
                let scans = scan_pack_overrides(&path, &plan)?;
                Ok::<_, anyhow::Error>((plan, scans))
            })
            .await??;
            let security = summarize(scans, &plan, &self.client).await;
            Ok((plan, security, None, vec![]))
        })
        .await
    }

    /// Like [`Self::prepare_pack`], for the text of a share code.
    pub async fn prepare_share_code(&self, text: &str) -> Result<PackPreview> {
        self.expire_previews().await?;
        let shared = super::share::resolve(text, &self.client).await?;
        self.add_preview(|path| async move {
            super::share::write_empty_archive(&path, &shared.plan)?;
            let security = summarize(vec![], &shared.plan, &self.client).await;
            Ok((shared.plan, security, Some(shared.files), shared.notes))
        })
        .await
    }

    /// Share code and export details of an instance.
    pub async fn share_instance(&self, instance_id: &str) -> Result<super::share::ShareSummary> {
        let instance = self.instances.read_instance(instance_id).await?;
        Ok(super::share::analyze(instance, &self.client).await?.summary())
    }

    pub async fn export_instance(
        &self,
        instance_id: &str,
        target: PathBuf,
        include_config: bool,
    ) -> Result<super::share::ExportResult> {
        let instance = self.instances.read_instance(instance_id).await?;
        let analysis = super::share::analyze(instance, &self.client).await?;
        tokio::task::spawn_blocking(move || analysis.export(&target, include_config)).await?
    }

    async fn expire_previews(&self) -> Result<()> {
        let expired: Vec<String> = self
            .previews
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, p)| p.created.elapsed() > PREVIEW_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for token in expired {
            self.clean_preview(&token).await;
        }
        if self.previews.lock().unwrap().len() >= 5 {
            bail!("請先關閉其他模組包預覽");
        }
        Ok(())
    }

    /// Keeps what `build` writes to the given path until it is imported.
    async fn add_preview<F, Fut>(&self, build: F) -> Result<PackPreview>
    where
        F: FnOnce(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<(PackPlan, PackSecurity, Option<Vec<InstallFile>>, Vec<String>)>>,
    {
        let directory = std::env::temp_dir().join(format!("idea-pack-preview-{}", uuid::Uuid::new_v4().simple()));
        tokio::fs::create_dir_all(&directory).await?;
        let path = directory.join("pack.zip");
        let result = build(path.clone()).await;
        let (plan, security, files, notes) = match result {
            Ok(value) => value,
            Err(e) => {
                let _ = tokio::fs::remove_dir_all(&directory).await;
                return Err(e);
            }
        };
        let token = uuid::Uuid::new_v4().to_string();
        let flagged = security.findings.iter().map(|f| f.sha256.clone()).collect();
        let preview = PackPreview {
            token: token.clone(),
            name: plan.name.clone(),
            format: plan.format,
            minecraft_version: plan.minecraft_version.clone(),
            loader: plan.loader,
            loader_version: plan.loader_version.clone(),
            file_count: plan.file_count,
            needs_api_key: plan.needs_api_key,
            notes,
            security,
        };
        self.previews.lock().unwrap().insert(token, Preview { path, directory, plan, flagged, files, created: Instant::now() });
        Ok(preview)
    }

    pub async fn discard_pack(&self, token: &str) {
        self.clean_preview(token).await;
    }

    /// `accept_risk` confirms that the user saw the findings of the preview.
    pub async fn import_pack(&self, token: &str, name: &str, accept_risk: bool) -> Result<TaskRef> {
        let (path, directory, plan, flagged, files) = {
            let previews = self.previews.lock().unwrap();
            let p = previews
                .get(token)
                .filter(|p| p.created.elapsed() <= PREVIEW_TTL)
                .ok_or_else(|| anyhow!("匯入預覽已過期"))?;
            (p.path.clone(), p.directory.clone(), p.plan.clone(), p.flagged.clone(), p.files.clone())
        };
        if !flagged.is_empty() && !accept_risk {
            bail!("此模組包含有可疑檔案，請先確認風險");
        }
        let trimmed = name.trim().to_string();
        if trimmed.is_empty() || name.chars().count() > 120 {
            bail!("請輸入 1–120 字的實例名稱");
        }
        let this = self.clone();
        let preview_dir = directory.clone();
        let run: RunFn = Arc::new(move |state, ctx| {
            let (this, path, plan, name, preview_dir, flagged, files) =
                (this.clone(), path.clone(), plan.clone(), trimmed.clone(), preview_dir.clone(), flagged.clone(), files.clone());
            async move {
                let directory = Self::allocate(&state, &ctx).await?;
                let missing = state.lock().unwrap().archive.is_none();
                if missing {
                    let archive = directory.join("imported-pack.zip");
                    tokio::fs::copy(&path, &archive).await?;
                    {
                        let mut s = state.lock().unwrap();
                        s.archive = Some(archive);
                        s.plan = Some(plan);
                        s.accepted = flagged;
                        s.files = files;
                    }
                    let _ = tokio::fs::remove_dir_all(&preview_dir).await;
                }
                this.run_pack(state, ctx, name).await
            }
            .boxed()
        });
        let cleanup_dir = directory.clone();
        let result = self
            .enqueue(
                name.trim(),
                TaskKind::Modpack,
                run,
                Some(Box::new(move || {
                    async move {
                        let _ = tokio::fs::remove_dir_all(&cleanup_dir).await;
                        Ok(())
                    }
                    .boxed()
                })),
            )
            .await;
        self.previews.lock().unwrap().remove(token);
        result
    }

    // --------------------------------------------- restricted downloads --

    fn state(&self, id: &str) -> Option<State> {
        self.states.lock().unwrap().get(id).cloned()
    }

    /// Task and per-task manual download folder for the restricted browser.
    pub async fn restricted_target(&self, id: &str) -> Result<(DownloadTask, PathBuf)> {
        let task = self.queue.get(id)?;
        let directory = self.state(id).and_then(|s| s.lock().unwrap().directory.clone());
        let directory = match (task.status, directory) {
            (DownloadStatus::Waiting, Some(d)) => d.join("manual"),
            _ => bail!("此項目目前不需手動下載"),
        };
        for file in task.restricted_files.iter().filter(|f| !f.received) {
            tokio::fs::create_dir_all(directory.join(file.file_id.to_string())).await?;
        }
        Ok((task, directory))
    }

    pub fn record_progress(&self, id: &str, file_id: u64, file_name: &str, received: u64) {
        let Some(state) = self.state(id) else { return };
        let downloaded = {
            let mut s = state.lock().unwrap();
            s.received.insert(file_id, received);
            s.base_bytes
                + s.files.iter().flatten().map(|i| s.received.get(&i.file.id).copied().unwrap_or(0)).sum::<u64>()
        };
        if let Ok(task) = self.queue.get(id) {
            if task.status == DownloadStatus::Waiting {
                let _ = self.queue.update(id, |t| {
                    t.downloaded_bytes = downloaded;
                    t.current_file = Some(file_name.to_string());
                    t.percent = if t.total_bytes > 0 { downloaded as f64 / t.total_bytes as f64 * 89.0 } else { 0.0 };
                });
            }
        }
    }

    pub fn report_failure(&self, id: &str, message: &str) {
        if self.queue.get(id).map(|t| t.status == DownloadStatus::Waiting).unwrap_or(false) {
            let _ = self.queue.update(id, |t| t.message = message.to_string());
        }
    }

    /// Accepts a downloaded file after verifying it against the pinned version.
    pub async fn record_local(&self, id: &str, file_id: u64, path: &Path) -> Result<()> {
        let state = self.state(id).ok_or_else(|| anyhow!("此下載項目已不在等待檔案"))?;
        let item = state
            .lock()
            .unwrap()
            .files
            .iter()
            .flatten()
            .find(|i| i.file.id == file_id)
            .cloned()
            .ok_or_else(|| anyhow!("此下載項目已不在等待檔案"))?;
        if self.queue.get(id)?.status != DownloadStatus::Waiting {
            bail!("此下載項目已不在等待檔案");
        }
        if tokio::fs::metadata(path).await?.len() != item.file.file_length {
            bail!("「{}」檔案大小與指定版本不符", item.project.name);
        }
        verify_curse_file(&item, &tokio::fs::read(path).await?)?;
        let (files, completed, base_files) = {
            let mut s = state.lock().unwrap();
            if let Some(c) = &s.cancel {
                crate::util::check_cancel(c)?;
            }
            s.manual.insert(file_id, path.to_path_buf());
            s.received.insert(file_id, item.file.file_length);
            let all = s.files.clone().unwrap_or_default();
            let completed = all.iter().filter(|i| s.manual.contains_key(&i.file.id)).count();
            (restricted_downloads(&all, &s.manual)?, completed, s.base_files)
        };
        let received = files.iter().filter(|f| f.received).count();
        let total = files.len();
        let all_received = received == total;
        self.queue.update(id, |t| {
            t.restricted_files = files;
            t.completed_files = base_files + completed as u64;
            t.message = format!("已取得 {received}/{total} 個受限檔案");
        })?;
        if all_received {
            self.queue.resume(id)?;
        }
        Ok(())
    }

    /// Matches user-selected files to pending restricted downloads.
    pub async fn select_files(&self, id: &str, paths: Vec<PathBuf>) -> Result<SelectResult> {
        let state = self.state(id).ok_or_else(|| anyhow!("此項目目前不需手動下載"))?;
        if state.lock().unwrap().files.is_none() || self.queue.get(id)?.status != DownloadStatus::Waiting {
            bail!("此項目目前不需手動下載");
        }
        let mut matched = 0;
        let mut rejected = vec![];
        for path in paths {
            let label = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if let Some(c) = state.lock().unwrap().cancel.clone() {
                crate::util::check_cancel(&c)?;
            }
            let size = tokio::fs::metadata(&path).await?.len();
            let candidates: Vec<InstallFile> = {
                let s = state.lock().unwrap();
                s.files
                    .iter()
                    .flatten()
                    .filter(|i| !i.project.available && !s.manual.contains_key(&i.file.id) && i.file.file_length == size)
                    .cloned()
                    .collect()
            };
            if candidates.is_empty() {
                rejected.push(label);
                continue;
            }
            let data = tokio::fs::read(&path).await?;
            let Some(item) = candidates.into_iter().find(|i| verify_curse_file(i, &data).is_ok()) else {
                rejected.push(label);
                continue;
            };
            let directory = state.lock().unwrap().directory.clone().ok_or_else(|| anyhow!("下載資料夾尚未建立"))?;
            let target_dir = directory.join("manual").join(item.file.id.to_string());
            tokio::fs::create_dir_all(&target_dir).await?;
            let target = target_dir.join(safe_relative_path(&item.file.file_name)?);
            if path != target {
                tokio::fs::copy(&path, &target).await?;
            }
            self.record_local(id, item.file.id, &target).await?;
            matched += 1;
        }
        Ok(SelectResult { matched, rejected })
    }
}

async fn project_icon(url: &str, cancel: &CancellationToken) -> Result<Option<String>> {
    let data = super::curseforge::download_content(url, &[], crate::images::MAX_ICON_BYTES as u64, |_, _| {}, Some(cancel)).await?;
    Ok(crate::images::image_data_url(&data))
}

#[cfg(test)]
mod tests {
    use super::super::pack::tests::make_zip;
    use super::super::security::tests::{class, hidden, jar};
    use super::*;

    const MANIFEST: &[u8] = br#"{"manifestType":"minecraftModpack","manifestVersion":1,"name":"P","minecraft":{"version":"1.20.1","modLoaders":[]},"files":[]}"#;

    async fn wait_for(service: &ContentService, id: &str, status: DownloadStatus) -> DownloadTask {
        for _ in 0..500 {
            let task = service.queue.get(id).unwrap();
            if task.status == status {
                return task;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("timeout waiting for {status:?}: {:?}", service.queue.get(id).unwrap());
    }

    /// A pack installed from the Discover page has no preview, so its files are
    /// checked after the download and the job waits for the user.
    #[tokio::test]
    async fn pauses_before_installing_flagged_files() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::LauncherPaths::new(dir.path().join("data"), dir.path().join("downloads"));
        let mut core = crate::core::Core::new(paths, Arc::new(crate::events::NullSink));
        core.content.client = CurseForgeClient::new(String::new());
        let service = core.content;
        let archive = dir.path().join("pack.zip");
        let bad = jar(&[("Main.class", &class(&hidden("85.217.144.130")))]);
        let good = jar(&[("Main.class", &class(b"fine"))]);
        make_zip(&archive, &[("manifest.json", MANIFEST), ("overrides/mods/bad.jar", &bad), ("overrides/mods/ok.jar", &good)]);

        let this = service.clone();
        let run: RunFn = Arc::new(move |state, ctx| {
            let (this, archive) = (this.clone(), archive.clone());
            async move {
                state.lock().unwrap().archive = Some(archive);
                this.run_pack(state, ctx, "P".into()).await
            }
            .boxed()
        });
        let id = service.enqueue("P", TaskKind::Modpack, run, None).await.unwrap().task_id;
        let task = wait_for(&service, &id, DownloadStatus::Waiting).await;
        let paths: Vec<_> = task.security_findings.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["mods/bad.jar"]);
        let directory = PathBuf::from(task.directory.unwrap());
        assert!(directory.join(".pack-staging/mods/bad.jar").exists());
        assert!(core.instances.list().await.is_empty());

        service.cancel(&id).await.unwrap();
        wait_for(&service, &id, DownloadStatus::Canceled).await;
        assert!(!directory.exists());
        assert!(service.accept_security(&id).is_err());
    }

    #[tokio::test]
    async fn import_needs_confirmation_for_flagged_packs() {
        let dir = tempfile::tempdir().unwrap();
        let paths = crate::paths::LauncherPaths::new(dir.path().join("data"), dir.path().join("downloads"));
        let service = crate::core::Core::new(paths, Arc::new(crate::events::NullSink)).content;
        let archive = dir.path().join("pack.zip");
        make_zip(&archive, &[("manifest.json", MANIFEST)]);
        let preview = |flagged: HashSet<String>| Preview {
            path: archive.clone(),
            directory: dir.path().join("preview"),
            plan: inspect_pack_archive(&archive).unwrap(),
            flagged,
            files: None,
            created: Instant::now(),
        };
        service.previews.lock().unwrap().insert("t".into(), preview(HashSet::from(["hash".into()])));
        let error = service.import_pack("t", "P", false).await.unwrap_err();
        assert!(error.to_string().contains("確認風險"));
        // The preview survives, so the user can still confirm or discard it.
        assert!(service.previews.lock().unwrap().contains_key("t"));
    }
}
