//! Crash diagnosis: after the game exits with an error, reads the crash
//! report, `logs/latest.log`, `hs_err_pid*.log` and the last game output,
//! works out the likely cause (a mod, a missing dependency, the Java version,
//! memory, the graphics driver ...) and offers fixes the launcher can apply.

pub mod modindex;
pub mod parse;
pub mod rules;

use crate::launcher::{resolve_launch_settings, ProcessStatus, SettingKey};
use crate::Core;
use anyhow::{anyhow, bail, Result};
use serde::{Deserialize, Serialize};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Confidence {
    High,
    Medium,
    Low,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModRef {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
    /// Relative path inside the instance (`mods/x.jar`) when the file is installed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum FixAction {
    DisableMod { path: String, name: String },
    SetMemory {
        #[serde(rename = "maxMemory")]
        max_memory: i64,
    },
    SetJava { major: u32 },
    VerifyFiles,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Finding {
    pub kind: String,
    pub confidence: Confidence,
    pub title: String,
    pub detail: String,
    pub mods: Vec<ModRef>,
    pub evidence: Vec<String>,
    pub actions: Vec<FixAction>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashSource {
    /// `crashReport`, `latestLog`, `hsErr` or `output`.
    pub kind: String,
    /// Relative to the instance directory.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CrashDiagnosis {
    pub instance_id: String,
    pub instance_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exception: Option<String>,
    pub findings: Vec<Finding>,
    pub sources: Vec<CrashSource>,
    /// The part of the log around the first error near the end of the run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log_excerpt: Option<String>,
}

const CRASH_REPORT_LIMIT: u64 = 1536 * 1024;
const LOG_TAIL: u64 = 2 * 1024 * 1024;
const HS_ERR_LIMIT: u64 = 256 * 1024;

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

fn read_head(path: &Path, limit: u64) -> Option<String> {
    let mut data = Vec::new();
    std::fs::File::open(path).ok()?.take(limit).read_to_end(&mut data).ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

fn read_tail(path: &Path, limit: u64) -> Option<String> {
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > limit {
        file.seek(SeekFrom::Start(len - limit)).ok()?;
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data).ok()?;
    Some(String::from_utf8_lossy(&data).into_owned())
}

/// Newest file in `dir` accepted by `filter` and written after `since`.
fn newest(dir: &Path, since: Option<SystemTime>, filter: impl Fn(&str) -> bool) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(&filter))
        .filter_map(|e| modified(&e.path()).map(|t| (t, e.path())))
        .filter(|(t, _)| since.is_none_or(|s| *t >= s))
        .max_by_key(|(t, _)| *t)
        .map(|(_, p)| p)
}

pub struct Collected {
    pub texts: rules::Texts,
    pub sources: Vec<CrashSource>,
}

/// Reads the files written by the run that started at `since`. Blocking.
pub fn collect(game_dir: &Path, since: Option<SystemTime>, output: &[String]) -> Collected {
    // File times can be slightly behind the launcher clock.
    let since = since.map(|s| s - Duration::from_secs(5));
    let mut texts = rules::Texts::default();
    let mut sources = vec![];
    if let Some(path) = newest(&game_dir.join("crash-reports"), since, |n| n.starts_with("crash-") && n.ends_with(".txt")) {
        texts.crash_report = read_head(&path, CRASH_REPORT_LIMIT);
        sources.push(CrashSource {
            kind: "crashReport".into(),
            path: Some(format!("crash-reports/{}", path.file_name().unwrap().to_string_lossy())),
        });
    }
    let latest = game_dir.join("logs").join("latest.log");
    if modified(&latest).is_some_and(|t| since.is_none_or(|s| t >= s)) {
        texts.latest_log = read_tail(&latest, LOG_TAIL);
        sources.push(CrashSource { kind: "latestLog".into(), path: Some("logs/latest.log".into()) });
    }
    if let Some(path) = newest(game_dir, since, |n| n.starts_with("hs_err_pid") && n.ends_with(".log")) {
        texts.hs_err = read_head(&path, HS_ERR_LIMIT);
        sources.push(CrashSource { kind: "hsErr".into(), path: Some(path.file_name().unwrap().to_string_lossy().into_owned()) });
    }
    if !output.is_empty() {
        texts.output = output.join("\n");
        sources.push(CrashSource { kind: "output".into(), path: None });
    }
    Collected { texts, sources }
}

const EXCERPT_SEARCH: usize = 400;
const EXCERPT_BEFORE: usize = 40;
const EXCERPT_MAX: usize = 300;

/// Lines of `latest.log` (or the game output) from shortly before the first
/// error of the run's last part to the end, so loader messages that span
/// many lines are shown whole.
pub fn log_excerpt(texts: &rules::Texts) -> Option<String> {
    let text = texts.latest_log.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(&texts.output);
    let lines: Vec<&str> = text.lines().collect();
    if lines.is_empty() {
        return None;
    }
    let search = lines.len().saturating_sub(EXCERPT_SEARCH);
    let is_error = |l: &&str| {
        l.contains("/ERROR]") || l.contains("/FATAL]") || l.contains("---- Minecraft Crash Report ----")
            || l.starts_with("Exception in thread")
    };
    let start = match lines[search..].iter().position(is_error) {
        Some(at) => (search + at).saturating_sub(EXCERPT_BEFORE),
        None => lines.len().saturating_sub(150),
    };
    let end = lines.len().min(start + EXCERPT_MAX);
    let mut out = lines[start..end].iter().map(|l| crate::logs::redact(l)).collect::<Vec<_>>().join("\n");
    if end < lines.len() {
        out.push_str(&format!("\n…（還有 {} 行，請開啟完整日誌）", lines.len() - end));
    }
    Some(out)
}

/// Paths a diagnosis may ask the UI to open: only the files it read.
pub fn is_openable(relative: &str) -> bool {
    let relative = relative.replace('\\', "/");
    if relative.contains("..") || relative.starts_with('/') || relative.contains(':') {
        return false;
    }
    relative == "logs/latest.log"
        || (relative.starts_with("crash-reports/") && relative.ends_with(".txt") && relative.matches('/').count() == 1)
        || (relative.starts_with("hs_err_pid") && relative.ends_with(".log") && !relative.contains('/'))
}

impl Core {
    /// Diagnoses the last run of an instance. `None` while it is running.
    pub async fn diagnose_crash(&self, instance_id: &str) -> Result<Option<CrashDiagnosis>> {
        let instance = self.instances.read_instance(instance_id).await?;
        let state = self.instances.processes.states().into_iter().find(|s| s.instance_id == instance_id);
        if state.as_ref().is_some_and(|s| crate::launcher::is_process_active(Some(s))) {
            return Ok(None);
        }
        let since = state
            .as_ref()
            .and_then(|s| chrono::DateTime::parse_from_rfc3339(&s.started_at).ok())
            .map(|t| SystemTime::from(t.with_timezone(&chrono::Utc)));
        let exit_code = state.as_ref().and_then(|s| s.exit_code.flatten());
        let global = self.instances.settings.read().await?;
        let settings = resolve_launch_settings(&instance.launch_settings(), &instance.inherited_settings, &global);
        let output = self.instances.recent_output(instance_id);
        let game_dir = PathBuf::from(&instance.game_path);
        let root = self.instances.instance_path(instance_id)?;
        let record = instance.clone();
        let diagnosis = tokio::task::spawn_blocking(move || {
            let collected = collect(&game_dir, since, &output);
            let index = modindex::ModIndex::build(&root);
            let ctx = rules::Context {
                index: &index,
                loader: record.loader,
                minecraft_version: &record.minecraft_version,
                java_major: record.java_major_version,
                max_memory: settings.max_memory,
                total_memory_mb: crate::concurrency::total_memory() / (1024 * 1024),
                exit_code,
            };
            let outcome = rules::analyze(&ctx, &collected.texts);
            let log_excerpt = log_excerpt(&collected.texts);
            CrashDiagnosis {
                instance_id: record.id.clone(),
                instance_name: record.name.clone(),
                exit_code,
                summary: outcome.findings.first().map(|f| f.title.clone()).unwrap_or_else(|| "找不到明確的原因".into()),
                exception: outcome.exception,
                findings: outcome.findings,
                sources: collected.sources,
                log_excerpt,
            }
        })
        .await?;
        let failed = state.as_ref().is_some_and(|s| s.status == ProcessStatus::Failed);
        self.logs.write(
            format!("崩潰診斷：{}", diagnosis.summary),
            &instance.name,
            if failed { crate::logs::LogLevel::Warn } else { crate::logs::LogLevel::Info },
            Some(instance_id),
        );
        Ok(Some(diagnosis))
    }

    /// Applies one fix offered by a diagnosis. Returns a message for the user.
    pub async fn apply_crash_fix(&self, instance_id: &str, action: FixAction) -> Result<String> {
        if self.instances.processes.is_active(instance_id) {
            bail!("請先關閉遊戲再套用修正");
        }
        match action {
            FixAction::DisableMod { path, name } => {
                self.content
                    .set_content_enabled(crate::content::local::ToggleContentPayload {
                        instance_id: instance_id.to_string(),
                        path,
                        enabled: false,
                    })
                    .await?;
                Ok(format!("已停用「{name}」，可以在內容管理中重新啟用"))
            }
            FixAction::SetMemory { max_memory } => {
                if !(1024..=65536).contains(&max_memory) {
                    bail!("記憶體設定不正確");
                }
                let global = self.instances.settings.read().await?;
                if global.forced_settings.contains(&SettingKey::Memory) {
                    let mut global = global;
                    global.launch.max_memory = max_memory;
                    global.launch.min_memory = global.launch.min_memory.min(max_memory);
                    self.instances.settings.save(global).await?;
                    return Ok(format!("已將全域最大記憶體設為 {max_memory} MB"));
                }
                self.update_record(instance_id, |record| {
                    record.max_memory = max_memory;
                    record.min_memory = record.min_memory.min(max_memory);
                    record.inherited_settings.retain(|k| *k != SettingKey::Memory);
                })
                .await?;
                Ok(format!("已將這個實例的最大記憶體設為 {max_memory} MB"))
            }
            FixAction::SetJava { major } => {
                if !(8..=40).contains(&major) {
                    bail!("Java 版本不正確");
                }
                let global = self.instances.settings.read().await?;
                if global.forced_settings.contains(&SettingKey::JavaPathOverride)
                    && global.launch.java_path_override.as_deref().is_some_and(|p| !p.trim().is_empty())
                {
                    bail!("全域設定強制使用指定的 Java 路徑，請先到設定頁清除它");
                }
                self.update_record(instance_id, |record| {
                    record.java_major_version = major;
                    record.java_path_override = None;
                    record.inherited_settings.retain(|k| *k != SettingKey::JavaPathOverride);
                })
                .await?;
                Ok(format!("已改用 Java {major}，下次啟動時會自動尋找或下載"))
            }
            FixAction::VerifyFiles => {
                let report = self.instances.verify(instance_id).await?;
                Ok(format!("驗證完成：檢查 {} 個檔案，修復 {} 個", report.checked, report.repaired))
            }
        }
    }

    async fn update_record(
        &self,
        instance_id: &str,
        change: impl FnOnce(&mut crate::instances::InstanceRecord),
    ) -> Result<()> {
        let mut record = self.instances.read_instance(instance_id).await?;
        change(&mut record);
        let path = self.instances.instance_path(instance_id)?.join("instance.json");
        crate::util::write_atomic(&path, &serde_json::to_vec_pretty(&record)?).await
    }

    /// Absolute path of a file named in a diagnosis' sources.
    pub async fn crash_file_path(&self, instance_id: &str, relative: &str) -> Result<PathBuf> {
        if !is_openable(relative) {
            return Err(anyhow!("無法開啟這個檔案"));
        }
        let instance = self.instances.read_instance(instance_id).await?;
        let path = PathBuf::from(&instance.game_path).join(relative);
        if !path.is_file() {
            bail!("找不到檔案");
        }
        Ok(path)
    }
}

#[cfg(test)]
mod tests;
