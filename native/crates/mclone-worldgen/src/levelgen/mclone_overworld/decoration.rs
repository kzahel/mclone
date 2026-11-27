use mclone_core::{CHUNK_WIDTH, chunk_min_block_coord};

use crate::block::{
    AIR, ANDESITE, CLAY, COARSE_DIRT, COBBLESTONE, DANDELION, DIRT, FERN, GRASS, GRASS_BLOCK,
    GRAVEL, LARGE_FERN_LOWER, LARGE_FERN_UPPER, LILY_PAD, MOSSY_COBBLESTONE, PODZOL, POPPY,
    RawBlockId, SAND, STONE, SUGAR_CANE, SWEET_BERRY_BUSH, TALL_GRASS_LOWER, TALL_GRASS_UPPER,
    is_water,
};
use crate::feature::{FeatureRegion, FeatureWorld};
use crate::noise::SeedDomain;
use crate::placement::{BlockPos, HeightmapType};

use super::biomes::{
    McloneOverworldBiomeRecipe, McloneOverworldSteppeBand, mclone_overworld_biome_recipe,
    mclone_overworld_steppe_band,
};
use super::fields::{
    McloneOverworldLandformSample, McloneOverworldSampler, McloneOverworldSamplingTopology,
};

pub const MCLONE_OVERWORLD_DECORATION_REVISION: &str = "mclone-overworld-v1-decoration-18";

const MCLONE_OVERWORLD_GROUND_COVER_DOMAIN: SeedDomain = SeedDomain::new(0x6d63_6f76_6772_6e64);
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

enum DecorationChoice {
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
    TurfX = 11,
    TurfZ = 12,
    TurfPresence = 13,
    TurfKind = 14,
    TurfNeighbor = 15,
    FlowerPocket = 16,
    FlowerCenterX = 17,
    FlowerCenterZ = 18,
    FlowerDensity = 19,
    FlowerKind = 20,
}

impl DecorationChoice {
    fn pick(self, chunk_seed: i64, x: i32, z: i32, count: usize) -> usize {
        let hash = SeedDomain::new(self as u64).hash_coordinates(chunk_seed, x.into(), z.into());
        (hash % count as u64) as usize
    }
}

fn decoration_chunk_seed(seed: i64, domain: SeedDomain, region: &FeatureRegion) -> i64 {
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
    place_ground_cover(seed, region, landform);
}

