use super::modindex::tests::write_jar;
use super::modindex::ModIndex;
use super::rules::{analyze, expected_java, Context, Texts};
use super::*;
use crate::launcher::Loader;

fn fabric_jar(dir: &Path, file: &str, id: &str, name: &str, package: &str) {
    let json = format!(r#"{{"id":"{id}","name":"{name}","version":"1.0","mixins":["{id}.mixins.json"]}}"#);
    let class = format!("{}/Main.class", package.replace('.', "/"));
    write_jar(&dir.join("mods").join(file), &[("fabric.mod.json", json.as_bytes()), (&class, b""), (&format!("{id}.mixins.json"), b"{}")]);
}

fn forge_jar(dir: &Path, file: &str, id: &str, name: &str, package: &str) {
    let toml = format!("modLoader=\"javafml\"\n[[mods]]\nmodId=\"{id}\"\ndisplayName=\"{name}\"\nversion=\"2.0\"\n");
    let class = format!("{}/Main.class", package.replace('.', "/"));
    write_jar(&dir.join("mods").join(file), &[("META-INF/mods.toml", toml.as_bytes()), (&class, b"")]);
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("mods")).unwrap();
    dir
}

fn run(dir: &Path, loader: Loader, texts: Texts) -> Vec<Finding> {
    let index = ModIndex::build(dir);
    let ctx = Context {
        index: &index,
        loader,
        minecraft_version: "1.21.1",
        java_major: 21,
        max_memory: 4096,
        total_memory_mb: 16384,
        exit_code: Some(-1),
    };
    analyze(&ctx, &texts).findings
}

fn report(body: &str) -> Texts {
    Texts { crash_report: Some(format!("---- Minecraft Crash Report ----\n// oops\n\nTime: now\nDescription: Unexpected error\n\n{body}")), ..Default::default() }
}

#[test]
fn linkage_error_blames_caller_and_names_owner() {
    let dir = setup();
    fabric_jar(dir.path(), "sodium.jar", "sodium", "Sodium", "net.caffeinemc.mods.sodium.client");
    fabric_jar(dir.path(), "continuity.jar", "continuity", "Continuity", "me.pepperbell.continuity.client.util");
    fabric_jar(dir.path(), "ardagrass.jar", "ardagrass", "ArdaGrass", "com.ardacraft.ardagrass");
    let texts = report(
        "java.lang.RuntimeException: Exception thrown while executing job
\tat knot//net.caffeinemc.mods.sodium.client.render.chunk.compile.executor.ChunkJobResult.unwrap(ChunkJobResult.java:27)
\tat knot//net.minecraft.class_761.method_3273(class_761.java:15785)
Caused by: java.lang.NoSuchMethodError: 'java.util.Set me.pepperbell.continuity.client.util.SpriteCalculator.getSprites(net.minecraft.class_2680, net.minecraft.class_2350)'
\tat knot//com.ardacraft.ardagrass.ArdaGrassBakedModel.spriteBake(ArdaGrassBakedModel.java:154)
\tat knot//net.caffeinemc.mods.sodium.client.render.frapi.render.AbstractRenderContext.transform(AbstractRenderContext.java:47)
\tat java.base/java.lang.Thread.run(Unknown Source)
",
    );
    let findings = run(dir.path(), Loader::Fabric, texts);
    let first = &findings[0];
    assert_eq!(first.kind, "mod_incompatible");
    assert_eq!(first.confidence, Confidence::High);
    assert!(first.title.contains("ArdaGrass") && first.title.contains("Continuity"), "{}", first.title);
    assert_eq!(first.actions, vec![FixAction::DisableMod { path: "mods/ardagrass.jar".into(), name: "ArdaGrass".into() }]);
}

