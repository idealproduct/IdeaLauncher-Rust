//! Builds the Java command line for a resolved version (replaces `@xmcl/core.launch`).

use crate::version::ResolvedVersion;
use anyhow::{Context, Result};
use md5::Digest;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct GameProfile {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone)]
pub struct LaunchOptions {
    pub game_path: PathBuf,
    pub java_path: PathBuf,
    pub profile: GameProfile,
    pub access_token: String,
    pub user_type: String,
    pub xuid: Option<String>,
    pub launcher_name: String,
    pub launcher_version: String,
    pub min_memory: i64,
    pub max_memory: i64,
    pub extra_jvm_args: Vec<String>,
    /// Appended after the version's game arguments (e.g. joining a server).
    pub extra_game_args: Vec<String>,
}

/// Offline UUID compatible with vanilla servers: md5("OfflinePlayer:<name>") v3.
pub fn offline_uuid(name: &str) -> String {
    let mut hash: [u8; 16] = md5::Md5::digest(format!("OfflinePlayer:{name}").as_bytes()).into();
    hash[6] = (hash[6] & 0x0f) | 0x30;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    let hex = hex::encode(hash);
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..])
}

pub fn natives_directory(version: &ResolvedVersion) -> PathBuf {
    version
        .minecraft_directory
        .join("versions")
        .join(&version.id)
        .join(format!("{}-natives", version.id))
}

/// Extracts legacy native libraries into the natives directory.
pub fn extract_natives(version: &ResolvedVersion) -> Result<PathBuf> {
    let dir = natives_directory(version);
    std::fs::create_dir_all(&dir)?;
    for library in version.libraries.iter().filter(|l| l.is_native) {
        let path = version.library_path(library);
        let file = std::fs::File::open(&path).with_context(|| format!("找不到原生函式庫 {}", path.display()))?;
        let mut archive = zip::ZipArchive::new(file)?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            let name = entry.name().to_string();
            if entry.is_dir()
                || name.starts_with("META-INF/")
                || library.extract_exclude.iter().any(|ex| name.starts_with(ex.as_str()))
            {
                continue;
            }
            let Some(relative) = entry.enclosed_name() else { continue };
            let target = dir.join(relative);
            if target.is_file() && std::fs::metadata(&target).map(|m| m.len()).unwrap_or(0) == entry.size() {
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut data = Vec::new();
            entry.read_to_end(&mut data)?;
            std::fs::write(&target, data)?;
        }
    }
    Ok(dir)
}

pub fn classpath(version: &ResolvedVersion) -> Vec<PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut out = vec![];
    for library in version.libraries.iter().filter(|l| !l.is_native) {
        let path = version.library_path(library);
        if seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out.push(version.client_jar_path());
    out
}

