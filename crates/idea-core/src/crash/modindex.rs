//! Index of the mod jars in an instance: which mod ids, Java packages and
//! mixin configs each file provides, so a stack frame or a loader message can
//! be traced back to the file the user can disable.

use std::collections::HashMap;
use std::io::Read;
use std::path::Path;

const MAX_METADATA: u64 = 512 * 1024;
const MAX_NESTED_JAR: u64 = 4 * 1024 * 1024;
const MAX_NESTED: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LoaderFlags {
    pub fabric: bool,
    pub quilt: bool,
    pub forge: bool,
    pub neoforge: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ModFile {
    /// Relative to the instance, `/`-separated (`mods/x.jar`).
    pub path: String,
    pub file_name: String,
    pub enabled: bool,
    pub modified: i64,
    /// Mod ids declared by the jar itself (first one is the main id).
    pub ids: Vec<String>,
    /// Ids of jars bundled inside (jar-in-jar), owned by this file.
    pub nested_ids: Vec<String>,
    pub name: Option<String>,
    pub version: Option<String>,
    pub loaders: LoaderFlags,
    pub mixin_configs: Vec<String>,
}

impl ModFile {
    pub fn display_name(&self) -> String {
        self.name.clone().or_else(|| self.ids.first().cloned()).unwrap_or_else(|| self.file_name.clone())
    }
}

#[derive(Debug, Default)]
pub struct ModIndex {
    pub files: Vec<ModFile>,
    by_id: HashMap<String, usize>,
    /// Package → files that contain classes in it.
    packages: HashMap<String, Vec<usize>>,
    mixins: HashMap<String, usize>,
}

fn normalize_id(id: &str) -> String {
    id.trim().to_lowercase().replace('-', "_")
}

impl ModIndex {
    /// Reads every jar in `<root>/mods`. Blocking.
    pub fn build(root: &Path) -> Self {
        let mut index = ModIndex::default();
        let Ok(entries) = std::fs::read_dir(root.join("mods")) else { return index };
        let mut paths: Vec<_> = entries.flatten().filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false)).collect();
        paths.sort_by_key(|e| e.file_name());
        for entry in paths {
            let Some(file_name) = entry.file_name().to_str().map(String::from) else { continue };
            let lower = file_name.to_lowercase();
            let enabled = !lower.ends_with(".disabled");
            let base = lower.strip_suffix(".disabled").unwrap_or(&lower);
            if !(base.ends_with(".jar") || base.ends_with(".zip")) {
                continue;
            }
            let modified = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            let mut file = ModFile { path: format!("mods/{file_name}"), file_name, enabled, modified, ..Default::default() };
            let packages = read_jar(&entry.path(), &mut file).unwrap_or_default();
            index.push(file, packages);
        }
        index
    }

    pub fn push(&mut self, file: ModFile, packages: Vec<String>) {
        let at = self.files.len();
        if file.enabled {
            for id in file.ids.iter().chain(&file.nested_ids) {
                let key = normalize_id(id);
                // Prefer the jar that declares the id itself over a bundle.
                let own = file.ids.contains(id);
                match self.by_id.get(&key) {
                    Some(&other) if other == at || !own || self.files[other].ids.iter().any(|i| normalize_id(i) == key) => {}
                    _ => {
                        self.by_id.insert(key, at);
                    }
                }
            }
            for package in packages {
                let list = self.packages.entry(package).or_default();
                if !list.contains(&at) {
                    list.push(at);
                }
            }
            for config in &file.mixin_configs {
                self.mixins.entry(config.to_lowercase()).or_insert(at);
            }
        }
        self.files.push(file);
    }

    pub fn enabled(&self) -> impl Iterator<Item = &ModFile> {
        self.files.iter().filter(|f| f.enabled)
    }

    pub fn by_id(&self, id: &str) -> Option<&ModFile> {
        self.by_id.get(&normalize_id(id)).map(|&i| &self.files[i])
    }

    pub fn by_file_name(&self, name: &str) -> Option<&ModFile> {
        let name = name.trim().to_lowercase();
        self.files.iter().find(|f| f.file_name.to_lowercase() == name && f.enabled)
    }

    pub fn by_mixin_config(&self, config: &str) -> Option<&ModFile> {
        self.mixins.get(&config.trim().to_lowercase()).map(|&i| &self.files[i])
    }

    /// The single file owning the package of `class` (`a.b.C$D`), looking at
    /// parent packages when needed. Ambiguous packages (shaded libraries)
    /// return `None`.
    pub fn by_class(&self, class: &str) -> Option<&ModFile> {
        let class = class.replace('/', ".");
        let mut package = class.rsplit_once('.')?.0.to_string();
        loop {
            if let Some(list) = self.packages.get(&package) {
                return (list.len() == 1).then(|| &self.files[list[0]]);
            }
            let (parent, _) = package.rsplit_once('.')?;
            if parent.split('.').count() < 2 {
                return None;
            }
            package = parent.to_string();
        }
    }
}

