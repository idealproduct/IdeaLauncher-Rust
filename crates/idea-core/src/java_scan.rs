//! Finds the Java runtimes installed on this computer and picks the one that
//! suits a Minecraft version.

use crate::java::{java_binary_name, java_executable};
use crate::util::hide_window;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaInstall {
    pub path: PathBuf,
    pub major: u32,
    pub version: String,
    pub vendor: String,
    pub arch: String,
    /// Has a compiler, i.e. is a JDK and not only a JRE.
    pub jdk: bool,
    /// Where it was found, for display.
    pub source: String,
    /// Runs natively on this computer; others are listed but never picked.
    pub native: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaPick {
    pub major: u32,
    /// `None`: nothing suitable is installed, it is downloaded when needed.
    pub path: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JavaScan {
    pub installs: Vec<JavaInstall>,
    /// The automatic choice for each requested major version.
    pub picks: Vec<JavaPick>,
}

/// Minecraft and the mod loaders are tied to a major version. The exception is
/// 16 (Minecraft 1.17), which is discontinued and runs on its successor 17.
pub fn is_compatible(required: u32, major: u32) -> bool {
    major == required || (required == 16 && major == 17)
}

/// Suitable runtimes for `required`, best first.
pub fn ranked(installs: &[JavaInstall], required: u32) -> Vec<&JavaInstall> {
    let mut fitting: Vec<_> = installs.iter().filter(|i| i.native && is_compatible(required, i.major)).collect();
    fitting.sort_by_key(|i| (i.major != required, std::cmp::Reverse(version_key(&i.version))));
    fitting
}

fn version_key(version: &str) -> Vec<u32> {
    version.split(|c: char| !c.is_ascii_digit()).filter_map(|part| part.parse().ok()).collect()
}

/// `1.8.0_381` → 8, `21.0.2` → 21.
pub fn major_of(version: &str) -> Option<u32> {
    match version_key(version).as_slice() {
        [1, minor, ..] => Some(*minor),
        [major, ..] => Some(*major),
        [] => None,
    }
}

struct Candidate {
    java: PathBuf,
    source: &'static str,
}

/// Lists the installed runtimes. `extra` are paths the user set by hand.
pub async fn scan(minecraft_root: &Path, extra: &[PathBuf]) -> Vec<JavaInstall> {
    let registry = registry_homes().await;
    let (root, extra) = (minecraft_root.to_path_buf(), extra.to_vec());
    let candidates = tokio::task::spawn_blocking(move || {
        let mut found = file_candidates(&root);
        found.extend(registry.into_iter().map(|home| Candidate { java: java_executable(&home), source: "系統安裝" }));
        found.extend(extra.into_iter().map(|java| Candidate { java, source: "手動指定" }));
        let mut seen = HashSet::new();
        found.retain(|c| c.java.is_file() && seen.insert(identity(&c.java)));
        found
    })
    .await
    .unwrap_or_default();

    let inspected = futures::future::join_all(candidates.iter().map(|c| inspect(&c.java, c.source))).await;
    // A launcher stub on PATH resolves to a runtime that may be listed already.
    let mut seen = HashSet::new();
    let mut installs: Vec<_> = inspected.into_iter().flatten().filter(|i| seen.insert(identity(&i.path))).collect();
    installs.sort_by_key(|i| std::cmp::Reverse((i.major, i.native, version_key(&i.version))));
    installs
}

fn identity(path: &Path) -> String {
    let real = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let text = real.to_string_lossy().into_owned();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// Reads what a runtime is, from its `release` file or else by running it.
pub async fn inspect(java: &Path, source: &str) -> Option<JavaInstall> {
    let real = std::fs::canonicalize(java).ok();
    let from_file = [Some(java), real.as_deref()]
        .into_iter()
        .flatten()
        .filter_map(|java| java.parent()?.parent())
        .find_map(|home| parse_release(&std::fs::read_to_string(home.join("release")).ok()?));
    match from_file {
        Some(details) => Some(details.into_install(java.to_path_buf(), source)),
        None => probe(java, source).await,
    }
}

/// Like [`inspect`], but always runs the runtime, proving that it works.
pub async fn probe(java: &Path, source: &str) -> Option<JavaInstall> {
    let mut command = tokio::process::Command::new(java);
    command.args(["-XshowSettings:properties", "-version"]).stdin(std::process::Stdio::null()).kill_on_drop(true);
    hide_window(&mut command);
    let output = tokio::time::timeout(Duration::from_secs(20), command.output()).await.ok()?.ok()?;
    let mut text = String::from_utf8_lossy(&output.stderr).into_owned();
    text.push_str(&String::from_utf8_lossy(&output.stdout));
    let (details, home) = parse_properties(&text)?;
    // Oracle's `javapath` folder only holds stubs; use the runtime behind it.
    let stub = java.parent().and_then(Path::file_name).is_some_and(|name| name != "bin");
    let actual = home.map(|home| java_executable(&home)).filter(|path| stub && path.is_file());
    Some(details.into_install(actual.unwrap_or_else(|| java.to_path_buf()), source))
}

struct Details {
    major: u32,
    version: String,
    vendor: String,
    arch: String,
}

impl Details {
    fn new(version: &str, vendor: &str, arch: &str) -> Option<Self> {
        let arch = match arch.to_lowercase().as_str() {
            "x86_64" | "amd64" | "x64" => "x64",
            "aarch64" | "arm64" => "arm64",
            "x86" | "i386" | "i586" | "i686" => "x86",
            _ => return None,
        };
        Some(Self {
            major: major_of(version)?,
            version: version.into(),
            vendor: if vendor.is_empty() { "未知廠商".into() } else { vendor.into() },
            arch: arch.into(),
        })
    }

    fn into_install(self, path: PathBuf, source: &str) -> JavaInstall {
        let compiler = if cfg!(windows) { "javac.exe" } else { "javac" };
        let host = match std::env::consts::ARCH {
            "x86_64" => "x64",
            "aarch64" => "arm64",
            other => other,
        };
        JavaInstall {
            jdk: path.with_file_name(compiler).is_file(),
            native: self.arch == host,
            path,
            major: self.major,
            version: self.version,
            vendor: self.vendor,
            arch: self.arch,
            source: source.into(),
        }
    }
}

fn parse_release(text: &str) -> Option<Details> {
    let values: HashMap<_, _> =
        text.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.trim(), v.trim().trim_matches('"'))).collect();
    Details::new(values.get("JAVA_VERSION")?, values.get("IMPLEMENTOR").unwrap_or(&""), values.get("OS_ARCH")?)
}

fn parse_properties(text: &str) -> Option<(Details, Option<PathBuf>)> {
    let values: HashMap<_, _> =
        text.lines().filter_map(|l| l.split_once(" = ")).map(|(k, v)| (k.trim(), v.trim())).collect();
    let details =
        Details::new(values.get("java.version")?, values.get("java.vendor").unwrap_or(&""), values.get("os.arch")?)?;
    Some((details, values.get("java.home").map(PathBuf::from)))
}

/// Adds every Java home at most `depth` folders below `directory`.
fn collect_homes(directory: &Path, depth: u32, found: &mut Vec<PathBuf>) {
    for home in [directory.to_path_buf(), directory.join("Contents").join("Home")] {
        if java_executable(&home).is_file() {
            found.push(home);
            return;
        }
    }
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(directory) else { return };
    for entry in entries.flatten() {
        // Runtimes that are still being unpacked, see `java::install_runtime`.
        if entry.file_name().to_string_lossy().starts_with(crate::java::STAGING_PREFIX) {
            continue;
        }
        if entry.path().is_dir() {
            collect_homes(&entry.path(), depth - 1, found);
        }
    }
}

fn file_candidates(minecraft_root: &Path) -> Vec<Candidate> {
    let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mut candidates = vec![];

    let mut roots: Vec<(PathBuf, u32, &'static str)> = vec![(minecraft_root.join("java"), 3, "啟動器下載")];
    if let Some(home) = dirs::home_dir() {
        roots.push((home.join(".jdks"), 1, "IntelliJ IDEA"));
        roots.push((home.join(".gradle").join("jdks"), 2, "Gradle"));
        roots.push((home.join(".sdkman").join("candidates").join("java"), 1, "SDKMAN"));
        roots.push((home.join("curseforge/minecraft/Install/runtime"), 3, "CurseForge"));
        roots.push((home.join("Library/Java/JavaVirtualMachines"), 1, "系統安裝"));
        if cfg!(windows) {
            scoop_homes(&home.join("scoop"), &mut roots);
        }
    }
    if cfg!(windows) {
        const VENDORS: [&str; 12] = [
            "Java",
            "Eclipse Adoptium",
            "Eclipse Foundation",
            "AdoptOpenJDK",
            "Temurin",
            "Microsoft",
            "Zulu",
            "Amazon Corretto",
            "BellSoft",
            "Semeru",
            "RedHat",
            "GraalVM",
        ];
        let local = env("LOCALAPPDATA");
        let programs = [env("PROGRAMFILES"), env("PROGRAMFILES(X86)"), local.clone(), local.as_ref().map(|l| l.join("Programs"))];
        for base in programs.iter().flatten() {
            roots.extend(VENDORS.iter().map(|vendor| (base.join(vendor), 1, "系統安裝")));
            roots.push((base.join("Minecraft Launcher").join("runtime"), 3, "Minecraft 官方啟動器"));
        }
        if let Some(local) = &local {
            let store = "Packages/Microsoft.4297127D64EC6_8wekyb3d8bbwe/LocalCache/Local/runtime";
            roots.push((local.join(store), 3, "Minecraft 官方啟動器"));
        }
        if let Some(data) = env("APPDATA") {
            roots.push((data.join(".minecraft").join("runtime"), 3, "Minecraft 官方啟動器"));
            roots.push((data.join("PrismLauncher").join("java"), 2, "Prism Launcher"));
            roots.push((data.join("ModrinthApp/meta/java_versions"), 2, "Modrinth App"));
        }
        if let Some(data) = env("PROGRAMDATA") {
            scoop_homes(&data.join("scoop"), &mut roots);
        }
    } else {
        for system in ["/Library/Java/JavaVirtualMachines", "/usr/lib/jvm", "/usr/java", "/opt/homebrew/opt"] {
            roots.push((system.into(), 1, "系統安裝"));
        }
    }
    for (root, depth, source) in roots {
        let mut homes = vec![];
        collect_homes(&root, depth, &mut homes);
        candidates.extend(homes.into_iter().map(|home| Candidate { java: java_executable(&home), source }));
    }

    // Last, so that a runtime also found above keeps its more telling source.
    for name in ["JAVA_HOME", "JDK_HOME", "JRE_HOME"] {
        candidates.extend(env(name).map(|home| Candidate { java: java_executable(&home), source: "環境變數" }));
    }
    if let Some(path) = std::env::var_os("PATH") {
        candidates.extend(
            std::env::split_paths(&path)
                .filter(|dir| dir.is_absolute())
                .map(|dir| Candidate { java: dir.join(java_binary_name()), source: "PATH" }),
        );
    }
    candidates
}

/// Scoop keeps each app in `apps/<name>/current`.
fn scoop_homes(scoop: &Path, roots: &mut Vec<(PathBuf, u32, &'static str)>) {
    let Ok(apps) = std::fs::read_dir(scoop.join("apps")) else { return };
    roots.extend(apps.flatten().map(|app| (app.path().join("current"), 0, "Scoop")));
}

/// Install folders that Java installers record in the Windows registry, for
/// runtimes installed outside the usual folders.
async fn registry_homes() -> Vec<PathBuf> {
    if !cfg!(windows) {
        return vec![];
    }
    const KEYS: [&str; 9] = [
        "HKLM\\SOFTWARE\\JavaSoft",
        "HKLM\\SOFTWARE\\WOW6432Node\\JavaSoft",
        "HKLM\\SOFTWARE\\Eclipse Adoptium",
        "HKCU\\SOFTWARE\\Eclipse Adoptium",
        "HKLM\\SOFTWARE\\Eclipse Foundation",
        "HKLM\\SOFTWARE\\AdoptOpenJDK",
        "HKLM\\SOFTWARE\\Microsoft\\JDK",
        "HKLM\\SOFTWARE\\Azul Systems\\Zulu",
        "HKLM\\SOFTWARE\\BellSoft\\Liberica",
    ];
    let queries = KEYS.map(|key| async move {
        crate::util::run_output("reg.exe", &["query", key, "/s"]).await.map(|o| parse_registry(&o)).unwrap_or_default()
    });
    futures::future::join_all(queries).await.into_iter().flatten().collect()
}

fn parse_registry(output: &str) -> Vec<PathBuf> {
    output
        .lines()
        .filter_map(|line| line.trim().split_once("    REG_SZ    "))
        .filter(|(name, _)| ["JavaHome", "Path", "InstallationPath"].contains(name))
        .map(|(_, value)| PathBuf::from(value.trim()))
        .filter(|path| path.is_absolute())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn install(version: &str, native: bool) -> JavaInstall {
        JavaInstall {
            path: PathBuf::from(version),
            major: major_of(version).unwrap(),
            version: version.into(),
            vendor: "Test".into(),
            arch: "x64".into(),
            jdk: false,
            source: "PATH".into(),
            native,
        }
    }

    fn fake_home(home: &Path, version: &str) {
        std::fs::create_dir_all(home.join("bin")).unwrap();
        std::fs::write(java_executable(home), b"").unwrap();
        std::fs::write(
            home.join("release"),
            format!("IMPLEMENTOR=\"Test\"\r\nJAVA_VERSION=\"{version}\"\r\nOS_ARCH=\"x86_64\"\r\n"),
        )
        .unwrap();
    }

    #[test]
    fn reads_versions() {
        assert_eq!(major_of("1.8.0_381"), Some(8));
        assert_eq!(major_of("21.0.13.1"), Some(21));
        assert_eq!(major_of("25-ea"), Some(25));
        assert_eq!(major_of("unknown"), None);
    }

    #[test]
    fn picks_the_newest_suitable_runtime() {
        let installs =
            [install("21.0.9", true), install("21.0.13", true), install("21.0.14", false), install("17.0.2", true)];
        let versions = |required| ranked(&installs, required).iter().map(|i| i.version.as_str()).collect::<Vec<_>>();
        assert_eq!(versions(21), ["21.0.13", "21.0.9"]);
        assert_eq!(versions(16), ["17.0.2"]);
        assert!(versions(8).is_empty());
        // Newer is not good enough: mod loaders for 17 break on 21.
        assert_eq!(versions(17), ["17.0.2"]);
    }

    #[test]
    fn parses_java_properties() {
        let text = "Property settings:\n    java.home = C:\\Java\\jre8\n    java.vendor = Oracle Corporation\n    java.version = 1.8.0_381\n    os.arch = x86\n";
        let (details, home) = parse_properties(text).unwrap();
        assert_eq!((details.major, details.arch.as_str()), (8, "x86"));
        assert_eq!(home, Some(PathBuf::from("C:\\Java\\jre8")));
    }

    #[cfg(windows)]
    #[test]
    fn parses_registry_output() {
        let text = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\JavaSoft\\JDK\\21\r\n    JavaHome    REG_SZ    D:\\My Tools\\jdk 21\r\n    Other    REG_SZ    D:\\x\r\n";
        assert_eq!(parse_registry(text), [PathBuf::from("D:\\My Tools\\jdk 21")]);
    }

    #[tokio::test]
    async fn finds_downloaded_and_manual_runtimes_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("minecraft");
        let downloaded = root.join("java/17/windows-x64/jdk-17.0.99-jre");
        fake_home(&downloaded, "17.0.99");
        fake_home(&root.join("java").join(format!("{}x", crate::java::STAGING_PREFIX)), "17.0.98");
        let manual = dir.path().join("elsewhere");
        fake_home(&manual, "1.8.0_999");

        let extra = [java_executable(&manual), java_executable(&downloaded), dir.path().join("missing/java.exe")];
        let found = scan(&root, &extra).await;
        let ours: Vec<_> = found.iter().filter(|i| i.path.starts_with(dir.path())).collect();
        assert_eq!(ours.len(), 2);
        assert_eq!((ours[0].major, ours[0].source.as_str()), (17, "啟動器下載"));
        assert_eq!((ours[1].major, ours[1].source.as_str()), (8, "手動指定"));
    }

    /// Prints what is found here: `cargo test -p idea-core this_computer -- --ignored --nocapture`
    #[tokio::test]
    #[ignore]
    async fn this_computer() {
        let root = std::env::var_os("MINECRAFT_ROOT").map(PathBuf::from).unwrap_or_default();
        let started = std::time::Instant::now();
        let installs = scan(&root, &[]).await;
        println!("{:?}\n{}", started.elapsed(), serde_json::to_string_pretty(&installs).unwrap());
        for major in [8, 16, 17, 21, 25] {
            println!("{major}: {:?}", ranked(&installs, major).first().map(|i| &i.path));
        }
    }
}
