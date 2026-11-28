#![forbid(unsafe_code)]

pub mod biome;
pub mod block;
#[cfg(mclone_vanilla_reference)]
pub mod carver;
pub mod continental_catchment_review;
pub mod continental_ecoregion;
pub mod continental_ecoregion_atlas;
pub mod continental_ecoregion_harness;
pub mod continental_exact_harness;
pub mod continental_hydrography;
pub mod continental_hydrography_harness;
pub mod continental_surface;
pub mod continental_surface_harness;
pub mod continental_surface_journey;
pub mod feature;
pub mod homestead_site;
pub mod landform_plan;
pub mod levelgen;
pub mod mclone_overworld_v3;
pub mod multiscale_terrain_witness;
pub mod noise;
pub mod placement;
pub mod prng;
pub mod procedural_structure;
pub mod semantic_terrain_sandbox;
pub mod streamed_plan_atlas;
pub mod streamed_plan_feature_graph_trial;
pub mod streamed_plan_harness;
pub mod streamed_plan_trials;
pub mod structure_json;
pub mod structure_template;
pub mod surface;
pub mod terrain_analysis;
pub mod terrain_preview;
pub mod terrain_vegetation;

/// Local 1.17 Overworld generation, spawn, and terrain preview.
#[cfg(mclone_vanilla_reference)]
pub mod vanilla_reference {
    pub use crate::biome::OverworldBiomeSource;
    pub use crate::levelgen::{
        OverworldFeatureDependencyCache, OverworldFeatureDependencyCacheReport,
        VanillaOverworldLodSampler, VanillaOverworldMacroSampler,
        generate_overworld_features_chunk, generate_overworld_surface_chunk,
    };
}

/// Release packaging sets this at compile time for every engine and worker.
pub const VANILLA_OVERWORLD_REFERENCE_ENABLED: bool = cfg!(mclone_vanilla_reference);

pub const VANILLA_OVERWORLD_REFERENCE_UNAVAILABLE: &str =
    "the Vanilla 1.17 Overworld reference is disabled in distributed builds";

pub fn require_vanilla_overworld_reference() -> Result<(), String> {
    if VANILLA_OVERWORLD_REFERENCE_ENABLED {
        Ok(())
    } else {
        Err(VANILLA_OVERWORLD_REFERENCE_UNAVAILABLE.to_owned())
    }
}

pub fn target_minecraft_version() -> &'static str {
    mclone_core::TARGET_MINECRAFT_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_core_target_version() {
        assert_eq!(target_minecraft_version(), "1.17.1");
    }
}
