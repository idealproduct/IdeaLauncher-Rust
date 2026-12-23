//! 3D terrain, one tile of 4×4 chunks at a time.
//!
//! Only faces that daylight reaches are built (the light spreads up to 15
//! blocks into caves). Openings to darker places are closed with a black
//! face, so nobody looks into unbuilt parts. Faces of the same look are
//! merged into larger rectangles.

use super::chunk::{Chunk, Section};
use super::look::{opposite, plane, Geometry, Look, LookCache, Tint, DIRECTIONS, SHADES, UP};
use super::region::Region;
use super::{BiomeCache, WorldMap};
use anyhow::{bail, Result};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Arc;

pub const TILE: i32 = 64;
const MARGIN: i32 = 16;
const SPAN: i32 = TILE + MARGIN * 2;
const CLOSED: u8 = 255;
const MAX_QUADS: usize = 500_000;
const DARK: [u8; 3] = [16, 14, 18];

/// Selected area in blocks; faces at its edge are cut open.
#[derive(Debug, Clone, Copy)]
pub struct Bounds {
    pub x0: i32,
    pub z0: i32,
    pub x1: i32,
    pub z1: i32,
}

struct Grid<'a> {
    world: &'a WorldMap,
    chunks: Vec<Option<Arc<Chunk>>>,
    /// Block position of the tile corner.
    x: i32,
    z: i32,
    bottom: i32,
    /// Everything from here up is open sky.
    top: i32,
    cut: i32,
    bounds: Bounds,
    /// Light level, or `CLOSED`, for the tile and its margin.
    light: Vec<u8>,
}

enum Neighbor {
    /// Beyond the selection or where nothing was generated.
    Outside,
    Sky,
    Below,
    Cell(i32, i32, i32),
}

impl Grid<'_> {
    fn chunk(&self, x: i32, z: i32) -> Option<&Arc<Chunk>> {
        let (cx, cz) = ((x + MARGIN) >> 4, (z + MARGIN) >> 4);
        self.chunks[(cz * (SPAN / 16) + cx) as usize].as_ref()
    }
    fn block(&self, x: i32, y: i32, z: i32) -> Option<u32> {
        self.chunk(x, z)?.block((x & 15) as usize, y, (z & 15) as usize)
    }
    fn index(&self, x: i32, y: i32, z: i32) -> usize {
        ((y - self.bottom) * SPAN * SPAN + (z + MARGIN) * SPAN + x + MARGIN) as usize
    }
    fn level(&self, x: i32, y: i32, z: i32) -> u8 {
        if y >= self.top { 15 } else { self.light[self.index(x, y, z)] }
    }
    fn neighbor(&self, x: i32, y: i32, z: i32, direction: usize) -> Neighbor {
        let [dx, dy, dz] = DIRECTIONS[direction];
        let (x, y, z) = (x + dx, y + dy, z + dz);
        if dy == 0 {
            let (wx, wz) = (self.x + x, self.z + z);
            let inside = (self.bounds.x0..self.bounds.x1).contains(&wx) && (self.bounds.z0..self.bounds.z1).contains(&wz);
            if !inside || self.chunk(x, z).is_none() {
                return Neighbor::Outside;
            }
        }
        if y < self.bottom {
            Neighbor::Below
        } else if y >= self.top || y > self.cut {
            Neighbor::Sky
        } else {
            Neighbor::Cell(x, y, z)
        }
    }

    fn spread_light(&mut self, looks: &mut LookCache) {
        let mut sky = vec![self.top; (SPAN * SPAN) as usize];
        for cz in 0..SPAN / 16 {
            for cx in 0..SPAN / 16 {
                let Some(chunk) = self.chunks[(cz * (SPAN / 16) + cx) as usize].clone() else { continue };
                for number in self.bottom >> 4..=(self.top - 1) >> 4 {
                    let section = chunk.section(number);
                    let uniform = match section {
                        None => Some(true),
                        Some(section) => section.uniform().map(|id| looks.get(id).is_open()),
                    };
                    for y in 0..16 {
                        let wy = number * 16 + y;
                        if wy < self.bottom || wy >= self.top {
                            continue;
                        }
                        for z in 0..16 {
                            for x in 0..16 {
                                let open = wy > self.cut
                                    || match (uniform, section) {
                                        (Some(open), _) => open,
                                        (None, Some(s)) => {
                                            looks.get(s.block(x as usize, y as usize, z as usize)).is_open()
                                        }
                                        (None, None) => true,
                                    };
                                if open {
                                    let at = self.index(cx * 16 + x - MARGIN, wy, cz * 16 + z - MARGIN);
                                    self.light[at] = 0;
                                }
                            }
                        }
                    }
                }
            }
        }
        for z in -MARGIN..TILE + MARGIN {
            for x in -MARGIN..TILE + MARGIN {
                let mut y = self.top;
                while y > self.bottom {
                    let at = self.index(x, y - 1, z);
                    if self.light[at] == CLOSED {
                        break;
                    }
                    self.light[at] = 15;
                    y -= 1;
                }
                sky[((z + MARGIN) * SPAN + x + MARGIN) as usize] = y;
            }
        }
        // Start where a sunlit column touches a covered one.
        let mut queue = VecDeque::new();
        let inside = |v: i32| (-MARGIN..TILE + MARGIN).contains(&v);
        for z in -MARGIN..TILE + MARGIN {
            for x in -MARGIN..TILE + MARGIN {
                let own = sky[((z + MARGIN) * SPAN + x + MARGIN) as usize];
                let highest = DIRECTIONS[2..]
                    .iter()
                    .map(|d| (x + d[0], z + d[2]))
                    .filter(|(nx, nz)| inside(*nx) && inside(*nz))
                    .map(|(nx, nz)| sky[((nz + MARGIN) * SPAN + nx + MARGIN) as usize])
                    .max()
                    .unwrap_or(own);
                queue.extend((own..highest).map(|y| (x, y, z)));
            }
        }
        while let Some((x, y, z)) = queue.pop_front() {
            let level = self.light[self.index(x, y, z)];
            if level <= 1 || level == CLOSED {
                continue;
            }
            for [dx, dy, dz] in DIRECTIONS {
                let (nx, ny, nz) = (x + dx, y + dy, z + dz);
                if !inside(nx) || !inside(nz) || ny < self.bottom || ny >= self.top {
                    continue;
                }
                let at = self.index(nx, ny, nz);
                if self.light[at] != CLOSED && self.light[at] < level - 1 {
                    self.light[at] = level - 1;
                    queue.push_back((nx, ny, nz));
                }
            }
        }
    }
}