#[test]
fn mixin_handler_frame_blames_mod() {
    let dir = setup();
    fabric_jar(dir.path(), "lithium.jar", "lithium", "Lithium", "net.caffeinemc.mods.lithium.common");
    let texts = report(
        "java.lang.NullPointerException: Cannot load from byte/boolean array because \"data\" is null
\tat knot//net.minecraft.world.level.chunk.LevelChunkSection.handler$dbh000$lithium$updateRandomTickableBlockCounts(LevelChunkSection.java:2593)
\tat knot//net.minecraft.world.level.chunk.LevelChunkSection.setBlockState(LevelChunkSection.java:100)
",
    );
    let findings = run(dir.path(), Loader::Fabric, texts);
    assert_eq!(findings[0].kind, "mod_crash");
    assert_eq!(findings[0].mods[0].path.as_deref(), Some("mods/lithium.jar"));
    assert_eq!(findings[0].confidence, Confidence::Medium);
}

#[test]
fn forge_module_frames_and_suspects() {
    let dir = setup();
    forge_jar(dir.path(), "create-6.0.4.jar", "create", "Create", "com.simibubi.create");
    let texts = report(
        "java.lang.IllegalStateException: boom
\tat TRANSFORMER/minecraft@1.21.1/net.minecraft.world.level.Level.tick(Level.java:1) ~[client-1.21.1-srg.jar%23549!/:?]
\tat TRANSFORMER/create@6.0.4/com.simibubi.create.content.Foo.bar(Foo.java:10) ~[create-6.0.4.jar%23412!/:6.0.4]
",
    );
    let findings = run(dir.path(), Loader::Neoforge, texts);
    assert_eq!(findings[0].mods[0].name, "Create");
    assert_eq!(findings[0].actions.len(), 1);
}

#[test]
fn fabric_dependency_messages() {
    let dir = setup();
    fabric_jar(dir.path(), "sodium-extra.jar", "sodium-extra", "Sodium Extra", "me.flashyreese.sodiumextra");
    fabric_jar(dir.path(), "a.jar", "moda", "Mod A", "com.a");
    let texts = Texts {
        latest_log: Some(
            "[main/ERROR]: Incompatible mods found!
net.fabricmc.loader.impl.FormattedException: Some of your mods are incompatible with the game or each other!
Unmet dependency listing:
\t - Mod 'Sodium Extra' (sodium-extra) 0.4.10 requires version 0.4.4 or later of mod 'Sodium' (sodium), which is missing!
\t - Mod 'Mod A' (moda) 1.0 requires version 1.20.4 of 'Minecraft' (minecraft), but only the wrong version is present: 1.21.1!
"
            .into(),
        ),
        ..Default::default()
    };
    let findings = run(dir.path(), Loader::Fabric, texts);
    let missing = findings.iter().find(|f| f.kind == "missing_dependency").unwrap();
    assert!(missing.title.contains("Sodium Extra") && missing.title.contains("Sodium"));
    assert_eq!(missing.actions.len(), 1);
    let mc = findings.iter().find(|f| f.kind == "wrong_minecraft_version").unwrap();
    assert!(mc.title.contains("Mod A"));
}

#[test]
fn forge_dependency_messages() {
    let dir = setup();
    forge_jar(dir.path(), "rei.jar", "rei", "Roughly Enough Items", "me.shedaniel.rei");
    let texts = Texts {
        latest_log: Some(
            "[main/ERROR] [net.minecraftforge.fml.loading.ModSorter/LOADING]: Missing or unsupported mandatory dependencies:
\tMod ID: 'architectury', Requested by: 'rei', Expected range: '[9.1.12,)', Actual version: '[MISSING]'
"
            .into(),
        ),
        ..Default::default()
    };
    let findings = run(dir.path(), Loader::Forge, texts);
    assert_eq!(findings[0].kind, "missing_dependency");
    assert!(findings[0].title.contains("Roughly Enough Items") && findings[0].title.contains("architectury"));
}

