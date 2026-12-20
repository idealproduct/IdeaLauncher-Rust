//! Content dependency resolution, verified downloads and atomic installs.

use super::curseforge::{download_content, CurseForgeClient, MAX_CONTENT_SIZE};
use super::pack::{extract_pack_overrides, safe_relative_path, PackPlan};
use super::types::*;
use crate::util::{ExpectedHash, HashAlgorithm};
use anyhow::{anyhow, bail, Result};
use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone, PartialEq)]
pub struct InstallFile {
    pub project: ContentProject,
    pub file: ContentFile,
}

pub fn curse_hashes(file: &ContentFile) -> Vec<ExpectedHash> {
    file.hashes
        .iter()
        .filter_map(|h| match h.algo {
            1 => Some(ExpectedHash::new(HashAlgorithm::Sha1, &h.value)),
            2 => Some(ExpectedHash::new(HashAlgorithm::Md5, &h.value)),
            _ => None,
        })
        .collect()
}

/// Walks required dependencies (relationType 3), picking compatible files.
pub async fn resolve_required_files(
    client: &CurseForgeClient,
    root: InstallFile,
    instance: &InstanceTarget,
) -> Result<Vec<InstallFile>> {
    let mut found: Vec<InstallFile> = vec![];
    let mut seen = HashSet::new();
    let mut queue = vec![root];
    while let Some(item) = queue.pop() {
        if seen.contains(&item.project.id) {
            continue;
        }
        if found.len() > 250 {
            bail!("必要依賴數量超過限制");
        }
        if !is_file_compatible(&item.file, instance, item.project.kind) {
            bail!("「{}」與此實例不相容", item.project.name);
        }
        seen.insert(item.project.id);
        for dependency in &item.file.dependencies {
            if dependency.relation_type != 3 || seen.contains(&dependency.mod_id) {
                continue;
            }
            let project = client.project(dependency.mod_id).await?;
            if project.kind == ContentKind::Modpack {
                bail!("必要依賴不可為模組包");
            }
            let mut selected = None;
            let mut index = 0;
            while index < 10_000 && selected.is_none() {
                let loader = (project.kind == ContentKind::Mod).then_some(instance.loader);
                let page = client.files(project.id, index, Some(&instance.minecraft_version), loader).await?;
                selected = page.data.into_iter().find(|f| is_file_compatible(f, instance, project.kind));
                if (index + page.page_size) as u64 >= page.total_count {
                    break;
                }
                index += 50;
            }
            let Some(file) = selected else {
                bail!("找不到必要依賴「{}」的相容版本", project.name);
            };
            queue.push(InstallFile { project, file });
        }
        found.push(item);
    }
    Ok(found)
}

pub fn verify_curse_file(item: &InstallFile, data: &[u8]) -> Result<()> {
    if data.len() as u64 != item.file.file_length {
        bail!("本機檔案大小與指定版本不符");
    }
    let hashes = curse_hashes(&item.file);
    if hashes.is_empty() {
        bail!("檔案缺少驗證雜湊");
    }
    if hashes.iter().any(|h| !h.matches(data)) {
        bail!("本機檔案與選取版本不符，請下載指定版本");
    }
    Ok(())
}

/// Downloads a CurseForge file and verifies size and hashes.
pub async fn fetch_curse_file(
    client: &CurseForgeClient,
    item: &InstallFile,
    progress: impl FnMut(u64, Option<u64>) + Send,
    cancel: Option<&CancellationToken>,
) -> Result<Vec<u8>> {
    if item.file.file_length == 0 || item.file.file_length > MAX_CONTENT_SIZE {
        bail!("檔案大小不正確或超過限制");
    }
    let hashes = curse_hashes(&item.file);
    if hashes.is_empty() {
        bail!("CurseForge 檔案缺少驗證雜湊");
    }
    let url = client.download_url(&item.project, &item.file).await?;
    let data = download_content(&url, &hashes, MAX_CONTENT_SIZE, progress, cancel).await?;
    if data.len() as u64 != item.file.file_length {
        bail!("下載檔案大小與來源不符");
    }
    Ok(data)
}

