//! Diagnosis rules. Each rule looks at the collected text (crash report,
//! latest.log, hs_err file, recent game output) and the mod index, and adds
//! findings written for players in Traditional Chinese.

use super::modindex::{ModFile, ModIndex};
use super::parse::{self, Chain};
use super::{Confidence, Finding, FixAction, ModRef};
use crate::launcher::Loader;
use once_cell::sync::Lazy;
use regex::Regex;
use std::collections::HashSet;

pub struct Context<'a> {
    pub index: &'a ModIndex,
    pub loader: Loader,
    pub minecraft_version: &'a str,
    /// Java major version the instance launches with.
    pub java_major: u32,
    /// Effective maximum memory (MB).
    pub max_memory: i64,
    pub total_memory_mb: u64,
    pub exit_code: Option<i32>,
}

#[derive(Default)]
pub struct Texts {
    pub crash_report: Option<String>,
    pub latest_log: Option<String>,
    pub hs_err: Option<String>,
    pub output: String,
}

impl Texts {
    pub fn all(&self) -> String {
        let mut out = String::new();
        for part in [self.crash_report.as_deref(), self.latest_log.as_deref(), self.hs_err.as_deref(), Some(&self.output)]
            .into_iter()
            .flatten()
        {
            out.push_str(part);
            out.push('\n');
        }
        parse::strip_formatting(&out)
    }
}

pub struct Outcome {
    pub findings: Vec<Finding>,
    pub exception: Option<String>,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap()
}

fn evidence(line: &str) -> String {
    let line = line.trim();
    let mut out: String = line.chars().take(400).collect();
    if out.len() < line.len() {
        out.push('…');
    }
    out
}

fn mod_ref(file: &ModFile) -> ModRef {
    ModRef {
        id: file.ids.first().cloned(),
        name: file.display_name(),
        path: Some(file.path.clone()),
        version: file.version.clone(),
    }
}

fn named_ref(index: &ModIndex, id: &str, name: Option<&str>) -> ModRef {
    match index.by_id(id) {
        Some(file) => mod_ref(file),
        None => ModRef { id: Some(id.to_string()), name: name.unwrap_or(id).to_string(), path: None, version: None },
    }
}

fn disable(file: &ModRef) -> Option<FixAction> {
    file.path.as_ref().map(|path| FixAction::DisableMod { path: path.clone(), name: file.name.clone() })
}

fn quote(name: &str) -> String {
    format!("「{name}」")
}

/// Java version Mojang ships for a Minecraft release.
pub fn expected_java(minecraft: &str) -> u32 {
    let mut parts = minecraft.split(['.', '-', ' ']).filter_map(|p| p.parse::<u32>().ok());
    let (major, minor, patch) = (parts.next().unwrap_or(1), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
    if major >= 26 {
        return 25;
    }
    if major != 1 {
        return 21;
    }
    match (minor, patch) {
        (0..=16, _) => 8,
        (17, _) => 16,
        (18..=19, _) | (20, 0..=4) => 17,
        _ => 21,
    }
}

fn round_to(value: f64, step: i64) -> i64 {
    ((value / step as f64).floor() as i64) * step
}

fn more_memory(ctx: &Context) -> Option<i64> {
    let cap = round_to(ctx.total_memory_mb as f64 * 0.75, 512).max(1024);
    let target = (round_to(ctx.max_memory as f64 * 1.5, 1024) + 1024).max(ctx.max_memory + 1024).min(cap);
    (target > ctx.max_memory).then_some(target)
}

fn less_memory(ctx: &Context) -> Option<i64> {
    let cap = round_to(ctx.total_memory_mb as f64 * 0.5, 512);
    let target = round_to(ctx.max_memory as f64 * 0.6, 512).min(cap).max(1024);
    (target < ctx.max_memory).then_some(target)
}

struct Builder<'a> {
    ctx: &'a Context<'a>,
    findings: Vec<Finding>,
    seen: HashSet<String>,
}

impl Builder<'_> {
    fn push(&mut self, key: String, finding: Finding) {
        if self.seen.insert(key) {
            self.findings.push(finding);
        }
    }
    /// Mods already named by a finding, so generic blame does not repeat them.
    fn blamed(&self) -> HashSet<String> {
        self.findings.iter().flat_map(|f| f.mods.iter().filter_map(|m| m.path.clone())).collect()
    }
}

pub fn analyze(ctx: &Context, texts: &Texts) -> Outcome {
    let all = texts.all();
    let mut b = Builder { ctx, findings: vec![], seen: HashSet::new() };
    java_version(&mut b, &all);
    memory(&mut b, &all);
    dependencies(&mut b, &all);
    duplicates(&mut b);
    duplicates_logged(&mut b, &all);
    wrong_loader(&mut b);
    mod_loading(&mut b, &all);
    mixins(&mut b, &all);
    corrupted(&mut b, &all);
    graphics(&mut b, &all, texts.hs_err.as_deref());
    let chain = crash_chain(texts);
    let exception = chain.as_ref().and_then(|c| c.last()).map(|e| e.headline());
    if let Some(chain) = &chain {
        blame(&mut b, chain, texts.crash_report.as_deref().unwrap_or(&all));
    }
    watchdog(&mut b, &all);
    fallback(&mut b, exception.as_deref());
    let mut findings = b.findings;
    findings.sort_by_key(|f| f.confidence);
    findings.truncate(12);
    Outcome { findings, exception }
}

// ----------------------------------------------------------------- java --

fn java_version(b: &mut Builder, all: &str) {
    static CLASS_VERSION: Lazy<Regex> = Lazy::new(|| {
        regex(r"class file version (\d+)(?:\.\d+)?\), this version of the Java Runtime only recognizes class file versions up to (\d+)")
    });
    static TOO_NEW: Lazy<Regex> = Lazy::new(|| regex(r"Unsupported class file major version (\d+)"));
    static URL_LOADER: Lazy<Regex> =
        Lazy::new(|| regex(r"ClassLoaders\$AppClassLoader cannot be cast to (?:class )?java\.net\.URLClassLoader"));
    static FABRIC_JAVA: Lazy<Regex> =
        Lazy::new(|| regex(r"(?m)^\s*-?\s*(?:Mod )?'(.+?)' \(([\w\-.]+)\) \S+ requires (.+?) of (?:mod )?(?:'.*?' \(java\)|java),"));

    let ctx = b.ctx;
    if let Some(caps) = CLASS_VERSION.captures(all) {
        let need = caps[1].parse::<u32>().unwrap_or(52).saturating_sub(44);
        let have = caps[2].parse::<u32>().unwrap_or(52).saturating_sub(44);
        let mut actions = vec![];
        if need > ctx.java_major {
            actions.push(FixAction::SetJava { major: need });
        }
        b.push(
            "java".into(),
            Finding {
                kind: "java_version".into(),
                confidence: Confidence::High,
                title: format!("Java 版本太舊：需要 Java {need}"),
                detail: format!(
                    "遊戲或某個模組需要 Java {need} 以上才能執行，但這次是用 Java {have} 啟動。把這個實例改用 Java {need} 即可，啟動器會自動下載。"
                ),
                mods: vec![],
                evidence: vec![evidence(&caps[0])],
                actions,
            },
        );
        return;
    }
    if let Some(caps) = FABRIC_JAVA.captures(all) {
        let need = Regex::new(r"\d+").unwrap().find_iter(&caps[3]).filter_map(|m| m.as_str().parse::<u32>().ok()).find(|v| *v >= 8);
        if let Some(need) = need.filter(|n| *n > ctx.java_major) {
            b.push(
                "java".into(),
                Finding {
                    kind: "java_version".into(),
                    confidence: Confidence::High,
                    title: format!("{}需要 Java {need}", quote(&caps[1])),
                    detail: format!("目前實例使用 Java {}。改用 Java {need} 後再啟動。", ctx.java_major),
                    mods: vec![named_ref(ctx.index, &caps[2], Some(&caps[1]))],
                    evidence: vec![evidence(&caps[0])],
                    actions: vec![FixAction::SetJava { major: need }],
                },
            );
            return;
        }
    }
    let too_new = TOO_NEW.captures(all).map(|c| c[0].to_string()).or_else(|| URL_LOADER.find(all).map(|m| m.as_str().to_string()));
    if let Some(line) = too_new {
        let want = expected_java(ctx.minecraft_version);
        let actions = if want != ctx.java_major { vec![FixAction::SetJava { major: want }] } else { vec![] };
        b.push(
            "java".into(),
            Finding {
                kind: "java_version".into(),
                confidence: Confidence::High,
                title: "Java 版本太新".into(),
                detail: format!(
                    "Minecraft {} 的模組載入器不支援這次使用的 Java（Java {}）。這個版本應該用 Java {want}。",
                    ctx.minecraft_version, ctx.java_major
                ),
                mods: vec![],
                evidence: vec![evidence(&line)],
                actions,
            },
        );
    }
}

