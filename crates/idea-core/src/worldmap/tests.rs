use super::assets::tests::{jar, png};
use super::*;
use std::io::Write;

/// Minimal NBT writer.
enum Out {
    Int(i32),
    Byte(i8),
    Text(String),
    Bytes(Vec<u8>),
    Longs(Vec<u64>),
    Doubles(Vec<f64>),
    List(Vec<Out>),
    Map(Vec<(&'static str, Out)>),
}

impl Out {
    fn kind(&self) -> u8 {
        match self {
            Out::Byte(_) => 1,
            Out::Int(_) => 3,
            Out::Bytes(_) => 7,
            Out::Text(_) => 8,
            Out::List(_) | Out::Doubles(_) => 9,
            Out::Map(_) => 10,
            Out::Longs(_) => 12,
        }
    }
    fn write(&self, out: &mut Vec<u8>) {
        let len = |out: &mut Vec<u8>, n: usize| out.extend((n as i32).to_be_bytes());
        match self {
            Out::Byte(v) => out.push(*v as u8),
            Out::Int(v) => out.extend(v.to_be_bytes()),
            Out::Text(v) => {
                out.extend((v.len() as u16).to_be_bytes());
                out.extend(v.as_bytes());
            }
            Out::Bytes(v) => {
                len(out, v.len());
                out.extend(v);
            }
            Out::Longs(v) => {
                len(out, v.len());
                v.iter().for_each(|long| out.extend(long.to_be_bytes()));
            }
            Out::Doubles(v) => {
                out.push(6);
                len(out, v.len());
                v.iter().for_each(|double| out.extend(double.to_be_bytes()));
            }
            Out::List(v) => {
                out.push(v.first().map_or(0, Out::kind));
                len(out, v.len());
                v.iter().for_each(|item| item.write(out));
            }
            Out::Map(v) => {
                for (name, item) in v {
                    out.push(item.kind());
                    Out::Text(name.to_string()).write(out);
                    item.write(out);
                }
                out.push(0);
            }
        }
    }
    fn document(&self) -> Vec<u8> {
        let mut out = vec![10, 0, 0];
        self.write(&mut out);
        out
    }
}

fn write_region(path: &Path, chunks: &[(usize, usize, Vec<u8>)]) {
    let mut file = vec![0u8; 8192];
    for (x, z, data) in chunks {
        let mut packed = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::fast());
        packed.write_all(data).unwrap();
        let packed = packed.finish().unwrap();
        let sector = file.len() / 4096;
        file.extend((packed.len() as u32 + 1).to_be_bytes());
        file.push(2);
        file.extend(packed);
        file.resize(file.len().next_multiple_of(4096), 0);
        let entry = (sector as u32) << 8 | (file.len() / 4096 - sector) as u32;
        file[(z * 32 + x) * 4..][..4].copy_from_slice(&entry.to_be_bytes());
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, file).unwrap();
}

/// One 1.7.10 section: stone up to y = 7, then `block` at y = 8.
fn old_section(id: u32, meta: u32) -> Vec<(&'static str, Out)> {
    let (mut low, mut add, mut high, mut third) = (vec![0u8; 4096], vec![0u8; 2048], vec![0u8; 2048], vec![0u8; 4096]);
    let mut data = vec![0u8; 2048];
    for i in 0..9 * 256 {
        let (id, meta) = if i < 8 * 256 { (1, 0) } else { (id, meta) };
        low[i] = id as u8;
        add[i / 2] |= ((id >> 8 & 15) as u8) << (i % 2 * 4);
        high[i / 2] |= ((id >> 12 & 15) as u8) << (i % 2 * 4);
        third[i] = (id >> 16) as u8;
        data[i / 2] |= (meta as u8 & 15) << (i % 2 * 4);
    }
    vec![
        ("Y", Out::Byte(0)),
        ("Blocks", Out::Bytes(low)),
        ("Add", Out::Bytes(add)),
        ("BlocksB2Hi", Out::Bytes(high)),
        ("BlocksB3", Out::Bytes(third)),
        ("Data", Out::Bytes(data)),
    ]
}

fn old_chunk(section: Vec<(&'static str, Out)>) -> Vec<u8> {
    Out::Map(vec![(
        "Level",
        Out::Map(vec![
            ("Sections", Out::List(vec![Out::Map(section)])),
            ("Biomes", Out::Bytes(vec![1; 256])),
            ("TileEntities", Out::List(vec![Out::Map(vec![("id", Out::Text("x".into()))])])),
        ]),
    )])
    .document()
}

/// Contents and times of all files. NTFS updates folder times late, so those are left out.
fn snapshot(root: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
    let mut found = vec![];
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                pending.push(path);
            } else {
                let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
                found.push((path.clone(), std::fs::read(&path).unwrap(), modified));
            }
        }
    }
    found.sort();
    found
}

