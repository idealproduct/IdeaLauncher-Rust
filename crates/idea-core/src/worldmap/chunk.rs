//! Chunk decoding for every Anvil layout since 1.2, including the wider block
//! ids of NotEnoughIDs and EndlessIDs on 1.7.10.

use super::nbt::{self, Tag};
use anyhow::{anyhow, Result};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// Gives block states and biomes small numbers.
/// Modern states are `ns:name[a=b,c=d]`, numeric ones `#<id>:<meta>`.
#[derive(Default)]
pub struct Names {
    inner: RwLock<(HashMap<Arc<str>, u32>, Vec<Arc<str>>)>,
}

impl Names {
    pub fn id(&self, name: &str) -> u32 {
        if let Some(id) = self.inner.read().unwrap().0.get(name) {
            return *id;
        }
        let mut inner = self.inner.write().unwrap();
        if let Some(id) = inner.0.get(name) {
            return *id;
        }
        let id = inner.1.len() as u32;
        let name: Arc<str> = name.into();
        inner.1.push(name.clone());
        inner.0.insert(name, id);
        id
    }
    pub fn name(&self, id: u32) -> Arc<str> {
        self.inner.read().unwrap().1[id as usize].clone()
    }
    #[cfg(test)]
    pub fn count(&self) -> u32 {
        self.inner.read().unwrap().1.len() as u32
    }
}

pub struct Section {
    pub palette: Vec<u32>,
    /// `y * 256 + z * 16 + x`; empty when the whole section is `palette[0]`.
    indices: Vec<u16>,
    /// 4×4×4 cells, or empty when the biome is `biomes[0]` everywhere.
    biomes: Vec<u32>,
    biome_cells: Vec<u8>,
}

impl Section {
    pub fn block(&self, x: usize, y: usize, z: usize) -> u32 {
        if self.indices.is_empty() {
            self.palette[0]
        } else {
            self.palette[self.indices[y * 256 + z * 16 + x] as usize]
        }
    }
    pub fn uniform(&self) -> Option<u32> {
        self.indices.is_empty().then(|| self.palette[0])
    }
}

enum Biomes {
    InSections,
    /// One per column.
    Flat(Vec<u32>),
    /// 4×4×4 cells from y = 0 (1.15 to 1.17).
    Cells(Vec<u32>),
}

pub struct Chunk {
    /// Section number of `sections[0]`.
    pub bottom: i32,
    pub sections: Vec<Option<Section>>,
    biomes: Biomes,
    plains: u32,
}

/// Generation finished: anything earlier has no surface or no trees yet.
fn is_complete(status: &str) -> bool {
    matches!(
        status.strip_prefix("minecraft:").unwrap_or(status),
        "full" | "fullchunk" | "postprocessed" | "mobs_spawned" | "decorated" | "lighted" | "spawn" | "heightmaps"
    )
}

/// `None` for chunks that are not fully generated.
pub fn decode(data: &[u8], blocks: &Names, biomes: &Names) -> Result<Option<Chunk>> {
    let root = nbt::parse(data)?;
    let level = root.get("Level").unwrap_or(&root);
    if level.get("Status").and_then(Tag::text).is_some_and(|status| !is_complete(status)) {
        return Ok(None);
    }
    let version = root.get("DataVersion").and_then(Tag::int).unwrap_or(0);
    let sections = level.get("sections").or_else(|| level.get("Sections")).map(Tag::list).unwrap_or_default();
    let mut decoded = vec![];
    for section in sections {
        let Some(y) = section.get("Y").and_then(Tag::int).filter(|y| (-128..=127).contains(y)) else { continue };
        if let Some(section) = decode_section(section, version, blocks, biomes)? {
            decoded.push((y as i32, section));
        }
    }
    let Some(bottom) = decoded.iter().map(|(y, _)| *y).min() else { return Ok(None) };
    let top = decoded.iter().map(|(y, _)| *y).max().unwrap_or(bottom);
    let mut sections: Vec<Option<Section>> = (bottom..=top).map(|_| None).collect();
    for (y, section) in decoded {
        sections[(y - bottom) as usize] = Some(section);
    }
    let number = |id: i64| biomes.id(&format!("#{id}"));
    let shorts = |data: &[u8]| data.chunks_exact(2).map(|b| number(i16::from_be_bytes([b[0], b[1]]) as i64)).collect();
    let flat = |list: Vec<u32>| match list.len() {
        256 => Biomes::Flat(list),
        n if n >= 1024 && n % 16 == 0 => Biomes::Cells(list),
        _ => Biomes::InSections,
    };
    let layout = if let Some(wide) = level.get("Biomes16v2").and_then(Tag::bytes) {
        flat(shorts(wide))
    } else {
        match level.get("Biomes") {
            Some(Tag::Bytes(list)) => flat(list.iter().map(|id| number(*id as i64)).collect()),
            Some(tag) => flat(tag.ints().unwrap_or_default().into_iter().map(|id| number(id as i64)).collect()),
            None => Biomes::InSections,
        }
    };
    Ok(Some(Chunk { bottom, sections, biomes: layout, plains: biomes.id("minecraft:plains") }))
}