// --------------------------------------------------------------- memory --

fn memory(b: &mut Builder, all: &str) {
    static HEAP: Lazy<Regex> = Lazy::new(|| {
        regex(r"java\.lang\.OutOfMemoryError: (Java heap space|GC overhead limit exceeded|Metaspace|Direct buffer memory|Cannot reserve \d+ bytes of direct buffer memory[^\n]*)")
    });
    static NATIVE: Lazy<Regex> = Lazy::new(|| {
        regex(r"(Could not reserve enough space for \d+KB object heap|Invalid maximum heap size[^\n]*|There is insufficient memory for the Java Runtime Environment to continue|Native memory allocation \((?:malloc|mmap)\) failed[^\n]*|OutOfMemoryError: unable to create native thread[^\n]*|The paging file is too small[^\n]*)")
    });
    let ctx = b.ctx;
    if let Some(caps) = HEAP.captures(all) {
        let more = more_memory(ctx);
        let detail = match more {
            Some(target) => format!(
                "遊戲把分配到的記憶體（{} MB）用完了。建議把最大記憶體調高到 {target} MB；模組很多的整合包通常需要 6–8 GB。",
                ctx.max_memory
            ),
            None => format!(
                "遊戲把分配到的記憶體（{} MB）用完了，但這台電腦的記憶體已接近上限。請關閉其他程式、降低視野距離，或移除部分大型模組。",
                ctx.max_memory
            ),
        };
        b.push(
            "memory".into(),
            Finding {
                kind: "out_of_memory".into(),
                confidence: Confidence::High,
                title: "記憶體不足（Java heap）".into(),
                detail,
                mods: vec![],
                evidence: vec![evidence(&caps[0])],
                actions: more.map(|m| vec![FixAction::SetMemory { max_memory: m }]).unwrap_or_default(),
            },
        );
        return;
    }
    if let Some(caps) = NATIVE.captures(all) {
        let less = less_memory(ctx);
        let detail = match less {
            Some(target) => format!(
                "Java 無法向系統取得足夠的記憶體。目前設定最大 {} MB，這台電腦共有約 {} MB。請關閉其他程式，或把最大記憶體降到 {target} MB 左右。",
                ctx.max_memory, ctx.total_memory_mb
            ),
            None => "Java 無法向系統取得足夠的記憶體。請關閉其他佔用記憶體的程式，或增加 Windows 虛擬記憶體（分頁檔）。".into(),
        };
        b.push(
            "memory".into(),
            Finding {
                kind: "native_memory".into(),
                confidence: Confidence::High,
                title: "系統記憶體不足".into(),
                detail,
                mods: vec![],
                evidence: vec![evidence(&caps[0])],
                actions: less.map(|m| vec![FixAction::SetMemory { max_memory: m }]).unwrap_or_default(),
            },
        );
    }
}

// --------------------------------------------------------- dependencies --

fn is_loader_id(id: &str) -> bool {
    matches!(id, "forge" | "neoforge" | "fabricloader" | "fabric-loader" | "quilt_loader")
}

/// Puts Fabric's English version ranges ("version 1.2 or later") into Chinese.
fn describe_range(range: &str) -> String {
    static BETWEEN: Lazy<Regex> =
        Lazy::new(|| regex(r"any version between (\S+) \((inclusive|exclusive)\) and (\S+) \((inclusive|exclusive)\)"));
    static RULES: Lazy<Vec<(Regex, &'static str)>> = Lazy::new(|| {
        vec![
            (regex(r"^version (\S+) or later$"), "$1 以上"),
            (regex(r"^version (\S+) or earlier$"), "$1 以下"),
            (regex(r"^any version after (\S+)$"), "高於 $1"),
            (regex(r"^any version before (\S+)$"), "低於 $1"),
            (regex(r"^any (\S+)\.x version$"), "$1.x 版"),
            (regex(r"^version (\S+)$"), "$1"),
            (regex(r"^any version$"), "任何版本"),
        ]
    });
    let range = range.trim();
    if let Some(c) = BETWEEN.captures(range) {
        let side = |s: &str| if s == "inclusive" { "含" } else { "不含" };
        return format!("{}（{}）到 {}（{}）之間", &c[1], side(&c[2]), &c[3], side(&c[4]));
    }
    for (re, to) in RULES.iter() {
        if re.is_match(range) {
            return re.replace(range, *to).into_owned();
        }
    }
    range.to_string()
}

fn dependency_finding(
    b: &mut Builder,
    requester: ModRef,
    dep_id: &str,
    dep_name: &str,
    range: &str,
    present: Option<&str>,
    line: &str,
) {
    let ctx = b.ctx;
    if dep_id == "java" {
        return; // handled by java_version
    }
    let actions: Vec<FixAction> = disable(&requester).into_iter().collect();
    let range = &describe_range(range);
    let range_text = if range.is_empty() || range == "*" || range == "任何版本" {
        String::new()
    } else {
        format!("（{range}）")
    };
    let (kind, title, detail) = if dep_id == "minecraft" {
        (
            "wrong_minecraft_version",
            format!("{}不支援 Minecraft {}", quote(&requester.name), ctx.minecraft_version),
            format!("這個模組需要 Minecraft {range}。請下載對應 {} 的版本，或停用它。", ctx.minecraft_version),
        )
    } else if is_loader_id(dep_id) {
        (
            "loader_version",
            format!("{}需要不同版本的模組載入器", quote(&requester.name)),
            format!(
                "這個模組需要 {dep_name}{range_text}{}。請建立使用較新載入器的實例，或改用相容版本的模組。",
                present.map(|p| format!("，目前是 {p}")).unwrap_or_default()
            ),
        )
    } else if let Some(present) = present {
        (
            "dependency_version",
            format!("{}需要的{}版本不符", quote(&requester.name), quote(dep_name)),
            format!(
                "{}需要{}{range_text}，但安裝的是 {present}。請更新或降級{}，或停用{}。",
                quote(&requester.name),
                quote(dep_name),
                quote(dep_name),
                quote(&requester.name)
            ),
        )
    } else {
        (
            "missing_dependency",
            format!("{}缺少前置模組{}", quote(&requester.name), quote(dep_name)),
            format!(
                "請到「探索內容」安裝{}{range_text}，或停用{}。",
                quote(dep_name),
                quote(&requester.name)
            ),
        )
    };
    let mut mods = vec![requester.clone()];
    if let Some(dep) = ctx.index.by_id(dep_id) {
        mods.push(mod_ref(dep));
    }
    b.push(
        format!("dep:{}:{dep_id}", requester.id.clone().unwrap_or_default()),
        Finding {
            kind: kind.into(),
            confidence: Confidence::High,
            title,
            detail,
            mods,
            evidence: vec![evidence(line)],
            actions,
        },
    );
}