fn pixel(tile: &[u8], x: usize, z: usize) -> [u8; 4] {
    tile[(z * 512 + x) * 4..][..4].try_into().unwrap()
}

const EVERYWHERE: Bounds = Bounds { x0: -100_000, z0: -100_000, x1: 100_000, z1: 100_000 };

fn quads(mesh: &[u8]) -> (u32, u32) {
    (u32::from_le_bytes(mesh[..4].try_into().unwrap()), u32::from_le_bytes(mesh[4..8].try_into().unwrap()))
}

#[test]
fn shows_a_modded_1_7_10_world_without_touching_it() {
    let dir = tempfile::tempdir().unwrap();
    let (game, root) = (dir.path().join("game"), dir.path().join("world"));
    std::fs::create_dir_all(game.join("mods")).unwrap();
    let client = dir.path().join("1.7.10.jar");
    jar(
        &client,
        &[
            ("assets/minecraft/textures/blocks/stone.png", png(16, 16, [100, 100, 100, 255])),
            ("assets/minecraft/textures/blocks/wool_colored_red.png", png(16, 16, [200, 20, 20, 255])),
        ],
    );
    jar(&game.join("mods/rocks.jar"), &[("assets/rocks/textures/blocks/blueRock.png", png(16, 16, [10, 20, 220, 255]))]);
    // Id 70000 needs the third byte that EndlessIDs adds.
    let numbers = |name: &str, id| Out::Map(vec![("K", Out::Text(name.into())), ("V", Out::Int(id))]);
    let level = Out::Map(vec![
        (
            "Data",
            Out::Map(vec![
                ("Player", Out::Map(vec![("Pos", Out::Doubles(vec![3.5, 9.0, -4.5])), ("Dimension", Out::Int(7))])),
                ("SpawnX", Out::Int(5)),
                ("SpawnZ", Out::Int(6)),
            ]),
        ),
        (
            "FML",
            Out::Map(vec![(
                "ItemData",
                Out::List(vec![numbers("\u{1}rocks:blueRock", 70000), numbers("\u{2}rocks:blueRock", 70001)]),
            )]),
        ),
    ]);
    std::fs::create_dir_all(&root).unwrap();
    let mut packed = flate2::write::GzEncoder::new(vec![], flate2::Compression::fast());
    packed.write_all(&level.document()).unwrap();
    std::fs::write(root.join("level.dat"), packed.finish().unwrap()).unwrap();
    // NotEnoughIDs keeps ids in one array of shorts.
    let mut wide = vec![("Y", Out::Byte(0))];
    wide.push(("Blocks16", Out::Bytes((0..4096).flat_map(|i| if i < 256 { [0, 35] } else { [0, 0] }).collect())));
    wide.push(("Data16", Out::Bytes((0..4096).flat_map(|_| [0, 14]).collect())));
    write_region(
        &root.join("region/r.0.0.mca"),
        &[
            (0, 0, old_chunk(old_section(70000, 0))),
            (1, 0, old_chunk(old_section(35, 14))),
            (2, 0, old_chunk(wide)),
            (3, 0, old_chunk(old_section(65000, 3))),
            (4, 0, b"\x0a\x00\x00 broken".to_vec()),
        ],
    );
    write_region(&root.join("DIM7/region/r.-1.2.mca"), &[(0, 0, old_chunk(old_section(1, 0)))]);
    let before = snapshot(dir.path());

    let world = WorldMap::open(&root, &game, &client, "1.7.10").unwrap();
    let info = world.info(1);
    assert_eq!(info.dimensions.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["minecraft:overworld", "DIM7"]);
    assert_eq!(info.dimensions[1].regions, [[-1, 2]]);
    assert_eq!((info.dimensions[0].min_y, info.dimensions[0].max_y), (0, 256));
    assert_eq!((info.markers[0].kind, info.markers[0].dimension.as_str()), ("player", "DIM7"));
    assert_eq!((info.markers[1].x, info.markers[1].z), (5.0, 6.0));

    let tile = world.tile("minecraft:overworld", 0, 0, 1, 999).unwrap();
    assert_eq!(pixel(&tile, 3, 3), [10, 20, 220, 255]);
    assert_eq!(pixel(&tile, 20, 3), [200, 20, 20, 255]);
    assert_eq!(pixel(&tile, 40, 3), [200, 20, 20, 255]);
    assert_eq!(pixel(&tile, 50, 3)[3], 255, "unknown blocks still show");
    assert_eq!(pixel(&tile, 70, 3)[3], 0, "broken chunks are left out");
    assert_eq!(pixel(&tile, 3, 20)[3], 0);
    assert_eq!(world.tile("minecraft:overworld", 0, 0, 16, 999).unwrap().len(), 32 * 32 * 4);
    // Cut below the top layer: only stone is left.
    assert_eq!(pixel(&world.tile("minecraft:overworld", 0, 0, 1, 7).unwrap(), 3, 3), [100, 100, 100, 255]);
    let block = world.block("minecraft:overworld", 3, 3, 999).unwrap().unwrap();
    assert_eq!((block.y, block.block.as_str(), block.biome.as_str()), (8, "rocks:blueRock", "minecraft:plains"));
    assert!(world.block("minecraft:overworld", 3, 300, 999).unwrap().is_none());

    let (solid, water) = quads(&world.mesh("minecraft:overworld", 0, 0, 999, EVERYWHERE).unwrap());
    assert!((4..100).contains(&solid), "{solid} quads");
    assert_eq!(water, 0);
    assert_eq!(quads(&world.mesh("minecraft:overworld", 9, 9, 999, EVERYWHERE).unwrap()), (0, 0));
    assert!(world.tile("minecraft:the_end", 0, 0, 1, 0).is_err());
    assert!(snapshot(dir.path()) == before, "files changed");
}

