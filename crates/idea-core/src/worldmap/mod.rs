//! Terrain of a world, seen from above or in 3D, without starting the game.
//!
//! Worlds are only ever read. Files are opened without write access and
//! without locks, so looking at a world the game has open is fine: chunks
//! that are being written at that moment are left out.

mod assets;
mod biome;
mod chunk;
mod flat;
mod legacy;
mod look;
mod mesh;
mod nbt;
mod region;

pub use mesh::Bounds;

use crate::instances::InstanceService;
use anyhow::{anyhow, bail, Result};
use assets::Assets;
use biome::{BiomeColors, Colormaps};
use chunk::{Chunk, Names};
use look::{Blocks, LookCache};
use nbt::Tag;
use region::Region;
use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;

const MAX_LEVEL_DAT: u64 = 64 * 1024 * 1024;
const CACHED_CHUNKS: usize = 640;
/// How long to look for terrain in a dimension that is mostly empty.
const START_SEARCH: Duration = Duration::from_secs(3);

fn threads_per_job() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get() / 6).clamp(1, 4)
}

struct Dimension {
    id: String,
    directory: PathBuf,
    regions: Vec<[i32; 2]>,
    min_y: i32,
    max_y: i32,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionInfo {
    pub id: String,
    /// Regions (512×512 blocks) that have a file.
    pub regions: Vec<[i32; 2]>,
    pub min_y: i32,
    pub max_y: i32,
    /// Has a ceiling, so the map starts below it.
    pub covered: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Marker {
    /// `player` or `spawn`.
    pub kind: &'static str,
    pub dimension: String,
    pub x: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldMapInfo {
    pub session: u64,
    pub dimensions: Vec<DimensionInfo>,
    pub markers: Vec<Marker>,
    /// Block looks were found; otherwise only plain colours are shown.
    pub has_textures: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockInfo {
    pub y: i32,
    pub block: String,
    pub biome: String,
}

type ChunkCache = HashMap<(usize, i32, i32), (u64, Option<Arc<Chunk>>)>;

/// An open world.
pub struct WorldMap {
    dimensions: Vec<Dimension>,
    markers: Vec<Marker>,
    blocks: Blocks,
    biomes: Names,
    biome_colors: RwLock<Vec<Option<Arc<BiomeColors>>>>,
    colormaps: Colormaps,
    /// Biomes of the world's own data packs.
    datapacks: Assets,
    water_texture: u16,
    water_color: [u8; 3],
    water_tinted: bool,
    chunks: Mutex<(u64, ChunkCache)>,
    closed: AtomicBool,
}

struct BiomeCache<'a> {
    world: &'a WorldMap,
    local: Vec<Option<Arc<BiomeColors>>>,
}

impl<'a> BiomeCache<'a> {
    fn new(world: &'a WorldMap) -> Self {
        Self { world, local: vec![] }
    }
    fn get(&mut self, id: u32) -> &BiomeColors {
        let index = id as usize;
        if index >= self.local.len() {
            self.local.resize(index + 16, None);
        }
        let world = self.world;
        self.local[index].get_or_insert_with(|| world.biome(id))
    }
}

// ---------------------------------------------------------------- opening --

fn read_nbt(path: &Path) -> Result<Vec<u8>> {
    let mut data = vec![];
    std::fs::File::open(path)?.take(MAX_LEVEL_DAT).read_to_end(&mut data)?;
    region::decompress(if data.starts_with(&[0x1f, 0x8b]) { 1 } else { 3 }, &data)
}

fn region_position(name: &str) -> Option<[i32; 2]> {
    let mut parts = name.strip_prefix("r.")?.strip_suffix(".mca")?.split('.');
    let position = [parts.next()?.parse().ok()?, parts.next()?.parse().ok()?];
    // Far outside the world border: not a real region.
    (parts.next().is_none() && position.iter().all(|v: &i32| v.abs() < 60_000)).then_some(position)
}

fn list_regions(directory: &Path) -> Vec<[i32; 2]> {
    let Ok(entries) = std::fs::read_dir(directory) else { return vec![] };
    entries
        .flatten()
        .filter(|entry| entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 8192))
        .filter_map(|entry| region_position(entry.file_name().to_str()?))
        .collect()
}

fn find_dimensions(root: &Path) -> Vec<Dimension> {
    fn nested(dir: &Path, name: &str, depth: usize, add: &mut dyn FnMut(String, PathBuf)) {
        let Ok(entries) = std::fs::read_dir(dir) else { return };
        for entry in entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
            let child = entry.file_name().to_string_lossy().into_owned();
            if child == "region" && name.contains(':') {
                add(name.to_string(), entry.path());
            } else if depth < 8 {
                let separator = if name.is_empty() { "" } else if name.contains(':') { "/" } else { ":" };
                nested(&entry.path(), &format!("{name}{separator}{child}"), depth + 1, add);
            }
        }
    }
    let mut found: Vec<Dimension> = vec![];
    let mut add = |id: String, directory: PathBuf| {
        let regions = list_regions(&directory);
        // 26.1 moved the vanilla dimensions; an upgraded world can have both folders.
        if !regions.is_empty() && !found.iter().any(|d| d.id == id) {
            let (min_y, max_y) = height_range(&directory, &regions);
            found.push(Dimension { id, directory, regions, min_y, max_y });
        }
    };
    nested(&root.join("dimensions"), "", 0, &mut add);
    add("minecraft:overworld".into(), root.join("region"));
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let id = match name.strip_prefix("DIM") {
            Some("-1") => "minecraft:the_nether".to_string(),
            Some("1") => "minecraft:the_end".to_string(),
            Some(rest) if !rest.is_empty() => name.clone(),
            _ => continue,
        };
        add(id, entry.path().join("region"));
    }
    let order = |id: &str| match id {
        "minecraft:overworld" => 0,
        "minecraft:the_nether" => 1,
        "minecraft:the_end" => 2,
        _ => 3,
    };
    found.sort_by(|a, b| order(&a.id).cmp(&order(&b.id)).then_with(|| a.id.cmp(&b.id)));
    found
}