fn dependencies(b: &mut Builder, all: &str) {
    // Fabric Loader (Messages.properties): `{mod} {version} requires {range} of {dep}, ...`.
    // {mod} is `Mod 'Name' (id)` (or `'Name' (id)` for built-in mods); {dep}
    // is `mod 'Name' (id)` when installed and the bare id when it is not.
    // Names may contain quotes ("Reese's Sodium Options").
    const REQ: &str = r"(?m)^\s*-?\s*(?:Mod )?'(.+?)' \(([\w\-.]+)\) \S+ ";
    const DEP: &str = r"(?:mod )?(?:'(.+?)' \(([\w\-.]+)\)|([\w\-.]+))";
    static FABRIC_MISSING: Lazy<Regex> = Lazy::new(|| {
        regex(&format!(r"{REQ}requires (.+?) of {DEP}, which (?:is missing|can't be loaded due to other constraints|is disabled for this environment[^!]*)!"))
    });
    static FABRIC_WRONG: Lazy<Regex> = Lazy::new(|| {
        regex(&format!(r"{REQ}requires (.+?) of {DEP}, but only the wrong versions? (?:is|are) present: ([^!\n]+)!"))
    });
    static FABRIC_BREAKS: Lazy<Regex> = Lazy::new(|| {
        regex(&format!(r"{REQ}is incompatible with (.+?) of {DEP}, (?:yet (?:a )?conflicting versions? (?:is|are)|but (?:a matching|only the|the) versions? (?:is|are)) present: ([^!\n]+)!"))
    });
    static FABRIC_INSTALL: Lazy<Regex> = Lazy::new(|| regex(r"- Install ([\w\-.]+), (version [^\s,]+|any version)"));
    static FORGE: Lazy<Regex> = Lazy::new(|| {
        regex(r"Mod ID: '([^']+)', Requested by: '([^']+)', Expected range: '([^']*)', Actual version: '([^']*)'")
    });
    // NeoForge ModSorter: `\tMod 'a' is incompatible with 'b', versions: '[1,)'; Version found: '1.0'`.
    static NEO_BREAKS: Lazy<Regex> = Lazy::new(|| {
        regex(r"Mod '([^']+)' is incompatible with '([^']+)', versions: '([^']*)'; Version found: '([^']*)'")
    });
    // Translated loading issue (`Mod X requires sodium 0.9 or above` / `Currently, sodium is not installed`).
    static NEO_ISSUE: Lazy<Regex> = Lazy::new(|| {
        regex(r"Mod ([\w\-.]+) requires ([\w\-.]+) ([^\n]*)\n\s*Currently, ([\w\-.]+) is ([^\n]+)")
    });
    static FORGE_OLD: Lazy<Regex> =
        Lazy::new(|| regex(r"MissingModsException: Mod (\S+) \(([^)]+)\) requires \[([^\]]+)\]"));
    fn dep<'a>(caps: &'a regex::Captures) -> (&'a str, &'a str) {
        let id = caps.get(5).or(caps.get(6)).map(|m| m.as_str()).unwrap_or("");
        (id, caps.get(4).map(|m| m.as_str()).unwrap_or(id))
    }

    let index = b.ctx.index;
    let mut count = 0;
    // Missing dependencies, grouped so "sodium is missing" for five mods is one finding.
    let mut missing: Vec<(String, String, Vec<(ModRef, String, String)>)> = vec![];
    for caps in FABRIC_MISSING.captures_iter(all) {
        let requester = named_ref(index, &caps[2], Some(&caps[1]));
        let (id, name) = dep(&caps);
        match missing.iter_mut().find(|(i, _, _)| i == id) {
            Some((_, _, list)) => list.push((requester, caps[3].to_string(), caps[0].to_string())),
            None => missing.push((id.to_string(), name.to_string(), vec![(requester, caps[3].to_string(), caps[0].to_string())])),
        }
        count += 1;
    }
    for (id, name, list) in missing {
        if list.len() == 1 || id == "minecraft" || id == "java" || is_loader_id(&id) {
            for (requester, range, line) in list {
                dependency_finding(b, requester, &id, &name, &range, None, &line);
            }
            continue;
        }
        let suggestion = FABRIC_INSTALL
            .captures_iter(all)
            .find(|c| c[1] == id)
            .map(|c| if &c[2] == "any version" { String::new() } else { format!("（建議 {}）", c[2].replace("version ", "")) })
            .unwrap_or_default();
        let names = list.iter().map(|(r, _, _)| quote(&r.name)).collect::<Vec<_>>().join("、");
        b.push(
            format!("missing:{id}"),
            Finding {
                kind: "missing_dependency".into(),
                confidence: Confidence::High,
                title: format!("缺少前置模組{}（{} 個模組需要）", quote(&name), list.len()),
                detail: format!(
                    "{names}都需要{}，但它沒有安裝、已被停用或無法載入。請到「探索內容」安裝{}{suggestion}；若不需要這些模組，也可以停用它們。",
                    quote(&name),
                    quote(&name)
                ),
                actions: list.iter().filter_map(|(r, _, _)| disable(r)).collect(),
                evidence: list.iter().map(|(_, _, line)| evidence(line)).collect(),
                mods: list.into_iter().map(|(r, _, _)| r).collect(),
            },
        );
    }
    for caps in FABRIC_WRONG.captures_iter(all) {
        let requester = named_ref(index, &caps[2], Some(&caps[1]));
        let (id, name) = dep(&caps);
        dependency_finding(b, requester, id, name, &caps[3], Some(&caps[7]), &caps[0]);
        count += 1;
    }
    for caps in FABRIC_BREAKS.captures_iter(all) {
        let a = named_ref(index, &caps[2], Some(&caps[1]));
        let (id, name) = dep(&caps);
        let other = named_ref(index, id, Some(name));
        let actions = [disable(&a), disable(&other)].into_iter().flatten().collect();
        b.push(
            format!("breaks:{}:{id}", &caps[2]),
            Finding {
                kind: "incompatible_mods".into(),
                confidence: Confidence::High,
                title: format!("{}與{}不相容", quote(&a.name), quote(&other.name)),
                detail: format!("這兩個模組不能同時使用（衝突的版本：{}）。請停用其中一個。", &caps[7]),
                mods: vec![a, other],
                evidence: vec![evidence(&caps[0])],
                actions,
            },
        );
        count += 1;
    }
    for caps in FORGE.captures_iter(all) {
        let requester = named_ref(index, &caps[2], None);
        let actual = &caps[4];
        let present = (!actual.is_empty() && !actual.eq_ignore_ascii_case("[MISSING]")).then_some(actual);
        dependency_finding(b, requester, &caps[1], &caps[1], &caps[3], present, &caps[0]);
        count += 1;
        if count > 10 {
            break;
        }
    }
    for caps in NEO_BREAKS.captures_iter(all) {
        let a = named_ref(index, &caps[1], None);
        let other = named_ref(index, &caps[2], None);
        let actions = [disable(&a), disable(&other)].into_iter().flatten().collect();
        b.push(
            format!("breaks:{}:{}", &caps[1], &caps[2]),
            Finding {
                kind: "incompatible_mods".into(),
                confidence: Confidence::High,
                title: format!("{}與{}不相容", quote(&a.name), quote(&other.name)),
                detail: format!("{}不能和{}的 {} 版本一起使用（目前是 {}）。請停用其中一個，或換成相容的版本。", quote(&a.name), quote(&other.name), &caps[3], &caps[4]),
                mods: vec![a, other],
                evidence: vec![evidence(&caps[0])],
                actions,
            },
        );
    }
    for caps in NEO_ISSUE.captures_iter(all) {
        let requester = named_ref(index, &caps[1], None);
        let state = caps[5].trim().trim_end_matches('.');
        let present = (!state.contains("not installed")).then_some(state);
        dependency_finding(b, requester, &caps[2], &caps[2], &caps[3], present, &caps[0]);
    }
    for caps in FORGE_OLD.captures_iter(all) {
        let requester = named_ref(index, &caps[1], Some(&caps[2]));
        for dep in caps[3].split(',') {
            let (id, range) = dep.trim().split_once('@').unwrap_or((dep.trim(), ""));
            dependency_finding(b, requester.clone(), id, id, range, None, &caps[0]);
        }
    }
}

