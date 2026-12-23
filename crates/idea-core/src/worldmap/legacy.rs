//! Blocks and biomes that worlds before 1.13 store as numbers.

use super::look::Tint;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Shape {
    Nothing,
    Cube,
    /// Centred box: inset from the sides, and height.
    Box(f32, f32),
    /// Upper half slab.
    Upper,
    /// By metadata.
    Stairs(u32),
    Cross,
}

pub struct LegacyBlock {
    pub shape: Shape,
    pub top: &'static str,
    pub side: &'static str,
    pub bottom: &'static str,
    pub tint: Tint,
}


macro_rules! colored {
    ($prefix:literal, $meta:expr) => {{
        const NAMES: [&str; 16] = [
            concat!($prefix, "white"), concat!($prefix, "orange"), concat!($prefix, "magenta"),
            concat!($prefix, "light_blue"), concat!($prefix, "yellow"), concat!($prefix, "lime"),
            concat!($prefix, "pink"), concat!($prefix, "gray"), concat!($prefix, "silver"), concat!($prefix, "cyan"),
            concat!($prefix, "purple"), concat!($prefix, "blue"), concat!($prefix, "brown"), concat!($prefix, "green"),
            concat!($prefix, "red"), concat!($prefix, "black"),
        ];
        NAMES[$meta as usize & 15]
    }};
}