#[test]
fn java_version_errors() {
    let dir = setup();
    let texts = Texts {
        output: "Exception in thread \"main\" java.lang.UnsupportedClassVersionError: net/minecraft/client/main/Main has been compiled by a more recent version of the Java Runtime (class file version 65.0), this version of the Java Runtime only recognizes class file versions up to 61.0".into(),
        ..Default::default()
    };
    let index = ModIndex::build(dir.path());
    let ctx = Context {
        index: &index,
        loader: Loader::Vanilla,
        minecraft_version: "1.20.5",
        java_major: 17,
        max_memory: 4096,
        total_memory_mb: 16384,
        exit_code: Some(1),
    };
    let findings = analyze(&ctx, &texts).findings;
    assert_eq!(findings[0].kind, "java_version");
    assert_eq!(findings[0].actions, vec![FixAction::SetJava { major: 21 }]);
    assert_eq!(expected_java("1.16.5"), 8);
    assert_eq!(expected_java("1.20.1"), 17);
    assert_eq!(expected_java("1.21.1"), 21);
}

#[test]
fn memory_errors() {
    let dir = setup();
    let findings = run(
        dir.path(),
        Loader::Fabric,
        report("java.lang.OutOfMemoryError: Java heap space\n\tat java.base/java.util.Arrays.copyOf(Arrays.java:1)\n"),
    );
    assert_eq!(findings[0].kind, "out_of_memory");
    assert_eq!(findings[0].actions, vec![FixAction::SetMemory { max_memory: 7168 }]);
    let findings = run(
        dir.path(),
        Loader::Fabric,
        Texts { output: "Error occurred during initialization of VM\nCould not reserve enough space for 4194304KB object heap".into(), ..Default::default() },
    );
    assert_eq!(findings[0].kind, "native_memory");
}

#[test]
fn duplicate_and_wrong_loader_mods() {
    let dir = setup();
    fabric_jar(dir.path(), "jei-old.jar", "jei", "JEI", "mezz.jei.a");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fabric_jar(dir.path(), "jei-new.jar", "jei", "JEI", "mezz.jei.b");
    forge_jar(dir.path(), "create.jar", "create", "Create", "com.simibubi.create");
    let findings = run(dir.path(), Loader::Fabric, Texts::default());
    let dup = findings.iter().find(|f| f.kind == "duplicate_mods").unwrap();
    assert_eq!(dup.actions, vec![FixAction::DisableMod { path: "mods/jei-old.jar".into(), name: "jei-old.jar".into() }]);
    let wrong = findings.iter().find(|f| f.kind == "wrong_loader").unwrap();
    assert_eq!(wrong.mods[0].name, "Create");
}

#[test]
fn mixin_failure_names_mod() {
    let dir = setup();
    fabric_jar(dir.path(), "badmod.jar", "badmod", "Bad Mod", "com.bad");
    let texts = report(
        "org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered
\tat org.spongepowered.asm.mixin.transformer.MixinProcessor.applyMixins(MixinProcessor.java:392)
Caused by: org.spongepowered.asm.mixin.injection.throwables.InjectionError: Critical injection failure: @Inject annotation on onTick could not find any targets matching 'tick' in net.minecraft.class_310. Using refmap badmod-refmap.json [PREINJECT Applicator Phase -> badmod.mixins.json:ClientMixin from mod badmod -> Prepare Injections -> handler$zza000$badmod$onTick]
\tat org.spongepowered.asm.mixin.injection.struct.InjectionInfo.validateTargets(InjectionInfo.java:1)
",
    );
    let findings = run(dir.path(), Loader::Fabric, texts);
    let mixin = findings.iter().find(|f| f.kind == "mixin_failure").unwrap();
    assert_eq!(mixin.mods[0].path.as_deref(), Some("mods/badmod.jar"));
    assert_eq!(findings[0].confidence, Confidence::High);
}

#[test]
fn native_crash_in_gpu_driver() {
    let dir = setup();
    let texts = Texts {
        hs_err: Some("# A fatal error has been detected by the Java Runtime Environment:\n#\n#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ffb, pid=1234\n#\n# Problematic frame:\n# C  [atio6axx.dll+0x1a2b3c]\n".into()),
        ..Default::default()
    };
    let findings = run(dir.path(), Loader::Fabric, texts);
    assert_eq!(findings[0].kind, "native_crash");
    assert!(findings[0].title.contains("AMD"));
}

