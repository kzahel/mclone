use std::sync::OnceLock;

use mclone_core::chunk_min_block_coord;

use crate::biome::get_layered_biome_by_id;
use crate::block::{
    AIR, ANDESITE, CLAY, COARSE_DIRT, COBBLESTONE, DANDELION, DIRT, FERN, GRASS, GRASS_BLOCK,
    GRAVEL, LARGE_FERN_LOWER, LILY_PAD, MOSSY_COBBLESTONE, POPPY, RawBlockId, SAND, STONE,
    SUGAR_CANE, SWEET_BERRY_BUSH, TALL_GRASS_LOWER, is_water,
};
use crate::feature::{
    ConfiguredFeature, DecorationStep, FeatureRegion, FeatureWorld, PlacedFeature,
    RandomPatchConfiguration, RandomPatchStateProvider, WeightedBlockState,
    apply_feature_table_to_region_with_index_offset_timed, flower_patch, grass_patch,
};
use crate::levelgen::profile::PLAINS_BIOME_ID;
use crate::noise::SeedDomain;
use crate::placement::{BlockPos, ConfiguredDecorator, HeightmapType};

use super::biomes::{
    MCLONE_OVERWORLD_FOREST_BIOME_ID, MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
    MCLONE_OVERWORLD_SNOWY_MOUNTAINS_BIOME_ID, MCLONE_OVERWORLD_TAIGA_BIOME_ID,
    McloneOverworldSteppeBand, mclone_overworld_biome_id_for_sample, mclone_overworld_steppe_band,
};
use super::fields::{McloneOverworldSampler, McloneOverworldSamplingTopology};

pub const MCLONE_OVERWORLD_DECORATION_REVISION: &str = "mclone-overworld-v1-decoration-17";

const WILDFLOWER_STATES: [WeightedBlockState; 2] = [
    WeightedBlockState::new(DANDELION, 2),
    WeightedBlockState::new(POPPY, 1),
];

const MCLONE_OVERWORLD_DECORATION_DOMAIN: SeedDomain = SeedDomain::new(0x6d63_6f76_6465_6331);
const MCLONE_OVERWORLD_RIVER_ROCK_DOMAIN: SeedDomain = SeedDomain::new(0x6d63_6f76_726f_636b);
const MCLONE_OVERWORLD_WETLAND_COVER_DOMAIN: SeedDomain = SeedDomain::new(0x6d63_6f76_7765_7463);
const RIVER_ROCK_WATER_SITE_LIMIT: usize = 12;
const WETLAND_COVER_WATER_SITE_LIMIT: usize = 16;
const WETLAND_COVER_MAX_LILY_PADS: usize = 3;
const WETLAND_COVER_MAX_REED_CLUMPS: usize = 3;
const RIVER_ROCK_BANK_OFFSETS: [(i32, i32); 16] = [
    (4, 0),
    (-4, 0),
    (0, 4),
    (0, -4),
    (5, 2),
    (5, -2),
    (-5, 2),
    (-5, -2),
    (2, 5),
    (2, -5),
    (-2, 5),
    (-2, -5),
    (6, 3),
    (6, -3),
    (-6, 3),
    (-6, -3),
];

enum ShoreChoice {
    FirstWaterSite = 1,
    LilyPad = 2,
    ReedClump = 3,
    FirstReedBank = 4,
    TallReed = 5,
    RockPresent = 6,
    FirstRockBank = 7,
    RockMaterial = 8,
    RockOrientation = 9,
    RockCrown = 10,
}

impl ShoreChoice {
    fn pick(self, chunk_seed: i64, x: i32, z: i32, count: usize) -> usize {
        let hash = SeedDomain::new(self as u64).hash_coordinates(chunk_seed, x.into(), z.into());
        (hash % count as u64) as usize
    }
}

