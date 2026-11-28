#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mclone_core::{
    AxisTopology, BlockPos, ChunkPos, ChunkRevision, ChunkSnapshot, ChunkStatus,
    HorizontalTopology, PackedLightSection,
};
use mclone_protocol::{ServerUpdate, decode_server_update, encode_server_update};
use mclone_worldgen::block::RawBlockId;
use mclone_worldgen::feature::{DecorationStep, FeatureDecorationTiming};
use mclone_worldgen::levelgen::{
    AlphaFeatureDependencyCache, AlphaFeatureDependencyCacheReport, BetaFeatureDependencyCache,
    BetaFeatureDependencyCacheReport, ContinentalCandidateFeatureDependencyCache,
    ContinentalCandidateFeatureDependencyCacheReport, GeneratedChunk,
    McloneOverworldFeatureDependencyCache, McloneOverworldFeatureDependencyCacheReport,
    McloneOverworldSamplingTopology, McloneOverworldV3ExactGenerator, MutableChunkBlockBuffer,
    OverworldDependencyGenerationTiming, OverworldFeatureBatchTiming, ScheduledTick,
    SmallIslandFeatureDependencyCache, SmallIslandFeatureDependencyCacheReport, SurfaceFillTiming,
    TopologyProbeSource, generate_flat_grass_chunk,
};
#[cfg(mclone_vanilla_reference)]
use mclone_worldgen::vanilla_reference::{
    OverworldFeatureDependencyCache, OverworldFeatureDependencyCacheReport,
};

use crate::level_light_bridge::LevelLightComputationTiming;
use crate::light_mailbox::CompletedLightStatus;
use crate::light_status::{
    LightRequestToken, PendingLightDemand, PendingLightStatus, PendingLightStatusBatch,
};
use crate::light_world::RetainedInitialLightState;
use crate::lighting_seed::provisional_light_neighbor_lift;
#[cfg(all(test, mclone_vanilla_reference))]
use crate::lighting_seed::provisional_sky_light_includes_chunk;
use crate::persistence::ScheduledTickRecord;
use crate::{
    ChunkJobId, GenerationExecutionRequest, GenerationInput, GenerationInputArtifact,
    GenerationPlanRequest, WorldGenerationDescriptor, WorldGenerationProfile,
};

const WORLDGEN_REQUEST_MAGIC: u32 = 0x5747_4A52;
const WORLDGEN_RESPONSE_MAGIC: u32 = 0x5747_4A53;
/// 069 Stage 1: the web worldgen worker holds a resident dependency cache across
/// jobs, so the request is a per-job *delta* (mirror generation + reset flag +
/// targets + only the dependency columns the worker does not already hold)
/// instead of re-shipping the whole 529-chunk dependency neighbourhood every job
/// — the 067 Stage 4 resident-mirror + delta pattern applied to worldgen. The
/// distinct magic keeps the delta frame from being mistaken for the legacy
/// full-frame request (`WORLDGEN_REQUEST_MAGIC`, kept for desktop-parity host
/// tests). Desktop is untouched: it moves the dependency `Vec` over `mpsc`.
const WORLDGEN_DELTA_REQUEST_MAGIC: u32 = 0x5747_4A44;
const LIGHT_REQUEST_MAGIC: u32 = 0x4C54_4A52;
const LIGHT_UNLOAD_REQUEST_MAGIC: u32 = 0x4C54_4A55;
const LIGHT_RESPONSE_MAGIC: u32 = 0x4C54_4A53;
const JOB_FRAME_VERSION: u32 = 9;
const SERVER_JOB_ACTOR_INIT_MAGIC: u32 = 0x534A_4149;
const SERVER_JOB_ACTOR_INIT_VERSION: u32 = 1;
const SERVER_JOB_ACTOR_INIT_FRAME_BYTES: usize = 9;
const SERVER_JOB_ACTOR_DIAGNOSTICS_MAGIC: u32 = 0x534A_4144;
const SERVER_JOB_ACTOR_DIAGNOSTICS_VERSION: u32 = 1;

/// Rust-owned identity for one isolated browser server-job actor. This is kept
/// out of the TypeScript Worker broker: main Rust encodes it into an opaque init
/// frame and worker Rust decodes it before accepting job frames.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServerJobActorKind {
    Worldgen,
    LightStatus,
}

impl ServerJobActorKind {
    const fn tag(self) -> u8 {
        match self {
            Self::Worldgen => 1,
            Self::LightStatus => 2,
        }
    }

    fn from_tag(tag: u8) -> Result<Self, String> {
        match tag {
            1 => Ok(Self::Worldgen),
            2 => Ok(Self::LightStatus),
            _ => Err(format!("unknown server-job actor kind tag {tag}")),
        }
    }
}

pub fn encode_server_job_actor_init_frame(kind: ServerJobActorKind) -> Vec<u8> {
    let mut frame = Vec::with_capacity(SERVER_JOB_ACTOR_INIT_FRAME_BYTES);
    frame.extend_from_slice(&SERVER_JOB_ACTOR_INIT_MAGIC.to_le_bytes());
    frame.extend_from_slice(&SERVER_JOB_ACTOR_INIT_VERSION.to_le_bytes());
    frame.push(kind.tag());
    frame
}

pub fn decode_server_job_actor_init_frame(bytes: &[u8]) -> Result<ServerJobActorKind, String> {
    if bytes.len() != SERVER_JOB_ACTOR_INIT_FRAME_BYTES {
        return Err(format!(
            "server-job actor init frame has {} bytes, expected {SERVER_JOB_ACTOR_INIT_FRAME_BYTES}",
            bytes.len()
        ));
    }
    let magic = u32::from_le_bytes(bytes[0..4].try_into().expect("checked actor init length"));
    if magic != SERVER_JOB_ACTOR_INIT_MAGIC {
        return Err(format!(
            "server-job actor init magic {magic:#010x} does not match {SERVER_JOB_ACTOR_INIT_MAGIC:#010x}"
        ));
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().expect("checked actor init length"));
    if version != SERVER_JOB_ACTOR_INIT_VERSION {
        return Err(format!(
            "server-job actor init version {version} is unsupported; expected {SERVER_JOB_ACTOR_INIT_VERSION}"
        ));
    }
    ServerJobActorKind::from_tag(bytes[8])
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct GenerationCacheReport {
    pub(crate) requested_dependency_chunks: usize,
    pub(crate) cache_hits: usize,
    pub(crate) generated_dependency_chunks: usize,
    pub(crate) retained_dependency_chunks: usize,
}

#[cfg(mclone_vanilla_reference)]
impl From<OverworldFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: OverworldFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

impl From<SmallIslandFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: SmallIslandFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

impl From<AlphaFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: AlphaFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

impl From<BetaFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: BetaFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

impl From<McloneOverworldFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: McloneOverworldFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

impl From<ContinentalCandidateFeatureDependencyCacheReport> for GenerationCacheReport {
    fn from(report: ContinentalCandidateFeatureDependencyCacheReport) -> Self {
        Self {
            requested_dependency_chunks: report.requested_dependency_chunks,
            cache_hits: report.cache_hits,
            generated_dependency_chunks: report.generated_dependency_chunks,
            retained_dependency_chunks: report.retained_dependency_chunks,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct GenerationDiagnostics {
    pub(crate) cache_report: GenerationCacheReport,
    /// Only the Overworld generator currently exposes detailed phase timing.
    /// Cache diagnostics remain profile-neutral.
    pub(crate) overworld_timing: Option<OverworldFeatureBatchTiming>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct WorldGenerationBatchResult {
    pub(crate) chunks: BTreeMap<ChunkPos, GeneratedChunk>,
    pub(crate) retained_dependencies: BTreeMap<ChunkPos, MutableChunkBlockBuffer>,
    /// Present for dependency-bearing profiles. Target-only profiles do not
    /// manufacture zero-valued cache diagnostics.
    pub(crate) diagnostics: Option<GenerationDiagnostics>,
}

pub(crate) fn encode_worldgen_request(
    job_id: ChunkJobId,
    request: &GenerationExecutionRequest,
) -> Result<Vec<u8>, String> {
    let mut writer = FrameWriter::new(WORLDGEN_REQUEST_MAGIC);
    writer.write_u64(job_id.0);
    writer.write_generation_execution_request(request)?;
    Ok(writer.into_bytes())
}

pub(crate) fn decode_worldgen_response(bytes: &[u8]) -> Result<WorldgenJobFrame, String> {
    let mut reader = FrameReader::new(bytes, WORLDGEN_RESPONSE_MAGIC)?;
    let job_id = ChunkJobId(reader.read_u64()?);
    let descriptor = reader.read_world_generation_descriptor()?;
    let generated_chunks = reader.read_map("generated chunks", |reader| {
        let pos = reader.read_chunk_pos()?;
        let chunk = reader.read_generated_chunk()?;
        Ok((pos, chunk))
    })?;
    let retained_dependencies = reader.read_map("response dependencies", |reader| {
        let pos = reader.read_chunk_pos()?;
        let chunk = reader.read_mutable_chunk()?;
        Ok((pos, chunk))
    })?;
    let retained_dependency_positions =
        reader.read_vec("retained dependency positions", FrameReader::read_chunk_pos)?;
    let diagnostics = if reader.read_bool()? {
        let cache_report = reader.read_generation_cache_report()?;
        let overworld_timing = if reader.read_bool()? {
            Some(reader.read_feature_batch_timing()?)
        } else {
            None
        };
        Some(GenerationDiagnostics {
            cache_report,
            overworld_timing,
        })
    } else {
        None
    };
    reader.finish()?;
    Ok(WorldgenJobFrame {
        job_id,
        descriptor,
        generated_chunks,
        retained_dependencies,
        retained_dependency_positions,
        diagnostics,
    })
}

pub fn compute_worldgen_job_frame(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut reader = FrameReader::new(bytes, WORLDGEN_REQUEST_MAGIC)?;
    let job_id = ChunkJobId(reader.read_u64()?);
    let request = reader.read_generation_execution_request()?;
    reader.finish()?;

    let descriptor = request.descriptor();
    let targets = request.requested_outputs().to_vec();
    let mut executor = WorldGenerationExecutor::default();
    let result = executor.execute(request)?;

    // Stateless path: the cache started empty, so every retained column is new this
    // job and the response subset is the whole retained set (matches the legacy
    // full response and the native `mpsc` worker's full set).
    encode_worldgen_response(job_id, descriptor, result, &BTreeSet::new(), &targets)
}

#[derive(Debug, Default)]
pub(crate) struct WorldGenerationExecutor {
    #[cfg(mclone_vanilla_reference)]
    overworld_cache: OverworldFeatureDependencyCache,
    small_island_cache: SmallIslandFeatureDependencyCache,
    mclone_overworld_cache: McloneOverworldFeatureDependencyCache,
    mclone_overworld_v2_cache: Option<ContinentalCandidateFeatureDependencyCache>,
    mclone_overworld_v3_generator: Option<McloneOverworldV3ExactGenerator>,
    alpha_cache: AlphaFeatureDependencyCache,
    beta_cache: BetaFeatureDependencyCache,
}

impl WorldGenerationExecutor {
    pub(crate) fn clear(&mut self) {
        #[cfg(mclone_vanilla_reference)]
        self.overworld_cache.clear();
        self.small_island_cache.clear();
        self.mclone_overworld_cache.clear();
        self.mclone_overworld_v2_cache = None;
        self.mclone_overworld_v3_generator = None;
        self.alpha_cache.clear();
        self.beta_cache.clear();
    }

    pub(crate) fn resident_positions(&self, profile: WorldGenerationProfile) -> BTreeSet<ChunkPos> {
        match profile {
            #[cfg(mclone_vanilla_reference)]
            WorldGenerationProfile::Overworld => self.overworld_cache.resident_positions(),
            #[cfg(not(mclone_vanilla_reference))]
            WorldGenerationProfile::Overworld => BTreeSet::new(),
            WorldGenerationProfile::SmallIslandV1 => self.small_island_cache.resident_positions(),
            WorldGenerationProfile::McloneOverworldV1 => {
                self.mclone_overworld_cache.resident_positions()
            }
            WorldGenerationProfile::McloneOverworldV2 => BTreeSet::new(),
            WorldGenerationProfile::McloneOverworldV3 => BTreeSet::new(),
            WorldGenerationProfile::AlphaV1 { .. } => self.alpha_cache.resident_positions(),
            WorldGenerationProfile::BetaV1 => self.beta_cache.resident_positions(),
            WorldGenerationProfile::FlatGrassV1
            | WorldGenerationProfile::TopologyProbeV1
            | WorldGenerationProfile::AuthoredOnly { .. } => BTreeSet::new(),
        }
    }

    pub(crate) fn retained_chunk_count(&self, profile: WorldGenerationProfile) -> usize {
        match profile {
            #[cfg(mclone_vanilla_reference)]
            WorldGenerationProfile::Overworld => self.overworld_cache.retained_chunk_count(),
            #[cfg(not(mclone_vanilla_reference))]
            WorldGenerationProfile::Overworld => 0,
            WorldGenerationProfile::SmallIslandV1 => self.small_island_cache.retained_chunk_count(),
            WorldGenerationProfile::McloneOverworldV1 => {
                self.mclone_overworld_cache.retained_chunk_count()
            }
            WorldGenerationProfile::McloneOverworldV2 => {
                self.mclone_overworld_v2_cache.as_ref().map_or(
                    0,
                    ContinentalCandidateFeatureDependencyCache::retained_chunk_count,
                )
            }
            WorldGenerationProfile::McloneOverworldV3 => 0,
            WorldGenerationProfile::AlphaV1 { .. } => self.alpha_cache.retained_chunk_count(),
            WorldGenerationProfile::BetaV1 => self.beta_cache.retained_chunk_count(),
            WorldGenerationProfile::FlatGrassV1
            | WorldGenerationProfile::TopologyProbeV1
            | WorldGenerationProfile::AuthoredOnly { .. } => 0,
        }
    }

    pub(crate) fn execute(
        &mut self,
        request: GenerationExecutionRequest,
    ) -> Result<WorldGenerationBatchResult, String> {
        let descriptor = request.descriptor();
        descriptor.profile.validate_availability()?;
        let declared_plan = request.plan.plan();
        let targets = request.plan.requested_outputs;
        let mut seen_requirements = BTreeSet::new();
        for input in &request.seeded_inputs {
            if !declared_plan.prerequisites().contains(&input.requirement) {
                return Err(format!(
                    "{} input ({}, {}) at {:?} was not declared by its generation plan",
                    descriptor.profile.label(),
                    input.requirement.pos.x,
                    input.requirement.pos.z,
                    input.requirement.status
                ));
            }
            if !seen_requirements.insert(input.requirement) {
                return Err(format!(
                    "{} received duplicate input ({}, {}) at {:?}",
                    descriptor.profile.label(),
                    input.requirement.pos.x,
                    input.requirement.pos.z,
                    input.requirement.status
                ));
            }
        }
        let dependencies = request
            .seeded_inputs
            .into_iter()
            .map(GenerationInput::into_chunk_blocks)
            .collect::<Vec<_>>();

        match descriptor.profile {
            #[cfg(not(mclone_vanilla_reference))]
            WorldGenerationProfile::Overworld => {
                Err(mclone_worldgen::VANILLA_OVERWORLD_REFERENCE_UNAVAILABLE.to_owned())
            }
            #[cfg(mclone_vanilla_reference)]
            WorldGenerationProfile::Overworld => {
                let result = self
                    .overworld_cache
                    .generate_features_chunks_with_dependencies(
                        descriptor.seed,
                        targets.iter().copied(),
                        dependencies,
                    );
                Ok(WorldGenerationBatchResult {
                    chunks: result.chunks,
                    retained_dependencies: result.retained_dependencies,
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report: result.cache_report.into(),
                        overworld_timing: Some(result.timing),
                    }),
                })
            }
            WorldGenerationProfile::FlatGrassV1 => {
                if !dependencies.is_empty() {
                    return Err(format!(
                        "flat-grass-v1 is target-only but received {} dependency chunks",
                        dependencies.len()
                    ));
                }
                let chunks = targets
                    .iter()
                    .copied()
                    .map(|pos| (pos, generate_flat_grass_chunk(pos.x, pos.z)))
                    .collect();
                Ok(WorldGenerationBatchResult {
                    chunks,
                    retained_dependencies: BTreeMap::new(),
                    diagnostics: None,
                })
            }
            WorldGenerationProfile::TopologyProbeV1 => {
                let source = TopologyProbeSource::new(descriptor.seed, descriptor.topology)?;
                let mut retained_dependencies = dependencies
                    .into_iter()
                    .map(|chunk| (ChunkPos::new(chunk.chunk_x, chunk.chunk_z), chunk))
                    .collect::<BTreeMap<_, _>>();
                for requirement in declared_plan.prerequisites() {
                    retained_dependencies
                        .entry(requirement.pos)
                        .or_insert_with(|| source.generate_buffer(requirement.pos));
                }
                Ok(WorldGenerationBatchResult {
                    chunks: source.generate_chunks(targets.iter().copied()),
                    retained_dependencies,
                    diagnostics: None,
                })
            }
            WorldGenerationProfile::SmallIslandV1 => {
                let result = self
                    .small_island_cache
                    .generate_features_chunks_with_dependencies(
                        descriptor.seed,
                        targets.iter().copied(),
                        dependencies,
                    );
                Ok(WorldGenerationBatchResult {
                    chunks: result.chunks,
                    retained_dependencies: result.retained_dependencies,
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report: result.cache_report.into(),
                        overworld_timing: None,
                    }),
                })
            }
            WorldGenerationProfile::McloneOverworldV1 => {
                let topology =
                    McloneOverworldSamplingTopology::from_horizontal_topology(descriptor.topology)?;
                let result = self
                    .mclone_overworld_cache
                    .generate_features_chunks_with_topology_and_dependencies(
                        descriptor.seed,
                        topology,
                        targets.iter().copied(),
                        dependencies,
                    );
                Ok(WorldGenerationBatchResult {
                    chunks: result.chunks,
                    retained_dependencies: result.retained_dependencies,
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report: result.cache_report.into(),
                        overworld_timing: None,
                    }),
                })
            }
            WorldGenerationProfile::McloneOverworldV2 => {
                if !dependencies.is_empty() {
                    return Err(format!(
                        "mclone-overworld-v2 owns internal surface dependencies but received {} seeded chunks",
                        dependencies.len()
                    ));
                }
                if self
                    .mclone_overworld_v2_cache
                    .as_ref()
                    .is_none_or(|cache| cache.generator().seed() != descriptor.seed)
                {
                    self.mclone_overworld_v2_cache = Some(
                        ContinentalCandidateFeatureDependencyCache::new(descriptor.seed),
                    );
                }
                let cache = self
                    .mclone_overworld_v2_cache
                    .as_mut()
                    .expect("V2 cache initialized above");
                let (chunks, report) = cache.generate_features_chunks(targets.iter().copied());
                let cache_report = GenerationCacheReport::from(report);
                Ok(WorldGenerationBatchResult {
                    chunks,
                    retained_dependencies: BTreeMap::new(),
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report,
                        overworld_timing: None,
                    }),
                })
            }
            WorldGenerationProfile::McloneOverworldV3 => {
                if !dependencies.is_empty() {
                    return Err(format!(
                        "mclone-overworld-v3 is target-only but received {} dependency chunks",
                        dependencies.len()
                    ));
                }
                if self
                    .mclone_overworld_v3_generator
                    .as_ref()
                    .is_none_or(|generator| generator.seed() != descriptor.seed)
                {
                    self.mclone_overworld_v3_generator =
                        Some(McloneOverworldV3ExactGenerator::new(descriptor.seed));
                }
                let generator = self
                    .mclone_overworld_v3_generator
                    .as_ref()
                    .expect("V3 exact generator initialized above");
                let chunks = targets
                    .iter()
                    .copied()
                    .map(|pos| (pos, generator.generate_chunk(pos.x, pos.z)))
                    .collect();
                Ok(WorldGenerationBatchResult {
                    chunks,
                    retained_dependencies: BTreeMap::new(),
                    diagnostics: None,
                })
            }
            WorldGenerationProfile::AlphaV1 { winter } => {
                let result = self.alpha_cache.generate_features_chunks_with_dependencies(
                    descriptor.seed,
                    winter,
                    targets.iter().copied(),
                    dependencies,
                );
                Ok(WorldGenerationBatchResult {
                    chunks: result.chunks,
                    retained_dependencies: result.retained_dependencies,
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report: result.cache_report.into(),
                        overworld_timing: None,
                    }),
                })
            }
            WorldGenerationProfile::BetaV1 => {
                let result = self.beta_cache.generate_features_chunks_with_dependencies(
                    descriptor.seed,
                    targets.iter().copied(),
                    dependencies,
                );
                Ok(WorldGenerationBatchResult {
                    chunks: result.chunks,
                    retained_dependencies: result.retained_dependencies,
                    diagnostics: Some(GenerationDiagnostics {
                        cache_report: result.cache_report.into(),
                        overworld_timing: None,
                    }),
                })
            }
            WorldGenerationProfile::AuthoredOnly { .. } => Err(
                "authored-only missing chunks must bypass the procedural worldgen worker"
                    .to_owned(),
            ),
        }
    }
}