#[test]
fn corrupted_mod_and_game_files() {
    let dir = setup();
    fabric_jar(dir.path(), "broken.jar", "broken", "Broken", "com.broken");
    let texts = Texts {
        latest_log: Some("[main/ERROR]: Error analyzing [mods/broken.jar]: java.util.zip.ZipException: zip END header not found\nError: Could not find or load main class net.minecraft.client.main.Main".into()),
        ..Default::default()
    };
    let findings = run(dir.path(), Loader::Fabric, texts);
    assert!(findings.iter().any(|f| f.kind == "corrupted_mod" && f.mods[0].path.as_deref() == Some("mods/broken.jar")));
    assert!(findings.iter().any(|f| f.kind == "corrupted_game" && f.actions == vec![FixAction::VerifyFiles]));
}

#[test]
fn fallback_and_watchdog() {
    let dir = setup();
    let findings = run(dir.path(), Loader::Fabric, Texts::default());
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, "unknown");
    let findings = run(
        dir.path(),
        Loader::Fabric,
        report("java.lang.Error: Watchdog (Client shutdown from post-main)\n\tat knot//net.minecraft.server.dedicated.ServerWatchdog.createWatchdogCrashReport(ServerWatchdog.java:83)\n"),
    );
    assert_eq!(findings[0].kind, "shutdown_hang");
}

#[test]
fn collects_only_files_from_this_run() {
    let dir = setup();
    std::fs::create_dir_all(dir.path().join("crash-reports")).unwrap();
    std::fs::create_dir_all(dir.path().join("logs")).unwrap();
    std::fs::write(dir.path().join("crash-reports/crash-old-client.txt"), "old").unwrap();
    let since = SystemTime::now() + Duration::from_secs(60);
    let collected = collect(dir.path(), Some(since), &[]);
    assert!(collected.texts.crash_report.is_none());
    std::fs::write(dir.path().join("logs/latest.log"), "log").unwrap();
    let collected = collect(dir.path(), None, &["line".into()]);
    assert_eq!(collected.texts.crash_report.as_deref(), Some("old"));
    assert_eq!(collected.sources.len(), 3);
    assert!(is_openable("crash-reports/crash-old-client.txt"));
    assert!(!is_openable("../instance.json"));
    assert!(!is_openable("mods/x.jar"));
}

/// Runs the diagnosis on a real instance directory:
/// `CRASH_DIR=<instance dir> cargo test -p idea-core real_instance -- --ignored --nocapture`
#[test]
#[ignore]
fn real_instance() {
    let Ok(dir) = std::env::var("CRASH_DIR") else { return };
    let dir = PathBuf::from(dir);
    let mut collected = collect(&dir, None, &[]);
    if let Ok(file) = std::env::var("CRASH_FILE") {
        collected.texts.crash_report = std::fs::read_to_string(file).ok();
        collected.texts.latest_log = None;
    }
    let started = std::time::Instant::now();
    let index = ModIndex::build(&dir);
    println!("indexed {} mods in {:?}", index.files.len(), started.elapsed());
    let loader = match std::env::var("CRASH_LOADER").as_deref() {
        Ok("forge") => Loader::Forge,
        Ok("neoforge") => Loader::Neoforge,
        _ => Loader::Fabric,
    };
    let ctx = Context {
        index: &index,
        loader,
        minecraft_version: &std::env::var("CRASH_MC").unwrap_or("1.21.1".into()),
        java_major: 21,
        max_memory: 4096,
        total_memory_mb: 16384,
        exit_code: Some(-1),
    };
    let outcome = analyze(&ctx, &collected.texts);
    println!("exception: {:?}", outcome.exception);
    for f in outcome.findings {
        println!("[{:?}] {} — {}\n  mods: {:?}\n  actions: {:?}\n  evidence: {:?}", f.confidence, f.title, f.detail, f.mods.iter().map(|m| &m.name).collect::<Vec<_>>(), f.actions, f.evidence);
    }
}