fn shore_chunk_seed(seed: i64, domain: SeedDomain, region: &FeatureRegion) -> i64 {
    // Periodic generation may evaluate a lifted copy of the canonical chunk.
    domain.hash_coordinates(
        seed,
        region.decoration_chunk_x().into(),
        region.decoration_chunk_z().into(),
    ) as i64
}

pub(super) fn decorate_mclone_overworld_center(seed: i64, region: &mut FeatureRegion) {
    decorate_mclone_overworld_center_with_topology(
        seed,
        McloneOverworldSamplingTopology::Unbounded,
        region,
    );
}

pub(super) fn decorate_mclone_overworld_center_with_topology(
    seed: i64,
    topology: McloneOverworldSamplingTopology,
    region: &mut FeatureRegion,
) {
    let min_x = chunk_min_block_coord(region.decoration_chunk_x());
    let min_z = chunk_min_block_coord(region.decoration_chunk_z());
    let sampler = McloneOverworldSampler::new_with_topology(seed, topology);
    let landform = sampler.sample_landform(min_x + 8, min_z + 8);
    place_wetland_cover(seed, region, sampler);
    place_sparse_watercourse_rock(seed, region, sampler);
    let biome_id = mclone_overworld_biome_id_for_sample(landform);
    let features = feature_table(
        biome_id,
        mclone_overworld_steppe_band(landform.terrain.climate),
    );
    if features.is_empty() {
        return;
    }
    let preserved_tree_index = i32::from(matches!(
        biome_id,
        PLAINS_BIOME_ID
            | MCLONE_OVERWORLD_FOREST_BIOME_ID
            | MCLONE_OVERWORLD_TAIGA_BIOME_ID
            | MCLONE_OVERWORLD_SAVANNA_BIOME_ID
    ));
    apply_feature_table_to_region_with_index_offset_timed(
        MCLONE_OVERWORLD_DECORATION_DOMAIN.derive(seed),
        get_layered_biome_by_id(biome_id),
        features,
        region,
        preserved_tree_index,
    );
}