// ------------------------------------------------------------ duplicates --

fn duplicates(b: &mut Builder) {
    let index = b.ctx.index;
    let mut groups: std::collections::BTreeMap<String, Vec<&ModFile>> = Default::default();
    for file in index.enabled() {
        if let Some(id) = file.ids.first() {
            if !parse::is_platform_mod(id) {
                groups.entry(id.to_lowercase()).or_default().push(file);
            }
        }
    }
    for (id, mut files) in groups.into_iter().filter(|(_, f)| f.len() > 1) {
        files.sort_by_key(|f| std::cmp::Reverse(f.modified));
        let keep = files[0];
        let actions = files[1..]
            .iter()
            .map(|f| FixAction::DisableMod { path: f.path.clone(), name: f.file_name.clone() })
            .collect();
        b.push(
            format!("dup:{id}"),
            Finding {
                kind: "duplicate_mods".into(),
                confidence: Confidence::High,
                title: format!("重複安裝了{}", quote(&keep.display_name())),
                detail: format!(
                    "mods 資料夾裡有 {} 個檔案都是同一個模組（{id}），載入器無法同時載入。建議保留最新的「{}」，停用其他檔案。",
                    files.len(),
                    keep.file_name
                ),
                mods: files.iter().map(|f| mod_ref(f)).collect(),
                evidence: files.iter().map(|f| f.file_name.clone()).collect(),
                actions,
            },
        );
    }
}

/// Duplicates the loader reported that the index did not already find.
fn duplicates_logged(b: &mut Builder, all: &str) {
    // Forge: `\tMod ID: 'x' from mod files: a.jar, b.jar`; NeoForge:
    // `Mod x is present in multiple files: a.jar, b.jar`.
    static LOGGED: Lazy<Regex> = Lazy::new(|| {
        regex(r"(?m)(?:Mod ID: '([\w\-.]+)' from mod files: |Mod ([\w\-.]+) is present in multiple files: )([^\n]+)")
    });
    let index = b.ctx.index;
    for caps in LOGGED.captures_iter(all) {
        let id = caps.get(1).or(caps.get(2)).unwrap().as_str().to_lowercase();
        let files: Vec<&ModFile> = caps[3]
            .split(',')
            .filter_map(|f| index.by_file_name(f.trim().rsplit(['/', '\\']).next().unwrap_or("")))
            .collect();
        let mods: Vec<ModRef> = files.iter().map(|f| mod_ref(f)).collect();
        let actions = files.iter().skip(1).map(|f| FixAction::DisableMod { path: f.path.clone(), name: f.file_name.clone() }).collect();
        b.push(
            format!("dup:{id}"),
            Finding {
                kind: "duplicate_mods".into(),
                confidence: Confidence::High,
                title: format!("重複安裝了{}", quote(&id)),
                detail: format!("載入器發現 {id} 在多個檔案裡（{}），請只保留一個。", caps[3].trim()),
                mods,
                evidence: vec![evidence(&caps[0])],
                actions,
            },
        );
    }
}

// ---------------------------------------------------------- wrong loader --

fn wrong_loader(b: &mut Builder) {
    let ctx = b.ctx;
    let index = ctx.index;
    let connector = index.by_id("connector").is_some();
    let modern_neo = {
        let mut parts = ctx.minecraft_version.split('.').filter_map(|p| p.parse::<u32>().ok());
        let (major, minor, patch) = (parts.next().unwrap_or(1), parts.next().unwrap_or(0), parts.next().unwrap_or(0));
        major > 1 || minor > 20 || (minor == 20 && patch >= 5)
    };
    let (label, wrong): (&str, Vec<&ModFile>) = match ctx.loader {
        Loader::Fabric => (
            "Forge／NeoForge",
            index.enabled().filter(|f| (f.loaders.forge || f.loaders.neoforge) && !f.loaders.fabric && !f.loaders.quilt).collect(),
        ),
        Loader::Forge => (
            "Fabric 或 NeoForge",
            index
                .enabled()
                .filter(|f| {
                    !f.loaders.forge
                        && ((f.loaders.neoforge) || (!connector && (f.loaders.fabric || f.loaders.quilt)))
                })
                .collect(),
        ),
        Loader::Neoforge => (
            if modern_neo { "Fabric 或 Forge" } else { "Fabric" },
            index
                .enabled()
                .filter(|f| {
                    !f.loaders.neoforge
                        && ((!connector && (f.loaders.fabric || f.loaders.quilt) && !f.loaders.forge)
                            || (modern_neo && f.loaders.forge))
                })
                .collect(),
        ),
        Loader::Vanilla => ("模組", index.enabled().filter(|f| !f.ids.is_empty()).collect()),
    };
    if wrong.is_empty() {
        return;
    }
    let loader_name = match ctx.loader {
        Loader::Fabric => "Fabric",
        Loader::Forge => "Forge",
        Loader::Neoforge => "NeoForge",
        Loader::Vanilla => "原版",
    };
    let title = if ctx.loader == Loader::Vanilla {
        "原版實例裡放了模組".to_string()
    } else {
        format!("有 {} 個模組不是給 {loader_name} 用的", wrong.len())
    };
    b.push(
        "wrong_loader".into(),
        Finding {
            kind: "wrong_loader".into(),
            confidence: Confidence::Medium,
            title,
            detail: format!(
                "這些檔案是 {label} 的模組，這個 {loader_name} 實例無法載入它們。請改下載 {loader_name} 版本，或停用它們。"
            ),
            mods: wrong.iter().take(10).map(|f| mod_ref(f)).collect(),
            evidence: wrong.iter().take(10).map(|f| f.file_name.clone()).collect(),
            actions: wrong
                .iter()
                .take(10)
                .map(|f| FixAction::DisableMod { path: f.path.clone(), name: f.display_name() })
                .collect(),
        },
    );
}

