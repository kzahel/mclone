use std::sync::OnceLock;

use crate::block::{DANDELION, DIRT, GRASS, GRASS_BLOCK, MYCELIUM, PODZOL, POPPY, RawBlockId};
use crate::placement::ConfiguredDecorator;

use super::{
    BasicTreeConfiguration, ConfiguredFeature, DecorationStep, PlacedFeature,
    RandomPatchConfiguration, RandomPatchStateProvider,
};

#[cfg(mclone_vanilla_reference)]
#[path = "tables_vanilla_reference.rs"]
mod vanilla_reference;

#[cfg(mclone_vanilla_reference)]
pub use vanilla_reference::overworld_features_for_biome;
#[cfg(mclone_vanilla_reference)]
pub(super) use vanilla_reference::overworld_features_for_biome_cached;
#[cfg(all(test, mclone_vanilla_reference))]
pub(super) use vanilla_reference::{
    DEFAULT_FLOWER_STATES, TAIGA_GRASS_STATES, jungle_grass_patch_config, taiga_vegetation_feature,
    tree_threshold_decorators,
};

pub(crate) fn small_island_feature_table() -> &'static [PlacedFeature] {
    static FEATURES: OnceLock<Vec<PlacedFeature>> = OnceLock::new();
    FEATURES
        .get_or_init(|| {
            vec![
                tree_feature(BasicTreeConfiguration::oak(), 1, 0.25, 1),
                grass_patch(GRASS, 3),
                flower_patch(DANDELION, 1),
                flower_patch(POPPY, 1),
            ]
        })
        .as_slice()
}

pub(crate) fn tree_feature(
    config: BasicTreeConfiguration,
    count: i32,
    extra_chance: f32,
    extra_count: i32,
) -> PlacedFeature {
    PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::basic_tree(config),
        vec![
            ConfiguredDecorator::count_extra(count, extra_chance, extra_count),
            ConfiguredDecorator::square(),
        ],
    )
}

fn grass_patch(block_id: RawBlockId, count: i32) -> PlacedFeature {
    random_patch_feature(
        RandomPatchConfiguration {
            state: block_id,
            weighted_states: &[],
            state_provider: RandomPatchStateProvider::Simple,
            tries: 48,
            xspread: 7,
            yspread: 3,
            zspread: 7,
            project: true,
            can_replace: false,
            double_plant: false,
            column_height: None,
            need_water: false,
            place_on: &[GRASS_BLOCK, DIRT, PODZOL, MYCELIUM],
        },
        count,
    )
}

fn flower_patch(block_id: RawBlockId, count: i32) -> PlacedFeature {
    random_patch_feature(RandomPatchConfiguration::new(block_id), count)
}

fn random_patch_feature(config: RandomPatchConfiguration, count: i32) -> PlacedFeature {
    PlacedFeature::new(
        DecorationStep::VegetalDecoration,
        ConfiguredFeature::random_patch(config),
        vec![
            ConfiguredDecorator::count(count),
            ConfiguredDecorator::square(),
        ],
    )
}