/// Fabric Loader 0.16+ names a missing dependency by id only.
#[test]
fn fabric_missing_dependency_by_id_is_grouped() {
    let dir = setup();
    fabric_jar(dir.path(), "iris.jar", "iris", "Iris", "net.irisshaders.iris");
    fabric_jar(dir.path(), "sodium-extra.jar", "sodium-extra", "Sodium Extra", "me.flashyreese.sodiumextra");
    let log = "[16:41:49] [main/INFO]: Loading Minecraft 26.2 with Fabric Loader 0.20.1
[16:41:49] [main/ERROR]: Incompatible mods found!
net.fabricmc.loader.impl.FormattedException: Some of your mods are incompatible with the game or each other!
A potential solution has been determined, this may resolve your problem:
\t - Install sodium, version 0.9.2+mc26.2.
More details:
\t - Mod 'Iris' (iris) 1.11.4+mc26.2 requires any 0.9.x version of sodium, which is missing!
\t - Mod 'Sodium Extra' (sodium-extra) 0.9.5+mc26.2 requires version 0.9.2+mc26.2 of sodium, which is missing!
\tat net.fabricmc.loader.impl.FormattedException.ofLocalized(FormattedException.java:51)
\tat net.fabricmc.loader.impl.launch.knot.KnotClient.main(KnotClient.java:23)
";
    let texts = Texts { latest_log: Some(log.into()), ..Default::default() };
    let findings = run(dir.path(), Loader::Fabric, texts);
    assert_eq!(findings[0].kind, "missing_dependency");
    assert!(findings[0].title.contains("sodium") && findings[0].title.contains("2 個"), "{}", findings[0].title);
    assert!(findings[0].detail.contains("0.9.2+mc26.2"));
    assert_eq!(findings[0].mods.len(), 2);
    assert_eq!(findings.iter().filter(|f| f.kind == "missing_dependency").count(), 1);
    let excerpt = log_excerpt(&Texts { latest_log: Some(log.into()), ..Default::default() }).unwrap();
    assert!(excerpt.contains("Loading Minecraft") && excerpt.contains("KnotClient.main"));
}