/// Vanilla blocks of 1.7 to 1.12 by id and metadata, with the texture names
/// those versions use. Facing is ignored where it hardly shows.
pub fn block(id: u32, meta: u32) -> Option<LegacyBlock> {
    use Shape::*;
    let of = |shape, top, side, bottom| LegacyBlock { shape, top, side, bottom, tint: Tint::None };
    let cube = |name| of(Cube, name, name, name);
    let cross = |name| of(Cross, name, name, name);
    let flat = |name, height| of(Box(0.0, height), name, name, name);
    let tinted = |block: LegacyBlock, tint| LegacyBlock { tint, ..block };
    let pick = |names: &[&'static str], index: u32| names[(index as usize).min(names.len() - 1)];
    const PLANKS: [&str; 6] =
        ["planks_oak", "planks_spruce", "planks_birch", "planks_jungle", "planks_acacia", "planks_big_oak"];
    let half = |name: (&'static str, &'static str, &'static str)| {
        of(if meta & 8 == 0 { Box(0.0, 8.0) } else { Upper }, name.0, name.1, name.2)
    };
    let stairs = |top, side, bottom| of(Stairs(meta), top, side, bottom);
    let sandstone = ("sandstone_top", "sandstone_normal", "sandstone_bottom");
    let red_sandstone = ("red_sandstone_top", "red_sandstone_normal", "red_sandstone_bottom");
    let slab = |kind: u32| match kind {
        1 => sandstone,
        2 => ("planks_oak", "planks_oak", "planks_oak"),
        3 => ("cobblestone", "cobblestone", "cobblestone"),
        4 => ("brick", "brick", "brick"),
        5 => ("stonebrick", "stonebrick", "stonebrick"),
        6 => ("nether_brick", "nether_brick", "nether_brick"),
        7 => ("quartz_block_top", "quartz_block_side", "quartz_block_bottom"),
        _ => ("stone_slab_top", "stone_slab_side", "stone_slab_top"),
    };
    let log = |top, side| match meta >> 2 {
        0 => of(Cube, top, side, top),
        _ => cube(side),
    };
    Some(match id {
        1 => cube(pick(
            &["stone", "stone_granite", "stone_granite_smooth", "stone_diorite", "stone_diorite_smooth", "stone_andesite",
              "stone_andesite_smooth"],
            meta,
        )),
        2 => of(Cube, "grass_top", "grass_side", "dirt"),
        3 => match meta {
            1 => cube("coarse_dirt"),
            2 => of(Cube, "dirt_podzol_top", "dirt_podzol_side", "dirt"),
            _ => cube("dirt"),
        },
        4 => cube("cobblestone"),
        5 => cube(pick(&PLANKS, meta)),
        6 => cross(pick(
            &["sapling_oak", "sapling_spruce", "sapling_birch", "sapling_jungle", "sapling_acacia", "sapling_roofed_oak"],
            meta & 7,
        )),
        7 => cube("bedrock"),
        10 | 11 => cube("lava_still"),
        12 => cube(if meta == 1 { "red_sand" } else { "sand" }),
        13 => cube("gravel"),
        14 => cube("gold_ore"),
        15 => cube("iron_ore"),
        16 => cube("coal_ore"),
        17 => match meta & 3 {
            0 => log("log_oak_top", "log_oak"),
            1 => log("log_spruce_top", "log_spruce"),
            2 => log("log_birch_top", "log_birch"),
            _ => log("log_jungle_top", "log_jungle"),
        },
        18 => match meta & 3 {
            1 => tinted(cube("leaves_spruce"), Tint::Fixed([97, 153, 97])),
            2 => tinted(cube("leaves_birch"), Tint::Fixed([128, 167, 85])),
            3 => tinted(cube("leaves_jungle"), Tint::Foliage),
            _ => tinted(cube("leaves_oak"), Tint::Foliage),
        },
        19 => cube(if meta == 1 { "sponge_wet" } else { "sponge" }),
        20 => cube("glass"),
        21 => cube("lapis_ore"),
        22 => cube("lapis_block"),
        23 => of(Cube, "furnace_top", "furnace_side", "furnace_top"),
        24 => of(Cube, sandstone.0, pick(&["sandstone_normal", "sandstone_carved", "sandstone_smooth"], meta), sandstone.2),
        25 => cube("noteblock"),
        26 => of(Box(0.0, 9.0), if meta & 8 == 0 { "bed_feet_top" } else { "bed_head_top" }, "bed_feet_side", "planks_oak"),
        27 => flat("rail_golden", 1.0),
        28 => flat("rail_detector", 1.0),
        66 => flat("rail_normal", 1.0),
        157 => flat("rail_activator", 1.0),
        29 => of(Cube, "piston_top_sticky", "piston_side", "piston_bottom"),
        33 => of(Cube, "piston_top_normal", "piston_side", "piston_bottom"),
        30 => cross("web"),
        31 => match meta {
            0 => cross("deadbush"),
            2 => tinted(cross("fern"), Tint::Grass),
            _ => tinted(cross("tallgrass"), Tint::Grass),
        },
        32 => cross("deadbush"),
        35 => cube(colored!("wool_colored_", meta)),
        37 => cross("flower_dandelion"),
        38 => cross(pick(
            &["flower_rose", "flower_blue_orchid", "flower_allium", "flower_houstonia", "flower_tulip_red",
              "flower_tulip_orange", "flower_tulip_white", "flower_tulip_pink", "flower_oxeye_daisy"],
            meta,
        )),
        39 => cross("mushroom_brown"),
        40 => cross("mushroom_red"),
        41 => cube("gold_block"),
        42 => cube("iron_block"),
        43 | 181 | 204 => {
            let names = match id {
                43 => slab(meta & 7),
                181 => red_sandstone,
                _ => ("purpur_block", "purpur_block", "purpur_block"),
            };
            of(Cube, names.0, names.1, names.2)
        }
        44 => half(slab(meta & 7)),
        182 => half(red_sandstone),
        205 => half(("purpur_block", "purpur_block", "purpur_block")),
        45 => cube("brick"),
        46 => of(Cube, "tnt_top", "tnt_side", "tnt_bottom"),
        47 => of(Cube, "planks_oak", "bookshelf", "planks_oak"),
        48 => cube("cobblestone_mossy"),
        49 => cube("obsidian"),
        50 => of(Box(7.0, 10.0), "torch_on", "torch_on", "torch_on"),
        51 => cross("fire_layer_0"),
        52 => cube("mob_spawner"),
        53 => stairs("planks_oak", "planks_oak", "planks_oak"),
        54 | 146 => of(Box(1.0, 14.0), "planks_oak", "planks_oak", "planks_oak"),
        130 => of(Box(1.0, 14.0), "obsidian", "obsidian", "obsidian"),
        55 => tinted(flat("redstone_dust_cross", 0.5), Tint::Fixed([176, 0, 0])),
        56 => cube("diamond_ore"),
        57 => cube("diamond_block"),
        58 => of(Cube, "crafting_table_top", "crafting_table_side", "planks_oak"),
        59 => cross(pick(
            &["wheat_stage_0", "wheat_stage_1", "wheat_stage_2", "wheat_stage_3", "wheat_stage_4", "wheat_stage_5",
              "wheat_stage_6", "wheat_stage_7"],
            meta,
        )),
        60 => of(Box(0.0, 15.0), if meta > 0 { "farmland_wet" } else { "farmland_dry" }, "dirt", "dirt"),
        61 | 62 => of(Cube, "furnace_top", "furnace_side", "furnace_top"),
        67 => stairs("cobblestone", "cobblestone", "cobblestone"),
        70 => of(Box(1.0, 1.0), "stone", "stone", "stone"),
        72 => of(Box(1.0, 1.0), "planks_oak", "planks_oak", "planks_oak"),
        73 | 74 => cube("redstone_ore"),
        78 => flat("snow", ((meta & 7) + 1) as f32 * 2.0),
        79 | 212 => cube("ice"),
        80 => cube("snow"),
        81 => of(Box(1.0, 16.0), "cactus_top", "cactus_side", "cactus_bottom"),
        82 => cube("clay"),
        83 => tinted(cross("reeds"), Tint::Grass),
        84 => of(Cube, "jukebox_top", "jukebox_side", "jukebox_side"),
        85 => of(Box(6.0, 16.0), "planks_oak", "planks_oak", "planks_oak"),
        188..=192 => {
            let wood = PLANKS[[1, 2, 3, 5, 4][id as usize - 188]];
            of(Box(6.0, 16.0), wood, wood, wood)
        }
        86 | 91 => of(Cube, "pumpkin_top", "pumpkin_side", "pumpkin_side"),
        87 => cube("netherrack"),
        88 => cube("soul_sand"),
        89 => cube("glowstone"),
        92 => of(Box(1.0, 8.0), "cake_top", "cake_side", "cake_bottom"),
        95 => cube(colored!("glass_", meta)),
        97 => cube(pick(
            &["stone", "cobblestone", "stonebrick", "stonebrick_mossy", "stonebrick_cracked", "stonebrick_carved"],
            meta,
        )),
        98 => cube(pick(&["stonebrick", "stonebrick_mossy", "stonebrick_cracked", "stonebrick_carved"], meta)),
        99 => cube("mushroom_block_skin_brown"),
        100 => cube("mushroom_block_skin_red"),
        101 => of(Box(7.0, 16.0), "iron_bars", "iron_bars", "iron_bars"),
        102 => of(Box(7.0, 16.0), "glass", "glass", "glass"),
        103 => of(Cube, "melon_top", "melon_side", "melon_side"),
        104 => cross("pumpkin_stem_disconnected"),
        105 => cross("melon_stem_disconnected"),
        108 => stairs("brick", "brick", "brick"),
        109 => stairs("stonebrick", "stonebrick", "stonebrick"),
        110 => of(Cube, "mycelium_top", "mycelium_side", "dirt"),
        111 => tinted(flat("waterlily", 0.5), Tint::Fixed([32, 128, 48])),
        112 => cube("nether_brick"),
        113 => of(Box(6.0, 16.0), "nether_brick", "nether_brick", "nether_brick"),
        114 => stairs("nether_brick", "nether_brick", "nether_brick"),
        115 => cross("nether_wart_stage_2"),
        116 => of(Box(0.0, 12.0), "enchanting_table_top", "enchanting_table_side", "enchanting_table_bottom"),
        117 => cross("brewing_stand"),
        118 => of(Cube, "cauldron_top", "cauldron_side", "cauldron_bottom"),
        120 => of(Box(0.0, 13.0), "endframe_top", "endframe_side", "end_stone"),
        121 => cube("end_stone"),
        122 => of(Box(2.0, 16.0), "dragon_egg", "dragon_egg", "dragon_egg"),
        123 => cube("redstone_lamp_off"),
        124 => cube("redstone_lamp_on"),
        125 => cube(pick(&PLANKS, meta & 7)),
        126 => {
            let wood = pick(&PLANKS, meta & 7);
            half((wood, wood, wood))
        }
        127 => cross("cocoa_stage_2"),
        128 => stairs(sandstone.0, sandstone.1, sandstone.2),
        129 => cube("emerald_ore"),
        133 => cube("emerald_block"),
        134 => stairs(PLANKS[1], PLANKS[1], PLANKS[1]),
        135 => stairs(PLANKS[2], PLANKS[2], PLANKS[2]),
        136 => stairs(PLANKS[3], PLANKS[3], PLANKS[3]),
        163 => stairs(PLANKS[4], PLANKS[4], PLANKS[4]),
        164 => stairs(PLANKS[5], PLANKS[5], PLANKS[5]),
        137 => cube("command_block"),
        138 => cube("beacon"),
        139 => {
            let name = if meta == 1 { "cobblestone_mossy" } else { "cobblestone" };
            of(Box(4.0, 16.0), name, name, name)
        }
        141 => cross(pick(&["carrots_stage_0", "carrots_stage_1", "carrots_stage_2", "carrots_stage_3"], meta / 2)),
        142 => cross(pick(&["potatoes_stage_0", "potatoes_stage_1", "potatoes_stage_2", "potatoes_stage_3"], meta / 2)),
        145 => of(Box(2.0, 16.0), "anvil_top_damaged_0", "anvil_base", "anvil_base"),
        151 | 178 => of(Box(0.0, 6.0), "daylight_detector_top", "daylight_detector_side", "daylight_detector_side"),
        152 => cube("redstone_block"),
        153 => cube("quartz_ore"),
        154 => of(Box(0.0, 16.0), "hopper_top", "hopper_outside", "hopper_outside"),
        155 => of(Cube, "quartz_block_top", "quartz_block_side", "quartz_block_bottom"),
        156 => stairs("quartz_block_top", "quartz_block_side", "quartz_block_bottom"),
        158 => of(Cube, "furnace_top", "furnace_side", "furnace_top"),
        159 => cube(colored!("hardened_clay_stained_", meta)),
        160 => {
            let name = colored!("glass_", meta);
            of(Box(7.0, 16.0), name, name, name)
        }
        161 => tinted(cube(if meta & 1 == 0 { "leaves_acacia" } else { "leaves_big_oak" }), Tint::Foliage),
        162 => match meta & 3 {
            0 => log("log_acacia_top", "log_acacia"),
            _ => log("log_big_oak_top", "log_big_oak"),
        },
        165 => cube("slime"),
        168 => cube(pick(&["prismarine_rough", "prismarine_bricks", "prismarine_dark"], meta)),
        169 => cube("sea_lantern"),
        170 => of(Cube, "hay_block_top", "hay_block_side", "hay_block_top"),
        171 => flat(colored!("wool_colored_", meta), 1.0),
        172 => cube("hardened_clay"),
        173 => cube("coal_block"),
        174 => cube("ice_packed"),
        175 => {
            let upper = meta & 8 != 0;
            match meta & 7 {
                _ if upper => tinted(cross("double_plant_grass_top"), Tint::Grass),
                0 => cross("double_plant_sunflower_bottom"),
                1 => cross("double_plant_syringa_bottom"),
                3 => tinted(cross("double_plant_fern_bottom"), Tint::Grass),
                4 => cross("double_plant_rose_bottom"),
                5 => cross("double_plant_paeonia_bottom"),
                _ => tinted(cross("double_plant_grass_bottom"), Tint::Grass),
            }
        }
        179 => cube("red_sandstone_normal"),
        180 => stairs(red_sandstone.0, red_sandstone.1, red_sandstone.2),
        198 => of(Box(6.0, 16.0), "end_rod", "end_rod", "end_rod"),
        199 => cube("chorus_plant"),
        200 => cube("chorus_flower"),
        201 => cube("purpur_block"),
        202 => of(Cube, "purpur_pillar_top", "purpur_pillar", "purpur_pillar_top"),
        203 => stairs("purpur_block", "purpur_block", "purpur_block"),
        206 => cube("end_bricks"),
        207 => cross("beetroots_stage_3"),
        208 => of(Box(0.0, 15.0), "grass_path_top", "grass_path_side", "dirt"),
        213 => cube("magma"),
        214 => cube("nether_wart_block"),
        215 => cube("red_nether_brick"),
        216 => of(Cube, "bone_block_top", "bone_block_side", "bone_block_top"),
        218 => of(Cube, "furnace_top", "observer_side", "furnace_top"),
        235..=250 => cube(colored!("glazed_terracotta_", id - 235)),
        251 => cube(colored!("concrete_", meta)),
        252 => cube(colored!("concrete_powder_", meta)),
        // Signs, buttons, doors and the like are too small to matter here.
        _ => return None,
    })
}

/// Names for the block readout, and for guessing the look of the rest.
pub fn vanilla_name(id: u32) -> Option<&'static str> {
    const NAMES: &str = "air stone grass dirt cobblestone planks sapling bedrock flowing_water water flowing_lava lava \
        sand gravel gold_ore iron_ore coal_ore log leaves sponge glass lapis_ore lapis_block dispenser sandstone \
        noteblock bed golden_rail detector_rail sticky_piston web tallgrass deadbush piston piston_head wool \
        piston_extension yellow_flower red_flower brown_mushroom red_mushroom gold_block iron_block double_stone_slab \
        stone_slab brick_block tnt bookshelf mossy_cobblestone obsidian torch fire mob_spawner oak_stairs chest \
        redstone_wire diamond_ore diamond_block crafting_table wheat farmland furnace lit_furnace standing_sign \
        wooden_door ladder rail stone_stairs wall_sign lever stone_pressure_plate iron_door wooden_pressure_plate \
        redstone_ore lit_redstone_ore unlit_redstone_torch redstone_torch stone_button snow_layer ice snow cactus clay \
        reeds jukebox fence pumpkin netherrack soul_sand glowstone portal lit_pumpkin cake unpowered_repeater \
        powered_repeater stained_glass trapdoor monster_egg stonebrick brown_mushroom_block red_mushroom_block \
        iron_bars glass_pane melon_block pumpkin_stem melon_stem vine fence_gate brick_stairs stone_brick_stairs \
        mycelium waterlily nether_brick nether_brick_fence nether_brick_stairs nether_wart enchanting_table \
        brewing_stand cauldron end_portal end_portal_frame end_stone dragon_egg redstone_lamp lit_redstone_lamp \
        double_wooden_slab wooden_slab cocoa sandstone_stairs emerald_ore ender_chest tripwire_hook tripwire \
        emerald_block spruce_stairs birch_stairs jungle_stairs command_block beacon cobblestone_wall flower_pot \
        carrots potatoes wooden_button skull anvil trapped_chest light_weighted_pressure_plate \
        heavy_weighted_pressure_plate unpowered_comparator powered_comparator daylight_detector redstone_block \
        quartz_ore hopper quartz_block quartz_stairs activator_rail dropper stained_hardened_clay stained_glass_pane \
        leaves2 log2 acacia_stairs dark_oak_stairs slime barrier iron_trapdoor prismarine sea_lantern hay_block carpet \
        hardened_clay coal_block packed_ice double_plant standing_banner wall_banner daylight_detector_inverted \
        red_sandstone red_sandstone_stairs double_stone_slab2 stone_slab2 spruce_fence_gate birch_fence_gate \
        jungle_fence_gate dark_oak_fence_gate acacia_fence_gate spruce_fence birch_fence jungle_fence dark_oak_fence \
        acacia_fence spruce_door birch_door jungle_door acacia_door dark_oak_door end_rod chorus_plant chorus_flower \
        purpur_block purpur_pillar purpur_stairs purpur_double_slab purpur_slab end_bricks beetroots grass_path \
        end_gateway repeating_command_block chain_command_block frosted_ice magma nether_wart_block red_nether_brick \
        bone_block structure_void observer";
    NAMES.split_ascii_whitespace().nth(id as usize).or_else(|| match id {
        219..=234 => Some("shulker_box"),
        235..=250 => Some("glazed_terracotta"),
        251 => Some("concrete"),
        252 => Some("concrete_powder"),
        255 => Some("structure_block"),
        _ => None,
    })
}