fn decode_section(section: &Tag, version: i64, blocks: &Names, biomes: &Names) -> Result<Option<Section>> {
    let states = section.get("block_states").unwrap_or(section);
    let palette = states.get("palette").or_else(|| states.get("Palette"));
    let (palette, indices) = if let Some(palette) = palette {
        let palette: Vec<u32> = palette.list().iter().map(|entry| blocks.id(&state_name(entry))).collect();
        if palette.is_empty() {
            return Ok(None);
        }
        let data = states.get("data").or_else(|| states.get("BlockStates")).and_then(Tag::longs);
        let indices = match data {
            Some(data) if palette.len() > 1 => {
                let bits = (usize::BITS - (palette.len() - 1).leading_zeros()).max(4) as usize;
                // Values stopped crossing longs in 20w17a (1.16).
                unpack(&data, 4096, bits, version != 0 && version < 2529, palette.len())?
            }
            _ => vec![],
        };
        (palette, indices)
    } else if let Some(numeric) = decode_numeric(section, blocks) {
        numeric
    } else {
        return Ok(None);
    };

    let (mut names, mut cells) = (vec![], vec![]);
    if let Some(container) = section.get("biomes") {
        names = container
            .get("palette")
            .map(Tag::list)
            .unwrap_or_default()
            .iter()
            .filter_map(|name| Some(biomes.id(name.text()?)))
            .collect::<Vec<_>>();
        if let Some(data) = container.get("data").and_then(Tag::longs).filter(|_| names.len() > 1) {
            let bits = (usize::BITS - (names.len() - 1).leading_zeros()) as usize;
            cells = unpack(&data, 64, bits, false, names.len())?.into_iter().map(|cell| cell as u8).collect();
        }
    }
    Ok(Some(Section { palette, indices, biomes: names, biome_cells: cells }))
}

/// `{Name, Properties}`, or since 26.3 `{id, properties}` and a plain name for
/// default states, which a list with both kinds wraps as `{"": name}`.
fn state_name(entry: &Tag) -> String {
    let name = ["Name", "id", ""].iter().find_map(|key| entry.get(key)).unwrap_or(entry);
    let name = name.text().unwrap_or("minecraft:air");
    let mut properties: Vec<(&str, &str)> = entry
        .get("Properties")
        .or_else(|| entry.get("properties"))
        .map(Tag::entries)
        .unwrap_or_default()
        .iter()
        .filter_map(|(key, value)| Some((std::str::from_utf8(key).ok()?, value.text()?)))
        .collect();
    if properties.is_empty() {
        return name.to_string();
    }
    properties.sort_unstable();
    let list: Vec<String> = properties.iter().map(|(key, value)| format!("{key}={value}")).collect();
    format!("{name}[{}]", list.join(","))
}