/// Resolves `path` under `root`, refusing symlinks anywhere on the way.
pub fn assert_safe_destination(root: &Path, path: &str) -> Result<PathBuf> {
    safe_relative_path(path)?;
    if std::fs::symlink_metadata(root)?.file_type().is_symlink() {
        bail!("實例目錄不得為符號連結");
    }
    let mut current = root.to_path_buf();
    for part in path.split('/') {
        current = current.join(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => bail!("目標路徑包含符號連結，無法安裝"),
            _ => {}
        }
    }
    Ok(current)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct InstalledRecord {
    pub project_id: u64,
    pub file_id: u64,
    pub path: String,
    pub kind: ContentKind,
}

const METADATA: &str = ".idealauncher-content.json";

pub(crate) fn read_records(root: &Path) -> Result<Vec<InstalledRecord>> {
    let text = match std::fs::read_to_string(root.join(METADATA)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let records: Vec<InstalledRecord> =
        serde_json::from_str(&text).map_err(|_| anyhow!("內容安裝記錄格式不正確"))?;
    for record in &records {
        let folder = record.kind.folder().ok_or_else(|| anyhow!("內容安裝記錄格式不正確"))?;
        if !record.path.starts_with(&format!("{folder}/")) {
            bail!("內容安裝記錄格式不正確");
        }
        safe_relative_path(&record.path)?;
    }
    Ok(records)
}

/// Atomically replaces the installed-content index. Blocking.
pub(crate) fn write_records(root: &Path, records: &[InstalledRecord]) -> Result<()> {
    let temporary = root.join(format!(".content-index-{}.tmp", uuid::Uuid::new_v4()));
    let written = std::fs::write(&temporary, serde_json::to_vec_pretty(records)?)
        .and_then(|_| std::fs::rename(&temporary, root.join(METADATA)));
    let _ = std::fs::remove_file(&temporary);
    written?;
    Ok(())
}

struct Change {
    target: PathBuf,
    backup: Option<PathBuf>,
    installed: bool,
}

/// Moves staged files (`<staging>/<fileId>`) into the instance, replacing
/// older versions of the same projects. Rolls everything back on failure.
/// Blocking.
pub fn commit_content_files(root: &Path, staging: &Path, items: &[InstallFile]) -> Result<()> {
    let mut records = read_records(root)?;
    let mut changes: Vec<Change> = vec![];
    let result = (|| -> Result<()> {
        let mut planned = HashSet::new();
        for item in items {
            let folder = item.project.kind.folder().ok_or_else(|| anyhow!("模組包必須安裝為新實例"))?;
            if item.file.file_name.contains('/') {
                bail!("下載檔案名稱重複或不正確");
            }
            let path = format!("{folder}/{}", safe_relative_path(&item.file.file_name)?);
            if !planned.insert(path.to_lowercase()) {
                bail!("下載檔案名稱重複或不正確");
            }
            if records
                .iter()
                .any(|r| r.project_id != item.project.id && r.path.to_lowercase() == path.to_lowercase())
            {
                bail!("檔名與另一個已安裝專案衝突");
            }
            let obsolete: Vec<String> = records
                .iter()
                .filter(|r| r.project_id == item.project.id && r.path != path)
                .map(|r| r.path.clone())
                .collect();
            for old in obsolete {
                let target = assert_safe_destination(root, &old)?;
                let backup = staging.join(format!("backup-{}", uuid::Uuid::new_v4()));
                match std::fs::rename(&target, &backup) {
                    Ok(()) => changes.push(Change { target, backup: Some(backup), installed: false }),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
            let target = assert_safe_destination(root, &path)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let backup = staging.join(format!("backup-{}", uuid::Uuid::new_v4()));
            let backup = match std::fs::rename(&target, &backup) {
                Ok(()) => Some(backup),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(e.into()),
            };
            changes.push(Change { target: target.clone(), backup, installed: false });
            std::fs::rename(staging.join(item.file.id.to_string()), &target)?;
            changes.last_mut().unwrap().installed = true;
            records.retain(|r| r.project_id != item.project.id);
            records.push(InstalledRecord {
                project_id: item.project.id,
                file_id: item.file.id,
                path,
                kind: item.project.kind,
            });
        }
        write_records(root, &records)
    })();
    if result.is_err() {
        for change in changes.into_iter().rev() {
            if change.installed {
                let _ = std::fs::remove_file(&change.target);
            }
            if let Some(backup) = change.backup {
                let _ = std::fs::rename(backup, &change.target);
            }
        }
    }
    result
}

pub type FetchFile = Arc<dyn Fn(InstallFile, Box<dyn FnMut(u64) + Send>) -> BoxFuture<'static, Result<Vec<u8>>> + Send + Sync>;
pub type BytesFn = Arc<dyn Fn(u64, u64, String, usize, usize) + Send + Sync>;

pub struct PopulateOptions {
    pub concurrency: usize,
    pub cancel: CancellationToken,
    pub curse_files: Vec<InstallFile>,
    pub on_bytes: BytesFn,
    pub fetch_file: FetchFile,
}

/// Downloads every pack file into `destination`, then extracts overrides.
pub async fn populate_pack(archive: &Path, plan: &PackPlan, destination: &Path, options: PopulateOptions) -> Result<()> {
    tokio::fs::create_dir_all(destination).await?;
    let count = plan.curse_files.len() + plan.remote_files.len();
    let total_bytes: u64 = options.curse_files.iter().map(|i| i.file.file_length).sum::<u64>()
        + plan.remote_files.iter().map(|f| f.file_size).sum::<u64>();
    let state = Arc::new(Mutex::new((HashMap::<String, u64>::new(), 0usize, HashSet::<String>::new())));
    let report = {
        let state = state.clone();
        let on_bytes = options.on_bytes.clone();
        move |key: String, received: u64, name: String| {
            let (sum, done) = {
                let mut s = state.lock().unwrap();
                s.0.insert(key, received);
                (s.0.values().sum::<u64>(), s.1)
            };
            on_bytes(sum, total_bytes, name, done, count);
        }
    };
    let reserve = |state: &Arc<Mutex<(HashMap<String, u64>, usize, HashSet<String>)>>, path: &Path| -> Result<()> {
        if !state.lock().unwrap().2.insert(path.to_string_lossy().to_lowercase()) {
            bail!("模組包檔案路徑重複");
        }
        Ok(())
    };
    let inventory = Arc::new(Mutex::new(Vec::<InstalledRecord>::new()));
    let mut curse = vec![];
    for reference in &plan.curse_files {
        let item = options
            .curse_files
            .iter()
            .find(|i| i.file.id == reference.file_id && i.project.id == reference.project_id)
            .cloned()
            .ok_or_else(|| anyhow!("模組包檔案資訊不完整"))?;
        curse.push(item);
    }
    crate::util::parallel_each(curse, options.concurrency, Some(&options.cancel), |item, _| {
        let report = report.clone();
        let state = state.clone();
        let inventory = inventory.clone();
        let fetch = options.fetch_file.clone();
        async move {
            let folder = item.project.kind.folder().ok_or_else(|| anyhow!("模組包內不得包含其他模組包"))?;
            let filename = safe_relative_path(&item.file.file_name)?.to_string();
            if filename.contains('/') {
                bail!("檔案名稱不正確");
            }
            let target = destination.join(folder).join(&filename);
            reserve(&state, &target)?;
            let key = format!("curse:{}", item.file.id);
            let name = item.file.file_name.clone();
            let data = fetch(item.clone(), Box::new(move |r| report(key.clone(), r, name.clone()))).await?;
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&target, data).await?;
            state.lock().unwrap().1 += 1;
            inventory.lock().unwrap().push(InstalledRecord {
                project_id: item.project.id,
                file_id: item.file.id,
                path: format!("{folder}/{filename}"),
                kind: item.project.kind,
            });
            Ok(())
        }
    })
    .await?;
    crate::util::parallel_each(plan.remote_files.clone(), options.concurrency, Some(&options.cancel), |file, _| {
        let report = report.clone();
        let state = state.clone();
        let cancel = options.cancel.clone();
        async move {
            let target = destination.join(safe_relative_path(&file.path)?);
            reserve(&state, &target)?;
            let mut data = None;
            let mut failure = None;
            for url in &file.downloads {
                let key = format!("remote:{}", file.path);
                let name = file.path.clone();
                let report = report.clone();
                match download_content(url, &file.hashes, MAX_CONTENT_SIZE, move |r, _| report(key.clone(), r, name.clone()), Some(&cancel)).await {
                    Ok(d) if d.len() as u64 == file.file_size => {
                        data = Some(d);
                        break;
                    }
                    Ok(_) => failure = Some(anyhow!("模組包檔案大小驗證失敗")),
                    Err(e) => {
                        if crate::util::is_canceled(&e) {
                            return Err(e);
                        }
                        failure = Some(e)
                    }
                }
            }
            let data = data.ok_or_else(|| failure.unwrap_or_else(|| anyhow!("無法下載模組包內容")))?;
            if let Some(parent) = target.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&target, data).await?;
            state.lock().unwrap().1 += 1;
            Ok(())
        }
    })
    .await?;
    crate::util::check_cancel(&options.cancel)?;
    {
        let (archive, plan, destination) = (archive.to_path_buf(), plan.clone(), destination.to_path_buf());
        tokio::task::spawn_blocking(move || extract_pack_overrides(&archive, &plan, &destination)).await??;
    }
    let done_bytes = state.lock().unwrap().0.values().sum::<u64>();
    (options.on_bytes)(done_bytes, total_bytes, String::new(), count, count);
    let inventory = inventory.lock().unwrap().clone();
    if !inventory.is_empty() {
        tokio::fs::write(destination.join(METADATA), serde_json::to_vec_pretty(&inventory)?).await?;
    }
    Ok(())
}

/// Builds the restricted (manual download) file list.
pub fn restricted_downloads(files: &[InstallFile], received: &HashMap<u64, PathBuf>) -> Result<Vec<RestrictedDownload>> {
    let mut seen = HashSet::new();
    let mut out = vec![];
    for item in files.iter().filter(|i| !i.project.available) {
        if !seen.insert(item.file.id) {
            continue;
        }
        out.push(RestrictedDownload {
            project_id: item.project.id,
            file_id: item.file.id,
            project_name: item.project.name.clone(),
            file_name: item.file.file_name.clone(),
            version: item.file.display_name.clone(),
            url: official_download_url(&item.project.website_url, item.file.id)?,
            received: received.contains_key(&item.file.id),
        });
    }
    Ok(out)
}

pub fn official_download_url(website: &str, file_id: u64) -> Result<String> {
    let mut url = url::Url::parse(website).map_err(|_| anyhow!("CurseForge 專案網址不正確"))?;
    if url.scheme() != "https" || !matches!(url.host_str(), Some("curseforge.com" | "www.curseforge.com")) {
        bail!("CurseForge 專案網址不正確");
    }
    let path = format!("{}/download/{file_id}", url.path().trim_end_matches('/'));
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn item(project_id: u64, file_id: u64, name: &str, data: &[u8], available: bool) -> InstallFile {
        InstallFile {
            project: ContentProject {
                id: project_id,
                name: format!("P{project_id}"),
                slug: String::new(),
                zh_name: None,
                summary: String::new(),
                kind: ContentKind::Mod,
                authors: vec![],
                icon: None,
                website_url: format!("https://www.curseforge.com/minecraft/mc-mods/p{project_id}"),
                downloads: 0,
                available,
            },
            file: ContentFile {
                id: file_id,
                mod_id: project_id,
                display_name: name.into(),
                file_name: name.into(),
                game_versions: vec!["1.20.1".into(), "Fabric".into()],
                release_type: 1,
                file_date: String::new(),
                file_length: data.len() as u64,
                is_available: true,
                download_url: None,
                hashes: vec![FileHash { algo: 1, value: crate::util::sha1_hex(data) }],
                dependencies: vec![],
            },
        }
    }

    #[test]
    fn commits_and_replaces_versions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("inst");
        let staging = root.join(".stage");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("10"), b"v1").unwrap();
        commit_content_files(&root, &staging, &[item(1, 10, "a-1.jar", b"v1", true)]).unwrap();
        assert_eq!(std::fs::read(root.join("mods/a-1.jar")).unwrap(), b"v1");

        std::fs::write(staging.join("11"), b"v2").unwrap();
        commit_content_files(&root, &staging, &[item(1, 11, "a-2.jar", b"v2", true)]).unwrap();
        assert!(!root.join("mods/a-1.jar").exists());
        let records = read_records(&root).unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].file_id, 11);

        // Conflicting name with another project rolls back.
        std::fs::write(staging.join("20"), b"x").unwrap();
        std::fs::write(staging.join("21"), b"y").unwrap();
        let err = commit_content_files(
            &root,
            &staging,
            &[item(2, 20, "b.jar", b"x", true), item(3, 21, "a-2.jar", b"y", true)],
        );
        assert!(err.is_err());
        assert!(!root.join("mods/b.jar").exists());
        assert_eq!(std::fs::read(root.join("mods/a-2.jar")).unwrap(), b"v2");
    }

    #[test]
    fn verifies_local_files_and_builds_manual_list() {
        let i = item(5, 50, "r.jar", b"data", false);
        assert!(verify_curse_file(&i, b"data").is_ok());
        assert!(verify_curse_file(&i, b"datb").is_err());
        let list = restricted_downloads(&[i.clone(), i], &HashMap::new()).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].url, "https://www.curseforge.com/minecraft/mc-mods/p5/download/50");
        assert!(official_download_url("https://evil.com/x", 1).is_err());
    }
}