/// Everything that makes two block faces look the same, in one number.
#[derive(Clone, Copy)]
struct Face {
    texture: u16,
    color: [u8; 3],
    light: u8,
    m: [i8; 4],
    overlay: bool,
    translucent: bool,
    /// Top edge is 2/16 lower, for water surfaces.
    lowered: bool,
}

impl Face {
    fn pack(self) -> u64 {
        let m = self.m.iter().fold(0u64, |acc, v| acc << 2 | (v + 1) as u64);
        let [r, g, b] = self.color.map(u64::from);
        self.texture as u64
            | r << 16
            | g << 24
            | b << 32
            | (self.light as u64) << 40
            | m << 44
            | (self.overlay as u64) << 52
            | (self.translucent as u64) << 53
            | (self.lowered as u64) << 54
            | 1 << 63
    }
    fn unpack(key: u64) -> Self {
        let m = key >> 44;
        Self {
            texture: key as u16,
            color: [(key >> 16) as u8, (key >> 24) as u8, (key >> 32) as u8],
            light: (key >> 40) as u8 & 15,
            m: [6, 4, 2, 0].map(|shift| (m >> shift & 3) as i8 - 1),
            overlay: key >> 52 & 1 == 1,
            translucent: key >> 53 & 1 == 1,
            lowered: key >> 54 & 1 == 1,
        }
    }
}

const FLAT: [i8; 4] = [1, 0, 0, 1];

/// Four steps keep most faces mergeable.
fn light_step(level: u8) -> u8 {
    match level {
        12.. => 3,
        8..=11 => 2,
        4..=7 => 1,
        _ => 0,
    }
}
fn light_factor(step: u8) -> f32 {
    [0.42, 0.6, 0.8, 1.0][step as usize & 3]
}

#[derive(Default)]
struct Output {
    solid: Vec<u8>,
    translucent: Vec<u8>,
    textures: BTreeSet<u16>,
    quads: usize,
}

impl Output {
    /// Positions in 1/16 blocks, texture coordinates in 1/16 of a texture.
    fn quad(&mut self, pos: [[f32; 3]; 4], uv: [[f32; 2]; 4], texture: u16, color: [u8; 4], translucent: bool) {
        if self.quads >= MAX_QUADS {
            return;
        }
        self.quads += 1;
        self.textures.insert(texture);
        let target = if translucent { &mut self.translucent } else { &mut self.solid };
        for i in 0..4 {
            for value in pos[i].into_iter().chain(uv[i]) {
                target.extend((value.round().clamp(-32768.0, 32767.0) as i16).to_le_bytes());
            }
            target.extend(texture.to_le_bytes());
            target.extend(color);
        }
    }
}

