//! The map from above: one region (512×512 blocks) at a time.

use super::chunk::Chunk;
use super::look::LookCache;
use super::region::Region;
use super::{BiomeCache, WorldMap};
use anyhow::{bail, Result};

const SIDE: usize = 512;
const NO_HEIGHT: i32 = i32::MIN;

pub struct Column {
    pub height: i32,
    pub color: [f32; 3],
    /// Top visible block.
    pub block: u32,
}

/// What is seen from above at a column, ignoring everything over `cut`.
pub fn column(
    world: &WorldMap,
    chunk: &Chunk,
    (x, z): (usize, usize),
    cut: i32,
    looks: &mut LookCache,
    biomes: &mut BiomeCache,
) -> Option<Column> {
    let mut y = cut.min(chunk.end_y() - 1);
    let mut water: Option<(i32, u32)> = None;
    let mut ground = None;
    while y >= chunk.min_y() {
        let skip = match chunk.section(y >> 4) {
            None => true,
            Some(section) => section.uniform().is_some_and(|id| looks.get(id).is_empty()),
        };
        if skip {
            y = (y >> 4) * 16 - 1;
            continue;
        }
        let id = chunk.block(x, y, z)?;
        let look = looks.get(id);
        if look.water && water.is_none() {
            water = Some((y, id));
        }
        if let Some((color, tint)) = look.map {
            let tint = biomes.get(chunk.biome(x, y, z)).tint(tint);
            ground = Some((y, id, [0, 1, 2].map(|c| color[c] as f32 * tint[c] as f32 / 255.0)));
            break;
        }
        y -= 1;
    }
    match (water, ground) {
        (Some((top, block)), ground) => {
            let tint = biomes.get(chunk.biome(x, top, z)).tint(super::look::Tint::Water);
            let surface = world.water_color.map(|c| c as f32);
            let surface = [0, 1, 2].map(|c| if world.water_tinted { surface[c] * tint[c] as f32 / 255.0 } else { surface[c] });
            let (depth, below) = ground.map_or((64, [0.0; 3]), |(y, _, color)| (top - y, color));
            let cover = (0.55 + depth as f32 * 0.03).min(0.92);
            let dark = 1.0 - (depth as f32 * 0.008).min(0.3);
            Some(Column {
                height: top,
                color: [0, 1, 2].map(|c| (surface[c] * cover + below[c] * (1.0 - cover)) * dark),
                block,
            })
        }
        (None, Some((height, block, color))) => Some(Column { height, color, block }),
        (None, None) => None,
    }
}

/// RGBA of a region, `512 / step` pixels wide; missing chunks are transparent.
pub fn render(world: &WorldMap, dimension: usize, rx: i32, rz: i32, step: usize, cut: i32) -> Result<Vec<u8>> {
    let directory = &world.dimensions[dimension].directory;
    let mut colors = vec![[0f32; 3]; SIDE * SIDE];
    // Row 0 is the last row of the region to the north, for shading.
    let mut heights = vec![NO_HEIGHT; SIDE * (SIDE + 1)];
    let (north, rest) = heights.split_at_mut(SIDE);
    let row = |cz: i32, colors: &mut [[f32; 3]], heights: &mut [i32], last_only: bool| {
        let (mut looks, mut biomes) = (LookCache::new(&world.blocks), BiomeCache::new(world));
        let Some(mut region) = Region::open(directory, rx, cz >> 5) else { return };
        for cx in 0..32usize {
            if world.is_closed() {
                return;
            }
            let Some(chunk) = world.decode(&mut region, rx * 32 + cx as i32, cz) else { continue };
            for z in if last_only { 15..16 } else { 0..16 } {
                for x in 0..16 {
                    if let Some(found) = column(world, &chunk, (x, z), cut, &mut looks, &mut biomes) {
                        let at = if last_only { cx * 16 + x } else { z * SIDE + cx * 16 + x };
                        heights[at] = found.height;
                        if !last_only {
                            colors[at] = found.color;
                        }
                    }
                }
            }
        }
    };
    let rows: Vec<_> = colors.chunks_mut(SIDE * 16).zip(rest.chunks_mut(SIDE * 16)).enumerate().collect();
    let queue = std::sync::Mutex::new(rows.into_iter());
    std::thread::scope(|scope| {
        for _ in 0..super::threads_per_job() {
            scope.spawn(|| loop {
                let Some((cz, (colors, heights))) = queue.lock().unwrap_or_else(|e| e.into_inner()).next() else { return };
                row(rz * 32 + cz as i32, colors, heights, false);
            });
        }
        row(rz * 32 - 1, &mut [], north, true);
    });
    if world.is_closed() {
        bail!("地圖已關閉");
    }

    let size = SIDE / step;
    let mut out = vec![0; size * size * 4];
    for ty in 0..size {
        for tx in 0..size {
            let (mut sum, mut count) = ([0f32; 3], 0f32);
            for z in ty * step..(ty + 1) * step {
                for x in tx * step..(tx + 1) * step {
                    let height = heights[(z + 1) * SIDE + x];
                    if height == NO_HEIGHT {
                        continue;
                    }
                    let north = heights[z * SIDE + x];
                    let slope = if north == NO_HEIGHT { 0 } else { height - north };
                    let shade = 1.0 + (slope as f32 * 0.09).clamp(-0.3, 0.16);
                    let color = colors[z * SIDE + x];
                    for c in 0..3 {
                        sum[c] += (color[c] * shade).min(255.0);
                    }
                    count += 1.0;
                }
            }
            if count > 0.0 {
                let pixel = &mut out[(ty * size + tx) * 4..][..4];
                for c in 0..3 {
                    pixel[c] = (sum[c] / count) as u8;
                }
                pixel[3] = 255;
            }
        }
    }
    Ok(out)
}