/// Temperature and rainfall of the game's own biomes, for versions whose jar
/// has no biome files. Ids are those of worlds before 1.18.
const BIOMES: &[(i64, &str, f32, f32)] = &[
    (0, "ocean", 0.5, 0.5),
    (1, "plains", 0.8, 0.4),
    (2, "desert", 2.0, 0.0),
    (3, "mountains", 0.2, 0.3),
    (4, "forest", 0.7, 0.8),
    (5, "taiga", 0.25, 0.8),
    (6, "swamp", 0.8, 0.9),
    (7, "river", 0.5, 0.5),
    (8, "nether_wastes", 2.0, 0.0),
    (9, "the_end", 0.5, 0.5),
    (10, "frozen_ocean", 0.0, 0.5),
    (11, "frozen_river", 0.0, 0.5),
    (12, "snowy_tundra", 0.0, 0.5),
    (13, "snowy_mountains", 0.0, 0.5),
    (14, "mushroom_fields", 0.9, 1.0),
    (15, "mushroom_field_shore", 0.9, 1.0),
    (16, "beach", 0.8, 0.4),
    (17, "desert_hills", 2.0, 0.0),
    (18, "wooded_hills", 0.7, 0.8),
    (19, "taiga_hills", 0.25, 0.8),
    (20, "mountain_edge", 0.2, 0.3),
    (21, "jungle", 0.95, 0.9),
    (22, "jungle_hills", 0.95, 0.9),
    (23, "jungle_edge", 0.95, 0.8),
    (24, "deep_ocean", 0.5, 0.5),
    (25, "stone_shore", 0.2, 0.3),
    (26, "snowy_beach", 0.05, 0.3),
    (27, "birch_forest", 0.6, 0.6),
    (28, "birch_forest_hills", 0.6, 0.6),
    (29, "dark_forest", 0.7, 0.8),
    (30, "snowy_taiga", 0.0, 0.4),
    (31, "snowy_taiga_hills", 0.0, 0.4),
    (32, "giant_tree_taiga", 0.3, 0.8),
    (33, "giant_tree_taiga_hills", 0.3, 0.8),
    (34, "wooded_mountains", 0.2, 0.3),
    (35, "savanna", 1.2, 0.0),
    (36, "savanna_plateau", 1.0, 0.0),
    (37, "badlands", 2.0, 0.0),
    (38, "wooded_badlands_plateau", 2.0, 0.0),
    (39, "badlands_plateau", 2.0, 0.0),
];