/// Height of the world, from the first readable chunk.
fn height_range(directory: &Path, regions: &[[i32; 2]]) -> (i32, i32) {
    let (blocks, biomes) = (Names::default(), Names::default());
    for [rx, rz] in regions.iter().take(8) {
        let Some(mut region) = Region::open(directory, *rx, *rz) else { continue };
        for index in 0..1024 {
            let position = (rx * 32 + index % 32, rz * 32 + index / 32);
            let Ok(Some(data)) = region.read(position.0, position.1) else { continue };
            if let Ok(Some(chunk)) = chunk::decode(&data, &blocks, &biomes) {
                // Older versions only store sections with blocks in them.
                return if chunk.min_y() >= 0 { (0, chunk.end_y().max(256)) } else { (chunk.min_y(), chunk.end_y()) };
            }
        }
    }
    (0, 256)
}

fn dimension_name(tag: Option<&Tag>) -> String {
    match tag {
        Some(Tag::Text(_)) => tag.and_then(Tag::text).unwrap_or("minecraft:overworld").to_string(),
        Some(Tag::Int(-1)) => "minecraft:the_nether".into(),
        Some(Tag::Int(1)) => "minecraft:the_end".into(),
        Some(Tag::Int(id)) if *id != 0 => format!("DIM{id}"),
        _ => "minecraft:overworld".into(),
    }
}

fn player_marker(player: &Tag) -> Option<Marker> {
    let position = player.get("Pos")?.list();
    Some(Marker {
        kind: "player",
        dimension: dimension_name(player.get("Dimension")),
        x: position.first()?.float()?,
        z: position.get(2)?.float()?,
    })
}

fn markers(root: &Path, data: &Tag) -> Vec<Marker> {
    let mut found = vec![];
    let player = data.get("Player").and_then(player_marker).or_else(|| {
        // 26.1 and newer keep the owner next to the other players.
        let id = data.get("singleplayer_uuid")?.ints().filter(|id| id.len() == 4)?;
        let hex: String = id.iter().map(|part| format!("{:08x}", *part as u32)).collect();
        let name = format!("{}-{}-{}-{}-{}.dat", &hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]);
        let file = read_nbt(&root.join("players").join("data").join(name)).ok()?;
        player_marker(&nbt::parse(&file).ok()?)
    });
    found.extend(player);
    let spawn = data.get("spawn").and_then(|spawn| {
        let position = spawn.get("pos")?.ints().filter(|p| p.len() == 3)?;
        Some((dimension_name(spawn.get("dimension")), position[0] as f64, position[2] as f64))
    });
    let spawn = spawn.or_else(|| {
        let axis = |name: &str| data.get(name).and_then(Tag::int).map(|v| v as f64);
        Some(("minecraft:overworld".to_string(), axis("SpawnX")?, axis("SpawnZ")?))
    });
    found.extend(spawn.map(|(dimension, x, z)| Marker { kind: "spawn", dimension, x, z }));
    found
}