fn read_entry<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>, name: &str, limit: u64) -> Option<Vec<u8>> {
    let entry = archive.by_name(name).ok()?;
    if entry.size() > limit {
        return None;
    }
    let mut data = Vec::new();
    entry.take(limit).read_to_end(&mut data).ok()?;
    Some(data)
}

/// Fills `file` from the jar metadata and returns the packages it contains.
fn read_jar(path: &Path, file: &mut ModFile) -> Option<Vec<String>> {
    let archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;
    Some(read_archive(archive, file, true))
}

fn read_archive<R: Read + std::io::Seek>(mut archive: zip::ZipArchive<R>, file: &mut ModFile, top: bool) -> Vec<String> {
    let mut packages = std::collections::BTreeSet::new();
    let mut root_jsons = vec![];
    let mut nested = vec![];
    for name in archive.file_names() {
        if let Some(class) = name.strip_suffix(".class") {
            if name.starts_with("META-INF/") || class.ends_with("module-info") || class.ends_with("package-info") {
                continue;
            }
            if let Some((dir, _)) = class.rsplit_once('/') {
                packages.insert(dir.replace('/', "."));
            }
        } else if !name.contains('/') && name.ends_with(".json") && name.to_lowercase().contains("mixin") {
            root_jsons.push(name.to_string());
        } else if top && name.starts_with("META-INF/") && name.ends_with(".jar") {
            nested.push(name.to_string());
        } else if let Some(service) = name.strip_prefix("META-INF/services/") {
            // Mods that bootstrap themselves through loader services.
            if service.starts_with("net.neoforged.") {
                file.loaders.neoforge = true;
            } else if service.starts_with("net.minecraftforge.") {
                file.loaders.forge = true;
            } else if service.starts_with("cpw.mods.modlauncher.") {
                file.loaders.forge = true;
                file.loaders.neoforge = true;
            }
        }
    }
    file.mixin_configs.extend(root_jsons);

    if let Some(json) = read_entry(&mut archive, "fabric.mod.json", MAX_METADATA)
        .and_then(|d| serde_json::from_slice::<serde_json::Value>(strip_bom(&d)).ok())
    {
        file.loaders.fabric = true;
        if let Some(id) = json.get("id").and_then(|v| v.as_str()) {
            file.ids.push(id.to_string());
        }
        if let Some(provides) = json.get("provides").and_then(|v| v.as_array()) {
            file.ids.extend(provides.iter().filter_map(|v| v.as_str()).map(String::from));
        }
        file.name = file.name.take().or_else(|| json.get("name").and_then(|v| v.as_str()).map(String::from));
        file.version = file.version.take().or_else(|| json.get("version").and_then(|v| v.as_str()).map(String::from));
        if let Some(mixins) = json.get("mixins").and_then(|v| v.as_array()) {
            for mixin in mixins {
                let config = mixin.as_str().or_else(|| mixin.get("config").and_then(|v| v.as_str()));
                if let Some(config) = config {
                    file.mixin_configs.push(config.to_string());
                }
            }
        }
    }
    if let Some(json) = read_entry(&mut archive, "quilt.mod.json", MAX_METADATA)
        .and_then(|d| serde_json::from_slice::<serde_json::Value>(strip_bom(&d)).ok())
    {
        file.loaders.quilt = true;
        let loader = json.get("quilt_loader");
        if let Some(id) = loader.and_then(|l| l.get("id")).and_then(|v| v.as_str()) {
            file.ids.push(id.to_string());
        }
        file.name = file.name.take().or_else(|| {
            loader.and_then(|l| l.pointer("/metadata/name")).and_then(|v| v.as_str()).map(String::from)
        });
    }
    for (toml, neo) in [("META-INF/neoforge.mods.toml", true), ("META-INF/mods.toml", false)] {
        let Some(text) = read_entry(&mut archive, toml, MAX_METADATA).and_then(|d| String::from_utf8(d).ok()) else {
            continue;
        };
        if neo {
            file.loaders.neoforge = true;
        } else {
            file.loaders.forge = true;
        }
        let parsed = parse_mods_toml(&text);
        for (id, name, version) in parsed.mods {
            if !file.ids.contains(&id) {
                file.ids.push(id);
            }
            file.name = file.name.take().or(name);
            file.version = file.version.take().or(version);
        }
        file.mixin_configs.extend(parsed.mixins);
    }
    if file.version.as_deref().is_none_or(|v| v.contains("${")) {
        file.version = read_entry(&mut archive, "META-INF/MANIFEST.MF", 64 * 1024)
            .and_then(|d| String::from_utf8(d).ok())
            .and_then(|t| t.lines().find_map(|l| l.strip_prefix("Implementation-Version:")).map(|v| v.trim().to_string()));
    }
    if let Some(text) =
        read_entry(&mut archive, "META-INF/MANIFEST.MF", 64 * 1024).and_then(|d| String::from_utf8(d).ok())
    {
        // Forge 1.12-1.16 style coremods declare their mixin configs here.
        if let Some(line) = text.lines().find_map(|l| l.strip_prefix("MixinConfigs:")) {
            file.mixin_configs.extend(line.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()));
        }
    }

    // Jar-in-jar libraries (Fabric API modules, bundled dependencies).
    if top {
        for name in nested.into_iter().take(MAX_NESTED) {
            let Some(data) = read_entry(&mut archive, &name, MAX_NESTED_JAR) else { continue };
            let Ok(inner) = zip::ZipArchive::new(std::io::Cursor::new(data)) else { continue };
            let mut nested_file = ModFile::default();
            packages.extend(read_archive(inner, &mut nested_file, false));
            file.nested_ids.extend(nested_file.ids);
            file.mixin_configs.extend(nested_file.mixin_configs);
        }
    }
    file.mixin_configs.sort();
    file.mixin_configs.dedup();
    packages.into_iter().collect()
}