/// One sample per message format, copied from real logs on the developer's
/// machine or built from the loaders' own message templates (Fabric Loader
/// 0.20 `Messages.properties`, Forge 47 `ModSorter`, NeoForge FML 4/10
/// `ModSorter` and `lang/en_us.json`).
#[test]
fn every_loader_message_format() {
    let dir = setup();
    fabric_jar(dir.path(), "rimulib.jar", "rimulib", "Rimulib", "com.rimu");
    fabric_jar(dir.path(), "star.jar", "shooting_star_demo", "The Shooting Star (Demo)", "com.star");
    fabric_jar(dir.path(), "rso.jar", "reeses-sodium-options", "Reese's Sodium Options", "me.flashyreese.rso");
    fabric_jar(dir.path(), "a.jar", "moda", "Mod A", "com.a");
    forge_jar(dir.path(), "jei-1.jar", "jei", "JEI", "mezz.jei.one");
    forge_jar(dir.path(), "create.jar", "create", "Create", "com.simibubi.create");
    forge_jar(dir.path(), "hotbar-fabric.jar", "hotbar", "Hotbar", "com.hotbar");

    let cases: &[(&str, &str, &str)] = &[
        // Fabric: wrong version, singular and plural (real logs).
        ("\t - Mod 'Rimulib' (rimulib) 1.1.4+mc1.21.1 requires version 1.21.1 of 'Minecraft' (minecraft), but only the wrong version is present: 26.3!", "wrong_minecraft_version", "Rimulib"),
        ("\t - Mod 'The Shooting Star (Demo)' (shooting_star_demo) 1.5.0-demo requires any version between 1.1.5 (inclusive) and 2- (exclusive) of mod 'Rimulib' (rimulib), but only the wrong versions are present: 1.1.4+mc1.21.11/1.1.4+mc26.3!", "dependency_version", "The Shooting Star (Demo)"),
        // Fabric: missing by bare id, name with a quote (real log).
        ("\t - Mod 'Reese's Sodium Options' (reeses-sodium-options) 2.2.4+mc26.2 requires version 0.9.2+mc26.2 of sodium, which is missing!", "missing_dependency", "Reese's Sodium Options"),
        // Fabric: other `depends` outcomes and `breaks`.
        ("\t - Mod 'Mod A' (moda) 1.0 requires any version of sodium, which can't be loaded due to other constraints!", "missing_dependency", "Mod A"),
        ("\t - Mod 'Mod A' (moda) 1.0 requires any version of sodium, which is disabled for this environment (client/server only)!", "missing_dependency", "Mod A"),
        ("\t - Mod 'Mod A' (moda) 1.0 is incompatible with any version of mod 'Rimulib' (rimulib), yet a conflicting version is present: 1.1.4!", "incompatible_mods", "Mod A"),
        ("\t - Mod 'Mod A' (moda) 1.0 requires version 21 or later of 'OpenJDK 64-Bit Server VM' (java), but only the wrong version is present: 17!", "java_version", "Mod A"),
        // Forge / NeoForge ModSorter.
        ("\tMod ID: 'architectury', Requested by: 'create', Expected range: '[9.1.12,)', Actual version: '[MISSING]'", "missing_dependency", "Create"),
        ("\tMod ID: 'minecraft', Requested by: 'create', Expected range: '[1.21.4]', Actual version: '1.21.1'", "wrong_minecraft_version", "Create"),
        ("\tMod 'create' is incompatible with 'jei', versions: '[19,)'; Version found: '19.2'", "incompatible_mods", "Create"),
        ("\tMod ID: 'jei' from mod files: jei-1.jar, jei-2.jar", "duplicate_mods", "JEI"),
        // NeoForge translated loading issues (formatting codes included).
        ("\t- Mod §ecreate§r requires §6flywheel§r §o1.0 or above§r\n§7Currently, §6flywheel§r§7 is §onot installed", "missing_dependency", "Create"),
        ("Mod create is present in multiple files: create.jar, create-old.jar", "duplicate_mods", "Create"),
        ("\t- Create (create) has failed to load correctly\n\tjava.lang.NullPointerException: x", "mod_load_error", "Create"),
        ("[main/WARN]: Skipping jar. File mods\\hotbar-fabric.jar is a Fabric mod and cannot be loaded", "invalid_mod", "Hotbar"),
    ];
    for (log, kind, name) in cases {
        let texts = Texts { latest_log: Some(log.to_string()), ..Default::default() };
        let index = ModIndex::build(dir.path());
        let ctx = Context {
            index: &index,
            // The loader check is filtered out below; Forge for the broken-file message.
            loader: if *kind == "invalid_mod" { Loader::Forge } else { Loader::Vanilla },
            minecraft_version: "1.21.1",
            java_major: 17,
            max_memory: 4096,
            total_memory_mb: 16384,
            exit_code: Some(1),
        };
        let findings: Vec<_> = analyze(&ctx, &texts).findings.into_iter().filter(|f| f.kind != "wrong_loader").collect();
        let hit = findings.iter().find(|f| f.kind == *kind);
        assert!(hit.is_some(), "{log}\n→ expected {kind}, got {:?}", findings.iter().map(|f| (&f.kind, &f.title)).collect::<Vec<_>>());
        let hit = hit.unwrap();
        assert!(
            hit.mods.iter().any(|m| m.name == *name) || hit.title.contains(name),
            "{log}\n→ {kind} should name {name}: {} {:?}",
            hit.title,
            hit.mods
        );
    }
}

/// `recommends` lines and loader warnings are not crashes.
#[test]
fn optional_messages_are_ignored() {
    let dir = setup();
    let log = " - Mod 'LambDynamicLights' (lambdynlights) 4.13.0+26.3 recommends version 21.0.0-beta.1 or later of modmenu, which is missing!
 - 'Minecraft' (minecraft) 26.3 recommends any version after 15.0.0-beta.6 of Fabulously Optimized, which is missing!
\tMod 'a' conflicts with any version of mod 'b', which is present with the following version: 1!";
    let findings = run(dir.path(), Loader::Fabric, Texts { latest_log: Some(log.into()), ..Default::default() });
    assert_eq!(findings.len(), 1);
    assert_eq!(findings[0].kind, "unknown");
}