/// Block numbers that Forge gave to names in this world (1.7 to 1.12).
fn numeric_blocks(level: &Tag) -> HashMap<u32, String> {
    let mut found = HashMap::new();
    let entry = |item: &Tag| Some((item.get("K")?.text()?.to_string(), u32::try_from(item.get("V")?.int()?).ok()?));
    // 1.7: blocks and items share a list; a leading \u0001 marks blocks.
    for (name, id) in level.path(&["FML", "ItemData"]).map(Tag::list).unwrap_or_default().iter().filter_map(entry) {
        if let Some(name) = name.strip_prefix('\u{1}') {
            found.insert(id, name.to_string());
        }
    }
    let registry = level.path(&["FML", "Registries", "minecraft:blocks", "ids"]);
    found.extend(registry.map(Tag::list).unwrap_or_default().iter().filter_map(entry).map(|(name, id)| (id, name)));
    found
}

fn files_in(directory: &Path, extensions: &[&str]) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(directory)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path.extension().is_some_and(|ext| extensions.iter().any(|known| ext.eq_ignore_ascii_case(known)))
        })
        .collect();
    files.sort();
    files
}

impl WorldMap {
    /// `game` is the instance folder and `client` the game's own jar.
    pub fn open(root: &Path, game: &Path, client: &Path, minecraft_version: &str) -> Result<Self> {
        let dimensions = find_dimensions(root);
        if dimensions.is_empty() {
            if list_old_regions(root) {
                bail!("這個世界是 1.2 以前的舊格式，無法顯示地圖");
            }
            bail!("這個世界還沒有任何地形資料");
        }
        let level = read_nbt(&root.join("level.dat")).unwrap_or_default();
        let level = nbt::parse(&level).unwrap_or(Tag::Compound(vec![]));
        let markers = level.get("Data").map(|data| markers(root, data)).unwrap_or_default();

        let mut jars = vec![client.to_path_buf()];
        jars.extend(files_in(&game.join("mods"), &["jar", "zip"]));
        // 1.7 and older also load mods from a folder per version.
        jars.extend(files_in(&game.join("mods").join(minecraft_version), &["jar", "zip"]));
        let assets = Assets::index(&jars, &[game.join("kubejs")]);
        let packs = root.join("datapacks");
        let folders: Vec<PathBuf> =
            std::fs::read_dir(&packs).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).collect();
        let datapacks = Assets::index(&files_in(&packs, &["zip", "jar"]), &folders);