// ----------------------------------------------------------- mod loading --

fn mod_loading(b: &mut Builder, all: &str) {
    static SECTION: Lazy<Regex> = Lazy::new(|| regex(r"^-- (?:MOD|Mod loading issue for:) ([\w\-]+) --"));
    static MOD_FILE: Lazy<Regex> = Lazy::new(|| regex(r"(?i)^\s*Mod File: (.+)$"));
    static FAILURE: Lazy<Regex> = Lazy::new(|| regex(r"(?i)^\s*Failure message: (.+)$"));
    static FAILED: Lazy<Regex> =
        Lazy::new(|| regex(r"(?m)^[^\n]*?(?:- |: |^\s*)([^\n:]+?) \(([\w\-.]+)\) (?:has failed to load correctly|has class loading errors|encountered an error (?:while dispatching|during|processing)|is missing a feature it requires)"));
    static ENTRYPOINT: Lazy<Regex> =
        Lazy::new(|| regex(r"Could not execute entrypoint stage '(\w+)' due to errors, provided by '([^']+)'"));

    let index = b.ctx.index;
    let mut found: Vec<(String, Option<String>, Option<String>, String)> = vec![]; // id, jar, message, evidence
    let mut section: Option<(String, Option<String>, Option<String>)> = None;
    for line in all.lines() {
        if let Some(caps) = SECTION.captures(line) {
            if let Some((id, jar, msg)) = section.take() {
                found.push((id.clone(), jar, msg.clone(), msg.unwrap_or(id)));
            }
            section = Some((caps[1].to_string(), None, None));
        } else if let Some((_, jar, msg)) = section.as_mut() {
            if let Some(c) = MOD_FILE.captures(line) {
                *jar = Some(c[1].trim().rsplit(['/', '\\']).next().unwrap_or("").to_string());
            } else if let Some(c) = FAILURE.captures(line) {
                *msg = Some(c[1].trim().to_string());
            } else if line.starts_with("-- ") {
                let (id, jar, msg) = section.take().unwrap();
                found.push((id.clone(), jar, msg.clone(), msg.unwrap_or(id)));
            }
        }
    }
    if let Some((id, jar, msg)) = section.take() {
        found.push((id.clone(), jar, msg.clone(), msg.unwrap_or(id)));
    }
    for caps in FAILED.captures_iter(all) {
        found.push((caps[2].to_string(), None, None, caps[0].to_string()));
    }
    for caps in ENTRYPOINT.captures_iter(all) {
        found.push((caps[2].to_string(), None, None, caps[0].to_string()));
    }
    for (id, jar, message, line) in found {
        if parse::is_platform_mod(&id) {
            continue;
        }
        let file = jar.as_deref().and_then(|j| index.by_file_name(j)).or_else(|| index.by_id(&id));
        let target = file.map(mod_ref).unwrap_or_else(|| named_ref(index, &id, None));
        let detail = match &message {
            Some(m) => format!("{}在載入時出錯：{}。請更新這個模組，或先停用它。", quote(&target.name), evidence(m)),
            None => format!("{}在載入時出錯。請更新這個模組，或先停用它。", quote(&target.name)),
        };
        b.push(
            format!("load:{}", target.path.clone().unwrap_or(id.clone())),
            Finding {
                kind: "mod_load_error".into(),
                confidence: Confidence::High,
                title: format!("{}無法載入", quote(&target.name)),
                detail,
                mods: vec![target.clone()],
                evidence: vec![evidence(&line)],
                actions: disable(&target).into_iter().collect(),
            },
        );
    }
}

// --------------------------------------------------------------- mixins --

fn mixins(b: &mut Builder, all: &str) {
    static FAILED: Lazy<Regex> = Lazy::new(|| {
        regex(r"Mixin \[([^\]]+?)\] from phase \[\w+\] in config \[([^\]]+)\] (?:from mod \[?([\w\-]+)\]? )?FAILED during (\w+)")
    });
    static CRITICAL: Lazy<Regex> = Lazy::new(|| {
        regex(r"(?:Critical injection failure|InvalidInjectionException|InjectionError|InvalidMixinException|MixinApplyError)[^\n]*?([\w.\-]+\.json):([\w.$]+)(?: from mod ([\w\-]+))?")
    });
    static APPLY: Lazy<Regex> = Lazy::new(|| regex(r"Mixin apply for mod ([\w\-]+) failed ([\w.\-]+\.json)"));

    let fatal = all.contains("MixinTransformerError") || all.contains("MixinApplyError") || all.contains("Critical injection failure");
    if !fatal && !FAILED.is_match(all) {
        return;
    }
    let index = b.ctx.index;
    let mut hits: Vec<(Option<String>, String, String)> = vec![]; // mod id, config, evidence
    for caps in FAILED.captures_iter(all) {
        hits.push((caps.get(3).map(|m| m.as_str().to_string()), caps[2].to_string(), caps[0].to_string()));
    }
    for caps in CRITICAL.captures_iter(all) {
        hits.push((caps.get(3).map(|m| m.as_str().to_string()), caps[1].to_string(), caps[0].to_string()));
    }
    if fatal {
        for caps in APPLY.captures_iter(all) {
            hits.push((Some(caps[1].to_string()), caps[2].to_string(), caps[0].to_string()));
        }
    }
    for (id, config, line) in hits.into_iter().take(6) {
        let file = id.as_deref().and_then(|id| index.by_id(id)).or_else(|| index.by_mixin_config(&config));
        let target = match file {
            Some(f) => mod_ref(f),
            None => match &id {
                Some(id) => named_ref(index, id, None),
                None => ModRef { id: None, name: config.clone(), path: None, version: None },
            },
        };
        if target.id.as_deref().is_some_and(parse::is_platform_mod) {
            continue;
        }
        b.push(
            format!("mixin:{}", target.path.clone().unwrap_or(config.clone())),
            Finding {
                kind: "mixin_failure".into(),
                confidence: if fatal { Confidence::High } else { Confidence::Medium },
                title: format!("{}的 Mixin 注入失敗", quote(&target.name)),
                detail: format!(
                    "{}修改遊戲程式碼時失敗（{config}），通常是模組版本和 Minecraft／其他模組不相容。請更新它或先停用。",
                    quote(&target.name)
                ),
                mods: vec![target.clone()],
                evidence: vec![evidence(&line)],
                actions: disable(&target).into_iter().collect(),
            },
        );
    }
}

// ------------------------------------------------------------ corrupted --

