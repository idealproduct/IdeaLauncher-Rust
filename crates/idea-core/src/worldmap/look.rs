//! What a block state looks like: textured cubes, model quads and the colour
//! on the flat map.

use super::assets::{split_name, Assets, TEXTURE_SIZE};
use super::chunk::Names;
use super::legacy::{self, Shape};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

/// Down, up, north, south, west, east.
pub const DIRECTIONS: [[i32; 3]; 6] = [[0, -1, 0], [0, 1, 0], [0, 0, -1], [0, 0, 1], [-1, 0, 0], [1, 0, 0]];
pub const UP: usize = 1;
const FACE_NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];
/// Brightness of a face by direction, as in the game.
pub const SHADES: [f32; 6] = [0.5, 1.0, 0.8, 0.8, 0.6, 0.6];

pub fn opposite(direction: usize) -> usize {
    direction ^ 1
}
/// The two axes of a face plane: `a` runs along u, `b` along v.
pub fn plane(direction: usize) -> (usize, usize) {
    [(0, 2), (0, 1), (2, 1)][direction / 2]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Tint {
    None,
    Grass,
    Foliage,
    DryFoliage,
    Water,
    Fixed([u8; 3]),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Layer {
    pub texture: u16,
    pub tint: Tint,
    /// `u = m[0]·a + m[1]·b`, `v = m[2]·a + m[3]·b`, so merged faces repeat.
    pub m: [i8; 4],
}

#[derive(Debug, Clone)]
pub struct Quad {
    /// Counter-clockwise seen from the front, in 1/16 blocks.
    pub pos: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub texture: u16,
    pub tint: Tint,
    pub shade: f32,
    pub cull: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub enum Geometry {
    #[default]
    None,
    Cube(Box<[Vec<Layer>; 6]>),
    Model(Vec<Quad>),
}

#[derive(Debug, Clone, Default)]
pub struct Look {
    pub geometry: Geometry,
    /// Bit per direction: this side hides what is behind it.
    pub occludes: u8,
    /// Same for all states of a block.
    pub group: u32,
    /// Is water, or stands in it.
    pub water: bool,
    pub translucent: bool,
    /// Colour seen from above; `None` when the block below shows instead.
    pub map: Option<([u8; 3], Tint)>,
}

impl Look {
    pub fn is_empty(&self) -> bool {
        matches!(self.geometry, Geometry::None) && !self.water
    }
    /// Light and sight pass through.
    pub fn is_open(&self) -> bool {
        self.occludes != 0b11_1111
    }
}

struct Texture {
    pixels: Vec<u8>,
    average: [u8; 3],
    opaque: bool,
    translucent: bool,
    gray: bool,
}

impl Texture {
    fn new(mut pixels: Vec<u8>, solid: bool) -> Self {
        let (mut sum, mut weight) = ([0u32; 3], 0u32);
        for p in pixels.chunks_exact(4) {
            for c in 0..3 {
                sum[c] += p[c] as u32 * p[3] as u32;
            }
            weight += p[3] as u32;
        }
        let average = sum.map(|s| s.checked_div(weight).unwrap_or(128) as u8);
        let partial = pixels.chunks_exact(4).filter(|p| (13..243).contains(&p[3])).count();
        for p in pixels.chunks_exact_mut(4) {
            if p[3] < 128 && solid {
                // Leaves are filled in, which keeps forests cheap to draw.
                for c in 0..3 {
                    p[c] = (average[c] as u32 * 6 / 10) as u8;
                }
                p[3] = 255;
            } else if p[3] == 0 {
                p[..3].copy_from_slice(&average);
            }
        }
        let spread = average.iter().max().unwrap() - average.iter().min().unwrap();
        let opaque = pixels.chunks_exact(4).all(|p| p[3] >= 243);
        Self { opaque, translucent: !solid && partial * 10 > pixels.len() / 4, gray: spread < 14, average, pixels }
    }
}

struct Registry {
    textures: Vec<Texture>,
    by_name: HashMap<String, Option<u16>>,
    models: HashMap<String, Arc<Model>>,
}

#[derive(Default)]
struct Model {
    textures: HashMap<String, String>,
    elements: Vec<Value>,
    children: Vec<Value>,
}

/// All looks of an open world.
pub struct Blocks {
    pub names: Names,
    pub assets: Assets,
    /// Numeric id → registry name, from the world itself (1.7 to 1.12).
    numeric: HashMap<u32, String>,
    registry: Mutex<Registry>,
    looks: RwLock<Vec<Option<Arc<Look>>>>,
}

/// Per-thread copy of the looks in use, which avoids locking per block.
pub struct LookCache<'a> {
    blocks: &'a Blocks,
    local: Vec<Option<Arc<Look>>>,
}

impl<'a> LookCache<'a> {
    pub fn new(blocks: &'a Blocks) -> Self {
        Self { blocks, local: vec![] }
    }
    pub fn get(&mut self, id: u32) -> &Look {
        let index = id as usize;
        if index >= self.local.len() {
            self.local.resize(index + 64, None);
        }
        let blocks = self.blocks;
        self.local[index].get_or_insert_with(|| blocks.look(id))
    }
}

impl Blocks {
    pub fn new(assets: Assets, numeric: HashMap<u32, String>) -> Self {
        // Texture 0 stands in for blocks without any texture; it is tinted.
        let blank = (0..TEXTURE_SIZE * TEXTURE_SIZE)
            .flat_map(|i| {
                let shade = 226 + (i * 7919 % 13) as u8 * 2;
                [shade, shade, shade, 255]
            })
            .collect();
        let registry =
            Registry { textures: vec![Texture::new(blank, false)], by_name: HashMap::new(), models: HashMap::new() };
        Self { names: Names::default(), assets, numeric, registry: Mutex::new(registry), looks: RwLock::default() }
    }

    pub fn look(&self, id: u32) -> Arc<Look> {
        if let Some(Some(look)) = self.looks.read().unwrap().get(id as usize) {
            return look.clone();
        }
        let look = {
            let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
            let mut look = Resolver { blocks: self, registry: &mut registry }.resolve(&self.names.name(id));
            look.group = self.names.id(&self.display_name(id));
            Arc::new(look)
        };
        let mut looks = self.looks.write().unwrap();
        if looks.len() <= id as usize {
            looks.resize(id as usize + 1, None);
        }
        looks[id as usize].get_or_insert(look).clone()
    }

    /// Registry name without the state.
    pub fn display_name(&self, id: u32) -> String {
        let name = self.names.name(id);
        match name.strip_prefix('#').and_then(|n| n.split_once(':')) {
            Some((number, _)) => {
                number.parse().ok().and_then(|n: u32| self.numeric.get(&n).cloned()).unwrap_or_else(|| {
                    number
                        .parse()
                        .ok()
                        .and_then(legacy::vanilla_name)
                        .map_or_else(|| format!("#{number}"), |name| format!("minecraft:{name}"))
                })
            }
            None => name.split('[').next().unwrap_or_default().to_string(),
        }
    }

    /// Texture, average colour, and whether biomes tint it.
    pub fn water(&self) -> (u16, [u8; 3], bool) {
        let mut registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let mut resolver = Resolver { blocks: self, registry: &mut registry };
        // The texture is grey since 1.13 and blue before.
        for (name, tinted) in [("block/water_still", true), ("blocks/water_still", false)] {
            if let Some(texture) = resolver.texture(name, false) {
                return (texture, resolver.info(texture).average, tinted);
            }
        }
        (0, [200; 3], true)
    }

    /// RGBA pixels of textures, one after another.
    pub fn texture_pixels(&self, ids: &[u16]) -> Vec<u8> {
        let registry = self.registry.lock().unwrap_or_else(|e| e.into_inner());
        let known = |id: &u16| registry.textures.get(*id as usize).unwrap_or(&registry.textures[0]);
        ids.iter().flat_map(|id| known(id).pixels.iter().copied()).collect()
    }
}

struct Resolver<'a> {
    blocks: &'a Blocks,
    registry: &'a mut Registry,
}

fn qualified(name: &str) -> String {
    if name.contains(':') { name.to_string() } else { format!("minecraft:{name}") }
}

fn has(name: &str, words: &[&str]) -> bool {
    words.iter().any(|word| name.contains(word))
}

/// Blocks drawn by the game's code rather than by a model. Small ones are left out.
fn entity_shape(path: &str) -> Option<Shape> {
    if path.ends_with("sign") || has(path, &["banner", "_head", "skull", "conduit", "item_frame"]) {
        Some(Shape::Nothing)
    } else if path.ends_with("_bed") || path == "bed" {
        Some(Shape::Box(0.0, 9.0))
    } else if path.ends_with("chest") {
        Some(Shape::Box(1.0, 14.0))
    } else {
        None
    }
}

impl Resolver<'_> {
    fn resolve(&mut self, state: &str) -> Look {
        if let Some((id, meta)) = state.strip_prefix('#').and_then(|n| n.split_once(':')) {
            return self.numeric(id.parse().unwrap_or(0), meta.parse().unwrap_or(0));
        }
        let (name, properties) = match state.split_once('[') {
            Some((name, list)) => (name, list.trim_end_matches(']').split(',').filter_map(|p| p.split_once('=')).collect()),
            None => (state, vec![]),
        };
        self.modern(name, &properties)
    }

    fn texture(&mut self, name: &str, solid: bool) -> Option<u16> {
        let name = qualified(name);
        let key = if solid { format!("{name}#solid") } else { name.clone() };
        if let Some(known) = self.registry.by_name.get(&key) {
            return *known;
        }
        let id = self.blocks.assets.texture(&name).and_then(|pixels| {
            let id = u16::try_from(self.registry.textures.len()).ok()?;
            self.registry.textures.push(Texture::new(pixels, solid));
            Some(id)
        });
        self.registry.by_name.insert(key, id);
        id
    }

    fn info(&self, texture: u16) -> &Texture {
        &self.registry.textures[texture as usize]
    }

    // ------------------------------------------------------------ modern --

    fn modern(&mut self, name: &str, properties: &[(&str, &str)]) -> Look {
        let (namespace, path) = split_name(name);
        if namespace == "minecraft" {
            match path {
                "air" | "cave_air" | "void_air" | "structure_void" | "light" | "barrier" | "moving_piston" => {
                    return Look::default()
                }
                "water" | "flowing_water" | "bubble_column" => return Look { water: true, ..Look::default() },
                "lava" | "flowing_lava" => {
                    return self.cube_of(&["block/lava_still", "blocks/lava_still"], Tint::Fixed([207, 92, 20]))
                }
                _ => {}
            }
        }
        let water = properties.contains(&("waterlogged", "true"))
            || (namespace == "minecraft" && matches!(path, "kelp" | "kelp_plant" | "seagrass" | "tall_seagrass"));
        let mut look = self.from_blockstate(name, namespace, path, properties);
        look.water = water;
        look
    }

    fn from_blockstate(&mut self, name: &str, namespace: &str, path: &str, properties: &[(&str, &str)]) -> Look {
        let Some(state) = self.blocks.assets.json(&format!("assets/{namespace}/blockstates/{path}.json")) else {
            return self.fallback(namespace, path);
        };
        let mut quads = vec![];
        let mut particle = None;
        let parts = select_models(&state, path, properties);
        if parts.is_empty() && state.get("multipart").is_some() {
            return Look::default();
        }
        for part in parts {
            let Some(model) = part.get("model").and_then(Value::as_str) else { continue };
            let turn = |axis: &str| (part.get(axis).and_then(Value::as_i64).unwrap_or(0) / 90).rem_euclid(4) as usize;
            let model = self.model(model, 0);
            self.model_quads(&model, path, [turn("x"), turn("y"), turn("z")], &mut quads, 0);
            particle = particle.or_else(|| {
                ["particle", "all", "texture", "side", "0"].iter().find_map(|key| texture_of(&model.textures, key))
            });
        }
        if quads.is_empty() {
            let particle = particle.and_then(|texture| self.texture(&texture, false));
            return match (entity_shape(path), particle) {
                (Some(Shape::Nothing), _) => Look::default(),
                (Some(shape), Some(texture)) => self.shaped(shape, [texture; 3], Tint::None),
                (_, Some(texture)) if name != "minecraft:end_portal" => {
                    let tint = self.block_tint(path, texture);
                    self.shaped(Shape::Cube, [texture; 3], tint)
                }
                _ => self.fallback(namespace, path),
            };
        }
        self.finish(quads)
    }

    fn model(&mut self, name: &str, depth: usize) -> Arc<Model> {
        let name = qualified(name);
        if let Some(model) = self.registry.models.get(&name) {
            return model.clone();
        }
        let (namespace, path) = split_name(&name);
        // Before 1.13, blockstates leave out the `block/` folder.
        let json = self.blocks.assets.json(&format!("assets/{namespace}/models/{path}.json"));
        let json = json.or_else(|| self.blocks.assets.json(&format!("assets/{namespace}/models/block/{path}.json")));
        let model = Arc::new(json.map(|json| self.read_model(&json, depth)).unwrap_or_default());
        self.registry.models.insert(name.clone(), model.clone());
        model
    }

    fn read_model(&mut self, json: &Value, depth: usize) -> Model {
        let mut model = Model::default();
        if let Some(parent) = json.get("parent").and_then(Value::as_str).filter(|p| depth < 16 && !p.contains("builtin/")) {
            let parent = self.model(parent, depth + 1);
            model.textures = parent.textures.clone();
            model.elements = parent.elements.clone();
            model.children = parent.children.clone();
        }
        for (key, value) in json.get("textures").and_then(Value::as_object).into_iter().flatten() {
            if let Some(texture) = value.as_str().or_else(|| value.get("sprite").and_then(Value::as_str)) {
                model.textures.insert(key.clone(), texture.to_string());
            }
        }
        if let Some(elements) = json.get("elements").and_then(Value::as_array) {
            model.elements = elements.clone();
        }
        // Forge and NeoForge composite models.
        if let Some(children) = json.get("children").and_then(Value::as_object) {
            model.children = children.values().cloned().collect();
        }
        model
    }

    fn model_quads(&mut self, model: &Model, block: &str, turns: [usize; 3], quads: &mut Vec<Quad>, depth: usize) {
        for element in &model.elements {
            self.element_quads(element, &model.textures, block, turns, quads);
        }
        if depth < 4 {
            for child in &model.children {
                let mut child = self.read_model(child, 0);
                for (key, texture) in &model.textures {
                    child.textures.entry(key.clone()).or_insert_with(|| texture.clone());
                }
                self.model_quads(&child, block, turns, quads, depth + 1);
            }
        }
    }

    fn element_quads(
        &mut self,
        element: &Value,
        textures: &HashMap<String, String>,
        block: &str,
        turns: [usize; 3],
        quads: &mut Vec<Quad>,
    ) {
        let (Some(from), Some(to)) = (vector(element.get("from")), vector(element.get("to"))) else { return };
        let shaded = element.get("shade").and_then(Value::as_bool).unwrap_or(true);
        for (direction, face_name) in FACE_NAMES.iter().enumerate() {
            let Some(face) = element.get("faces").and_then(|faces| faces.get(face_name)) else { continue };
            let reference = face.get("texture").and_then(Value::as_str).unwrap_or_default();
            let texture = texture_of(textures, reference.trim_start_matches('#'))
                .or_else(|| (!reference.starts_with('#') && !reference.is_empty()).then(|| reference.to_string()));
            let solid = block.contains("leaves");
            let Some(texture) = texture.and_then(|name| self.texture(&name, solid)) else { continue };
            let mut pos = corners(direction, from, to);
            let uv = face.get("uv").and_then(Value::as_array).filter(|uv| uv.len() == 4);
            let uv = uv.map_or_else(
                || default_uv(direction, from, to),
                |uv| [0, 1, 2, 3].map(|i| uv[i].as_f64().unwrap_or(0.0) as f32),
            );
            let base = [[uv[0], uv[1]], [uv[0], uv[3]], [uv[2], uv[3]], [uv[2], uv[1]]];
            let turned = (face.get("rotation").and_then(Value::as_i64).unwrap_or(0) / 90).rem_euclid(4) as usize;
            let uv = [0, 1, 2, 3].map(|i| base[(i + turned) % 4]);
            if let Some(rotation) = element.get("rotation") {
                rotate_element(&mut pos, rotation);
            }
            for point in &mut pos {
                *point = turn_point(*point, turns);
            }
            let cull = face
                .get("cullface")
                .and_then(Value::as_str)
                .and_then(|name| FACE_NAMES.iter().position(|face| *face == name || (name == "bottom" && *face == "down")))
                .map(|cull| turn_direction(cull, turns));
            let tinted = face.get("tintindex").and_then(Value::as_i64).unwrap_or(-1) >= 0;
            let tint = if tinted { self.block_tint(block, texture) } else { Tint::None };
            let shade = if shaded { shade_of(&pos) } else { 1.0 };
            quads.push(Quad { pos, uv, texture, tint, shade, cull });
        }
    }

    /// Only grey textures are tinted: coloured ones already have their colour.
    fn block_tint(&self, block: &str, texture: u16) -> Tint {
        if !self.info(texture).gray {
            return Tint::None;
        }
        if has(block, &["redstone_wire"]) {
            Tint::Fixed([176, 0, 0])
        } else if block == "spruce_leaves" {
            Tint::Fixed([97, 153, 97])
        } else if block == "birch_leaves" {
            Tint::Fixed([128, 167, 85])
        } else if block == "lily_pad" || block == "waterlily" {
            Tint::Fixed([32, 128, 48])
        } else if has(block, &["pale_", "cherry"]) {
            Tint::None
        } else if has(block, &["_stem"]) {
            Tint::Fixed([120, 160, 40])
        } else if has(block, &["leaf_litter"]) {
            Tint::DryFoliage
        } else if has(block, &["water", "cauldron"]) {
            Tint::Water
        } else if has(block, &["leaves", "leaf", "vine"]) {
            Tint::Foliage
        } else if has(block, &["grass", "fern", "bush", "reeds", "sugar_cane", "plant", "clover", "petal", "moss", "turf"]) {
            Tint::Grass
        } else {
            Tint::None
        }
    }

    /// Turns quads into a cube when they are one, and derives the rest.
    fn finish(&mut self, quads: Vec<Quad>) -> Look {
        let mut look = Look::default();
        let mut cube: [Vec<Layer>; 6] = Default::default();
        let mut is_cube = true;
        let mut best_area = 0.0;
        for quad in &quads {
            let texture = self.info(quad.texture);
            look.translucent |= texture.translucent;
            if let Some(direction) = full_face(quad) {
                if texture.opaque {
                    look.occludes |= 1 << direction;
                }
                match face_mapping(direction, quad) {
                    Some(m) => cube[direction].push(Layer { texture: quad.texture, tint: quad.tint, m }),
                    None => is_cube = false,
                }
            } else {
                is_cube = false;
            }
            let normal = normal(&quad.pos);
            let area = normal[1] / 2.0;
            // Ignore small tops such as torches, and keep the first of equal layers.
            if area > 50.0 && area > best_area && !(texture.pixels.chunks_exact(4).filter(|p| p[3] > 0).count() < 40) {
                best_area = area;
                look.map = Some((texture.average, quad.tint));
            }
        }
        look.geometry = if quads.is_empty() {
            Geometry::None
        } else if is_cube && cube.iter().all(|layers| !layers.is_empty()) {
            Geometry::Cube(Box::new(cube))
        } else {
            Geometry::Model(quads)
        };
        look
    }

    // ------------------------------------------------- shapes and numbers --

    /// `textures` are top, side and bottom.
    fn shaped(&mut self, shape: Shape, textures: [u16; 3], tint: Tint) -> Look {
        let texture = |direction: usize| textures[[2, 0, 1, 1, 1, 1][direction]];
        let boxes: Vec<([f32; 3], [f32; 3])> = match shape {
            Shape::Nothing => return Look::default(),
            Shape::Cube => vec![([0.0; 3], [16.0; 3])],
            Shape::Box(inset, height) => {
                vec![([inset, 0.0, inset], [16.0 - inset, height, 16.0 - inset])]
            }
            Shape::Upper => vec![([0.0, 8.0, 0.0], [16.0; 3])],
            Shape::Stairs(meta) => {
                let (low, high) = if meta & 4 == 0 { (0.0, 8.0) } else { (8.0, 0.0) };
                let step = match meta & 3 {
                    0 => ([8.0, 0.0], [16.0, 16.0]),
                    1 => ([0.0, 0.0], [8.0, 16.0]),
                    2 => ([0.0, 8.0], [16.0, 16.0]),
                    _ => ([0.0, 0.0], [16.0, 8.0]),
                };
                vec![
                    ([0.0, low, 0.0], [16.0, low + 8.0, 16.0]),
                    ([step.0[0], high, step.0[1]], [step.1[0], high + 8.0, step.1[1]]),
                ]
            }
            Shape::Cross => {
                let mut quads = vec![];
                for (a, b) in [([1.0, 1.0], [15.0, 15.0]), ([1.0, 15.0], [15.0, 1.0])] {
                    for (a, b) in [(a, b), (b, a)] {
                        quads.push(Quad {
                            pos: [[a[0], 16.0, a[1]], [a[0], 0.0, a[1]], [b[0], 0.0, b[1]], [b[0], 16.0, b[1]]],
                            uv: [[0.0, 0.0], [0.0, 16.0], [16.0, 16.0], [16.0, 0.0]],
                            texture: textures[1],
                            tint,
                            shade: 1.0,
                            cull: None,
                        });
                    }
                }
                return self.finish(quads);
            }
        };
        let mut quads = vec![];
        for (from, to) in boxes {
            for direction in 0..6 {
                let uv = default_uv(direction, from, to);
                let axis = [1, 2, 0][direction / 2];
                let edge = if direction % 2 == 0 { from[axis] == 0.0 } else { to[axis] == 16.0 };
                quads.push(Quad {
                    pos: corners(direction, from, to),
                    uv: [[uv[0], uv[1]], [uv[0], uv[3]], [uv[2], uv[3]], [uv[2], uv[1]]],
                    texture: texture(direction),
                    tint,
                    shade: SHADES[direction],
                    cull: edge.then_some(direction),
                });
            }
        }
        self.finish(quads)
    }

    fn first(&mut self, names: &[&str], solid: bool) -> Option<u16> {
        names.iter().find_map(|name| self.texture(name, solid))
    }

    fn cube_of(&mut self, names: &[&str], otherwise: Tint) -> Look {
        match self.first(names, false) {
            Some(texture) => self.shaped(Shape::Cube, [texture; 3], Tint::None),
            None => self.shaped(Shape::Cube, [0; 3], otherwise),
        }
    }

    fn numeric(&mut self, id: u32, meta: u32) -> Look {
        let blocks = self.blocks;
        let registered = blocks.numeric.get(&id).map(String::as_str);
        // The game keeps its own blocks at fixed ids.
        if id < 256 && registered.map_or(true, |name| name.starts_with("minecraft:")) {
            return match id {
                0 | 36 | 166 | 217 => Look::default(),
                8 | 9 => Look { water: true, ..Look::default() },
                _ => self.vanilla(id, meta),
            };
        }
        let Some(name) = registered else { return self.fallback("minecraft", &format!("unknown_{id}")) };
        let (namespace, path) = split_name(name);
        // 1.8 to 1.12 mods have models, but not which state a number means.
        if blocks.assets.read(&format!("assets/{namespace}/blockstates/{path}.json")).is_some() {
            return self.from_blockstate(name, namespace, path, &[]);
        }
        self.fallback(namespace, path)
    }

    fn vanilla(&mut self, id: u32, meta: u32) -> Look {
        let Some(block) = legacy::block(id, meta) else {
            return self.fallback("minecraft", legacy::vanilla_name(id).unwrap_or("unknown"));
        };
        let solid = matches!(id, 18 | 161);
        let mut find = |name: &str| self.texture(&format!("blocks/{name}"), solid);
        let Some(top) = find(block.top) else {
            return self.fallback("minecraft", legacy::vanilla_name(id).unwrap_or("unknown"));
        };
        let side = find(block.side).unwrap_or(top);
        let bottom = find(block.bottom).unwrap_or(side);
        if id == 2 {
            // Only the top of grass is grey.
            let mut look = self.shaped(Shape::Cube, [top, side, bottom], Tint::None);
            if let Geometry::Cube(faces) = &mut look.geometry {
                faces[UP][0].tint = Tint::Grass;
                if let Some(overlay) = self.texture("blocks/grass_side_overlay", false) {
                    for face in &mut faces[2..] {
                        let layer = face[0];
                        face.push(Layer { texture: overlay, tint: Tint::Grass, ..layer });
                    }
                }
            }
            look.map = look.map.map(|(color, _)| (color, Tint::Grass));
            return look;
        }
        self.shaped(block.shape, [top, side, bottom], block.tint)
    }

    /// For blocks without a model we can read: a texture with a matching
    /// name, then a lookalike by the kind of block, then a plain colour.
    fn fallback(&mut self, namespace: &str, path: &str) -> Look {
        let lower = path.to_lowercase();
        if entity_shape(&lower).is_some_and(|shape| matches!(shape, Shape::Nothing))
            || has(&lower, &["torch", "button", "lever", "wire", "pipe", "cable", "invisible", "fake_air", "airblock"])
        {
            return Look::default();
        }
        let plant = has(
            &lower,
            &["flower", "sapling", "crop", "tallgrass", "mushroom", "bush", "reed", "plant", "shrub", "fern", "vine", "foliage"],
        ) && !has(&lower, &["planter", "implant", "block", "plank"]);
        let shape = if plant { Shape::Cross } else { Shape::Cube };
        let solid = has(&lower, &["leaves", "leaf"]);
        let blocks = self.blocks;
        let side = blocks.assets.guess_texture(namespace, path, "side");
        if let Some(side) = side.and_then(|name| self.texture(&name, solid)) {
            let top = blocks.assets.guess_texture(namespace, path, "top");
            let top = top.and_then(|name| self.texture(&name, solid)).unwrap_or(side);
            let tint = self.block_tint(&lower, side);
            return self.shaped(shape, [top, side, side], tint);
        }
        if plant {
            return Look::default();
        }
        if has(&lower, &["water"]) && !has(&lower, &["wheel", "mill", "tank"]) {
            return Look { water: true, ..Look::default() };
        }
        let lookalikes: [(&[&str], &[&str], Tint); 8] = [
            (&["leaves", "leaf"], &["block/oak_leaves", "blocks/leaves_oak"], Tint::Foliage),
            (&["log", "wood", "trunk"], &["block/oak_log", "blocks/log_oak"], Tint::None),
            (&["plank"], &["block/oak_planks", "blocks/planks_oak"], Tint::None),
            (&["grass", "turf"], &["block/grass_block_top", "blocks/grass_top"], Tint::Grass),
            (&["dirt", "soil", "mud"], &["block/dirt", "blocks/dirt"], Tint::None),
            (&["sand"], &["block/sand", "blocks/sand"], Tint::None),
            (&["snow"], &["block/snow", "blocks/snow"], Tint::None),
            (&["stone", "rock", "ore", "granite", "basalt", "marble", "slate"], &["block/stone", "blocks/stone"], Tint::None),
        ];
        for (words, textures, tint) in lookalikes {
            if has(&lower, words) {
                if let Some(texture) = self.first(textures, solid) {
                    return self.shaped(Shape::Cube, [texture; 3], tint);
                }
            }
        }
        // Stable, muted colour per block, so different ones can be told apart.
        let hash = path.bytes().fold(2166136261u32, |h, b| (h ^ b as u32).wrapping_mul(16777619));
        let part = |shift: u32| 96 + ((hash >> shift) & 63) as u8;
        self.shaped(Shape::Cube, [0; 3], Tint::Fixed([part(0), part(8), part(16)]))
    }
}