fn shaded(color: [u8; 3], factor: f32) -> [u8; 3] {
    color.map(|c| (c as f32 * factor).round() as u8)
}

/// Masks of a section: `direction * 4096 + slice * 256 + b * 16 + a`.
struct Masks {
    base: Vec<u64>,
    extra: Vec<u64>,
    used: [bool; 12],
}

impl Masks {
    fn set(&mut self, direction: usize, [x, y, z]: [i32; 3], extra: bool, face: Face) {
        let point = [x & 15, y & 15, z & 15];
        let (a, b) = plane(direction);
        let slice = point[[1, 2, 0][direction / 2]];
        let at = direction * 4096 + (slice * 256 + point[b] * 16 + point[a]) as usize;
        self.used[direction * 2 + extra as usize] = true;
        let target = if extra { &mut self.extra } else { &mut self.base };
        target[at] = face.pack();
    }

    fn emit(&mut self, corner: [i32; 3], output: &mut Output) {
        for pass in 0..12 {
            if !std::mem::take(&mut self.used[pass]) {
                continue;
            }
            let direction = pass / 2;
            let target = if pass % 2 == 1 { &mut self.extra } else { &mut self.base };
            for slice in 0..16 {
                let start = direction * 4096 + slice * 256;
                merge(&mut target[start..start + 256], |key, a0, b0, a1, b1| {
                    emit_face(Face::unpack(key), direction, slice, [a0, b0, a1, b1], corner, output);
                });
            }
        }
    }
}

/// Covers equal cells of a 16×16 mask with rectangles and clears it.
fn merge(mask: &mut [u64], mut emit: impl FnMut(u64, usize, usize, usize, usize)) {
    for b in 0..16 {
        let mut a = 0;
        while a < 16 {
            let key = mask[b * 16 + a];
            if key == 0 {
                a += 1;
                continue;
            }
            let mut end_a = a + 1;
            while end_a < 16 && mask[b * 16 + end_a] == key {
                end_a += 1;
            }
            let mut end_b = b + 1;
            while end_b < 16 && mask[end_b * 16 + a..end_b * 16 + end_a].iter().all(|k| *k == key) {
                end_b += 1;
            }
            for row in b..end_b {
                mask[row * 16 + a..row * 16 + end_a].fill(0);
            }
            emit(key, a, b, end_a, end_b);
            a = end_a;
        }
    }
}

fn emit_face(face: Face, direction: usize, slice: usize, rect: [usize; 4], corner: [i32; 3], output: &mut Output) {
    let (a, b) = plane(direction);
    let axis = [1, 2, 0][direction / 2];
    let (mut from, mut to) = ([0f32; 3], [0f32; 3]);
    (from[a], from[b], to[a], to[b]) = (rect[0] as f32, rect[1] as f32, rect[2] as f32, rect[3] as f32);
    from[axis] = (slice + direction % 2) as f32;
    to[axis] = from[axis];
    let points = super::look::corners(direction, from, to);
    let uv = points.map(|p| {
        let m = face.m.map(f32::from);
        [(m[0] * p[a] + m[1] * p[b]) * 16.0, (m[2] * p[a] + m[3] * p[b]) * 16.0]
    });
    let pos = points.map(|mut p| {
        if face.lowered && (direction == UP || p[1] == to[1] && direction > UP) {
            p[1] -= 0.125;
        }
        [0, 1, 2].map(|i| (p[i] + corner[i] as f32) * 16.0)
    });
    let [r, g, b] = shaded(face.color, SHADES[direction] * light_factor(face.light));
    output.quad(pos, uv, face.texture, [r, g, b, if face.overlay { 254 } else { 255 }], face.translucent);
}