fn corrupted(b: &mut Builder, all: &str) {
    static ZIP: Lazy<Regex> = Lazy::new(|| {
        regex(r"(?i)(ZipException|ZipError|zip END header not found|invalid LOC header|invalid CEN header|zip file is empty|error in opening zip file)")
    });
    static JAR: Lazy<Regex> = Lazy::new(|| regex(r#"([^\s\[\]'"():*?<>|]+\.jar)"#));
    static MAIN: Lazy<Regex> = Lazy::new(|| {
        regex(r"(Could not find or load main class [\w.$]+|ClassNotFoundException: (?:net\.minecraft\.client\.main\.Main|cpw\.mods\.\S+|net\.fabricmc\.loader\.\S+|net\.minecraft\.launchwrapper\.Launch))")
    });
    // Forge/NeoForge `fml.modloading(issue).brokenfile.*` messages.
    static INVALID: Lazy<Regex> = Lazy::new(|| {
        regex(r"File (.+?\.(?:jar|zip)) (is not a valid mod file|is not a jar file|is a Fabric mod|is a Quilt mod|is a LiteLoader mod|is for Minecraft Forge or an older version of NeoForge|is for an old(?:er)? version of (?:Minecraft )?Forge|is an incompatible version of OptiFine|is a Bukkit[^\n]*? plugin|has an unrecognized FML mod-type)")
    });

    let index = b.ctx.index;
    let lines: Vec<&str> = all.lines().collect();
    let mut game_files = None;
    for (i, line) in lines.iter().enumerate() {
        if !ZIP.is_match(line) {
            continue;
        }
        let context = [i.checked_sub(1).map(|p| lines[p]), Some(*line)];
        let jar = context.iter().flatten().flat_map(|l| JAR.find_iter(l)).map(|m| m.as_str().rsplit(['/', '\\']).next().unwrap_or("").to_string()).find(|j| !j.is_empty());
        match jar.as_deref().and_then(|j| index.by_file_name(j)) {
            Some(file) => {
                let target = mod_ref(file);
                b.push(
                    format!("corrupt:{}", file.path),
                    Finding {
                        kind: "corrupted_mod".into(),
                        confidence: Confidence::High,
                        title: format!("{}的檔案已損毀", quote(&target.name)),
                        detail: "這個 jar 檔無法讀取，可能是下載不完整。請重新下載這個模組，或先停用它。".into(),
                        mods: vec![target.clone()],
                        evidence: vec![evidence(line)],
                        actions: disable(&target).into_iter().collect(),
                    },
                );
            }
            None => game_files = game_files.or(Some(evidence(line))),
        }
    }
    for caps in INVALID.captures_iter(all) {
        let name = caps[1].rsplit(['/', '\\']).next().unwrap_or("").to_string();
        if let Some(file) = index.by_file_name(&name) {
            if b.blamed().contains(&file.path) {
                continue; // already listed, e.g. by the wrong loader check
            }
            let target = mod_ref(file);
            let reason = &caps[2];
            let (title, detail) = if reason.contains("not a valid") || reason.contains("not a jar") || reason.contains("unrecognized") {
                (
                    format!("「{}」不是有效的模組", file.file_name),
                    "載入器無法辨識這個檔案，可能已損毀或不是模組。請重新下載，或停用它。".to_string(),
                )
            } else {
                (
                    format!("「{}」不適用於這個載入器", file.file_name),
                    format!("載入器回報這個檔案{}，無法載入。請下載這個實例載入器對應的版本，或停用它。", reason.replace("is a ", "是 ").replace("is for ", "是給 ").replace("is an ", "是 ")),
                )
            };
            b.push(
                format!("corrupt:{}", file.path),
                Finding {
                    kind: "invalid_mod".into(),
                    confidence: Confidence::Medium,
                    title,
                    detail,
                    mods: vec![target.clone()],
                    evidence: vec![evidence(&caps[0])],
                    actions: disable(&target).into_iter().collect(),
                },
            );
        }
    }
    let main = MAIN.find(all).map(|m| evidence(m.as_str()));
    if let Some(line) = main.or(game_files) {
        b.push(
            "game_files".into(),
            Finding {
                kind: "corrupted_game".into(),
                confidence: Confidence::High,
                title: "遊戲檔案不完整或已損毀".into(),
                detail: "Minecraft 或模組載入器的檔案無法讀取。執行「驗證檔案」會重新下載有問題的檔案。".into(),
                mods: vec![],
                evidence: vec![line],
                actions: vec![FixAction::VerifyFiles],
            },
        );
    }
}

// ------------------------------------------------------------- graphics --

fn graphics(b: &mut Builder, all: &str, hs_err: Option<&str>) {
    static FRAME: Lazy<Regex> = Lazy::new(|| regex(r"(?m)^#\s+[CjJvV]\s+\[([^\]+\s]+)"));
    static GL: Lazy<Regex> = Lazy::new(|| {
        regex(r"(Pixel format not accelerated|GLFW error 6554[23][^\n]*|WGL: The driver does not appear to support OpenGL|Couldn't set pixel format|No OpenGL context found in the current thread|OpenGL [\d.]+ (?:is )?(?:not supported|unavailable)[^\n]*|Failed to create the GLFW window|VK_ERROR_DEVICE_LOST|DXGI_ERROR_DEVICE_REMOVED|timeout reached when waiting for VK semaphore|EXCEPTION_ACCESS_VIOLATION)")
    });
    let vendor = |module: &str| -> Option<&'static str> {
        let m = module.to_lowercase();
        if m.starts_with("atio") || m.starts_with("atig") || m.starts_with("amdx") || m.starts_with("amdvlk") {
            Some("AMD")
        } else if m.starts_with("nvogl") || m.starts_with("nvwgf") || m.starts_with("nvd3d") || m.starts_with("nvoptix") {
            Some("NVIDIA")
        } else if m.starts_with("ig") && (m.contains("icd") || m.starts_with("igc") || m.starts_with("igd")) {
            Some("Intel")
        } else {
            None
        }
    };
    let module = hs_err.and_then(|t| FRAME.captures(t)).map(|c| c[1].to_string());
    if let Some(module) = &module {
        let (title, detail) = match vendor(module) {
            Some(v) => (
                format!("{v} 顯示卡驅動程式崩潰"),
                format!("遊戲在 {v} 顯示卡驅動（{module}）裡崩潰。請到 {v} 官網更新驅動程式；若使用光影，先關閉光影或停用 Iris／OptiFine 測試。"),
            ),
            None if module.to_lowercase().starts_with("jvm") => (
                "Java 本身崩潰".into(),
                "Java 虛擬機發生內部錯誤。可以嘗試降低最大記憶體，或改用其他 Java 版本／更新 Java。".into(),
            ),
            None if module.to_lowercase().contains("lwjgl") || module.to_lowercase().contains("glfw") => (
                "繪圖函式庫崩潰".into(),
                format!("遊戲在 {module} 崩潰，通常與顯示卡驅動有關。請更新顯示卡驅動程式。"),
            ),
            None => (
                "遊戲在原生程式碼中崩潰".into(),
                format!("崩潰發生在 {module}。若是顯示卡或錄影／覆蓋軟體（Discord、RivaTuner、OBS 等）的檔案，請更新或關閉它們。"),
            ),
        };
        b.push(
            "native".into(),
            Finding {
                kind: "native_crash".into(),
                confidence: Confidence::High,
                title,
                detail,
                mods: vec![],
                evidence: vec![format!("Problematic frame: {module}")],
                actions: vec![],
            },
        );
        return;
    }
    if let Some(m) = GL.find(all) {
        if m.as_str() == "EXCEPTION_ACCESS_VIOLATION" && hs_err.is_none() {
            return;
        }
        b.push(
            "graphics".into(),
            Finding {
                kind: "graphics_driver".into(),
                confidence: Confidence::High,
                title: "顯示卡或驅動程式問題".into(),
                detail: "遊戲無法正常使用顯示卡。請到顯示卡廠商官網更新驅動程式；筆電請在實例設定中改用獨立顯示卡，並關閉光影後再試。".into(),
                mods: vec![],
                evidence: vec![evidence(m.as_str())],
                actions: vec![],
            },
        );
    }
}

// ---------------------------------------------------------------- blame --

/// The exception that ended the game: the crash report's first chain, or the
/// last one printed before the process exited.
fn crash_chain(texts: &Texts) -> Option<Chain> {
    if let Some(report) = &texts.crash_report {
        if let Some(chain) = parse::chains(report).into_iter().next() {
            return Some(chain);
        }
    }
    for text in [texts.latest_log.as_deref(), Some(texts.output.as_str())].into_iter().flatten() {
        if let Some(at) = text.rfind("---- Minecraft Crash Report ----") {
            if let Some(chain) = parse::chains(&text[at..]).into_iter().next() {
                return Some(chain);
            }
        }
    }
    parse::chains(&texts.output).into_iter().last()
}

/// Owner of a stack frame, if it is a mod the user installed.
fn frame_owner<'a>(index: &'a ModIndex, text: &str) -> Option<ModRefSource<'a>> {
    let frame = parse::frame(text)?;
    if let Some(id) = parse::mixin_owner(&frame.method) {
        if !parse::is_platform_mod(&id) {
            return Some(index.by_id(&id).map(ModRefSource::File).unwrap_or(ModRefSource::Id(id)));
        }
    }
    if let Some(module) = frame.module.as_deref().filter(|m| !parse::is_platform_mod(m) && !m.contains('.')) {
        if let Some(file) = index.by_id(module) {
            return Some(ModRefSource::File(file));
        }
    }
    if let Some(file) = frame.jar.as_deref().and_then(|j| index.by_file_name(j)) {
        if !file.ids.first().is_some_and(|id| parse::is_platform_mod(id)) {
            return Some(ModRefSource::File(file));
        }
    }
    if parse::is_platform_class(&frame.class) {
        return None;
    }
    let file = index.by_class(&frame.class)?;
    (!file.ids.first().is_some_and(|id| parse::is_platform_mod(id))).then_some(ModRefSource::File(file))
}

