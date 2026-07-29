use std::collections::BTreeSet;

use anyhow::{Context, Result, bail};
use mclone_app_runtime::frame_render::{TerrainBackdropRenderContext, TerrainBackdropRenderer};
use mclone_app_runtime::host_mode::SingleViewHostMode;
use mclone_app_runtime::render_asset_data::TexturedMeshAssets;
use mclone_app_runtime::startup_args::{TerrainLodSettings, TerrainLodTreeSubmission};
use mclone_core::{BlockStateId, ChunkPos, HorizontalTopology};
use mclone_render::color_profile::RenderColorProfile;
use mclone_terrain_view::{
    ExactPaintedCoverageSnapshot, TERRAIN_PREVIEW_MATERIAL_UV_COUNT, TerrainClipmapConfig,
    TerrainCompositionSourceIdentity, TerrainExactCoverageMode, TerrainHorizonFrameStats,
    TerrainHorizonPresentation, TerrainHorizonRenderTarget, TerrainHorizonTopology,
    TerrainHorizonTreeSubmission, TerrainPreparedExactFrame, TerrainPreviewCamera,
    TerrainPreviewMaterialAtlas, TerrainPreviewView, TerrainVegetationExecutor, TerrainViewEngine,
    TerrainViewEngineConfig, TerrainViewSourceIdentity,
};
use mclone_worldgen::terrain_preview::{TerrainPreviewContentStage, TerrainPreviewProfile};

use crate::{
    GameDistantTerrainActiveTier, GameDistantTerrainQuality, GameTerrainPresentation,
    McloneSceneHost, SceneTerrainTopologyAdaptationDiagnostics, SceneTerrainTopologyTier,
    WorldInstanceId, engine_distant_terrain_quality, engine_terrain_presentation,
    terrain_topology::TerrainTopologyController,
};

pub(crate) type SceneTerrainVegetationExecutorFactory =
    Box<dyn Fn() -> Result<Box<dyn TerrainVegetationExecutor>, String>>;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn default_scene_terrain_vegetation_executor_factory()