fn place_wetland_cover(seed: i64, region: &mut FeatureRegion, sampler: McloneOverworldSampler) {
    let chunk_seed = shore_chunk_seed(seed, MCLONE_OVERWORLD_WETLAND_COVER_DOMAIN, region);
    let work_min_x = chunk_min_block_coord(region.center_chunk_x());
    let work_min_z = chunk_min_block_coord(region.center_chunk_z());
    let mut water_sites = Vec::new();
    for local_z in (1..16).step_by(2) {
        for local_x in (1..16).step_by(2) {
            let x = work_min_x + local_x;
            let z = work_min_z + local_z;
            let Some(ocean_floor_y) = region.height_at(HeightmapType::OceanFloorWg, x, z) else {
                continue;
            };
            let Some(world_surface_y) = region.height_at(HeightmapType::WorldSurfaceWg, x, z)
            else {
                continue;
            };
            if world_surface_y <= ocean_floor_y
                || !region
                    .block_at_world(BlockPos::new(x, world_surface_y - 1, z))
                    .is_some_and(is_water)
            {
                continue;
            }
            let terrain = sampler.sample(x, z);
            if terrain.continentalness > 0.0 && terrain.watercourse.wetland_influence > 0.25 {
                water_sites.push((x, world_surface_y, z));
            }
        }
    }
    if water_sites.is_empty() {
        return;
    }

    let site_start = ShoreChoice::FirstWaterSite.pick(chunk_seed, 0, 0, water_sites.len());
    let mut lily_pads = 0;
    let mut reed_clumps = 0;
    for site_offset in 0..water_sites.len().min(WETLAND_COVER_WATER_SITE_LIMIT) {
        let (water_x, water_surface_y, water_z) =
            water_sites[(site_start + site_offset) % water_sites.len()];
        let site_x = water_x - work_min_x;
        let site_z = water_z - work_min_z;
        if lily_pads < WETLAND_COVER_MAX_LILY_PADS
            && ShoreChoice::LilyPad.pick(chunk_seed, site_x, site_z, 3) == 0
        {
            let lily_pos = BlockPos::new(water_x, water_surface_y, water_z);
            if region.block_at_world(lily_pos) == Some(AIR)
                && region.set_block_world(lily_pos, LILY_PAD)
            {
                lily_pads += 1;
            }
        }
        if reed_clumps >= WETLAND_COVER_MAX_REED_CLUMPS
            || ShoreChoice::ReedClump.pick(chunk_seed, site_x, site_z, 2) != 0
        {
            continue;
        }
        let offset_start =
            ShoreChoice::FirstReedBank.pick(chunk_seed, site_x, site_z, WETLAND_REED_OFFSETS.len());
        for offset in 0..WETLAND_REED_OFFSETS.len() {
            let (dx, dz) =
                WETLAND_REED_OFFSETS[(offset_start + offset) % WETLAND_REED_OFFSETS.len()];
            let x = water_x + dx;
            let z = water_z + dz;
            let Some(ground_y) = region.height_at(HeightmapType::OceanFloorWg, x, z) else {
                continue;
            };
            let Some(world_surface_y) = region.height_at(HeightmapType::WorldSurfaceWg, x, z)
            else {
                continue;
            };
            if ground_y != world_surface_y || (ground_y - water_surface_y).abs() > 2 {
                continue;
            }
            let support_pos = BlockPos::new(x, ground_y - 1, z);
            if !region.block_at_world(support_pos).is_some_and(|block| {
                matches!(block, GRASS_BLOCK | DIRT | COARSE_DIRT | SAND | CLAY)
            }) || !support_has_adjacent_water(region, support_pos)
            {
                continue;
            }
            let reed_pos = BlockPos::new(x, ground_y, z);
            if region.block_at_world(reed_pos) != Some(AIR)
                || !region.set_block_world(reed_pos, SUGAR_CANE)
            {
                continue;
            }
            if ShoreChoice::TallReed.pick(chunk_seed, x - work_min_x, z - work_min_z, 2) == 0 {
                let upper = BlockPos::new(reed_pos.x, reed_pos.y + 1, reed_pos.z);
                if region.block_at_world(upper) == Some(AIR) {
                    region.set_block_world(upper, SUGAR_CANE);
                }
            }
            reed_clumps += 1;
            break;
        }
    }
}

const WETLAND_REED_OFFSETS: [(i32, i32); 12] = [
    (1, 0),
    (-1, 0),
    (0, 1),
    (0, -1),
    (1, 1),
    (1, -1),
    (-1, 1),
    (-1, -1),
    (2, 0),
    (-2, 0),
    (0, 2),
    (0, -2),
];

fn support_has_adjacent_water(region: &mut FeatureRegion, support: BlockPos) -> bool {
    [(1, 0), (-1, 0), (0, 1), (0, -1)]
        .into_iter()
        .any(|(dx, dz)| {
            (-2..=0).any(|dy| {
                region
                    .block_at_world(BlockPos::new(
                        support.x + dx,
                        support.y + dy,
                        support.z + dz,
                    ))
                    .is_some_and(is_water)
            })
        })
}