// ------------------------------------------------------------ blockstates --

/// The usual default of a property. Worlds since 26.3 leave out the state of
/// blocks that are in their default state.
fn default_value(block: &str, property: &str) -> Option<&'static str> {
    let wall = block.ends_with("_wall");
    let mushroom = block.contains("mushroom");
    Some(match property {
        "axis" => "y",
        "facing" => "north",
        "half" if block.ends_with("_door") || has(block, &["tall_", "lilac", "peony", "rose_bush", "sunflower", "fern"]) => "lower",
        "half" => "bottom",
        "type" if block.ends_with("chest") => "single",
        "type" => "bottom",
        "shape" if block.ends_with("rail") => "north_south",
        "shape" => "straight",
        "face" => "wall",
        "up" => if wall || mushroom { "true" } else { "false" },
        "down" | "north" | "south" | "east" | "west" => match () {
            _ if wall => "none",
            _ if mushroom => "true",
            _ => "false",
        },
        "snowy" | "lit" | "open" | "powered" | "waterlogged" | "persistent" | "extended" | "triggered" | "hanging" => "false",
        "age" | "stage" | "moisture" | "level" | "power" | "rotation" | "bites" => "0",
        "layers" => "1",
        _ => return None,
    })
}

fn select_models(state: &Value, block: &str, properties: &[(&str, &str)]) -> Vec<Value> {
    let one = |value: &Value| match value {
        Value::Array(list) => list.first().cloned(),
        other => Some(other.clone()),
    };
    // A property we do not know counts as matching.
    let matches = |key: &str, wanted: &str| {
        let value = properties.iter().find(|(name, _)| *name == key).map(|(_, value)| *value);
        value.or_else(|| default_value(block, key)).map_or(true, |value| wanted.split('|').any(|option| option == value))
    };
    if let Some(variants) = state.get("variants").and_then(Value::as_object) {
        let fits = |key: &str| key.split(',').filter_map(|pair| pair.split_once('=')).all(|(k, v)| matches(k, v));
        let found = variants.iter().find(|(key, _)| fits(key)).or_else(|| variants.iter().next());
        return found.and_then(|(_, value)| one(value)).into_iter().collect();
    }
    fn holds(when: &Value, matches: &dyn Fn(&str, &str) -> bool) -> bool {
        let Some(conditions) = when.as_object() else { return true };
        conditions.iter().all(|(key, value)| match (key.as_str(), value) {
            ("OR", Value::Array(list)) => list.iter().any(|when| holds(when, matches)),
            ("AND", Value::Array(list)) => list.iter().all(|when| holds(when, matches)),
            (key, Value::String(wanted)) => matches(key, wanted),
            (key, wanted) => matches(key, &wanted.to_string()),
        })
    }
    let parts = state.get("multipart").and_then(Value::as_array).into_iter().flatten();
    parts
        .filter(|part| part.get("when").map_or(true, |when| holds(when, &matches)))
        .filter_map(|part| part.get("apply").and_then(one))
        .collect()
}