fn strip_bom(data: &[u8]) -> &[u8] {
    data.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(data)
}

pub struct ModsToml {
    pub mods: Vec<(String, Option<String>, Option<String>)>,
    pub mixins: Vec<String>,
}

/// Minimal line based reader: `modId`, `displayName` and `version` are only
/// taken from `[[mods]]` tables, since dependency tables reuse `modId`.
pub fn parse_mods_toml(text: &str) -> ModsToml {
    let mut out = ModsToml { mods: vec![], mixins: vec![] };
    let mut table = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            table = line.trim_matches(|c| c == '[' || c == ']').trim().to_string();
            if table == "mods" {
                out.mods.push((String::new(), None, None));
            }
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        let value = value.split('#').next().unwrap_or("").trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        if value.is_empty() {
            continue;
        }
        match (table.as_str(), key) {
            ("mods", "modId") => {
                if let Some(last) = out.mods.last_mut() {
                    last.0 = value;
                }
            }
            ("mods", "displayName") => {
                if let Some(last) = out.mods.last_mut() {
                    last.1 = Some(value);
                }
            }
            ("mods", "version") if !value.contains("${") => {
                if let Some(last) = out.mods.last_mut() {
                    last.2 = Some(value);
                }
            }
            ("mixins", "config") => out.mixins.push(value),
            _ => {}
        }
    }
    out.mods.retain(|m| !m.0.is_empty());
    out
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::io::Write;

    pub fn write_jar(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn mods_toml_ignores_dependency_ids() {
        let toml = r#"
modLoader="javafml"
[[mods]]
modId="create" # main
displayName="Create"
version="${file.jarVersion}"
[[dependencies.create]]
modId="forge"
mandatory=true
[[mixins]]
config="create.mixins.json"
"#;
        let parsed = parse_mods_toml(toml);
        assert_eq!(parsed.mods, vec![("create".into(), Some("Create".into()), None)]);
        assert_eq!(parsed.mixins, vec!["create.mixins.json".to_string()]);
    }

    #[test]
    fn indexes_ids_packages_and_mixins() {
        let dir = tempfile::tempdir().unwrap();
        let mods = dir.path().join("mods");
        std::fs::create_dir_all(&mods).unwrap();
        write_jar(
            &mods.join("sodium.jar"),
            &[
                ("fabric.mod.json", br#"{"id":"sodium","name":"Sodium","version":"0.6","mixins":["sodium.mixins.json"]}"#),
                ("net/caffeinemc/mods/sodium/client/Foo.class", b""),
                ("sodium.mixins.json", b"{}"),
            ],
        );
        write_jar(
            &mods.join("lib.jar.disabled"),
            &[("fabric.mod.json", br#"{"id":"lib"}"#), ("com/lib/A.class", b"")],
        );
        let index = ModIndex::build(dir.path());
        assert_eq!(index.files.len(), 2);
        let sodium = index.by_id("sodium").unwrap();
        assert_eq!(sodium.display_name(), "Sodium");
        assert_eq!(index.by_class("net.caffeinemc.mods.sodium.client.render.Bar$1").unwrap().path, "mods/sodium.jar");
        assert_eq!(index.by_mixin_config("sodium.mixins.json").unwrap().path, "mods/sodium.jar");
        assert!(index.by_id("lib").is_none(), "disabled jars are not loaded");
        assert!(index.by_class("com.lib.A").is_none());
    }
}
