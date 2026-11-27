#![forbid(unsafe_code)]

pub mod biome;
pub mod block;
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

/// Release packaging sets this at compile time for every engine and worker.
pub const VANILLA_OVERWORLD_REFERENCE_ENABLED: bool =
    option_env!("MCLONE_PUBLIC_DISTRIBUTION").is_none();

pub fn require_vanilla_overworld_reference() -> Result<(), String> {
    if VANILLA_OVERWORLD_REFERENCE_ENABLED {
        Ok(())
    } else {
        Err("the Vanilla 1.17 Overworld reference is disabled in distributed builds".to_owned())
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