/// 069 Stage 1: encode the request as a *delta* against the web worker's resident
/// dependency mirror. `reset` clears the worker mirror and adopts `generation`
/// (first job / post-failure full resync — every dependency the scheduler holds
/// ships as an `upsert`); a non-reset delta carries `generation` for the worker's
/// desync tripwire and only the dependency columns the worker does not already
/// hold. No eviction list is needed: the worker's dependency cache auto-retains
/// to each job's plan (`generate_features_chunks_with_dependencies`), so it bounds
/// its own memory, and the mailbox shadow is corrected from the response's
/// retained set. Dependency buffers are deterministic functions of `(seed, pos)`
/// and are never feature-mutated, so any column the worker is missing is
/// regenerated byte-identically — the delta only changes transport, never output.
pub(crate) fn encode_worldgen_delta_request(
    job_id: ChunkJobId,
    generation: u64,
    reset: bool,
    request: &GenerationExecutionRequest,
) -> Result<Vec<u8>, String> {
    let mut writer = FrameWriter::new(WORLDGEN_DELTA_REQUEST_MAGIC);
    writer.write_u64(job_id.0);
    writer.write_u64(generation);
    writer.write_bool(reset);
    writer.write_generation_execution_request(request)?;
    Ok(writer.into_bytes())
}

/// 069 Stage 2: a retained dependency column is shipped back in the response only
/// if it is **new to the worker this job** (so the scheduler can store it for
/// future re-seeds — it was a cache miss or freshly upserted column the scheduler
/// may not already hold) **or** within the **light-neighbour ring** of a target
/// (so `PendingLightStatus::from_feature_publication` produces byte-identical
/// `neighbor_blocks` straight from the response, with no dependence on the
/// eviction-prone scheduler holders). Columns that were already resident in the
/// worker mirror *and* outside every target's light ring are not re-shipped — the
/// scheduler already holds them (or regenerates them deterministically). On the
/// stateless full-frame path `resident_before` is empty, so this is the whole
/// retained set.
fn worldgen_response_subset_positions(
    retained: &BTreeMap<ChunkPos, MutableChunkBlockBuffer>,
    resident_before: &BTreeSet<ChunkPos>,
    targets: &[ChunkPos],
    topology: HorizontalTopology,
) -> Vec<ChunkPos> {
    retained
        .keys()
        .copied()
        .filter(|pos| {
            !resident_before.contains(pos)
                || targets.iter().any(|target| {
                    topology.canonicalize_chunk(*target) == topology.canonicalize_chunk(*pos)
                        || provisional_light_neighbor_lift(topology, *target, *pos).is_some()
                })
        })
        .collect()
}

fn encode_worldgen_response(
    job_id: ChunkJobId,
    descriptor: WorldGenerationDescriptor,
    result: WorldGenerationBatchResult,
    resident_before: &BTreeSet<ChunkPos>,
    targets: &[ChunkPos],
) -> Result<Vec<u8>, String> {
    let subset_positions = worldgen_response_subset_positions(
        &result.retained_dependencies,
        resident_before,
        targets,
        descriptor.topology,
    );

    let mut writer = FrameWriter::new(WORLDGEN_RESPONSE_MAGIC);
    writer.write_u64(job_id.0);
    writer.write_world_generation_descriptor(descriptor);
    writer.write_len("generated chunks", result.chunks.len())?;
    for (pos, chunk) in &result.chunks {
        writer.write_chunk_pos(*pos);
        writer.write_generated_chunk(chunk)?;
    }
    // Response-dependency subset (buffers): only the columns the main side needs to
    // consume — new-to-worker columns for holder storage + the targets' light ring.
    writer.write_len("response dependencies", subset_positions.len())?;
    for pos in &subset_positions {
        let dependency = result
            .retained_dependencies
            .get(pos)
            .expect("subset position must be present in retained dependencies");
        writer.write_chunk_pos(*pos);
        writer.write_mutable_chunk(dependency)?;
    }
    // Full retained positions (positions only) for the main-side mirror shadow.
    writer.write_len(
        "retained dependency positions",
        result.retained_dependencies.len(),
    )?;
    for pos in result.retained_dependencies.keys() {
        writer.write_chunk_pos(*pos);
    }
    writer.write_bool(result.diagnostics.is_some());
    if let Some(diagnostics) = result.diagnostics {
        writer.write_generation_cache_report(diagnostics.cache_report);
        writer.write_bool(diagnostics.overworld_timing.is_some());
        if let Some(timing) = diagnostics.overworld_timing {
            writer.write_feature_batch_timing(timing)?;
        }
    }
    Ok(writer.into_bytes())
}

/// 069 Stage 1: the web worldgen worker's resident session. Mirrors the 067
/// Stage 4 `WebRenderCompilerSession` resident-mirror discipline: one
/// profile-neutral dependency executor held across jobs (instead of a fresh
/// cache per job, as the stateless
/// [`compute_worldgen_job_frame`] free function and the native `mpsc` worker
/// still do) plus a `mirror_generation` epoch for the desync tripwire. Each job
/// applies its request delta to the resident cache, then generates from it, so
/// cache hits on the overlapping dependency neighbourhood avoid both the
/// re-serialization in and the regeneration of those columns.
#[derive(Debug, Default)]
pub struct WorldgenJobSession {
    executor: WorldGenerationExecutor,
    descriptor: Option<WorldGenerationDescriptor>,
    mirror_generation: Option<u64>,
    last_delta_upsert_count: usize,
    last_delta_reset: bool,
}

impl WorldgenJobSession {
    pub fn new() -> Self {
        Self::default()
    }

    /// Apply a [`encode_worldgen_delta_request`] frame to the resident dependency
    /// mirror and generate the job from it, returning the worldgen response frame.
    /// A `reset` delta clears the mirror and adopts the delta's generation; a
    /// non-reset delta whose generation does not match the resident mirror's is a
    /// desync (e.g. a worker that silently lost its mirror) and is rejected loudly
    /// rather than generated against a partial mirror — the 067 Stage 4 desync
    /// tripwire. The response (069 Stage 2) ships only the dependency columns that
    /// became resident this job plus the targets' light ring; the resident mirror
    /// before this job determines that subset.
    pub fn compute_delta_job_frame(&mut self, bytes: &[u8]) -> Result<Vec<u8>, String> {
        let mut reader = FrameReader::new(bytes, WORLDGEN_DELTA_REQUEST_MAGIC)?;
        let job_id = ChunkJobId(reader.read_u64()?);
        let generation = reader.read_u64()?;
        let reset = reader.read_bool()?;
        let request = reader.read_generation_execution_request()?;
        reader.finish()?;
        let descriptor = request.descriptor();
        let targets = request.requested_outputs().to_vec();
        let upsert_count = request.seeded_inputs.len();

        if reset {
            self.executor.clear();
            self.descriptor = Some(descriptor);
            self.mirror_generation = Some(generation);
        } else if self.mirror_generation != Some(generation) {
            return Err(format!(
                "worldgen worker mirror desync: delta generation {generation} does not match \
                 resident mirror generation {:?}; a reset delta (full resync) is required",
                self.mirror_generation
            ));
        } else if self.descriptor != Some(descriptor) {
            return Err(format!(
                "worldgen worker descriptor changed from {:?} to {descriptor:?} without a reset",
                self.descriptor
            ));
        }

        self.last_delta_upsert_count = upsert_count;
        self.last_delta_reset = reset;

        // Snapshot what the mirror held before this job; the response ships only the
        // columns that become resident this job (plus the light ring) — see
        // `worldgen_response_subset_positions`.
        let resident_before = self.executor.resident_positions(descriptor.profile);

        let result = self.executor.execute(request)?;

        encode_worldgen_response(job_id, descriptor, result, &resident_before, &targets)
    }