pub fn build(world: &WorldMap, dimension: usize, tx: i32, tz: i32, cut: i32, bounds: Bounds) -> Result<Vec<u8>> {
    let (cx0, cz0) = (tx * 4 - 1, tz * 4 - 1);
    let count = SPAN / 16;
    let mut regions: HashMap<(i32, i32), Option<Region>> = HashMap::new();
    let mut chunks = vec![];
    for cz in cz0..cz0 + count {
        for cx in cx0..cx0 + count {
            chunks.push(world.cached_chunk(dimension, cx, cz, &mut regions));
        }
    }
    drop(regions);
    let own = |index: usize| {
        let (x, z) = (index as i32 % count, index as i32 / count);
        (1..=4).contains(&x) && (1..=4).contains(&z)
    };
    if !chunks.iter().enumerate().any(|(index, chunk)| own(index) && chunk.is_some()) {
        return Ok(encode(&Output::default()));
    }
    let bottom = chunks.iter().flatten().map(|c| c.min_y()).min().unwrap_or(0);
    let top = chunks.iter().flatten().map(|c| c.end_y()).max().unwrap_or(0).min(cut.saturating_add(1)).max(bottom + 1);
    let mut grid = Grid {
        world,
        chunks,
        x: tx * TILE,
        z: tz * TILE,
        bottom,
        top,
        cut,
        bounds,
        light: vec![CLOSED; ((top - bottom) * SPAN * SPAN) as usize],
    };
    // Two caches, because the block and its neighbour are borrowed together.
    let (mut looks, mut others) = (LookCache::new(&world.blocks), LookCache::new(&world.blocks));
    let mut biomes = BiomeCache::new(world);
    grid.spread_light(&mut looks);
    let mut output = Output::default();
    let mut masks = Masks { base: vec![0; 6 * 4096], extra: vec![0; 6 * 4096], used: [false; 12] };
    for cz in 0..4 {
        for cx in 0..4 {
            if world.is_closed() {
                bail!("地圖已關閉");
            }
            let Some(chunk) = grid.chunk(cx * 16, cz * 16).cloned() else { continue };
            let (wx, wz) = (grid.x + cx * 16, grid.z + cz * 16);
            if wx < bounds.x0 || wx >= bounds.x1 || wz < bounds.z0 || wz >= bounds.z1 {
                continue;
            }
            for number in bottom >> 4..=(top - 1) >> 4 {
                let corner = [cx * 16, number * 16, cz * 16];
                section_faces(&grid, &chunk, chunk.section(number), corner, &mut looks, &mut others, &mut biomes, &mut masks, &mut output);
                masks.emit(corner, &mut output);
            }
        }
    }
    Ok(encode(&output))
}