enum ModRefSource<'a> {
    File(&'a ModFile),
    Id(String),
}

impl ModRefSource<'_> {
    fn to_ref(&self) -> ModRef {
        match self {
            ModRefSource::File(f) => mod_ref(f),
            ModRefSource::Id(id) => ModRef { id: Some(id.clone()), name: id.clone(), path: None, version: None },
        }
    }
}

fn linkage_class(class: &str, message: &str) -> Option<String> {
    static QUALIFIED: Lazy<Regex> = Lazy::new(|| regex(r"([A-Za-z_$][\w$]*(?:[./][A-Za-z_$][\w$]*){2,})"));
    let short = class.rsplit('.').next().unwrap_or(class);
    let member = matches!(short, "NoSuchMethodError" | "NoSuchFieldError" | "AbstractMethodError");
    let head = message.split('(').next().unwrap_or(message);
    let name = QUALIFIED.find_iter(head).last()?.as_str().replace('/', ".");
    if member && name.split('.').count() > 2 {
        return name.rsplit_once('.').map(|(c, _)| c.to_string());
    }
    Some(name)
}

fn blame(b: &mut Builder, chain: &Chain, report: &str) {
    static SUSPECT: Lazy<Regex> = Lazy::new(|| regex(r"^\s*(?:Suspected Mods?:\s*)?(.+?) \(([\w\-]+)\), Version: (\S+)"));
    let index = b.ctx.index;
    let already = b.blamed();
    let root = chain.last().unwrap();

    // Linkage errors name the class that is missing or changed.
    let linkage = ["NoSuchMethodError", "NoSuchFieldError", "NoClassDefFoundError", "ClassNotFoundException", "AbstractMethodError", "IncompatibleClassChangeError"];
    if let Some(block) = chain.iter().rev().find(|e| linkage.iter().any(|l| e.class.ends_with(l))) {
        // The calling method is the top frame; anything deeper is a guess.
        let caller = block.frames.first().and_then(|f| frame_owner(index, f));
        let missing = linkage_class(&block.class, &block.message);
        if let (Some(caller), Some(missing)) = (caller, missing) {
            let caller = caller.to_ref();
            let owner = (!parse::is_platform_class(&missing)).then(|| index.by_class(&missing)).flatten().map(mod_ref);
            let owner = owner.filter(|o| o.path != caller.path);
            let (title, detail, mods) = if let Some(owner) = owner {
                (
                    format!("{}與{}版本不相容", quote(&caller.name), quote(&owner.name)),
                    format!(
                        "{}使用了{}裡已經不存在的功能（{}）。通常是其中一個模組太新或太舊：請把兩個模組更新到互相支援的版本，或先停用{}。",
                        quote(&caller.name),
                        quote(&owner.name),
                        missing,
                        quote(&caller.name)
                    ),
                    vec![caller.clone(), owner],
                )
            } else if missing.starts_with("net.minecraft.") || missing.starts_with("com.mojang.") {
                (
                    format!("{}不支援目前的 Minecraft 版本", quote(&caller.name)),
                    format!(
                        "{}找不到 Minecraft {} 的程式碼（{missing}），可能是給其他 Minecraft 版本的模組。請下載對應版本，或停用它。",
                        quote(&caller.name),
                        b.ctx.minecraft_version
                    ),
                    vec![caller.clone()],
                )
            } else {
                (
                    format!("{}缺少需要的前置模組或函式庫", quote(&caller.name)),
                    format!(
                        "{}找不到 {missing}。請確認它的前置模組都已安裝且版本正確，或先停用它。",
                        quote(&caller.name)
                    ),
                    vec![caller.clone()],
                )
            };
            if caller.path.as_ref().is_none_or(|p| !already.contains(p)) {
                b.push(
                    format!("link:{}", caller.path.clone().unwrap_or(caller.name.clone())),
                    Finding {
                        kind: "mod_incompatible".into(),
                        confidence: Confidence::High,
                        title,
                        detail,
                        mods,
                        evidence: vec![evidence(&block.headline())],
                        actions: disable(&caller).into_iter().collect(),
                    },
                );
            }
            return;
        }
    }

    // Forge/NeoForge name a suspect in the crash report head.
    let mut suspects = vec![];
    let mut reading = false;
    for line in report.lines() {
        if line.trim_start().starts_with("Suspected Mod") {
            reading = true;
            if line.contains("NONE") {
                break;
            }
        }
        if reading {
            match SUSPECT.captures(line) {
                Some(caps) => suspects.push((caps[1].trim().to_string(), caps[2].to_string())),
                None if !line.trim_start().starts_with("Suspected Mod") => break,
                None => {}
            }
        }
    }
    let suspect = suspects
        .iter()
        .filter(|(_, id)| !parse::is_platform_mod(id))
        .map(|(name, id)| named_ref(index, id, Some(name)))
        .next();

    // First mod frame of the root cause, then of the outer exceptions.
    let mut owner = None;
    for (depth, block) in chain.iter().rev().enumerate() {
        if let Some((position, found)) = block.frames.iter().enumerate().find_map(|(i, f)| frame_owner(index, f).map(|o| (i, o))) {
            owner = Some((depth == 0 && position < 12, found.to_ref()));
            break;
        }
    }
    let (strong, target) = match (suspect, owner) {
        (Some(s), _) => (true, s),
        (None, Some((strong, o))) => (strong, o),
        (None, None) => {
            if !namespace_suspect(b, report, root) {
                mixin_suspects(b, report, root);
            }
            return;
        }
    };
    if target.path.as_ref().is_some_and(|p| already.contains(p)) {
        return;
    }
    b.push(
        format!("blame:{}", target.path.clone().unwrap_or(target.name.clone())),
        Finding {
            kind: "mod_crash".into(),
            confidence: if strong { Confidence::Medium } else { Confidence::Low },
            title: format!("崩潰很可能由{}造成", quote(&target.name)),
            detail: format!(
                "崩潰時出錯的程式碼屬於{}（{}）。請先更新這個模組；若仍然崩潰，停用它後再啟動確認。",
                quote(&target.name),
                root.headline()
            ),
            mods: vec![target.clone()],
            evidence: vec![evidence(&root.headline())],
            actions: disable(&target).into_iter().collect(),
        },
    );
}