fn place_sparse_watercourse_rock(
    seed: i64,
    region: &mut FeatureRegion,
    sampler: McloneOverworldSampler,
) {
    let chunk_seed = shore_chunk_seed(seed, MCLONE_OVERWORLD_RIVER_ROCK_DOMAIN, region);
    if ShoreChoice::RockPresent.pick(chunk_seed, 0, 0, 2) != 0 {
        return;
    }
    let work_min_x = chunk_min_block_coord(region.center_chunk_x());
    let work_min_z = chunk_min_block_coord(region.center_chunk_z());
    let mut water_sites = Vec::new();
    for local_z in (1..16).step_by(2) {
        for local_x in (1..16).step_by(2) {
            let x = work_min_x + local_x;
            let z = work_min_z + local_z;
            let Some(ocean_floor_y) = region.height_at(HeightmapType::OceanFloorWg, x, z) else {
                continue;
            };
            let Some(world_surface_y) = region.height_at(HeightmapType::WorldSurfaceWg, x, z)
            else {
                continue;
            };
            if world_surface_y > ocean_floor_y
                && region
                    .block_at_world(BlockPos::new(x, world_surface_y - 1, z))
                    .is_some_and(is_water)
            {
                water_sites.push((x, world_surface_y, z));
            }
        }
    }
    if water_sites.is_empty() {
        return;
    }
    let water_start = ShoreChoice::FirstWaterSite.pick(chunk_seed, 0, 0, water_sites.len());
    for water_offset in 0..water_sites.len().min(RIVER_ROCK_WATER_SITE_LIMIT) {
        let (water_x, water_surface_y, water_z) =
            water_sites[(water_start + water_offset) % water_sites.len()];
        let offset_start = ShoreChoice::FirstRockBank.pick(
            chunk_seed,
            water_x - work_min_x,
            water_z - work_min_z,
            RIVER_ROCK_BANK_OFFSETS.len(),
        );
        for bank_offset in 0..RIVER_ROCK_BANK_OFFSETS.len() {
            let (dx, dz) = RIVER_ROCK_BANK_OFFSETS
                [(offset_start + bank_offset) % RIVER_ROCK_BANK_OFFSETS.len()];
            let x = water_x + dx;
            let z = water_z + dz;
            let Some(ground_y) = rock_bank_height(region, x, z) else {
                continue;
            };
            if (ground_y - water_surface_y).abs() > 4 {
                continue;
            }
            let terrain = sampler.sample(x, z);
            if terrain.continentalness <= 0.0 {
                continue;
            }
            let site_x = x - work_min_x;
            let site_z = z - work_min_z;
            let material = ShoreChoice::RockMaterial.pick(chunk_seed, site_x, site_z, 8);
            let state = if terrain.climate.moisture >= 0.18 && material < 4 {
                MOSSY_COBBLESTONE
            } else if material % 4 == 0 {
                ANDESITE
            } else {
                COBBLESTONE
            };
            if place_watercourse_rock(
                region,
                BlockPos::new(x, ground_y, z),
                state,
                ShoreChoice::RockOrientation.pick(chunk_seed, site_x, site_z, 4),
                ShoreChoice::RockCrown.pick(chunk_seed, site_x, site_z, 2) == 0,
            ) {
                return;
            }
        }
    }
}

fn rock_bank_height(region: &mut FeatureRegion, x: i32, z: i32) -> Option<i32> {
    let ground_y = region.height_at(HeightmapType::OceanFloorWg, x, z)?;
    if region.height_at(HeightmapType::WorldSurfaceWg, x, z)? != ground_y
        || region.block_at_world(BlockPos::new(x, ground_y, z))? != AIR
        || !matches!(
            region.block_at_world(BlockPos::new(x, ground_y - 1, z))?,
            GRASS_BLOCK | DIRT | COARSE_DIRT | STONE | ANDESITE | SAND | GRAVEL
        )
    {
        return None;
    }
    Some(ground_y)
}

fn place_watercourse_rock(
    region: &mut FeatureRegion,
    origin: BlockPos,
    state: RawBlockId,
    orientation: usize,
    raised_crown: bool,
) -> bool {
    if !region.set_block_world(origin, state) {
        return false;
    }

    region.set_block_world(BlockPos::new(origin.x, origin.y - 1, origin.z), state);
    if raised_crown {
        let crown = BlockPos::new(origin.x, origin.y + 1, origin.z);
        if region.block_at_world(crown) == Some(AIR) {
            region.set_block_world(crown, state);
        }
    }

    // The footprint follows the adjacent dry ground and tapers off on slopes.
    for (along, across) in [(-1, 0), (1, 0), (0, 1), (1, 1)] {
        let (dx, dz) = match orientation {
            0 => (along, across),
            1 => (-across, along),
            2 => (-along, -across),
            _ => (across, -along),
        };
        let x = origin.x + dx;
        let z = origin.z + dz;
        if let Some(y) = rock_bank_height(region, x, z)
            && (origin.y - 1..=origin.y).contains(&y)
        {
            region.set_block_world(BlockPos::new(x, y, z), state);
        }
    }
    true
}