        let colormaps = Colormaps::new(&assets);
        let blocks = Blocks::new(assets, numeric_blocks(&level));
        let (water_texture, water_color, water_tinted) = blocks.water();
        Ok(Self {
            dimensions,
            markers,
            blocks,
            biomes: Names::default(),
            biome_colors: RwLock::default(),
            colormaps,
            datapacks,
            water_texture,
            water_color,
            water_tinted,
            chunks: Mutex::default(),
            closed: AtomicBool::new(false),
        })
    }

    pub fn info(&self, session: u64) -> WorldMapInfo {
        WorldMapInfo {
            session,
            dimensions: self
                .dimensions
                .iter()
                .map(|d| DimensionInfo {
                    id: d.id.clone(),
                    regions: d.regions.clone(),
                    min_y: d.min_y,
                    max_y: d.max_y,
                    covered: d.id == "minecraft:the_nether",
                })
                .collect(),
            markers: self.markers.clone(),
            has_textures: !self.blocks.assets.is_empty(),
        }
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    fn dimension(&self, id: &str) -> Result<usize> {
        self.dimensions.iter().position(|d| d.id == id).ok_or_else(|| anyhow!("找不到這個維度"))
    }

    fn biome(&self, id: u32) -> Arc<BiomeColors> {
        if let Some(Some(colors)) = self.biome_colors.read().unwrap().get(id as usize) {
            return colors.clone();
        }
        let colors =
            Arc::new(self.colormaps.biome(&[&self.datapacks, &self.blocks.assets], &self.biomes.name(id)));
        let mut known = self.biome_colors.write().unwrap();
        if known.len() <= id as usize {
            known.resize(id as usize + 1, None);
        }
        known[id as usize].get_or_insert(colors).clone()
    }

    /// Damaged and half-written chunks count as missing.
    fn decode(&self, region: &mut Region, cx: i32, cz: i32) -> Option<Chunk> {
        let data = region.read(cx, cz).ok()??;
        chunk::decode(&data, &self.blocks.names, &self.biomes).ok()?
    }

    fn cached_chunk(
        &self,
        dimension: usize,
        cx: i32,
        cz: i32,
        regions: &mut HashMap<(i32, i32), Option<Region>>,
    ) -> Option<Arc<Chunk>> {
        let key = (dimension, cx, cz);
        {
            let mut cache = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
            cache.0 += 1;
            let now = cache.0;
            if let Some(entry) = cache.1.get_mut(&key) {
                entry.0 = now;
                return entry.1.clone();
            }
        }
        let directory = &self.dimensions[dimension].directory;
        let region = regions.entry((cx >> 5, cz >> 5)).or_insert_with(|| Region::open(directory, cx >> 5, cz >> 5));
        let chunk = region.as_mut().and_then(|region| self.decode(region, cx, cz)).map(Arc::new);
        let mut cache = self.chunks.lock().unwrap_or_else(|e| e.into_inner());
        if cache.1.len() >= CACHED_CHUNKS {
            let mut ages: Vec<u64> = cache.1.values().map(|entry| entry.0).collect();
            ages.sort_unstable();
            let limit = ages[ages.len() / 4];
            cache.1.retain(|_, entry| entry.0 > limit);
        }
        let now = cache.0;
        cache.1.insert(key, (now, chunk.clone()));
        chunk
    }

    pub fn tile(&self, dimension: &str, x: i32, z: i32, step: u32, cut: i32) -> Result<Vec<u8>> {
        if !matches!(step, 1 | 2 | 4 | 8 | 16 | 32) {
            bail!("invalid map scale");
        }
        flat::render(self, self.dimension(dimension)?, x, z, step as usize, cut)
    }

    pub fn mesh(&self, dimension: &str, x: i32, z: i32, cut: i32, bounds: Bounds) -> Result<Vec<u8>> {
        mesh::build(self, self.dimension(dimension)?, x, z, cut, bounds)
    }

    pub fn textures(&self, ids: &[u16]) -> Vec<u8> {
        self.blocks.texture_pixels(ids)
    }

    /// A column with blocks in it, for dimensions without a player or a spawn
    /// point. Mods often fill only a small part of the chunks they create.
    pub fn start(&self, dimension: &str, cut: i32) -> Result<Option<[i32; 2]>> {
        let dimension = &self.dimensions[self.dimension(dimension)?];
        let until = Instant::now() + START_SEARCH;
        let (mut looks, mut biomes) = (LookCache::new(&self.blocks), BiomeCache::new(self));
        let distance = |[x, z]: [i32; 2], [to_x, to_z]: [i32; 2]| (x - to_x).pow(2) + (z - to_z).pow(2);
        let mut regions = dimension.regions.clone();
        // Twice the middle of the region, so that it stays a whole number.
        regions.sort_by_key(|[x, z]| distance([x * 2 + 1, z * 2 + 1], [0, 0]));
        for [rx, rz] in regions {
            let Some(mut region) = Region::open(&dimension.directory, rx, rz) else { continue };
            let mut chunks: Vec<[i32; 2]> = (0..1024)
                .map(|index| [rx * 32 + index % 32, rz * 32 + index / 32])
                .filter(|[cx, cz]| region.has(*cx, *cz))
                .collect();
            chunks.sort_by_key(|chunk| distance(*chunk, [0, 0]));
            let mut found: Vec<([i32; 2], [i32; 2])> = vec![];
            for [cx, cz] in chunks {
                if self.is_closed() {
                    bail!("地圖已關閉");
                }
                if Instant::now() > until {
                    break;
                }
                // Once there is something, only its surroundings matter.
                if found.first().is_some_and(|(first, _)| distance(*first, [cx, cz]) > 64) {
                    continue;
                }
                let Some(chunk) = self.decode(&mut region, cx, cz) else { continue };
                // From the middle outwards.
                let column = (0..256).map(|i| ((8 + i % 16) % 16, (8 + i / 16) % 16)).find(|(x, z)| {
                    let at = (*x as usize, *z as usize);
                    flat::column(self, &chunk, at, cut, &mut looks, &mut biomes).is_some()
                });
                found.extend(column.map(|(x, z)| ([cx, cz], [cx * 16 + x, cz * 16 + z])));
            }
            if !found.is_empty() {
                let count = found.len() as i32;
                let middle = [0, 1].map(|axis| found.iter().map(|(chunk, _)| chunk[axis]).sum::<i32>() / count);
                return Ok(found.iter().min_by_key(|(chunk, _)| distance(*chunk, middle)).map(|(_, column)| *column));
            }
            if Instant::now() > until {
                break;
            }
        }
        Ok(None)
    }

    pub fn block(&self, dimension: &str, x: i32, z: i32, cut: i32) -> Result<Option<BlockInfo>> {
        let dimension = self.dimension(dimension)?;
        let Some(chunk) = self.cached_chunk(dimension, x >> 4, z >> 4, &mut HashMap::new()) else { return Ok(None) };
        let at = ((x & 15) as usize, (z & 15) as usize);
        let found =
            flat::column(self, &chunk, at, cut, &mut LookCache::new(&self.blocks), &mut BiomeCache::new(self));
        Ok(found.map(|column| {
            let biome = self.biomes.name(chunk.biome(at.0, column.height, at.1));
            BlockInfo {
                y: column.height,
                block: self.blocks.display_name(column.block),
                biome: match legacy::biome(&biome) {
                    Some((name, ..)) => format!("minecraft:{name}"),
                    None => biome.to_string(),
                },
            }
        }))
    }
}

