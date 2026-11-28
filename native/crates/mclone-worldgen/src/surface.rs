use crate::biome::BiomeDefinition;
use crate::block::{
    COARSE_DIRT, DIRT, GRASS_BLOCK, GRAVEL, MYCELIUM, PODZOL, RED_SAND, RawBlockId, SAND,
    SNOW_BLOCK, STONE, WHITE_TERRACOTTA,
};
use crate::noise::PerlinSimplexNoise;
use crate::prng::WorldgenRandom;
use std::sync::OnceLock;

#[cfg(mclone_vanilla_reference)]
#[path = "surface_vanilla_reference.rs"]
mod vanilla_reference;
#[cfg(mclone_vanilla_reference)]
pub use vanilla_reference::apply_overworld_surface;

const BIOME_INFO_NOISE_OCTAVES: [i32; 1] = [0];
const TEMPERATURE_NOISE_OCTAVES: [i32; 1] = [0];
const FROZEN_TEMPERATURE_NOISE_OCTAVES: [i32; 3] = [-2, -1, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceBuilderConfiguration {
    top_material: RawBlockId,
    under_material: RawBlockId,
    underwater_material: RawBlockId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SurfaceBuilderKind {
    Default,
    Mountain,
    GravellyMountain,
    Swamp,
    GiantTreeTaiga,
    ShatteredSavanna,
    Badlands,
    WoodedBadlands,
    ErodedBadlands,
    FrozenOcean,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SurfaceBiomeDefinition {
    builder: SurfaceBuilderKind,
    config: SurfaceBuilderConfiguration,
}

const CONFIG_GRASS: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: GRASS_BLOCK,
    under_material: DIRT,
    underwater_material: GRAVEL,
};
const CONFIG_STONE: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: STONE,
    under_material: STONE,
    underwater_material: GRAVEL,
};
const CONFIG_GRAVEL: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: GRAVEL,
    under_material: GRAVEL,
    underwater_material: GRAVEL,
};
const CONFIG_DESERT: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: SAND,
    under_material: SAND,
    underwater_material: GRAVEL,
};
const CONFIG_OCEAN_SAND: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: GRASS_BLOCK,
    under_material: DIRT,
    underwater_material: SAND,
};
const CONFIG_FULL_SAND: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: SAND,
    under_material: SAND,
    underwater_material: SAND,
};
const CONFIG_BADLANDS: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: RED_SAND,
    under_material: WHITE_TERRACOTTA,
    underwater_material: GRAVEL,
};
const CONFIG_COARSE_DIRT: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: COARSE_DIRT,
    under_material: DIRT,
    underwater_material: GRAVEL,
};
const CONFIG_PODZOL: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: PODZOL,
    under_material: DIRT,
    underwater_material: GRAVEL,
};
const CONFIG_MYCELIUM: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: MYCELIUM,
    under_material: DIRT,
    underwater_material: GRAVEL,
};
const CONFIG_ICE_SPIKES: SurfaceBuilderConfiguration = SurfaceBuilderConfiguration {
    top_material: SNOW_BLOCK,
    under_material: DIRT,
    underwater_material: GRAVEL,
};

pub fn overworld_surface_top_material(biome: BiomeDefinition) -> RawBlockId {
    resolve_surface_biome_definition(biome).config.top_material
}

pub fn overworld_inferred_surface_top_material(
    biome: BiomeDefinition,
    noise: f64,
    surface_top_y: i32,
    sea_level: i32,
) -> RawBlockId {
    let definition = resolve_surface_biome_definition(biome);
    let config = match definition.builder {
        SurfaceBuilderKind::Mountain => {
            if noise > 1.0 {
                CONFIG_STONE
            } else {
                CONFIG_GRASS
            }
        }
        SurfaceBuilderKind::GravellyMountain => {
            if noise < -1.0 || noise > 2.0 {
                CONFIG_GRAVEL
            } else if noise > 1.0 {
                CONFIG_STONE
            } else {
                CONFIG_GRASS
            }
        }
        SurfaceBuilderKind::GiantTreeTaiga => {
            if noise > 1.75 {
                CONFIG_COARSE_DIRT
            } else if noise > -0.95 {
                CONFIG_PODZOL
            } else {
                CONFIG_GRASS
            }
        }
        SurfaceBuilderKind::ShatteredSavanna => {
            if noise > 1.75 {
                CONFIG_STONE
            } else if noise > -0.5 {
                CONFIG_COARSE_DIRT
            } else {
                CONFIG_GRASS
            }
        }
        _ => definition.config,
    };

    if surface_top_y >= sea_level - 1 {
        config.top_material
    } else if surface_top_y >= sea_level - 4 {
        config.under_material
    } else {
        config.underwater_material
    }
}

