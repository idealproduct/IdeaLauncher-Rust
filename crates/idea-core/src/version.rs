//! Minecraft version manifest and version JSON resolution.
//!
//! Replaces `@xmcl/installer.getVersionList` and `@xmcl/core.Version.parse`:
//! it follows `inheritsFrom` chains, evaluates library/argument rules for the
//! current platform and produces a flat [`ResolvedVersion`].

use anyhow::{anyhow, bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tokio_util::sync::CancellationToken;

pub const VERSION_MANIFEST_URL: &str =
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json";
pub const LIBRARIES_URL: &str = "https://libraries.minecraft.net/";
pub const RESOURCES_URL: &str = "https://resources.download.minecraft.net";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MinecraftVersion {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub url: String,
    pub time: String,
    pub release_time: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha1: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionList {
    pub latest: Value,
    pub versions: Vec<MinecraftVersion>,
}

pub async fn get_version_list(cancel: Option<&CancellationToken>) -> Result<VersionList> {
    crate::http::get_json(VERSION_MANIFEST_URL, cancel)
        .await
        .context("無法取得 Minecraft 版本清單")
}

// ---------------------------------------------------------------- platform --

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Platform {
    pub name: &'static str,
    pub arch: &'static str,
}

impl Platform {
    pub fn current() -> Self {
        let name = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "osx"
        } else {
            "linux"
        };
        let arch = if cfg!(target_arch = "aarch64") {
            "arm64"
        } else if cfg!(target_arch = "x86") {
            "x86"
        } else {
            "x64"
        };
        Self { name, arch }
    }
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct Rule {
    pub action: String,
    #[serde(default)]
    pub os: Option<OsRule>,
    #[serde(default)]
    pub features: Option<serde_json::Map<String, Value>>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct OsRule {
    pub name: Option<String>,
    pub arch: Option<String>,
    pub version: Option<String>,
}

/// Mojang rule semantics: disallowed by default when rules exist; the last
/// matching rule wins. Feature-gated rules never match (no demo/quick play).
pub fn rules_allow(rules: &[Rule], platform: Platform) -> bool {
    if rules.is_empty() {
        return true;
    }
    let mut allowed = false;
    for rule in rules {
        let mut matches = true;
        if let Some(os) = &rule.os {
            if let Some(name) = &os.name {
                matches &= name == platform.name;
            }
            if let Some(arch) = &os.arch {
                matches &= match arch.as_str() {
                    "x86" => platform.arch == "x86",
                    "x64" | "x86_64" | "amd64" => platform.arch == "x64",
                    "arm64" | "aarch64" => platform.arch == "arm64",
                    other => other == platform.arch,
                };
            }
            if let Some(version) = &os.version {
                // Only used for old OS X / Windows 10 tweaks; best-effort check.
                if let Ok(re) = regex::Regex::new(version) {
                    matches &= re.is_match(&os_version());
                }
            }
        }
        if let Some(features) = &rule.features {
            matches &= features.values().all(|v| v == &Value::Bool(false));
        }
        if matches {
            allowed = rule.action == "allow";
        }
    }
    allowed
}

fn os_version() -> String {
    if cfg!(windows) {
        "10.0".into()
    } else {
        String::new()
    }
}

// ----------------------------------------------------------------- library --

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Artifact {
    pub path: String,
    pub url: String,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedLibrary {
    pub name: String,
    pub download: Artifact,
    pub is_native: bool,
    pub extract_exclude: Vec<String>,
}

/// `group:artifact:version[:classifier][@ext]` → maven relative path.
pub fn maven_path(name: &str) -> Result<String> {
    let (coords, ext) = match name.split_once('@') {
        Some((c, e)) => (c, e),
        None => (name, "jar"),
    };
    let parts: Vec<&str> = coords.split(':').collect();
    if parts.len() < 3 || parts.iter().any(|p| p.is_empty()) {
        bail!("無效的函式庫名稱：{name}");
    }
    let group = parts[0].replace('.', "/");
    let (artifact, version) = (parts[1], parts[2]);
    let file = match parts.get(3) {
        Some(classifier) => format!("{artifact}-{version}-{classifier}.{ext}"),
        None => format!("{artifact}-{version}.{ext}"),
    };
    Ok(format!("{group}/{artifact}/{version}/{file}"))
}

fn library_key(name: &str) -> String {
    // group:artifact[:classifier] identifies a library across versions.
    let coords = name.split('@').next().unwrap_or(name);
    let parts: Vec<&str> = coords.split(':').collect();
    match parts.len() {
        0..=2 => coords.to_string(),
        3 => format!("{}:{}", parts[0], parts[1]),
        _ => format!("{}:{}:{}", parts[0], parts[1], parts[3..].join(":")),
    }
}

fn resolve_library(raw: &Value, platform: Platform) -> Result<Option<ResolvedLibrary>> {
    let name = raw
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| anyhow!("函式庫缺少名稱"))?
        .to_string();
    let rules: Vec<Rule> = match raw.get("rules") {
        Some(rules) => serde_json::from_value(rules.clone())?,
        None => vec![],
    };
    if !rules_allow(&rules, platform) {
        return Ok(None);
    }
    // 1.19+ ship per-arch native jars as plain libraries; keep the right ones.
    if let Some(classifier) = name.split(':').nth(3) {
        if classifier.starts_with("natives-") {
            let wrong_arch = match platform.arch {
                "x64" => classifier.ends_with("-arm64") || classifier.ends_with("-x86"),
                "arm64" => classifier.ends_with("-x86"),
                "x86" => classifier.ends_with("-arm64"),
                _ => false,
            };
            if wrong_arch {
                return Ok(None);
            }
        }
    }
    let extract_exclude = raw
        .pointer("/extract/exclude")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|v| v.as_str().map(String::from)).collect())
        .unwrap_or_default();

    if let Some(natives) = raw.get("natives").and_then(Value::as_object) {
        let Some(classifier) = natives.get(platform_native_name(platform)).and_then(Value::as_str) else {
            return Ok(None);
        };
        let bits = if platform.arch == "x86" { "32" } else { "64" };
        let classifier = classifier.replace("${arch}", bits);
        let download = match raw.pointer("/downloads/classifiers").and_then(|c| c.get(&classifier)) {
            Some(artifact) => serde_json::from_value::<Artifact>(artifact.clone())?,
            None => {
                let base = raw.get("url").and_then(Value::as_str).unwrap_or(LIBRARIES_URL);
                let path = maven_path(&format!("{name}:{classifier}"))?;
                Artifact { url: join_url(base, &path), path, sha1: None, size: None }
            }
        };
        return Ok(Some(ResolvedLibrary { name, download, is_native: true, extract_exclude }));
    }

    let download = match raw.pointer("/downloads/artifact") {
        Some(artifact) if !artifact.is_null() => {
            let mut a: Artifact = serde_json::from_value(artifact.clone())?;
            if a.path.is_empty() {
                a.path = maven_path(&name)?;
            }
            a
        }
        _ => {
            let path = maven_path(&name)?;
            let base = raw.get("url").and_then(Value::as_str).unwrap_or(LIBRARIES_URL);
            Artifact {
                url: join_url(base, &path),
                path,
                sha1: raw.get("sha1").and_then(Value::as_str).map(String::from),
                size: raw.get("size").and_then(Value::as_u64),
            }
        }
    };
    Ok(Some(ResolvedLibrary { name, download, is_native: false, extract_exclude }))
}

fn platform_native_name(platform: Platform) -> &'static str {
    platform.name
}