fn list_old_regions(root: &Path) -> bool {
    !files_in(&root.join("region"), &["mcr"]).is_empty()
}

// ---------------------------------------------------------------- service --

/// Keeps the world that is being looked at. Only one is open at a time.
#[derive(Clone)]
pub struct WorldMapService {
    instances: InstanceService,
    current: Arc<Mutex<Option<(u64, Arc<WorldMap>)>>>,
    next: Arc<AtomicU64>,
    /// Each job uses a few threads, so the computer stays usable.
    jobs: Arc<Semaphore>,
}

impl WorldMapService {
    pub fn new(instances: InstanceService) -> Self {
        Self { instances, current: Arc::default(), next: Arc::default(), jobs: Arc::new(Semaphore::new(3)) }
    }

    pub async fn open(&self, instance_id: &str, folder: &str) -> Result<WorldMapInfo> {
        crate::saves::validate_folder(folder)?;
        let instance = self.instances.read_instance(instance_id).await?;
        let game = self.instances.instance_path(instance_id)?;
        let root = game.join("saves").join(folder);
        if !root.is_dir() {
            bail!("找不到這個世界");
        }
        let version = instance.minecraft_version;
        let client = self.instances.minecraft_root().join("versions").join(&version).join(format!("{version}.jar"));
        self.close(None);
        let session = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let world = tokio::task::spawn_blocking(move || WorldMap::open(&root, &game, &client, &version)).await??;
        let info = world.info(session);
        let mut current = self.current.lock().unwrap();
        // A world opened in the meantime is the one on screen.
        if self.next.load(Ordering::Relaxed) == session {
            *current = Some((session, Arc::new(world)));
        }
        Ok(info)
    }

    /// Closes one session, or whichever is open, and stops its work.
    pub fn close(&self, session: Option<u64>) {
        let mut current = self.current.lock().unwrap();
        if current.as_ref().is_some_and(|(id, _)| session.map_or(true, |wanted| wanted == *id)) {
            if let Some((_, world)) = current.take() {
                world.closed.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Runs blocking `work` on the open world.
    pub async fn with<T: Send + 'static>(
        &self,
        session: u64,
        work: impl FnOnce(&WorldMap) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let _permit = self.jobs.acquire().await?;
        let world = self.current.lock().unwrap().as_ref().filter(|(id, _)| *id == session).map(|(_, world)| world.clone());
        let world = world.ok_or_else(|| anyhow!("地圖已關閉"))?;
        tokio::task::spawn_blocking(move || work(&world)).await?
    }
}

#[cfg(test)]
mod tests;