/// Produces `[jvm args..., main class, game args...]`.
pub fn build_arguments(
    version: &ResolvedVersion,
    options: &LaunchOptions,
    natives_dir: &Path,
    game_assets: &Path,
) -> Vec<String> {
    let separator = if cfg!(windows) { ";" } else { ":" };
    let classpath = classpath(version)
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(separator);
    let root = &version.minecraft_directory;
    let assets_root = root.join("assets");
    let mut vars: HashMap<&str, String> = HashMap::new();
    vars.insert("auth_player_name", options.profile.name.clone());
    vars.insert("version_name", version.id.clone());
    vars.insert("game_directory", options.game_path.to_string_lossy().into_owned());
    vars.insert("assets_root", assets_root.to_string_lossy().into_owned());
    vars.insert("game_assets", game_assets.to_string_lossy().into_owned());
    vars.insert("assets_index_name", version.assets.clone());
    vars.insert("auth_uuid", options.profile.id.replace('-', ""));
    vars.insert("auth_access_token", options.access_token.clone());
    vars.insert("auth_session", options.access_token.clone());
    vars.insert("auth_xuid", options.xuid.clone().unwrap_or_else(|| "0".into()));
    vars.insert("clientid", "0".into());
    vars.insert("user_type", options.user_type.clone());
    vars.insert("user_properties", "{}".into());
    vars.insert("version_type", version.version_type.clone());
    vars.insert("natives_directory", natives_dir.to_string_lossy().into_owned());
    vars.insert("launcher_name", options.launcher_name.clone());
    vars.insert("launcher_version", options.launcher_version.clone());
    vars.insert("classpath", classpath);
    vars.insert("classpath_separator", separator.into());
    vars.insert("library_directory", root.join("libraries").to_string_lossy().into_owned());
    vars.insert("primary_jar_name", format!("{}.jar", version.client_jar));
    vars.insert("resolution_width", "854".into());
    vars.insert("resolution_height", "480".into());

    let replace = |arg: &str| -> String {
        let mut out = arg.to_string();
        for (key, value) in &vars {
            let token = format!("${{{key}}}");
            if out.contains(&token) {
                out = out.replace(&token, value);
            }
        }
        out
    };

    let mut args = vec![
        format!("-Xms{}M", options.min_memory),
        format!("-Xmx{}M", options.max_memory),
        format!("-Dminecraft.launcher.brand={}", options.launcher_name),
        format!("-Dminecraft.launcher.version={}", options.launcher_version),
        format!("-Dminecraft.client.jar={}", version.client_jar_path().to_string_lossy()),
    ];
    if cfg!(target_os = "macos") {
        args.push("-XstartOnFirstThread".into());
    }
    args.extend(options.extra_jvm_args.iter().cloned());
    for jvm in &version.jvm_arguments {
        // Skip brand args already provided above.
        if jvm.starts_with("-Dminecraft.launcher.brand") || jvm.starts_with("-Dminecraft.launcher.version") {
            continue;
        }
        args.push(replace(jvm));
    }
    args.push(version.main_class.clone());
    for game in &version.game_arguments {
        args.push(replace(game));
    }
    args.extend(options.extra_game_args.iter().cloned());
    args
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::version::{resolve_chain, Platform};
    use serde_json::json;

    #[test]
    fn offline_uuid_matches_vanilla() {
        // Known value for "Notch" offline mode.
        assert_eq!(offline_uuid("Notch"), "b50ad385-829d-3141-a216-7e7d7539ba7f");
    }

    #[test]
    fn builds_arguments() {
        let json = json!({
            "id": "1.20.1",
            "type": "release",
            "mainClass": "net.minecraft.client.main.Main",
            "assets": "5",
            "arguments": {
                "game": ["--username", "${auth_player_name}", "--uuid", "${auth_uuid}", "--assetIndex", "${assets_index_name}"],
                "jvm": ["-Djava.library.path=${natives_directory}", "-Dminecraft.launcher.brand=${launcher_name}", "-cp", "${classpath}"]
            },
            "libraries": [{"name": "a:b:1", "downloads": {"artifact": {"path": "a/b/1/b-1.jar", "url": "u", "sha1": "s", "size": 1}}}]
        });
        let version = resolve_chain(Path::new("/mc"), &[json], Platform { name: "windows", arch: "x64" }).unwrap();
        let options = LaunchOptions {
            game_path: "/mc/instances/x".into(),
            java_path: "java".into(),
            profile: GameProfile { id: "b50ad385-829d-3141-a216-7e7d7539ba7f".into(), name: "Steve".into() },
            access_token: "0".into(),
            user_type: "legacy".into(),
            xuid: None,
            launcher_name: "IdeaLauncher".into(),
            launcher_version: "1.0.2".into(),
            min_memory: 1024,
            max_memory: 4096,
            extra_jvm_args: vec!["-Dx=y".into()],
            extra_game_args: vec![],
        };
        let args = build_arguments(&version, &options, Path::new("/n"), Path::new("/mc/assets"));
        assert_eq!(args[0], "-Xms1024M");
        assert_eq!(args[1], "-Xmx4096M");
        assert!(args.contains(&"-Dx=y".to_string()));
        assert_eq!(args.iter().filter(|a| a.starts_with("-Dminecraft.launcher.brand")).count(), 1);
        let main = args.iter().position(|a| a == "net.minecraft.client.main.Main").unwrap();
        assert_eq!(&args[main + 1..], &["--username", "Steve", "--uuid", "b50ad385829d3141a2167e7d7539ba7f", "--assetIndex", "5"]);
        let cp = &args[args.iter().position(|a| a == "-cp").unwrap() + 1];
        assert!(cp.contains("b-1.jar") && cp.contains("1.20.1.jar"));
    }

    #[test]
    fn detects_quick_play_and_appends_join_args() {
        let modern = json!({
            "id": "1.21.1", "mainClass": "M", "libraries": [],
            "arguments": {"game": ["--username", "${auth_player_name}",
                {"rules": [{"action": "allow", "features": {"is_quick_play_multiplayer": true}}],
                 "value": ["--quickPlayMultiplayer", "${quickPlayMultiplayer}"]}]}
        });
        let legacy = json!({"id": "1.12.2", "mainClass": "M", "libraries": [], "minecraftArguments": "--username ${auth_player_name}"});
        let platform = Platform { name: "windows", arch: "x64" };
        let modern = resolve_chain(Path::new("/mc"), &[modern], platform).unwrap();
        let legacy = resolve_chain(Path::new("/mc"), &[legacy], platform).unwrap();
        assert!(modern.quick_play_multiplayer);
        assert!(!legacy.quick_play_multiplayer);
        // The feature-gated argument itself is never emitted.
        assert_eq!(modern.game_arguments, vec!["--username", "${auth_player_name}"]);
        let options = LaunchOptions {
            game_path: "/g".into(),
            java_path: "java".into(),
            profile: GameProfile { id: "0".into(), name: "Steve".into() },
            access_token: "0".into(),
            user_type: "legacy".into(),
            xuid: None,
            launcher_name: "IdeaLauncher".into(),
            launcher_version: "1".into(),
            min_memory: 512,
            max_memory: 1024,
            extra_jvm_args: vec![],
            extra_game_args: vec!["--quickPlayMultiplayer".into(), "play.example.com".into()],
        };
        let args = build_arguments(&modern, &options, Path::new("/n"), Path::new("/a"));
        assert_eq!(&args[args.len() - 4..], &["--username", "Steve", "--quickPlayMultiplayer", "play.example.com"]);
    }
}