fn place_wetland_cover(seed: i64, region: &mut FeatureRegion, sampler: McloneOverworldSampler) {
    let chunk_seed = decoration_chunk_seed(seed, MCLONE_OVERWORLD_WETLAND_COVER_DOMAIN, region);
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

    let site_start = DecorationChoice::FirstWaterSite.pick(chunk_seed, 0, 0, water_sites.len());
    let mut lily_pads = 0;
    let mut reed_clumps = 0;
    for site_offset in 0..water_sites.len().min(WETLAND_COVER_WATER_SITE_LIMIT) {
        let (water_x, water_surface_y, water_z) =
            water_sites[(site_start + site_offset) % water_sites.len()];
        let site_x = water_x - work_min_x;
        let site_z = water_z - work_min_z;
        if lily_pads < WETLAND_COVER_MAX_LILY_PADS
            && DecorationChoice::LilyPad.pick(chunk_seed, site_x, site_z, 3) == 0
        {
            let lily_pos = BlockPos::new(water_x, water_surface_y, water_z);
            if region.block_at_world(lily_pos) == Some(AIR)
                && region.set_block_world(lily_pos, LILY_PAD)
            {
                lily_pads += 1;
            }
        }
        if reed_clumps >= WETLAND_COVER_MAX_REED_CLUMPS
            || DecorationChoice::ReedClump.pick(chunk_seed, site_x, site_z, 2) != 0
        {
            continue;
        }
        let offset_start = DecorationChoice::FirstReedBank.pick(
            chunk_seed,
            site_x,
            site_z,
            WETLAND_REED_OFFSETS.len(),
        );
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
            if DecorationChoice::TallReed.pick(chunk_seed, x - work_min_x, z - work_min_z, 2) == 0 {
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
    let chunk_seed = decoration_chunk_seed(seed, MCLONE_OVERWORLD_RIVER_ROCK_DOMAIN, region);
    if DecorationChoice::RockPresent.pick(chunk_seed, 0, 0, 2) != 0 {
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
    let water_start = DecorationChoice::FirstWaterSite.pick(chunk_seed, 0, 0, water_sites.len());
    for water_offset in 0..water_sites.len().min(RIVER_ROCK_WATER_SITE_LIMIT) {
        let (water_x, water_surface_y, water_z) =
            water_sites[(water_start + water_offset) % water_sites.len()];
        let offset_start = DecorationChoice::FirstRockBank.pick(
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
            let material = DecorationChoice::RockMaterial.pick(chunk_seed, site_x, site_z, 8);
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
                DecorationChoice::RockOrientation.pick(chunk_seed, site_x, site_z, 4),
                DecorationChoice::RockCrown.pick(chunk_seed, site_x, site_z, 2) == 0,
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

fn place_ground_cover(
    seed: i64,
    region: &mut FeatureRegion,
    landform: McloneOverworldLandformSample,
) {
    use McloneOverworldBiomeRecipe::*;
    use McloneOverworldSteppeBand::*;

    const CELL_WIDTH: i32 = 4;
    let biome = mclone_overworld_biome_recipe(landform);
    let steppe = mclone_overworld_steppe_band(landform.terrain.climate);
    let (turf_density, flower_interval) = match (biome, steppe) {
        (TemperateMeadow, _) => (14, Some(5)),
        (TemperateWoodland, _) => (9, Some(8)),
        (CoolWetConifer, _) => (12, None),
        (WarmDrySteppe, Core) => (15, Some(13)),
        (WarmDrySteppe, Shoulder) => (14, Some(9)),
        _ => return,
    };
    let chunk_seed = decoration_chunk_seed(seed, MCLONE_OVERWORLD_GROUND_COVER_DOMAIN, region);
    let min_x = chunk_min_block_coord(region.center_chunk_x());
    let min_z = chunk_min_block_coord(region.center_chunk_z());
    if let Some(interval) = flower_interval
        && DecorationChoice::FlowerPocket.pick(chunk_seed, 0, 0, interval) == 0
    {
        place_flower_pocket(region, chunk_seed, min_x, min_z);
    }

    for cell_z in (0..CHUNK_WIDTH).step_by(CELL_WIDTH as usize) {
        for cell_x in (0..CHUNK_WIDTH).step_by(CELL_WIDTH as usize) {
            if DecorationChoice::TurfPresence.pick(chunk_seed, cell_x, cell_z, 16) >= turf_density {
                continue;
            }
            let x = DecorationChoice::TurfX.pick(chunk_seed, cell_x, cell_z, CELL_WIDTH as usize)
                as i32;
            let z = DecorationChoice::TurfZ.pick(chunk_seed, cell_x, cell_z, CELL_WIDTH as usize)
                as i32;
            let kind = DecorationChoice::TurfKind.pick(chunk_seed, cell_x, cell_z, 32);
            let plant = match (biome, steppe, kind) {
                (CoolWetConifer, _, 0..=1) => LARGE_FERN_LOWER,
                (CoolWetConifer, _, 2) => SWEET_BERRY_BUSH,
                (CoolWetConifer, _, 3..=24) => FERN,
                (WarmDrySteppe, Core, 0..=6) | (WarmDrySteppe, Shoulder, 0..=2) => TALL_GRASS_LOWER,
                _ => GRASS,
            };
            let world_x = min_x + cell_x + x;
            let world_z = min_z + cell_z + z;
            place_ground_plant(region, world_x, world_z, plant);

            if matches!(plant, GRASS | FERN) {
                // Scatter a companion within the same cell so cover can form small tufts.
                let neighbor = DecorationChoice::TurfNeighbor.pick(chunk_seed, cell_x, cell_z, 5);
                let dx = if x + 1 == CELL_WIDTH { -1 } else { 1 };
                let dz = if z + 1 == CELL_WIDTH { -1 } else { 1 };
                match neighbor {
                    0 => place_ground_plant(region, world_x + dx, world_z, plant),
                    1 => place_ground_plant(region, world_x, world_z + dz, plant),
                    _ => {}
                }
            }
        }
    }
}

fn place_flower_pocket(region: &mut FeatureRegion, chunk_seed: i64, min_x: i32, min_z: i32) {
    const RADIUS: i32 = 3;
    let center_range = (CHUNK_WIDTH - 2 * RADIUS) as usize;
    let cx = RADIUS + DecorationChoice::FlowerCenterX.pick(chunk_seed, 0, 0, center_range) as i32;
    let cz = RADIUS + DecorationChoice::FlowerCenterZ.pick(chunk_seed, 0, 0, center_range) as i32;
    for dz in -RADIUS..=RADIUS {
        for dx in -RADIUS..=RADIUS {
            let distance = dx * dx + dz * dz;
            if distance > RADIUS * RADIUS {
                continue;
            }
            let x = cx + dx;
            let z = cz + dz;
            let density = DecorationChoice::FlowerDensity.pick(chunk_seed, x, z, 16);
            if density >= (14 - distance) as usize {
                continue;
            }
            let flower = if DecorationChoice::FlowerKind.pick(chunk_seed, x, z, 3) == 0 {
                POPPY
            } else {
                DANDELION
            };
            place_ground_plant(region, min_x + x, min_z + z, flower);
        }
    }
}

fn place_ground_plant(region: &mut FeatureRegion, x: i32, z: i32, plant: RawBlockId) {
    let Some(y) = region.height_at(HeightmapType::OceanFloorWg, x, z) else {
        return;
    };
    let soil = region.block_at_world(BlockPos::new(x, y - 1, z));
    if !matches!(soil, Some(GRASS_BLOCK | DIRT | PODZOL))
        || (matches!(plant, DANDELION | POPPY) && soil != Some(GRASS_BLOCK))
    {
        return;
    }
    let lower = BlockPos::new(x, y, z);
    if region.block_at_world(lower) != Some(AIR) {
        return;
    }
    let upper = BlockPos::new(x, y + 1, z);
    let upper_plant = match plant {
        LARGE_FERN_LOWER => Some(LARGE_FERN_UPPER),
        TALL_GRASS_LOWER => Some(TALL_GRASS_UPPER),
        _ => None,
    };
    if upper_plant.is_some() && region.block_at_world(upper) != Some(AIR) {
        return;
    }
    if region.set_block_world(lower, plant)
        && let Some(upper_plant) = upper_plant
    {
        region.set_block_world(upper, upper_plant);
    }
}