    /// Number of dependency columns currently resident in the worker mirror
    /// (bounded to the last job's plan by the cache's own retain step).
    pub fn mirror_chunk_count(&self) -> usize {
        self.descriptor.map_or(0, |descriptor| {
            self.executor.retained_chunk_count(descriptor.profile)
        })
    }

    /// The resident mirror's adopted generation, or `None` before the first
    /// reset delta.
    pub const fn mirror_generation(&self) -> Option<u64> {
        self.mirror_generation
    }

    /// Generator identity adopted by the most recent reset delta.
    pub const fn descriptor(&self) -> Option<WorldGenerationDescriptor> {
        self.descriptor
    }

    /// Dependency columns shipped as upserts on the most recent delta.
    pub const fn last_delta_upsert_count(&self) -> usize {
        self.last_delta_upsert_count
    }

    /// Whether the most recent delta was a full-resync reset.
    pub const fn last_delta_was_reset(&self) -> bool {
        self.last_delta_reset
    }
}

pub(crate) fn encode_light_status_request(
    batch: PendingLightStatusBatch,
) -> Result<Vec<u8>, String> {
    let mut writer = FrameWriter::new(LIGHT_REQUEST_MAGIC);
    let (statuses, input_chunks) = batch.into_parts();
    writer.write_len("light input chunks", input_chunks.len())?;
    for (pos, blocks) in &input_chunks {
        writer.write_chunk_pos(*pos);
        writer.write_raw_block_ids("light input chunk blocks", blocks)?;
    }
    writer.write_len("light statuses", statuses.len())?;
    for status in &statuses {
        writer.write_pending_light_status_metadata(status)?;
    }
    Ok(writer.into_bytes())
}

pub(crate) fn encode_light_status_unload_request(
    positions: &[ChunkPos],
) -> Result<Vec<u8>, String> {
    let mut writer = FrameWriter::new(LIGHT_UNLOAD_REQUEST_MAGIC);
    writer.write_len("light unload positions", positions.len())?;
    for pos in positions {
        writer.write_chunk_pos(*pos);
    }
    Ok(writer.into_bytes())
}

#[derive(Debug)]
pub(crate) struct LightStatusJobFrame {
    pub(crate) completed: Vec<CompletedLightStatus>,
    pub(crate) retained_chunk_count: usize,
}

pub(crate) fn decode_light_status_response(bytes: &[u8]) -> Result<LightStatusJobFrame, String> {
    let mut reader = FrameReader::new(bytes, LIGHT_RESPONSE_MAGIC)?;
    let completed = reader.read_vec(
        "completed light statuses",
        FrameReader::read_completed_light_status,
    )?;
    let retained_chunk_count = reader.read_len("retained light chunks")?;
    reader.finish()?;
    Ok(LightStatusJobFrame {
        completed,
        retained_chunk_count,
    })
}

pub fn compute_light_status_job_frame(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let batch = decode_light_status_request(bytes)?;
    let mut light_state = RetainedInitialLightState::new();
    compute_light_status_batch_frame(&mut light_state, batch)
}

fn decode_light_status_request(bytes: &[u8]) -> Result<PendingLightStatusBatch, String> {
    let mut reader = FrameReader::new(bytes, LIGHT_REQUEST_MAGIC)?;
    let input_chunks = reader.read_map("light input chunks", |reader| {
        let pos = reader.read_chunk_pos()?;
        let blocks: Arc<[RawBlockId]> = reader
            .read_raw_block_ids("light input chunk blocks")?
            .into();
        Ok((pos, blocks))
    })?;
    let statuses = reader.read_vec("light statuses", |reader| {
        reader.read_pending_light_status_metadata(&input_chunks)
    })?;
    reader.finish()?;
    Ok(PendingLightStatusBatch::from_shared_parts(
        statuses,
        input_chunks,
    ))
}

fn decode_light_status_unload_request(bytes: &[u8]) -> Result<Vec<ChunkPos>, String> {
    let mut reader = FrameReader::new(bytes, LIGHT_UNLOAD_REQUEST_MAGIC)?;
    let positions = reader.read_vec("light unload positions", FrameReader::read_chunk_pos)?;
    reader.finish()?;
    Ok(positions)
}

fn compute_light_status_batch_frame(
    light_state: &mut RetainedInitialLightState,
    batch: PendingLightStatusBatch,
) -> Result<Vec<u8>, String> {
    let completed = CompletedLightStatus::from_batch(light_state, batch);
    encode_light_status_response(completed, light_state.retained_chunk_count())
}

fn encode_light_status_response(
    completed: Vec<CompletedLightStatus>,
    retained_chunk_count: usize,
) -> Result<Vec<u8>, String> {
    let mut writer = FrameWriter::new(LIGHT_RESPONSE_MAGIC);
    writer.write_len("completed light statuses", completed.len())?;
    for status in &completed {
        writer.write_completed_light_status(status)?;
    }
    writer.write_len("retained light chunks", retained_chunk_count)?;
    Ok(writer.into_bytes())
}

fn compute_light_status_actor_frame(
    light_state: &mut RetainedInitialLightState,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let magic = bytes
        .get(0..4)
        .ok_or_else(|| "light-status job frame ended before its magic".to_owned())?;
    let magic = u32::from_le_bytes(magic.try_into().expect("checked light frame magic length"));
    match magic {
        LIGHT_REQUEST_MAGIC => {
            let batch = decode_light_status_request(bytes)?;
            compute_light_status_batch_frame(light_state, batch)
        }
        LIGHT_UNLOAD_REQUEST_MAGIC => {
            let positions = decode_light_status_unload_request(bytes)?;
            light_state.evict_chunks(&positions);
            encode_light_status_response(Vec::new(), light_state.retained_chunk_count())
        }
        _ => Err(format!(
            "unknown light-status actor frame magic {magic:#010x}"
        )),
    }
}

#[derive(Debug)]
enum ServerJobActorState {
    Worldgen(WorldgenJobSession),
    LightStatus(RetainedInitialLightState),
}

/// One worker-resident server-job actor behind the domain-blind browser broker.
///
/// The actor owns lane selection, the resident worldgen mirror, dispatch,
/// failure accounting, and shutdown state. Browser TypeScript only forwards the
/// opaque init/request/result bytes between isolated Wasm heaps.
#[derive(Debug)]
pub struct ServerJobActor {
    kind: ServerJobActorKind,
    state: Option<ServerJobActorState>,
    completed_frame_count: u64,
    failed_frame_count: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServerJobActorDiagnostics {
    pub kind: ServerJobActorKind,
    pub shutdown: bool,
    pub completed_frame_count: u64,
    pub failed_frame_count: u64,
    pub resident_worldgen_mirror_chunk_count: usize,
    pub last_worldgen_delta_upsert_count: usize,
    pub resident_light_chunk_count: usize,
}

impl ServerJobActor {
    pub fn new(kind: ServerJobActorKind) -> Self {
        let state = match kind {
            ServerJobActorKind::Worldgen => {
                ServerJobActorState::Worldgen(WorldgenJobSession::new())
            }
            ServerJobActorKind::LightStatus => {
                ServerJobActorState::LightStatus(RetainedInitialLightState::new())
            }
        };
        Self {
            kind,
            state: Some(state),
            completed_frame_count: 0,
            failed_frame_count: 0,
        }
    }

    pub fn from_init_frame(frame: &[u8]) -> Result<Self, String> {
        decode_server_job_actor_init_frame(frame).map(Self::new)
    }

    pub fn compute_frame(&mut self, frame: &[u8]) -> Result<Vec<u8>, String> {
        let result = match self.state.as_mut() {
            Some(ServerJobActorState::Worldgen(session)) => session.compute_delta_job_frame(frame),
            Some(ServerJobActorState::LightStatus(light_state)) => {
                compute_light_status_actor_frame(light_state, frame)
            }
            None => Err("server-job actor is shut down".to_owned()),
        };
        match result {
            Ok(response) => {
                self.completed_frame_count = self.completed_frame_count.saturating_add(1);
                Ok(response)
            }
            Err(error) => {
                self.failed_frame_count = self.failed_frame_count.saturating_add(1);
                Err(error)
            }
        }
    }

    pub fn diagnostics(&self) -> ServerJobActorDiagnostics {
        let (
            resident_worldgen_mirror_chunk_count,
            last_worldgen_delta_upsert_count,
            resident_light_chunk_count,
        ) = match self.state.as_ref() {
            Some(ServerJobActorState::Worldgen(session)) => (
                session.mirror_chunk_count(),
                session.last_delta_upsert_count(),
                0,
            ),
            Some(ServerJobActorState::LightStatus(light_state)) => {
                (0, 0, light_state.retained_chunk_count())
            }
            None => (0, 0, 0),
        };
        ServerJobActorDiagnostics {
            kind: self.kind,
            shutdown: self.state.is_none(),
            completed_frame_count: self.completed_frame_count,
            failed_frame_count: self.failed_frame_count,
            resident_worldgen_mirror_chunk_count,
            last_worldgen_delta_upsert_count,
            resident_light_chunk_count,
        }
    }