pub fn join_url(base: &str, path: &str) -> String {
    if base.ends_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

// --------------------------------------------------------------- arguments --

/// Flattens an `arguments.game` / `arguments.jvm` array for this platform.
pub fn flatten_arguments(values: &[Value], platform: Platform) -> Result<Vec<String>> {
    let mut out = vec![];
    for value in values {
        match value {
            Value::String(s) => out.push(s.clone()),
            Value::Object(obj) => {
                let rules: Vec<Rule> = match obj.get("rules") {
                    Some(r) => serde_json::from_value(r.clone())?,
                    None => vec![],
                };
                if !rules_allow(&rules, platform) {
                    continue;
                }
                match obj.get("value") {
                    Some(Value::String(s)) => out.push(s.clone()),
                    Some(Value::Array(a)) => out.extend(a.iter().filter_map(|v| v.as_str().map(String::from))),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

// ----------------------------------------------------------------- version --

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AssetIndexInfo {
    pub id: String,
    pub sha1: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub total_size: u64,
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct ResolvedVersion {
    pub id: String,
    pub minecraft_directory: PathBuf,
    /// The vanilla version at the root of the inheritance chain.
    pub minecraft_version: String,
    /// Version id whose `<id>.jar` is the game client.
    pub client_jar: String,
    pub main_class: String,
    pub libraries: Vec<ResolvedLibrary>,
    pub asset_index: Option<AssetIndexInfo>,
    pub assets: String,
    pub game_arguments: Vec<String>,
    pub jvm_arguments: Vec<String>,
    /// True when the chain only had the legacy `minecraftArguments` string.
    pub legacy_arguments: bool,
    pub java_major_version: Option<u32>,
    pub version_type: String,
    pub logging_argument: Option<(String, Artifact)>,
    /// The game understands `--quickPlayMultiplayer` (1.20+).
    pub quick_play_multiplayer: bool,
}

impl ResolvedVersion {
    pub fn client_jar_path(&self) -> PathBuf {
        self.minecraft_directory
            .join("versions")
            .join(&self.client_jar)
            .join(format!("{}.jar", self.client_jar))
    }
    pub fn library_path(&self, library: &ResolvedLibrary) -> PathBuf {
        self.minecraft_directory.join("libraries").join(&library.download.path)
    }
}

pub fn version_json_path(root: &Path, id: &str) -> PathBuf {
    root.join("versions").join(id).join(format!("{id}.json"))
}

pub async fn read_version_json(root: &Path, id: &str) -> Result<Value> {
    validate_version_id(id)?;
    let path = version_json_path(root, id);
    let text = tokio::fs::read_to_string(&path)
        .await
        .with_context(|| format!("找不到版本設定：{}", path.display()))?;
    Ok(serde_json::from_str(&text)?)
}

pub fn validate_version_id(id: &str) -> Result<()> {
    if id.is_empty()
        || id.len() > 200
        || id.contains(['/', '\\', '\0', ':'])
        || id == "."
        || id == ".."
    {
        bail!("版本 ID 不正確：{id}");
    }
    Ok(())
}

/// Resolves a version and its `inheritsFrom` parents from `<root>/versions`.
pub async fn resolve_version(root: &Path, id: &str) -> Result<ResolvedVersion> {
    let mut chain = vec![];
    let mut seen = HashSet::new();
    let mut current = id.to_string();
    loop {
        if !seen.insert(current.clone()) || chain.len() > 10 {
            bail!("版本繼承鏈異常：{id}");
        }
        let json = read_version_json(root, &current).await?;
        let parent = json.get("inheritsFrom").and_then(Value::as_str).map(String::from);
        chain.push(json);
        match parent {
            Some(p) => current = p,
            None => break,
        }
    }
    resolve_chain(root, &chain, Platform::current())
}

/// `chain[0]` is the requested version, the last element the root parent.
pub fn resolve_chain(root: &Path, chain: &[Value], platform: Platform) -> Result<ResolvedVersion> {
    let top = chain.first().ok_or_else(|| anyhow!("空的版本資料"))?;
    let base = chain.last().unwrap();
    let id = top.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
    let get = |key: &str| chain.iter().find_map(|v| v.get(key).filter(|x| !x.is_null()).cloned());

    let main_class = get("mainClass")
        .and_then(|v| v.as_str().map(String::from))
        .ok_or_else(|| anyhow!("版本 {id} 缺少 mainClass"))?;
    let minecraft_version = base.get("id").and_then(Value::as_str).unwrap_or(&id).to_string();
    let client_jar = chain
        .iter()
        .find_map(|v| v.get("jar").and_then(Value::as_str).map(String::from))
        .unwrap_or_else(|| minecraft_version.clone());

    // Child libraries override parent ones with the same group:artifact.
    let mut libraries = vec![];
    let mut keys = HashSet::new();
    for json in chain {
        for raw in json.get("libraries").and_then(Value::as_array).into_iter().flatten() {
            if let Some(lib) = resolve_library(raw, platform)? {
                let key = format!("{}#{}", library_key(&lib.name), lib.is_native);
                if keys.insert(key) {
                    libraries.push(lib);
                }
            }
        }
    }

    // Arguments: parents first, children appended.
    let mut game_arguments = vec![];
    let mut jvm_arguments = vec![];
    let mut has_modern = false;
    for json in chain.iter().rev() {
        if let Some(args) = json.get("arguments") {
            has_modern = true;
            if let Some(game) = args.get("game").and_then(Value::as_array) {
                game_arguments.extend(flatten_arguments(game, platform)?);
            }
            if let Some(jvm) = args.get("jvm").and_then(Value::as_array) {
                jvm_arguments.extend(flatten_arguments(jvm, platform)?);
            }
        }
    }
    let quick_play_multiplayer = chain.iter().any(|json| {
        json.pointer("/arguments/game")
            .and_then(Value::as_array)
            .is_some_and(|args| args.iter().any(|a| a.to_string().contains("\"--quickPlayMultiplayer\"")))
    });
    let legacy = chain
        .iter()
        .find_map(|v| v.get("minecraftArguments").and_then(Value::as_str).map(String::from));
    let legacy_arguments = !has_modern || (legacy.is_some() && game_arguments.is_empty());
    if let Some(legacy) = legacy {
        if game_arguments.is_empty() {
            game_arguments = legacy.split_whitespace().map(String::from).collect();
        }
    }
    if jvm_arguments.is_empty() {
        jvm_arguments = vec![
            "-Djava.library.path=${natives_directory}".into(),
            "-cp".into(),
            "${classpath}".into(),
        ];
    }

    let asset_index: Option<AssetIndexInfo> = match get("assetIndex") {
        Some(v) => Some(serde_json::from_value(v)?),
        None => None,
    };
    let assets = get("assets")
        .and_then(|v| v.as_str().map(String::from))
        .or_else(|| asset_index.as_ref().map(|a| a.id.clone()))
        .unwrap_or_else(|| "legacy".into());
    let java_major_version = get("javaVersion")
        .and_then(|v| v.get("majorVersion").and_then(Value::as_u64))
        .map(|v| v as u32);
    let version_type = get("type").and_then(|v| v.as_str().map(String::from)).unwrap_or_else(|| "release".into());
    let logging_argument = get("logging").and_then(|logging| {
        let client = logging.get("client")?;
        let argument = client.get("argument")?.as_str()?.to_string();
        let file = client.get("file")?;
        let id = file.get("id")?.as_str()?.to_string();
        Some((
            argument,
            Artifact {
                path: id,
                url: file.get("url")?.as_str()?.to_string(),
                sha1: file.get("sha1").and_then(Value::as_str).map(String::from),
                size: file.get("size").and_then(Value::as_u64),
            },
        ))
    });

    Ok(ResolvedVersion {
        id,
        minecraft_directory: root.to_path_buf(),
        minecraft_version,
        client_jar,
        main_class,
        libraries,
        asset_index,
        assets,
        game_arguments,
        jvm_arguments,
        legacy_arguments,
        java_major_version,
        version_type,
        logging_argument,
        quick_play_multiplayer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const WIN: Platform = Platform { name: "windows", arch: "x64" };

    #[test]
    fn maven_paths() {
        assert_eq!(
            maven_path("net.fabricmc:fabric-loader:0.16.0").unwrap(),
            "net/fabricmc/fabric-loader/0.16.0/fabric-loader-0.16.0.jar"
        );
        assert_eq!(
            maven_path("de.oceanlabs.mcp:mcp_config:1.20.1-20230612.114412@zip").unwrap(),
            "de/oceanlabs/mcp/mcp_config/1.20.1-20230612.114412/mcp_config-1.20.1-20230612.114412.zip"
        );
        assert_eq!(
            maven_path("org.lwjgl:lwjgl:3.3.1:natives-windows").unwrap(),
            "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-windows.jar"
        );
        assert!(maven_path("bad").is_err());
    }

    #[test]
    fn evaluates_rules() {
        let rules: Vec<Rule> = serde_json::from_value(json!([
            {"action": "allow"},
            {"action": "disallow", "os": {"name": "osx"}}
        ]))
        .unwrap();
        assert!(rules_allow(&rules, WIN));
        assert!(!rules_allow(&rules, Platform { name: "osx", arch: "x64" }));
        let feature: Vec<Rule> =
            serde_json::from_value(json!([{"action": "allow", "features": {"is_demo_user": true}}])).unwrap();
        assert!(!rules_allow(&feature, WIN));
    }

    #[test]
    fn resolves_inheritance() {
        let vanilla = json!({
            "id": "1.20.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "assetIndex": {"id": "5", "sha1": "abc", "size": 1, "totalSize": 2, "url": "https://x/5.json"},
            "assets": "5",
            "javaVersion": {"majorVersion": 17},
            "arguments": {
                "game": ["--username", "${auth_player_name}", {"rules": [{"action": "allow", "features": {"is_demo_user": true}}], "value": "--demo"}],
                "jvm": [{"rules": [{"action": "allow", "os": {"name": "windows"}}], "value": "-XX:HeapDumpPath=x"}, "-cp", "${classpath}"]
            },
            "libraries": [
                {"name": "com.mojang:logging:1.1.1", "downloads": {"artifact": {"path": "com/mojang/logging/1.1.1/logging-1.1.1.jar", "url": "https://l/a.jar", "sha1": "1", "size": 3}}},
                {"name": "org.ow2.asm:asm:9.3", "downloads": {"artifact": {"path": "org/ow2/asm/asm/9.3/asm-9.3.jar", "url": "https://l/asm.jar", "sha1": "2", "size": 3}}},
                {"name": "org.lwjgl:lwjgl:3.3.1:natives-windows-arm64", "downloads": {"artifact": {"path": "p", "url": "u", "sha1": "3", "size": 1}}, "rules": [{"action": "allow", "os": {"name": "windows"}}]},
                {"name": "org.lwjgl:lwjgl:3.3.1:natives-macos", "downloads": {"artifact": {"path": "p2", "url": "u", "sha1": "3", "size": 1}}, "rules": [{"action": "allow", "os": {"name": "osx"}}]}
            ]
        });
        let fabric = json!({
            "id": "fabric-loader-0.16.0-1.20.1",
            "inheritsFrom": "1.20.1",
            "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
            "arguments": {"game": [], "jvm": ["-DFabricMcEmu= net.minecraft.client.main.Main "]},
            "libraries": [
                {"name": "org.ow2.asm:asm:9.6", "url": "https://maven.fabricmc.net/", "sha1": "aa", "size": 5},
                {"name": "net.fabricmc:fabric-loader:0.16.0", "url": "https://maven.fabricmc.net/"}
            ]
        });
        let v = resolve_chain(Path::new("/mc"), &[fabric, vanilla], WIN).unwrap();
        assert_eq!(v.main_class, "net.fabricmc.loader.impl.launch.knot.KnotClient");
        assert_eq!(v.minecraft_version, "1.20.1");
        assert_eq!(v.client_jar, "1.20.1");
        assert_eq!(v.java_major_version, Some(17));
        let names: Vec<_> = v.libraries.iter().map(|l| l.name.as_str()).collect();
        assert_eq!(names, vec!["org.ow2.asm:asm:9.6", "net.fabricmc:fabric-loader:0.16.0", "com.mojang:logging:1.1.1"]);
        assert_eq!(v.libraries[0].download.url, "https://maven.fabricmc.net/org/ow2/asm/asm/9.6/asm-9.6.jar");
        assert_eq!(v.game_arguments, vec!["--username", "${auth_player_name}"]);
        assert_eq!(v.jvm_arguments[0], "-XX:HeapDumpPath=x");
        assert_eq!(v.jvm_arguments.last().unwrap(), "-DFabricMcEmu= net.minecraft.client.main.Main ");
        assert!(!v.legacy_arguments);
    }

    #[test]
    fn resolves_legacy_natives() {
        let legacy = json!({
            "id": "1.8.9",
            "mainClass": "net.minecraft.client.main.Main",
            "minecraftArguments": "--username ${auth_player_name} --version ${version_name}",
            "libraries": [{
                "name": "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209",
                "natives": {"windows": "natives-windows-${arch}"},
                "extract": {"exclude": ["META-INF/"]},
                "downloads": {"classifiers": {"natives-windows-64": {"path": "n.jar", "url": "https://l/n.jar", "sha1": "s", "size": 1}}}
            }]
        });
        let v = resolve_chain(Path::new("/mc"), &[legacy], WIN).unwrap();
        assert!(v.legacy_arguments);
        assert_eq!(v.game_arguments.len(), 4);
        assert!(v.libraries[0].is_native);
        assert_eq!(v.libraries[0].download.path, "n.jar");
        assert_eq!(v.libraries[0].extract_exclude, vec!["META-INF/"]);
        assert!(v.jvm_arguments.contains(&"${classpath}".to_string()));
    }
}
