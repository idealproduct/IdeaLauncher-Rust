//! Text parsing helpers: Java exception chains and stack frames.

use once_cell::sync::Lazy;
use regex::Regex;

#[derive(Debug, Clone, PartialEq)]
pub struct ExceptionBlock {
    pub class: String,
    pub message: String,
    pub frames: Vec<String>,
}

impl ExceptionBlock {
    pub fn headline(&self) -> String {
        let short = self.class.rsplit('.').next().unwrap_or(&self.class);
        let message: String = self.message.lines().next().unwrap_or("").chars().take(240).collect();
        if message.is_empty() {
            short.to_string()
        } else {
            format!("{short}: {message}")
        }
    }
}

/// One thrown exception followed by its `Caused by` chain.
pub type Chain = Vec<ExceptionBlock>;

static HEADER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r#"^\s*(Caused by: )?(?:Exception in thread "[^"]*" )?((?:[a-zA-Z_$][\w$]*\.)+[\w$]*(?:Exception|Error|Throwable|Failure)[\w$]*)(?::\s?(.*))?$"#,
    )
    .unwrap()
});
static FRAME: Lazy<Regex> = Lazy::new(|| Regex::new(r"^\s+at (.+)$").unwrap());

/// Finds every exception chain in `text`. A header only counts once a stack
/// frame follows it, which filters out log lines that merely mention an
/// exception name.
pub fn chains(text: &str) -> Vec<Chain> {
    let mut out: Vec<Chain> = vec![];
    let mut current: Option<(bool, ExceptionBlock)> = None;
    let mut extra_lines = 0;
    let mut in_chain = false;
    let flush = |current: &mut Option<(bool, ExceptionBlock)>, out: &mut Vec<Chain>, in_chain: &mut bool| {
        if let Some((caused, block)) = current.take() {
            if block.frames.is_empty() {
                return;
            }
            if caused && *in_chain {
                out.last_mut().unwrap().push(block);
            } else {
                out.push(vec![block]);
                *in_chain = true;
            }
        }
    };
    for line in text.lines() {
        if let Some(caps) = FRAME.captures(line) {
            if let Some((_, block)) = current.as_mut() {
                if block.frames.len() < 400 {
                    block.frames.push(caps[1].trim().to_string());
                }
                extra_lines = 0;
            }
            continue;
        }
        if let Some(caps) = HEADER.captures(line) {
            flush(&mut current, &mut out, &mut in_chain);
            let caused = caps.get(1).is_some();
            if !caused {
                in_chain = false;
            }
            current = Some((
                caused,
                ExceptionBlock {
                    class: caps[2].to_string(),
                    message: caps.get(3).map(|m| m.as_str().trim().to_string()).unwrap_or_default(),
                    frames: vec![],
                },
            ));
            extra_lines = 0;
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("...") && trimmed.ends_with("more") || trimmed.starts_with("Suppressed:") {
            continue;
        }
        match current.as_mut() {
            // Multi-line messages come before the first frame.
            Some((_, block)) if block.frames.is_empty() && extra_lines < 6 && !trimmed.is_empty() => {
                block.message.push('\n');
                block.message.push_str(trimmed);
                extra_lines += 1;
            }
            Some((_, block)) if block.frames.is_empty() && trimmed.is_empty() && extra_lines < 6 => {
                extra_lines += 1;
            }
            Some(_) => {
                flush(&mut current, &mut out, &mut in_chain);
                if !trimmed.is_empty() {
                    in_chain = false;
                }
            }
            None => {
                if !trimmed.is_empty() {
                    in_chain = false;
                }
            }
        }
    }
    flush(&mut current, &mut out, &mut in_chain);
    out
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Frame {
    /// Fully qualified class name.
    pub class: String,
    pub method: String,
    /// Module of a Forge/NeoForge `TRANSFORMER/<modid>@<version>/` frame.
    pub module: Option<String>,
    /// Jar named in a Forge `~[file.jar%23123!/:?]` suffix.
    pub jar: Option<String>,
}

static FRAME_PARTS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"^(?:(?:[A-Z][A-Z\-]*)/(?P<module>[^/@\s]+)(?:@[^/\s]*)?/|[\w.\-]+(?:@[^/\s]*)?//?)?(?P<qual>[\w$.]+)\.(?P<method><?[\w$]+>?)\([^)]*\)(?:\s*~?\[(?P<jar>[^\]]*)\])?",
    )
    .unwrap()
});

pub fn frame(text: &str) -> Option<Frame> {
    let caps = FRAME_PARTS.captures(text.trim())?;
    let jar = caps.name("jar").map(|m| m.as_str()).and_then(|jar| {
        let name = jar.split("%23").next().unwrap_or(jar).split('!').next().unwrap_or(jar);
        let name = name.trim_end_matches(":?").trim();
        name.to_lowercase().ends_with(".jar").then(|| name.rsplit(['/', '\\']).next().unwrap_or(name).to_string())
    });
    Some(Frame {
        class: caps["qual"].to_string(),
        method: caps["method"].to_string(),
        module: caps.name("module").map(|m| m.as_str().to_string()),
        jar,
    })
}