-> Option<SceneTerrainVegetationExecutorFactory> {
    Some(Box::new(|| {
        Ok(Box::new(
            mclone_terrain_view::NativeTerrainVegetationExecutor::new(),
        ))
    }))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn default_scene_terrain_vegetation_executor_factory()
-> Option<SceneTerrainVegetationExecutorFactory> {
    None
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct SceneTerrainViewDiagnostics {
    pub source_generation: u64,
    pub coverage_generation: u64,
    pub exact_column_count: u32,
    pub exact_center_ready: bool,
    pub last_frame_revision: u64,
    pub configured_levels: u32,
    pub finest_sample_spacing: u32,
    pub textures_enabled: bool,
    pub ready_slots: u32,
    pub drawn_levels: u32,
    pub drawn_tiles: u32,
    pub inner_hole_culled_tiles: u32,
    pub frustum_culled_tiles: u32,
    pub far_culled_tiles: u32,
    pub drawn_tree_tiles: u32,
    pub drawn_tree_instances: u32,
    pub indexed_geometry: bool,
    pub prepared_vertices: bool,
    pub prepared_vertex_dispatches: u32,
    pub prepared_vertex_dispatches_total: u64,
    pub prepared_vertex_fixed_bytes: u64,
    pub terrain_draw_calls: u32,
    pub tree_draw_calls: u32,
    pub tree_uniform_writes: u32,
    pub tree_bind_group_changes: u32,
    pub tree_vertex_buffer_changes: u32,
    pub tree_batching: bool,
    pub tree_submission: TerrainHorizonTreeSubmission,
    pub tree_stage_timings: bool,
    pub tree_visibility_cpu_micros_total: u64,
    pub tree_cache_key_cpu_micros_total: u64,
    pub tree_materialize_cpu_micros_total: u64,
    pub tree_resident_rebuild_cpu_micros_total: u64,
    pub tree_compute_prepare_cpu_micros_total: u64,
    pub tree_encode_cpu_micros_total: u64,
    pub tree_diagnostics_cpu_micros_total: u64,
    pub tree_diagnostics_rebuild_cpu_micros_total: u64,
    pub tree_diagnostics_cache_hits_total: u64,
    pub tree_diagnostics_cache_misses_total: u64,
    pub tree_cache_hits_total: u64,
    pub tree_cache_misses_total: u64,
    pub tree_materialized_instances_total: u64,
    pub tree_materialized_bytes_total: u64,
    pub tree_resident_rebuilds_total: u64,
    pub tree_resident_source_bytes: u64,
    pub tree_resident_capacity_bytes: u64,
    pub tree_submitted_instances: u32,
    pub tree_compute_dispatches: u32,
    pub tree_compute_dispatches_total: u64,
    pub tree_compute_workgroups: u32,
    pub tree_compute_invocations: u32,
    pub tree_compute_output_capacity_bytes: u64,
    pub tree_compute_indirect_bytes: u64,
    pub tree_batch_upload_bytes: u64,
    pub tree_batch_rebuilds: u32,
    pub tree_batch_resident_bytes: u64,
    pub terrain_submitted_indices: u32,
    pub terrain_submitted_triangles: u32,
    pub terrain_logical_vertices: u32,
    pub terrain_stride_1_tiles: u32,
    pub terrain_stride_2_tiles: u32,
    pub terrain_stride_4_tiles: u32,
    pub terrain_index_buffer_bytes: u64,
    pub topology_adaptation: SceneTerrainTopologyAdaptationDiagnostics,
    pub target_ready: bool,
    pub tree_instance_count: u32,
    pub pending_vegetation_tiles: u32,
    pub vegetation_enabled: bool,
    pub vegetation_resident_tiles: u32,
    pub vegetation_submitted_jobs: u64,
    pub vegetation_completed_jobs: u64,
    pub vegetation_transport_failures: u64,
    pub vegetation_job_failures: u64,
    pub vertex_count: u32,
    pub tree_proxy_vertex_count: u32,
    pub fixed_resident_bytes: u64,
}

pub(crate) struct SceneTerrainViewState {
    engine: TerrainViewEngine,
    world: WorldInstanceId,
    source: TerrainViewSourceIdentity,
    exact: TerrainPreparedExactFrame,
    ready_columns: BTreeSet<ChunkPos>,
    coverage_generation: u64,
    anchor: [f64; 2],
    lod: TerrainLodSettings,
    topology_controller: TerrainTopologyController,
    diagnostics: SceneTerrainViewDiagnostics,
}

impl SceneTerrainViewState {
    pub(crate) fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        color_format: wgpu::TextureFormat,
        color_profile: RenderColorProfile,
        mesh_assets: &TexturedMeshAssets,
        world: WorldInstanceId,
        seed: i64,
        topology: HorizontalTopology,
        lod: TerrainLodSettings,
        vegetation_executor: Option<Box<dyn TerrainVegetationExecutor>>,
    ) -> Result<Self> {
        let lod = lod.validated()?;
        let source = live_source(world, seed, topology)?;
        let coverage_generation = 1;
        let coverage = ExactPaintedCoverageSnapshot::new(
            source.composition_source().map_err(anyhow::Error::msg)?,
            coverage_generation,
            [],
        )
        .map_err(anyhow::Error::msg)?;
        let exact = TerrainPreparedExactFrame::new(source, coverage).map_err(anyhow::Error::msg)?;
        let mut material_uvs = [[0.0_f32, 0.0, 1.0, 1.0]; TERRAIN_PREVIEW_MATERIAL_UV_COUNT];
        for (raw_id, target) in material_uvs.iter_mut().enumerate() {
            if let Some(sprite) = mesh_assets.catalog.gui_icon_uv(BlockStateId(raw_id as u32)) {
                *target = [sprite.u0, sprite.v0, sprite.u1, sprite.v1];
            }
        }
        let atlas = mesh_assets.atlas.as_upload();
        let vegetation_enabled = vegetation_executor.is_some();
        let topology_controller = TerrainTopologyController::new(lod);
        let topology_adaptation = topology_controller.diagnostics();
        let mut engine = TerrainViewEngine::new(
            device,
            queue,
            color_format,
            TerrainViewEngineConfig {
                width: 1,
                height: 1,
                source,
                clipmap: scene_terrain_clipmap_config(lod)?,
                topology: scene_terrain_topology(lod)?,
                indexed_geometry: lod.indexed_geometry,
                tree_batching: scene_tree_submission(lod)
                    != TerrainHorizonTreeSubmission::LegacyTiles,
                tree_submission: scene_tree_submission(lod),
                tree_stage_timings: lod.tree_stage_timings,
                prepared_vertices: lod.prepared_vertices,
                vegetation_enabled: lod.trees_enabled && vegetation_enabled,
                color_profile,
            },
            TerrainPreviewMaterialAtlas {
                width: atlas.width,
                height: atlas.height,
                rgba: atlas.rgba,
                material_uvs: &material_uvs,
            },
            vegetation_executor,
        )
        .map_err(anyhow::Error::msg)
        .context("create shared live terrain-view engine")?;
        engine.set_authoritative_tree_ownership(true);
        Ok(Self {
            engine,
            world,
            source,
            exact,
            ready_columns: BTreeSet::new(),
            coverage_generation,
            anchor: [0.0, 0.0],
            lod,
            topology_controller,
            diagnostics: SceneTerrainViewDiagnostics {
                source_generation: source.generation(),
                coverage_generation,
                configured_levels: lod.level_count,
                finest_sample_spacing: lod.base_sample_spacing,
                textures_enabled: lod.textures_enabled,
                indexed_geometry: lod.indexed_geometry,
                prepared_vertices: lod.prepared_vertices,
                tree_batching: scene_tree_submission(lod)
                    != TerrainHorizonTreeSubmission::LegacyTiles,
                tree_submission: scene_tree_submission(lod),
                tree_stage_timings: lod.tree_stage_timings,
                topology_adaptation,
                ..Default::default()
            },
        })
    }

    pub(crate) fn prepare(
        &mut self,
        world: WorldInstanceId,
        seed: i64,
        topology: HorizontalTopology,
        focus: [f64; 3],
        ready_columns: BTreeSet<ChunkPos>,
    ) -> Result<()> {
        if self.world != world
            || self
                .source
                .composition_source()
                .map_err(anyhow::Error::msg)?
                .seed
                != seed
            || self.source.topology() != topology
        {
            self.world = world;
            self.source = live_source(world, seed, topology)?;
            self.engine
                .replace_source(self.source)
                .map_err(anyhow::Error::msg)?;
            self.ready_columns.clear();
            self.coverage_generation = 1;
        }
        if ready_columns != self.ready_columns {
            self.ready_columns = ready_columns;
            self.coverage_generation = self.coverage_generation.saturating_add(1).max(1);
        }
        let coverage = ExactPaintedCoverageSnapshot::new(
            self.source
                .composition_source()
                .map_err(anyhow::Error::msg)?,
            self.coverage_generation,
            self.ready_columns.iter().copied(),
        )
        .map_err(anyhow::Error::msg)
        .context("pack live exact-painted terrain coverage")?;
        self.exact =
            TerrainPreparedExactFrame::new(self.source, coverage).map_err(anyhow::Error::msg)?;
        self.anchor = [focus[0], focus[2]];
        self.engine.set_residency(
            floor_f64_to_i32(focus[0]),
            floor_f64_to_i32(focus[2]),
            TerrainPreviewContentStage::Cover,
        );
        self.diagnostics.source_generation = self.source.generation();
        self.diagnostics.coverage_generation = self.coverage_generation;
        self.diagnostics.exact_column_count =
            u32::try_from(self.ready_columns.len()).unwrap_or(u32::MAX);
        self.diagnostics.exact_center_ready =
            terrain_exact_center_ready(&self.ready_columns, focus);
        Ok(())
    }

    pub(crate) const fn diagnostics(&self) -> SceneTerrainViewDiagnostics {
        self.diagnostics
    }

    pub(crate) const fn lod(&self) -> TerrainLodSettings {
        self.lod
    }

    pub(crate) fn reconfigure_topology(&mut self, lod: TerrainLodSettings) -> Result<()> {
        let mut expected = self.lod;
        expected.topology = lod.topology;
        expected.topology_adaptation = lod.topology_adaptation;
        if expected != lod {
            bail!("live distant-quality changes may only alter topology and adaptation");
        }
        let topology = scene_terrain_topology(lod)?;
        self.engine
            .set_topology(topology)
            .map_err(anyhow::Error::msg)
            .context("switch live distant-terrain topology")?;
        self.lod = lod;
        self.topology_controller = TerrainTopologyController::new(lod);
        self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
        Ok(())
    }

    pub(crate) fn observe_frame_budget(
        &mut self,
        signal: mclone_app_runtime::frame_pipeline_accounting::FramePipelineBudgetSignal,
        target_period_ms: Option<f64>,
    ) {
        if !self.diagnostics.target_ready || self.diagnostics.prepared_vertex_dispatches > 0 {
            self.topology_controller.pause_for_preparation();
            self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
            return;
        }
        let previous_tier = self.topology_controller.diagnostics().active_tier;
        let Some(curve) = self.topology_controller.observe(signal, target_period_ms) else {
            self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
            return;
        };
        let topology = TerrainHorizonTopology::from_level_strides(
            self.lod.level_count,
            &curve
                .level_strides(self.lod.level_count)
                .expect("adaptive topology presets are valid for every legal level count"),
        )
        .expect("adaptive topology presets satisfy the retained renderer ladder");
        if let Err(error) = self.engine.set_topology(topology) {
            log::error!("apply adaptive terrain horizon topology: {error}");
            self.topology_controller.reject_transition(previous_tier);
        } else {
            log::info!(
                "adaptive terrain horizon topology selected {} after {} transitions",
                self.topology_controller.diagnostics().active_tier.label(),
                self.topology_controller.diagnostics().transition_count,
            );
        }
        self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
    }

    pub(crate) fn reset_topology_adaptation_timing(&mut self) {
        self.topology_controller.reset_timing();
        self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
    }

    pub(crate) fn shutdown(&mut self) {
        self.engine.shutdown();
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_multiview(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        color_view: &wgpu::TextureView,
        depth_view: &wgpu::TextureView,
        size: [u32; 2],
        render_views: [mclone_render::chunk::ChunkRenderView; 2],
        fog: mclone_render::fog::RenderFog,
        gpu_timestamps: Option<&mclone_render::gpu_timestamps::GpuTimestampFrameEncoder>,
    ) -> Result<()> {
        self.engine.resize(device, size[0], size[1]);
        let presentation = TerrainHorizonPresentation::new(
            self.anchor[0],
            self.anchor[1],
            1_048_576.0,
            1_048_576.0,
            TerrainPreviewView::ThreeDimensional,
            TerrainPreviewCamera::default(),
        )
        .and_then(|presentation| presentation.with_multiview_render_views(render_views))
        .and_then(|presentation| {
            presentation.with_max_distance_blocks(self.lod.max_distance_blocks)
        })
        .map_err(anyhow::Error::msg)?
        .with_textures_enabled(self.lod.textures_enabled)
        .with_fog(fog);
        let stats = self
            .engine
            .encode_multiview_to_target(
                device,
                queue,
                encoder,
                TerrainHorizonRenderTarget {
                    color_view,
                    depth_view,
                    color_load: wgpu::LoadOp::Load,
                    color_store: wgpu::StoreOp::Store,
                    depth_load: wgpu::LoadOp::Load,
                    depth_store: wgpu::StoreOp::Store,
                    gpu_timestamps,
                },
                presentation,
                Some((&self.exact, TerrainExactCoverageMode::DiscardPainted)),
                None,
            )
            .map_err(anyhow::Error::msg)
            .context("render shared live terrain backdrop multiview")?;
        self.record_stats(stats);
        Ok(())
    }
}

pub(crate) fn scene_terrain_projection_far_distance(
    mode: mclone_app_runtime::startup_args::TerrainPresentationMode,
    ordinary_far_distance: f32,
    lod: TerrainLodSettings,
) -> f32 {
    if mode == mclone_app_runtime::startup_args::TerrainPresentationMode::Composed {
        let clipmap_distance = scene_terrain_clipmap_config(lod)
            .map(|config| config.conservative_view_distance_blocks())
            .unwrap_or(ordinary_far_distance);
        ordinary_far_distance.max(
            lod.max_distance_blocks
                .map_or(clipmap_distance, |distance| distance.min(clipmap_distance)),
        )
    } else {
        ordinary_far_distance
    }
}

impl McloneSceneHost {
    pub const fn terrain_presentation_preference(&self) -> GameTerrainPresentation {
        self.terrain_presentation_preference
    }

    pub fn terrain_presentation_supported(&self) -> bool {
        self.active_world.scene.world_generation_profile
            == mclone_server::WorldGenerationProfile::McloneOverworldV1
            && self.active_world.runtime.as_ref().map_or_else(
                || self.active_world.scene.startup.remote_addr.is_none(),
                |runtime| runtime.host_mode() == SingleViewHostMode::LocalIntegrated,
            )
    }

    pub(crate) fn effective_terrain_presentation_mode(
        &self,
    ) -> mclone_app_runtime::startup_args::TerrainPresentationMode {
        if self.terrain_presentation_supported() {
            engine_terrain_presentation(self.terrain_presentation_preference)
        } else {
            mclone_app_runtime::startup_args::TerrainPresentationMode::ExactOnly
        }
    }

    pub(crate) fn terrain_projection_far_distance(&self, ordinary_far_distance: f32) -> f32 {
        scene_terrain_projection_far_distance(
            self.effective_terrain_presentation_mode(),
            ordinary_far_distance,
            self.active_world.scene.startup.terrain_lod,
        )
    }

    pub fn request_terrain_presentation(
        &mut self,
        presentation: GameTerrainPresentation,
    ) -> Result<()> {
        if presentation == self.terrain_presentation_preference {
            return Ok(());
        }
        self.terrain_presentation_preference = presentation;
        self.reset_terrain_view();
        self.persist_graphics_preferences();
        log::info!(
            "distant terrain preference set to {}; active={}",
            presentation.label(),
            self.effective_terrain_presentation_mode().label(),
        );
        Ok(())
    }

    pub const fn distant_terrain_quality_preference(&self) -> Option<GameDistantTerrainQuality> {
        self.distant_terrain_quality_preference
    }

    pub fn distant_terrain_active_tier(&self) -> Option<GameDistantTerrainActiveTier> {
        let active = self
            .terrain_view
            .as_ref()
            .map(|view| view.diagnostics().topology_adaptation.active_tier)
            .or_else(|| {
                self.distant_terrain_quality_preference
                    .map(|quality| match quality {
                        GameDistantTerrainQuality::Quality
                        | GameDistantTerrainQuality::Adaptive => SceneTerrainTopologyTier::Quality,
                        GameDistantTerrainQuality::Balanced => SceneTerrainTopologyTier::Balanced,
                        GameDistantTerrainQuality::Performance => {
                            SceneTerrainTopologyTier::Performance
                        }
                    })
            })?;
        match active {
            SceneTerrainTopologyTier::Quality => Some(GameDistantTerrainActiveTier::Quality),
            SceneTerrainTopologyTier::Balanced => Some(GameDistantTerrainActiveTier::Balanced),
            SceneTerrainTopologyTier::Performance => {
                Some(GameDistantTerrainActiveTier::Performance)
            }
            SceneTerrainTopologyTier::Explicit => None,
        }
    }

    fn selected_terrain_lod_settings(&self) -> Result<TerrainLodSettings> {
        let lod = self.active_world.scene.startup.terrain_lod;
        self.distant_terrain_quality_preference
            .map_or(lod, |quality| engine_distant_terrain_quality(quality, lod))
            .validated()
    }

    pub fn request_distant_terrain_quality(
        &mut self,
        quality: GameDistantTerrainQuality,
    ) -> Result<()> {
        if self.distant_terrain_quality_preference == Some(quality) {
            return Ok(());
        }
        let lod =
            engine_distant_terrain_quality(quality, self.active_world.scene.startup.terrain_lod)
                .validated()?;
        if let Some(terrain_view) = self.terrain_view.as_mut() {
            terrain_view.reconfigure_topology(lod)?;
        }
        self.distant_terrain_quality_preference = Some(quality);
        self.persist_graphics_preferences();
        log::info!(
            "distant terrain quality set to {}; active={}",
            quality.label(),
            self.distant_terrain_active_tier()
                .map_or("custom", GameDistantTerrainActiveTier::label),
        );
        Ok(())
    }

    pub(crate) fn prepare_terrain_view_for_frame(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        focus: [f64; 3],
    ) -> Result<bool> {
        if self.effective_terrain_presentation_mode()
            != mclone_app_runtime::startup_args::TerrainPresentationMode::Composed
        {
            self.reset_terrain_view();
            return Ok(false);
        }
        let world = self.active_world.id;
        let seed = self.active_world.scene.seed;
        let topology = self
            .active_world
            .runtime
            .as_ref()
            .map_or(self.active_world.scene.world_topology, |runtime| {
                runtime.client().topology()
            });
        let ready_columns = self.active_world.draw.traversal_ready_columns_snapshot();
        let lod = self.selected_terrain_lod_settings()?;
        if self
            .terrain_view
            .as_ref()
            .is_some_and(|terrain_view| terrain_view.lod() != lod)
        {
            self.reset_terrain_view();
        }
        if self.terrain_view.is_none() {
            let vegetation_executor = if lod.trees_enabled {
                self.terrain_vegetation_executor_factory
                    .as_ref()
                    .map(|factory| factory())
                    .transpose()
                    .map_err(anyhow::Error::msg)
                    .context("construct scene terrain vegetation executor")?
            } else {
                None
            };
            self.terrain_view = Some(SceneTerrainViewState::new(
                device,
                queue,
                self.color_format,
                self.render_options.color_profile,
                &self.mesh_assets,
                world,
                seed,
                topology,
                lod,
                vegetation_executor,
            )?);
        }
        self.terrain_view
            .as_mut()
            .expect("composed terrain view was initialized")
            .prepare(world, seed, topology, focus, ready_columns)?;
        Ok(true)
    }

    pub fn terrain_view_diagnostics(&self) -> Option<SceneTerrainViewDiagnostics> {
        self.terrain_view
            .as_ref()
            .map(SceneTerrainViewState::diagnostics)
    }

    pub fn reset_terrain_topology_adaptation_timing(&mut self) {
        if let Some(terrain_view) = self.terrain_view.as_mut() {
            terrain_view.reset_topology_adaptation_timing();
        }
    }

    pub(crate) fn reset_terrain_view(&mut self) {
        if let Some(mut terrain_view) = self.terrain_view.take() {
            terrain_view.shutdown();
        }
    }

    pub fn configure_terrain_vegetation_executor_factory(
        &mut self,
        factory: impl Fn() -> Result<Box<dyn TerrainVegetationExecutor>, String> + 'static,
    ) {
        self.reset_terrain_view();
        self.terrain_vegetation_executor_factory = Some(Box::new(factory));
    }
}

impl TerrainBackdropRenderer for SceneTerrainViewState {
    fn render(&mut self, context: TerrainBackdropRenderContext<'_>) -> Result<()> {
        self.engine
            .resize(context.device, context.size[0], context.size[1]);
        let presentation = TerrainHorizonPresentation::new(
            self.anchor[0],
            self.anchor[1],
            1_048_576.0,
            1_048_576.0,
            TerrainPreviewView::ThreeDimensional,
            TerrainPreviewCamera::default(),
        )
        .and_then(|presentation| presentation.with_render_view(context.render_view))
        .and_then(|presentation| {
            presentation.with_max_distance_blocks(self.lod.max_distance_blocks)
        })
        .map_err(anyhow::Error::msg)?
        .with_textures_enabled(self.lod.textures_enabled)
        .with_fog(context.fog);
        let stats = self
            .engine
            .encode_to_target(
                context.device,
                context.queue,
                context.encoder,
                TerrainHorizonRenderTarget {
                    color_view: context.color_view,
                    depth_view: context.depth_view,
                    color_load: wgpu::LoadOp::Load,
                    color_store: wgpu::StoreOp::Store,
                    // Exact opaque/cutout terrain has prepared the frame's
                    // reversed-Z depth. The shared backdrop loads it so the
                    // representations participate in one depth comparison.
                    depth_load: wgpu::LoadOp::Load,
                    depth_store: wgpu::StoreOp::Store,
                    gpu_timestamps: context.gpu_timestamps,
                },
                presentation,
                Some((&self.exact, TerrainExactCoverageMode::DiscardPainted)),
                None,
            )
            .map_err(anyhow::Error::msg)
            .context("render shared live terrain backdrop")?;
        self.record_stats(stats);
        Ok(())
    }
}

impl SceneTerrainViewState {
    fn record_stats(&mut self, stats: TerrainHorizonFrameStats) {
        self.diagnostics.last_frame_revision = stats.revision;
        self.diagnostics.ready_slots = stats.ready_slots;
        self.diagnostics.drawn_levels = stats.drawn_levels;
        self.diagnostics.drawn_tiles = stats.drawn_tiles;
        self.diagnostics.inner_hole_culled_tiles = stats.inner_hole_culled_tiles;
        self.diagnostics.frustum_culled_tiles = stats.frustum_culled_tiles;
        self.diagnostics.far_culled_tiles = stats.far_culled_tiles;
        self.diagnostics.drawn_tree_tiles = stats.drawn_tree_tiles;
        self.diagnostics.drawn_tree_instances = stats.drawn_tree_instances;
        self.diagnostics.indexed_geometry = stats.indexed_geometry;
        self.diagnostics.prepared_vertices = stats.prepared_vertices;
        self.diagnostics.prepared_vertex_dispatches = stats.prepared_vertex_dispatches;
        self.diagnostics.prepared_vertex_dispatches_total = stats.prepared_vertex_dispatches_total;
        self.diagnostics.prepared_vertex_fixed_bytes = stats.prepared_vertex_fixed_bytes;
        self.diagnostics.terrain_draw_calls = stats.terrain_draw_calls;
        self.diagnostics.tree_draw_calls = stats.tree_draw_calls;
        self.diagnostics.tree_uniform_writes = stats.tree_uniform_writes;
        self.diagnostics.tree_bind_group_changes = stats.tree_bind_group_changes;
        self.diagnostics.tree_vertex_buffer_changes = stats.tree_vertex_buffer_changes;
        self.diagnostics.tree_batching = stats.tree_batching;
        self.diagnostics.tree_submission = stats.tree_submission;
        self.diagnostics.tree_stage_timings = stats.tree_stage_timings;
        self.diagnostics.tree_visibility_cpu_micros_total = stats.tree_visibility_cpu_micros_total;
        self.diagnostics.tree_cache_key_cpu_micros_total = stats.tree_cache_key_cpu_micros_total;
        self.diagnostics.tree_materialize_cpu_micros_total =
            stats.tree_materialize_cpu_micros_total;
        self.diagnostics.tree_resident_rebuild_cpu_micros_total =
            stats.tree_resident_rebuild_cpu_micros_total;
        self.diagnostics.tree_compute_prepare_cpu_micros_total =
            stats.tree_compute_prepare_cpu_micros_total;
        self.diagnostics.tree_encode_cpu_micros_total = stats.tree_encode_cpu_micros_total;
        self.diagnostics.tree_diagnostics_cpu_micros_total =
            stats.tree_diagnostics_cpu_micros_total;
        self.diagnostics.tree_diagnostics_rebuild_cpu_micros_total =
            stats.tree_diagnostics_rebuild_cpu_micros_total;
        self.diagnostics.tree_diagnostics_cache_hits_total =
            stats.tree_diagnostics_cache_hits_total;
        self.diagnostics.tree_diagnostics_cache_misses_total =
            stats.tree_diagnostics_cache_misses_total;
        self.diagnostics.tree_cache_hits_total = stats.tree_cache_hits_total;
        self.diagnostics.tree_cache_misses_total = stats.tree_cache_misses_total;
        self.diagnostics.tree_materialized_instances_total =
            stats.tree_materialized_instances_total;
        self.diagnostics.tree_materialized_bytes_total = stats.tree_materialized_bytes_total;
        self.diagnostics.tree_resident_rebuilds_total = stats.tree_resident_rebuilds_total;
        self.diagnostics.tree_resident_source_bytes = stats.tree_resident_source_bytes;
        self.diagnostics.tree_resident_capacity_bytes = stats.tree_resident_capacity_bytes;
        self.diagnostics.tree_submitted_instances = stats.tree_submitted_instances;
        self.diagnostics.tree_compute_dispatches = stats.tree_compute_dispatches;
        self.diagnostics.tree_compute_dispatches_total = stats.tree_compute_dispatches_total;
        self.diagnostics.tree_compute_workgroups = stats.tree_compute_workgroups;
        self.diagnostics.tree_compute_invocations = stats.tree_compute_invocations;
        self.diagnostics.tree_compute_output_capacity_bytes =
            stats.tree_compute_output_capacity_bytes;
        self.diagnostics.tree_compute_indirect_bytes = stats.tree_compute_indirect_bytes;
        self.diagnostics.tree_batch_upload_bytes = stats.tree_batch_upload_bytes;
        self.diagnostics.tree_batch_rebuilds = stats.tree_batch_rebuilds;
        self.diagnostics.tree_batch_resident_bytes = stats.tree_batch_resident_bytes;
        self.diagnostics.terrain_submitted_indices = stats.terrain_submitted_indices;
        self.diagnostics.terrain_submitted_triangles = stats.terrain_submitted_triangles;
        self.diagnostics.terrain_logical_vertices = stats.terrain_logical_vertices;
        self.diagnostics.terrain_stride_1_tiles = stats.terrain_stride_1_tiles;
        self.diagnostics.terrain_stride_2_tiles = stats.terrain_stride_2_tiles;
        self.diagnostics.terrain_stride_4_tiles = stats.terrain_stride_4_tiles;
        self.diagnostics.terrain_index_buffer_bytes = stats.terrain_index_buffer_bytes;
        self.diagnostics.topology_adaptation = self.topology_controller.diagnostics();
        self.diagnostics.target_ready = stats.target_ready;
        self.diagnostics.tree_instance_count = stats.tree_instance_count;
        self.diagnostics.pending_vegetation_tiles = stats.pending_vegetation_tiles;
        self.diagnostics.vegetation_enabled = stats.vegetation_service.enabled;
        self.diagnostics.vegetation_resident_tiles = stats.vegetation_service.resident_tiles;
        self.diagnostics.vegetation_submitted_jobs = stats.vegetation_service.submitted_jobs;
        self.diagnostics.vegetation_completed_jobs = stats.vegetation_service.completed_jobs;
        self.diagnostics.vegetation_transport_failures =
            stats.vegetation_service.transport_failures;
        self.diagnostics.vegetation_job_failures = stats.vegetation_service.job_failures;
        self.diagnostics.vertex_count = stats.vertex_count;
        self.diagnostics.tree_proxy_vertex_count = stats.tree_proxy_vertex_count;
        self.diagnostics.fixed_resident_bytes = stats.fixed_resident_bytes;
    }
}

fn scene_terrain_topology(lod: TerrainLodSettings) -> Result<TerrainHorizonTopology> {
    TerrainHorizonTopology::from_level_strides(
        lod.level_count,
        &lod.topology.level_strides(lod.level_count)?,
    )
    .map_err(anyhow::Error::msg)
}

const fn scene_tree_submission(lod: TerrainLodSettings) -> TerrainHorizonTreeSubmission {
    if !lod.tree_batching {
        return TerrainHorizonTreeSubmission::LegacyTiles;
    }
    match lod.tree_submission {
        TerrainLodTreeSubmission::LegacyTiles => TerrainHorizonTreeSubmission::LegacyTiles,
        TerrainLodTreeSubmission::CpuCompact => TerrainHorizonTreeSubmission::CpuCompact,
        TerrainLodTreeSubmission::CpuCached => TerrainHorizonTreeSubmission::CpuCached,
        TerrainLodTreeSubmission::GpuResident => TerrainHorizonTreeSubmission::GpuResident,
        TerrainLodTreeSubmission::GpuCompute => TerrainHorizonTreeSubmission::GpuCompute,
    }
}

fn scene_terrain_clipmap_config(lod: TerrainLodSettings) -> Result<TerrainClipmapConfig> {
    TerrainClipmapConfig {
        level_count: lod.level_count,
        tiles_per_axis: TerrainClipmapConfig::default().tiles_per_axis,
        base_sample_spacing: lod.base_sample_spacing,
    }
    .validate()
    .map_err(anyhow::Error::msg)
}

fn live_source(
    world: WorldInstanceId,
    seed: i64,
    topology: HorizontalTopology,
) -> Result<TerrainViewSourceIdentity> {
    if world.get() == 0 {
        bail!("live terrain-view world generation must be non-zero");
    }
    TerrainViewSourceIdentity::live(
        TerrainCompositionSourceIdentity::new(TerrainPreviewProfile::McloneOverworldV1, seed),
        topology,
        world.get(),
        1,
    )
    .map_err(anyhow::Error::msg)
}

fn floor_f64_to_i32(value: f64) -> i32 {
    if value.is_nan() {
        0
    } else if value <= f64::from(i32::MIN) {
        i32::MIN
    } else if value >= f64::from(i32::MAX) {
        i32::MAX
    } else {
        value.floor() as i32
    }
}

fn terrain_exact_center_ready(ready_columns: &BTreeSet<ChunkPos>, focus: [f64; 3]) -> bool {
    let center =
        ChunkPos::from_block_coords(floor_f64_to_i32(focus[0]), floor_f64_to_i32(focus[2]));
    ready_columns.contains(&center)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_distant_terrain_quality;

    #[test]
    fn live_source_uses_world_identity_as_generation() {
        let source = live_source(
            WorldInstanceId::new(17),
            -98_765,
            HorizontalTopology::UNBOUNDED,
        )
        .unwrap();
        assert_eq!(source.generation(), 17);
        assert_eq!(source.source_revision(), 1);
        assert_eq!(
            source.truth_role(),
            mclone_terrain_view::TerrainViewTruthRole::LiveAuthoritative
        );
        assert_eq!(source.composition_source().unwrap().seed, -98_765);
    }

    #[test]
    fn terrain_focus_conversion_is_saturating_and_flooring() {
        assert_eq!(floor_f64_to_i32(15.99), 15);
        assert_eq!(floor_f64_to_i32(-0.01), -1);
        assert_eq!(floor_f64_to_i32(f64::INFINITY), i32::MAX);
        assert_eq!(floor_f64_to_i32(f64::NEG_INFINITY), i32::MIN);
        assert_eq!(floor_f64_to_i32(f64::NAN), 0);
    }

    #[test]
    fn exact_center_readiness_tracks_the_focus_chunk() {
        let ready = BTreeSet::from([ChunkPos::new(-1, 2), ChunkPos::new(0, 2)]);
        assert!(terrain_exact_center_ready(&ready, [-0.01, 90.0, 47.99]));
        assert!(!terrain_exact_center_ready(&ready, [16.0, 90.0, 47.99]));
    }

    #[test]
    fn only_composed_terrain_extends_the_shared_projection_reach() {
        use mclone_app_runtime::startup_args::TerrainPresentationMode;

        assert_eq!(
            scene_terrain_projection_far_distance(
                TerrainPresentationMode::ExactOnly,
                1_084.0,
                TerrainLodSettings::default(),
            ),
            1_084.0
        );
        assert!(
            scene_terrain_projection_far_distance(
                TerrainPresentationMode::Composed,
                1_084.0,
                TerrainLodSettings::default(),
            ) > 139_000.0
        );
        assert_eq!(
            scene_terrain_projection_far_distance(
                TerrainPresentationMode::Composed,
                1_084.0,
                TerrainLodSettings {
                    max_distance_blocks: Some(32_768.0),
                    ..TerrainLodSettings::default()
                },
            ),
            32_768.0
        );
        assert!(
            scene_terrain_projection_far_distance(
                TerrainPresentationMode::Composed,
                1_084.0,
                TerrainLodSettings {
                    level_count: 8,
                    ..TerrainLodSettings::default()
                },
            ) < 40_000.0
        );
    }

    #[test]
    fn player_distant_quality_changes_only_topology_policy() {
        use mclone_app_runtime::startup_args::{
            TerrainLodTopologyAdaptation, TerrainLodTopologyCurve,
        };

        let base = TerrainLodSettings {
            level_count: 8,
            base_sample_spacing: 2,
            trees_enabled: false,
            textures_enabled: false,
            max_distance_blocks: Some(32_768.0),
            ..TerrainLodSettings::default()
        };
        for (quality, topology, adaptation) in [
            (
                GameDistantTerrainQuality::Quality,
                TerrainLodTopologyCurve::Quality,
                TerrainLodTopologyAdaptation::Off,
            ),
            (
                GameDistantTerrainQuality::Balanced,
                TerrainLodTopologyCurve::Balanced,
                TerrainLodTopologyAdaptation::Off,
            ),
            (
                GameDistantTerrainQuality::Performance,
                TerrainLodTopologyCurve::Performance,
                TerrainLodTopologyAdaptation::Off,
            ),
            (
                GameDistantTerrainQuality::Adaptive,
                TerrainLodTopologyCurve::Quality,
                TerrainLodTopologyAdaptation::Auto,
            ),
        ] {
            let selected = engine_distant_terrain_quality(quality, base);
            assert_eq!(selected.topology, topology);
            assert_eq!(selected.topology_adaptation, adaptation);
            assert_eq!(
                TerrainLodSettings {
                    topology: base.topology,
                    topology_adaptation: base.topology_adaptation,
                    ..selected
                },
                base
            );
            assert_eq!(game_distant_terrain_quality(selected), Some(quality));
        }
    }
}