fn feature_table(
    biome_id: i32,
    steppe_band: McloneOverworldSteppeBand,
) -> &'static [PlacedFeature] {
    match biome_id {
        PLAINS_BIOME_ID => open_lowland_features(),
        MCLONE_OVERWORLD_FOREST_BIOME_ID => wooded_upland_features(),
        MCLONE_OVERWORLD_TAIGA_BIOME_ID => cool_wet_conifer_features(),
        MCLONE_OVERWORLD_SAVANNA_BIOME_ID => match steppe_band {
            McloneOverworldSteppeBand::Core => warm_dry_steppe_core_features(),
            McloneOverworldSteppeBand::Shoulder => warm_dry_steppe_shoulder_features(),
            McloneOverworldSteppeBand::Outside => &[],
        },
        MCLONE_OVERWORLD_SNOWY_MOUNTAINS_BIOME_ID => &[],
        _ => &[],
    }
}

fn open_lowland_features() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                grass_patch(GRASS, 4),
                occasional_flower_patch(DANDELION, 3),
                occasional_flower_patch(POPPY, 5),
                coherent_wildflower_patch(7),
            ]
        })
        .as_slice()
}

fn wooded_upland_features() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                grass_patch(GRASS, 2),
                occasional_flower_patch(DANDELION, 4),
                occasional_flower_patch(POPPY, 6),
                coherent_wildflower_patch(9),
            ]
        })
        .as_slice()
}

fn cool_wet_conifer_features() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                grass_patch(FERN, 3),
                grass_patch(GRASS, 1),
                rare_large_fern_patch(),
                rare_berry_patch(),
            ]
        })
        .as_slice()
}

fn warm_dry_steppe_core_features() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                tall_grass_patch(2),
                grass_patch(GRASS, 5),
                occasional_flower_patch(DANDELION, 5),
                occasional_flower_patch(POPPY, 8),
            ]
        })
        .as_slice()
}

fn warm_dry_steppe_shoulder_features() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                tall_grass_patch(1),
                grass_patch(GRASS, 5),
                occasional_flower_patch(DANDELION, 6),
                occasional_flower_patch(POPPY, 9),
            ]
        })
        .as_slice()
}

fn tall_grass_patch(count: i32) -> PlacedFeature {
    PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::random_patch(RandomPatchConfiguration {
            state: TALL_GRASS_LOWER,
            weighted_states: &[],
            state_provider: RandomPatchStateProvider::Simple,
            tries: 48,
            xspread: 7,
            yspread: 3,
            zspread: 7,
            project: false,
            can_replace: false,
            double_plant: true,
            column_height: None,
            need_water: false,
            place_on: &[GRASS_BLOCK, DIRT],
        }),
        vec![
            ConfiguredDecorator::count(count),
            ConfiguredDecorator::square(),
            ConfiguredDecorator::heightmap(HeightmapType::MotionBlocking),
            ConfiguredDecorator::spread_32_above(),
        ],
    )
}

fn rare_large_fern_patch() -> PlacedFeature {
    PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::random_patch(RandomPatchConfiguration {
            state: LARGE_FERN_LOWER,
            weighted_states: &[],
            state_provider: RandomPatchStateProvider::Simple,
            tries: 32,
            xspread: 7,
            yspread: 3,
            zspread: 7,
            project: false,
            can_replace: false,
            double_plant: true,
            column_height: None,
            need_water: false,
            place_on: &[GRASS_BLOCK, DIRT],
        }),
        vec![
            ConfiguredDecorator::chance(3),
            ConfiguredDecorator::square(),
            ConfiguredDecorator::heightmap(HeightmapType::MotionBlocking),
            ConfiguredDecorator::spread_32_above(),
        ],
    )
}