#[allow(clippy::too_many_arguments)]
fn section_faces(
    grid: &Grid,
    chunk: &Chunk,
    section: Option<&Section>,
    corner: [i32; 3],
    looks: &mut LookCache,
    others: &mut LookCache,
    biomes: &mut BiomeCache,
    masks: &mut Masks,
    output: &mut Output,
) {
    let world = grid.world;
    let nothing = Look::default();
    for local_y in 0..16 {
        let y = corner[1] + local_y;
        if y < grid.bottom || y >= grid.top || y > grid.cut {
            continue;
        }
        for local_z in 0..16 {
            for local_x in 0..16 {
                let (x, z) = (corner[0] + local_x, corner[2] + local_z);
                let id = section.map(|s| s.block(local_x as usize, local_y as usize, local_z as usize));
                let look = id.map_or(&nothing, |id| looks.get(id));
                let own_level = grid.level(x, y, z);
                if own_level > 0 && own_level != CLOSED && look.is_empty() {
                    continue;
                }
                if own_level == 0 {
                    for direction in 0..6 {
                        let seen = match grid.neighbor(x, y, z, direction) {
                            Neighbor::Outside | Neighbor::Sky => true,
                            Neighbor::Below => false,
                            Neighbor::Cell(nx, ny, nz) => !matches!(grid.level(nx, ny, nz), 0 | CLOSED),
                        };
                        if seen {
                            let face = Face {
                                texture: 0, color: DARK, light: 3, m: FLAT, overlay: false, translucent: false, lowered: false,
                            };
                            masks.set(direction, [x, y, z], false, face);
                        }
                    }
                    continue;
                }
                let is_cube = matches!(look.geometry, Geometry::Cube(_));
                let above = look.water
                    && match grid.neighbor(x, y, z, UP) {
                        Neighbor::Cell(nx, ny, nz) => grid.block(nx, ny, nz).is_some_and(|id| others.get(id).water),
                        _ => false,
                    };
                // Light on the visible side, or `None` when the face is hidden.
                let mut visible = |direction: usize, for_water: bool| -> Option<u8> {
                    match grid.neighbor(x, y, z, direction) {
                        Neighbor::Outside | Neighbor::Sky => Some(15),
                        Neighbor::Below => None,
                        Neighbor::Cell(nx, ny, nz) => {
                            let level = grid.level(nx, ny, nz);
                            if level == 0 || level == CLOSED {
                                return None;
                            }
                            if let Some(id) = grid.block(nx, ny, nz) {
                                let other = others.get(id);
                                if other.occludes >> opposite(direction) & 1 == 1
                                    || (for_water && other.water)
                                    || (!for_water
                                        && is_cube
                                        && other.group == look.group
                                        && matches!(other.geometry, Geometry::Cube(_)))
                                {
                                    return None;
                                }
                            }
                            Some(level)
                        }
                    }
                };
                let (bx, bz) = (local_x as usize, local_z as usize);
                match &look.geometry {
                    Geometry::None => {}
                    Geometry::Cube(faces) => {
                        let colors = biomes.get(chunk.biome(bx, y, bz));
                        for (direction, layers) in faces.iter().enumerate() {
                            let Some(level) = visible(direction, false) else { continue };
                            for (index, layer) in layers.iter().take(2).enumerate() {
                                let face = Face {
                                    texture: layer.texture,
                                    color: colors.tint(layer.tint),
                                    light: light_step(level),
                                    m: layer.m,
                                    overlay: index > 0,
                                    translucent: look.translucent,
                                    lowered: false,
                                };
                                masks.set(direction, [x, y, z], index > 0, face);
                            }
                        }
                    }
                    Geometry::Model(quads) => {
                        let colors = biomes.get(chunk.biome(bx, y, bz));
                        let own = if own_level == CLOSED { 15 } else { own_level };
                        for quad in quads {
                            let level = match quad.cull {
                                Some(direction) => match visible(direction, false) {
                                    Some(level) => level,
                                    None => continue,
                                },
                                None => own,
                            };
                            let color = shaded(colors.tint(quad.tint), quad.shade * light_factor(light_step(level)));
                            let base = [x as f32 * 16.0, y as f32 * 16.0, z as f32 * 16.0];
                            let pos = quad.pos.map(|p| [p[0] + base[0], p[1] + base[1], p[2] + base[2]]);
                            let [r, g, b] = color;
                            output.quad(pos, quad.uv, quad.texture, [r, g, b, 255], look.translucent);
                        }
                    }
                }
                if look.water {
                    let tint = if world.water_tinted { Tint::Water } else { Tint::None };
                    let color = biomes.get(chunk.biome(bx, y, bz)).tint(tint);
                    // Seen from below or behind, water faces are not needed.
                    for direction in 1..6 {
                        let Some(level) = visible(direction, true) else { continue };
                        let face = Face {
                            texture: world.water_texture,
                            color,
                            light: light_step(level),
                            m: FLAT,
                            overlay: false,
                            translucent: true,
                            lowered: !above,
                        };
                        masks.set(direction, [x, y, z], true, face);
                    }
                }
            }
        }
    }
}

/// `solid quads, translucent quads, texture count` as u32, the texture
/// numbers as u16 (padded to 4 bytes), then 4 vertices of 16 bytes per quad.
fn encode(output: &Output) -> Vec<u8> {
    let mut data = Vec::with_capacity(16 + output.textures.len() * 2 + output.solid.len() + output.translucent.len());
    for value in [output.solid.len() / 64, output.translucent.len() / 64, output.textures.len()] {
        data.extend((value as u32).to_le_bytes());
    }
    for texture in &output.textures {
        data.extend(texture.to_le_bytes());
    }
    while data.len() % 4 != 0 {
        data.push(0);
    }
    data.extend(&output.solid);
    data.extend(&output.translucent);
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn merges_equal_faces() {
        let mut mask = vec![7u64; 256];
        mask[5 * 16 + 5] = 9;
        let mut found = vec![];
        merge(&mut mask, |key, a0, b0, a1, b1| found.push((key, (a1 - a0) * (b1 - b0))));
        assert_eq!(found.iter().map(|(_, area)| area).sum::<usize>(), 256);
        assert_eq!(found.iter().filter(|(key, _)| *key == 9).count(), 1);
        assert!(found.len() <= 5 && mask.iter().all(|k| *k == 0));
    }
    #[test]
    fn faces_survive_packing() {
        let face = Face {
            texture: 65000, color: [1, 200, 255], light: 3, m: [0, -1, 1, 0], overlay: true, translucent: false, lowered: true,
        };
        let copy = Face::unpack(face.pack());
        assert_eq!((copy.texture, copy.color, copy.light, copy.m), (65000, [1, 200, 255], 3, [0, -1, 1, 0]));
        assert!(copy.overlay && !copy.translucent && copy.lowered);
    }
}