    /// Encode actor-owned diagnostics without exposing their domain fields to
    /// the TypeScript broker.
    pub fn diagnostics_frame(&self) -> Vec<u8> {
        let diagnostics = self.diagnostics();
        let mut frame = Vec::with_capacity(50);
        frame.extend_from_slice(&SERVER_JOB_ACTOR_DIAGNOSTICS_MAGIC.to_le_bytes());
        frame.extend_from_slice(&SERVER_JOB_ACTOR_DIAGNOSTICS_VERSION.to_le_bytes());
        frame.push(diagnostics.kind.tag());
        frame.push(u8::from(diagnostics.shutdown));
        frame.extend_from_slice(&diagnostics.completed_frame_count.to_le_bytes());
        frame.extend_from_slice(&diagnostics.failed_frame_count.to_le_bytes());
        frame.extend_from_slice(
            &u64::try_from(diagnostics.resident_worldgen_mirror_chunk_count)
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        frame.extend_from_slice(
            &u64::try_from(diagnostics.last_worldgen_delta_upsert_count)
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        frame.extend_from_slice(
            &u64::try_from(diagnostics.resident_light_chunk_count)
                .unwrap_or(u64::MAX)
                .to_le_bytes(),
        );
        frame
    }

    pub fn shutdown(&mut self) {
        self.state = None;
    }
}

pub(crate) struct WorldgenJobFrame {
    pub(crate) job_id: ChunkJobId,
    pub(crate) descriptor: WorldGenerationDescriptor,
    pub(crate) generated_chunks: BTreeMap<ChunkPos, GeneratedChunk>,
    /// 069 Stage 2: the *response-dependency subset* the worker actually shipped —
    /// the dependency columns new to the worker this job (for the scheduler's
    /// holder storage) plus the targets' light-neighbour ring (so light is
    /// byte-identical without sourcing from the eviction-prone holders). On the
    /// stateless full-frame path (and the native `mpsc` worker) this is the whole
    /// retained set. The scheduler feeds it to both `mark_dependency_ready` and
    /// `from_feature_publication`; both are satisfied because it contains the ring.
    pub(crate) retained_dependencies: BTreeMap<ChunkPos, MutableChunkBlockBuffer>,
    /// 069 Stage 2: the *full* set of dependency positions the worker mirror holds
    /// after this job (positions only, ~8 B each). The web mailbox uses this to
    /// correct its mirror shadow to the worker's authoritative retained set even
    /// though the buffers above are only a subset.
    pub(crate) retained_dependency_positions: Vec<ChunkPos>,
    pub(crate) diagnostics: Option<GenerationDiagnostics>,
}

struct FrameWriter {
    bytes: Vec<u8>,
}

impl FrameWriter {
    fn new(magic: u32) -> Self {
        let mut writer = Self { bytes: Vec::new() };
        writer.write_u32(magic);
        writer.write_u32(JOB_FRAME_VERSION);
        writer
    }

    fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    fn write_bool(&mut self, value: bool) {
        self.write_u8(u8::from(value));
    }

    fn write_u8(&mut self, value: u8) {
        self.bytes.push(value);
    }

    fn write_i32(&mut self, value: i32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_i64(&mut self, value: i64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_u128(&mut self, value: u128) {
        self.bytes.extend_from_slice(&value.to_le_bytes());
    }

    fn write_len(&mut self, field: &str, len: usize) -> Result<(), String> {
        let len = u32::try_from(len).map_err(|_| format!("{field} length {len} exceeds u32"))?;
        self.write_u32(len);
        Ok(())
    }

    fn write_bytes(&mut self, field: &str, bytes: &[u8]) -> Result<(), String> {
        self.write_len(field, bytes.len())?;
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn write_raw_block_ids(&mut self, field: &str, blocks: &[RawBlockId]) -> Result<(), String> {
        self.write_len(field, blocks.len())?;
        for block in blocks {
            self.bytes.extend_from_slice(&block.to_le_bytes());
        }
        Ok(())
    }

    fn write_string(&mut self, field: &str, value: &str) -> Result<(), String> {
        self.write_bytes(field, value.as_bytes())
    }

    fn write_chunk_pos(&mut self, pos: ChunkPos) {
        self.write_i32(pos.x);
        self.write_i32(pos.z);
    }

    fn write_world_generation_descriptor(&mut self, descriptor: WorldGenerationDescriptor) {
        self.write_u8(descriptor.profile.codec_tag());
        self.write_i64(descriptor.seed);
        self.write_axis_topology(descriptor.topology.x);
        self.write_axis_topology(descriptor.topology.z);
    }

    fn write_axis_topology(&mut self, topology: AxisTopology) {
        match topology {
            AxisTopology::Unbounded => self.write_u8(0),
            AxisTopology::Finite {
                minimum_chunk,
                maximum_chunk_exclusive,
            } => {
                self.write_u8(1);
                self.write_i32(minimum_chunk);
                self.write_i32(maximum_chunk_exclusive);
            }
            AxisTopology::Periodic {
                minimum_chunk,
                period_chunks,
            } => {
                self.write_u8(2);
                self.write_i32(minimum_chunk);
                self.write_u32(period_chunks);
            }
        }
    }

    fn write_chunk_status(&mut self, status: ChunkStatus) {
        self.write_u8(match status {
            ChunkStatus::Terrain => 0,
            ChunkStatus::Surface => 1,
            ChunkStatus::Features => 2,
            ChunkStatus::Light => 3,
            ChunkStatus::Full => 4,
            ChunkStatus::StructureStarts => 5,
            ChunkStatus::StructureReferences => 6,
        });
    }

    fn write_generation_execution_request(
        &mut self,
        request: &GenerationExecutionRequest,
    ) -> Result<(), String> {
        self.write_world_generation_descriptor(request.descriptor());
        self.write_len(
            "worldgen requested outputs",
            request.requested_outputs().len(),
        )?;
        for output in request.requested_outputs() {
            self.write_chunk_pos(*output);
        }
        self.write_len("worldgen seeded inputs", request.seeded_inputs.len())?;
        for input in &request.seeded_inputs {
            self.write_chunk_pos(input.requirement.pos);
            self.write_chunk_status(input.requirement.status);
            match &input.artifact {
                GenerationInputArtifact::ChunkBlocks(chunk) => {
                    self.write_u8(0);
                    self.write_mutable_chunk(chunk)?;
                }
            }
        }
        Ok(())
    }

    fn write_tick(&mut self, tick: &ScheduledTick) -> Result<(), String> {
        self.write_i32(tick.x);
        self.write_i32(tick.y);
        self.write_i32(tick.z);
        self.write_string("scheduled tick target", &tick.target)?;
        self.write_i32(tick.delay);
        Ok(())
    }

    fn write_tick_record(&mut self, tick: &ScheduledTickRecord) -> Result<(), String> {
        self.write_i32(tick.pos.x);
        self.write_i32(tick.pos.y);
        self.write_i32(tick.pos.z);
        self.write_string("scheduled tick target", &tick.target)?;
        self.write_i32(tick.delay);
        Ok(())
    }

    fn write_ticks(&mut self, field: &str, ticks: &[ScheduledTick]) -> Result<(), String> {
        self.write_len(field, ticks.len())?;
        for tick in ticks {
            self.write_tick(tick)?;
        }
        Ok(())
    }

    fn write_tick_records(
        &mut self,
        field: &str,
        ticks: &[ScheduledTickRecord],
    ) -> Result<(), String> {
        self.write_len(field, ticks.len())?;
        for tick in ticks {
            self.write_tick_record(tick)?;
        }
        Ok(())
    }

    fn write_generated_chunk(&mut self, chunk: &GeneratedChunk) -> Result<(), String> {
        self.write_i32(chunk.chunk_x);
        self.write_i32(chunk.chunk_z);
        self.write_i32(chunk.min_y);
        self.write_i32(chunk.height);
        self.write_raw_block_ids("generated chunk blocks", chunk.blocks())?;
        self.write_len("generated chunk biomes", chunk.biomes().len())?;
        for biome in chunk.biomes() {
            self.write_i32(*biome);
        }
        self.write_ticks("generated chunk block ticks", chunk.block_ticks())?;
        self.write_ticks("generated chunk liquid ticks", chunk.liquid_ticks())?;
        Ok(())
    }

    fn write_mutable_chunk(&mut self, chunk: &MutableChunkBlockBuffer) -> Result<(), String> {
        self.write_i32(chunk.chunk_x);
        self.write_i32(chunk.chunk_z);
        self.write_i32(chunk.min_y);
        self.write_i32(chunk.height);
        self.write_raw_block_ids("mutable chunk blocks", &chunk.blocks)?;
        self.write_bool(chunk.has_primed_worldgen_heightmaps());
        let glow_faces = chunk.glow_lichen_faces().collect::<Vec<_>>();
        self.write_len("glow lichen faces", glow_faces.len())?;
        for (index, faces) in glow_faces {
            let index = u32::try_from(index)
                .map_err(|_| format!("glow lichen face index {index} exceeds u32"))?;
            self.write_u32(index);
            self.write_u8(faces);
        }
        self.write_ticks("mutable chunk block ticks", chunk.block_ticks())?;
        self.write_ticks("mutable chunk liquid ticks", chunk.liquid_ticks())?;
        Ok(())
    }

    fn write_snapshot(&mut self, snapshot: &ChunkSnapshot) -> Result<(), String> {
        let frame = encode_server_update(&ServerUpdate::ChunkSnapshot(snapshot.clone()))
            .map_err(|error| error.to_string())?;
        self.write_bytes("chunk snapshot", &frame)
    }

    fn write_light_section(&mut self, section: &PackedLightSection) -> Result<(), String> {
        self.write_i32(section.section_y);
        self.write_optional_light_layer("sky light layer", section.sky.as_deref())?;
        self.write_optional_light_layer("block light layer", section.block.as_deref())?;
        Ok(())
    }

    fn write_optional_light_layer(
        &mut self,
        field: &str,
        layer: Option<&[u8]>,
    ) -> Result<(), String> {
        self.write_bool(layer.is_some());
        if let Some(layer) = layer {
            self.write_bytes(field, layer)?;
        }
        Ok(())
    }

    fn write_pending_light_status_metadata(
        &mut self,
        status: &PendingLightStatus,
    ) -> Result<(), String> {
        self.write_u64(status.token.id);
        self.write_chunk_pos(status.pos);
        self.write_snapshot(&status.feature_snapshot)?;
        self.write_tick_records(
            "light status scheduled block ticks",
            &status.scheduled_block_ticks,
        )?;
        self.write_tick_records(
            "light status scheduled fluid ticks",
            &status.scheduled_fluid_ticks,
        )?;
        self.write_len(
            "light status neighbor positions",
            status.neighbor_blocks().len(),
        )?;
        for (pos, _) in status.neighbor_blocks() {
            self.write_chunk_pos(*pos);
        }
        Ok(())
    }

    fn write_completed_light_status(
        &mut self,
        status: &CompletedLightStatus,
    ) -> Result<(), String> {
        self.write_u64(status.token.id);
        self.write_chunk_pos(status.pos);
        self.write_snapshot(&status.feature_snapshot)?;
        self.write_tick_records(
            "completed light status scheduled block ticks",
            &status.scheduled_block_ticks,
        )?;
        self.write_tick_records(
            "completed light status scheduled fluid ticks",
            &status.scheduled_fluid_ticks,
        )?;
        self.write_len("completed light sections", status.light_sections.len())?;
        for section in &status.light_sections {
            self.write_light_section(section)?;
        }
        self.write_bool(status.batch_compute_leader);
        self.write_bool(status.cancelled);
        self.write_u128(status.compute_us);
        self.write_level_light_timing(status.timing);
        Ok(())
    }

    fn write_generation_cache_report(&mut self, report: GenerationCacheReport) {
        self.write_u64(report.requested_dependency_chunks as u64);
        self.write_u64(report.cache_hits as u64);
        self.write_u64(report.generated_dependency_chunks as u64);
        self.write_u64(report.retained_dependency_chunks as u64);
    }

    fn write_surface_fill_timing(&mut self, timing: SurfaceFillTiming) {
        self.write_u128(timing.chunk_alloc_us);
        self.write_u128(timing.noise_columns_us);
        self.write_u128(timing.terrain_fill_us);
        self.write_u64(timing.non_air_blocks_written as u64);
    }

    fn write_dependency_timing(&mut self, timing: OverworldDependencyGenerationTiming) {
        self.write_u128(timing.generator_setup_us);
        self.write_u128(timing.surface_fill_us);
        self.write_surface_fill_timing(timing.surface_fill);
        self.write_u128(timing.surface_bedrock_us);
        self.write_u128(timing.air_carvers_us);
        self.write_u128(timing.liquid_carvers_us);
        self.write_u128(timing.heightmap_prime_us);
    }

    fn write_feature_batch_timing(
        &mut self,
        timing: OverworldFeatureBatchTiming,
    ) -> Result<(), String> {
        self.write_u128(timing.seed_dependency_insert_us);
        self.write_u128(timing.plan_us);
        self.write_u128(timing.dependency_cache_hit_clone_us);
        self.write_u128(timing.dependency_generate_us);
        self.write_dependency_timing(timing.dependency_generation);
        self.write_u128(timing.dependency_insert_clone_us);
        self.write_u128(timing.dependency_retain_us);
        self.write_u128(timing.retained_dependency_clone_us);
        self.write_u128(timing.feature_region_init_us);
        self.write_u128(timing.feature_decoration_us);
        self.write_len(
            "feature decoration timing steps",
            timing.feature_decoration_steps.step_us.len(),
        )?;
        for step_us in timing.feature_decoration_steps.step_us {
            self.write_u128(step_us);
        }
        self.write_u128(timing.target_extract_us);
        Ok(())
    }

    fn write_level_light_timing(&mut self, timing: LevelLightComputationTiming) {
        self.write_u128(timing.total_us);
        self.write_u128(timing.world_init_us);
        self.write_u128(timing.active_sections_us);
        self.write_u128(timing.sky_source_scan_us);
        self.write_u128(timing.block_source_scan_us);
        self.write_u128(timing.engine_init_us);
        self.write_u128(timing.section_setup_us);
        self.write_u128(timing.section_status_update_us);
        self.write_u128(timing.sky_column_enable_us);
        self.write_u128(timing.sky_source_enqueue_us);
        self.write_u128(timing.block_source_enqueue_us);
        self.write_u64(timing.light_status_input_chunks as u64);
        self.write_u64(timing.light_status_inserted_chunks as u64);
        self.write_u64(timing.light_status_replaced_chunks as u64);
        self.write_u64(timing.light_status_unchanged_chunks as u64);
        self.write_u64(timing.changed_block_raw_checks as u64);
        self.write_u64(timing.changed_block_light_property_changes as u64);
        self.write_u64(timing.changed_block_opacity_changes as u64);
        self.write_u64(timing.changed_block_emission_changes as u64);
        self.write_u64(timing.changed_block_raw_only_changes as u64);
        self.write_u128(timing.changed_block_check_us);
        self.write_u128(timing.run_updates_us);
        self.write_u64(timing.run_update_iterations as u64);
        self.write_u64(timing.block_run_update_calls as u64);
        self.write_u64(timing.sky_run_update_calls as u64);
        self.write_u64(timing.block_run_update_processed_nodes as u64);
        self.write_u64(timing.sky_run_update_processed_nodes as u64);
        self.write_u64(timing.max_block_run_update_queue_before as u64);
        self.write_u64(timing.max_sky_run_update_queue_before as u64);
        self.write_u64(timing.final_block_run_update_queue_after as u64);
        self.write_u64(timing.final_sky_run_update_queue_after as u64);
        self.write_u128(timing.block_run_updates_us);
        self.write_u128(timing.sky_run_updates_us);
        self.write_u64(timing.sky_source_update_count as u64);
        self.write_u128(timing.sky_source_updates_us);
        self.write_u128(timing.block_run_update_graph_us);
        self.write_u128(timing.sky_run_update_graph_us);
        self.write_u128(timing.block_run_update_storage_swap_us);
        self.write_u128(timing.sky_run_update_storage_swap_us);
        self.write_u64(timing.block_run_update_affected_sections as u64);
        self.write_u64(timing.sky_run_update_affected_sections as u64);
        self.write_u128(timing.collect_sections_us);
    }
}

struct FrameReader<'a> {
    bytes: &'a [u8],
    offset: usize,
}

impl<'a> FrameReader<'a> {
    fn new(bytes: &'a [u8], expected_magic: u32) -> Result<Self, String> {
        let mut reader = Self { bytes, offset: 0 };
        let magic = reader.read_u32()?;
        if magic != expected_magic {
            return Err(format!(
                "unexpected job frame magic {magic:#010x}; expected {expected_magic:#010x}"
            ));
        }
        let version = reader.read_u32()?;
        if version != JOB_FRAME_VERSION {
            return Err(format!("unsupported job frame version {version}"));
        }
        Ok(reader)
    }

    fn finish(&self) -> Result<(), String> {
        if self.offset == self.bytes.len() {
            Ok(())
        } else {
            Err(format!(
                "job frame had {} trailing bytes",
                self.bytes.len() - self.offset
            ))
        }
    }

    fn read_exact(&mut self, len: usize) -> Result<&'a [u8], String> {
        let end = self
            .offset
            .checked_add(len)
            .ok_or_else(|| "job frame offset overflow".to_owned())?;
        if end > self.bytes.len() {
            return Err(format!(
                "job frame ended while reading {len} bytes at offset {}",
                self.offset
            ));
        }
        let slice = &self.bytes[self.offset..end];
        self.offset = end;
        Ok(slice)
    }

    fn read_bool(&mut self) -> Result<bool, String> {
        match self.read_u8()? {
            0 => Ok(false),
            1 => Ok(true),
            value => Err(format!("invalid bool byte {value}")),
        }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        Ok(self.read_exact(1)?[0])
    }

    fn read_i32(&mut self) -> Result<i32, String> {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(self.read_exact(4)?);
        Ok(i32::from_le_bytes(bytes))
    }

    fn read_u32(&mut self) -> Result<u32, String> {
        let mut bytes = [0; 4];
        bytes.copy_from_slice(self.read_exact(4)?);
        Ok(u32::from_le_bytes(bytes))
    }

    fn read_i64(&mut self) -> Result<i64, String> {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(self.read_exact(8)?);
        Ok(i64::from_le_bytes(bytes))
    }

    fn read_u64(&mut self) -> Result<u64, String> {
        let mut bytes = [0; 8];
        bytes.copy_from_slice(self.read_exact(8)?);
        Ok(u64::from_le_bytes(bytes))
    }

    fn read_u128(&mut self) -> Result<u128, String> {
        let mut bytes = [0; 16];
        bytes.copy_from_slice(self.read_exact(16)?);
        Ok(u128::from_le_bytes(bytes))
    }

    fn read_len(&mut self, field: &str) -> Result<usize, String> {
        usize::try_from(self.read_u32()?).map_err(|_| format!("{field} length exceeds usize"))
    }

    fn read_bytes(&mut self, field: &str) -> Result<Vec<u8>, String> {
        let len = self.read_len(field)?;
        Ok(self.read_exact(len)?.to_vec())
    }

    fn read_raw_block_ids(&mut self, field: &str) -> Result<Vec<RawBlockId>, String> {
        let len = self.read_len(field)?;
        let byte_len = len
            .checked_mul(std::mem::size_of::<RawBlockId>())
            .ok_or_else(|| format!("{field} byte length overflow"))?;
        let bytes = self.read_exact(byte_len)?;
        Ok(bytes
            .chunks_exact(2)
            .map(|value| RawBlockId::from_le_bytes([value[0], value[1]]))
            .collect())
    }

    fn read_string(&mut self, field: &str) -> Result<String, String> {
        String::from_utf8(self.read_bytes(field)?)
            .map_err(|error| format!("{field} was not valid UTF-8: {error}"))
    }

    fn read_vec<T>(
        &mut self,
        field: &str,
        mut read_item: impl FnMut(&mut Self) -> Result<T, String>,
    ) -> Result<Vec<T>, String> {
        let len = self.read_len(field)?;
        let mut out = Vec::with_capacity(len);
        for _ in 0..len {
            out.push(read_item(self)?);
        }
        Ok(out)
    }

    fn read_map<K: Ord, V>(
        &mut self,
        field: &str,
        mut read_item: impl FnMut(&mut Self) -> Result<(K, V), String>,
    ) -> Result<BTreeMap<K, V>, String> {
        let len = self.read_len(field)?;
        let mut out = BTreeMap::new();
        for _ in 0..len {
            let (key, value) = read_item(self)?;
            out.insert(key, value);
        }
        Ok(out)
    }

    fn read_chunk_pos(&mut self) -> Result<ChunkPos, String> {
        Ok(ChunkPos::new(self.read_i32()?, self.read_i32()?))
    }

    fn read_world_generation_descriptor(&mut self) -> Result<WorldGenerationDescriptor, String> {
        let tag = self.read_u8()?;
        let profile = WorldGenerationProfile::from_codec_tag(tag)
            .ok_or_else(|| format!("unknown world generation profile tag {tag}"))?;
        let seed = self.read_i64()?;
        let topology =
            HorizontalTopology::new(self.read_axis_topology()?, self.read_axis_topology()?);
        topology
            .validate()
            .map_err(|error| format!("invalid world generation topology: {error}"))?;
        profile.validate_topology(topology)?;
        Ok(WorldGenerationDescriptor::with_topology(
            profile, seed, topology,
        ))
    }

    fn read_axis_topology(&mut self) -> Result<AxisTopology, String> {
        match self.read_u8()? {
            0 => Ok(AxisTopology::Unbounded),
            1 => Ok(AxisTopology::finite(self.read_i32()?, self.read_i32()?)),
            2 => Ok(AxisTopology::periodic(self.read_i32()?, self.read_u32()?)),
            tag => Err(format!("unknown world generation axis topology tag {tag}")),
        }
    }

    fn read_chunk_status(&mut self) -> Result<ChunkStatus, String> {
        match self.read_u8()? {
            0 => Ok(ChunkStatus::Terrain),
            1 => Ok(ChunkStatus::Surface),
            2 => Ok(ChunkStatus::Features),
            3 => Ok(ChunkStatus::Light),
            4 => Ok(ChunkStatus::Full),
            5 => Ok(ChunkStatus::StructureStarts),
            6 => Ok(ChunkStatus::StructureReferences),
            tag => Err(format!("unknown chunk status tag {tag}")),
        }
    }

    fn read_generation_execution_request(&mut self) -> Result<GenerationExecutionRequest, String> {
        let descriptor = self.read_world_generation_descriptor()?;
        let requested_outputs =
            self.read_vec("worldgen requested outputs", FrameReader::read_chunk_pos)?;
        let seeded_inputs = self.read_vec("worldgen seeded inputs", |reader| {
            let pos = reader.read_chunk_pos()?;
            let status = reader.read_chunk_status()?;
            let requirement = mclone_worldgen::levelgen::ChunkStatusRequirement { pos, status };
            let artifact_tag = reader.read_u8()?;
            let chunk = match artifact_tag {
                0 => reader.read_mutable_chunk()?,
                tag => return Err(format!("unknown generation input artifact tag {tag}")),
            };
            GenerationInput::chunk_blocks(requirement, chunk)
        })?;
        Ok(GenerationExecutionRequest::new(
            GenerationPlanRequest::new(descriptor, requested_outputs),
            seeded_inputs,
        ))
    }

    fn read_tick(&mut self) -> Result<ScheduledTick, String> {
        let x = self.read_i32()?;
        let y = self.read_i32()?;
        let z = self.read_i32()?;
        let target = self.read_string("scheduled tick target")?;
        let delay = self.read_i32()?;
        Ok(ScheduledTick::new(x, y, z, target, delay))
    }

    fn read_tick_record(&mut self) -> Result<ScheduledTickRecord, String> {
        let x = self.read_i32()?;
        let y = self.read_i32()?;
        let z = self.read_i32()?;
        let target = self.read_string("scheduled tick target")?;
        let delay = self.read_i32()?;
        Ok(ScheduledTickRecord::new(
            BlockPos::new(x, y, z),
            target,
            delay,
        ))
    }

    fn read_ticks(&mut self, field: &str) -> Result<Vec<ScheduledTick>, String> {
        self.read_vec(field, FrameReader::read_tick)
    }

    fn read_tick_records(&mut self, field: &str) -> Result<Vec<ScheduledTickRecord>, String> {
        self.read_vec(field, FrameReader::read_tick_record)
    }

    fn read_generated_chunk(&mut self) -> Result<GeneratedChunk, String> {
        let chunk_x = self.read_i32()?;
        let chunk_z = self.read_i32()?;
        let min_y = self.read_i32()?;
        let height = self.read_i32()?;
        let blocks = self.read_raw_block_ids("generated chunk blocks")?;
        let biomes = self.read_vec("generated chunk biomes", FrameReader::read_i32)?;
        let block_ticks = self.read_ticks("generated chunk block ticks")?;
        let liquid_ticks = self.read_ticks("generated chunk liquid ticks")?;
        Ok(GeneratedChunk::from_raw_parts_with_ticks_and_biomes(
            chunk_x,
            chunk_z,
            min_y,
            height,
            blocks,
            biomes,
            block_ticks,
            liquid_ticks,
        ))
    }

    fn read_mutable_chunk(&mut self) -> Result<MutableChunkBlockBuffer, String> {
        let chunk_x = self.read_i32()?;
        let chunk_z = self.read_i32()?;
        let min_y = self.read_i32()?;
        let height = self.read_i32()?;
        let blocks = self.read_raw_block_ids("mutable chunk blocks")?;
        let prime_worldgen_heightmaps = self.read_bool()?;
        let glow_lichen_faces = self.read_map("glow lichen faces", |reader| {
            let index = reader.read_u32()? as usize;
            let faces = reader.read_u8()?;
            Ok((index, faces))
        })?;
        let block_ticks = self.read_ticks("mutable chunk block ticks")?;
        let liquid_ticks = self.read_ticks("mutable chunk liquid ticks")?;
        Ok(MutableChunkBlockBuffer::from_raw_parts_with_metadata(
            chunk_x,
            chunk_z,
            min_y,
            height,
            blocks,
            glow_lichen_faces,
            block_ticks,
            liquid_ticks,
            prime_worldgen_heightmaps,
        ))
    }

    fn read_snapshot(&mut self) -> Result<ChunkSnapshot, String> {
        let frame = self.read_bytes("chunk snapshot")?;
        match decode_server_update(&frame).map_err(|error| error.to_string())? {
            ServerUpdate::ChunkSnapshot(snapshot) => Ok(snapshot),
            update => Err(format!(
                "expected chunk snapshot frame, decoded update {update:?}"
            )),
        }
    }

    fn read_light_section(&mut self) -> Result<PackedLightSection, String> {
        let section_y = self.read_i32()?;
        let sky = self.read_optional_light_layer("sky light layer")?;
        let block = self.read_optional_light_layer("block light layer")?;
        Ok(PackedLightSection::new(section_y, sky, block))
    }

    fn read_optional_light_layer(&mut self, field: &str) -> Result<Option<Vec<u8>>, String> {
        if self.read_bool()? {
            Ok(Some(self.read_bytes(field)?))
        } else {
            Ok(None)
        }
    }

    fn read_pending_light_status_metadata(
        &mut self,
        input_chunks: &BTreeMap<ChunkPos, Arc<[RawBlockId]>>,
    ) -> Result<PendingLightStatus, String> {
        let token_id = self.read_u64()?;
        let pos = self.read_chunk_pos()?;
        let feature_snapshot = self.read_snapshot()?;
        let scheduled_block_ticks = self.read_tick_records("light status scheduled block ticks")?;
        let scheduled_fluid_ticks = self.read_tick_records("light status scheduled fluid ticks")?;
        let neighbor_positions = self.read_vec(
            "light status neighbor positions",
            FrameReader::read_chunk_pos,
        )?;
        if feature_snapshot.pos != pos {
            return Err(format!(
                "light status snapshot position {:?} does not match request position {pos:?}",
                feature_snapshot.pos
            ));
        }
        let raw_blocks = input_chunks.get(&pos).cloned().ok_or_else(|| {
            format!(
                "light status target ({}, {}) is absent from its shared input table",
                pos.x, pos.z
            )
        })?;
        let mut neighbor_blocks = Vec::with_capacity(neighbor_positions.len());
        for neighbor_pos in neighbor_positions {
            let blocks = input_chunks.get(&neighbor_pos).cloned().ok_or_else(|| {
                format!(
                    "light status neighbor ({}, {}) is absent from its shared input table",
                    neighbor_pos.x, neighbor_pos.z
                )
            })?;
            neighbor_blocks.push((neighbor_pos, blocks));
        }
        let token = LightRequestToken::new(token_id, pos, feature_snapshot.revision);
        Ok(PendingLightStatus::from_shared_demand(
            PendingLightDemand::new(
                token,
                feature_snapshot,
                scheduled_block_ticks,
                scheduled_fluid_ticks,
                None,
            ),
            raw_blocks,
            neighbor_blocks,
        ))
    }

    fn read_completed_light_status(&mut self) -> Result<CompletedLightStatus, String> {
        let token_id = self.read_u64()?;
        let pos = self.read_chunk_pos()?;
        let feature_snapshot = self.read_snapshot()?;
        let token =
            LightRequestToken::new(token_id, pos, ChunkRevision(feature_snapshot.revision.0));
        let scheduled_block_ticks =
            self.read_tick_records("completed light status scheduled block ticks")?;
        let scheduled_fluid_ticks =
            self.read_tick_records("completed light status scheduled fluid ticks")?;
        let light_sections =
            self.read_vec("completed light sections", FrameReader::read_light_section)?;
        let batch_compute_leader = self.read_bool()?;
        let cancelled = self.read_bool()?;
        let compute_us = self.read_u128()?;
        let timing = self.read_level_light_timing()?;
        Ok(CompletedLightStatus {
            token,
            pos,
            feature_snapshot,
            scheduled_block_ticks: scheduled_block_ticks.into(),
            scheduled_fluid_ticks: scheduled_fluid_ticks.into(),
            light_sections,
            batch_compute_leader,
            compute_us,
            timing,
            cancelled,
        })
    }

    fn read_generation_cache_report(&mut self) -> Result<GenerationCacheReport, String> {
        Ok(GenerationCacheReport {
            requested_dependency_chunks: self.read_u64()? as usize,
            cache_hits: self.read_u64()? as usize,
            generated_dependency_chunks: self.read_u64()? as usize,
            retained_dependency_chunks: self.read_u64()? as usize,
        })
    }

    fn read_surface_fill_timing(&mut self) -> Result<SurfaceFillTiming, String> {
        Ok(SurfaceFillTiming {
            chunk_alloc_us: self.read_u128()?,
            noise_columns_us: self.read_u128()?,
            terrain_fill_us: self.read_u128()?,
            non_air_blocks_written: self.read_u64()? as usize,
        })
    }

    fn read_dependency_timing(&mut self) -> Result<OverworldDependencyGenerationTiming, String> {
        Ok(OverworldDependencyGenerationTiming {
            generator_setup_us: self.read_u128()?,
            surface_fill_us: self.read_u128()?,
            surface_fill: self.read_surface_fill_timing()?,
            surface_bedrock_us: self.read_u128()?,
            air_carvers_us: self.read_u128()?,
            liquid_carvers_us: self.read_u128()?,
            heightmap_prime_us: self.read_u128()?,
        })
    }

    fn read_feature_batch_timing(&mut self) -> Result<OverworldFeatureBatchTiming, String> {
        let seed_dependency_insert_us = self.read_u128()?;
        let plan_us = self.read_u128()?;
        let dependency_cache_hit_clone_us = self.read_u128()?;
        let dependency_generate_us = self.read_u128()?;
        let dependency_generation = self.read_dependency_timing()?;
        let dependency_insert_clone_us = self.read_u128()?;
        let dependency_retain_us = self.read_u128()?;
        let retained_dependency_clone_us = self.read_u128()?;
        let feature_region_init_us = self.read_u128()?;
        let feature_decoration_us = self.read_u128()?;
        let step_count = self.read_len("feature decoration timing steps")?;
        if step_count != DecorationStep::COUNT {
            return Err(format!(
                "feature decoration timing had {step_count} steps; expected {}",
                DecorationStep::COUNT
            ));
        }
        let mut step_us = [0; DecorationStep::COUNT];
        for value in &mut step_us {
            *value = self.read_u128()?;
        }
        let target_extract_us = self.read_u128()?;
        Ok(OverworldFeatureBatchTiming {
            seed_dependency_insert_us,
            plan_us,
            dependency_cache_hit_clone_us,
            dependency_generate_us,
            dependency_generation,
            dependency_insert_clone_us,
            dependency_retain_us,
            retained_dependency_clone_us,
            feature_region_init_us,
            feature_decoration_us,
            feature_decoration_steps: FeatureDecorationTiming { step_us },
            target_extract_us,
        })
    }

    fn read_level_light_timing(&mut self) -> Result<LevelLightComputationTiming, String> {
        Ok(LevelLightComputationTiming {
            total_us: self.read_u128()?,
            world_init_us: self.read_u128()?,
            active_sections_us: self.read_u128()?,
            sky_source_scan_us: self.read_u128()?,
            block_source_scan_us: self.read_u128()?,
            engine_init_us: self.read_u128()?,
            section_setup_us: self.read_u128()?,
            section_status_update_us: self.read_u128()?,
            sky_column_enable_us: self.read_u128()?,
            sky_source_enqueue_us: self.read_u128()?,
            block_source_enqueue_us: self.read_u128()?,
            light_status_input_chunks: self.read_u64()? as usize,
            light_status_inserted_chunks: self.read_u64()? as usize,
            light_status_replaced_chunks: self.read_u64()? as usize,
            light_status_unchanged_chunks: self.read_u64()? as usize,
            changed_block_raw_checks: self.read_u64()? as usize,
            changed_block_light_property_changes: self.read_u64()? as usize,
            changed_block_opacity_changes: self.read_u64()? as usize,
            changed_block_emission_changes: self.read_u64()? as usize,
            changed_block_raw_only_changes: self.read_u64()? as usize,
            changed_block_check_us: self.read_u128()?,
            run_updates_us: self.read_u128()?,
            run_update_iterations: self.read_u64()? as usize,
            block_run_update_calls: self.read_u64()? as usize,
            sky_run_update_calls: self.read_u64()? as usize,
            block_run_update_processed_nodes: self.read_u64()? as usize,
            sky_run_update_processed_nodes: self.read_u64()? as usize,
            max_block_run_update_queue_before: self.read_u64()? as usize,
            max_sky_run_update_queue_before: self.read_u64()? as usize,
            final_block_run_update_queue_after: self.read_u64()? as usize,
            final_sky_run_update_queue_after: self.read_u64()? as usize,
            block_run_updates_us: self.read_u128()?,
            sky_run_updates_us: self.read_u128()?,
            sky_source_update_count: self.read_u64()? as usize,
            sky_source_updates_us: self.read_u128()?,
            block_run_update_graph_us: self.read_u128()?,
            sky_run_update_graph_us: self.read_u128()?,
            block_run_update_storage_swap_us: self.read_u128()?,
            sky_run_update_storage_swap_us: self.read_u128()?,
            block_run_update_affected_sections: self.read_u64()? as usize,
            sky_run_update_affected_sections: self.read_u64()? as usize,
            collect_sections_us: self.read_u128()?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mclone_core::{AIR_BLOCK_STATE_ID, CHUNK_SECTION_VOLUME, ChunkRevision, ChunkStatus};
    #[cfg(mclone_vanilla_reference)]
    use mclone_worldgen::levelgen::OverworldFeatureBatchResult;

    #[test]
    fn raw_block_identity_frame_preserves_values_above_u8() {
        let expected = [0, u16::from(u8::MAX), 256, 30_000, u16::MAX];
        let mut writer = FrameWriter::new(WORLDGEN_REQUEST_MAGIC);
        writer
            .write_raw_block_ids("test raw blocks", &expected)
            .unwrap();

        let frame = writer.into_bytes();
        let mut reader = FrameReader::new(&frame, WORLDGEN_REQUEST_MAGIC).unwrap();
        assert_eq!(
            reader.read_raw_block_ids("test raw blocks").unwrap(),
            expected
        );
        reader.finish().unwrap();
    }

    fn execution_request(
        descriptor: WorldGenerationDescriptor,
        targets: &[ChunkPos],
        seeded_inputs: Vec<GenerationInput>,
    ) -> GenerationExecutionRequest {
        GenerationExecutionRequest::new(
            GenerationPlanRequest::new(descriptor, targets.to_vec()),
            seeded_inputs,
        )
    }

    fn full_worldgen_frame(
        job_id: ChunkJobId,
        descriptor: WorldGenerationDescriptor,
        targets: &[ChunkPos],
    ) -> Result<Vec<u8>, String> {
        encode_worldgen_request(job_id, &execution_request(descriptor, targets, Vec::new()))
    }

    fn delta_worldgen_frame(
        job_id: ChunkJobId,
        descriptor: WorldGenerationDescriptor,
        generation: u64,
        reset: bool,
        targets: &[ChunkPos],
    ) -> Result<Vec<u8>, String> {
        encode_worldgen_delta_request(
            job_id,
            generation,
            reset,
            &execution_request(descriptor, targets, Vec::new()),
        )
    }

    #[test]
    fn worldgen_job_frame_crosses_command_update_boundary() {
        let request = full_worldgen_frame(
            ChunkJobId(7),
            WorldGenerationDescriptor::overworld(12_345),
            &[ChunkPos::new(0, 0)],
        )
        .unwrap();
        let response = compute_worldgen_job_frame(&request).unwrap();
        let decoded = decode_worldgen_response(&response).unwrap();

        assert_eq!(decoded.job_id, ChunkJobId(7));
        assert_eq!(
            decoded.descriptor,
            WorldGenerationDescriptor::overworld(12_345)
        );
        assert!(decoded.generated_chunks.contains_key(&ChunkPos::new(0, 0)));
        let diagnostics = decoded.diagnostics.expect("overworld response diagnostics");
        assert_eq!(
            diagnostics.cache_report.retained_dependency_chunks,
            diagnostics.cache_report.requested_dependency_chunks
        );
        assert!(diagnostics.cache_report.retained_dependency_chunks > 0);
    }

    #[test]
    fn mclone_overworld_v2_frame_generates_continental_exact_chunks() {
        let target = ChunkPos::new(17, -23);
        let descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV2, 12_345);
        let request = full_worldgen_frame(ChunkJobId(19), descriptor, &[target]).unwrap();
        let decoded =
            decode_worldgen_response(&compute_worldgen_job_frame(&request).unwrap()).unwrap();
        let actual = decoded
            .generated_chunks
            .get(&target)
            .expect("V2 response contains its requested target");
        let expected = mclone_worldgen::levelgen::generate_continental_candidate_chunk(
            descriptor.seed,
            target.x,
            target.z,
        );

        assert_eq!(decoded.descriptor, descriptor);
        assert_eq!(actual.blocks(), expected.blocks());
        assert_eq!(actual.biomes(), expected.biomes());
        let diagnostics = decoded.diagnostics.expect("V2 cache diagnostics");
        assert!(diagnostics.cache_report.generated_dependency_chunks > 0);
        assert!(diagnostics.cache_report.retained_dependency_chunks > 0);
    }

    #[test]
    fn mclone_overworld_v3_frame_generates_shared_exact_chunks() {
        let target = ChunkPos::new(17, -23);
        let descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV3, 12_345);
        let request = full_worldgen_frame(ChunkJobId(20), descriptor, &[target]).unwrap();
        let decoded =
            decode_worldgen_response(&compute_worldgen_job_frame(&request).unwrap()).unwrap();
        let actual = decoded
            .generated_chunks
            .get(&target)
            .expect("V3 response contains its requested target");
        let expected = mclone_worldgen::levelgen::generate_mclone_overworld_v3_chunk(
            descriptor.seed,
            target.x,
            target.z,
        );

        assert_eq!(decoded.descriptor, descriptor);
        assert_eq!(actual.blocks(), expected.blocks());
        assert_eq!(actual.biomes(), expected.biomes());
        assert!(decoded.diagnostics.is_none());
        assert!(decoded.retained_dependencies.is_empty());
        assert!(decoded.retained_dependency_positions.is_empty());
    }

    #[test]
    fn diagnostics_follow_the_profile_contract() {
        let target = [ChunkPos::new(0, 0)];
        let flat = full_worldgen_frame(
            ChunkJobId(8),
            WorldGenerationDescriptor::new(WorldGenerationProfile::FlatGrassV1, 12_345),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        assert!(flat.diagnostics.is_none());

        let probe = full_worldgen_frame(
            ChunkJobId(13),
            WorldGenerationDescriptor::with_topology(
                WorldGenerationProfile::TopologyProbeV1,
                12_345,
                HorizontalTopology::cylinder_x(0, 8),
            ),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        assert!(probe.diagnostics.is_none());

        let mclone = full_worldgen_frame(
            ChunkJobId(10),
            WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV1, 12_345),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        let diagnostics = mclone.diagnostics.expect("Mclone cache diagnostics");
        assert_eq!(diagnostics.cache_report.requested_dependency_chunks, 25);
        assert!(diagnostics.overworld_timing.is_none());

        let island = full_worldgen_frame(
            ChunkJobId(9),
            WorldGenerationDescriptor::new(WorldGenerationProfile::SmallIslandV1, 12_345),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        let diagnostics = island.diagnostics.expect("island cache diagnostics");
        assert_eq!(diagnostics.cache_report.requested_dependency_chunks, 25);
        assert!(diagnostics.overworld_timing.is_none());

        let alpha = full_worldgen_frame(
            ChunkJobId(11),
            WorldGenerationDescriptor::new(WorldGenerationProfile::alpha_v1(false), 12_345),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        let diagnostics = alpha.diagnostics.expect("alpha cache diagnostics");
        assert_eq!(diagnostics.cache_report.requested_dependency_chunks, 25);
        assert!(diagnostics.overworld_timing.is_none());

        let beta = full_worldgen_frame(
            ChunkJobId(12),
            WorldGenerationDescriptor::new(WorldGenerationProfile::BetaV1, 12_345),
            &target,
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        let diagnostics = beta.diagnostics.expect("Beta cache diagnostics");
        assert_eq!(diagnostics.cache_report.requested_dependency_chunks, 25);
        assert!(diagnostics.overworld_timing.is_none());
    }

    #[test]
    fn worldgen_frame_preserves_and_validates_typed_input_requirements() {
        let descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::SmallIslandV1, 12_345);
        let target = ChunkPos::new(0, 0);
        let requirement =
            mclone_worldgen::levelgen::ChunkStatusRequirement::new(target, ChunkStatus::Terrain);
        let input = GenerationInput::chunk_blocks(
            requirement,
            MutableChunkBlockBuffer::new(target.x, target.z, 0, 256),
        )
        .unwrap();
        let request = execution_request(descriptor, &[target], vec![input]);
        let frame = encode_worldgen_request(ChunkJobId(10), &request).unwrap();

        let error = compute_worldgen_job_frame(&frame).unwrap_err();
        assert!(error.contains("Terrain"), "unexpected error: {error}");
        assert!(error.contains("not declared"), "unexpected error: {error}");
    }

    #[cfg(not(mclone_vanilla_reference))]
    #[test]
    fn public_worldgen_worker_rejects_reference_jobs() {
        let frame = full_worldgen_frame(
            ChunkJobId(1),
            WorldGenerationDescriptor::overworld(12_345),
            &[ChunkPos::new(0, 0)],
        )
        .unwrap();
        assert_eq!(
            compute_worldgen_job_frame(&frame).unwrap_err(),
            mclone_worldgen::VANILLA_OVERWORLD_REFERENCE_UNAVAILABLE,
        );
    }

    #[cfg(mclone_vanilla_reference)]
    fn stateless_reference(seed: i64, targets: &[ChunkPos]) -> OverworldFeatureBatchResult {
        let mut cache = OverworldFeatureDependencyCache::new();
        cache.generate_features_chunks_with_dependencies(seed, targets.iter().copied(), Vec::new())
    }

    #[cfg(mclone_vanilla_reference)]
    #[test]
    fn worldgen_delta_session_matches_stateless_full_frame() {
        // 069 Stage 1: the resident-session delta path must produce byte-identical
        // worldgen output to the stateless full-frame path — the delta changes only
        // transport, never generation. First job = reset full resync (no deps held).
        let seed = 12_345;
        let descriptor = WorldGenerationDescriptor::overworld(seed);
        let targets = [ChunkPos::new(0, 0)];
        let reference = stateless_reference(seed, &targets);

        let mut session = WorldgenJobSession::new();
        let request = delta_worldgen_frame(ChunkJobId(1), descriptor, 1, true, &targets).unwrap();
        let decoded =
            decode_worldgen_response(&session.compute_delta_job_frame(&request).unwrap()).unwrap();

        assert_eq!(decoded.job_id, ChunkJobId(1));
        assert_eq!(decoded.descriptor, descriptor);
        assert_eq!(decoded.generated_chunks, reference.chunks);
        // Reset job: the mirror started empty, so every retained column is new this
        // job and the response subset is the whole retained set (matches the
        // stateless full-frame path and the native `mpsc` worker's full set).
        assert_eq!(
            decoded.retained_dependencies,
            reference.retained_dependencies
        );
        let positions: BTreeSet<_> = decoded
            .retained_dependency_positions
            .iter()
            .copied()
            .collect();
        assert_eq!(
            positions,
            reference
                .retained_dependencies
                .keys()
                .copied()
                .collect::<BTreeSet<_>>()
        );
        assert_eq!(session.mirror_generation(), Some(1));
        assert!(session.last_delta_was_reset());
        assert_eq!(
            session.mirror_chunk_count(),
            reference.retained_dependencies.len()
        );
    }

    #[cfg(mclone_vanilla_reference)]
    #[test]
    fn worldgen_delta_session_reuses_resident_mirror_across_jobs() {
        // A second job whose dependency neighbourhood overlaps the first reuses the
        // resident mirror (cache hits) yet still produces byte-identical output to a
        // cold stateless generation of the same targets — residency + delta preserve
        // worldgen parity. Job 2 ships zero upserts: the worker reuses its mirror for
        // the overlap and regenerates the new strip itself.
        let seed = 12_345;
        let descriptor = WorldGenerationDescriptor::overworld(seed);
        let first_targets = [ChunkPos::new(0, 0)];
        let second_targets = [ChunkPos::new(1, 0)];

        let mut session = WorldgenJobSession::new();
        let req1 =
            delta_worldgen_frame(ChunkJobId(1), descriptor, 7, true, &first_targets).unwrap();
        session.compute_delta_job_frame(&req1).unwrap();

        let req2 =
            delta_worldgen_frame(ChunkJobId(2), descriptor, 7, false, &second_targets).unwrap();
        let decoded2 =
            decode_worldgen_response(&session.compute_delta_job_frame(&req2).unwrap()).unwrap();

        let reference2 = stateless_reference(seed, &second_targets);

        // Generation parity: the target chunks are byte-identical to a cold generation.
        assert_eq!(decoded2.generated_chunks, reference2.chunks);
        assert!(
            decoded2
                .diagnostics
                .expect("overworld response diagnostics")
                .cache_report
                .cache_hits
                > 0,
            "warm job should reuse resident dependency columns"
        );
        assert_eq!(session.last_delta_upsert_count(), 0);
        assert!(!session.last_delta_was_reset());

        // 069 Stage 2: the response ships only a *subset* of the dependency buffers
        // (the columns new to the worker this job + the targets' light ring), so it
        // is strictly smaller than the full retained set the warm job actually holds.
        let full_positions: BTreeSet<_> =
            reference2.retained_dependencies.keys().copied().collect();
        let shadow_positions: BTreeSet<_> = decoded2
            .retained_dependency_positions
            .iter()
            .copied()
            .collect();
        assert_eq!(
            shadow_positions, full_positions,
            "retained_dependency_positions must report the full retained set for the shadow"
        );
        assert!(
            decoded2.retained_dependencies.len() < full_positions.len(),
            "warm response subset ({}) should be smaller than the full retained set ({})",
            decoded2.retained_dependencies.len(),
            full_positions.len()
        );

        // Coupling B: light reads only the 3x3 ring (provisional_sky_light_includes_chunk)
        // of targets from retained_dependencies. Every retained dep in that ring must be
        // present in the response subset (with byte-identical bytes), so
        // PendingLightStatus::from_feature_publication produces identical neighbor_blocks.
        for (pos, buffer) in &reference2.retained_dependencies {
            let in_light_ring = second_targets
                .iter()
                .any(|target| provisional_sky_light_includes_chunk(*target, *pos));
            if in_light_ring {
                let shipped = decoded2.retained_dependencies.get(pos).unwrap_or_else(|| {
                    panic!("light-ring dependency {pos:?} missing from response subset")
                });
                assert_eq!(
                    shipped, buffer,
                    "light-ring dependency {pos:?} bytes diverged"
                );
            }
        }
    }

    #[test]
    fn worldgen_delta_session_rejects_generation_desync() {
        // 067 Stage 4 desync tripwire: a non-reset delta whose generation does not
        // match the resident mirror is rejected loudly instead of generated against a
        // partial mirror, and a non-reset delta before any reset (mirror generation
        // None) is likewise a desync.
        let seed = 12_345;
        let descriptor = WorldGenerationDescriptor::overworld(seed);
        let targets = [ChunkPos::new(0, 0)];

        let mut session = WorldgenJobSession::new();
        let req_reset = delta_worldgen_frame(ChunkJobId(1), descriptor, 1, true, &targets).unwrap();
        session.compute_delta_job_frame(&req_reset).unwrap();

        let req_bad = delta_worldgen_frame(ChunkJobId(2), descriptor, 2, false, &targets).unwrap();
        let err = session.compute_delta_job_frame(&req_bad).unwrap_err();
        assert!(err.contains("desync"), "unexpected error: {err}");

        let mut fresh = WorldgenJobSession::new();
        let req_premature =
            delta_worldgen_frame(ChunkJobId(3), descriptor, 1, false, &targets).unwrap();
        assert!(fresh.compute_delta_job_frame(&req_premature).is_err());
    }

    #[test]
    fn worldgen_delta_session_requires_reset_for_descriptor_change() {
        let targets = [ChunkPos::new(0, 0)];
        let mut session = WorldgenJobSession::new();
        let first = delta_worldgen_frame(
            ChunkJobId(1),
            WorldGenerationDescriptor::overworld(12_345),
            1,
            true,
            &targets,
        )
        .unwrap();
        session.compute_delta_job_frame(&first).unwrap();

        let changed_without_reset = delta_worldgen_frame(
            ChunkJobId(2),
            WorldGenerationDescriptor::overworld(54_321),
            1,
            false,
            &targets,
        )
        .unwrap();
        let error = session
            .compute_delta_job_frame(&changed_without_reset)
            .unwrap_err();
        assert!(error.contains("descriptor changed"), "{error}");

        let changed_with_reset = delta_worldgen_frame(
            ChunkJobId(3),
            WorldGenerationDescriptor::overworld(54_321),
            2,
            true,
            &targets,
        )
        .unwrap();
        session
            .compute_delta_job_frame(&changed_with_reset)
            .unwrap();
        assert_eq!(
            session.descriptor(),
            Some(WorldGenerationDescriptor::overworld(54_321))
        );
    }

    #[test]
    fn worldgen_descriptor_roundtrips_periodic_identity_and_resets_mirrors() {
        let cylinder =
            HorizontalTopology::new(AxisTopology::periodic(0, 32), AxisTopology::Unbounded);
        let plane = WorldGenerationDescriptor::new(WorldGenerationProfile::FlatGrassV1, 12_345);
        let periodic = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::FlatGrassV1,
            12_345,
            cylinder,
        );
        let targets = [ChunkPos::new(-1, 0), ChunkPos::new(0, 0)];

        let response = full_worldgen_frame(ChunkJobId(1), periodic, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        assert_eq!(response.descriptor, periodic);
        assert_eq!(
            response
                .generated_chunks
                .keys()
                .copied()
                .collect::<Vec<_>>(),
            vec![ChunkPos::new(0, 0), ChunkPos::new(31, 0)]
        );

        let mut session = WorldgenJobSession::new();
        let first = delta_worldgen_frame(ChunkJobId(2), plane, 1, true, &targets).unwrap();
        session.compute_delta_job_frame(&first).unwrap();
        let changed_without_reset =
            delta_worldgen_frame(ChunkJobId(3), periodic, 1, false, &targets).unwrap();
        let error = session
            .compute_delta_job_frame(&changed_without_reset)
            .unwrap_err();
        assert!(error.contains("descriptor changed"), "{error}");
    }

    #[test]
    fn topology_probe_frames_roundtrip_plane_cylinder_and_torus_identity() {
        let plane =
            WorldGenerationDescriptor::new(WorldGenerationProfile::TopologyProbeV1, -98_765);
        let cylinder = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::TopologyProbeV1,
            -98_765,
            HorizontalTopology::cylinder_x(0, 8),
        );
        let torus = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::TopologyProbeV1,
            -98_765,
            HorizontalTopology::new(AxisTopology::periodic(0, 8), AxisTopology::periodic(0, 8)),
        );

        for (job_id, descriptor, targets, expected) in [
            (
                ChunkJobId(79),
                plane,
                vec![ChunkPos::new(-1, 0), ChunkPos::new(0, 0)],
                vec![ChunkPos::new(-1, 0), ChunkPos::new(0, 0)],
            ),
            (
                ChunkJobId(80),
                cylinder,
                vec![ChunkPos::new(-1, 0), ChunkPos::new(8, 0)],
                vec![ChunkPos::new(0, 0), ChunkPos::new(7, 0)],
            ),
            (
                ChunkJobId(81),
                torus,
                vec![ChunkPos::new(-1, -1), ChunkPos::new(8, 8)],
                vec![ChunkPos::new(0, 0), ChunkPos::new(7, 7)],
            ),
        ] {
            let response = full_worldgen_frame(job_id, descriptor, &targets)
                .and_then(|frame| compute_worldgen_job_frame(&frame))
                .and_then(|frame| decode_worldgen_response(&frame))
                .unwrap();
            assert_eq!(response.descriptor, descriptor);
            assert_eq!(
                response
                    .generated_chunks
                    .keys()
                    .copied()
                    .collect::<Vec<_>>(),
                expected
            );
            assert!(!response.retained_dependencies.is_empty());
            assert!(response.diagnostics.is_none());
        }
    }

    #[test]
    fn topology_probe_frames_are_partition_and_order_independent() {
        let descriptor = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::TopologyProbeV1,
            8_675_309,
            HorizontalTopology::cylinder_x(0, 8),
        );
        let targets = [ChunkPos::new(7, 0), ChunkPos::new(0, 0)];
        let combined = full_worldgen_frame(ChunkJobId(82), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap()
            .generated_chunks;
        let reversed = full_worldgen_frame(ChunkJobId(83), descriptor, &[targets[1], targets[0]])
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap()
            .generated_chunks;
        let partitioned = targets
            .into_iter()
            .enumerate()
            .flat_map(|(index, target)| {
                full_worldgen_frame(ChunkJobId(84 + index as u64), descriptor, &[target])
                    .and_then(|frame| compute_worldgen_job_frame(&frame))
                    .and_then(|frame| decode_worldgen_response(&frame))
                    .unwrap()
                    .generated_chunks
            })
            .collect::<BTreeMap<_, _>>();

        assert_eq!(combined, reversed);
        assert_eq!(combined, partitioned);
    }

    #[test]
    fn flat_grass_frames_are_target_only_and_batch_order_independent() {
        let descriptor = WorldGenerationDescriptor::new(
            WorldGenerationProfile::FlatGrassV1,
            -9_223_372_036_854_775,
        );
        let targets = [ChunkPos::new(7, -9), ChunkPos::new(-2, 3)];
        let forward = full_worldgen_frame(ChunkJobId(1), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed_targets = [targets[1], targets[0]];
        let reversed = full_worldgen_frame(ChunkJobId(2), descriptor, &reversed_targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();

        assert_eq!(forward.descriptor, descriptor);
        assert_eq!(forward.generated_chunks, reversed.generated_chunks);
        assert!(forward.retained_dependencies.is_empty());
        assert!(forward.retained_dependency_positions.is_empty());
        assert_eq!(
            forward
                .generated_chunks
                .values()
                .map(GeneratedChunk::non_air_block_count)
                .collect::<Vec<_>>(),
            vec![1_024, 1_024]
        );
    }

    #[test]
    fn small_island_frames_are_dependency_bearing_partition_and_order_independent() {
        let descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::SmallIslandV1, -98_765);
        let targets = [
            ChunkPos::new(1, -2),
            ChunkPos::new(-3, 4),
            ChunkPos::new(0, 0),
        ];
        let batch = full_worldgen_frame(ChunkJobId(1), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed_targets = [targets[2], targets[1], targets[0]];
        let reversed = full_worldgen_frame(ChunkJobId(2), descriptor, &reversed_targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let partitioned = targets
            .iter()
            .copied()
            .enumerate()
            .flat_map(|(index, target)| {
                full_worldgen_frame(ChunkJobId(index as u64 + 3), descriptor, &[target])
                    .and_then(|frame| compute_worldgen_job_frame(&frame))
                    .and_then(|frame| decode_worldgen_response(&frame))
                    .unwrap()
                    .generated_chunks
            })
            .collect::<BTreeMap<_, _>>();

        assert_eq!(batch.descriptor, descriptor);
        assert_eq!(batch.generated_chunks, reversed.generated_chunks);
        assert_eq!(batch.generated_chunks, partitioned);
        assert!(!batch.retained_dependencies.is_empty());
        assert!(!batch.retained_dependency_positions.is_empty());
        assert!(batch.diagnostics.is_some());

        let other_seed = WorldGenerationDescriptor::new(
            WorldGenerationProfile::SmallIslandV1,
            descriptor.seed + 1,
        );
        let changed = full_worldgen_frame(ChunkJobId(9), other_seed, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        assert_ne!(batch.generated_chunks, changed.generated_chunks);
    }

    #[test]
    fn mclone_overworld_frames_are_dependency_bearing_partition_and_order_independent() {
        let descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV1, -98_765);
        let targets = [
            ChunkPos::new(7, -9),
            ChunkPos::new(-2, 3),
            ChunkPos::new(0, 0),
        ];
        let batch = full_worldgen_frame(ChunkJobId(1), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed = full_worldgen_frame(
            ChunkJobId(2),
            descriptor,
            &[targets[2], targets[1], targets[0]],
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        let partitioned = targets
            .iter()
            .copied()
            .enumerate()
            .flat_map(|(index, target)| {
                full_worldgen_frame(ChunkJobId(index as u64 + 3), descriptor, &[target])
                    .and_then(|frame| compute_worldgen_job_frame(&frame))
                    .and_then(|frame| decode_worldgen_response(&frame))
                    .unwrap()
                    .generated_chunks
            })
            .collect::<BTreeMap<_, _>>();

        assert_eq!(batch.descriptor, descriptor);
        assert_eq!(batch.generated_chunks, reversed.generated_chunks);
        assert_eq!(batch.generated_chunks, partitioned);
        assert!(!batch.retained_dependencies.is_empty());
        assert!(!batch.retained_dependency_positions.is_empty());
        assert!(batch.diagnostics.is_some());

        let changed_descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV1, -98_764);
        let changed = full_worldgen_frame(ChunkJobId(9), changed_descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        assert_ne!(batch.generated_chunks, changed.generated_chunks);
    }

    #[test]
    fn periodic_mclone_frames_deduplicate_lifts_and_match_partitions() {
        let descriptor = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::McloneOverworldV1,
            -98_765,
            HorizontalTopology::cylinder_x(
                0,
                mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS,
            ),
        );
        let last_x = mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS as i32 - 1;
        let targets = [ChunkPos::new(last_x, 0), ChunkPos::new(0, 0)];
        let batch = full_worldgen_frame(ChunkJobId(40), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed = full_worldgen_frame(ChunkJobId(41), descriptor, &[targets[1], targets[0]])
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let partitioned = targets
            .iter()
            .copied()
            .enumerate()
            .flat_map(|(index, target)| {
                full_worldgen_frame(ChunkJobId(index as u64 + 42), descriptor, &[target])
                    .and_then(|frame| compute_worldgen_job_frame(&frame))
                    .and_then(|frame| decode_worldgen_response(&frame))
                    .unwrap()
                    .generated_chunks
            })
            .collect::<BTreeMap<_, _>>();
        let repeated_zero = full_worldgen_frame(
            ChunkJobId(44),
            descriptor,
            &[ChunkPos::new(
                mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS as i32,
                0,
            )],
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();

        assert_eq!(batch.generated_chunks, reversed.generated_chunks);
        assert_eq!(batch.generated_chunks, partitioned);
        assert_eq!(
            repeated_zero.generated_chunks.get(&ChunkPos::new(0, 0)),
            batch.generated_chunks.get(&ChunkPos::new(0, 0))
        );
        assert!(batch.retained_dependency_positions.iter().all(|pos| {
            (0..mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS as i32).contains(&pos.x)
        }));
    }

    #[test]
    fn resident_mclone_executor_isolates_plane_and_cylinder_cache_scopes() {
        let seed = -98_765;
        let target = [ChunkPos::new(
            mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS as i32 - 1,
            0,
        )];
        let plane = WorldGenerationDescriptor::new(WorldGenerationProfile::McloneOverworldV1, seed);
        let cylinder = WorldGenerationDescriptor::with_topology(
            WorldGenerationProfile::McloneOverworldV1,
            seed,
            HorizontalTopology::cylinder_x(
                0,
                mclone_worldgen::levelgen::MCLONE_OVERWORLD_PERIOD_CHUNKS,
            ),
        );
        let execute = |executor: &mut WorldGenerationExecutor, descriptor| {
            executor
                .execute(execution_request(descriptor, &target, Vec::new()))
                .unwrap()
        };

        let mut resident = WorldGenerationExecutor::default();
        let resident_plane_first = execute(&mut resident, plane);
        let resident_cylinder_first = execute(&mut resident, cylinder);
        let resident_plane_second = execute(&mut resident, plane);
        let resident_cylinder_second = execute(&mut resident, cylinder);
        let fresh_plane = execute(&mut WorldGenerationExecutor::default(), plane);
        let fresh_cylinder = execute(&mut WorldGenerationExecutor::default(), cylinder);

        for (actual, expected) in [
            (&resident_plane_first, &fresh_plane),
            (&resident_plane_second, &fresh_plane),
            (&resident_cylinder_first, &fresh_cylinder),
            (&resident_cylinder_second, &fresh_cylinder),
        ] {
            assert_eq!(actual.chunks, expected.chunks);
            assert_eq!(actual.retained_dependencies, expected.retained_dependencies);
            assert_eq!(actual.diagnostics, expected.diagnostics);
        }
        assert_ne!(fresh_plane.chunks, fresh_cylinder.chunks);
    }

    #[test]
    fn alpha_frames_preserve_winter_and_batch_order() {
        let targets = [ChunkPos::new(0, 0), ChunkPos::new(1, 0)];
        let temperate_descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::alpha_v1(false), 12_345);
        let forward = full_worldgen_frame(ChunkJobId(20), temperate_descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed = full_worldgen_frame(
            ChunkJobId(21),
            temperate_descriptor,
            &[targets[1], targets[0]],
        )
        .and_then(|frame| compute_worldgen_job_frame(&frame))
        .and_then(|frame| decode_worldgen_response(&frame))
        .unwrap();
        assert_eq!(forward.generated_chunks, reversed.generated_chunks);
        assert!(!forward.retained_dependencies.is_empty());

        let winter_descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::alpha_v1(true), 12_345);
        let winter = full_worldgen_frame(ChunkJobId(22), winter_descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        assert_eq!(winter.descriptor, winter_descriptor);
        assert_ne!(forward.generated_chunks, winter.generated_chunks);
    }

    #[test]
    fn beta_frames_are_dependency_bearing_partition_and_order_independent() {
        let descriptor = WorldGenerationDescriptor::new(WorldGenerationProfile::BetaV1, 12_345);
        let targets = [ChunkPos::new(0, 0), ChunkPos::new(-3, 5)];
        let batch = full_worldgen_frame(ChunkJobId(23), descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let reversed = full_worldgen_frame(ChunkJobId(24), descriptor, &[targets[1], targets[0]])
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        let partitioned = targets
            .iter()
            .copied()
            .enumerate()
            .flat_map(|(index, target)| {
                full_worldgen_frame(ChunkJobId(index as u64 + 25), descriptor, &[target])
                    .and_then(|frame| compute_worldgen_job_frame(&frame))
                    .and_then(|frame| decode_worldgen_response(&frame))
                    .unwrap()
                    .generated_chunks
            })
            .collect::<BTreeMap<_, _>>();

        assert_eq!(batch.descriptor, descriptor);
        assert_eq!(batch.generated_chunks, reversed.generated_chunks);
        assert_eq!(batch.generated_chunks, partitioned);
        assert!(!batch.retained_dependencies.is_empty());
        assert!(!batch.retained_dependency_positions.is_empty());
        assert!(batch.diagnostics.is_some());

        let changed_descriptor =
            WorldGenerationDescriptor::new(WorldGenerationProfile::BetaV1, 12_346);
        let changed = full_worldgen_frame(ChunkJobId(27), changed_descriptor, &targets)
            .and_then(|frame| compute_worldgen_job_frame(&frame))
            .and_then(|frame| decode_worldgen_response(&frame))
            .unwrap();
        assert_ne!(batch.generated_chunks, changed.generated_chunks);
    }

    #[test]
    fn server_job_actor_init_frame_is_typed_and_strict() {
        for kind in [
            ServerJobActorKind::Worldgen,
            ServerJobActorKind::LightStatus,
        ] {
            let frame = encode_server_job_actor_init_frame(kind);
            assert_eq!(frame.len(), SERVER_JOB_ACTOR_INIT_FRAME_BYTES);
            assert_eq!(decode_server_job_actor_init_frame(&frame), Ok(kind));
            assert_eq!(
                ServerJobActor::from_init_frame(&frame)
                    .unwrap()
                    .diagnostics()
                    .kind,
                kind
            );
        }

        assert!(decode_server_job_actor_init_frame(&[]).is_err());
        let mut bad_magic = encode_server_job_actor_init_frame(ServerJobActorKind::Worldgen);
        bad_magic[0] ^= 0xff;
        assert!(decode_server_job_actor_init_frame(&bad_magic).is_err());
        let mut bad_version = encode_server_job_actor_init_frame(ServerJobActorKind::Worldgen);
        bad_version[4] = 2;
        assert!(decode_server_job_actor_init_frame(&bad_version).is_err());
        let mut bad_kind = encode_server_job_actor_init_frame(ServerJobActorKind::Worldgen);
        bad_kind[8] = 255;
        assert!(decode_server_job_actor_init_frame(&bad_kind).is_err());
    }

    #[test]
    fn server_job_actor_keeps_worldgen_session_resident_and_reconstructs() {
        let descriptor = WorldGenerationDescriptor::overworld(12_345);
        let init = encode_server_job_actor_init_frame(ServerJobActorKind::Worldgen);
        let mut actor = ServerJobActor::from_init_frame(&init).unwrap();
        let first =
            delta_worldgen_frame(ChunkJobId(1), descriptor, 7, true, &[ChunkPos::new(0, 0)])
                .unwrap();
        actor.compute_frame(&first).unwrap();
        let second =
            delta_worldgen_frame(ChunkJobId(2), descriptor, 7, false, &[ChunkPos::new(1, 0)])
                .unwrap();
        let response = actor.compute_frame(&second).unwrap();
        assert_eq!(
            decode_worldgen_response(&response).unwrap().job_id,
            ChunkJobId(2)
        );

        let diagnostics = actor.diagnostics();
        assert_eq!(diagnostics.kind, ServerJobActorKind::Worldgen);
        assert_eq!(diagnostics.completed_frame_count, 2);
        assert_eq!(diagnostics.failed_frame_count, 0);
        assert!(diagnostics.resident_worldgen_mirror_chunk_count > 0);
        assert_eq!(diagnostics.last_worldgen_delta_upsert_count, 0);
        assert_eq!(actor.diagnostics_frame().len(), 50);

        actor.shutdown();
        assert!(
            actor
                .compute_frame(&second)
                .unwrap_err()
                .contains("shut down")
        );
        assert!(actor.diagnostics().shutdown);
        assert_eq!(actor.diagnostics().failed_frame_count, 1);

        let mut reconstructed = ServerJobActor::from_init_frame(&init).unwrap();
        reconstructed.compute_frame(&first).unwrap();
        assert_eq!(reconstructed.diagnostics().completed_frame_count, 1);
        assert!(!reconstructed.diagnostics().shutdown);
    }

    #[test]
    fn light_status_job_frame_roundtrips_completed_status() {
        let snapshot = ChunkSnapshot::from_block_state_ids(
            ChunkPos::new(0, 0),
            ChunkStatus::Features,
            ChunkRevision(3),
            0,
            16,
            &vec![AIR_BLOCK_STATE_ID; CHUNK_SECTION_VOLUME],
        );
        let pending = PendingLightStatus::from_parts(
            ChunkPos::new(0, 0),
            snapshot.clone(),
            vec![0; CHUNK_SECTION_VOLUME],
            Vec::new(),
        );
        let request =
            encode_light_status_request(PendingLightStatusBatch::new(vec![pending])).unwrap();
        let expected_response = compute_light_status_job_frame(&request).unwrap();
        let init = encode_server_job_actor_init_frame(ServerJobActorKind::LightStatus);
        let mut actor = ServerJobActor::from_init_frame(&init).unwrap();
        let response = actor.compute_frame(&request).unwrap();
        assert_eq!(response, expected_response);
        assert_eq!(actor.diagnostics().completed_frame_count, 1);
        assert_eq!(actor.diagnostics().resident_light_chunk_count, 1);
        let first = decode_light_status_response(&response).unwrap();

        assert_eq!(first.retained_chunk_count, 1);
        assert_eq!(first.completed.len(), 1);
        assert_eq!(first.completed[0].pos, ChunkPos::new(0, 0));
        assert_eq!(first.completed[0].feature_snapshot, snapshot);
        assert!(first.completed[0].batch_compute_leader);

        let second = decode_light_status_response(&actor.compute_frame(&request).unwrap()).unwrap();
        assert_eq!(second.retained_chunk_count, 1);
        assert_eq!(second.completed.len(), 1);
        assert_eq!(
            second.completed[0].light_sections,
            first.completed[0].light_sections
        );
        assert_eq!(second.completed[0].timing.light_status_inserted_chunks, 0);
        assert_eq!(second.completed[0].timing.light_status_unchanged_chunks, 1);

        let unload = encode_light_status_unload_request(&[ChunkPos::new(0, 0)]).unwrap();
        let unloaded =
            decode_light_status_response(&actor.compute_frame(&unload).unwrap()).unwrap();
        assert!(unloaded.completed.is_empty());
        assert_eq!(unloaded.retained_chunk_count, 0);
        assert_eq!(actor.diagnostics().resident_light_chunk_count, 0);
    }

    #[test]
    fn light_status_batch_codec_serializes_shared_inputs_once() {
        let center = ChunkPos::new(0, 0);
        let east = ChunkPos::new(1, 0);
        let snapshot = |pos| {
            ChunkSnapshot::from_block_state_ids(
                pos,
                ChunkStatus::Features,
                ChunkRevision(3),
                0,
                16,
                &vec![AIR_BLOCK_STATE_ID; CHUNK_SECTION_VOLUME],
            )
        };
        let center_blocks = vec![0; CHUNK_SECTION_VOLUME];
        let east_blocks = vec![1; CHUNK_SECTION_VOLUME];
        let center_status = PendingLightStatus::from_parts(
            center,
            snapshot(center),
            center_blocks.clone(),
            vec![(east, east_blocks.clone())],
        );
        let east_status = PendingLightStatus::from_parts(
            east,
            snapshot(east),
            east_blocks.clone(),
            vec![(center, center_blocks.clone())],
        );
        let separate_bytes =
            encode_light_status_request(PendingLightStatusBatch::new(vec![center_status.clone()]))
                .unwrap()
                .len()
                .saturating_add(
                    encode_light_status_request(PendingLightStatusBatch::new(vec![
                        east_status.clone(),
                    ]))
                    .unwrap()
                    .len(),
                );
        let shared_request = encode_light_status_request(PendingLightStatusBatch::new(vec![
            center_status,
            east_status,
        ]))
        .unwrap();

        assert!(
            shared_request.len() + 2 * CHUNK_SECTION_VOLUME * std::mem::size_of::<RawBlockId>()
                <= separate_bytes,
            "shared request {} bytes did not eliminate two repeated raw inputs from {separate_bytes} bytes",
            shared_request.len()
        );
        let decoded = decode_light_status_request(&shared_request).unwrap();
        assert_eq!(decoded.target_count(), 2);
        assert_eq!(decoded.unique_input_count(), 2);
    }
}