/// `(name, temperature, rainfall)`; `key` is `#<id>` or `minecraft:<name>`.
pub fn biome(key: &str) -> Option<(&'static str, f32, f32)> {
    let found = if let Some(id) = key.strip_prefix('#') {
        // Mutated variants are 128 higher.
        let id: i64 = id.parse().ok()?;
        BIOMES.iter().find(|b| b.0 == id).or_else(|| BIOMES.iter().find(|b| b.0 == id - 128))
    } else {
        let name = key.strip_prefix("minecraft:")?;
        BIOMES.iter().find(|b| b.1 == name)
    };
    found.map(|(_, name, temperature, rain)| (*name, *temperature, *rain))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numbers_match_names() {
        for (id, name) in [(1, "stone"), (35, "wool"), (95, "stained_glass"), (161, "leaves2"), (175, "double_plant"), (218, "observer")] {
            assert_eq!(vanilla_name(id), Some(name));
        }
        assert_eq!(block(35, 14).unwrap().top, "wool_colored_red");
        assert_eq!(block(44, 9).unwrap().shape, Shape::Upper);
        // Any metadata is accepted, also the wide values of ID extenders.
        for id in 0..300 {
            for meta in [0, 7, 15, 300, 65535] {
                let _ = block(id, meta);
            }
        }
        assert_eq!(biome("#132").unwrap().0, "forest");
    }
}
