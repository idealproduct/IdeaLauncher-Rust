//! Grass, foliage and water colours by biome.

use super::assets::{split_name, Assets};
use super::legacy;
use super::look::Tint;
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct BiomeColors {
    grass: [u8; 3],
    foliage: [u8; 3],
    dry: [u8; 3],
    water: [u8; 3],
}

pub struct Colormaps {
    grass: Option<Vec<u8>>,
    foliage: Option<Vec<u8>>,
    dry: Option<Vec<u8>>,
}

fn rgb(value: i64) -> [u8; 3] {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

/// A number, or `#rrggbb` since 1.21.11.
fn color(value: Option<&Value>) -> Option<[u8; 3]> {
    match value? {
        Value::Number(number) => number.as_i64().map(rgb),
        Value::String(text) => i64::from_str_radix(text.strip_prefix('#')?, 16).ok().map(rgb),
        _ => None,
    }
}

impl Colormaps {
    pub fn new(assets: &Assets) -> Self {
        Self { grass: assets.colormap("grass"), foliage: assets.colormap("foliage"), dry: assets.colormap("dry_foliage") }
    }

    fn at(map: &Option<Vec<u8>>, temperature: f32, rain: f32, otherwise: [u8; 3]) -> [u8; 3] {
        let Some(map) = map else { return otherwise };
        let temperature = temperature.clamp(0.0, 1.0);
        let rain = rain.clamp(0.0, 1.0) * temperature;
        let (x, y) = (((1.0 - temperature) * 255.0) as usize, ((1.0 - rain) * 255.0) as usize);
        let at = (y * 256 + x) * 4;
        [map[at], map[at + 1], map[at + 2]]
    }

    /// `sources` are searched in order; `key` is `ns:name` or `#<id>`.
    pub fn biome(&self, sources: &[&Assets], key: &str) -> BiomeColors {
        let known = legacy::biome(key);
        let (namespace, path) = split_name(key);
        let file = format!("data/{namespace}/worldgen/biome/{path}.json");
        let json = sources.iter().find_map(|source| source.json(&file)).unwrap_or(Value::Null);
        let number = |name: &str| json.get(name).and_then(Value::as_f64).map(|v| v as f32);
        let temperature = number("temperature").or(known.map(|k| k.1)).unwrap_or(0.8);
        let rain = number("downfall").or(known.map(|k| k.2)).unwrap_or(0.4);
        let effect = |name: &str| color(json.get("effects").and_then(|effects| effects.get(name)));
        let name = known.map_or(path, |k| k.0);
        let badlands = name.contains("badlands");
        let mut grass = effect("grass_color").unwrap_or_else(|| {
            if badlands { rgb(0x90814d) } else { Self::at(&self.grass, temperature, rain, rgb(0x91bd59)) }
        });
        let foliage = effect("foliage_color").unwrap_or_else(|| match name {
            _ if badlands => rgb(0x9e814d),
            "swamp" => rgb(0x6a7039),
            _ => Self::at(&self.foliage, temperature, rain, rgb(0x77ab2f)),
        });
        match json.get("effects").and_then(|e| e.get("grass_color_modifier")).and_then(Value::as_str).unwrap_or(name) {
            "swamp" => grass = rgb(0x6a7039),
            "dark_forest" => {
                let dark = [0x28u8, 0x34, 0x0a];
                grass = [0, 1, 2].map(|c| ((grass[c] as u32 + dark[c] as u32) / 2) as u8);
            }
            _ => {}
        }
        BiomeColors {
            grass,
            foliage,
            dry: effect("dry_foliage_color").unwrap_or_else(|| Self::at(&self.dry, temperature, rain, rgb(0xa37546))),
            water: effect("water_color").unwrap_or(if name == "swamp" { rgb(0x617b64) } else { rgb(0x3f76e4) }),
        }
    }
}

impl BiomeColors {
    pub fn tint(&self, tint: Tint) -> [u8; 3] {
        match tint {
            Tint::None => [255; 3],
            Tint::Grass => self.grass,
            Tint::Foliage => self.foliage,
            Tint::DryFoliage => self.dry,
            Tint::Water => self.water,
            Tint::Fixed(color) => color,
        }
    }
}