fn resolve_surface_biome_definition(biome: BiomeDefinition) -> SurfaceBiomeDefinition {
    match biome.key() {
        "minecraft:mountains" | "minecraft:mountain_edge" | "minecraft:wooded_mountains" => {
            SurfaceBiomeDefinition {
                builder: SurfaceBuilderKind::Mountain,
                config: CONFIG_GRASS,
            }
        }
        "minecraft:gravelly_mountains" | "minecraft:modified_gravelly_mountains" => {
            SurfaceBiomeDefinition {
                builder: SurfaceBuilderKind::GravellyMountain,
                config: CONFIG_GRASS,
            }
        }
        "minecraft:desert"
        | "minecraft:desert_hills"
        | "minecraft:desert_lakes"
        | "minecraft:beach"
        | "minecraft:snowy_beach" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_DESERT,
        },
        "minecraft:ocean"
        | "minecraft:deep_ocean"
        | "minecraft:cold_ocean"
        | "minecraft:deep_cold_ocean" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_GRASS,
        },
        "minecraft:lukewarm_ocean" | "minecraft:deep_lukewarm_ocean" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_OCEAN_SAND,
        },
        "minecraft:warm_ocean" | "minecraft:deep_warm_ocean" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_FULL_SAND,
        },
        "minecraft:swamp" | "minecraft:swamp_hills" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Swamp,
            config: CONFIG_GRASS,
        },
        "minecraft:frozen_ocean" | "minecraft:deep_frozen_ocean" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::FrozenOcean,
            config: CONFIG_GRASS,
        },
        "minecraft:badlands"
        | "minecraft:badlands_plateau"
        | "minecraft:modified_badlands_plateau" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Badlands,
            config: CONFIG_BADLANDS,
        },
        "minecraft:wooded_badlands_plateau" | "minecraft:modified_wooded_badlands_plateau" => {
            SurfaceBiomeDefinition {
                builder: SurfaceBuilderKind::WoodedBadlands,
                config: CONFIG_BADLANDS,
            }
        }
        "minecraft:eroded_badlands" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::ErodedBadlands,
            config: CONFIG_BADLANDS,
        },
        "minecraft:giant_tree_taiga"
        | "minecraft:giant_tree_taiga_hills"
        | "minecraft:giant_spruce_taiga"
        | "minecraft:giant_spruce_taiga_hills" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::GiantTreeTaiga,
            config: CONFIG_GRASS,
        },
        "minecraft:shattered_savanna" | "minecraft:shattered_savanna_plateau" => {
            SurfaceBiomeDefinition {
                builder: SurfaceBuilderKind::ShatteredSavanna,
                config: CONFIG_GRASS,
            }
        }
        "minecraft:mushroom_fields" | "minecraft:mushroom_field_shore" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_MYCELIUM,
        },
        "minecraft:ice_spikes" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_ICE_SPIKES,
        },
        "minecraft:stone_shore" => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_STONE,
        },
        _ => SurfaceBiomeDefinition {
            builder: SurfaceBuilderKind::Default,
            config: CONFIG_GRASS,
        },
    }
}

pub(crate) fn biome_temperature(biome: BiomeDefinition, x: i32, y: i32, z: i32) -> f32 {
    let mut temperature = biome_base_temperature(biome);
    if matches!(
        biome.key(),
        "minecraft:frozen_ocean" | "minecraft:deep_frozen_ocean"
    ) {
        temperature = frozen_temperature_modifier(temperature, x, z);
    }

    if y > 64 {
        let noise = temperature_noise().get_value(x as f64 / 8.0, z as f64 / 8.0, false) * 4.0;
        temperature -= ((noise as f32 + y as f32) - 64.0) * 0.05 / 30.0;
    }

    temperature
}

fn biome_base_temperature(biome: BiomeDefinition) -> f32 {
    match biome.key() {
        "minecraft:desert"
        | "minecraft:desert_hills"
        | "minecraft:desert_lakes"
        | "minecraft:badlands"
        | "minecraft:badlands_plateau"
        | "minecraft:wooded_badlands_plateau"
        | "minecraft:eroded_badlands"
        | "minecraft:modified_wooded_badlands_plateau"
        | "minecraft:modified_badlands_plateau" => 2.0,
        "minecraft:frozen_ocean"
        | "minecraft:frozen_river"
        | "minecraft:snowy_tundra"
        | "minecraft:snowy_mountains"
        | "minecraft:ice_spikes" => 0.0,
        "minecraft:snowy_beach" => 0.05,
        "minecraft:snowy_taiga"
        | "minecraft:snowy_taiga_hills"
        | "minecraft:snowy_taiga_mountains" => -0.5,
        "minecraft:mountains" | "minecraft:mountain_edge" | "minecraft:wooded_mountains" => 0.2,
        "minecraft:taiga" | "minecraft:taiga_hills" | "minecraft:taiga_mountains" => 0.25,
        "minecraft:deep_frozen_ocean" => 0.5,
        _ => 0.5,
    }
}

fn frozen_temperature_modifier(base_temperature: f32, x: i32, z: i32) -> f32 {
    let frozen_noise =
        frozen_temperature_noise().get_value(x as f64 * 0.05, z as f64 * 0.05, false) * 7.0;
    let biome_noise = biome_info_noise().get_value(x as f64 * 0.2, z as f64 * 0.2, false);
    if frozen_noise + biome_noise < 0.3 {
        let detail_noise = biome_info_noise().get_value(x as f64 * 0.09, z as f64 * 0.09, false);
        if detail_noise < 0.8 {
            return 0.2;
        }
    }

    base_temperature
}

fn biome_info_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut random = WorldgenRandom::new(2345);
        PerlinSimplexNoise::from_octaves(&mut random, &BIOME_INFO_NOISE_OCTAVES)
    })
}

fn temperature_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut random = WorldgenRandom::new(1234);
        PerlinSimplexNoise::from_octaves(&mut random, &TEMPERATURE_NOISE_OCTAVES)
    })
}

fn frozen_temperature_noise() -> &'static PerlinSimplexNoise {
    static NOISE: OnceLock<PerlinSimplexNoise> = OnceLock::new();
    NOISE.get_or_init(|| {
        let mut random = WorldgenRandom::new(3456);
        PerlinSimplexNoise::from_octaves(&mut random, &FROZEN_TEMPERATURE_NOISE_OCTAVES)
    })
}