#[test]
fn shows_modern_worlds_with_water_and_unfinished_chunks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("world");
    let state = |name: &str| Out::Map(vec![("Name", Out::Text(name.into()))]);
    let empty = || {
        let air = Out::Map(vec![("palette", Out::List(vec![state("minecraft:air")]))]);
        let section = Out::Map(vec![("Y", Out::Byte(0)), ("block_states", air)]);
        Out::Map(vec![("Status", Out::Text("minecraft:full".into())), ("sections", Out::List(vec![section]))]).document()
    };
    let chunk = |status: &str| {
        // y = -64..-57 stone, then 8 layers of water.
        let data: Vec<u64> = (0..256).map(|long| if long < 128 { 0 } else { 0x1111_1111_1111_1111 }).collect();
        let blocks = Out::Map(vec![
            ("palette", Out::List(vec![state("minecraft:stone"), state("minecraft:water")])),
            ("data", Out::Longs(data)),
        ]);
        let air = Out::Map(vec![("palette", Out::List(vec![state("minecraft:air")]))]);
        let biomes = || Out::Map(vec![("palette", Out::List(vec![Out::Text("mod:sea".into())]))]);
        Out::Map(vec![
            ("DataVersion", Out::Int(4903)),
            ("Status", Out::Text(status.into())),
            (
                "sections",
                Out::List(vec![
                    Out::Map(vec![("Y", Out::Byte(-4)), ("block_states", blocks), ("biomes", biomes())]),
                    Out::Map(vec![("Y", Out::Byte(-3)), ("block_states", air), ("biomes", biomes())]),
                ]),
            ),
        ])
        .document()
    };
    let region = root.join("dimensions/minecraft/overworld/region/r.0.0.mca");
    write_region(&region, &[(0, 0, chunk("minecraft:full")), (1, 0, chunk("minecraft:noise"))]);
    write_region(&root.join("dimensions/mod/deep/cave/region/r.0.0.mca"), &[(0, 0, chunk("full"))]);
    let arena = root.join("dimensions/mod/arena/region");
    write_region(&arena.join("r.0.0.mca"), &[(0, 0, empty()), (1, 1, chunk("minecraft:noise"))]);
    write_region(
        &arena.join("r.1.0.mca"),
        &[(0, 0, empty()), (4, 7, chunk("full")), (5, 7, chunk("full")), (6, 7, chunk("full"))],
    );
    let world = WorldMap::open(&root, dir.path(), &dir.path().join("missing.jar"), "26.2").unwrap();
    let info = world.info(1);
    assert_eq!(info.dimensions[2].id, "mod:deep/cave");
    assert_eq!((info.dimensions[0].min_y, info.dimensions[0].max_y), (-64, -32));
    assert!(!info.has_textures);
    let tile = world.tile("minecraft:overworld", 0, 0, 1, 400).unwrap();
    let water = pixel(&tile, 5, 5);
    assert!(water[2] > water[0] && water[3] == 255, "{water:?}");
    assert_eq!(pixel(&tile, 20, 5)[3], 0);
    let block = world.block("minecraft:overworld", 5, 5, 400).unwrap().unwrap();
    assert_eq!((block.y, block.block.as_str(), block.biome.as_str()), (-49, "minecraft:water", "mod:sea"));
    // Stone: top and four cut sides. Water: top, and sides whose upper row is lower.
    assert_eq!(quads(&world.mesh("minecraft:overworld", 0, 0, 400, EVERYWHERE).unwrap()), (5, 9));
    // Nothing but air or unfinished chunks around the origin.
    let start = |id: &str, cut| world.start(id, cut).unwrap();
    assert_eq!(start("minecraft:overworld", 400), Some([8, 8]));
    assert_eq!(start("minecraft:overworld", -65), None);
    assert_eq!(start("mod:arena", 400), Some([32 * 16 + 5 * 16 + 8, 7 * 16 + 8]));
    world.closed.store(true, Ordering::Relaxed);
    assert!(world.tile("minecraft:overworld", 0, 0, 1, 400).is_err());
}