fn rare_berry_patch() -> PlacedFeature {
    PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::random_patch(RandomPatchConfiguration {
            state: SWEET_BERRY_BUSH,
            weighted_states: &[],
            state_provider: RandomPatchStateProvider::Simple,
            tries: 64,
            xspread: 7,
            yspread: 3,
            zspread: 7,
            project: false,
            can_replace: false,
            double_plant: false,
            column_height: None,
            need_water: false,
            place_on: &[GRASS_BLOCK],
        }),
        vec![
            ConfiguredDecorator::square(),
            ConfiguredDecorator::heightmap_spread_double(HeightmapType::MotionBlocking),
        ],
    )
}

fn occasional_flower_patch(block_id: RawBlockId, rarity: i32) -> PlacedFeature {
    let mut patch = flower_patch(block_id, 1);
    patch
        .decorators
        .insert(0, ConfiguredDecorator::chance(rarity));
    patch
}

fn coherent_wildflower_patch(rarity: i32) -> PlacedFeature {
    let mut patch = PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::random_patch(RandomPatchConfiguration {
            state: DANDELION,
            weighted_states: &WILDFLOWER_STATES,
            state_provider: RandomPatchStateProvider::Weighted,
            tries: 42,
            xspread: 4,
            yspread: 2,
            zspread: 4,
            project: true,
            can_replace: false,
            double_plant: false,
            column_height: None,
            need_water: false,
            place_on: &[GRASS_BLOCK],
        }),
        vec![
            ConfiguredDecorator::square(),
            ConfiguredDecorator::heightmap_spread_double(HeightmapType::MotionBlocking),
        ],
    );
    patch
        .decorators
        .insert(0, ConfiguredDecorator::chance(rarity));
    patch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::levelgen::profile::{BEACH_BIOME_ID, OCEAN_BIOME_ID};

    #[test]
    fn mclone_tables_own_temperate_conifer_and_steppe_language() {
        assert_eq!(
            feature_table(PLAINS_BIOME_ID, McloneOverworldSteppeBand::Outside).len(),
            4
        );
        assert_eq!(
            feature_table(
                MCLONE_OVERWORLD_FOREST_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            )
            .len(),
            4
        );
        assert_eq!(
            feature_table(
                MCLONE_OVERWORLD_TAIGA_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            )
            .len(),
            4
        );
        assert_eq!(
            feature_table(
                MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
                McloneOverworldSteppeBand::Core,
            )
            .len(),
            4
        );
        assert_eq!(
            feature_table(
                MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
                McloneOverworldSteppeBand::Shoulder,
            )
            .len(),
            4
        );
        assert!(
            feature_table(
                MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            )
            .is_empty()
        );
        assert!(
            feature_table(
                MCLONE_OVERWORLD_SNOWY_MOUNTAINS_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            )
            .is_empty()
        );
        assert!(feature_table(OCEAN_BIOME_ID, McloneOverworldSteppeBand::Outside).is_empty());
        assert!(feature_table(BEACH_BIOME_ID, McloneOverworldSteppeBand::Outside).is_empty());
        for features in [
            feature_table(PLAINS_BIOME_ID, McloneOverworldSteppeBand::Outside),
            feature_table(
                MCLONE_OVERWORLD_FOREST_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            ),
            feature_table(
                MCLONE_OVERWORLD_TAIGA_BIOME_ID,
                McloneOverworldSteppeBand::Outside,
            ),
            feature_table(
                MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
                McloneOverworldSteppeBand::Core,
            ),
            feature_table(
                MCLONE_OVERWORLD_SAVANNA_BIOME_ID,
                McloneOverworldSteppeBand::Shoulder,
            ),
        ] {
            assert!(features.iter().all(|feature| {
                !matches!(
                    &feature.feature,
                    ConfiguredFeature::BasicTree(_)
                        | ConfiguredFeature::Tree(_)
                        | ConfiguredFeature::RandomSelector(_)
                )
            }));
        }
    }
}