fn texture_of(textures: &HashMap<String, String>, key: &str) -> Option<String> {
    let mut value = textures.get(key)?;
    for _ in 0..16 {
        match value.strip_prefix('#') {
            Some(next) => value = textures.get(next)?,
            None => return Some(value.clone()),
        }
    }
    None
}

// --------------------------------------------------------------- geometry --

fn vector(value: Option<&Value>) -> Option<[f32; 3]> {
    let list = value?.as_array().filter(|list| list.len() == 3)?;
    Some([list[0].as_f64()? as f32, list[1].as_f64()? as f32, list[2].as_f64()? as f32])
}

/// Top left, bottom left, bottom right, top right as seen from outside.
pub(super) fn corners(direction: usize, [x0, y0, z0]: [f32; 3], [x1, y1, z1]: [f32; 3]) -> [[f32; 3]; 4] {
    match direction {
        0 => [[x0, y0, z1], [x0, y0, z0], [x1, y0, z0], [x1, y0, z1]],
        1 => [[x0, y1, z0], [x0, y1, z1], [x1, y1, z1], [x1, y1, z0]],
        2 => [[x1, y1, z0], [x1, y0, z0], [x0, y0, z0], [x0, y1, z0]],
        3 => [[x0, y1, z1], [x0, y0, z1], [x1, y0, z1], [x1, y1, z1]],
        4 => [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
        _ => [[x1, y1, z1], [x1, y0, z1], [x1, y0, z0], [x1, y1, z0]],
    }
}

fn default_uv(direction: usize, [x0, y0, z0]: [f32; 3], [x1, y1, z1]: [f32; 3]) -> [f32; 4] {
    match direction {
        0 => [x0, 16.0 - z1, x1, 16.0 - z0],
        1 => [x0, z0, x1, z1],
        2 => [16.0 - x1, 16.0 - y1, 16.0 - x0, 16.0 - y0],
        3 => [x0, 16.0 - y1, x1, 16.0 - y0],
        4 => [z0, 16.0 - y1, z1, 16.0 - y0],
        _ => [16.0 - z1, 16.0 - y1, 16.0 - z0, 16.0 - y0],
    }
}

fn rotate_element(points: &mut [[f32; 3]; 4], rotation: &Value) {
    let angle = rotation.get("angle").and_then(Value::as_f64).unwrap_or(0.0) as f32;
    let axis = match rotation.get("axis").and_then(Value::as_str) {
        Some("x") => 0,
        Some("y") => 1,
        Some("z") => 2,
        _ => return,
    };
    let origin = vector(rotation.get("origin")).unwrap_or([8.0; 3]);
    let (sin, cos) = angle.to_radians().sin_cos();
    let scale = if rotation.get("rescale").and_then(Value::as_bool) == Some(true) && cos.abs() > 0.1 { 1.0 / cos } else { 1.0 };
    let (a, b) = ((axis + 1) % 3, (axis + 2) % 3);
    for point in points {
        let (pa, pb) = (point[a] - origin[a], point[b] - origin[b]);
        point[a] = origin[a] + (pa * cos - pb * sin) * scale;
        point[b] = origin[b] + (pa * sin + pb * cos) * scale;
    }
}

/// Block state rotation in quarter turns: x first, then y, then z.
fn turn_point([mut x, mut y, mut z]: [f32; 3], [tx, ty, tz]: [usize; 3]) -> [f32; 3] {
    for _ in 0..tx {
        (y, z) = (z, 16.0 - y);
    }
    for _ in 0..ty {
        (x, z) = (16.0 - z, x);
    }
    for _ in 0..tz {
        (x, y) = (y, 16.0 - x);
    }
    [x, y, z]
}

fn turn_direction(direction: usize, turns: [usize; 3]) -> usize {
    let point = turn_point(DIRECTIONS[direction].map(|v| v as f32 * 8.0 + 8.0), turns);
    let turned = point.map(|v| ((v - 8.0) / 8.0).round() as i32);
    DIRECTIONS.iter().position(|d| *d == turned).unwrap_or(direction)
}

/// Not normalised: its length is twice the area.
fn normal(pos: &[[f32; 3]; 4]) -> [f32; 3] {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (a, b) = (sub(pos[2], pos[0]), sub(pos[3], pos[1]));
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn shade_of(pos: &[[f32; 3]; 4]) -> f32 {
    let n = normal(pos);
    let squares = n.map(|v| v * v);
    let total: f32 = squares.iter().sum();
    if total == 0.0 {
        return 1.0;
    }
    let vertical = if n[1] < 0.0 { SHADES[0] } else { SHADES[1] };
    (squares[0] * SHADES[4] + squares[1] * vertical + squares[2] * SHADES[2]) / total
}

/// The side of the block that this quad covers completely.
fn full_face(quad: &Quad) -> Option<usize> {
    (0..6).find(|direction| {
        let axis = [1, 2, 0][direction / 2];
        let at = if direction % 2 == 0 { 0.0 } else { 16.0 };
        let (a, b) = plane(*direction);
        let close = |x: f32, y: f32| (x - y).abs() < 0.01;
        quad.pos.iter().all(|p| close(p[axis], at))
            && [(0.0, 0.0), (0.0, 16.0), (16.0, 0.0), (16.0, 16.0)]
                .iter()
                .all(|(x, y)| quad.pos.iter().any(|p| close(p[a], *x) && close(p[b], *y)))
            && normal(&quad.pos)[axis] * (if direction % 2 == 0 { -1.0 } else { 1.0 }) > 0.0
    })
}

fn face_mapping(direction: usize, quad: &Quad) -> Option<[i8; 4]> {
    let (a, b) = plane(direction);
    let corner = |x: f32, y: f32| {
        quad.pos.iter().position(|p| (p[a] - x).abs() < 0.01 && (p[b] - y).abs() < 0.01).map(|i| quad.uv[i])
    };
    let (origin, along_a, along_b) = (corner(0.0, 0.0)?, corner(16.0, 0.0)?, corner(0.0, 16.0)?);
    let whole = |v: f32| {
        let blocks = v / 16.0;
        ((blocks - blocks.round()).abs() < 0.01 && blocks.abs() < 1.5).then(|| blocks.round() as i8)
    };
    // The texture must start at a tile edge, or repeating would shift it.
    whole(origin[0])?;
    whole(origin[1])?;
    let m = [
        whole(along_a[0] - origin[0])?,
        whole(along_b[0] - origin[0])?,
        whole(along_a[1] - origin[1])?,
        whole(along_b[1] - origin[1])?,
    ];
    (m[0].abs() + m[1].abs() == 1 && m[2].abs() + m[3].abs() == 1).then_some(m)
}

#[cfg(test)]
mod tests {
    use super::super::assets::tests::{jar, png};
    use super::*;
    use serde_json::json;

    fn blocks(files: &[(&str, Vec<u8>)], numeric: &[(u32, &str)]) -> Blocks {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("game.jar");
        jar(&path, files);
        let blocks =
            Blocks::new(Assets::index(&[path], &[]), numeric.iter().map(|(id, name)| (*id, name.to_string())).collect());
        // Textures are read while the jar still exists.
        for (name, _) in files {
            if let Some(path) = name.strip_prefix("assets/minecraft/textures/").and_then(|n| n.strip_suffix(".png")) {
                Resolver { blocks: &blocks, registry: &mut blocks.registry.lock().unwrap() }.texture(path, false);
            }
        }
        std::mem::forget(dir);
        blocks
    }
    fn look(blocks: &Blocks, state: &str) -> Arc<Look> {
        blocks.look(blocks.names.id(state))
    }

    #[test]
    fn rotates_like_the_game() {
        // x=90 lays an upright log along z, with its top facing north.
        assert_eq!(turn_direction(1, [1, 0, 0]), 2);
        // y=90 turns north to east.
        assert_eq!(turn_direction(2, [0, 1, 0]), 5);
        assert_eq!(turn_direction(1, [1, 1, 0]), 5);
        for direction in 0..6 {
            let quad = Quad {
                pos: corners(direction, [0.0; 3], [16.0; 3]),
                uv: [[0.0, 0.0], [0.0, 16.0], [16.0, 16.0], [16.0, 0.0]],
                texture: 0,
                tint: Tint::None,
                shade: 1.0,
                cull: None,
            };
            assert_eq!(full_face(&quad), Some(direction));
            assert!(face_mapping(direction, &quad).is_some());
        }
    }

    #[test]
    fn resolves_states_models_and_unknown_blocks() {
        let all_faces = |texture: &str| {
            FACE_NAMES.iter().map(|f| (f.to_string(), json!({ "texture": texture, "cullface": f }))).collect::<serde_json::Map<_, _>>()
        };
        let text = |value: Value| value.to_string().into_bytes();
        let cube = json!({ "elements": [{ "from": [0, 0, 0], "to": [16, 16, 16], "faces": all_faces("#all") }] });
        let slab = json!({ "textures": { "all": "block/stone" },
            "elements": [{ "from": [0, 0, 0], "to": [16, 8, 16], "faces": all_faces("#all") }] });
        let blocks = blocks(
            &[
                ("assets/minecraft/models/block/cube_all.json", text(cube)),
                (
                    "assets/minecraft/models/block/stone.json",
                    text(json!({ "parent": "block/cube_all", "textures": { "all": "minecraft:block/stone" } })),
                ),
                ("assets/minecraft/models/block/slab.json", text(slab)),
                (
                    "assets/minecraft/blockstates/slab.json",
                    text(json!({ "variants": {
                        "type=double": { "model": "block/stone" },
                        "type=bottom": [{ "model": "block/slab" }] } })),
                ),
                (
                    "assets/minecraft/blockstates/wall.json",
                    text(json!({ "multipart": [
                        { "when": { "OR": [{ "a": "1|2" }, { "b": "true" }] }, "apply": { "model": "block/slab" } }] })),
                ),
                ("assets/minecraft/textures/block/stone.png", png(16, 16, [120, 110, 90, 255])),
            ],
            &[(4000, "mod:strangeMachine")],
        );
        let double = look(&blocks, "minecraft:slab[type=double,waterlogged=false]");
        assert!(matches!(double.geometry, Geometry::Cube(_)) && !double.is_open());
        assert_eq!(double.map, Some(([120, 110, 90], Tint::None)));
        let bottom = look(&blocks, "minecraft:slab[type=bottom,waterlogged=true]");
        assert!(matches!(bottom.geometry, Geometry::Model(_)) && bottom.water);
        assert_eq!(bottom.occludes, 1);
        assert_eq!(bottom.group, double.group);
        assert!(look(&blocks, "minecraft:wall[a=0,b=false]").map.is_none());
        assert!(look(&blocks, "minecraft:wall[a=2,b=false]").map.is_some());
        // Without a state, the default one is used.
        assert_eq!(look(&blocks, "minecraft:slab").occludes, 1);
        // Unknown modern and numeric blocks still show as something solid.
        for state in ["other:thing[x=1]", "#4000:3", "#5000:0"] {
            assert!(!look(&blocks, state).is_open(), "{state}");
        }
        assert_eq!(blocks.display_name(blocks.names.id("#4000:3")), "mod:strangeMachine");
        assert!(look(&blocks, "minecraft:cave_air").is_empty());
        assert!(look(&blocks, "#9:0").water);
    }
}