#[test]
fn reads_every_way_to_name_a_state() {
    let text = |name: &str| Out::Text(name.into());
    let axis = || Out::Map(vec![("axis", text("x"))]);
    let palettes = [
        vec![text("minecraft:stone")],
        vec![Out::Map(vec![("", text("minecraft:stone"))])],
        vec![Out::Map(vec![("Name", text("minecraft:log")), ("Properties", axis())])],
        vec![Out::Map(vec![("id", text("minecraft:log")), ("properties", axis())])],
    ];
    let names = palettes.map(|palette| {
        let section = Out::Map(vec![("Y", Out::Byte(0)), ("block_states", Out::Map(vec![("palette", Out::List(palette))]))]);
        let data = Out::Map(vec![("sections", Out::List(vec![section]))]).document();
        let (blocks, biomes) = (Names::default(), Names::default());
        let chunk = chunk::decode(&data, &blocks, &biomes).unwrap().unwrap();
        blocks.name(chunk.block(1, 2, 3).unwrap()).to_string()
    });
    assert_eq!(names, ["minecraft:stone", "minecraft:stone", "minecraft:log[axis=x]", "minecraft:log[axis=x]"]);
}

/// Renders a real world: `MAP_WORLD`, `MAP_GAME`, `MAP_CLIENT` (a jar), `MAP_OUT` (a folder).
#[test]
#[ignore]
fn real_world() {
    let var = |name: &str| PathBuf::from(std::env::var(name).unwrap());
    let (root, out) = (var("MAP_WORLD"), var("MAP_OUT"));
    let time = std::time::Instant::now();
    let world = WorldMap::open(&root, &var("MAP_GAME"), &var("MAP_CLIENT"), "x").unwrap();
    println!("opened in {:?}", time.elapsed());
    let info = world.info(1);
    println!("{:?}", info.markers);
    for (index, dimension) in info.dimensions.iter().enumerate() {
        println!("{} {}..{} {} regions", dimension.id, dimension.min_y, dimension.max_y, dimension.regions.len());
        let cut = if dimension.covered { 90 } else { 9999 };
        let marker = info.markers.iter().find(|m| m.dimension == dimension.id);
        let (x, z) = marker.map_or_else(
            || world.start(&dimension.id, cut).unwrap().map_or((0, 0), |[x, z]| (x, z)),
            |m| (m.x as i32, m.z as i32),
        );
        println!("  at {x} {z}");
        let time = std::time::Instant::now();
        let tile = world.tile(&dimension.id, x >> 9, z >> 9, 1, cut).unwrap();
        println!("  tile {:?}", time.elapsed());
        let file = std::fs::File::create(out.join(format!("map{index}.png"))).unwrap();
        let mut encoder = png::Encoder::new(file, 512, 512);
        encoder.set_color(png::ColorType::Rgba);
        encoder.write_header().unwrap().write_image_data(&tile).unwrap();
        let bounds = Bounds { x0: (x >> 6) * 64 - 64, z0: (z >> 6) * 64 - 64, x1: (x >> 6) * 64 + 128, z1: (z >> 6) * 64 + 128 };
        for (tx, tz) in [(0, 0), (1, 0), (-1, -1)] {
            let time = std::time::Instant::now();
            let mesh = world.mesh(&dimension.id, (x >> 6) + tx, (z >> 6) + tz, cut, bounds).unwrap();
            println!("  mesh {:?} {:?} {} KB", quads(&mesh), time.elapsed(), mesh.len() / 1024);
        }
    }
    let names = world.blocks.names.count();
    let plain: Vec<String> = (0..names)
        .filter(|id| world.blocks.look(*id).map.is_some_and(|(_, tint)| matches!(tint, look::Tint::Fixed(_))))
        .map(|id| world.blocks.names.name(id).to_string())
        .collect();
    println!("{names} states, in a stand-in colour: {plain:?}");
}