/// Crash report details name the entity or block being processed
/// (`Entity Type: modid:thing`); a mod namespace there is a lead.
fn namespace_suspect(b: &mut Builder, report: &str, root: &parse::ExceptionBlock) -> bool {
    static DETAIL: Lazy<Regex> = Lazy::new(|| {
        regex(r"(?m)^\s*(Entity Type|Block|Block entity type|Name): (?:Block\{)?([a-z0-9_\-.]+):([a-z0-9_/\-.]+)")
    });
    let index = b.ctx.index;
    for caps in DETAIL.captures_iter(report) {
        let namespace = &caps[2];
        if namespace == "minecraft" || parse::is_platform_mod(namespace) {
            continue;
        }
        let Some(file) = index.by_id(namespace) else { continue };
        let target = mod_ref(file);
        let what = if caps[1].starts_with("Entity") { "實體" } else { "方塊" };
        b.push(
            format!("ns:{}", file.path),
            Finding {
                kind: "mod_crash".into(),
                confidence: Confidence::Low,
                title: format!("可能與{}有關", quote(&target.name)),
                detail: format!(
                    "崩潰時遊戲正在處理{}的{what}「{}:{}」（{}）。請更新這個模組，或停用後再試。",
                    quote(&target.name),
                    namespace,
                    &caps[3],
                    root.headline()
                ),
                mods: vec![target.clone()],
                evidence: vec![evidence(&caps[0])],
                actions: disable(&target).into_iter().collect(),
            },
        );
        return true;
    }
    false
}

/// When no mod frame is in the stack, the "Mixins in Stacktrace" section
/// still shows which mods changed the code that crashed.
fn mixin_suspects(b: &mut Builder, report: &str, root: &parse::ExceptionBlock) {
    static CONFIG: Lazy<Regex> = Lazy::new(|| regex(r"\(([\w.\-]+\.json)\)\s*$"));
    let index = b.ctx.index;
    let Some(start) = report.find("Mixins in Stacktrace:") else { return };
    let section = report[start..].split("\n\n").next().unwrap_or("");
    let mut mods: Vec<ModRef> = vec![];
    for line in section.lines() {
        let Some(caps) = CONFIG.captures(line) else { continue };
        let Some(file) = index.by_mixin_config(&caps[1]) else { continue };
        if file.ids.first().is_some_and(|id| parse::is_platform_mod(id)) || mods.iter().any(|m| m.path.as_deref() == Some(&file.path)) {
            continue;
        }
        mods.push(mod_ref(file));
    }
    // A long list is not a useful lead.
    if mods.is_empty() || mods.len() > 5 || b.findings.iter().any(|f| f.confidence == Confidence::High) {
        return;
    }
    let names = mods.iter().map(|m| quote(&m.name)).collect::<Vec<_>>().join("、");
    b.push(
        "mixin_suspects".into(),
        Finding {
            kind: "mod_crash".into(),
            confidence: Confidence::Low,
            title: format!("可能相關的模組：{names}"),
            detail: format!(
                "崩潰發生在 Minecraft 程式碼（{}），而這些模組修改過那段程式碼。可以逐一停用它們找出原因。",
                root.headline()
            ),
            actions: mods.iter().filter_map(disable).collect(),
            mods,
            evidence: vec![evidence(&root.headline())],
        },
    );
}

// ------------------------------------------------------------- watchdog --

fn watchdog(b: &mut Builder, all: &str) {
    if b.findings.iter().any(|f| f.confidence == Confidence::High) {
        return;
    }
    if all.contains("Watchdog (Client shutdown") {
        b.push(
            "watchdog".into(),
            Finding {
                kind: "shutdown_hang".into(),
                confidence: Confidence::Medium,
                title: "關閉遊戲時卡住".into(),
                detail: "遊戲在關閉過程中有背景工作沒有及時結束，被強制終止。這通常不影響存檔；若每次關閉都發生，可能是世界生成類模組（如 Distant Horizons）或存檔過大造成。".into(),
                mods: vec![],
                evidence: vec!["Watchdog (Client shutdown)".into()],
                actions: vec![],
            },
        );
    } else if let Some(at) = all.find("A single server tick took") {
        b.push(
            "watchdog".into(),
            Finding {
                kind: "server_hang".into(),
                confidence: Confidence::Medium,
                title: "世界運算卡住太久".into(),
                detail: "內建伺服器有一次運算超過 60 秒，被看門狗強制結束。可能是某個模組無限迴圈、世界中有大量實體或電腦效能不足。".into(),
                mods: vec![],
                evidence: vec![evidence(all[at..].lines().next().unwrap_or(""))],
                actions: vec![],
            },
        );
    }
}

// ------------------------------------------------------------- fallback --

fn fallback(b: &mut Builder, exception: Option<&str>) {
    if !b.findings.is_empty() {
        return;
    }
    let code = b.ctx.exit_code;
    let (title, detail) = match code {
        Some(-1073741819) | Some(-1073740791) | Some(-1073740940) => (
            "遊戲在原生程式碼中崩潰".to_string(),
            "退出碼表示記憶體存取錯誤，最常見的原因是顯示卡驅動程式。請更新顯示卡驅動，並關閉光影與覆蓋軟體後再試。".to_string(),
        ),
        Some(-805306369) => (
            "遊戲被 Windows 強制結束".to_string(),
            "遊戲沒有回應，被 Windows 或使用者強制關閉。可能是載入時間過長或卡住。".to_string(),
        ),
        _ => match exception {
            Some(e) => (
                "找不到明確的原因".to_string(),
                format!("遊戲因為「{e}」結束，但無法判斷是哪個模組造成。請查看日誌，或逐一停用最近加入的模組。"),
            ),
            None => (
                "找不到崩潰報告".to_string(),
                format!(
                    "遊戲異常結束（退出碼 {}），但沒有留下崩潰報告。請查看日誌中最後的錯誤訊息。",
                    code.map(|c| c.to_string()).unwrap_or_else(|| "未知".into())
                ),
            ),
        },
    };
    b.push(
        "fallback".into(),
        Finding {
            kind: "unknown".into(),
            confidence: Confidence::Low,
            title,
            detail,
            mods: vec![],
            evidence: exception.map(|e| vec![evidence(e)]).unwrap_or_default(),
            actions: vec![],
        },
    );
}