fn unpack(data: &[u64], count: usize, bits: usize, crossing: bool, limit: usize) -> Result<Vec<u16>> {
    let mask = (1u64 << bits) - 1;
    let per_long = 64 / bits;
    (0..count)
        .map(|index| {
            let value = if crossing {
                let bit = index * bits;
                let (long, shift) = (bit / 64, bit % 64);
                let low = data.get(long).map(|v| v >> shift);
                match low {
                    Some(low) if shift + bits > 64 => data.get(long + 1).map(|high| low | high << (64 - shift)),
                    low => low,
                }
            } else {
                data.get(index / per_long).map(|v| v >> (index % per_long * bits))
            };
            let value = value.ok_or_else(|| anyhow!("block data truncated"))? & mask;
            // A damaged entry shows as the first block instead of losing the chunk.
            Ok(if (value as usize) < limit { value as u16 } else { 0 })
        })
        .collect()
}

/// Sections with numeric ids (1.12 and older).
fn decode_numeric(section: &Tag, blocks: &Names) -> Option<(Vec<u32>, Vec<u16>)> {
    let bytes = |name: &str, len: usize| section.get(name).and_then(Tag::bytes).filter(|b| b.len() == len);
    let nibble = |data: Option<&[u8]>, i: usize| data.map_or(0, |d| (d[i / 2] >> (i % 2 * 4)) as u32 & 15);
    let short = |data: &[u8], i: usize| u16::from_be_bytes([data[i * 2], data[i * 2 + 1]]) as u32;

    // NotEnoughIDs
    let (wide, wide_meta) = (bytes("Blocks16", 8192), bytes("Data16", 8192));
    // Vanilla, with the higher parts that EndlessIDs adds
    let (low, add) = (bytes("Blocks", 4096), bytes("Add", 2048));
    let (add_high, third) = (bytes("BlocksB2Hi", 2048), bytes("BlocksB3", 4096));
    let (meta, meta_high, meta_wide) = (bytes("Data", 2048), bytes("Data1High", 2048), bytes("Data2", 4096));
    if wide.is_none() && low.is_none() {
        return None;
    }

    let mut palette = vec![];
    let mut known = HashMap::new();
    let mut last = (u64::MAX, 0u16);
    let indices: Vec<u16> = (0..4096)
        .map(|i| {
            let id = match (wide, low) {
                (Some(wide), _) => short(wide, i),
                (None, Some(low)) => {
                    low[i] as u32
                        | nibble(add, i) << 8
                        | nibble(add_high, i) << 12
                        | third.map_or(0, |d| d[i] as u32) << 16
                }
                _ => 0,
            };
            let data = match wide_meta {
                Some(wide) => short(wide, i),
                None => nibble(meta, i) | nibble(meta_high, i) << 4 | meta_wide.map_or(0, |d| d[i] as u32) << 8,
            };
            let key = (id as u64) << 32 | data as u64;
            if last.0 != key {
                let index = *known.entry(key).or_insert_with(|| {
                    palette.push(blocks.id(&format!("#{id}:{data}")));
                    palette.len() as u16 - 1
                });
                last = (key, index);
            }
            last.1
        })
        .collect();
    Some(if palette.len() == 1 { (palette, vec![]) } else { (palette, indices) })
}

impl Chunk {
    pub fn min_y(&self) -> i32 {
        self.bottom * 16
    }
    pub fn end_y(&self) -> i32 {
        (self.bottom + self.sections.len() as i32) * 16
    }
    pub fn section(&self, number: i32) -> Option<&Section> {
        self.sections.get(usize::try_from(number - self.bottom).ok()?)?.as_ref()
    }
    /// `None` where nothing is stored, which means air. `x` and `z` are 0..16.
    pub fn block(&self, x: usize, y: i32, z: usize) -> Option<u32> {
        Some(self.section(y >> 4)?.block(x, (y & 15) as usize, z))
    }
    pub fn biome(&self, x: usize, y: i32, z: usize) -> u32 {
        match &self.biomes {
            Biomes::Flat(list) => list[z * 16 + x],
            Biomes::Cells(list) => {
                let layer = (y.max(0) as usize / 4).min(list.len() / 16 - 1);
                list[layer * 16 + z / 4 * 4 + x / 4]
            }
            Biomes::InSections => {
                let Some(section) = self.section(y >> 4).filter(|s| !s.biomes.is_empty()) else { return self.plains };
                let cell = ((y & 15) as usize / 4) * 16 + z / 4 * 4 + x / 4;
                section.biomes[section.biome_cells.get(cell).copied().unwrap_or(0) as usize]
            }
        }
    }
}