static MIXIN_HANDLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"^(?:handler|redirect|modify\w*|wrapOperation|wrapWithCondition|localvar|constant|inject|md|mixinextras\$\w+)\$[a-z0-9]{3,}\$([A-Za-z0-9_\-]+)\$").unwrap()
});

/// Mod id encoded in a Fabric mixin handler name
/// (`handler$dbh000$lithium$update...`).
pub fn mixin_owner(method: &str) -> Option<String> {
    MIXIN_HANDLER.captures(method).map(|c| c[1].to_string())
}

/// Packages that never point at a mod the user installed.
pub fn is_platform_class(class: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "java.", "javax.", "jdk.", "sun.", "com.sun.", "net.minecraft.", "com.mojang.", "net.minecraftforge.",
        "net.neoforged.", "cpw.mods.", "net.fabricmc.loader.", "net.fabricmc.fabric.", "org.quiltmc.loader.",
        "org.spongepowered.", "org.lwjgl.", "io.netty.", "com.google.", "it.unimi.", "org.apache.", "org.slf4j.",
        "com.electronwill.", "org.objectweb.", "kotlin.", "kotlinx.", "scala.", "com.llamalad7.mixinextras.",
        "oshi.", "org.joml.", "com.ibm.icu.", "io.github.zekerzhayard.", "org.openjdk.", "net.jodah.",
        "com.mojang.", "org.jline.", "net.java.", "org.antlr.", "com.github.benmanes.", "org.yaml.",
    ];
    PREFIXES.iter().any(|p| class.starts_with(p)) || !class.contains('.')
}

/// Mod ids of the game and loaders; they are never the mod to disable.
pub fn is_platform_mod(id: &str) -> bool {
    matches!(
        id.to_lowercase().replace('-', "_").as_str(),
        "minecraft" | "forge" | "neoforge" | "fml" | "javafml" | "lowcodefml" | "fabricloader" | "fabric_loader"
            | "quilt_loader" | "java" | "mixinextras" | "mcp" | "fabric_api" | "fabric"
    ) || id.starts_with("fabric-") && id.ends_with("-v1")
        || id.starts_with("fabric_") && id.ends_with("_v1")
}

/// Removes Minecraft `§x` formatting codes.
pub fn strip_formatting(text: &str) -> String {
    static CODE: Lazy<Regex> = Lazy::new(|| Regex::new(r"§[0-9a-fk-orA-FK-OR]").unwrap());
    CODE.replace_all(text, "").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chain_with_causes() {
        let text = "java.lang.RuntimeException: Exception thrown while executing job
\tat knot//net.caffeinemc.mods.sodium.client.render.chunk.compile.executor.ChunkJobResult.unwrap(ChunkJobResult.java:27)
\tat knot//net.minecraft.class_761.method_3273(class_761.java:15785)
Caused by: java.lang.NoSuchMethodError: 'java.util.Set me.pepperbell.continuity.client.util.SpriteCalculator.getSprites()'
\tat knot//com.ardacraft.ardagrass.ArdaGrassBakedModel.spriteBake(ArdaGrassBakedModel.java:154)
\t... 3 more

A detailed walkthrough of the error
java.lang.IllegalStateException: no frames here
";
        let found = chains(text);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].len(), 2);
        assert_eq!(found[0][1].class, "java.lang.NoSuchMethodError");
        assert!(found[0][1].frames[0].contains("ardagrass"));
    }

    #[test]
    fn multi_line_message() {
        let text = "java.lang.IllegalStateException: 5s timeout reached when waiting for VK semaphore
 TOP_OF_PIPE = END_RENDER_PASS Main

\tat knot//com.mojang.renderpearl.backend.vulkan.VulkanCommandEncoder.submit(VulkanCommandEncoder.java:230)
";
        let found = chains(text);
        assert_eq!(found.len(), 1);
        assert!(found[0][0].message.contains("TOP_OF_PIPE"));
    }

    #[test]
    fn parses_frames() {
        let f = frame("TRANSFORMER/create@6.0.4/com.simibubi.create.Foo.bar(Foo.java:1) ~[create-1.21.1-6.0.4.jar%23412!/:6.0.4] {re:classloading}").unwrap();
        assert_eq!(f.module.as_deref(), Some("create"));
        assert_eq!(f.class, "com.simibubi.create.Foo");
        assert_eq!(f.jar.as_deref(), Some("create-1.21.1-6.0.4.jar"));
        let f = frame("knot//net.minecraft.world.level.chunk.LevelChunkSection.handler$dbh000$lithium$updateCounts(LevelChunkSection.java:2593)").unwrap();
        assert_eq!(f.module, None);
        assert_eq!(mixin_owner(&f.method).as_deref(), Some("lithium"));
        let f = frame("java.base@25.0.4.1/java.lang.Thread.run(Unknown Source)").unwrap();
        assert_eq!(f.class, "java.lang.Thread");
        assert!(is_platform_class(&f.class));
    }
}
