#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseBiome {
    depth: f32,
    scale: f32,
}

impl NoiseBiome {
    pub fn new(depth: f32, scale: f32) -> Self {
        Self { depth, scale }
    }

    pub fn get_depth(&self) -> f32 {
        self.depth
    }

    pub fn get_scale(&self) -> f32 {
        self.scale
    }
}

pub trait NoiseBiomeSource {
    fn get_noise_biome(&self, x: i32, y: i32, z: i32) -> NoiseBiome;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ConstantBiomeSource {
    biome: NoiseBiome,
}

impl ConstantBiomeSource {
    pub fn new(biome: NoiseBiome) -> Self {
        Self { biome }
    }
}

impl NoiseBiomeSource for ConstantBiomeSource {
    fn get_noise_biome(&self, _x: i32, _y: i32, _z: i32) -> NoiseBiome {
        self.biome
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BiomeDefinition {
    id: i32,
    key: &'static str,
    depth: f32,
    scale: f32,
}

impl BiomeDefinition {
    pub const fn new(id: i32, key: &'static str, depth: f32, scale: f32) -> Self {
        Self {
            id,
            key,
            depth,
            scale,
        }
    }

    pub fn id(&self) -> i32 {
        self.id
    }

    pub fn key(&self) -> &'static str {
        self.key
    }

    pub fn depth(&self) -> f32 {
        self.depth
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn noise_biome(&self) -> NoiseBiome {
        NoiseBiome::new(self.depth, self.scale)
    }
}

pub const ALL_OVERWORLD_LAYERED_BIOMES: &[BiomeDefinition] = &[
    BiomeDefinition::new(0, "minecraft:ocean", -1.0, 0.10000000149011612),
    BiomeDefinition::new(1, "minecraft:plains", 0.125, 0.05000000074505806),
    BiomeDefinition::new(2, "minecraft:desert", 0.125, 0.05000000074505806),
    BiomeDefinition::new(3, "minecraft:mountains", 1.0, 0.5),
    BiomeDefinition::new(
        4,
        "minecraft:forest",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        5,
        "minecraft:taiga",
        0.20000000298023224,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        6,
        "minecraft:swamp",
        -0.20000000298023224,
        0.10000000149011612,
    ),
    BiomeDefinition::new(7, "minecraft:river", -0.5, 0.0),
    BiomeDefinition::new(10, "minecraft:frozen_ocean", -1.0, 0.10000000149011612),
    BiomeDefinition::new(11, "minecraft:frozen_river", -0.5, 0.0),
    BiomeDefinition::new(12, "minecraft:snowy_tundra", 0.125, 0.05000000074505806),
    BiomeDefinition::new(
        13,
        "minecraft:snowy_mountains",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        14,
        "minecraft:mushroom_fields",
        0.20000000298023224,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        15,
        "minecraft:mushroom_field_shore",
        0.0,
        0.02500000037252903,
    ),
    BiomeDefinition::new(16, "minecraft:beach", 0.0, 0.02500000037252903),
    BiomeDefinition::new(
        17,
        "minecraft:desert_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        18,
        "minecraft:wooded_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        19,
        "minecraft:taiga_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        20,
        "minecraft:mountain_edge",
        0.800000011920929,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        21,
        "minecraft:jungle",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        22,
        "minecraft:jungle_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        23,
        "minecraft:jungle_edge",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        24,
        "minecraft:deep_ocean",
        -1.7999999523162842,
        0.10000000149011612,
    ),
    BiomeDefinition::new(
        25,
        "minecraft:stone_shore",
        0.10000000149011612,
        0.800000011920929,
    ),
    BiomeDefinition::new(26, "minecraft:snowy_beach", 0.0, 0.02500000037252903),
    BiomeDefinition::new(
        27,
        "minecraft:birch_forest",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        28,
        "minecraft:birch_forest_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        29,
        "minecraft:dark_forest",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        30,
        "minecraft:snowy_taiga",
        0.20000000298023224,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        31,
        "minecraft:snowy_taiga_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        32,
        "minecraft:giant_tree_taiga",
        0.20000000298023224,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        33,
        "minecraft:giant_tree_taiga_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(34, "minecraft:wooded_mountains", 1.0, 0.5),
    BiomeDefinition::new(35, "minecraft:savanna", 0.125, 0.05000000074505806),
    BiomeDefinition::new(36, "minecraft:savanna_plateau", 1.5, 0.02500000037252903),
    BiomeDefinition::new(
        37,
        "minecraft:badlands",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        38,
        "minecraft:wooded_badlands_plateau",
        1.5,
        0.02500000037252903,
    ),
    BiomeDefinition::new(39, "minecraft:badlands_plateau", 1.5, 0.02500000037252903),
    BiomeDefinition::new(44, "minecraft:warm_ocean", -1.0, 0.10000000149011612),
    BiomeDefinition::new(45, "minecraft:lukewarm_ocean", -1.0, 0.10000000149011612),
    BiomeDefinition::new(46, "minecraft:cold_ocean", -1.0, 0.10000000149011612),
    BiomeDefinition::new(
        47,
        "minecraft:deep_warm_ocean",
        -1.7999999523162842,
        0.10000000149011612,
    ),
    BiomeDefinition::new(
        48,
        "minecraft:deep_lukewarm_ocean",
        -1.7999999523162842,
        0.10000000149011612,
    ),
    BiomeDefinition::new(
        49,
        "minecraft:deep_cold_ocean",
        -1.7999999523162842,
        0.10000000149011612,
    ),
    BiomeDefinition::new(
        50,
        "minecraft:deep_frozen_ocean",
        -1.7999999523162842,
        0.10000000149011612,
    ),
    BiomeDefinition::new(
        129,
        "minecraft:sunflower_plains",
        0.125,
        0.05000000074505806,
    ),
    BiomeDefinition::new(130, "minecraft:desert_lakes", 0.22499999403953552, 0.25),
    BiomeDefinition::new(131, "minecraft:gravelly_mountains", 1.0, 0.5),
    BiomeDefinition::new(
        132,
        "minecraft:flower_forest",
        0.10000000149011612,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        133,
        "minecraft:taiga_mountains",
        0.30000001192092896,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        134,
        "minecraft:swamp_hills",
        -0.10000000149011612,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        140,
        "minecraft:ice_spikes",
        0.42500001192092896,
        0.45000001788139343,
    ),
    BiomeDefinition::new(
        149,
        "minecraft:modified_jungle",
        0.20000000298023224,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        151,
        "minecraft:modified_jungle_edge",
        0.20000000298023224,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        155,
        "minecraft:tall_birch_forest",
        0.20000000298023224,
        0.4000000059604645,
    ),
    BiomeDefinition::new(156, "minecraft:tall_birch_hills", 0.550000011920929, 0.5),
    BiomeDefinition::new(
        157,
        "minecraft:dark_forest_hills",
        0.20000000298023224,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        158,
        "minecraft:snowy_taiga_mountains",
        0.30000001192092896,
        0.4000000059604645,
    ),
    BiomeDefinition::new(
        160,
        "minecraft:giant_spruce_taiga",
        0.20000000298023224,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        161,
        "minecraft:giant_spruce_taiga_hills",
        0.20000000298023224,
        0.20000000298023224,
    ),
    BiomeDefinition::new(162, "minecraft:modified_gravelly_mountains", 1.0, 0.5),
    BiomeDefinition::new(
        163,
        "minecraft:shattered_savanna",
        0.36250001192092896,
        1.225000023841858,
    ),
    BiomeDefinition::new(
        164,
        "minecraft:shattered_savanna_plateau",
        1.0499999523162842,
        1.2125000953674316,
    ),
    BiomeDefinition::new(
        165,
        "minecraft:eroded_badlands",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        166,
        "minecraft:modified_wooded_badlands_plateau",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        167,
        "minecraft:modified_badlands_plateau",
        0.44999998807907104,
        0.30000001192092896,
    ),
    BiomeDefinition::new(
        168,
        "minecraft:bamboo_jungle",
        0.10000000149011612,
        0.20000000298023224,
    ),
    BiomeDefinition::new(
        169,
        "minecraft:bamboo_jungle_hills",
        0.44999998807907104,
        0.30000001192092896,
    ),
];

pub fn possible_overworld_biomes() -> impl Iterator<Item = BiomeDefinition> {
    ALL_OVERWORLD_LAYERED_BIOMES
        .iter()
        .copied()
        .filter(|biome| biome.id != 168 && biome.id != 169)
}

pub fn get_layered_biome_by_id(id: i32) -> BiomeDefinition {
    find_layered_biome_by_id(id).unwrap_or_else(|| panic!("unknown layered biome id {id}"))
}

pub fn find_layered_biome_by_id(id: i32) -> Option<BiomeDefinition> {
    ALL_OVERWORLD_LAYERED_BIOMES
        .iter()
        .copied()
        .find(|biome| biome.id == id)
}

#[cfg(mclone_vanilla_reference)]
#[path = "biome_vanilla_reference.rs"]
mod vanilla_reference;

#[cfg(mclone_vanilla_reference)]
pub use vanilla_reference::{
    ChunkBiomeContainer, OverworldBiomeSource, is_player_spawn_friendly_biome,
};
