//! Shared authoritative realm server and local in-process session adapter.
//!
//! `RealmServer` owns gameplay, players, persistence, and publication without
//! knowing whether a session is local, TCP, or WebSocket. `LocalRealmSession`
//! is the in-memory adapter used by integrated hosts and tests.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ops::{Deref, DerefMut};
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::time::Duration;

const CLOSED_WILDLIFE_BLOCK_CACHE_CAPACITY: usize = 262_144;

use mclone_blocks::block_collision_aabb;
use mclone_core::{
    AIR_BLOCK_STATE_ID, BlockPos, BlockStateId, ChunkPos, ChunkSnapshot, Vec3d,
    block_to_chunk_coord, obfuscate_biome_zoom_seed,
};
#[cfg(feature = "physics-engine")]
use mclone_protocol::EntityRotation;
use mclone_protocol::{
    AcceptTeleportCommand, AttackEntityCommand, ChunkView, ClientCommand, ClientEphemeralMessage,
    ClientIdentity, DebugActorKind, DebugHotbarItem, DimensionKey, EffectiveEphemeralTransport,
    EntityKind, InteractEntityCommand, InteractionHand, ItemKind, ItemStackSnapshot,
    MallardCallCue, MallardObservationKind, MallardTrackCue, MovePlayerCommand,
    PlayerActionCommand, PlayerActionKind, PlayerAppearance, PlayerDamageCause, PlayerLifeState,
    PlayerModelKind, PlayerProfileId, PlayerStatistics, RealmId, SequencedMovePlayerCommand,
    ServerUpdate, SessionCapabilities, SessionConfiguration, SetCarriedItemCommand,
    SetDebugHotbarSlotCommand, SetPlayerAppearanceCommand, SleepStateUpdate, StatisticKey,
    UseItemOnCommand, sequence_is_newer, validate_body_pose_sample,
};
#[cfg(not(mclone_vanilla_reference))]
use mclone_worldgen::biome::find_layered_biome_by_id;
use mclone_worldgen::biome::get_layered_biome_by_id;
use mclone_worldgen::block::{
    AIR, DANDELION, GRASS_BLOCK, POPPY, RawBlockId, block_name, farmland_moisture,
    generated_block_state_id, material_blocks_motion,
};
use mclone_worldgen::levelgen::{
    McloneWildlifeSpecies, WildlifeCellPlan, WildlifeHabitatSource, WildlifePopulationCell,
    WildlifePopulationPlanner,
};
use mclone_worldgen::prng::SimpleRandomSource;
#[cfg(mclone_vanilla_reference)]
use mclone_worldgen::vanilla_reference::OverworldBiomeSource;
use rustc_hash::FxHashMap;

#[cfg(target_arch = "wasm32")]
use crate::WasmServerJobWorkerConfig;
use crate::deer_population::{DEER_POPULATION_HISTORY_KEY, DeerPopulationHistory};
use crate::entity::spawning::dry_run::{
    NaturalSpawnDryRunDiagnostics, dry_run_creature_spawn_eligibility,
};
use crate::entity::spawning::initial::{
    InitialWildlifePlacement, plan_initial_squirrel_placement, plan_initial_wildlife_placement,
};
use crate::entity::spawning::live::{
    CREATURE_SPAWN_MAX_SPAWNS_PER_TICK, CreatureSpawnDiagnostics, plan_creature_spawns,
};
use crate::entity::spawning::mob_category::MobCategory;
use crate::entity::spawning::natural::{
    NaturalSpawnChunkInputs, NaturalSpawnConfig, NaturalSpawnContext, plan_natural_spawns,
};
use crate::entity::spawning::placements::check_debug_actor_placement;
use crate::entity::spawning::spawn_state::SpawnState;
use crate::entity::{
    EntityTracking, ItemPickupTarget, MobPlayerTarget, RoutedEntityUpdate, ServerEntityState,
    ServerEntityStore,
};
use crate::falling_block::{
    BlockTickList, BlockTickPhaseReport, basic_falling_block_move,
    block_tick_requests_after_block_change,
};
use crate::farming::{
    CropKind, FarmingBlockAction, crop_harvest, crop_state, harvest_stacks, plan_plant, plan_till,
    rabbit_raid_next_state, random_farming_tick, random_farming_tick_candidates,
};
use crate::game_mode::ServerInteractionContext;
use crate::garden_blocks::{
    connected_fence_updates, horizontal_direction_from_y_rot, placed_oak_fence_gate_state,
    placed_oak_fence_state, toggled_oak_fence_gate_state,
};
use crate::inventory::ServerInventory;
use crate::persistence::{
    DimensionRecord, EntityChunkRecord, EntityPersistentId, PlayerRecord, PlayerRecordKey,
    StoreWriteOutcome, WorldMetadata,
};
#[cfg(feature = "physics-engine")]
use crate::physics_runtime::ServerPhysicsRuntime;
use crate::placement::DebugBlockItem;
use crate::player::{MovePlayerApplyResult, ServerPlayerState};
use crate::player_chunk_tracking::{
    DimensionInterestSource, ObserverId, ObserverSimulationInterest, PlayerChunkTracking,
    PlayerChunkTrackingPolicy,
};
use crate::player_lifecycle::player_body_touches_lava;
use crate::players::{InitialSpawnRoute, ServerPlayerId, ServerPlayerList};
use crate::remote_players::{RemotePlayerState, RemotePlayerTracking, RoutedRemotePlayerUpdate};
use crate::spawn::{
    SpawnColumnOrder, find_safe_surface_spawn_for_loaded_descriptor,
    find_safe_surface_spawn_with_column_order, initial_spawn_center_for_descriptor,
};
use crate::timing::{simulation_timing_elapsed_us, simulation_timing_start};
use crate::{
    IntroHomesteadPlanRecord, IntroHomesteadStructureOverlay, IntroHomesteadTerrainOverlay,
    NaturalSpawningDiagnostics, REALIZED_STARTER_PLAN_SAVED_DATA_KEY, StarterContentDescriptor,
    decode_intro_homestead_plan, realize_intro_homestead_plan,
    validate_intro_homestead_plan_for_world,
};

fn move_player_command_with_position(
    command: MovePlayerCommand,
    position: Vec3d,
) -> MovePlayerCommand {
    match command {
        MovePlayerCommand::Pos { on_ground, .. } => MovePlayerCommand::Pos {
            position,
            on_ground,
        },
        MovePlayerCommand::PosRot {
            y_rot_degrees,
            x_rot_degrees,
            on_ground,
            ..
        } => MovePlayerCommand::PosRot {
            position,
            y_rot_degrees,
            x_rot_degrees,
            on_ground,
        },
        MovePlayerCommand::Rot { .. } | MovePlayerCommand::StatusOnly { .. } => command,
    }
}
use crate::{
    ChunkLoadingProgress, ChunkLoadingProgressSnapshot, ChunkLoadingProgressStats,
    ChunkPublicationBudgetConfig, ChunkRecord, ChunkScheduler, ChunkSchedulerEvent,
    ChunkSnapshotStore, ChunkStoreError, ChunkStoreResult, DimensionRegistry, FluidKind,
    FluidTickList, NullChunkSnapshotStore, PlayerChunkTrackingDiagnostics, ServerPhysicsStepReport,
    ServerPhysicsStepTiming, ServerPhysicsTickDiagnostics, ServerSimulationTickReport,
    ServerSimulationTickTiming, ServerTickReport, ServerTickTiming, WorldBehaviorProfile,
    WorldBlockPos, WorldGenerationProfile, WorldStore,
};

#[cfg(feature = "physics-engine")]
const DEBUG_PHYSICS_CUBE_EYE_HEIGHT: f64 = 1.5;
#[cfg(feature = "physics-engine")]
const DEBUG_PHYSICS_CUBE_SPAWN_DISTANCE: f64 = 1.25;
#[cfg(feature = "physics-engine")]
const DEBUG_PHYSICS_CUBE_LAUNCH_SPEED: f64 = 14.0;
#[cfg(feature = "physics-engine")]
const DEBUG_PHYSICS_CUBE_HALF_EXTENT: f64 = 0.5;
const DEFAULT_PHYSICS_STEPS_PER_GAMEPLAY_TICK: u32 = 3;
const DEFAULT_PHYSICS_STEP_DT_SECONDS: f64 = 1.0 / 60.0;
pub const LOCAL_REALM_BOOTSTRAP_SAVED_DATA_KEYS: [&str; 3] = [
    REALIZED_STARTER_PLAN_SAVED_DATA_KEY,
    DEER_POPULATION_HISTORY_KEY,
    crate::wildlife_resources::WILDLIFE_RESOURCE_SAVED_DATA_KEY,
];
const DEER_HUNTING_SPEAR_REACH: f64 = 4.5;
const DEER_HUNTING_SPEAR_DAMAGE: u8 = 8;
const DEER_HUNTING_SPEAR_COOLDOWN_TICKS: u64 = 12;
const BEE_COLONY_INTERACTION_REACH: f64 = 4.5;
const ENTITY_INTERACTION_REACH_SQR: f64 = 6.0 * 6.0;
pub const SLEEP_START_DAY_TICK: u32 = 12_500;
const NATURAL_SPAWN_TICK_SEED_MULTIPLIER: i64 = 6_364_136_223_846_793_005;

fn session_configuration(
    policy: PlayerChunkTrackingPolicy,
    capabilities: SessionCapabilities,
    gameplay_rate_hz: u32,
) -> SessionConfiguration {
    let (max_render_distance, max_chunk_tracking_radius) = policy.session_limits();
    SessionConfiguration::fixed_vanilla(
        max_render_distance,
        max_chunk_tracking_radius,
        capabilities,
    )
    .with_gameplay_rate_hz(gameplay_rate_hz)
}

fn session_configuration_with_pose_transport(
    policy: PlayerChunkTrackingPolicy,
    capabilities: SessionCapabilities,
    transport: EffectiveEphemeralTransport,
    gameplay_rate_hz: u32,
) -> SessionConfiguration {
    let configuration = session_configuration(policy, capabilities, gameplay_rate_hz);
    if capabilities.contains(SessionCapabilities::EPHEMERAL_BODY_POSE)
        && transport.is_mixed_reliability()
    {
        configuration.with_pose_profile(60, 60, transport)
    } else {
        configuration
    }
}

#[derive(Debug)]
pub struct DimensionRuntime {
    key: DimensionKey,
    definition: crate::DimensionDefinition,
    #[cfg(mclone_vanilla_reference)]
    biome_source: ServerBiomeSource,
    scheduler: ChunkScheduler,
    block_ticks: BlockTickList,
    pub(crate) liquid_ticks: FluidTickList,
    chunk_tracking: PlayerChunkTracking,
    remote_players: RemotePlayerTracking,
    entities: ServerEntityStore,
    entity_tracking: EntityTracking,
    dirty_entity_chunks: BTreeSet<ChunkPos>,
    intro_homestead_resident_chunks_seen: BTreeSet<ChunkPos>,
    pending_intro_homestead_resident_chunks: BTreeSet<ChunkPos>,
    initial_wildlife_chunks_seen: BTreeSet<ChunkPos>,
    pending_initial_wildlife_chunks: BTreeSet<ChunkPos>,
    wildlife_founder_counters: WildlifeFounderCounters,
    #[cfg(feature = "physics-engine")]
    physics: ServerPhysicsRuntime,
    #[cfg(feature = "physics-engine")]
    debug_physics_player_target: Option<CommandTarget>,
    loading_progress: ChunkLoadingProgress,
    deer_population: DeerPopulationHistory,
    wildlife_resources: crate::wildlife_resources::WildlifeResourceLedger,
    seasonal_resource_sampler: crate::wildlife_resources::SeasonalWildlifeResourceSampler,
    /// Memoized block facts for the explicitly frozen closed-domain wildlife
    /// runner. Ordinary simulation never consults this cache. Any accepted
    /// ecology block mutation clears it before the next accelerated tick.
    closed_wildlife_blocks: RefCell<FxHashMap<BlockPos, Option<BlockStateId>>>,
}

impl DimensionRuntime {
    fn new(
        key: DimensionKey,
        definition: crate::DimensionDefinition,
        mut scheduler: ChunkScheduler,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        let topology = definition.topology;
        scheduler
            .set_world_generation_profile(definition.generation_profile)
            .expect("dimension generation profile must be validated before runtime construction");
        scheduler
            .set_topology(topology)
            .expect("dimension topology must be validated before runtime construction");
        let loading_progress =
            ChunkLoadingProgress::with_topology(runtime_chunk_target_status(&scheduler), topology);
        let seasonal_resource_sampler =
            crate::wildlife_resources::SeasonalWildlifeResourceSampler::new(&definition);
        Self {
            key,
            #[cfg(mclone_vanilla_reference)]
            biome_source: ServerBiomeSource::new(definition.seed),
            definition,
            scheduler,
            block_ticks: BlockTickList::new(),
            liquid_ticks: FluidTickList::new(),
            chunk_tracking: PlayerChunkTracking::with_topology(policy, topology),
            remote_players: RemotePlayerTracking::default(),
            entities: ServerEntityStore::with_topology(topology),
            entity_tracking: EntityTracking::default(),
            dirty_entity_chunks: BTreeSet::new(),
            intro_homestead_resident_chunks_seen: BTreeSet::new(),
            pending_intro_homestead_resident_chunks: BTreeSet::new(),
            initial_wildlife_chunks_seen: BTreeSet::new(),
            pending_initial_wildlife_chunks: BTreeSet::new(),
            wildlife_founder_counters: WildlifeFounderCounters::default(),
            #[cfg(feature = "physics-engine")]
            physics: ServerPhysicsRuntime::new(),
            #[cfg(feature = "physics-engine")]
            debug_physics_player_target: None,
            loading_progress,
            deer_population: DeerPopulationHistory::default(),
            wildlife_resources: crate::wildlife_resources::WildlifeResourceLedger::default(),
            seasonal_resource_sampler,
            closed_wildlife_blocks: RefCell::new(FxHashMap::default()),
        }
    }

    pub fn key(&self) -> &DimensionKey {
        &self.key
    }

    pub fn definition(&self) -> &crate::DimensionDefinition {
        &self.definition
    }

    pub fn scheduler(&self) -> &ChunkScheduler {
        &self.scheduler
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct WildlifeFounderCounters {
    plan_attempts: u64,
    evidence_deferrals: u64,
    unsuitable_plans: u64,
    empty_rolls: u64,
    exact_rejections: u64,
    groups_realized: u64,
    entities_realized: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RealmInterestDiagnostics {
    pub realm_id: RealmId,
    pub active_dimension: DimensionKey,
    pub loaded_dimension_count: usize,
    pub player_count: usize,
    pub observer_count: usize,
    pub dimensions: Vec<DimensionInterestDiagnostics>,
    pub transfers: Vec<PlayerDimensionTransferDiagnostics>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DimensionInterestDiagnostics {
    pub dimension: DimensionKey,
    pub player_count: usize,
    pub observer_count: usize,
    pub ticking_chunks: usize,
    pub entity_ticking_chunks: usize,
    pub pending_persistence_loads: usize,
    pub pending_persistence_saves: usize,
    pub chunk_tracking: PlayerChunkTrackingDiagnostics,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PlayerDimensionTransferPhase {
    LoadingDestination,
    AwaitingTeleportAck,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlayerDimensionTransferDiagnostics {
    pub player_id: ServerPlayerId,
    pub source: DimensionKey,
    pub destination: DimensionKey,
    pub preferred_position: Vec3d,
    pub phase: PlayerDimensionTransferPhase,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingDimensionTransfer {
    source: DimensionKey,
    destination: DimensionKey,
    preferred_position: Vec3d,
    y_rot_degrees: f32,
    x_rot_degrees: f32,
    phase: PlayerDimensionTransferPhase,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingPlayerRespawn {
    destination: DimensionKey,
    spawn_center: ChunkPos,
    preferred_position: Option<Vec3d>,
    y_rot_degrees: f32,
    x_rot_degrees: f32,
    phase: PlayerDimensionTransferPhase,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct RealmPrimarySpawnIntent {
    center: ChunkPos,
    preferred_position: Option<Vec3d>,
    y_rot_degrees: f32,
    x_rot_degrees: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct IntroHomesteadResidentSpawn {
    persistent_id: EntityPersistentId,
    kind: EntityKind,
    position: Vec3d,
    y_rot_degrees: f32,
}

#[derive(Debug)]
pub struct RealmServer {
    realm_id: RealmId,
    dimensions: DimensionRegistry,
    seed: i64,
    active_dimension: DimensionRuntime,
    inactive_dimensions: BTreeMap<DimensionKey, DimensionRuntime>,
    simulation_tick: u64,
    gameplay_rate_hz: u32,
    day_time: u64,
    season_calendar_policy: mclone_season::SeasonCalendarPolicy,
    do_daylight_cycle: bool,
    day_time_frozen: bool,
    day_time_debug_override: bool,
    world_metadata: Option<WorldMetadata>,
    world_metadata_dirty: bool,
    intro_homestead_plan: Option<IntroHomesteadPlanRecord>,
    scheduled_fluid_ticks_frozen: bool,
    debug_passive_showcase_enabled: bool,
    natural_spawning_enabled: bool,
    world_behavior_profile: WorldBehaviorProfile,
    starter_content: StarterContentDescriptor,
    players: ServerPlayerList,
    observers: BTreeMap<ObserverId, DimensionKey>,
    next_observer_id: u64,
    pending_dimension_transfers: BTreeMap<ServerPlayerId, PendingDimensionTransfer>,
    pending_player_respawns: BTreeMap<ServerPlayerId, PendingPlayerRespawn>,
    sleep_rule: SleepRule,
    sleeping_players: BTreeMap<ServerPlayerId, PlayerSleepState>,
    debug_auxiliary_player_script: Option<DebugAuxiliaryPlayerScript>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SleepRule {
    required_percent: u8,
}

impl SleepRule {
    pub const ALL_ELIGIBLE: Self = Self {
        required_percent: 100,
    };

    pub const fn new(required_percent: u8) -> Result<Self, SleepRuleError> {
        if required_percent == 0 || required_percent > 100 {
            return Err(SleepRuleError::RequiredPercentOutOfRange { required_percent });
        }
        Ok(Self { required_percent })
    }

    pub const fn required_percent(self) -> u8 {
        self.required_percent
    }

    pub const fn required_sleepers(self, eligible_players: u32) -> u32 {
        ((eligible_players as u64 * self.required_percent as u64 + 99) / 100) as u32
    }
}

impl Default for SleepRule {
    fn default() -> Self {
        Self::ALL_ELIGIBLE
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SleepRuleError {
    RequiredPercentOutOfRange { required_percent: u8 },
}

impl std::fmt::Display for SleepRuleError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::RequiredPercentOutOfRange { required_percent } => write!(
                formatter,
                "sleep quorum percent {required_percent} is outside 1..=100"
            ),
        }
    }
}

impl std::error::Error for SleepRuleError {}

#[derive(Clone, Debug, PartialEq)]
struct PlayerSleepState {
    site: mclone_protocol::EntityPersistentId,
    dimension: DimensionKey,
    site_position: Vec3d,
    player_position: Vec3d,
    admitted_simulation_tick: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CivilTimeMutationError {
    DayTickOutOfRange {
        day_tick: u32,
    },
    CalendarDisabled,
    InvalidCalendarPolicy(mclone_season::SeasonCalendarError),
    DayOfYearOutOfRange {
        day_of_year: u16,
        days_per_year: u16,
    },
    ArithmeticOverflow,
}

impl std::fmt::Display for CivilTimeMutationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::DayTickOutOfRange { day_tick } => write!(
                formatter,
                "civil day tick {day_tick} is outside 0..{}",
                mclone_core::time::DAY_LENGTH_TICKS
            ),
            Self::CalendarDisabled => {
                formatter.write_str("the active world profile has no calendar")
            }
            Self::InvalidCalendarPolicy(error) => {
                write!(formatter, "invalid active calendar policy: {error}")
            }
            Self::DayOfYearOutOfRange {
                day_of_year,
                days_per_year,
            } => write!(
                formatter,
                "calendar day {day_of_year} is outside the one-based 1..={days_per_year} range"
            ),
            Self::ArithmeticOverflow => {
                formatter.write_str("civil-time mutation exceeds the supported clock range")
            }
        }
    }
}

impl std::error::Error for CivilTimeMutationError {}

impl Deref for RealmServer {
    type Target = DimensionRuntime;

    fn deref(&self) -> &Self::Target {
        &self.active_dimension
    }
}

impl DerefMut for RealmServer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.active_dimension
    }
}

#[cfg(mclone_vanilla_reference)]
#[derive(Clone)]
struct ServerBiomeSource {
    seed: i64,
    source: OverworldBiomeSource,
}

#[cfg(mclone_vanilla_reference)]
impl ServerBiomeSource {
    fn new(seed: i64) -> Self {
        Self {
            seed,
            source: OverworldBiomeSource::new(seed, false, false),
        }
    }

    fn block_position_biome_definition(
        &self,
        block_x: i32,
        block_z: i32,
    ) -> mclone_worldgen::biome::BiomeDefinition {
        self.source
            .get_block_position_biome_definition(self.seed, block_x, block_z)
    }
}

#[cfg(mclone_vanilla_reference)]
impl std::fmt::Debug for ServerBiomeSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerBiomeSource")
            .field("seed", &self.seed)
            .finish_non_exhaustive()
    }
}

/// Legacy mclone transient worlds start at the conventional `/time set day`
/// value. Typed persistent worlds initialize at vanilla's fresh-world value 0.
pub const INITIAL_DAY_TIME: u64 = 1000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CommandTarget {
    Player(ServerPlayerId),
}

/// Shared Rust-authored validation actor. Platform adapters may only enable or
/// disable the script; all admission, appearance, and movement facts travel
/// through ordinary authoritative player commands.
#[derive(Clone, Copy, Debug)]
struct DebugAuxiliaryPlayerScript {
    player_id: ServerPlayerId,
    view_requested: bool,
    accepted_position: bool,
    current_position: Vec3d,
    move_sequence: u64,
}

impl DebugAuxiliaryPlayerScript {
    fn new(player_id: ServerPlayerId) -> Self {
        Self {
            player_id,
            view_requested: false,
            accepted_position: false,
            current_position: Vec3d::new(8.5, 66.0, 8.5),
            move_sequence: 0,
        }
    }
}

#[derive(Debug)]
struct NaturalSpawningEvaluation {
    player_positions: Vec<Vec3d>,
    chunk_inputs: NaturalSpawnChunkInputs,
    plan: crate::entity::spawning::natural::NaturalSpawnPlan,
    creature_state: crate::entity::spawning::spawn_state::CategorySpawnState,
    creature_cadence_ready: bool,
    creature_cap_has_room: bool,
    entity_ticking_spawn_chunks_awaiting_entity_load: usize,
    dry_run: NaturalSpawnDryRunDiagnostics,
}

#[derive(Debug)]
struct NaturalSpawningTickResult {
    diagnostics: NaturalSpawningDiagnostics,
    spawned_entities: Vec<ServerEntityState>,
}

impl RealmServer {
    pub(crate) fn pending_initial_wildlife_entity_ticking_chunk_count(&self) -> usize {
        let entity_ticking = self
            .active_dimension
            .scheduler
            .entity_ticking_chunks()
            .into_iter()
            .collect::<BTreeSet<_>>();
        self.active_dimension
            .pending_initial_wildlife_chunks
            .iter()
            .filter(|chunk| entity_ticking.contains(chunk))
            .count()
    }

    pub(crate) fn wildlife_life_diagnostics(&self) -> Vec<crate::entity::WildlifeLifeDiagnostic> {
        self.active_dimension.entities.wildlife_life_diagnostics()
    }

    pub(crate) fn drain_wildlife_ecology_events(
        &mut self,
    ) -> Vec<crate::ecology::WildlifeEcologyEvent> {
        self.active_dimension.entities.drain_wildlife_events()
    }

    pub(crate) fn wildlife_remains_diagnostics(
        &self,
    ) -> Vec<crate::entity::WildlifeRemainsDiagnostic> {
        self.active_dimension
            .entities
            .wildlife_remains_diagnostics()
    }

    pub fn set_wildlife_lifecycle_tuning(&mut self, tuning: crate::WildlifeLifecycleTuning) {
        self.active_dimension.entities.set_wildlife_tuning(tuning);
    }

    pub fn wildlife_lifecycle_tuning(&self) -> crate::WildlifeLifecycleTuning {
        self.active_dimension.entities.wildlife_tuning()
    }

    pub fn wildlife_forage_cells(&self) -> Vec<crate::WildlifeForageCellSnapshot> {
        let calendar = self
            .season_calendar_policy
            .sample(self.day_time)
            .expect("validated realm calendar policy must remain sampleable");
        let sampler = self.active_dimension.seasonal_resource_sampler.clone();
        let opportunity_cache =
            crate::wildlife_resources::SeasonalWildlifeOpportunityCache::new(sampler, calendar);
        self.active_dimension
            .wildlife_resources
            .snapshots_with_opportunity(&|position, kind| {
                opportunity_cache.opportunity(position, kind)
            })
    }

    pub fn seasonal_wildlife_resource_sample(
        &self,
        position: crate::WildlifeForageCellPos,
        kind: crate::WildlifeResourceKind,
    ) -> Option<crate::SeasonalWildlifeResourceSample> {
        let calendar = self
            .season_calendar_policy
            .sample(self.day_time)
            .expect("validated realm calendar policy must remain sampleable");
        self.active_dimension
            .seasonal_resource_sampler
            .sample(position, kind, calendar)
    }

    /// Advances the ordinary entity/ecology owner over a caller-frozen loaded
    /// domain without spending time on unrelated scheduler, network, fluid,
    /// lighting, or presentation phases. The population runner proves this
    /// path against full authoritative ticks before every accelerated run.
    pub(crate) fn try_closed_wildlife_ecology_tick(
        &mut self,
        entity_ticking_chunks: &[ChunkPos],
    ) -> ChunkStoreResult<()> {
        let simulation_tick = self.simulation_tick.saturating_add(1);
        self.simulation_tick = simulation_tick;
        if self.daylight_cycle_running() {
            self.day_time = self.day_time.wrapping_add(1);
        }
        if self.world_metadata.is_some() {
            self.world_metadata_dirty = true;
        }

        let entity_chunks_before_tick = self.entities.persistent_entity_chunk_positions();
        let day_time = self.day_time;
        let calendar = self
            .season_calendar_policy
            .sample(day_time)
            .expect("validated realm calendar policy must remain sampleable");
        let seasonal_resource_sampler = self.active_dimension.seasonal_resource_sampler.clone();
        let seasonal_resource_opportunities =
            crate::wildlife_resources::SeasonalWildlifeOpportunityCache::new(
                seasonal_resource_sampler,
                calendar,
            );
        let runtime = &mut self.active_dimension;
        let scheduler = &runtime.scheduler;
        let closed_wildlife_blocks = &runtime.closed_wildlife_blocks;
        let frozen_block_at = |pos: BlockPos| {
            if let Some(block) = closed_wildlife_blocks.borrow().get(&pos).copied() {
                return block;
            }
            let block = scheduler
                .block_at_world(pos)
                .map(|block| BlockStateId(u32::from(block)));
            let mut cache = closed_wildlife_blocks.borrow_mut();
            if cache.len() >= CLOSED_WILDLIFE_BLOCK_CACHE_CAPACITY {
                cache.clear();
            }
            cache.insert(pos, block);
            block
        };
        let mut entity_updates = runtime.entities.tick_stationary_at_time(
            entity_ticking_chunks,
            &[],
            day_time,
            &frozen_block_at,
        );
        let entity_ticking_set = entity_ticking_chunks
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        entity_updates.extend(runtime.entities.tick_wildlife_lifecycle_with_opportunity(
            simulation_tick,
            entity_ticking_chunks,
            &mut runtime.wildlife_resources,
            &|position, kind| seasonal_resource_opportunities.opportunity(position, kind),
            &|pos| {
                entity_ticking_set
                    .contains(&pos.chunk_pos())
                    .then(|| frozen_block_at(pos))
                    .flatten()
            },
        ));

        let rabbit_digs = runtime.entities.drain_rabbit_digs();
        let rabbit_raids = runtime.entities.drain_rabbit_raids();
        let mut ecology_blocks_changed = false;
        for event in rabbit_digs {
            let completed = self
                .scheduler
                .block_at_world(event.target)
                .is_some_and(|block| matches!(block, mclone_worldgen::block::DIRT | GRASS_BLOCK))
                && self.set_block_from_simulation(event.target, AIR);
            if completed {
                ecology_blocks_changed = true;
                entity_updates.extend(
                    self.active_dimension
                        .entities
                        .complete_rabbit_dig(event.rabbit, event.target),
                );
            } else if let Some(updated) = self
                .active_dimension
                .entities
                .cancel_rabbit_dig(event.rabbit)
            {
                entity_updates.push(updated);
            }
        }
        for event in rabbit_raids {
            let Some(next) = self
                .scheduler
                .block_at_world(event.target)
                .and_then(rabbit_raid_next_state)
            else {
                continue;
            };
            if self.set_block_from_simulation(event.target, next)
                && let Some(updated) = self
                    .active_dimension
                    .entities
                    .complete_rabbit_raid(event.rabbit)
            {
                ecology_blocks_changed = true;
                entity_updates.push(updated);
            }
        }

        let bee_pollinations = self.active_dimension.entities.drain_bee_pollinations();
        ecology_blocks_changed |= !self.apply_bee_pollinations(&bee_pollinations).is_empty();
        if ecology_blocks_changed {
            self.active_dimension
                .closed_wildlife_blocks
                .borrow_mut()
                .clear();
        }
        let _ = self.scheduler.drain_pending_block_delta_events();
        let _ = self.active_dimension.entities.drain_mallard_calls();
        let _ = self.active_dimension.entities.drain_mallard_tracks();
        let _ = self
            .active_dimension
            .entities
            .drain_hatched_mallard_positions();
        let _ = self.active_dimension.entities.drain_deer_sounds();
        let _ = self.active_dimension.entities.drain_bee_sounds();
        let _ = self.active_dimension.entities.drain_rabbit_sounds();
        let _ = self.active_dimension.entities.drain_squirrel_sounds();

        let entity_chunks_after_tick = self.entities.persistent_entity_chunk_positions();
        self.mark_entity_chunk_index_changes(entity_chunks_before_tick, entity_chunks_after_tick);
        self.mark_entity_updates_dirty(&entity_updates);
        Ok(())
    }

    pub(crate) const fn rabbit_ecology_diagnostics(
        &self,
    ) -> crate::entity::RabbitEcologyTickDiagnostics {
        self.active_dimension.entities.rabbit_ecology_diagnostics()
    }

    pub fn new(seed: i64) -> Self {
        Self::with_chunk_store(seed, Box::<NullChunkSnapshotStore>::default())
    }

    pub fn new_in_realm(realm_id: RealmId, seed: i64) -> Self {
        Self::with_chunk_store_in_realm(realm_id, seed, Box::<NullChunkSnapshotStore>::default())
    }

    pub fn local_integrated(seed: i64) -> Self {
        Self::with_player_chunk_tracking_policy(seed, PlayerChunkTrackingPolicy::java_max())
    }

    pub fn with_chunk_store(seed: i64, store: Box<dyn ChunkSnapshotStore>) -> Self {
        Self::with_chunk_store_in_realm(RealmId::LEGACY_SINGLE_REALM, seed, store)
    }

    pub fn with_chunk_store_in_realm(
        realm_id: RealmId,
        seed: i64,
        store: Box<dyn ChunkSnapshotStore>,
    ) -> Self {
        Self::with_scheduler_in_realm(realm_id, seed, ChunkScheduler::with_store(seed, store))
    }

    pub fn with_world_store(seed: i64, store: Box<dyn WorldStore>) -> Self {
        Self::with_world_store_in_realm(RealmId::LEGACY_SINGLE_REALM, seed, store)
    }

    pub fn with_world_store_and_dimension_definition(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_world_store(seed, store),
            PlayerChunkTrackingPolicy::default(),
        )
    }

    pub fn with_world_store_in_realm(
        realm_id: RealmId,
        seed: i64,
        store: Box<dyn WorldStore>,
    ) -> Self {
        Self::with_scheduler_in_realm(
            realm_id,
            seed,
            ChunkScheduler::with_world_store(seed, store),
        )
    }

    pub fn local_integrated_with_world_store(seed: i64, store: Box<dyn WorldStore>) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::with_world_store(seed, store),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    pub fn local_integrated_with_dimension_definition(
        definition: crate::DimensionDefinition,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::new(seed),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    pub fn local_integrated_with_world_store_and_dimension_definition(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_world_store(seed, store),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    pub fn local_integrated_with_external_load_world_store(
        seed: i64,
        store: Box<dyn WorldStore>,
    ) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::with_external_load_world_store(seed, store),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    pub fn local_integrated_with_external_load_world_store_and_dimension_definition(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_external_load_world_store(seed, store),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_with_threaded_world_store(
        seed: i64,
        store: Box<dyn WorldStore + Send>,
    ) -> ChunkStoreResult<Self> {
        Ok(Self::with_scheduler(
            seed,
            ChunkScheduler::try_with_threaded_world_store(seed, store)?,
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_with_threaded_sqlite_world_dir(
        seed: i64,
        world_dir: impl AsRef<Path>,
    ) -> ChunkStoreResult<Self> {
        let store = crate::persistence::SqliteWorldStore::open_world_dir(world_dir)?;
        Self::try_with_threaded_world_store(seed, Box::new(store))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_with_threaded_sqlite_world_dir_dimension_definition(
        definition: crate::DimensionDefinition,
        world_dir: impl AsRef<Path>,
    ) -> ChunkStoreResult<Self> {
        definition
            .generation_profile
            .validate_topology(definition.topology)
            .map_err(ChunkStoreError::InvalidData)?;
        let store = crate::persistence::SqliteWorldStore::open_world_dir(world_dir)?;
        let seed = definition.seed;
        Ok(
            Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
                RealmId::LEGACY_SINGLE_REALM,
                definition,
                ChunkScheduler::try_with_threaded_world_store(seed, Box::new(store))?,
                PlayerChunkTrackingPolicy::default(),
            ),
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn try_with_threaded_sqlite_world_dir_dimension_definition_and_player_chunk_tracking_policy(
        definition: crate::DimensionDefinition,
        world_dir: impl AsRef<Path>,
        policy: PlayerChunkTrackingPolicy,
    ) -> ChunkStoreResult<Self> {
        definition
            .generation_profile
            .validate_topology(definition.topology)
            .map_err(ChunkStoreError::InvalidData)?;
        let store = crate::persistence::SqliteWorldStore::open_world_dir(world_dir)?;
        let seed = definition.seed;
        Ok(
            Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
                RealmId::LEGACY_SINGLE_REALM,
                definition,
                ChunkScheduler::try_with_threaded_world_store(seed, Box::new(store))?,
                policy,
            ),
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn try_with_threaded_world_store_dimension_definition_and_player_chunk_tracking_policy(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore + Send>,
        policy: PlayerChunkTrackingPolicy,
    ) -> ChunkStoreResult<Self> {
        definition
            .generation_profile
            .validate_topology(definition.topology)
            .map_err(ChunkStoreError::InvalidData)?;
        let seed = definition.seed;
        Ok(
            Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
                RealmId::LEGACY_SINGLE_REALM,
                definition,
                ChunkScheduler::try_with_threaded_world_store(seed, store)?,
                policy,
            ),
        )
    }

    pub(crate) fn with_player_chunk_tracking_policy(
        seed: i64,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::new(seed),
            policy,
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn with_wasm_job_workers(seed: i64, config: WasmServerJobWorkerConfig) -> Self {
        Self::with_scheduler(
            seed,
            ChunkScheduler::with_wasm_job_workers(
                seed,
                Box::<NullChunkSnapshotStore>::default(),
                config,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_wasm_job_workers(
        seed: i64,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::with_wasm_job_workers(
                seed,
                Box::<NullChunkSnapshotStore>::default(),
                config,
            ),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_wasm_job_workers(
                seed,
                Box::<NullChunkSnapshotStore>::default(),
                config,
            ),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_world_store_and_wasm_job_workers(
        seed: i64,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::with_world_store_and_wasm_job_workers(seed, store, config),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_world_store_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_world_store_and_wasm_job_workers(seed, store, config),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_external_load_world_store_and_wasm_job_workers(
        seed: i64,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            seed,
            ChunkScheduler::with_external_load_world_store_and_wasm_job_workers(
                seed, store, config,
            ),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_external_load_world_store_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::with_external_load_world_store_and_wasm_job_workers(
                seed, store, config,
            ),
            PlayerChunkTrackingPolicy::java_max(),
        )
    }

    fn with_scheduler(seed: i64, scheduler: ChunkScheduler) -> Self {
        Self::with_scheduler_in_realm(RealmId::LEGACY_SINGLE_REALM, seed, scheduler)
    }

    fn with_scheduler_in_realm(realm_id: RealmId, seed: i64, scheduler: ChunkScheduler) -> Self {
        Self::with_scheduler_and_player_chunk_tracking_policy(
            realm_id,
            seed,
            scheduler,
            PlayerChunkTrackingPolicy::default(),
        )
    }

    fn with_scheduler_and_player_chunk_tracking_policy(
        realm_id: RealmId,
        seed: i64,
        scheduler: ChunkScheduler,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        let overworld_definition =
            crate::DimensionDefinition::overworld(seed, WorldGenerationProfile::runtime_default());
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            realm_id,
            overworld_definition,
            scheduler,
            policy,
        )
    }

    fn with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
        realm_id: RealmId,
        overworld_definition: crate::DimensionDefinition,
        scheduler: ChunkScheduler,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        let seed = overworld_definition.seed;
        let season_calendar_policy = overworld_definition
            .generation_profile
            .season_calendar_policy();
        let overworld_key = DimensionKey::overworld();
        let active_dimension = DimensionRuntime::new(
            overworld_key,
            overworld_definition.clone(),
            scheduler,
            policy,
        );
        Self {
            realm_id,
            dimensions: DimensionRegistry::single_overworld_definition(overworld_definition),
            seed,
            active_dimension,
            inactive_dimensions: BTreeMap::new(),
            simulation_tick: 0,
            gameplay_rate_hz: crate::DEFAULT_GAMEPLAY_RATE_HZ,
            day_time: INITIAL_DAY_TIME,
            season_calendar_policy,
            do_daylight_cycle: true,
            day_time_frozen: false,
            day_time_debug_override: false,
            world_metadata: None,
            world_metadata_dirty: false,
            intro_homestead_plan: None,
            scheduled_fluid_ticks_frozen: false,
            debug_passive_showcase_enabled: true,
            natural_spawning_enabled: true,
            world_behavior_profile: WorldBehaviorProfile::default(),
            starter_content: StarterContentDescriptor::Wild,
            players: ServerPlayerList::default(),
            observers: BTreeMap::new(),
            next_observer_id: 0,
            pending_dimension_transfers: BTreeMap::new(),
            pending_player_respawns: BTreeMap::new(),
            sleep_rule: SleepRule::default(),
            sleeping_players: BTreeMap::new(),
            debug_auxiliary_player_script: None,
        }
    }

    pub(crate) fn with_player_chunk_tracking_policy_and_dimension_definition(
        definition: crate::DimensionDefinition,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        let seed = definition.seed;
        Self::with_scheduler_dimension_definition_and_player_chunk_tracking_policy(
            RealmId::LEGACY_SINGLE_REALM,
            definition,
            ChunkScheduler::new(seed),
            policy,
        )
    }

    pub const fn seed(&self) -> i64 {
        self.seed
    }

    pub const fn realm_id(&self) -> RealmId {
        self.realm_id
    }

    pub fn dimensions(&self) -> &DimensionRegistry {
        &self.dimensions
    }

    pub fn dimension_definition(&self, key: &DimensionKey) -> Option<&crate::DimensionDefinition> {
        self.dimensions.get(key)
    }

    pub fn active_dimension_key(&self) -> &DimensionKey {
        &self.active_dimension.key
    }

    pub fn loaded_dimension_keys(&self) -> Vec<DimensionKey> {
        let mut keys = self.inactive_dimensions.keys().cloned().collect::<Vec<_>>();
        keys.push(self.active_dimension.key.clone());
        keys.sort();
        keys
    }

    pub fn dimension_runtime(&self, key: &DimensionKey) -> Option<&DimensionRuntime> {
        if &self.active_dimension.key == key {
            Some(&self.active_dimension)
        } else {
            self.inactive_dimensions.get(key)
        }
    }

    pub fn player_dimension(&self, player_id: ServerPlayerId) -> Option<&DimensionKey> {
        self.players.dimension(player_id)
    }

    pub fn observer_dimension(&self, observer_id: ObserverId) -> Option<&DimensionKey> {
        self.observers.get(&observer_id)
    }

    pub fn observer_count(&self) -> usize {
        self.observers.len()
    }

    pub fn realm_interest_diagnostics(&self) -> RealmInterestDiagnostics {
        let dimensions = self
            .loaded_dimension_keys()
            .into_iter()
            .filter_map(|dimension| {
                let runtime = self.dimension_runtime(&dimension)?;
                let chunk_tracking = runtime.chunk_tracking.diagnostics();
                Some(DimensionInterestDiagnostics {
                    dimension,
                    player_count: chunk_tracking.player_count,
                    observer_count: chunk_tracking.observer_count,
                    ticking_chunks: runtime.scheduler.block_ticking_chunk_count(),
                    entity_ticking_chunks: runtime.scheduler.entity_ticking_chunk_count(),
                    pending_persistence_loads: runtime.scheduler.pending_persistence_load_count(),
                    pending_persistence_saves: runtime.scheduler.pending_persistence_save_count(),
                    chunk_tracking,
                })
            })
            .collect::<Vec<_>>();
        RealmInterestDiagnostics {
            realm_id: self.realm_id,
            active_dimension: self.active_dimension.key.clone(),
            loaded_dimension_count: dimensions.len(),
            player_count: self.players.len(),
            observer_count: self.observers.len(),
            dimensions,
            transfers: self
                .pending_dimension_transfers
                .iter()
                .map(|(player_id, transfer)| PlayerDimensionTransferDiagnostics {
                    player_id: *player_id,
                    source: transfer.source.clone(),
                    destination: transfer.destination.clone(),
                    preferred_position: transfer.preferred_position,
                    phase: transfer.phase,
                })
                .collect(),
        }
    }

    pub fn register_dimension(&mut self, record: DimensionRecord) -> ChunkStoreResult<bool> {
        record
            .definition
            .generation_profile
            .validate_topology(record.definition.topology)
            .map_err(ChunkStoreError::InvalidData)?;
        let spawn_center = initial_spawn_center_for_descriptor(
            record.definition.seed,
            record.definition.generation_profile,
            record.definition.topology,
        );
        if record
            .definition
            .topology
            .canonicalize_chunk(spawn_center)
            .is_none()
        {
            return Err(ChunkStoreError::InvalidData(format!(
                "initial spawn chunk ({}, {}) is outside the dimension topology",
                spawn_center.x, spawn_center.z
            )));
        }
        let already_registered = if let Some(existing) = self.dimensions.get(&record.key) {
            if existing != &record.definition {
                return Err(ChunkStoreError::InvalidData(format!(
                    "dimension {} is already registered with a different definition",
                    record.key
                )));
            }
            true
        } else {
            false
        };

        if self.dimension_runtime(&record.key).is_some() {
            return Ok(false);
        }

        let key = record.key.clone();
        let definition = record.definition.clone();
        if !already_registered {
            match self
                .active_dimension
                .scheduler
                .save_dimension_blocking(record)?
            {
                StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {}
                StoreWriteOutcome::SkippedCachePressure => {
                    return Err(ChunkStoreError::InvalidData(format!(
                        "durable dimension {key} registration hit cache-only pressure"
                    )));
                }
                StoreWriteOutcome::SkippedOnClose => {
                    return Err(ChunkStoreError::Closed(format!(
                        "dimension {key} registration was skipped on close"
                    )));
                }
            }
            self.dimensions
                .insert(key.clone(), definition.clone())
                .map_err(ChunkStoreError::InvalidData)?;
        }
        let runtime = self.build_dimension_runtime(key.clone(), definition)?;
        self.inactive_dimensions.insert(key, runtime);
        Ok(true)
    }

    fn build_dimension_runtime(
        &self,
        key: DimensionKey,
        definition: crate::DimensionDefinition,
    ) -> ChunkStoreResult<DimensionRuntime> {
        let policy = self.active_dimension.chunk_tracking.policy();
        let lighting_enabled = self.active_dimension.scheduler.lighting_enabled();
        let light_status_batch_size = self.active_dimension.scheduler.light_status_batch_size();
        let debug_light_admission_delay_ticks = self
            .active_dimension
            .scheduler
            .debug_light_admission_delay_ticks();
        let publication_budget = self.active_dimension.scheduler.publication_budget_config();
        let mailbox = self
            .active_dimension
            .scheduler
            .persistence_scoped_to_dimension(key.clone());
        let mut scheduler = ChunkScheduler::with_persistence(definition.seed, mailbox);
        scheduler.set_world_generation_profile(definition.generation_profile)?;
        scheduler.set_lighting_enabled(lighting_enabled);
        scheduler.set_light_status_batch_size(light_status_batch_size);
        scheduler.set_debug_light_admission_delay_ticks(debug_light_admission_delay_ticks);
        scheduler.set_publication_budget_config(publication_budget);
        Ok(DimensionRuntime::new(key, definition, scheduler, policy))
    }

    pub fn unload_dimension(&mut self, key: &DimensionKey) -> ChunkStoreResult<bool> {
        if key == &DimensionKey::overworld()
            || self
                .players
                .iter()
                .any(|(_, player)| &player.dimension == key)
            || self.observers.values().any(|dimension| dimension == key)
        {
            return Ok(false);
        }
        if &self.active_dimension.key == key {
            self.activate_dimension(&DimensionKey::overworld())?;
        }
        let Some(mut runtime) = self.inactive_dimensions.remove(key) else {
            return Ok(false);
        };
        save_dirty_dimension_runtime(&mut runtime, self.simulation_tick)?;
        runtime.scheduler.flush_persistence()?;
        Ok(true)
    }

    fn activate_dimension(&mut self, key: &DimensionKey) -> ChunkStoreResult<()> {
        if &self.active_dimension.key == key {
            return Ok(());
        }
        if !self.inactive_dimensions.contains_key(key) {
            let definition = self.dimensions.get(key).cloned().ok_or_else(|| {
                ChunkStoreError::InvalidData(format!("dimension {key} is not registered"))
            })?;
            let runtime = self.build_dimension_runtime(key.clone(), definition)?;
            self.inactive_dimensions.insert(key.clone(), runtime);
        }
        let Some(mut next) = self.inactive_dimensions.remove(key) else {
            return Err(ChunkStoreError::InvalidData(format!(
                "dimension {key} is not loaded"
            )));
        };
        std::mem::swap(&mut self.active_dimension, &mut next);
        self.inactive_dimensions.insert(next.key.clone(), next);
        Ok(())
    }

    fn activate_player_dimension(&mut self, player_id: ServerPlayerId) -> ChunkStoreResult<()> {
        let key = self
            .players
            .dimension(player_id)
            .cloned()
            .ok_or_else(|| unknown_player_error(player_id))?;
        self.activate_dimension(&key)
    }

    pub const fn simulation_tick(&self) -> u64 {
        self.simulation_tick
    }

    /// Durable vanilla `gameTime` semantics. `simulation_tick()` remains as a
    /// compatibility name while callers migrate to the world-clock vocabulary.
    pub const fn game_time(&self) -> u64 {
        self.simulation_tick
    }

    /// Authoritative world day-time in ticks, driving the day/night cycle.
    pub const fn day_time(&self) -> u64 {
        self.day_time
    }

    pub const fn season_calendar_policy(&self) -> mclone_season::SeasonCalendarPolicy {
        self.season_calendar_policy
    }

    pub fn season_calendar_sample(
        &self,
    ) -> Result<
        Option<mclone_season::AuthoritativeCalendarSample>,
        mclone_season::SeasonCalendarError,
    > {
        self.season_calendar_policy.sample(self.day_time)
    }

    /// Set the authoritative day-time. Debug hook for forcing a starting time.
    pub fn set_day_time(&mut self, day_time: u64) {
        self.day_time = day_time;
        self.day_time_debug_override = true;
        self.queue_time_update_for_all_interest_sources(self.time_update());
    }

    /// Durably changes only the time within the current civil day.
    pub fn set_time_of_day_preserving_date(
        &mut self,
        day_tick: u32,
    ) -> Result<u64, CivilTimeMutationError> {
        validate_civil_day_tick(day_tick)?;
        let day_length = mclone_core::time::DAY_LENGTH_TICKS;
        let day_start = self.day_time - self.day_time % day_length;
        let civil_time = day_start
            .checked_add(u64::from(day_tick))
            .ok_or(CivilTimeMutationError::ArithmeticOverflow)?;
        self.apply_durable_civil_time(civil_time, true);
        Ok(civil_time)
    }

    /// Durably selects a zero-based calendar year and one-based day in it.
    pub fn set_calendar_date(
        &mut self,
        year_index: u64,
        day_of_year: u16,
        day_tick: Option<u32>,
    ) -> Result<u64, CivilTimeMutationError> {
        self.season_calendar_policy
            .validate()
            .map_err(CivilTimeMutationError::InvalidCalendarPolicy)?;
        let Some(days_per_year) = self.season_calendar_policy.days_per_year() else {
            return Err(CivilTimeMutationError::CalendarDisabled);
        };
        if day_of_year == 0 || day_of_year > days_per_year {
            return Err(CivilTimeMutationError::DayOfYearOutOfRange {
                day_of_year,
                days_per_year,
            });
        }
        let day_tick =
            day_tick.unwrap_or((self.day_time % mclone_core::time::DAY_LENGTH_TICKS) as u32);
        validate_civil_day_tick(day_tick)?;

        let absolute_day = year_index
            .checked_mul(u64::from(days_per_year))
            .and_then(|year_start| year_start.checked_add(u64::from(day_of_year - 1)))
            .ok_or(CivilTimeMutationError::ArithmeticOverflow)?;
        let civil_time = absolute_day
            .checked_mul(mclone_core::time::DAY_LENGTH_TICKS)
            .and_then(|day_start| day_start.checked_add(u64::from(day_tick)))
            .ok_or(CivilTimeMutationError::ArithmeticOverflow)?;
        self.apply_durable_civil_time(civil_time, true);
        Ok(civil_time)
    }

    /// Durably advances to day tick zero of the following absolute day.
    pub fn advance_to_next_morning(&mut self) -> Result<u64, CivilTimeMutationError> {
        let civil_time = next_morning_civil_time(self.day_time)?;
        self.apply_durable_civil_time(civil_time, true);
        Ok(civil_time)
    }

    fn apply_durable_civil_time(&mut self, civil_time: u64, publish: bool) {
        self.day_time = civil_time;
        self.day_time_debug_override = false;
        if self.world_metadata.is_some() {
            self.world_metadata_dirty = true;
        }
        if publish {
            self.queue_time_update_for_all_interest_sources(self.time_update());
            if !self.sleeping_players.is_empty() {
                self.sleeping_players.clear();
                self.queue_sleep_state_updates_for_all_players();
            }
        }
    }

    pub const fn sleep_rule(&self) -> SleepRule {
        self.sleep_rule
    }

    pub fn set_sleep_rule(&mut self, rule: SleepRule) {
        if self.sleep_rule == rule {
            return;
        }
        self.sleep_rule = rule;
        self.queue_sleep_state_updates_for_all_players();
    }

    pub fn sleeping_player_count(&self) -> usize {
        self.sleeping_players.len()
    }

    pub fn player_is_sleeping(&self, player_id: ServerPlayerId) -> bool {
        self.sleeping_players.contains_key(&player_id)
    }

    fn sleep_counts(&self) -> (u32, u32) {
        let eligible_players = self
            .players
            .iter()
            .filter(|(player_id, player)| self.player_is_sleep_eligible(*player_id, player))
            .count();
        let sleeping_players = self
            .sleeping_players
            .keys()
            .filter(|player_id| {
                self.players
                    .get(**player_id)
                    .is_some_and(|player| self.player_is_sleep_eligible(**player_id, player))
            })
            .count();
        (
            u32::try_from(sleeping_players).unwrap_or(u32::MAX),
            u32::try_from(eligible_players).unwrap_or(u32::MAX),
        )
    }

    fn player_is_sleep_eligible(
        &self,
        player_id: ServerPlayerId,
        player: &crate::players::ServerPlayerEntry,
    ) -> bool {
        !player.vitals.is_dead()
            && player.state.has_accepted_position()
            && !self.pending_dimension_transfers.contains_key(&player_id)
            && !self.pending_player_respawns.contains_key(&player_id)
    }

    fn sleep_state_update_for_player(&self, player_id: ServerPlayerId) -> SleepStateUpdate {
        let (sleeping_players, eligible_players) = self.sleep_counts();
        SleepStateUpdate {
            sleeping: self.sleeping_players.contains_key(&player_id),
            sleeping_players,
            eligible_players,
        }
    }

    fn queue_sleep_state_updates_for_all_players(&mut self) {
        let player_ids = self
            .players
            .iter()
            .map(|(player_id, _)| player_id)
            .collect::<Vec<_>>();
        for player_id in player_ids {
            let update = ServerUpdate::SleepState(self.sleep_state_update_for_player(player_id));
            self.queue_update_for_player_in_current_dimension(player_id, update);
        }
    }

    fn sleep_state_update_after_target_change(
        &mut self,
        player_id: ServerPlayerId,
    ) -> ServerUpdate {
        let player_ids = self
            .players
            .iter()
            .map(|(candidate, _)| candidate)
            .collect::<Vec<_>>();
        for candidate in player_ids {
            if candidate != player_id {
                let update =
                    ServerUpdate::SleepState(self.sleep_state_update_for_player(candidate));
                self.queue_update_for_player_in_current_dimension(candidate, update);
            }
        }
        ServerUpdate::SleepState(self.sleep_state_update_for_player(player_id))
    }

    fn cancel_sleep_for_player(&mut self, player_id: ServerPlayerId) -> Option<ServerUpdate> {
        self.sleeping_players.remove(&player_id)?;
        Some(self.sleep_state_update_after_target_change(player_id))
    }

    fn cancel_sleepers_using_site(&mut self, site: mclone_protocol::EntityPersistentId) {
        let before = self.sleeping_players.len();
        self.sleeping_players
            .retain(|_, sleeping| sleeping.site != site);
        if self.sleeping_players.len() != before {
            self.queue_sleep_state_updates_for_all_players();
        }
    }

    fn invalidate_stale_sleep_states(&mut self) -> bool {
        let invalid = self
            .sleeping_players
            .iter()
            .filter_map(|(player_id, sleeping)| {
                (!self.sleep_state_is_valid(*player_id, sleeping)).then_some(*player_id)
            })
            .collect::<Vec<_>>();
        for player_id in &invalid {
            self.sleeping_players.remove(player_id);
        }
        if !invalid.is_empty() {
            self.queue_sleep_state_updates_for_all_players();
        }
        !invalid.is_empty()
    }

    fn sleep_state_is_valid(&self, player_id: ServerPlayerId, sleeping: &PlayerSleepState) -> bool {
        let Some(player) = self.players.get(player_id) else {
            return false;
        };
        if !self.player_is_sleep_eligible(player_id, player)
            || player.dimension != sleeping.dimension
            || player
                .state
                .position()
                .distance_to_sqr(sleeping.player_position)
                > 1.0e-8
            || sleeping.admitted_simulation_tick > self.simulation_tick
        {
            return false;
        }
        let Some(runtime) = self.dimension_runtime(&sleeping.dimension) else {
            return false;
        };
        let Some(site) = runtime.entities.state_by_persistent_id(sleeping.site) else {
            return false;
        };
        site.alive
            && site.kind == EntityKind::SleepingMat
            && site.position.distance_to_sqr(sleeping.site_position) <= 1.0e-8
            && player.state.position().distance_to_sqr(site.position) < ENTITY_INTERACTION_REACH_SQR
    }

    fn resolve_sleep_quorum_at_tick_boundary(&mut self) -> Result<bool, CivilTimeMutationError> {
        self.invalidate_stale_sleep_states();
        if self.sleeping_players.is_empty() {
            return Ok(false);
        }
        let (sleeping_players, eligible_players) = self.sleep_counts();
        let required = self.sleep_rule.required_sleepers(eligible_players);
        if eligible_players == 0 || sleeping_players < required {
            return Ok(false);
        }

        let morning = next_morning_civil_time(self.day_time)?;
        self.sleeping_players.clear();
        self.apply_durable_civil_time(morning, false);
        Ok(true)
    }

    /// Durable daylight gamerule. Debug `--freeze-time` is layered separately
    /// and never changes this saved value.
    pub fn set_do_daylight_cycle(&mut self, enabled: bool) {
        if self.do_daylight_cycle == enabled {
            return;
        }
        self.do_daylight_cycle = enabled;
        if self.world_metadata.is_some() {
            self.world_metadata_dirty = true;
        }
    }

    pub const fn do_daylight_cycle(&self) -> bool {
        self.do_daylight_cycle
    }

    pub const fn daylight_cycle_running(&self) -> bool {
        self.do_daylight_cycle && !self.day_time_frozen
    }

    /// Freeze or resume the day/night clock. While frozen, simulation ticks leave
    /// `day_time` unchanged (debug hook for inspecting a fixed time of day).
    pub fn set_day_time_frozen(&mut self, frozen: bool) {
        if self.day_time_frozen == frozen {
            return;
        }
        self.day_time_frozen = frozen;
        self.queue_time_update_for_all_interest_sources(self.time_update());
    }

    pub fn initialize_world_metadata_blocking(&mut self) -> ChunkStoreResult<WorldMetadata> {
        self.initialize_world_metadata_at_unix_millis(current_unix_millis())
    }

    pub fn initialize_world_metadata_at_unix_millis(
        &mut self,
        now_unix_millis: u64,
    ) -> ChunkStoreResult<WorldMetadata> {
        self.activate_dimension(&DimensionKey::overworld())?;
        if let Some(metadata) = &self.world_metadata {
            return Ok(metadata.clone());
        }
        let load = self.scheduler.load_world_metadata_blocking()?;
        let metadata_was_present = load.record.is_some();
        let requested_generation = self.scheduler.world_generation_profile();
        let requested_starter_content = self.starter_content;
        let mut metadata_needs_migration = false;
        let mut metadata = match load.record {
            Some(mut metadata) => {
                validate_world_metadata(
                    &metadata,
                    self.seed,
                    requested_generation,
                    requested_starter_content,
                    self.world_behavior_profile,
                )?;
                if metadata.codec_version != crate::persistence::WORLD_METADATA_VERSION {
                    metadata_needs_migration = true;
                }
                if metadata.realm_id == RealmId::LEGACY_SINGLE_REALM {
                    if self.realm_id == RealmId::LEGACY_SINGLE_REALM {
                        self.realm_id = fresh_realm_id();
                    }
                    metadata.realm_id = self.realm_id;
                    metadata_needs_migration = true;
                } else {
                    if self.realm_id != RealmId::LEGACY_SINGLE_REALM
                        && self.realm_id != metadata.realm_id
                    {
                        return Err(ChunkStoreError::InvalidData(format!(
                            "realm id mismatch: stored {}, requested {}",
                            metadata.realm_id, self.realm_id
                        )));
                    }
                    self.realm_id = metadata.realm_id;
                }
                if metadata_needs_migration {
                    metadata.codec_version = crate::persistence::WORLD_METADATA_VERSION;
                    metadata.revision = metadata.revision.saturating_add(1);
                }
                metadata
            }
            None if load.legacy_records_present => {
                if self.realm_id == RealmId::LEGACY_SINGLE_REALM {
                    self.realm_id = fresh_realm_id();
                }
                let mut metadata = WorldMetadata::new_in_realm(
                    self.realm_id,
                    self.seed,
                    requested_generation,
                    self.world_behavior_profile,
                    now_unix_millis,
                )
                .with_starter_content(requested_starter_content);
                metadata.day_time = INITIAL_DAY_TIME;
                metadata
            }
            None => {
                if self.realm_id == RealmId::LEGACY_SINGLE_REALM {
                    self.realm_id = fresh_realm_id();
                }
                WorldMetadata::new_in_realm(
                    self.realm_id,
                    self.seed,
                    requested_generation,
                    self.world_behavior_profile,
                    now_unix_millis,
                )
                .with_starter_content(requested_starter_content)
            }
        };
        self.active_dimension.deer_population = self
            .scheduler
            .load_saved_data_blocking(DEER_POPULATION_HISTORY_KEY.to_owned())?
            .map(DeerPopulationHistory::from_saved)
            .transpose()?
            .unwrap_or_default();
        self.active_dimension.wildlife_resources = self
            .scheduler
            .load_saved_data_blocking(
                crate::wildlife_resources::WILDLIFE_RESOURCE_SAVED_DATA_KEY.to_owned(),
            )?
            .map(crate::wildlife_resources::WildlifeResourceLedger::from_saved)
            .transpose()?
            .unwrap_or_default();
        if !metadata_was_present || metadata_needs_migration {
            match self
                .scheduler
                .save_world_metadata_blocking(metadata.clone())?
            {
                StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {}
                StoreWriteOutcome::SkippedCachePressure => {
                    return Err(ChunkStoreError::InvalidData(
                        "durable world metadata initialization hit cache-only pressure".to_owned(),
                    ));
                }
                StoreWriteOutcome::SkippedOnClose => {
                    return Err(ChunkStoreError::Closed(
                        "world metadata initialization was skipped on close".to_owned(),
                    ));
                }
            }
        }
        let overworld_record = DimensionRecord {
            key: DimensionKey::overworld(),
            codec_version: crate::DIMENSION_RECORD_VERSION,
            revision: 1,
            definition: self.active_dimension.definition.clone(),
        };
        match self
            .scheduler
            .load_dimension_blocking(DimensionKey::overworld())?
        {
            Some(stored)
                if stored.key != overworld_record.key
                    || stored.definition != overworld_record.definition =>
            {
                return Err(ChunkStoreError::InvalidData(format!(
                    "stored {} dimension definition does not match realm metadata",
                    stored.key
                )));
            }
            Some(_) => {}
            None => match self.scheduler.save_dimension_blocking(overworld_record)? {
                StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {}
                StoreWriteOutcome::SkippedCachePressure => {
                    return Err(ChunkStoreError::InvalidData(
                        "durable Overworld initialization hit cache-only pressure".to_owned(),
                    ));
                }
                StoreWriteOutcome::SkippedOnClose => {
                    return Err(ChunkStoreError::Closed(
                        "Overworld dimension initialization was skipped on close".to_owned(),
                    ));
                }
            },
        }
        self.initialize_intro_homestead_plan(&mut metadata)?;
        self.simulation_tick = metadata.game_time;
        self.day_time = metadata.day_time;
        self.season_calendar_policy = metadata.season_calendar_policy;
        self.do_daylight_cycle = metadata.do_daylight_cycle;
        self.day_time_debug_override = false;
        self.world_metadata_dirty = false;
        metadata.last_played_unix_millis = metadata
            .last_played_unix_millis
            .max(metadata.created_unix_millis);
        self.world_metadata = Some(metadata.clone());
        Ok(metadata)
    }

    fn initialize_intro_homestead_plan(
        &mut self,
        metadata: &mut WorldMetadata,
    ) -> ChunkStoreResult<()> {
        if metadata.starter_content == StarterContentDescriptor::Wild {
            if metadata.realized_starter_plan.is_some() {
                return Err(ChunkStoreError::InvalidData(
                    "Wild Start world metadata cannot bind a realized starter plan".to_owned(),
                ));
            }
            self.intro_homestead_plan = None;
            self.scheduler.set_intro_homestead_structure_overlay(None)?;
            self.scheduler.set_intro_homestead_terrain_overlay(None)?;
            return Ok(());
        }

        let stored = self
            .scheduler
            .load_saved_data_blocking(REALIZED_STARTER_PLAN_SAVED_DATA_KEY.to_owned())?;
        let plan = match (metadata.realized_starter_plan, stored) {
            (Some(_), None) => {
                return Err(ChunkStoreError::InvalidData(
                    "world metadata binds a realized starter plan whose body is missing".to_owned(),
                ));
            }
            (identity, Some(record)) => {
                let plan =
                    decode_intro_homestead_plan(&record).map_err(ChunkStoreError::InvalidData)?;
                validate_intro_homestead_plan_for_world(
                    &plan,
                    self.seed,
                    metadata.world_generation_profile,
                    self.active_dimension.definition.topology,
                )
                .map_err(ChunkStoreError::InvalidData)?;
                let plan_identity = plan.identity().map_err(ChunkStoreError::InvalidData)?;
                if let Some(identity) = identity {
                    if identity != plan_identity {
                        return Err(ChunkStoreError::InvalidData(
                            "world metadata realized-plan identity does not match its body"
                                .to_owned(),
                        ));
                    }
                } else {
                    self.bind_intro_homestead_plan_metadata(metadata, plan_identity)?;
                }
                plan
            }
            (None, None) => {
                let plan = realize_intro_homestead_plan(
                    self.seed,
                    metadata.world_generation_profile,
                    self.active_dimension.definition.topology,
                )
                .map_err(ChunkStoreError::InvalidData)?;
                let identity = plan.identity().map_err(ChunkStoreError::InvalidData)?;
                let record = plan
                    .saved_data_record()
                    .map_err(ChunkStoreError::InvalidData)?;
                self.scheduler.save_saved_data_blocking(record)?;
                self.bind_intro_homestead_plan_metadata(metadata, identity)?;
                plan
            }
        };
        let terrain_overlay = IntroHomesteadTerrainOverlay::new(plan.clone())
            .map_err(ChunkStoreError::InvalidData)?;
        let structure_overlay = IntroHomesteadStructureOverlay::farmstead_composition(
            plan.clone(),
            self.active_dimension.definition.topology,
        )
        .map_err(ChunkStoreError::InvalidData)?;
        self.scheduler
            .set_intro_homestead_terrain_overlay(Some(terrain_overlay))?;
        self.scheduler
            .set_intro_homestead_structure_overlay(Some(structure_overlay))?;
        self.intro_homestead_plan = Some(plan);
        Ok(())
    }

    fn bind_intro_homestead_plan_metadata(
        &mut self,
        metadata: &mut WorldMetadata,
        identity: crate::RealizedStarterPlanIdentity,
    ) -> ChunkStoreResult<()> {
        metadata.realized_starter_plan = Some(identity);
        metadata.revision = metadata.revision.saturating_add(1);
        match self
            .scheduler
            .save_world_metadata_blocking(metadata.clone())?
        {
            StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => Ok(()),
            StoreWriteOutcome::SkippedCachePressure => Err(ChunkStoreError::InvalidData(
                "durable starter-plan metadata save was skipped by cache pressure".to_owned(),
            )),
            StoreWriteOutcome::SkippedOnClose => Err(ChunkStoreError::Closed(
                "realized starter-plan identity save was skipped on close".to_owned(),
            )),
        }
    }

    pub fn world_metadata(&self) -> Option<&WorldMetadata> {
        self.world_metadata.as_ref()
    }

    pub fn intro_homestead_plan(&self) -> Option<&IntroHomesteadPlanRecord> {
        self.intro_homestead_plan.as_ref()
    }

    fn realm_primary_spawn_intent(&self) -> ChunkStoreResult<RealmPrimarySpawnIntent> {
        let destination = DimensionKey::overworld();
        let definition = self.dimensions.get(&destination).ok_or_else(|| {
            ChunkStoreError::InvalidData(
                "realm primary Overworld dimension is not registered".to_owned(),
            )
        })?;
        if let Some(plan) = self.intro_homestead_plan.as_ref() {
            let [x, y, z] = plan.selected_site.arrival;
            let preferred_position =
                Vec3d::new(f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5);
            let look_target = plan
                .arrival_path
                .controls
                .get(1)
                .map(|control| control.pos)
                .unwrap_or([
                    plan.selected_site.candidate.anchor_x,
                    y,
                    plan.selected_site.candidate.anchor_z,
                ]);
            let dx = f64::from(look_target[0]) + 0.5 - preferred_position.x;
            let dz = f64::from(look_target[2]) + 0.5 - preferred_position.z;
            let y_rot_degrees = (-dx).atan2(dz).to_degrees() as f32;
            return Ok(RealmPrimarySpawnIntent {
                center: chunk_pos_for_player_position(preferred_position),
                preferred_position: Some(preferred_position),
                y_rot_degrees,
                x_rot_degrees: 0.0,
            });
        }
        Ok(RealmPrimarySpawnIntent {
            center: initial_spawn_center_for_descriptor(
                definition.seed,
                definition.generation_profile,
                definition.topology,
            ),
            preferred_position: None,
            y_rot_degrees: 0.0,
            x_rot_degrees: 0.0,
        })
    }

    pub fn save_world_metadata_blocking(&mut self) -> ChunkStoreResult<usize> {
        self.save_world_metadata_at_unix_millis(current_unix_millis())
    }

    pub fn save_world_metadata_at_unix_millis(
        &mut self,
        now_unix_millis: u64,
    ) -> ChunkStoreResult<usize> {
        let Some(mut metadata) = self.world_metadata.clone() else {
            return Ok(0);
        };
        if !self.world_metadata_dirty {
            return Ok(0);
        }
        metadata.revision = metadata.revision.saturating_add(1);
        metadata.last_played_unix_millis = now_unix_millis.max(metadata.created_unix_millis);
        metadata.game_time = self.simulation_tick;
        if !self.day_time_debug_override {
            metadata.day_time = self.day_time;
        }
        metadata.season_calendar_policy = self.season_calendar_policy;
        metadata.do_daylight_cycle = self.do_daylight_cycle;
        match self
            .scheduler
            .save_world_metadata_blocking(metadata.clone())?
        {
            StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {}
            StoreWriteOutcome::SkippedCachePressure => {
                return Err(ChunkStoreError::InvalidData(
                    "durable world metadata save hit cache-only pressure".to_owned(),
                ));
            }
            StoreWriteOutcome::SkippedOnClose => {
                return Err(ChunkStoreError::Closed(
                    "world metadata save was skipped on close".to_owned(),
                ));
            }
        }
        self.world_metadata = Some(metadata);
        self.world_metadata_dirty = false;
        Ok(1)
    }

    /// Freeze or resume scheduled fluid ticks. While frozen, due water/lava
    /// ticks remain queued but do not mutate blocks.
    pub fn set_scheduled_fluid_ticks_frozen(&mut self, frozen: bool) {
        self.scheduled_fluid_ticks_frozen = frozen;
    }

    pub fn set_debug_passive_showcase_enabled(&mut self, enabled: bool) {
        self.debug_passive_showcase_enabled = enabled;
    }

    pub fn set_debug_auxiliary_player_script_enabled(&mut self, enabled: bool) {
        match (enabled, self.debug_auxiliary_player_script.take()) {
            (true, Some(script)) => {
                self.debug_auxiliary_player_script = Some(script);
            }
            (true, None) => {
                let player_id = self.add_player();
                self.debug_auxiliary_player_script =
                    Some(DebugAuxiliaryPlayerScript::new(player_id));
            }
            (false, Some(script)) => {
                let _ = self.remove_player(script.player_id);
            }
            (false, None) => {}
        }
    }

    pub fn debug_auxiliary_player_id(&self) -> Option<ServerPlayerId> {
        self.debug_auxiliary_player_script
            .map(|script| script.player_id)
    }

    pub fn set_natural_spawning_enabled(&mut self, enabled: bool) {
        self.natural_spawning_enabled = enabled;
    }

    pub const fn world_behavior_profile(&self) -> WorldBehaviorProfile {
        self.world_behavior_profile
    }

    pub fn set_world_behavior_profile(&mut self, profile: WorldBehaviorProfile) {
        self.world_behavior_profile = profile;
    }

    pub const fn starter_content(&self) -> StarterContentDescriptor {
        self.starter_content
    }

    pub fn set_starter_content(&mut self, starter_content: StarterContentDescriptor) {
        self.starter_content = starter_content;
    }

    pub fn schedule_fluid_tick(&mut self, pos: WorldBlockPos, fluid: FluidKind, delay: i32) {
        let _ = self.try_schedule_fluid_tick(pos, fluid, delay);
    }

    pub fn try_schedule_fluid_tick(
        &mut self,
        pos: WorldBlockPos,
        fluid: FluidKind,
        delay: i32,
    ) -> bool {
        let Some(pos) = self
            .active_dimension
            .definition
            .topology
            .canonicalize_block(pos)
        else {
            return false;
        };
        let simulation_tick = self.simulation_tick;
        self.liquid_ticks
            .schedule_tick(pos, fluid, delay, simulation_tick);
        true
    }

    pub fn scheduled_block_tick_count(&self) -> usize {
        self.block_ticks.size()
    }

    pub fn scheduled_fluid_tick_count(&self) -> usize {
        self.liquid_ticks.size()
    }

    pub fn loading_progress_stats(&self) -> Option<ChunkLoadingProgressStats> {
        self.loading_progress.stats()
    }

    pub fn loading_progress_snapshot(&self) -> Option<ChunkLoadingProgressSnapshot> {
        self.loading_progress.snapshot()
    }

    pub fn view_readiness_snapshot(
        &self,
        player_id: ServerPlayerId,
    ) -> Option<ChunkLoadingProgressSnapshot> {
        let view = self.chunk_tracking.accepted_view(player_id)?;
        Some(self.scheduler.view_readiness_snapshot(view))
    }

    pub fn physics_diagnostics(&self) -> ServerPhysicsTickDiagnostics {
        #[cfg(feature = "physics-engine")]
        {
            return self.physics.diagnostics();
        }
        #[cfg(not(feature = "physics-engine"))]
        {
            ServerPhysicsTickDiagnostics::default()
        }
    }

    #[cfg(feature = "physics-engine")]
    pub fn spawn_debug_physics_cube(&mut self, position: Vec3d, velocity: Vec3d) -> bool {
        self.debug_physics_player_target = None;
        self.physics
            .spawn_debug_cube(&self.scheduler, position, velocity, None)
    }

    #[cfg(feature = "physics-engine")]
    pub fn debug_physics_cube_pose(&self) -> Option<mclone_physics::PhysicsBodyPose> {
        self.physics.debug_cube_pose()
    }

    pub fn lighting_enabled(&self) -> bool {
        self.scheduler.lighting_enabled()
    }

    pub fn set_lighting_enabled(&mut self, enabled: bool) {
        self.scheduler.set_lighting_enabled(enabled);
        let target_status = runtime_chunk_target_status(&self.scheduler);
        self.loading_progress.set_target_status(target_status);
    }

    pub fn light_status_batch_size(&self) -> usize {
        self.scheduler.light_status_batch_size()
    }

    pub fn set_light_status_batch_size(&mut self, batch_size: usize) {
        self.scheduler.set_light_status_batch_size(batch_size);
    }

    pub fn set_debug_light_admission_delay_ticks(&mut self, ticks: u32) {
        self.scheduler.set_debug_light_admission_delay_ticks(ticks);
    }

    pub fn publication_budget_config(&self) -> ChunkPublicationBudgetConfig {
        self.scheduler.publication_budget_config()
    }

    pub fn set_publication_budget_config(&mut self, config: ChunkPublicationBudgetConfig) {
        self.scheduler.set_publication_budget_config(config);
    }

    pub fn set_publication_budget_gameplay_rate_hz(&mut self, gameplay_rate_hz: u32) {
        self.scheduler
            .set_publication_budget_gameplay_rate_hz(gameplay_rate_hz);
    }

    /// Updates the authoritative gameplay cadence and republishes negotiated
    /// session configuration to every connected player and observer.
    pub fn set_gameplay_rate_hz(&mut self, gameplay_rate_hz: u32) -> ChunkStoreResult<bool> {
        if gameplay_rate_hz == 0 {
            return Err(ChunkStoreError::InvalidData(
                "gameplay rate must be positive".to_owned(),
            ));
        }
        if self.gameplay_rate_hz == gameplay_rate_hz {
            return Ok(false);
        }

        let player_configurations = self
            .players
            .iter()
            .map(|(player_id, player)| {
                let policy = self
                    .dimension_runtime(&player.dimension)
                    .ok_or_else(|| {
                        ChunkStoreError::InvalidData(format!(
                            "player {player_id} dimension {} is not loaded",
                            player.dimension
                        ))
                    })?
                    .chunk_tracking
                    .policy();
                Ok((
                    player_id,
                    session_configuration_with_pose_transport(
                        policy,
                        player.capabilities,
                        player.pose_transport,
                        gameplay_rate_hz,
                    ),
                ))
            })
            .collect::<ChunkStoreResult<Vec<_>>>()?;
        let observer_configurations = self
            .observers
            .iter()
            .map(|(observer_id, dimension)| {
                let policy = self
                    .dimension_runtime(dimension)
                    .ok_or_else(|| {
                        ChunkStoreError::InvalidData(format!(
                            "observer {observer_id:?} dimension {dimension} is not loaded"
                        ))
                    })?
                    .chunk_tracking
                    .policy();
                Ok((
                    *observer_id,
                    dimension.clone(),
                    session_configuration(
                        policy,
                        SessionCapabilities::DEVELOPMENT_DEFAULT,
                        gameplay_rate_hz,
                    ),
                ))
            })
            .collect::<ChunkStoreResult<Vec<_>>>()?;

        self.gameplay_rate_hz = gameplay_rate_hz;
        for (player_id, configuration) in player_configurations {
            self.queue_update_for_player_in_current_dimension(
                player_id,
                ServerUpdate::SessionConfiguration(configuration),
            );
        }

        for (observer_id, dimension, configuration) in observer_configurations {
            let update = ServerUpdate::SessionConfiguration(configuration);
            if dimension == self.active_dimension.key {
                self.active_dimension
                    .chunk_tracking
                    .queue_update_for_observer(observer_id, update);
            } else if let Some(runtime) = self.inactive_dimensions.get_mut(&dimension) {
                runtime
                    .chunk_tracking
                    .queue_update_for_observer(observer_id, update);
            }
        }
        Ok(true)
    }

    pub fn add_player(&mut self) -> ServerPlayerId {
        self.add_player_with_capabilities(SessionCapabilities::DEVELOPMENT_DEFAULT)
    }

    pub fn add_player_in_dimension(
        &mut self,
        dimension: DimensionKey,
    ) -> ChunkStoreResult<ServerPlayerId> {
        self.add_player_with_capabilities_in_dimension(
            dimension,
            SessionCapabilities::DEVELOPMENT_DEFAULT,
            EffectiveEphemeralTransport::ReliableFallback,
        )
    }

    pub fn add_player_with_capabilities(
        &mut self,
        capabilities: SessionCapabilities,
    ) -> ServerPlayerId {
        self.add_player_with_capabilities_in_dimension(
            DimensionKey::overworld(),
            capabilities,
            EffectiveEphemeralTransport::ReliableFallback,
        )
        .expect("compatibility Overworld dimension must remain loaded")
    }

    pub fn add_observer(
        &mut self,
        dimension: DimensionKey,
        view: ChunkView,
        simulation: ObserverSimulationInterest,
    ) -> ChunkStoreResult<ObserverId> {
        self.activate_dimension(&dimension)?;
        let observer_id = ObserverId::from_raw(self.next_observer_id);
        self.next_observer_id = self.next_observer_id.checked_add(1).ok_or_else(|| {
            ChunkStoreError::InvalidData("realm observer id space exhausted".to_owned())
        })?;
        self.observers.insert(observer_id, dimension);
        let configuration = session_configuration(
            self.chunk_tracking.policy(),
            SessionCapabilities::DEVELOPMENT_DEFAULT,
            self.gameplay_rate_hz,
        );
        let world_info = self.world_info_update();
        let time_update = self.time_update();
        self.chunk_tracking.add_observer(observer_id, simulation);
        self.chunk_tracking.queue_update_for_observer(
            observer_id,
            ServerUpdate::SessionConfiguration(configuration),
        );
        self.chunk_tracking
            .queue_update_for_observer(observer_id, ServerUpdate::SessionReady);
        self.chunk_tracking
            .queue_update_for_observer(observer_id, world_info);
        self.chunk_tracking
            .queue_update_for_observer(observer_id, time_update);
        if let Err(error) = self.set_observer_interest_active(observer_id, view, simulation) {
            let change = self.chunk_tracking.remove_observer(observer_id);
            self.observers.remove(&observer_id);
            if change.aggregate_changed || change.priority_centers_changed {
                let events = self.apply_active_dimension_interest()?;
                self.route_scheduler_events(events)?;
            }
            return Err(error);
        }
        Ok(observer_id)
    }

    pub fn set_observer_interest(
        &mut self,
        observer_id: ObserverId,
        view: ChunkView,
        simulation: ObserverSimulationInterest,
    ) -> ChunkStoreResult<ChunkView> {
        let dimension = self
            .observers
            .get(&observer_id)
            .cloned()
            .ok_or_else(|| unknown_observer_error(observer_id))?;
        self.activate_dimension(&dimension)?;
        self.set_observer_interest_active(observer_id, view, simulation)
    }

    pub fn try_drain_updates_for_observer(
        &mut self,
        observer_id: ObserverId,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let dimension = self
            .observers
            .get(&observer_id)
            .cloned()
            .ok_or_else(|| unknown_observer_error(observer_id))?;
        self.activate_dimension(&dimension)?;
        self.reconcile_remote_players_for_observer(observer_id);
        self.reconcile_entities_for_observer(observer_id);
        Ok(self.chunk_tracking.drain_observer_updates(observer_id))
    }

    pub fn remove_observer(&mut self, observer_id: ObserverId) -> ChunkStoreResult<bool> {
        let Some(dimension) = self.observers.get(&observer_id).cloned() else {
            return Ok(false);
        };
        self.activate_dimension(&dimension)?;
        let source = DimensionInterestSource::Observer(observer_id);
        self.remote_players.remove_observer(source);
        self.entity_tracking.remove_observer(source);
        let change = self.chunk_tracking.remove_observer(observer_id);
        if change.aggregate_changed || change.priority_centers_changed {
            let events = self.apply_active_dimension_interest()?;
            self.route_scheduler_events(events)?;
        }
        self.observers.remove(&observer_id);
        Ok(true)
    }

    pub fn transfer_player_dimension(
        &mut self,
        player_id: ServerPlayerId,
        destination: DimensionKey,
        preferred_position: Vec3d,
    ) -> ChunkStoreResult<bool> {
        if !preferred_position.is_finite() {
            return Err(ChunkStoreError::InvalidData(
                "dimension transfer position must be finite".to_owned(),
            ));
        }
        let source = self
            .players
            .dimension(player_id)
            .cloned()
            .ok_or_else(|| unknown_player_error(player_id))?;
        if self
            .players
            .get(player_id)
            .is_some_and(|player| player.vitals.is_dead())
        {
            return Ok(false);
        }
        if source == destination {
            return Ok(false);
        }
        if self.pending_dimension_transfers.contains_key(&player_id) {
            return Err(ChunkStoreError::InvalidData(format!(
                "server player {player_id} already has a dimension transfer in progress"
            )));
        }
        if self.dimensions.get(&destination).is_none() {
            return Err(ChunkStoreError::InvalidData(format!(
                "dimension {destination} is not registered"
            )));
        }
        let destination_topology = self
            .dimensions
            .get(&destination)
            .expect("registered destination definition must remain available")
            .topology;
        if destination_topology
            .canonicalize_position(preferred_position)
            .is_none()
        {
            return Err(ChunkStoreError::InvalidData(format!(
                "dimension transfer position is outside topology for {destination}"
            )));
        }

        // Build/validate the destination before detaching the source player.
        self.activate_dimension(&destination)?;
        self.activate_dimension(&source)?;
        let (mut view, y_rot_degrees, x_rot_degrees) = {
            let player = self
                .players
                .get(player_id)
                .ok_or_else(|| unknown_player_error(player_id))?;
            if !player.state.has_accepted_position() {
                return Err(ChunkStoreError::InvalidData(format!(
                    "server player {player_id} cannot transfer before initial teleport ack"
                )));
            }
            let view = self
                .chunk_tracking
                .accepted_view(player_id)
                .cloned()
                .unwrap_or(ChunkView {
                    center: chunk_pos_for_player_position(preferred_position),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                });
            (
                view,
                player.state.y_rot_degrees(),
                player.state.x_rot_degrees(),
            )
        };

        let routes = self.remote_players.remove_player(player_id);
        self.route_remote_player_updates(routes);
        self.entity_tracking
            .remove_observer(DimensionInterestSource::Player(player_id));
        self.remove_player_chunk_tracking(player_id);

        let destination_center = chunk_pos_for_player_position(preferred_position);
        {
            let player = self
                .players
                .get_mut(player_id)
                .expect("validated transfer player must remain realm-owned");
            player.dimension = destination.clone();
            player.initial_spawn_center = Some(destination_center);
            player.resume_record = None;
            player.state.begin_dimension_change();
        }
        self.activate_dimension(&destination)?;
        self.chunk_tracking.add_player(player_id);
        self.remote_players.add_player(player_id);
        self.pending_dimension_transfers.insert(
            player_id,
            PendingDimensionTransfer {
                source,
                destination: destination.clone(),
                preferred_position,
                y_rot_degrees,
                x_rot_degrees,
                phase: PlayerDimensionTransferPhase::LoadingDestination,
            },
        );
        self.sleeping_players.remove(&player_id);
        self.queue_sleep_state_updates_for_all_players();

        let biome_zoom_seed = obfuscate_biome_zoom_seed(self.active_dimension.definition.seed);
        let topology = self.active_dimension.definition.topology;
        let time_update = self.time_update();
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::DimensionChange {
                dimension: destination,
                biome_zoom_seed,
                topology,
                keep_player_state: true,
            },
        );
        self.chunk_tracking
            .queue_update_for_player(player_id, time_update);
        let total_experience = self
            .players
            .get(player_id)
            .expect("transfer player must remain realm-owned")
            .total_experience;
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::PlayerExperience { total_experience },
        );
        let statistics = self
            .players
            .get(player_id)
            .expect("transfer player must remain realm-owned")
            .statistics
            .clone();
        if !statistics.is_empty() {
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::PlayerStatistics { statistics });
        }
        let life = player_life_state(
            self.players
                .get(player_id)
                .expect("transfer player must remain realm-owned"),
        );
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
        view.center = destination_center;
        let updates = self.set_chunk_view_for_target(CommandTarget::Player(player_id), view)?;
        for update in updates {
            self.chunk_tracking
                .queue_update_for_player(player_id, update);
        }
        Ok(true)
    }

    fn add_player_with_capabilities_in_dimension(
        &mut self,
        dimension: DimensionKey,
        capabilities: SessionCapabilities,
        pose_transport: EffectiveEphemeralTransport,
    ) -> ChunkStoreResult<ServerPlayerId> {
        self.activate_dimension(&dimension)?;
        let player_id = self
            .players
            .add_in_dimension(dimension, capabilities, pose_transport);
        let configuration = session_configuration_with_pose_transport(
            self.chunk_tracking.policy(),
            capabilities,
            pose_transport,
            self.gameplay_rate_hz,
        );
        let world_info = self.world_info_update();
        let time_update = self.time_update();
        self.chunk_tracking.add_player(player_id);
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::SessionConfiguration(configuration));
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::SessionReady);
        self.chunk_tracking
            .queue_update_for_player(player_id, world_info);
        self.chunk_tracking
            .queue_update_for_player(player_id, time_update);
        let life = player_life_state(
            self.players
                .get(player_id)
                .expect("new realm player must remain registered"),
        );
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
        self.remote_players.add_player(player_id);
        self.queue_sleep_state_updates_for_all_players();
        Ok(player_id)
    }

    pub fn add_player_with_identity(
        &mut self,
        identity: ClientIdentity,
    ) -> ChunkStoreResult<ServerPlayerId> {
        self.add_player_with_identity_and_capabilities(
            identity,
            SessionCapabilities::DEVELOPMENT_DEFAULT,
        )
    }

    pub fn add_player_with_identity_and_capabilities(
        &mut self,
        identity: ClientIdentity,
        capabilities: SessionCapabilities,
    ) -> ChunkStoreResult<ServerPlayerId> {
        self.add_player_with_identity_capabilities_and_pose_transport(
            identity,
            capabilities,
            EffectiveEphemeralTransport::ReliableFallback,
        )
    }

    pub fn add_player_with_identity_capabilities_and_pose_transport(
        &mut self,
        identity: ClientIdentity,
        capabilities: SessionCapabilities,
        pose_transport: EffectiveEphemeralTransport,
    ) -> ChunkStoreResult<ServerPlayerId> {
        let key = player_record_key(identity.profile_id);
        let record = self
            .scheduler
            .load_player_record_blocking(key)?
            .filter(|record| {
                player_record_is_usable(record) && self.dimensions.get(&record.dimension).is_some()
            });
        let resume_dimension = record
            .as_ref()
            .map(|record| record.dimension.clone())
            .unwrap_or_else(DimensionKey::overworld);
        let player_id = self.add_player_with_capabilities_in_dimension(
            resume_dimension,
            capabilities,
            pose_transport,
        )?;
        let primary_spawn = if record.is_none() && self.intro_homestead_plan.is_some() {
            Some(self.realm_primary_spawn_intent()?)
        } else {
            None
        };
        let player = self
            .players
            .get_mut(player_id)
            .expect("new realm player must exist");
        player.identity = Some(identity);
        if let Some(record) = record {
            player.initial_spawn_center = Some(ChunkPos::new(
                block_to_chunk_coord(record.position.x.floor() as i32),
                block_to_chunk_coord(record.position.z.floor() as i32),
            ));
            player
                .inventory
                .restore_selected_hotbar_slot(record.selected_hotbar_slot);
            player.inventory.restore_item_stacks(record.inventory);
            player.total_experience = record.total_experience;
            player.statistics = record.statistics.clone();
            player.mallard_field_guide = record.mallard_field_guide;
            player.deer_field_guide = record.deer_field_guide;
            player.bee_field_guide = record.bee_field_guide;
            player.rabbit_field_guide = record.rabbit_field_guide;
            player.vitals = mclone_protocol::PlayerVitals::new(
                record.health,
                mclone_protocol::DEFAULT_PLAYER_MAX_HEALTH,
            )
            .expect("usable player record must contain valid health");
            player.pending_death_cause = record.pending_death_cause;
            player.player_record_revision = record.revision;
            player.resume_record = Some(record);
        } else if let Some(primary_spawn) = primary_spawn {
            player.initial_spawn_center = Some(primary_spawn.center);
            player.initial_spawn_route = InitialSpawnRoute::RealmPrimary;
        }
        let total_experience = player.total_experience;
        let statistics = player.statistics.clone();
        let inventory = player.inventory.hotbar_item_stacks();
        let mallard_field_guide = player.mallard_field_guide;
        let deer_field_guide = player.deer_field_guide;
        let bee_field_guide = player.bee_field_guide;
        let rabbit_field_guide = player.rabbit_field_guide;
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::PlayerExperience { total_experience },
        );
        if !statistics.is_empty() {
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::PlayerStatistics { statistics });
        }
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::PlayerInventory { hotbar: inventory },
        );
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::MallardFieldGuide(mallard_field_guide),
        );
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::DeerFieldGuide(deer_field_guide));
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::BeeFieldGuide(bee_field_guide));
        self.chunk_tracking.queue_update_for_player(
            player_id,
            ServerUpdate::RabbitFieldGuide(rabbit_field_guide),
        );
        let life = player_life_state(
            self.players
                .get(player_id)
                .expect("identity player must remain registered"),
        );
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
        Ok(player_id)
    }

    pub fn configure_player_identity(
        &mut self,
        player_id: ServerPlayerId,
        identity: ClientIdentity,
    ) -> ChunkStoreResult<()> {
        self.activate_player_dimension(player_id)?;
        let Some(player) = self.players.get_mut(player_id) else {
            return Err(unknown_player_error(player_id));
        };
        let key = player_record_key(identity.profile_id);
        player.identity = Some(identity);
        player.initial_spawn_route = InitialSpawnRoute::AwaitingPlayerRecord;
        self.scheduler.load_player_record(key);
        Ok(())
    }

    pub fn configure_player_identity_blocking(
        &mut self,
        player_id: ServerPlayerId,
        identity: ClientIdentity,
    ) -> ChunkStoreResult<()> {
        self.activate_player_dimension(player_id)?;
        let key = player_record_key(identity.profile_id);
        let record = self.scheduler.load_player_record_blocking(key.clone())?;
        let Some(player) = self.players.get_mut(player_id) else {
            return Err(unknown_player_error(player_id));
        };
        player.identity = Some(identity);
        player.initial_spawn_route = InitialSpawnRoute::AwaitingPlayerRecord;
        self.apply_loaded_player_record(&key, record)
    }

    pub fn save_player_record(&mut self, player_id: ServerPlayerId) -> ChunkStoreResult<bool> {
        let Some(player) = self.players.get_mut(player_id) else {
            return Ok(false);
        };
        let Some(record) = player_record_from_entry(player) else {
            return Ok(false);
        };
        self.scheduler.save_player_record(record);
        Ok(true)
    }

    pub fn save_all_player_records(&mut self) -> ChunkStoreResult<usize> {
        let records = self
            .players
            .values_mut()
            .filter_map(player_record_from_entry)
            .collect::<Vec<_>>();
        let count = records.len();
        for record in records {
            self.scheduler.save_player_record(record);
        }
        Ok(count)
    }

    pub fn remove_player(&mut self, player_id: ServerPlayerId) -> bool {
        if self.activate_player_dimension(player_id).is_err() {
            return false;
        }
        self.sleeping_players.remove(&player_id);
        if self.players.remove(player_id).is_none() {
            return false;
        }
        self.pending_dimension_transfers.remove(&player_id);
        self.pending_player_respawns.remove(&player_id);
        let routes = self.remote_players.remove_player(player_id);
        self.route_remote_player_updates(routes);
        self.entity_tracking
            .remove_observer(DimensionInterestSource::Player(player_id));
        self.remove_player_chunk_tracking(player_id);
        self.queue_sleep_state_updates_for_all_players();
        true
    }

    pub fn player_count(&self) -> usize {
        self.players.len()
    }

    pub fn player_position(&self, player_id: ServerPlayerId) -> Option<Vec3d> {
        self.players.position(player_id)
    }

    pub fn player_statistics(&self, player_id: ServerPlayerId) -> Option<&PlayerStatistics> {
        self.players.get(player_id).map(|player| &player.statistics)
    }

    pub fn player_selected_hotbar_slot(&self, player_id: ServerPlayerId) -> Option<u8> {
        self.players
            .get(player_id)
            .map(|player| player.inventory.selected_hotbar_slot())
    }

    pub fn player_vitals(
        &self,
        player_id: ServerPlayerId,
    ) -> Option<mclone_protocol::PlayerVitals> {
        self.players.get(player_id).map(|player| player.vitals)
    }

    pub fn player_death_cause(&self, player_id: ServerPlayerId) -> Option<PlayerDamageCause> {
        self.players
            .get(player_id)
            .and_then(|player| player.pending_death_cause)
    }

    fn mob_player_targets(&self) -> Vec<MobPlayerTarget> {
        let dimension = &self.active_dimension.key;
        self.players
            .iter()
            .filter(|(_, entry)| &entry.dimension == dimension && !entry.vitals.is_dead())
            .map(|(_, entry)| {
                MobPlayerTarget::from_position_with_carrot(
                    entry.state.position(),
                    entry
                        .inventory
                        .selected_item_stack()
                        .is_some_and(|stack| stack.kind == ItemKind::Carrot),
                )
            })
            .collect()
    }

    fn natural_spawn_player_positions(&self) -> Vec<Vec3d> {
        let dimension = &self.active_dimension.key;
        self.players
            .iter()
            .filter(|(_, entry)| {
                &entry.dimension == dimension
                    && !entry.vitals.is_dead()
                    && entry.state.has_accepted_position()
            })
            .map(|(_, entry)| entry.state.position())
            .collect()
    }

    fn item_pickup_targets(&self) -> Vec<ItemPickupTarget> {
        let dimension = &self.active_dimension.key;
        self.players
            .iter()
            .filter(|(_, entry)| {
                &entry.dimension == dimension
                    && !entry.vitals.is_dead()
                    && entry.state.has_accepted_position()
            })
            .map(|(player_id, entry)| ItemPickupTarget {
                player_id,
                position: entry.state.position(),
            })
            .collect()
    }

    pub fn try_handle_command_for_player(
        &mut self,
        player_id: ServerPlayerId,
        command: ClientCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.activate_player_dimension(player_id)?;
        self.try_handle_command_for_target(CommandTarget::Player(player_id), command)
    }

    /// Applies one dedicated-player command and appends all resulting updates
    /// to that player's ordered publication stream.
    ///
    /// Response-shaped host adapters keep using
    /// [`Self::try_handle_command_for_player`] until its transport cutover.
    /// Autonomous hosts use this method so command results and later tick
    /// publications share one ordered per-player queue.
    pub fn try_enqueue_command_for_player(
        &mut self,
        player_id: ServerPlayerId,
        command: ClientCommand,
    ) -> ChunkStoreResult<()> {
        let updates = self.try_handle_command_for_player(player_id, command)?;
        for update in updates {
            self.chunk_tracking
                .queue_update_for_player(player_id, update);
        }
        Ok(())
    }

    fn try_handle_command_for_target(
        &mut self,
        target: CommandTarget,
        command: ClientCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if (self.player_is_dead(target)?
            || self
                .pending_player_respawns
                .contains_key(&target.player_id()))
            && !command_is_allowed_during_dead_lifecycle(&command)
        {
            return Ok(Vec::new());
        }
        match command {
            ClientCommand::SetChunkView(view) => self.set_chunk_view_for_target(target, view),
            ClientCommand::MovePlayer(command) => {
                self.handle_move_player_for_target(target, command)
            }
            ClientCommand::EphemeralFallback(message) => {
                self.handle_ephemeral_message_for_target(target, message)
            }
            ClientCommand::AcceptTeleport(command) => {
                self.handle_accept_teleport_for_target(target, command.id)
            }
            ClientCommand::SetCarriedItem(command) => {
                self.handle_set_carried_item_for_target(target, command)
            }
            ClientCommand::SetDebugHotbarSlot(command) => {
                self.handle_set_debug_hotbar_slot_for_target(target, command)
            }
            ClientCommand::SetPlayerAppearance(command) => {
                self.handle_set_player_appearance_for_target(target, command)
            }
            ClientCommand::PlayerAction(command) => {
                self.handle_player_action_for_target(target, command)
            }
            ClientCommand::AttackEntity(command) => {
                self.handle_attack_entity_for_target(target, command)
            }
            ClientCommand::InteractEntity(command) => {
                self.handle_interact_entity_for_target(target, command)
            }
            ClientCommand::UseItemOn(command) => {
                self.handle_use_item_on_for_target(target, command)
            }
            ClientCommand::CancelSleep => self.handle_cancel_sleep_for_target(target),
            ClientCommand::ShootDebugPhysicsCube => {
                self.handle_shoot_debug_physics_cube_for_target(target)
            }
            ClientCommand::Respawn => self.handle_respawn_for_target(target),
            ClientCommand::KeepAlive { .. } | ClientCommand::Disconnect(_) => Ok(Vec::new()),
        }
    }

    pub fn try_poll_for_player(
        &mut self,
        player_id: ServerPlayerId,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.activate_player_dimension(player_id)?;
        self.try_poll_for_target(CommandTarget::Player(player_id))
    }

    fn try_poll_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.ensure_target_exists(target)?;
        let events = self.scheduler.poll()?;
        self.apply_scheduler_events_for_target(target, events)
    }

    /// Drains already-routed updates for one player without polling workers or
    /// advancing global simulation.
    pub fn try_drain_updates_for_player(
        &mut self,
        player_id: ServerPlayerId,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.activate_player_dimension(player_id)?;
        self.drain_chunk_updates_for_target(CommandTarget::Player(player_id))
    }

    fn try_tick_report_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<ServerTickReport> {
        self.activate_player_dimension(target.player_id())?;
        self.ensure_target_exists(target)?;
        let mut report = self.try_tick_report_global()?;
        report.updates = self.drain_chunk_updates_for_target(target)?;
        Ok(report)
    }

    /// Advances scheduler-owned global work once and routes its publications
    /// to every eligible player without draining any player's stream.
    pub fn try_tick_report_global(&mut self) -> ChunkStoreResult<ServerTickReport> {
        let selected = self.active_dimension.key.clone();
        let mut selected_report = None;
        for key in self.loaded_dimension_keys() {
            self.activate_dimension(&key)?;
            let report = match self.try_tick_report_active_dimension() {
                Ok(report) => report,
                Err(error) => {
                    let _ = self.activate_dimension(&selected);
                    return Err(error);
                }
            };
            if key == selected {
                selected_report = Some(report);
            }
        }
        self.activate_dimension(&selected)?;
        selected_report.ok_or_else(|| {
            ChunkStoreError::InvalidData("realm has no loaded dimension runtime".to_owned())
        })
    }

    fn try_tick_report_active_dimension(&mut self) -> ChunkStoreResult<ServerTickReport> {
        let total_start = simulation_timing_start();
        let scheduler_start = simulation_timing_start();
        let simulation_tick = self.simulation_tick;
        let runtime = &mut self.active_dimension;
        let block_ticks = &runtime.block_ticks;
        let liquid_ticks = &runtime.liquid_ticks;
        let entities = &runtime.entities;
        let dirty_entity_chunks = &runtime.dirty_entity_chunks;
        let mut chunk_record_builder = |snapshot: &ChunkSnapshot| {
            chunk_record_with_live_ticks(snapshot, block_ticks, liquid_ticks, simulation_tick)
        };
        let mut entity_record_builder = |pos: ChunkPos, revision: u64| {
            entity_chunk_record_for_persistence(entities, dirty_entity_chunks, pos, revision)
        };
        let report = runtime.scheduler.tick_report_with_record_builders(
            &mut chunk_record_builder,
            &mut entity_record_builder,
        )?;
        let scheduler_report_us = simulation_timing_elapsed_us(scheduler_start);
        let scheduler_event_count = report.events.len();
        let scheduler_apply_start = simulation_timing_start();
        self.route_scheduler_events(report.events)?;
        self.prepare_publications_for_all_interest_sources()?;
        let scheduler_apply_events_us = simulation_timing_elapsed_us(scheduler_apply_start);
        let chunk_tracking = self.chunk_tracking_diagnostics();
        let scheduler_timing = report.timing;
        Ok(ServerTickReport {
            ticket_tick: report.ticket_tick,
            block_ticking_chunks: report.block_ticking_chunks,
            entity_ticking_chunks: report.entity_ticking_chunks,
            pending_unloads_processed: report.pending_unloads_processed,
            scheduler_event_count,
            scheduler_publication: report.publication,
            chunk_tracking,
            updates: Vec::new(),
            timing: ServerTickTiming {
                total_us: simulation_timing_elapsed_us(total_start),
                scheduler_report_us,
                scheduler_purge_stale_tickets_us: scheduler_timing.purge_stale_tickets_us,
                scheduler_reconcile_holders_us: scheduler_timing.reconcile_holders_us,
                scheduler_active_levels_us: scheduler_timing.active_levels_us,
                scheduler_holder_updates_us: scheduler_timing.holder_updates_us,
                scheduler_runtime_enqueue_us: scheduler_timing.runtime_enqueue_us,
                scheduler_active_levels_calls: scheduler_timing.active_levels_calls,
                scheduler_active_levels_cache_hits: scheduler_timing.active_levels_cache_hits,
                scheduler_holder_update_count: scheduler_timing.holder_update_count,
                scheduler_runtime_target_count: scheduler_timing.runtime_target_count,
                scheduler_publish_completed_us: scheduler_timing.publish_completed_us,
                scheduler_pending_unload_us: scheduler_timing.pending_unload_us,
                scheduler_apply_events_us,
            },
        })
    }

    pub fn try_simulation_tick_report_for_player(
        &mut self,
        player_id: ServerPlayerId,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.try_simulation_tick_report_for_target(CommandTarget::Player(player_id))
    }

    fn try_simulation_tick_report_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.try_simulation_tick_report_for_target_with_physics_steps(
            target,
            DEFAULT_PHYSICS_STEPS_PER_GAMEPLAY_TICK,
            DEFAULT_PHYSICS_STEP_DT_SECONDS,
        )
    }

    fn try_simulation_tick_report_for_target_with_physics_steps(
        &mut self,
        target: CommandTarget,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.activate_player_dimension(target.player_id())?;
        self.ensure_target_exists(target)?;
        let mut report = self.try_simulation_tick_report_global_with_physics_steps(
            physics_steps,
            physics_step_dt_seconds,
        )?;
        report.updates = self.drain_chunk_updates_for_target(target)?;
        Ok(report)
    }

    /// Advances global gameplay simulation once and routes publications to
    /// per-player queues without draining any player's ordered stream.
    pub fn try_simulation_tick_report_global(
        &mut self,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.try_simulation_tick_report_global_with_physics_steps(
            DEFAULT_PHYSICS_STEPS_PER_GAMEPLAY_TICK,
            DEFAULT_PHYSICS_STEP_DT_SECONDS,
        )
    }

    pub fn try_simulation_tick_report_global_with_physics_steps(
        &mut self,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        let selected = self.active_dimension.key.clone();
        let sleep_jump = self
            .resolve_sleep_quorum_at_tick_boundary()
            .map_err(|error| {
                ChunkStoreError::InvalidData(format!("failed to resolve sleep quorum: {error}"))
            })?;
        let simulation_tick = self.simulation_tick.saturating_add(1);
        self.simulation_tick = simulation_tick;
        if sleep_jump {
            self.queue_time_update_for_all_interest_sources(self.time_update());
            self.queue_sleep_state_updates_for_all_players();
        }
        self.mark_player_tick_boundaries();
        if let Some(player_id) = self
            .debug_auxiliary_player_script
            .map(|script| script.player_id)
        {
            self.activate_player_dimension(player_id)?;
            self.advance_debug_auxiliary_player_script()?;
        }

        if self.daylight_cycle_running() && !sleep_jump {
            self.day_time = self.day_time.saturating_add(1);
        }
        if !sleep_jump
            && (simulation_tick == 1
                || simulation_tick.is_multiple_of(self.gameplay_rate_hz as u64))
        {
            self.queue_time_update_for_all_interest_sources(self.time_update());
        }
        if self.world_metadata.is_some() {
            self.world_metadata_dirty = true;
        }

        let mut selected_report = None;
        for key in self.loaded_dimension_keys() {
            self.activate_dimension(&key)?;
            let report = match self.try_simulation_tick_active_dimension_with_physics_steps(
                simulation_tick,
                physics_steps,
                physics_step_dt_seconds,
            ) {
                Ok(report) => report,
                Err(error) => {
                    let _ = self.activate_dimension(&selected);
                    return Err(error);
                }
            };
            if key == selected {
                selected_report = Some(report);
            }
        }
        self.activate_dimension(&selected)?;
        selected_report.ok_or_else(|| {
            ChunkStoreError::InvalidData("realm has no loaded dimension runtime".to_owned())
        })
    }

    fn try_simulation_tick_active_dimension_with_physics_steps(
        &mut self,
        simulation_tick: u64,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        let total_start = simulation_timing_start();
        let scheduler_start = simulation_timing_start();
        let tick_report = self.try_tick_report_active_dimension()?;
        let scheduler_tick_us = simulation_timing_elapsed_us(scheduler_start);
        let tick_timing = tick_report.timing;

        let block_tick_start = simulation_timing_start();
        let block_tick_chunks = run_noop_simulation_phase(&tick_report.block_ticking_chunks);
        let _block_tick_report =
            self.tick_scheduled_blocks(simulation_tick, &tick_report.block_ticking_chunks);
        self.tick_random_farming_blocks(simulation_tick, &tick_report.block_ticking_chunks);
        let block_tick_us = simulation_timing_elapsed_us(block_tick_start);

        let fluid_tick_start = simulation_timing_start();
        let (fluid_report, mut fluid_events, fluid_mutated_positions) =
            if self.scheduled_fluid_ticks_frozen {
                self.liquid_ticks.frozen_report()
            } else {
                let runtime = &mut self.active_dimension;
                runtime.liquid_ticks.tick(
                    simulation_tick,
                    &tick_report.entity_ticking_chunks,
                    &mut runtime.scheduler,
                )
            };
        let fluid_tick_us = simulation_timing_elapsed_us(fluid_tick_start);
        self.entities.on_blocks_changed(&fluid_mutated_positions);
        fluid_events.extend(self.scheduler.drain_pending_block_delta_events());
        let fluid_event_count = fluid_events.len();
        self.kill_players_touching_lava_in_active_dimension()?;

        let entity_chunks_before_tick = self.entities.persistent_entity_chunk_positions();
        let entity_tick_start = simulation_timing_start();
        let entity_tick_chunks = run_noop_simulation_phase(&tick_report.entity_ticking_chunks);
        let natural_spawning_tick =
            self.tick_natural_spawning(simulation_tick, &tick_report.entity_ticking_chunks);
        let natural_spawning = natural_spawning_tick.diagnostics;
        let mob_player_targets = self.mob_player_targets();
        let day_time = self.day_time;
        let calendar = self
            .season_calendar_policy
            .sample(day_time)
            .expect("validated realm calendar policy must remain sampleable");
        let seasonal_resource_sampler = self.active_dimension.seasonal_resource_sampler.clone();
        let seasonal_resource_opportunities =
            crate::wildlife_resources::SeasonalWildlifeOpportunityCache::new(
                seasonal_resource_sampler,
                calendar,
            );
        let runtime = &mut self.active_dimension;
        let scheduler = &runtime.scheduler;
        let mut entity_updates = natural_spawning_tick.spawned_entities;
        if simulation_tick.is_multiple_of(200) {
            let hotels = runtime.entities.empty_bee_hotels();
            for hotel in hotels {
                let feet = BlockPos::containing(hotel.position);
                let mut block_at =
                    |pos| scheduler.block_at_world(pos).map(generated_block_state_id);
                if crate::entity::spawning::habitat::sample_flowering_habitat(feet, &mut block_at)
                    .is_ok_and(|sample| sample.suitable())
                {
                    entity_updates.extend(runtime.entities.colonize_bee_hotel(hotel.id, 2));
                }
            }
        }
        entity_updates.extend(runtime.entities.tick_stationary_at_time(
            &tick_report.entity_ticking_chunks,
            &mob_player_targets,
            day_time,
            |pos| {
                scheduler
                    .block_at_world(pos)
                    .map(|block| BlockStateId(u32::from(block)))
            },
        ));
        let entity_ticking_set = tick_report
            .entity_ticking_chunks
            .iter()
            .copied()
            .collect::<BTreeSet<_>>();
        entity_updates.extend(runtime.entities.tick_wildlife_lifecycle_with_opportunity(
            simulation_tick,
            &tick_report.entity_ticking_chunks,
            &mut runtime.wildlife_resources,
            &|position, kind| seasonal_resource_opportunities.opportunity(position, kind),
            &|pos| {
                entity_ticking_set
                    .contains(&pos.chunk_pos())
                    .then(|| {
                        scheduler
                            .block_at_world(pos)
                            .map(|block| BlockStateId(u32::from(block)))
                    })
                    .flatten()
            },
        ));
        if self.debug_passive_showcase_enabled
            && let Some(scripted) = runtime.entities.advance_debug_periodic_showcase()
        {
            entity_updates.retain(|entity| entity.id != scripted.id);
            entity_updates.push(scripted);
        }
        let rabbit_digs = runtime.entities.drain_rabbit_digs();
        let rabbit_raids = runtime.entities.drain_rabbit_raids();
        let mut completed_rabbit_digs = Vec::new();
        let mut completed_rabbit_raids = Vec::new();
        for event in rabbit_digs {
            let completed = self
                .scheduler
                .block_at_world(event.target)
                .is_some_and(|block| matches!(block, mclone_worldgen::block::DIRT | GRASS_BLOCK))
                && self.set_block_from_simulation(event.target, AIR);
            if completed {
                entity_updates.extend(
                    self.active_dimension
                        .entities
                        .complete_rabbit_dig(event.rabbit, event.target),
                );
                completed_rabbit_digs.push(event.target);
            } else if let Some(updated) = self
                .active_dimension
                .entities
                .cancel_rabbit_dig(event.rabbit)
            {
                entity_updates.push(updated);
            }
        }
        for event in rabbit_raids {
            let Some(next) = self
                .scheduler
                .block_at_world(event.target)
                .and_then(rabbit_raid_next_state)
            else {
                continue;
            };
            if self.set_block_from_simulation(event.target, next)
                && let Some(updated) = self
                    .active_dimension
                    .entities
                    .complete_rabbit_raid(event.rabbit)
            {
                entity_updates.push(updated);
                completed_rabbit_raids.push(event.target);
            }
        }
        let item_pickup_targets = self.item_pickup_targets();
        let players = &mut self.players;
        let mut dirty_inventories = BTreeSet::new();
        let mut feather_collectors = BTreeSet::new();
        let mut antler_collectors = BTreeSet::new();
        entity_updates.extend(self.active_dimension.entities.collect_item_entities(
            &item_pickup_targets,
            |player_id, stack| {
                players.get_mut(player_id).map_or(Some(stack), |player| {
                    let result = player.inventory.add_item_stack(stack);
                    if result.accepted_count > 0 {
                        dirty_inventories.insert(player_id);
                        if stack.kind == ItemKind::MallardFeather {
                            feather_collectors.insert(player_id);
                        }
                        if stack.kind == ItemKind::ShedAntler {
                            antler_collectors.insert(player_id);
                        }
                    }
                    result.remaining
                })
            },
        ));
        for player_id in dirty_inventories {
            if let Some(hotbar) = self
                .players
                .get(player_id)
                .map(|player| player.inventory.hotbar_item_stacks())
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::PlayerInventory { hotbar });
            }
        }
        for player_id in feather_collectors {
            self.observe_mallard(player_id, MallardObservationKind::FoundFeather);
        }
        for player_id in antler_collectors {
            self.observe_deer(player_id, mclone_protocol::DeerObservationKind::FoundAntler);
        }
        let mallard_calls = self.active_dimension.entities.drain_mallard_calls();
        let deer_sounds = self.active_dimension.entities.drain_deer_sounds();
        let bee_sounds = self.active_dimension.entities.drain_bee_sounds();
        let rabbit_sounds = self.active_dimension.entities.drain_rabbit_sounds();
        let squirrel_sounds = self.active_dimension.entities.drain_squirrel_sounds();
        let bee_pollinations = self.active_dimension.entities.drain_bee_pollinations();
        let mallard_tracks = self.active_dimension.entities.drain_mallard_tracks();
        let mallard_hatches = self
            .active_dimension
            .entities
            .drain_hatched_mallard_positions();
        self.route_mallard_ecology_cues(
            &entity_updates,
            mallard_calls,
            mallard_tracks,
            mallard_hatches,
        );
        self.route_deer_sounds(deer_sounds);
        self.route_squirrel_sounds(squirrel_sounds);
        self.route_deer_observations(&entity_updates);
        let pollinated_positions = self.apply_bee_pollinations(&bee_pollinations);
        fluid_events.extend(self.scheduler.drain_pending_block_delta_events());
        self.route_bee_ecology_cues(
            &entity_updates,
            bee_sounds,
            &bee_pollinations,
            &pollinated_positions,
        );
        self.route_rabbit_ecology_cues(
            &entity_updates,
            rabbit_sounds,
            &completed_rabbit_digs,
            &completed_rabbit_raids,
        );
        let entity_tick_us = simulation_timing_elapsed_us(entity_tick_start);

        let physics_tick_start = simulation_timing_start();
        let physics = if physics_steps == 0 {
            self.physics_diagnostics()
        } else {
            #[cfg(feature = "physics-engine")]
            self.sync_debug_physics_player_collider();
            let physics = self.step_physics_steps(physics_steps, physics_step_dt_seconds);
            #[cfg(feature = "physics-engine")]
            if let Some(entity) = self.sync_debug_physics_cube_entity(simulation_tick, physics) {
                entity_updates.push(entity);
            }
            physics
        };
        let physics_tick_us = simulation_timing_elapsed_us(physics_tick_start);
        let entity_chunks_after_tick = self.entities.persistent_entity_chunk_positions();
        self.mark_entity_chunk_index_changes(entity_chunks_before_tick, entity_chunks_after_tick);
        self.mark_entity_updates_dirty(&entity_updates);

        let fluid_event_apply_start = simulation_timing_start();
        self.route_scheduler_events(fluid_events)?;
        self.reconcile_entity_subjects(entity_updates, true);
        let fluid_event_apply_us = simulation_timing_elapsed_us(fluid_event_apply_start);
        let chunk_tracking = self.chunk_tracking_diagnostics();

        Ok(ServerSimulationTickReport {
            simulation_tick,
            chunk_tick: tick_report.ticket_tick,
            block_tick_chunks,
            fluid_ticks_executed: fluid_report.executed_ticks,
            fluid_due_ticks: fluid_report.due_ticks,
            deferred_fluid_ticks: fluid_report.deferred_due_ticks,
            fluid_mutated_blocks: fluid_report.mutated_blocks,
            fluid_snapshot_events: fluid_report.snapshot_events,
            fluid_event_count,
            scheduled_fluid_ticks: fluid_report.scheduled_ticks,
            entity_tick_chunks,
            natural_spawning,
            physics,
            pending_unloads_processed: tick_report.pending_unloads_processed,
            scheduler_event_count: tick_report.scheduler_event_count,
            scheduler_publication: tick_report.scheduler_publication,
            chunk_tracking,
            updates: Vec::new(),
            timing: ServerSimulationTickTiming {
                total_us: simulation_timing_elapsed_us(total_start),
                scheduler_tick_us,
                scheduler_report_us: tick_timing.scheduler_report_us,
                scheduler_purge_stale_tickets_us: tick_timing.scheduler_purge_stale_tickets_us,
                scheduler_reconcile_holders_us: tick_timing.scheduler_reconcile_holders_us,
                scheduler_active_levels_us: tick_timing.scheduler_active_levels_us,
                scheduler_holder_updates_us: tick_timing.scheduler_holder_updates_us,
                scheduler_runtime_enqueue_us: tick_timing.scheduler_runtime_enqueue_us,
                scheduler_active_levels_calls: tick_timing.scheduler_active_levels_calls,
                scheduler_active_levels_cache_hits: tick_timing.scheduler_active_levels_cache_hits,
                scheduler_holder_update_count: tick_timing.scheduler_holder_update_count,
                scheduler_runtime_target_count: tick_timing.scheduler_runtime_target_count,
                scheduler_publish_completed_us: tick_timing.scheduler_publish_completed_us,
                scheduler_pending_unload_us: tick_timing.scheduler_pending_unload_us,
                scheduler_apply_events_us: tick_timing.scheduler_apply_events_us,
                block_tick_us,
                fluid_tick_us,
                fluid_event_apply_us,
                fluid_due_scan_us: fluid_report.due_scan_us,
                fluid_remove_due_us: fluid_report.remove_due_us,
                fluid_tick_fluid_us: fluid_report.tick_fluid_us,
                fluid_set_block_us: fluid_report.set_block_us,
                entity_tick_us,
                physics_tick_us,
            },
        })
    }

    #[allow(dead_code)]
    pub(crate) fn try_physics_step_report_for_player(
        &mut self,
        player_id: ServerPlayerId,
        physics_steps: u32,
    ) -> ChunkStoreResult<ServerPhysicsStepReport> {
        self.try_physics_step_report_for_player_with_step_dt(
            player_id,
            physics_steps,
            DEFAULT_PHYSICS_STEP_DT_SECONDS,
        )
    }

    pub(crate) fn try_physics_step_report_for_player_with_step_dt(
        &mut self,
        player_id: ServerPlayerId,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerPhysicsStepReport> {
        let mut report = self
            .try_physics_step_report_global_with_step_dt(physics_steps, physics_step_dt_seconds)?;
        report.updates = self.drain_chunk_updates_for_target(CommandTarget::Player(player_id))?;
        Ok(report)
    }

    pub fn try_physics_step_report_global_with_step_dt(
        &mut self,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerPhysicsStepReport> {
        let total_start = simulation_timing_start();

        let physics_tick_start = simulation_timing_start();
        #[cfg(feature = "physics-engine")]
        if physics_steps > 0 {
            self.sync_debug_physics_player_collider();
        }
        let physics = self.step_physics_steps(physics_steps, physics_step_dt_seconds);
        let physics_tick_us = simulation_timing_elapsed_us(physics_tick_start);

        let physics_event_apply_start = simulation_timing_start();
        #[cfg(feature = "physics-engine")]
        if physics_steps > 0 {
            if let Some(entity) = self.sync_debug_physics_cube_entity(self.simulation_tick, physics)
            {
                self.reconcile_entity_subjects(std::iter::once(entity), true);
            }
        }
        let physics_event_apply_us = simulation_timing_elapsed_us(physics_event_apply_start);
        let chunk_tracking = self.chunk_tracking_diagnostics();

        Ok(ServerPhysicsStepReport {
            simulation_tick: self.simulation_tick,
            physics_steps,
            physics,
            chunk_tracking,
            updates: Vec::new(),
            timing: ServerPhysicsStepTiming {
                total_us: simulation_timing_elapsed_us(total_start),
                physics_tick_us,
                physics_event_apply_us,
            },
        })
    }

    pub fn loaded_chunk_count(&self) -> usize {
        self.scheduler.loaded_chunk_count()
    }

    pub fn chunk_tracking_diagnostics(&self) -> PlayerChunkTrackingDiagnostics {
        self.chunk_tracking.diagnostics()
    }

    pub fn natural_spawning_diagnostics(
        &self,
        game_time: u64,
        entity_ticking_chunks: &[ChunkPos],
    ) -> NaturalSpawningDiagnostics {
        let evaluation = self.evaluate_natural_spawning(game_time, entity_ticking_chunks);
        self.natural_spawning_diagnostics_from_evaluation(
            &evaluation,
            CreatureSpawnDiagnostics::default(),
        )
    }

    fn tick_natural_spawning(
        &mut self,
        game_time: u64,
        entity_ticking_chunks: &[ChunkPos],
    ) -> NaturalSpawningTickResult {
        let evaluation = self.evaluate_natural_spawning(game_time, entity_ticking_chunks);
        let mut live = CreatureSpawnDiagnostics::default();
        let mut spawned_entities = Vec::new();

        if self.natural_spawning_runtime_enabled() && !evaluation.plan.is_blocked() {
            let creature_plan = evaluation
                .plan
                .categories
                .iter()
                .copied()
                .find(|category| category.category == MobCategory::Creature);
            if let Some(creature_plan) = creature_plan.filter(|category| category.should_attempt) {
                self.active_dimension
                    .deer_population
                    .advance_spawn_cycle(&evaluation.chunk_inputs.eligible_entity_ticking_chunks);
                let max_spawns = creature_plan
                    .cap
                    .saturating_sub(creature_plan.current_count)
                    .min(CREATURE_SPAWN_MAX_SPAWNS_PER_TICK as u32)
                    as usize;
                let mut random =
                    SimpleRandomSource::new(natural_spawn_tick_seed(self.seed, game_time));
                let result = plan_creature_spawns(
                    &evaluation.chunk_inputs.eligible_entity_ticking_chunks,
                    &evaluation.player_positions,
                    max_spawns,
                    &mut random,
                    |pos| self.scheduler.block_at_world(pos),
                    |pos| {
                        self.scheduler
                            .biome_id_at_world(pos)
                            .map(get_layered_biome_by_id)
                    },
                    |pos| self.scheduler.raw_brightness_at_world(pos, 0),
                );
                live = result.diagnostics;
                let persistent = self.scheduler.entity_chunks_supported();
                let requests = result
                    .requests
                    .into_iter()
                    .filter(|request| {
                        request.kind != EntityKind::Deer
                            || !self
                                .active_dimension
                                .deer_population
                                .blocks_spawn(BlockPos::containing(request.position).chunk_pos())
                    })
                    .collect::<Vec<_>>();
                spawned_entities.extend(requests.into_iter().map(|request| {
                    if persistent {
                        self.entities.spawn_persistent_passive_mob(
                            request.kind,
                            request.position,
                            request.y_rot_degrees,
                        )
                    } else {
                        self.entities.spawn_volatile_passive_mob(
                            request.kind,
                            request.position,
                            request.y_rot_degrees,
                        )
                    }
                }));
                if persistent {
                    self.mark_entity_updates_dirty(&spawned_entities);
                }
                live.spawned = spawned_entities.len();
            }
        }

        NaturalSpawningTickResult {
            diagnostics: self.natural_spawning_diagnostics_from_evaluation(&evaluation, live),
            spawned_entities,
        }
    }

    fn evaluate_natural_spawning(
        &self,
        game_time: u64,
        entity_ticking_chunks: &[ChunkPos],
    ) -> NaturalSpawningEvaluation {
        let player_positions = self.natural_spawn_player_positions();
        let mut chunk_inputs = NaturalSpawnChunkInputs::from_players_and_entity_ticking_chunks(
            &player_positions,
            entity_ticking_chunks,
        );
        let entity_ticking_spawn_chunks_awaiting_entity_load =
            if self.scheduler.entity_chunks_supported() {
                chunk_inputs.retain_entity_chunks_with_loaded_persistence(|chunk| {
                    self.scheduler.entity_chunk_loaded(chunk)
                })
            } else {
                0
            };
        let category_counts = self.entities.natural_spawn_category_counts();
        let spawnable_chunk_count =
            u32::try_from(chunk_inputs.player_distance_chunk_count()).unwrap_or(u32::MAX);
        let dry_run = if self.natural_spawning_runtime_enabled() {
            dry_run_creature_spawn_eligibility(
                &chunk_inputs.eligible_entity_ticking_chunks,
                |pos| self.scheduler.block_at_world(pos),
                |pos| {
                    self.scheduler
                        .biome_id_at_world(pos)
                        .map(get_layered_biome_by_id)
                },
                |pos| self.scheduler.raw_brightness_at_world(pos, 0),
            )
        } else {
            NaturalSpawnDryRunDiagnostics::default()
        };

        let mut context = NaturalSpawnContext::with_live_chunk_and_count_inputs(
            game_time,
            spawnable_chunk_count,
            category_counts,
        );
        context.biome_spawn_tables_ready = true;
        context.placement_predicates_ready = true;
        context.brightness_checks_ready = self.scheduler.lighting_enabled();
        context.collision_checks_ready = true;
        context.gamerules_ready = self.natural_spawning_runtime_enabled();
        context.persistence_ready = self.scheduler.entity_chunks_supported();
        let plan = plan_natural_spawns(self.natural_spawn_config(), context);
        let creature_state = SpawnState::new(spawnable_chunk_count, category_counts)
            .category_state(MobCategory::Creature);
        let creature_cadence_ready =
            MobCategory::Creature.should_run_natural_spawn_at_tick(game_time);
        let creature_cap_has_room = creature_state.has_room();

        NaturalSpawningEvaluation {
            player_positions,
            chunk_inputs,
            plan,
            creature_state,
            creature_cadence_ready,
            creature_cap_has_room,
            entity_ticking_spawn_chunks_awaiting_entity_load,
            dry_run,
        }
    }

    fn natural_spawn_config(&self) -> NaturalSpawnConfig {
        if self.natural_spawning_runtime_enabled() {
            if self.scheduler.entity_chunks_supported() {
                NaturalSpawnConfig::enabled_persistent_passive_creatures()
            } else {
                NaturalSpawnConfig::enabled_volatile_passive_creatures()
            }
        } else {
            NaturalSpawnConfig::default()
        }
    }

    fn natural_spawning_runtime_enabled(&self) -> bool {
        self.natural_spawning_enabled
            && self.active_dimension.definition.topology.is_unbounded()
            && self.active_dimension.definition.wildlife_population_policy
                == crate::WildlifePopulationPolicy::ReferencePassiveV1
    }

    fn natural_spawning_diagnostics_from_evaluation(
        &self,
        evaluation: &NaturalSpawningEvaluation,
        live: CreatureSpawnDiagnostics,
    ) -> NaturalSpawningDiagnostics {
        let founder_population_enabled = self.initial_wildlife_population_enabled();
        let founder = self.active_dimension.wildlife_founder_counters;
        NaturalSpawningDiagnostics {
            wildlife_population_policy: self.active_dimension.definition.wildlife_population_policy,
            founder_habitat_source: founder_population_enabled
                .then(|| wildlife_habitat_source(self.scheduler.world_generation_profile())),
            founder_population_enabled,
            founder_pending_chunks: self.active_dimension.pending_initial_wildlife_chunks.len(),
            founder_plan_attempts: founder.plan_attempts,
            founder_evidence_deferrals: founder.evidence_deferrals,
            founder_unsuitable_plans: founder.unsuitable_plans,
            founder_empty_rolls: founder.empty_rolls,
            founder_exact_rejections: founder.exact_rejections,
            founder_groups_realized: founder.groups_realized,
            founder_entities_realized: founder.entities_realized,
            live_attempts_enabled: self.natural_spawning_runtime_enabled(),
            live_spawns_are_volatile: self.natural_spawning_runtime_enabled()
                && !self.scheduler.entity_chunks_supported(),
            ready_for_live_attempts: !evaluation.plan.is_blocked(),
            blocker_count: evaluation.plan.blocked_by.len(),
            player_distance_spawnable_chunks: evaluation.chunk_inputs.player_distance_chunk_count(),
            eligible_entity_ticking_spawn_chunks: evaluation
                .chunk_inputs
                .eligible_entity_ticking_chunk_count(),
            entity_ticking_spawn_chunks_awaiting_entity_load: evaluation
                .entity_ticking_spawn_chunks_awaiting_entity_load,
            creature_count: evaluation.creature_state.current_count,
            creature_cap: evaluation.creature_state.cap,
            creature_cadence_ready: evaluation.creature_cadence_ready,
            creature_cap_has_room: evaluation.creature_cap_has_room,
            creature_should_attempt_if_enabled: evaluation.creature_cadence_ready
                && evaluation.creature_cap_has_room,
            live_chunks_checked: live.chunks_checked,
            live_chunk_budget_exhausted: live.chunk_budget_exhausted,
            live_attempts: live.attempts,
            live_spawned: live.spawned,
            live_spawn_budget_exhausted: live.spawn_budget_exhausted,
            live_blocked_by_biome: live.blocked_by_biome,
            live_blocked_missing_biome_data: live.blocked_missing_biome_data,
            live_blocked_missing_block_data: live.blocked_missing_block_data,
            live_blocked_player_distance: live.blocked_player_distance,
            live_blocked_world_predicate: live.blocked_world_predicate,
            live_blocked_unsupported: live.blocked_unsupported,
            dry_run_chunks_checked: evaluation.dry_run.chunks_checked,
            dry_run_chunk_budget_exhausted: evaluation.dry_run.chunk_budget_exhausted,
            dry_run_positions_checked: evaluation.dry_run.positions_checked,
            dry_run_biome_supported_positions: evaluation.dry_run.biome_supported_positions,
            dry_run_implemented_entries_checked: evaluation.dry_run.implemented_entries_checked,
            dry_run_valid_candidates: evaluation.dry_run.valid_candidates,
            dry_run_blocked_by_biome: evaluation.dry_run.blocked_by_biome,
            dry_run_blocked_missing_biome_data: evaluation.dry_run.blocked_missing_biome_data,
            dry_run_blocked_missing_block_data: evaluation.dry_run.blocked_missing_block_data,
            dry_run_blocked_missing_brightness: evaluation.dry_run.blocked_missing_brightness,
            dry_run_blocked_invalid_floor: evaluation.dry_run.blocked_invalid_floor,
            dry_run_blocked_space: evaluation.dry_run.blocked_space,
            dry_run_blocked_collision: evaluation.dry_run.blocked_collision,
            dry_run_blocked_too_dark: evaluation.dry_run.blocked_too_dark,
            dry_run_blocked_unsupported: evaluation.dry_run.blocked_unsupported,
        }
    }

    pub fn pending_job_count(&self) -> usize {
        self.scheduler.pending_job_count()
    }

    pub fn pending_publication_count(&self) -> usize {
        self.scheduler.pending_publication_count()
    }

    pub fn wait_for_worldgen_completion(&mut self, timeout: Duration) -> bool {
        self.scheduler.wait_for_worldgen_completion(timeout)
    }

    pub fn wait_for_light_completion(&mut self, timeout: Duration) -> bool {
        self.scheduler.wait_for_light_completion(timeout)
    }

    pub fn set_world_generation_profile(
        &mut self,
        profile: WorldGenerationProfile,
    ) -> ChunkStoreResult<()> {
        self.activate_dimension(&DimensionKey::overworld())?;
        let old_profile = self.active_dimension.definition.generation_profile;
        let inherited_default = self.active_dimension.definition.wildlife_population_policy
            == crate::WildlifePopulationPolicy::default_for_profile(old_profile);
        self.scheduler.set_world_generation_profile(profile)?;
        self.active_dimension.definition.generation_profile = profile;
        if inherited_default {
            self.active_dimension.definition.wildlife_population_policy =
                crate::WildlifePopulationPolicy::default_for_profile(profile);
        }
        self.active_dimension.seasonal_resource_sampler =
            crate::wildlife_resources::SeasonalWildlifeResourceSampler::new(
                &self.active_dimension.definition,
            );
        self.active_dimension.initial_wildlife_chunks_seen.clear();
        self.active_dimension
            .pending_initial_wildlife_chunks
            .clear();
        self.dimensions.set_overworld_generation_profile(profile);
        if inherited_default {
            self.dimensions.set_overworld_wildlife_population_policy(
                self.active_dimension.definition.wildlife_population_policy,
            );
        }
        Ok(())
    }

    pub const fn wildlife_population_policy(&self) -> crate::WildlifePopulationPolicy {
        self.active_dimension.definition.wildlife_population_policy
    }

    pub fn set_wildlife_population_policy(
        &mut self,
        policy: crate::WildlifePopulationPolicy,
    ) -> ChunkStoreResult<()> {
        self.activate_dimension(&DimensionKey::overworld())?;
        self.active_dimension.definition.wildlife_population_policy = policy;
        self.active_dimension.initial_wildlife_chunks_seen.clear();
        self.active_dimension
            .pending_initial_wildlife_chunks
            .clear();
        self.dimensions
            .set_overworld_wildlife_population_policy(policy);
        Ok(())
    }

    pub fn scheduler(&self) -> &ChunkScheduler {
        &self.scheduler
    }

    pub fn scheduler_mut(&mut self) -> &mut ChunkScheduler {
        &mut self.scheduler
    }

    fn step_physics_steps(
        &mut self,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ServerPhysicsTickDiagnostics {
        #[cfg(feature = "physics-engine")]
        {
            self.physics
                .step_steps(physics_steps, physics_step_dt_seconds)
        }
        #[cfg(not(feature = "physics-engine"))]
        {
            let _ = physics_steps;
            let _ = physics_step_dt_seconds;
            ServerPhysicsTickDiagnostics::default()
        }
    }

    pub fn save_dirty_chunks(&mut self) -> ChunkStoreResult<usize> {
        let simulation_tick = self.simulation_tick;
        let selected = self.active_dimension.key.clone();
        let mut queued = 0usize;
        for key in self.loaded_dimension_keys() {
            self.activate_dimension(&key)?;
            queued = queued.saturating_add(save_dirty_dimension_runtime(
                &mut self.active_dimension,
                simulation_tick,
            )?);
        }
        self.activate_dimension(&selected)?;
        Ok(queued)
    }

    pub fn shutdown_persistence(&mut self) -> ChunkStoreResult<usize> {
        let queued = self
            .save_dirty_chunks()?
            .saturating_add(self.save_all_player_records()?)
            .saturating_add(self.save_world_metadata_blocking()?);
        self.scheduler.close_persistence()?;
        Ok(queued)
    }

    fn time_update(&self) -> ServerUpdate {
        ServerUpdate::TimeUpdate {
            game_time: self.game_time(),
            day_time: self.day_time,
            daylight_cycle_running: self.daylight_cycle_running(),
            calendar_policy: self.season_calendar_policy,
        }
    }

    fn set_chunk_view_for_target(
        &mut self,
        target: CommandTarget,
        mut view: ChunkView,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.ensure_target_exists(target)?;
        if let Some(record) = self.resume_record_for_target(target)? {
            view.center = chunk_pos_for_player_position(record.position);
        } else if self
            .players
            .get(target.player_id())
            .is_some_and(|player| player.initial_spawn_route == InitialSpawnRoute::RealmPrimary)
        {
            view.center = self.realm_primary_spawn_intent()?.center;
        }
        let topology = self.active_dimension.definition.topology;
        view.center = topology.canonicalize_chunk(view.center).ok_or_else(|| {
            ChunkStoreError::InvalidData(format!(
                "chunk view center ({}, {}) is outside the active dimension topology",
                view.center.x, view.center.z
            ))
        })?;
        let accepted_probe = self.chunk_tracking.policy().clamp_view(&view);
        topology
            .validate_one_lift_radius(accepted_probe.chunk_tracking_radius)
            .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?;
        topology
            .validate_one_lift_radius(self.chunk_tracking.policy().unload_radius(&accepted_probe))
            .map_err(|error| ChunkStoreError::InvalidData(format!("unload view: {error}")))?;
        self.loading_progress.set_view(&view);
        self.set_initial_spawn_center_for_target(target, view.center)?;
        let player_id = target.player_id();
        let change = self.chunk_tracking.set_requested_view(player_id, view);
        for pos in &change.removed_chunks {
            self.chunk_tracking.queue_unload_for_player(player_id, *pos);
        }
        for pos in &change.added_chunks {
            if let Some(snapshot) = self.scheduler.client_visible_snapshot(*pos) {
                self.chunk_tracking
                    .queue_snapshot_for_player(player_id, snapshot);
            }
        }
        let events = if change.aggregate_changed || change.priority_centers_changed {
            self.apply_active_dimension_interest()?
        } else {
            Vec::new()
        };
        self.apply_scheduler_events_for_target(target, events)
    }

    fn set_observer_interest_active(
        &mut self,
        observer_id: ObserverId,
        mut view: ChunkView,
        simulation: ObserverSimulationInterest,
    ) -> ChunkStoreResult<ChunkView> {
        let topology = self.active_dimension.definition.topology;
        view.center = topology.canonicalize_chunk(view.center).ok_or_else(|| {
            ChunkStoreError::InvalidData(format!(
                "observer view center ({}, {}) is outside the active dimension topology",
                view.center.x, view.center.z
            ))
        })?;
        let accepted_probe = self.chunk_tracking.policy().clamp_view(&view);
        topology
            .validate_one_lift_radius(accepted_probe.chunk_tracking_radius)
            .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?;
        topology
            .validate_one_lift_radius(self.chunk_tracking.policy().unload_radius(&accepted_probe))
            .map_err(|error| ChunkStoreError::InvalidData(format!("unload view: {error}")))?;
        let change = self
            .chunk_tracking
            .set_observer_requested_view(observer_id, view, simulation);
        for pos in &change.removed_chunks {
            self.chunk_tracking
                .queue_unload_for_observer(observer_id, *pos);
        }
        for pos in &change.added_chunks {
            if let Some(snapshot) = self.scheduler.client_visible_snapshot(*pos) {
                self.chunk_tracking
                    .queue_snapshot_for_observer(observer_id, snapshot);
            }
        }
        if change.aggregate_changed || change.priority_centers_changed {
            let events = self.apply_active_dimension_interest()?;
            self.route_scheduler_events(events)?;
        }
        self.reconcile_remote_players_for_observer(observer_id);
        self.reconcile_entities_for_observer(observer_id);
        change.accepted.ok_or_else(|| {
            ChunkStoreError::InvalidData(format!(
                "observer {} did not retain an accepted view",
                observer_id.as_u64()
            ))
        })
    }

    fn apply_active_dimension_interest(&mut self) -> ChunkStoreResult<Vec<ChunkSchedulerEvent>> {
        let resident_positions = self.chunk_tracking.aggregate_resident_positions();
        let simulation_positions = self.chunk_tracking.aggregate_simulation_ticket_positions();
        let centers = self.chunk_tracking.aggregate_interest_priority_centers();
        self.scheduler.apply_player_ticket_positions_with_priority(
            resident_positions,
            simulation_positions,
            centers,
        )
    }

    fn handle_move_player_for_target(
        &mut self,
        target: CommandTarget,
        command: SequencedMovePlayerCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.handle_move_player_for_target_with_pose_metadata(target, command, None)
    }

    fn handle_ephemeral_message_for_target(
        &mut self,
        target: CommandTarget,
        message: ClientEphemeralMessage,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self
            .players
            .get(target.player_id())
            .ok_or_else(|| unknown_player_error(target.player_id()))?
            .capabilities
            .contains(SessionCapabilities::EPHEMERAL_BODY_POSE)
        {
            return Err(ChunkStoreError::InvalidData(
                "player sent an ephemeral body pose without the negotiated capability".to_owned(),
            ));
        }
        match message {
            ClientEphemeralMessage::BodyPose(sample) => {
                validate_body_pose_sample(sample).map_err(|error| {
                    ChunkStoreError::InvalidData(format!("invalid ephemeral body pose: {error}"))
                })?;
                let player = self
                    .players
                    .get(target.player_id())
                    .ok_or_else(|| unknown_player_error(target.player_id()))?;
                if sample.presentation_epoch != player.presentation_epoch
                    && !sequence_is_newer(sample.presentation_epoch, player.presentation_epoch)
                {
                    return Ok(Vec::new());
                }
                if sample.presentation_epoch == player.presentation_epoch
                    && player.remote_pose_sequence != 0
                    && !sequence_is_newer(sample.sequence, player.remote_pose_sequence)
                {
                    return Ok(Vec::new());
                }
                self.handle_move_player_for_target_with_pose_metadata(
                    target,
                    SequencedMovePlayerCommand::new(
                        sample.sequence,
                        MovePlayerCommand::PosRot {
                            position: sample.position,
                            y_rot_degrees: sample.y_rot_degrees,
                            x_rot_degrees: sample.x_rot_degrees,
                            on_ground: sample.on_ground,
                        },
                    ),
                    Some((
                        sample.presentation_epoch,
                        sample.sequence,
                        sample.sample_time_millis,
                    )),
                )
            }
        }
    }

    fn handle_move_player_for_target_with_pose_metadata(
        &mut self,
        target: CommandTarget,
        mut command: SequencedMovePlayerCommand,
        pose_metadata: Option<(u32, u32, u32)>,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if self
            .player_for_target(target)?
            .needs_initial_position_sync()
            && self.resume_record_for_target(target)?.is_some()
        {
            // The server owns first placement. In particular, a returning
            // player's provisional client camera must not replace the loaded
            // persistence record during the short interval before its safe
            // destination is ready to publish.
            return Ok(self
                .initial_spawn_update_for_target(target)?
                .map(ServerUpdate::PlayerPosition)
                .into_iter()
                .collect());
        }
        let simulation_tick = self.simulation_tick;
        let command_sequence = command.sequence;
        let topology = self.active_dimension.definition.topology;
        if command.movement.has_position() && !topology.is_unbounded() {
            let current = self.player_for_target(target)?.position();
            let proposed = command.movement.position_or(current);
            let Some(canonical) = topology.canonicalize_position(proposed) else {
                let correction = self
                    .player_mut_for_target(target)?
                    .correction_update(simulation_tick);
                return Ok(vec![ServerUpdate::PlayerPosition(correction)]);
            };
            command.movement = move_player_command_with_position(command.movement, canonical);
        }
        let (result, recognized_jump, moved, pending_correction) = {
            let player = self.player_mut_for_target(target)?;
            let before_position = player.position();
            let before_on_ground = player.on_ground();
            let before_position_accepted = player.has_accepted_position();
            let movement = command.movement;
            let result = player.apply_sequenced_move_player(command);
            let recognized_jump = result == MovePlayerApplyResult::Accepted
                && before_position_accepted
                && before_on_ground
                && movement.has_position()
                && !player.on_ground()
                && player.position().y > before_position.y;
            let moved = result == MovePlayerApplyResult::Accepted
                && before_position_accepted
                && player.position().distance_to_sqr(before_position) > 1.0e-8;
            let pending_correction = (result == MovePlayerApplyResult::AwaitingTeleport)
                .then(|| player.resend_pending_correction_update(simulation_tick))
                .flatten();
            (result, recognized_jump, moved, pending_correction)
        };
        let mut updates = pending_correction
            .map(ServerUpdate::PlayerPosition)
            .into_iter()
            .collect::<Vec<_>>();
        if recognized_jump {
            updates.push(self.increment_player_statistic(target, StatisticKey::jump())?);
        }
        if result == MovePlayerApplyResult::Accepted {
            if moved && let Some(update) = self.cancel_sleep_for_player(target.player_id()) {
                updates.push(update);
            }
            let player = self
                .players
                .get_mut(target.player_id())
                .ok_or_else(|| unknown_player_error(target.player_id()))?;
            if let Some((epoch, sequence, sample_time_millis)) = pose_metadata {
                player.presentation_epoch = epoch;
                player.remote_pose_sequence = sequence;
                player.remote_pose_sample_time_millis = sample_time_millis;
            } else {
                player.remote_pose_sequence = if command_sequence == 0 {
                    next_nonzero_sequence(player.remote_pose_sequence)
                } else {
                    command_sequence
                };
                player.remote_pose_sample_time_millis =
                    self.simulation_tick.wrapping_mul(50) as u32;
            }
            updates.extend(self.kill_player_if_touching_lava(target)?);
            self.reconcile_remote_player_subject(target.player_id(), true);
        }
        Ok(updates)
    }

    fn increment_player_statistic(
        &mut self,
        target: CommandTarget,
        key: StatisticKey,
    ) -> ChunkStoreResult<ServerUpdate> {
        let player_id = target.player_id();
        let player = self
            .players
            .get_mut(player_id)
            .ok_or_else(|| unknown_player_error(player_id))?;
        player.statistics.increment(key, 1);
        Ok(ServerUpdate::PlayerStatistics {
            statistics: player.statistics.clone(),
        })
    }

    fn advance_debug_auxiliary_player_script(&mut self) -> ChunkStoreResult<()> {
        let Some(mut script) = self.debug_auxiliary_player_script.take() else {
            return Ok(());
        };
        let result = (|| {
            let updates = if script.view_requested {
                self.try_drain_updates_for_player(script.player_id)?
            } else {
                script.view_requested = true;
                self.try_handle_command_for_player(
                    script.player_id,
                    ClientCommand::SetChunkView(ChunkView {
                        center: ChunkPos::new(0, 0),
                        render_distance: 0,
                        chunk_tracking_radius: 0,
                    }),
                )?
            };
            if let Some(position_update) = updates.iter().rev().find_map(|update| match update {
                ServerUpdate::PlayerPosition(update) => Some(*update),
                _ => None,
            }) {
                script.current_position = position_update.position;
                self.try_handle_command_for_player(
                    script.player_id,
                    ClientCommand::SetPlayerAppearance(SetPlayerAppearanceCommand {
                        appearance: PlayerAppearance {
                            model: PlayerModelKind::UprightBear,
                        },
                    }),
                )?;
                self.try_handle_command_for_player(
                    script.player_id,
                    ClientCommand::AcceptTeleport(AcceptTeleportCommand {
                        id: position_update.teleport_id,
                    }),
                )?;
                script.accepted_position = true;
            }
            if !script.accepted_position {
                return Ok(());
            }

            let observer_anchor = self.observer_preview_anchor_in_active_dimension();
            if let Some(anchor) = observer_anchor
                && self.scheduler.pending_persistence_load_count() == 0
                && self
                    .scheduler
                    .entity_chunk_loaded(chunk_pos_for_player_position(anchor))
            {
                let showcase_enabled = self.debug_passive_showcase_enabled;
                let showcase_ids = self
                    .entities
                    .ensure_debug_passive_showcase_near_spawn(anchor, showcase_enabled);
                let showcase_states = showcase_ids
                    .into_iter()
                    .filter_map(|id| self.entities.state(id))
                    .collect::<Vec<_>>();
                self.mark_entity_updates_dirty(&showcase_states);
            }

            // Keep the shared validation actor near an admitted physical
            // player or a non-player preview observer so accepted-entry-relative
            // crops can exercise it for arbitrary generated-world spawn
            // coordinates. The fixed anchor remains the test fallback.
            let anchor = self
                .players
                .iter()
                .filter(|(player_id, _)| *player_id != script.player_id)
                .find(|(_, player)| player.state.has_accepted_position())
                .map(|(_, player)| player.state.position())
                .or(observer_anchor)
                .unwrap_or(Vec3d::new(8.5, 66.0, 8.5));
            let topology = self.active_dimension.definition.topology;
            let to_anchor =
                topology.shortest_position_displacement(script.current_position, anchor);
            let desired = if to_anchor.length_sqr() > 0.25 * 0.25 {
                let distance = to_anchor.length_sqr().sqrt();
                script
                    .current_position
                    .add(to_anchor.scale(1.0_f64.min(distance) / distance))
            } else {
                let phase = script.move_sequence % 80;
                let offset = if phase < 40 {
                    f64::from(phase as u32) * 0.025
                } else {
                    f64::from((80 - phase) as u32) * 0.025
                };
                Vec3d::new(anchor.x + offset, anchor.y, anchor.z)
            };
            let y_rot_degrees = if desired.x >= script.current_position.x {
                -90.0
            } else {
                90.0
            };
            self.try_handle_command_for_player(
                script.player_id,
                ClientCommand::move_player(MovePlayerCommand::PosRot {
                    position: desired,
                    y_rot_degrees,
                    x_rot_degrees: 0.0,
                    on_ground: true,
                }),
            )?;
            script.current_position = self
                .player_position(script.player_id)
                .unwrap_or(script.current_position);
            script.move_sequence = script.move_sequence.saturating_add(1);
            Ok(())
        })();
        self.debug_auxiliary_player_script = Some(script);
        result
    }

    fn observer_preview_anchor_in_active_dimension(&self) -> Option<Vec3d> {
        let observers = self
            .observers
            .iter()
            .filter(|(_, dimension)| *dimension == &self.active_dimension.key)
            .filter_map(|(observer_id, _)| {
                self.chunk_tracking
                    .accepted_observer_view(*observer_id)
                    .map(|view| (*observer_id, view.center))
            })
            .collect::<Vec<_>>();
        observers.into_iter().find_map(|(observer_id, center)| {
            self.find_safe_surface_spawn_in_active_dimension(center, |chunk| {
                self.chunk_tracking
                    .source_tracks_chunk(DimensionInterestSource::Observer(observer_id), chunk)
                    && self.scheduler.client_visible_snapshot(chunk).is_some()
            })
        })
    }

    fn find_safe_surface_spawn_in_active_dimension(
        &self,
        center: ChunkPos,
        mut chunk_ready: impl FnMut(ChunkPos) -> bool,
    ) -> Option<Vec3d> {
        let definition = &self.active_dimension.definition;
        if matches!(
            definition.generation_profile,
            WorldGenerationProfile::McloneOverworldV1
                | WorldGenerationProfile::McloneOverworldV2
                | WorldGenerationProfile::McloneOverworldV3
        ) {
            return find_safe_surface_spawn_for_loaded_descriptor(
                definition.seed,
                definition.generation_profile,
                definition.topology,
                center,
                |pos| self.scheduler.block_at_world(pos),
                chunk_ready,
            );
        }

        let column_order = if matches!(
            definition.generation_profile,
            WorldGenerationProfile::AuthoredOnly { .. }
        ) {
            SpawnColumnOrder::CenterFirst
        } else {
            SpawnColumnOrder::Scan
        };
        find_safe_surface_spawn_with_column_order(
            center,
            |pos| self.scheduler.block_at_world(pos),
            |x, z| {
                #[cfg(mclone_vanilla_reference)]
                {
                    self.active_dimension
                        .biome_source
                        .block_position_biome_definition(x, z)
                }
                #[cfg(not(mclone_vanilla_reference))]
                {
                    // The published column owns biome facts for authored and other worlds.
                    let biome = self.scheduler.biome_id_at_world(BlockPos::new(x, 64, z));
                    biome
                        .and_then(find_layered_biome_by_id)
                        .unwrap_or_else(|| get_layered_biome_by_id(1))
                }
            },
            move |chunk| chunk_ready(chunk),
            column_order,
        )
    }

    fn handle_accept_teleport_for_target(
        &mut self,
        target: CommandTarget,
        id: u32,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let accepted = self.player_mut_for_target(target)?.accept_teleport(id);
        if accepted {
            let player_id = target.player_id();
            self.pending_dimension_transfers.remove(&player_id);
            let accepted_respawn = self.pending_player_respawns.remove(&player_id).is_some();
            let accepted_primary_spawn = self.players.get(player_id).is_some_and(|player| {
                player.initial_spawn_route == InitialSpawnRoute::RealmPrimary
            });
            if accepted_respawn {
                self.players
                    .get_mut(player_id)
                    .ok_or_else(|| unknown_player_error(player_id))?
                    .resume_record = None;
            }
            if accepted_primary_spawn {
                self.players
                    .get_mut(player_id)
                    .ok_or_else(|| unknown_player_error(player_id))?
                    .initial_spawn_route = InitialSpawnRoute::RequestedView;
            }
            if accepted_respawn || accepted_primary_spawn {
                self.save_player_record(player_id)?;
            }
            let updates = self.kill_player_if_touching_lava(target)?;
            self.reconcile_remote_player_subject(player_id, true);
            self.queue_sleep_state_updates_for_all_players();
            return Ok(updates);
        }
        Ok(Vec::new())
    }

    fn handle_respawn_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let player_id = target.player_id();
        if !self.player_is_dead(target)? || self.pending_player_respawns.contains_key(&player_id) {
            return Ok(Vec::new());
        }

        let source = self
            .players
            .dimension(player_id)
            .cloned()
            .ok_or_else(|| unknown_player_error(player_id))?;
        let destination = DimensionKey::overworld();
        let destination_definition =
            self.dimensions.get(&destination).cloned().ok_or_else(|| {
                ChunkStoreError::InvalidData(
                    "realm primary Overworld dimension is not registered".to_owned(),
                )
            })?;
        let spawn_intent = self.realm_primary_spawn_intent()?;
        let spawn_center = spawn_intent.center;
        // Match the ordinary dimension-transfer invariant: prove the
        // destination runtime can be activated before detaching source
        // membership, then return to the source to read its current view.
        self.activate_dimension(&destination)?;
        self.activate_dimension(&source)?;
        let (mut view, y_rot_degrees, x_rot_degrees) = {
            let player = self
                .players
                .get(player_id)
                .ok_or_else(|| unknown_player_error(player_id))?;
            let view = self
                .chunk_tracking
                .accepted_view(player_id)
                .cloned()
                .unwrap_or(ChunkView {
                    center: spawn_center,
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                });
            (
                view,
                player.state.y_rot_degrees(),
                player.state.x_rot_degrees(),
            )
        };
        let crosses_dimension = source != destination;

        if crosses_dimension {
            let routes = self.remote_players.remove_player(player_id);
            self.route_remote_player_updates(routes);
            self.entity_tracking
                .remove_observer(DimensionInterestSource::Player(player_id));
            self.remove_player_chunk_tracking(player_id);
        }

        {
            let player = self
                .players
                .get_mut(player_id)
                .expect("validated respawn player must remain realm-owned");
            player.dimension = destination.clone();
            player.initial_spawn_center = Some(spawn_center);
            player.resume_record = None;
            player.state.begin_dimension_change();
        }

        self.activate_dimension(&destination)?;
        if crosses_dimension {
            self.chunk_tracking.add_player(player_id);
            self.remote_players.add_player(player_id);
            self.pending_dimension_transfers.insert(
                player_id,
                PendingDimensionTransfer {
                    source,
                    destination: destination.clone(),
                    preferred_position: spawn_intent.preferred_position.unwrap_or_else(|| {
                        Vec3d::new(
                            f64::from(spawn_center.x) * 16.0 + 0.5,
                            0.0,
                            f64::from(spawn_center.z) * 16.0 + 0.5,
                        )
                    }),
                    y_rot_degrees,
                    x_rot_degrees,
                    phase: PlayerDimensionTransferPhase::LoadingDestination,
                },
            );
            let biome_zoom_seed = obfuscate_biome_zoom_seed(destination_definition.seed);
            let time_update = self.time_update();
            let (total_experience, statistics, life) = {
                let player = self
                    .players
                    .get(player_id)
                    .expect("respawn player must remain realm-owned");
                (
                    player.total_experience,
                    player.statistics.clone(),
                    player_life_state(player),
                )
            };
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::DimensionChange {
                    dimension: destination.clone(),
                    biome_zoom_seed,
                    topology: destination_definition.topology,
                    keep_player_state: true,
                },
            );
            self.chunk_tracking
                .queue_update_for_player(player_id, time_update);
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::PlayerExperience { total_experience },
            );
            if !statistics.is_empty() {
                self.chunk_tracking.queue_update_for_player(
                    player_id,
                    ServerUpdate::PlayerStatistics { statistics },
                );
            }
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
        }

        self.pending_player_respawns.insert(
            player_id,
            PendingPlayerRespawn {
                destination,
                spawn_center,
                preferred_position: spawn_intent.preferred_position,
                y_rot_degrees: spawn_intent.y_rot_degrees,
                x_rot_degrees: spawn_intent.x_rot_degrees,
                phase: PlayerDimensionTransferPhase::LoadingDestination,
            },
        );
        view.center = spawn_center;
        self.set_chunk_view_for_target(target, view)
    }

    fn handle_set_carried_item_for_target(
        &mut self,
        target: CommandTarget,
        command: SetCarriedItemCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.inventory_mut_for_target(target)?
            .apply_set_carried_item(command);
        Ok(Vec::new())
    }

    fn handle_set_player_appearance_for_target(
        &mut self,
        target: CommandTarget,
        command: SetPlayerAppearanceCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let player_id = target.player_id();
        let changed = {
            let Some(player) = self.players.get_mut(player_id) else {
                return Err(unknown_player_error(player_id));
            };
            let changed = player.appearance != command.appearance;
            player.appearance = command.appearance;
            changed
        };
        if changed {
            self.reconcile_remote_player_subject(player_id, true);
        }
        Ok(Vec::new())
    }

    fn handle_set_debug_hotbar_slot_for_target(
        &mut self,
        target: CommandTarget,
        command: SetDebugHotbarSlotCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.debug_actions_allowed_for_target(target)? {
            return Ok(Vec::new());
        }
        self.inventory_mut_for_target(target)?
            .apply_set_debug_hotbar_slot(command);
        Ok(Vec::new())
    }

    fn handle_player_action_for_target(
        &mut self,
        target: CommandTarget,
        command: PlayerActionCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if command.kind == PlayerActionKind::DebugInstantBreak
            && self.world_behavior_profile.allows_player_break()
        {
            let player_position = self.player_for_target(target)?.position();
            let context = ServerInteractionContext::debug_creative_in(
                player_position,
                self.active_dimension.definition.topology,
            );
            if context.may_break_block(command.pos) {
                let before = self.scheduler.block_at_world(command.pos);
                if before.and_then(crop_state).is_some() {
                    self.harvest_crop_for_target(target, command.pos, before.unwrap());
                } else {
                    self.set_block_debug(command.pos, AIR_BLOCK_STATE_ID);
                }
            }
        }
        self.drain_pending_block_delta_updates_for_target(target)
    }

    fn handle_attack_entity_for_target(
        &mut self,
        target: CommandTarget,
        command: AttackEntityCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_break() {
            return Ok(Vec::new());
        }
        let player_id = target.player_id();
        let (feet, y_rot_degrees, x_rot_degrees, last_attack) = {
            let player = self
                .players
                .get(player_id)
                .ok_or_else(|| unknown_player_error(player_id))?;
            (
                player.state.position(),
                player.state.y_rot_degrees(),
                player.state.x_rot_degrees(),
                player.last_deer_attack_tick,
            )
        };
        if last_attack.is_some_and(|tick| {
            self.simulation_tick.saturating_sub(tick) < DEER_HUNTING_SPEAR_COOLDOWN_TICKS
        }) {
            return Ok(Vec::new());
        }
        if let Some(targeted) =
            self.active_dimension
                .entities
                .state(command.target)
                .filter(|entity| {
                    entity.kind == EntityKind::RabbitBurrow
                        && feet.distance_to_sqr(entity.position) < ENTITY_INTERACTION_REACH_SQR
                })
        {
            let before_chunk = targeted.chunk_pos();
            let Some(result) = self
                .active_dimension
                .entities
                .damage_habitat_prop(command.target)
            else {
                return Ok(Vec::new());
            };
            self.dirty_entity_chunks.insert(before_chunk);
            for update in &result.updates {
                self.dirty_entity_chunks.insert(update.chunk_pos());
            }
            self.mark_entity_updates_dirty(&result.updates);
            self.reconcile_entity_subjects(result.updates, true);
            return self.drain_chunk_updates_for_target(target);
        }
        if let Some(targeted) =
            self.active_dimension
                .entities
                .state(command.target)
                .filter(|entity| {
                    entity.kind == EntityKind::SleepingMat
                        && feet.distance_to_sqr(entity.position) < ENTITY_INTERACTION_REACH_SQR
                })
        {
            let chunk = targeted.chunk_pos();
            let persistent_id = targeted.persistent_id;
            let Some(removed) = self
                .active_dimension
                .entities
                .remove_sleeping_mat(command.target)
            else {
                return Ok(Vec::new());
            };
            self.dirty_entity_chunks.insert(chunk);
            self.reconcile_entity_subjects(std::iter::once(removed), true);
            self.cancel_sleepers_using_site(persistent_id);
            return self.drain_chunk_updates_for_target(target);
        }

        let eye = feet.add(Vec3d::new(0.0, 1.62, 0.0));
        let direction = look_direction_from_rot(y_rot_degrees, x_rot_degrees);
        let to = eye.add(direction.scale(DEER_HUNTING_SPEAR_REACH));
        if !self
            .inventory_for_target(target)?
            .selected_item_stack()
            .is_some_and(|stack| stack.kind == ItemKind::HuntingSpear)
        {
            return Ok(Vec::new());
        }
        let Some((targeted, hit_fraction)) = self.active_dimension.entities.targeted_deer(eye, to)
        else {
            return Ok(Vec::new());
        };
        if targeted.id != command.target
            || !deer_attack_line_of_sight(eye, to, hit_fraction, |pos| {
                self.scheduler.block_at_world(pos)
            })
        {
            return Ok(Vec::new());
        }
        let before_chunk = targeted.chunk_pos();
        let Some(result) = self
            .active_dimension
            .entities
            .attack_deer(command.target, DEER_HUNTING_SPEAR_DAMAGE)
        else {
            return Ok(Vec::new());
        };
        self.players
            .get_mut(player_id)
            .expect("validated player disappeared during deer attack")
            .last_deer_attack_tick = Some(self.simulation_tick);
        self.dirty_entity_chunks.insert(before_chunk);
        self.mark_entity_updates_dirty(&[result.state]);
        self.reconcile_entity_subjects(std::iter::once(result.state), true);
        if result.killed {
            self.active_dimension
                .deer_population
                .deplete(result.state.chunk_pos());
            self.observe_deer(player_id, mclone_protocol::DeerObservationKind::Harvested);
        }
        self.drain_chunk_updates_for_target(target)
    }

    fn handle_interact_entity_for_target(
        &mut self,
        target: CommandTarget,
        command: InteractEntityCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if command.hand != InteractionHand::MainHand {
            return Ok(Vec::new());
        }
        let player_id = target.player_id();
        let player = self.player_for_target(target)?;
        let player_position = player.position();
        let eye = player_position.add(Vec3d::new(0.0, 1.62, 0.0));
        let direction = look_direction_from_rot(player.y_rot_degrees(), player.x_rot_degrees());
        let to = eye.add(direction.scale(BEE_COLONY_INTERACTION_REACH));
        if let Some(site) = self
            .active_dimension
            .entities
            .state(command.target)
            .filter(|site| {
                site.alive
                    && site.kind == EntityKind::SleepingMat
                    && player_position.distance_to_sqr(site.position) < ENTITY_INTERACTION_REACH_SQR
            })
        {
            if self
                .sleeping_players
                .get(&player_id)
                .is_some_and(|sleeping| sleeping.site == site.persistent_id)
            {
                return Ok(self
                    .cancel_sleep_for_player(player_id)
                    .into_iter()
                    .collect());
            }
            if self
                .sleeping_players
                .values()
                .any(|sleeping| sleeping.site == site.persistent_id)
            {
                return Ok(Vec::new());
            }
            let Some(player_entry) = self.players.get(player_id) else {
                return Err(unknown_player_error(player_id));
            };
            if !self.player_is_sleep_eligible(player_id, player_entry)
                || !is_sleep_window(self.day_time)
            {
                return Ok(Vec::new());
            }
            self.sleeping_players.insert(
                player_id,
                PlayerSleepState {
                    site: site.persistent_id,
                    dimension: self.active_dimension.key.clone(),
                    site_position: site.position,
                    player_position,
                    admitted_simulation_tick: self.simulation_tick,
                },
            );
            return Ok(vec![self.sleep_state_update_after_target_change(player_id)]);
        }
        if self
            .inventory_for_target(target)?
            .selected_item_stack()
            .is_some_and(|stack| stack.kind == ItemKind::Carrot)
            && self
                .active_dimension
                .entities
                .state(command.target)
                .is_some_and(|rabbit| {
                    rabbit.kind == EntityKind::Rabbit
                        && player_position.distance_to_sqr(rabbit.position)
                            < ENTITY_INTERACTION_REACH_SQR
                })
            && let Some(updated) = self.active_dimension.entities.feed_rabbit(command.target)
        {
            let consumed = self
                .inventory_mut_for_target(target)?
                .consume_selected_item(ItemKind::Carrot);
            debug_assert!(
                consumed,
                "validated carrot disappeared before rabbit feeding"
            );
            self.mark_entity_updates_dirty(&[updated]);
            self.reconcile_entity_subjects(std::iter::once(updated), true);
            return Ok(vec![ServerUpdate::PlayerInventory {
                hotbar: self.inventory_for_target(target)?.hotbar_item_stacks(),
            }]);
        }
        let Some((targeted, hit_fraction)) =
            self.active_dimension.entities.targeted_bee_colony(eye, to)
        else {
            return Ok(Vec::new());
        };
        if targeted.id != command.target
            || !deer_attack_line_of_sight(eye, to, hit_fraction, |pos| {
                self.scheduler.block_at_world(pos)
            })
        {
            return Ok(Vec::new());
        }
        let Some(updates) = self
            .active_dimension
            .entities
            .harvest_beeswax(command.target)
        else {
            return Ok(Vec::new());
        };
        self.mark_entity_updates_dirty(&updates);
        self.reconcile_entity_subjects(updates, true);
        self.observe_bee(
            player_id,
            mclone_protocol::BeeObservationKind::CollectedBeeswax,
        );
        self.drain_chunk_updates_for_target(target)
    }

    fn handle_cancel_sleep_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        Ok(self
            .cancel_sleep_for_player(target.player_id())
            .into_iter()
            .collect())
    }

    fn handle_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if command.hand == InteractionHand::MainHand {
            let clicked = self.scheduler.block_at_world(command.hit.block_pos);
            if let Some(next) = clicked.and_then(|block| {
                let facing = horizontal_direction_from_y_rot(
                    self.player_for_target(target)
                        .expect("validated interaction target has a player")
                        .y_rot_degrees(),
                );
                toggled_oak_fence_gate_state(block, facing)
            }) {
                let player_position = self.player_for_target(target)?.position();
                let context = ServerInteractionContext::debug_creative_in(
                    player_position,
                    self.active_dimension.definition.topology,
                );
                if context.may_use_item_on(command.hit)
                    && self.set_block_from_simulation(command.hit.block_pos, next)
                {
                    return self.drain_pending_block_delta_updates_for_target(target);
                }
            }
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::WoodenHoe)
        {
            return self.handle_farming_use_item_on_for_target(
                target,
                command,
                ItemKind::WoodenHoe,
            );
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::Carrot)
        {
            return self.handle_farming_use_item_on_for_target(target, command, ItemKind::Carrot);
        }
        if command.hand == InteractionHand::MainHand {
            if let Some(kind @ (ItemKind::OakFence | ItemKind::OakFenceGate)) = self
                .inventory_for_target(target)?
                .selected_item_stack()
                .map(|stack| stack.kind)
            {
                return self.handle_garden_block_use_item_on_for_target(target, command, kind);
            }
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::WheatSeeds)
        {
            return self.handle_farming_use_item_on_for_target(
                target,
                command,
                ItemKind::WheatSeeds,
            );
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::SleepingMat)
        {
            return self.handle_sleeping_mat_use_item_on_for_target(target, command);
        }
        if command.hand == InteractionHand::MainHand
            && command.hit.direction == mclone_core::Direction::Up
        {
            let feet_block = command.hit.block_pos.relative(mclone_core::Direction::Up);
            let position = Vec3d::new(
                f64::from(feet_block.x) + 0.5,
                f64::from(feet_block.y),
                f64::from(feet_block.z) + 0.5,
            );
            if let Some(mat) = self.active_dimension.entities.sleeping_mat_at(position) {
                return self.handle_interact_entity_for_target(
                    target,
                    InteractEntityCommand {
                        target: mat.id,
                        hand: InteractionHand::MainHand,
                    },
                );
            }
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::BeeHotel)
        {
            return self.handle_bee_hotel_use_item_on_for_target(target, command);
        }
        if command.hand == InteractionHand::MainHand
            && self
                .inventory_for_target(target)?
                .selected_item_stack()
                .is_some_and(|stack| stack.kind == ItemKind::MallardEgg)
        {
            return self.handle_mallard_nest_use_item_on_for_target(target, command);
        }
        if let Some(DebugHotbarItem::SpawnActor(kind)) =
            self.inventory_for_target(target)?.selected_debug_item()
        {
            return self.handle_debug_actor_use_item_on_for_target(target, command, kind);
        }
        let placed = if self.world_behavior_profile.allows_player_place() {
            if let Some((target, block_state)) =
                self.held_item_place_target_for_target(target, command)?
            {
                self.set_block_debug(target, block_state)
            } else {
                false
            }
        } else {
            self.ensure_target_exists(target)?;
            false
        };
        let mut updates = self.drain_pending_block_delta_updates_for_target(target)?;
        if placed {
            updates.push(
                self.increment_player_statistic(
                    target,
                    StatisticKey::successful_block_placement(),
                )?,
            );
        }
        Ok(updates)
    }

    fn handle_farming_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
        kind: ItemKind,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_place() {
            return Ok(Vec::new());
        }
        let player_position = self.player_for_target(target)?.position();
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let action = match kind {
            ItemKind::WoodenHoe => plan_till(command.hit.block_pos, command.hit.direction, |pos| {
                self.scheduler.block_at_world(pos)
            }),
            ItemKind::WheatSeeds | ItemKind::Carrot => {
                let crop = if kind == ItemKind::WheatSeeds {
                    CropKind::Wheat
                } else {
                    CropKind::Carrots
                };
                plan_plant(command.hit.block_pos, command.hit.direction, crop, |pos| {
                    self.scheduler.block_at_world(pos)
                })
            }
            _ => None,
        };
        let Some(action) = action else {
            return Ok(Vec::new());
        };
        let (pos, state) = match action {
            FarmingBlockAction::Till { pos, state } | FarmingBlockAction::Plant { pos, state } => {
                (pos, state)
            }
        };
        if !context.may_place_at(pos) || !self.set_block_from_simulation(pos, state) {
            return Ok(Vec::new());
        }
        if matches!(kind, ItemKind::WheatSeeds | ItemKind::Carrot) {
            let consumed = self
                .inventory_mut_for_target(target)?
                .consume_selected_item(kind);
            debug_assert!(consumed, "validated crop item disappeared before planting");
        }
        let mut updates = self.drain_pending_block_delta_updates_for_target(target)?;
        if matches!(kind, ItemKind::WheatSeeds | ItemKind::Carrot) {
            updates.push(ServerUpdate::PlayerInventory {
                hotbar: self.inventory_for_target(target)?.hotbar_item_stacks(),
            });
        }
        Ok(updates)
    }

    fn handle_garden_block_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
        kind: ItemKind,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_place() {
            return Ok(Vec::new());
        }
        let player = self.player_for_target(target)?;
        let player_position = player.position();
        let player_facing = horizontal_direction_from_y_rot(player.y_rot_degrees());
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let base = match kind {
            ItemKind::OakFence => mclone_worldgen::block::OAK_FENCE,
            ItemKind::OakFenceGate => mclone_worldgen::block::OAK_FENCE_GATE,
            _ => return Ok(Vec::new()),
        };
        let Some(clicked_block) = self.scheduler.block_at_world(command.hit.block_pos) else {
            return Ok(Vec::new());
        };
        let Some(placement) = DebugBlockItem::new(base).and_then(|item| {
            item.use_on(command.hit, clicked_block, |pos| {
                self.scheduler.block_at_world(pos)
            })
        }) else {
            return Ok(Vec::new());
        };
        if !context.may_place_at(placement.pos) {
            return Ok(Vec::new());
        }
        let state = match kind {
            ItemKind::OakFence => {
                placed_oak_fence_state(placement.pos, |pos| self.scheduler.block_at_world(pos))
            }
            ItemKind::OakFenceGate => placed_oak_fence_gate_state(player_facing),
            _ => unreachable!(),
        };
        if !self.set_block_from_simulation(placement.pos, state) {
            return Ok(Vec::new());
        }
        let consumed = self
            .inventory_mut_for_target(target)?
            .consume_selected_item(kind);
        debug_assert!(consumed, "validated garden block item disappeared");
        let mut updates = self.drain_pending_block_delta_updates_for_target(target)?;
        updates.push(ServerUpdate::PlayerInventory {
            hotbar: self.inventory_for_target(target)?.hotbar_item_stacks(),
        });
        updates.push(
            self.increment_player_statistic(target, StatisticKey::successful_block_placement())?,
        );
        Ok(updates)
    }

    fn harvest_crop_for_target(
        &mut self,
        _target: CommandTarget,
        pos: BlockPos,
        block: RawBlockId,
    ) {
        let seed = self.seed
            ^ self.simulation_tick as i64
            ^ i64::from(pos.x).wrapping_mul(341_873_128_712)
            ^ i64::from(pos.y).wrapping_mul(31_337)
            ^ i64::from(pos.z).wrapping_mul(132_897_987_541);
        let Some(harvest) = crop_harvest(block, &mut SimpleRandomSource::new(seed)) else {
            return;
        };
        if !self.set_block_from_simulation(pos, AIR) {
            return;
        }
        let mut drop_random = SimpleRandomSource::new(seed ^ 0x6a09_e667_f3bc_c909_u64 as i64);
        self.spawn_block_item_drops(pos, harvest_stacks(harvest), &mut drop_random);
    }

    /// Spawn ordinary block loot through the shared item-entity lifecycle.
    ///
    /// This follows Java 1.17.1 `Block.popResource`: each stack begins within
    /// the broken block, receives the item entity's default motion and pickup
    /// delay, and is immediately available to normal tracking and persistence.
    fn spawn_block_item_drops(
        &mut self,
        pos: BlockPos,
        stacks: impl IntoIterator<Item = ItemStackSnapshot>,
        random: &mut SimpleRandomSource,
    ) {
        let mut drops = Vec::new();
        for stack in stacks {
            let position = Vec3d::new(
                f64::from(pos.x) + 0.25 + random.next_double() * 0.5,
                f64::from(pos.y) + 0.125 + random.next_double() * 0.5,
                f64::from(pos.z) + 0.25 + random.next_double() * 0.5,
            );
            drops.push(self.active_dimension.entities.insert_item_entity(
                stack,
                position,
                random.next_float() * 360.0,
            ));
        }
        self.mark_entity_updates_dirty(&drops);
        self.reconcile_entity_subjects(drops, true);
    }

    fn handle_mallard_nest_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_place() {
            return Ok(Vec::new());
        }
        let (player_position, y_rot_degrees) = {
            let player = self.player_for_target(target)?;
            (player.position(), player.y_rot_degrees())
        };
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let feet_block = command.hit.block_pos.relative(command.hit.direction);
        if !context.may_place_at(feet_block) {
            return Ok(Vec::new());
        }
        let position = Vec3d::new(
            f64::from(feet_block.x) + 0.5,
            f64::from(feet_block.y),
            f64::from(feet_block.z) + 0.5,
        );
        let scheduler = &self.active_dimension.scheduler;
        let Some(nest) =
            self.active_dimension
                .entities
                .place_mallard_nest(position, y_rot_degrees, |pos| {
                    scheduler
                        .block_at_world(pos)
                        .map(|block| BlockStateId(u32::from(block)))
                })
        else {
            return Ok(Vec::new());
        };
        let consumed = self
            .inventory_mut_for_target(target)?
            .consume_selected_item(ItemKind::MallardEgg);
        debug_assert!(
            consumed,
            "validated mallard egg disappeared before placement"
        );
        self.reconcile_entity_subjects(std::iter::once(nest), true);
        self.mark_entity_updates_dirty(&[nest]);
        let hotbar = self.inventory_for_target(target)?.hotbar_item_stacks();
        let mut updates = self.drain_chunk_updates_for_target(target)?;
        updates.push(ServerUpdate::PlayerInventory { hotbar });
        Ok(updates)
    }

    fn handle_bee_hotel_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_place() {
            return Ok(Vec::new());
        }
        let (player_position, y_rot_degrees) = {
            let player = self.player_for_target(target)?;
            (player.position(), player.y_rot_degrees())
        };
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let feet_block = command.hit.block_pos.relative(command.hit.direction);
        if !context.may_place_at(feet_block) {
            return Ok(Vec::new());
        }
        let raw_block = |pos| self.scheduler.block_at_world(pos);
        let Ok(habitat) =
            crate::entity::spawning::habitat::sample_flowering_habitat(feet_block, &mut |pos| {
                raw_block(pos).map(generated_block_state_id)
            })
        else {
            return Ok(Vec::new());
        };
        if !habitat.suitable() {
            return Ok(Vec::new());
        }
        let position = Vec3d::new(
            f64::from(feet_block.x) + 0.5,
            f64::from(feet_block.y),
            f64::from(feet_block.z) + 0.5,
        );
        let scheduler = &self.active_dimension.scheduler;
        let Some(hotel) =
            self.active_dimension
                .entities
                .place_empty_bee_hotel(position, y_rot_degrees, |pos| {
                    scheduler
                        .block_at_world(pos)
                        .map(|block| BlockStateId(u32::from(block)))
                })
        else {
            return Ok(Vec::new());
        };
        let consumed = self
            .inventory_mut_for_target(target)?
            .consume_selected_item(ItemKind::BeeHotel);
        debug_assert!(consumed, "validated bee hotel disappeared before placement");
        self.reconcile_entity_subjects(std::iter::once(hotel), true);
        self.mark_entity_updates_dirty(&[hotel]);
        let hotbar = self.inventory_for_target(target)?.hotbar_item_stacks();
        let mut updates = self.drain_chunk_updates_for_target(target)?;
        updates.push(ServerUpdate::PlayerInventory { hotbar });
        Ok(updates)
    }

    fn handle_sleeping_mat_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if !self.world_behavior_profile.allows_player_place()
            || command.hit.direction != mclone_core::Direction::Up
        {
            return Ok(Vec::new());
        }
        let (player_position, y_rot_degrees) = {
            let player = self.player_for_target(target)?;
            (player.position(), player.y_rot_degrees())
        };
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let feet_block = command.hit.block_pos.relative(mclone_core::Direction::Up);
        if !context.may_place_at(feet_block) {
            return Ok(Vec::new());
        }
        let position = Vec3d::new(
            f64::from(feet_block.x) + 0.5,
            f64::from(feet_block.y),
            f64::from(feet_block.z) + 0.5,
        );
        let scheduler = &self.active_dimension.scheduler;
        let Some(mat) = self.active_dimension.entities.place_sleeping_mat(
            position,
            snap_sleeping_mat_yaw(y_rot_degrees),
            |pos| {
                scheduler
                    .block_at_world(pos)
                    .map(|block| BlockStateId(u32::from(block)))
            },
        ) else {
            return Ok(Vec::new());
        };
        let consumed = self
            .inventory_mut_for_target(target)?
            .consume_selected_item(ItemKind::SleepingMat);
        debug_assert!(
            consumed,
            "validated sleeping mat disappeared before placement"
        );
        self.reconcile_entity_subjects(std::iter::once(mat), true);
        self.mark_entity_updates_dirty(&[mat]);
        let hotbar = self.inventory_for_target(target)?.hotbar_item_stacks();
        let mut updates = self.drain_chunk_updates_for_target(target)?;
        updates.push(ServerUpdate::PlayerInventory { hotbar });
        Ok(updates)
    }

    fn handle_debug_actor_use_item_on_for_target(
        &mut self,
        target: CommandTarget,
        command: UseItemOnCommand,
        actor_kind: DebugActorKind,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        if command.hand != InteractionHand::MainHand
            || !self.world_behavior_profile.allows_player_place()
            || !self.debug_actions_allowed_for_target(target)?
        {
            return Ok(Vec::new());
        }
        let (player_position, y_rot_degrees) = {
            let player = self.player_for_target(target)?;
            (player.position(), player.y_rot_degrees())
        };
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(Vec::new());
        }
        let feet_block = command.hit.block_pos.relative(command.hit.direction);
        if !context.may_place_at(feet_block) {
            return Ok(Vec::new());
        }
        let kind = match actor_kind {
            DebugActorKind::Chicken => EntityKind::Chicken,
            DebugActorKind::Mannequin => EntityKind::Mannequin,
        };
        if check_debug_actor_placement(kind, feet_block, |pos| self.scheduler.block_at_world(pos))
            .is_err()
        {
            return Ok(Vec::new());
        }
        let position = Vec3d::new(
            f64::from(feet_block.x) + 0.5,
            f64::from(feet_block.y),
            f64::from(feet_block.z) + 0.5,
        );
        let state = self
            .entities
            .spawn_persistent_passive_mob(kind, position, y_rot_degrees);
        self.reconcile_entity_subjects(std::iter::once(state), true);
        self.drain_chunk_updates_for_target(target)
    }

    fn handle_shoot_debug_physics_cube_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        #[cfg(not(feature = "physics-engine"))]
        {
            self.ensure_target_exists(target)?;
            Ok(Vec::new())
        }
        #[cfg(feature = "physics-engine")]
        {
            let (position, y_rot_degrees, x_rot_degrees) = {
                let player = self.player_for_target(target)?;
                (
                    player.position(),
                    player.y_rot_degrees(),
                    player.x_rot_degrees(),
                )
            };
            let launch = debug_physics_cube_launch(position, y_rot_degrees, x_rot_degrees);
            if self.physics.spawn_debug_cube(
                &self.scheduler,
                launch.position,
                launch.velocity,
                Some(position),
            ) {
                self.debug_physics_player_target = Some(target);
                let physics = self.physics.diagnostics();
                if let Some(entity_spawn) =
                    self.spawn_debug_physics_cube_entity(self.simulation_tick, physics)
                {
                    let subjects = entity_spawn
                        .removed
                        .into_iter()
                        .chain(std::iter::once(entity_spawn.current));
                    self.reconcile_entity_subjects(subjects, true);
                    return self.drain_chunk_updates_for_target(target);
                }
            }
            Ok(Vec::new())
        }
    }

    fn held_item_place_target_for_target(
        &self,
        target: CommandTarget,
        command: UseItemOnCommand,
    ) -> ChunkStoreResult<Option<(BlockPos, BlockStateId)>> {
        if command.hand != InteractionHand::MainHand {
            return Ok(None);
        }
        let block_state = match self.inventory_for_target(target)?.selected_block_state() {
            Some(block_state) => block_state,
            None => return Ok(None),
        };
        let Some(block_id) = raw_block_id_from_block_state(block_state) else {
            return Ok(None);
        };
        let player_position = self.player_for_target(target)?.position();
        let context = ServerInteractionContext::debug_creative_in(
            player_position,
            self.active_dimension.definition.topology,
        );
        if !context.may_use_item_on(command.hit) {
            return Ok(None);
        }
        let Some(block_item) = DebugBlockItem::new(block_id) else {
            return Ok(None);
        };
        let Some(clicked_block) = self.scheduler.block_at_world(command.hit.block_pos) else {
            return Ok(None);
        };
        let Some(placement) = block_item.use_on(command.hit, clicked_block, |pos| {
            self.scheduler.block_at_world(pos)
        }) else {
            return Ok(None);
        };
        Ok(context
            .may_place_at(placement.pos)
            .then_some((placement.pos, generated_block_state_id(placement.block))))
    }

    fn set_block_debug(&mut self, pos: BlockPos, block_state: BlockStateId) -> bool {
        let Some(block_id) = raw_block_id_from_block_state(block_state) else {
            return false;
        };
        self.set_block_from_simulation(pos, block_id)
    }

    fn set_block_from_simulation(&mut self, pos: BlockPos, block_id: RawBlockId) -> bool {
        let changed = self.set_block_from_simulation_once(pos, block_id);
        if changed {
            let updates =
                connected_fence_updates(pos, |sample| self.scheduler.block_at_world(sample));
            for (neighbor, state) in updates {
                self.set_block_from_simulation_once(neighbor, state);
            }
        }
        changed
    }

    fn set_block_from_simulation_once(&mut self, pos: BlockPos, block_id: RawBlockId) -> bool {
        let Some(pos) = self
            .active_dimension
            .definition
            .topology
            .canonicalize_block(pos)
        else {
            return false;
        };
        let before = self.scheduler.block_at_world(pos);
        let changed = self.scheduler.set_block_at_world(pos, block_id);
        if changed {
            self.entities.on_block_changed(pos);
            if let Some(before) = before {
                self.scheduler
                    .refresh_runtime_lighting_after_block_change(pos, before, block_id);
            }
            for request in self
                .scheduler
                .fluid_tick_requests_after_block_change(pos, block_id)
            {
                self.schedule_fluid_tick(request.pos, request.fluid, request.delay);
            }
            for request in block_tick_requests_after_block_change(pos, block_id) {
                let Some(request_pos) = self
                    .active_dimension
                    .definition
                    .topology
                    .canonicalize_block(request.pos)
                else {
                    continue;
                };
                let target = self
                    .scheduler
                    .block_at_world(request_pos)
                    .map(block_name)
                    .unwrap_or("minecraft:air");
                let simulation_tick = self.simulation_tick;
                self.block_ticks
                    .schedule_tick(request_pos, target, request.delay, simulation_tick);
            }
            let above = pos.offset(0, 1, 0);
            if farmland_moisture(block_id).is_none()
                && self
                    .scheduler
                    .block_at_world(above)
                    .and_then(crop_state)
                    .is_some()
            {
                self.set_block_from_simulation(above, AIR);
            }
            let below = pos.below();
            if material_blocks_motion(block_id)
                && self
                    .scheduler
                    .block_at_world(below)
                    .and_then(farmland_moisture)
                    .is_some()
            {
                self.set_block_from_simulation(below, mclone_worldgen::block::DIRT);
            }
        }
        changed
    }

    fn tick_random_farming_blocks(&mut self, game_time: u64, block_ticking_chunks: &[ChunkPos]) {
        let candidates = random_farming_tick_candidates(self.seed, game_time, block_ticking_chunks);
        for pos in candidates {
            let seed = self.seed
                ^ game_time as i64
                ^ i64::from(pos.x).wrapping_mul(341_873_128_712)
                ^ i64::from(pos.y).wrapping_mul(31_337)
                ^ i64::from(pos.z).wrapping_mul(132_897_987_541);
            let mut random = SimpleRandomSource::new(seed);
            let plan = random_farming_tick(
                pos,
                &mut random,
                |sample| self.scheduler.block_at_world(sample),
                self.scheduler.raw_brightness_at_world(pos, 0),
            );
            if let Some(plan) = plan {
                self.set_block_from_simulation(plan.pos, plan.next_state);
            }
        }
    }

    fn tick_scheduled_blocks(
        &mut self,
        game_time: u64,
        block_ticking_chunks: &[ChunkPos],
    ) -> BlockTickPhaseReport {
        let due = self.block_ticks.drain_due(game_time, block_ticking_chunks);
        let mut executed_ticks = 0;
        let mut mutated_blocks = 0;
        for pos in due.positions {
            executed_ticks += 1;
            let Some(plan) = basic_falling_block_move(&self.scheduler, pos) else {
                continue;
            };
            if !self.set_block_from_simulation(plan.from, AIR) {
                continue;
            }
            mutated_blocks += 1;
            if self.set_block_from_simulation(plan.to, plan.block) {
                mutated_blocks += 1;
            }
        }

        BlockTickPhaseReport {
            executed_ticks,
            due_ticks: executed_ticks.saturating_add(due.deferred_due_ticks),
            deferred_due_ticks: due.deferred_due_ticks,
            mutated_blocks,
            scheduled_ticks: self.block_ticks.size(),
        }
    }

    fn drain_pending_block_delta_updates_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let events = self.scheduler.drain_pending_block_delta_events();
        self.apply_scheduler_events_for_target(target, events)
    }

    fn apply_scheduler_events_for_target(
        &mut self,
        target: CommandTarget,
        events: Vec<ChunkSchedulerEvent>,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.ensure_target_exists(target)?;
        self.route_scheduler_events(events)?;
        self.reconcile_remote_players_for_target_observer(target);
        let initial_spawn_update = self.initial_spawn_update_for_target(target)?;
        self.reconcile_entities_for_target_observer(target);
        if let Some(update) = initial_spawn_update {
            self.chunk_tracking
                .queue_player_position_before_chunk_updates(target.player_id(), update);
        }
        self.drain_chunk_updates_for_target(target)
    }

    fn route_scheduler_events(&mut self, events: Vec<ChunkSchedulerEvent>) -> ChunkStoreResult<()> {
        for event in events {
            match event {
                ChunkSchedulerEvent::SnapshotReady(snapshot) => {
                    if !self.scheduler.entity_chunks_supported()
                        && self.intro_homestead_has_residents_in_chunk(snapshot.pos)?
                        && self
                            .intro_homestead_resident_chunks_seen
                            .insert(snapshot.pos)
                    {
                        self.pending_intro_homestead_resident_chunks
                            .insert(snapshot.pos);
                    }
                    if !self.scheduler.entity_chunks_supported()
                        && self.initial_wildlife_population_enabled()
                        && self
                            .active_dimension
                            .initial_wildlife_chunks_seen
                            .insert(snapshot.pos)
                    {
                        self.active_dimension
                            .pending_initial_wildlife_chunks
                            .insert(snapshot.pos);
                    }
                    self.chunk_tracking
                        .queue_snapshot_for_tracking_sources(snapshot);
                }
                ChunkSchedulerEvent::Unloaded { pos } => {
                    self.loading_progress.clear_chunk(pos);
                    self.chunk_tracking.queue_unload_for_tracking_sources(pos);
                }
                ChunkSchedulerEvent::HolderUnloaded { pos } => {
                    self.block_ticks.remove_chunk_ticks(pos);
                    self.liquid_ticks.remove_chunk_ticks(pos);
                    let removed = if self.scheduler.entity_chunks_supported() {
                        self.entities.remove_entities_in_chunk(pos)
                    } else {
                        self.entities.discard_volatile_entities_in_chunk(pos)
                    };
                    self.dirty_entity_chunks.remove(&pos);
                    self.reconcile_entity_subjects(removed, true);
                }
                ChunkSchedulerEvent::EntityChunkLoaded { pos, record } => {
                    self.dirty_entity_chunks.remove(&pos);
                    let entity_record_missing = record.is_none();
                    let realizes_homestead_residents =
                        self.intro_homestead_has_residents_in_chunk(pos)?;
                    if realizes_homestead_residents {
                        self.intro_homestead_resident_chunks_seen.insert(pos);
                        if record.is_none() {
                            self.pending_intro_homestead_resident_chunks.insert(pos);
                        }
                    }
                    if self.initial_wildlife_population_enabled() {
                        self.active_dimension
                            .initial_wildlife_chunks_seen
                            .insert(pos);
                        if entity_record_missing {
                            self.active_dimension
                                .pending_initial_wildlife_chunks
                                .insert(pos);
                        }
                    }
                    if let Some(record) = record {
                        let loaded = self.entities.hydrate_entity_chunk_record(&record)?;
                        let removed = self.entities.adopt_hydrated_debug_passive_showcase(&loaded);
                        self.reconcile_entity_subjects(removed, true);
                        self.reconcile_entity_subjects(loaded, true);
                    }
                }
                ChunkSchedulerEvent::PlayerLoaded { player, record } => {
                    self.apply_loaded_player_record(&player, record)?;
                }
                ChunkSchedulerEvent::SectionBlockUpdates {
                    pos,
                    section_y,
                    updates,
                } => {
                    self.chunk_tracking
                        .queue_section_updates_for_tracking_sources(pos, section_y, updates);
                }
                ChunkSchedulerEvent::FluidTickScheduled { pos, fluid, delay } => {
                    let simulation_tick = self.simulation_tick;
                    self.liquid_ticks
                        .schedule_tick(pos, fluid, delay, simulation_tick);
                }
                ChunkSchedulerEvent::BlockTickScheduled { pos, target, delay } => {
                    let simulation_tick = self.simulation_tick;
                    self.block_ticks
                        .schedule_tick(pos, target, delay, simulation_tick);
                }
                ChunkSchedulerEvent::StatusChanged { pos, status, step } => {
                    self.loading_progress
                        .record_status_change(pos, status, step);
                }
            }
        }
        let residents = self.realize_pending_intro_homestead_residents()?;
        self.reconcile_entity_subjects(residents, true);
        let wildlife = self.realize_pending_initial_wildlife()?;
        self.reconcile_entity_subjects(wildlife, true);
        Ok(())
    }

    fn initial_wildlife_population_enabled(&self) -> bool {
        self.natural_spawning_enabled
            && self.active_dimension.key == DimensionKey::overworld()
            && self.active_dimension.definition.wildlife_population_policy
                == crate::WildlifePopulationPolicy::HabitatDrivenV1
    }

    fn realize_pending_initial_wildlife(&mut self) -> ChunkStoreResult<Vec<ServerEntityState>> {
        let ready_chunks = self
            .active_dimension
            .pending_initial_wildlife_chunks
            .iter()
            .copied()
            .filter(|pos| self.scheduler.client_visible_snapshot(*pos).is_some())
            .collect::<Vec<_>>();
        if ready_chunks.is_empty() {
            return Ok(Vec::new());
        }
        let topology = self.active_dimension.definition.topology;
        let source = wildlife_habitat_source(self.scheduler.world_generation_profile());
        let planner = WildlifePopulationPlanner::for_habitat(
            self.active_dimension.definition.seed,
            topology,
            source,
        )
        .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?;
        let persistent = self.scheduler.entity_chunks_supported();
        let simulation_tick = self.simulation_tick;
        let calendar = self
            .season_calendar_policy
            .sample(self.day_time)
            .expect("validated realm calendar policy must remain sampleable");
        let seasonal_resource_opportunities =
            crate::wildlife_resources::SeasonalWildlifeOpportunityCache::new(
                self.active_dimension.seasonal_resource_sampler.clone(),
                calendar,
            );
        let player_positions = self.natural_spawn_player_positions();
        let mut realized = Vec::new();
        let mut cell_plans = BTreeMap::<WildlifePopulationCell, Option<WildlifeCellPlan>>::new();
        for pos in ready_chunks {
            let cell = WildlifePopulationCell::from_chunk(pos);
            let plan = if let Some(plan) = cell_plans.get(&cell) {
                *plan
            } else {
                let plan = if source == WildlifeHabitatSource::PublishedBlocks {
                    let required =
                        crate::wildlife_habitat::required_snapshot_chunks(&planner, cell, topology)
                            .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?;
                    let snapshots = required
                        .into_iter()
                        .map(|required_pos| {
                            self.scheduler
                                .published_snapshot(required_pos)
                                .map(|snapshot| (required_pos, snapshot))
                        })
                        .collect::<Option<BTreeMap<_, _>>>();
                    snapshots
                        .as_ref()
                        .map(|snapshots| {
                            crate::wildlife_habitat::plan_from_published_snapshots(
                                &planner, cell, topology, snapshots,
                            )
                        })
                        .transpose()
                        .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?
                        .flatten()
                } else {
                    Some(
                        planner
                            .plan_cell(cell)
                            .map_err(|error| ChunkStoreError::InvalidData(error.to_string()))?,
                    )
                };
                let counters = &mut self.active_dimension.wildlife_founder_counters;
                counters.plan_attempts = counters.plan_attempts.saturating_add(1);
                match plan {
                    None => {
                        counters.evidence_deferrals = counters.evidence_deferrals.saturating_add(1);
                    }
                    Some(plan) if plan.encounter.is_none() && plan.desired_density == 0 => {
                        counters.unsuitable_plans = counters.unsuitable_plans.saturating_add(1);
                    }
                    Some(plan) if plan.encounter.is_none() => {
                        counters.empty_rolls = counters.empty_rolls.saturating_add(1);
                    }
                    Some(_) => {}
                }
                cell_plans.insert(cell, plan);
                plan
            };
            let Some(plan) = plan else {
                continue;
            };
            let planned_encounter = plan.encounter_for_chunk(pos);
            if planned_encounter.is_some_and(|encounter| {
                encounter.species == McloneWildlifeSpecies::Squirrel
                    && (-1..=1).any(|dx| {
                        (-1..=1).any(|dz| {
                            self.scheduler
                                .published_snapshot(ChunkPos::new(
                                    pos.x.saturating_add(dx),
                                    pos.z.saturating_add(dz),
                                ))
                                .is_none()
                        })
                    })
            }) {
                continue;
            }
            let realized_before = realized.len();
            if let Some(encounter) = plan.encounter_for_chunk(pos)
                && let Some(placement) = if encounter.species == McloneWildlifeSpecies::Squirrel {
                    let recently_disturbed = player_positions.iter().any(|player| {
                        let dx = player.x - f64::from(encounter.anchor_x);
                        let dz = player.z - f64::from(encounter.anchor_z);
                        dx * dx + dz * dz < 12.0 * 12.0
                    });
                    let runtime = &mut self.active_dimension;
                    let scheduler = &runtime.scheduler;
                    plan_initial_squirrel_placement(
                        encounter,
                        plan.suitability.squirrel,
                        plan.selected_habitat.forest_cover,
                        recently_disturbed,
                        |feet| {
                            let position =
                                crate::wildlife_resources::WildlifeForageCellPos::from_block(feet);
                            let opportunity = seasonal_resource_opportunities.opportunity(
                                position,
                                crate::wildlife_resources::WildlifeResourceKind::SeedsAndSoftMast,
                            );
                            runtime
                                .wildlife_resources
                                .has_accessible_resource_at_with_opportunity(
                                crate::wildlife_resources::WildlifeForageConsumer::Squirrel,
                                crate::wildlife_resources::WildlifeResourceKind::SeedsAndSoftMast,
                                feet,
                                simulation_tick,
                                opportunity,
                                &|block| {
                                    scheduler
                                        .block_at_world(block)
                                        .map(|raw| BlockStateId(u32::from(raw)))
                                },
                            )
                        },
                        |block| scheduler.block_at_world(block),
                    )
                    .map(|(placement, _)| placement)
                } else {
                    plan_initial_wildlife_placement(encounter, |block| {
                        self.scheduler.block_at_world(block)
                    })
                }
            {
                let y_rot_degrees =
                    initial_wildlife_y_rot_degrees(encounter.anchor_x, encounter.anchor_z, 0);
                match placement {
                    InitialWildlifePlacement::Group { kind, positions } => {
                        realized.extend(positions.into_iter().enumerate().map(
                            |(index, position)| {
                                let y_rot_degrees = initial_wildlife_y_rot_degrees(
                                    encounter.anchor_x,
                                    encounter.anchor_z,
                                    index,
                                );
                                if persistent {
                                    self.active_dimension.entities.spawn_persistent_passive_mob(
                                        kind,
                                        position,
                                        y_rot_degrees,
                                    )
                                } else {
                                    self.active_dimension.entities.spawn_volatile_passive_mob(
                                        kind,
                                        position,
                                        y_rot_degrees,
                                    )
                                }
                            },
                        ));
                    }
                    InitialWildlifePlacement::BeeColony {
                        position,
                        bee_positions,
                    } => {
                        let spawned = if persistent {
                            self.active_dimension.entities.spawn_persistent_bee_colony(
                                EntityKind::BeeNest,
                                position,
                                y_rot_degrees,
                                &bee_positions,
                            )
                        } else {
                            self.active_dimension.entities.spawn_volatile_bee_colony(
                                EntityKind::BeeNest,
                                position,
                                y_rot_degrees,
                                &bee_positions,
                            )
                        };
                        realized.extend(spawned.unwrap_or_default());
                    }
                }
            }
            if planned_encounter.is_some() {
                let realized_count = realized.len().saturating_sub(realized_before);
                let counters = &mut self.active_dimension.wildlife_founder_counters;
                if realized_count == 0 {
                    counters.exact_rejections = counters.exact_rejections.saturating_add(1);
                } else {
                    counters.groups_realized = counters.groups_realized.saturating_add(1);
                    counters.entities_realized = counters
                        .entities_realized
                        .saturating_add(realized_count as u64);
                }
            }
            if persistent {
                self.active_dimension.dirty_entity_chunks.insert(pos);
            }
            self.active_dimension
                .pending_initial_wildlife_chunks
                .remove(&pos);
        }
        Ok(realized)
    }

    fn intro_homestead_has_residents_in_chunk(&self, pos: ChunkPos) -> ChunkStoreResult<bool> {
        Ok(!self
            .intro_homestead_resident_spawns_for_chunk(pos)?
            .is_empty())
    }

    fn intro_homestead_resident_spawns_for_chunk(
        &self,
        pos: ChunkPos,
    ) -> ChunkStoreResult<Vec<IntroHomesteadResidentSpawn>> {
        if self.active_dimension.key != DimensionKey::overworld() {
            return Ok(Vec::new());
        }
        let Some(plan) = self.intro_homestead_plan.as_ref() else {
            return Ok(Vec::new());
        };
        let mut spawns = Vec::new();
        for marker in &plan.resident_markers {
            let kind = match marker.entity_kind.as_str() {
                "minecraft:cow" => EntityKind::Cow,
                "minecraft:chicken" => EntityKind::Chicken,
                other => {
                    return Err(ChunkStoreError::InvalidData(format!(
                        "intro homestead resident marker {} has unsupported entity kind {other}",
                        marker.marker_id
                    )));
                }
            };
            for index in 0..marker.count {
                let position = Vec3d::new(
                    f64::from(marker.pos[0]) + 0.5,
                    f64::from(marker.pos[1]),
                    f64::from(marker.pos[2] + i32::from(index)) + 0.5,
                );
                let position = self
                    .active_dimension
                    .definition
                    .topology
                    .canonicalize_position(position)
                    .ok_or_else(|| {
                        ChunkStoreError::InvalidData(format!(
                            "intro homestead resident marker {} lies outside the world topology",
                            marker.marker_id
                        ))
                    })?;
                if chunk_pos_for_player_position(position) != pos {
                    continue;
                }
                spawns.push(IntroHomesteadResidentSpawn {
                    persistent_id: homestead_marker_persistent_id(marker.persistent_id, index)?,
                    kind,
                    position,
                    y_rot_degrees: homestead_resident_y_rot_degrees(index),
                });
            }
        }
        Ok(spawns)
    }

    fn realize_pending_intro_homestead_residents(
        &mut self,
    ) -> ChunkStoreResult<Vec<ServerEntityState>> {
        let ready_chunks = self
            .pending_intro_homestead_resident_chunks
            .iter()
            .copied()
            .filter(|pos| self.scheduler.client_visible_snapshot(*pos).is_some())
            .collect::<Vec<_>>();
        let mut realized = Vec::new();
        for pos in ready_chunks {
            let spawns = self.intro_homestead_resident_spawns_for_chunk(pos)?;
            for spawn in spawns {
                let position = self
                    .find_safe_intro_homestead_resident_spawn(spawn.kind, spawn.position)
                    .ok_or_else(|| {
                        ChunkStoreError::InvalidData(format!(
                            "intro homestead resident {} has no safe placement near {:?}",
                            spawn.persistent_id,
                            BlockPos::containing(spawn.position)
                        ))
                    })?;
                if let Some(state) = self.entities.ensure_persistent_passive_mob(
                    spawn.persistent_id,
                    spawn.kind,
                    position,
                    spawn.y_rot_degrees,
                )? {
                    self.dirty_entity_chunks.insert(state.chunk_pos());
                    realized.push(state);
                }
            }
            self.pending_intro_homestead_resident_chunks.remove(&pos);
        }
        Ok(realized)
    }

    fn find_safe_intro_homestead_resident_spawn(
        &self,
        kind: EntityKind,
        preferred: Vec3d,
    ) -> Option<Vec3d> {
        const HORIZONTAL_RADIUS: i32 = 4;
        const VERTICAL_RADIUS: i32 = 4;
        let intended_chunk = chunk_pos_for_player_position(preferred);
        let base_x = preferred.x.floor() as i32;
        let base_y = preferred.y.floor() as i32;
        let base_z = preferred.z.floor() as i32;
        for radius in 0..=HORIZONTAL_RADIUS {
            for z_offset in -radius..=radius {
                for x_offset in -radius..=radius {
                    if x_offset.abs().max(z_offset.abs()) != radius {
                        continue;
                    }
                    for vertical_step in 0..=VERTICAL_RADIUS * 2 {
                        let y_offset = if vertical_step == 0 {
                            0
                        } else if vertical_step % 2 == 1 {
                            (vertical_step + 1) / 2
                        } else {
                            -(vertical_step / 2)
                        };
                        let feet =
                            BlockPos::new(base_x + x_offset, base_y + y_offset, base_z + z_offset);
                        if feet.chunk_pos() != intended_chunk {
                            continue;
                        }
                        if check_debug_actor_placement(kind, feet, |block| {
                            self.scheduler.block_at_world(block)
                        })
                        .is_ok()
                        {
                            return Some(Vec3d::new(
                                f64::from(feet.x) + 0.5,
                                f64::from(feet.y),
                                f64::from(feet.z) + 0.5,
                            ));
                        }
                    }
                }
            }
        }
        None
    }

    fn route_remote_player_updates(&mut self, routes: Vec<RoutedRemotePlayerUpdate>) {
        for route in routes {
            self.chunk_tracking
                .queue_update_for_source(route.recipient, route.update);
        }
    }

    fn route_entity_updates(&mut self, routes: Vec<RoutedEntityUpdate>) {
        for route in routes {
            self.chunk_tracking
                .queue_update_for_source(route.recipient, route.update);
        }
    }

    fn reconcile_remote_players_for_target_observer(&mut self, target: CommandTarget) {
        let player_id = target.player_id();
        if !self.players.contains(player_id) {
            return;
        }
        let observer = DimensionInterestSource::Player(player_id);
        let states = self.remote_player_states();
        let runtime = &mut self.active_dimension;
        let chunk_tracking = &runtime.chunk_tracking;
        let routes = runtime
            .remote_players
            .reconcile_observer(observer, &states, |source, pos| {
                chunk_tracking.source_tracks_chunk(source, pos)
            });
        self.route_remote_player_updates(routes);
    }

    fn reconcile_remote_players_for_observer(&mut self, observer_id: ObserverId) {
        let observer = DimensionInterestSource::Observer(observer_id);
        let states = self.remote_player_states();
        let runtime = &mut self.active_dimension;
        let chunk_tracking = &runtime.chunk_tracking;
        let routes = runtime
            .remote_players
            .reconcile_observer(observer, &states, |source, pos| {
                chunk_tracking.source_tracks_chunk(source, pos)
            });
        self.route_remote_player_updates(routes);
    }

    fn reconcile_remote_player_subject(
        &mut self,
        subject: ServerPlayerId,
        emit_existing_updates: bool,
    ) {
        if !self.players.contains(subject) {
            return;
        }
        let Some(state) = self.remote_player_state(subject) else {
            return;
        };
        let observers = self.chunk_tracking.interest_sources();
        let runtime = &mut self.active_dimension;
        let chunk_tracking = &runtime.chunk_tracking;
        let routes = runtime.remote_players.reconcile_subject(
            state,
            observers,
            |source, pos| chunk_tracking.source_tracks_chunk(source, pos),
            emit_existing_updates,
        );
        self.route_remote_player_updates(routes);
    }

    fn remote_player_states(&self) -> Vec<RemotePlayerState> {
        self.player_observers()
            .into_iter()
            .map(|player_id| {
                self.remote_player_state(player_id)
                    .expect("iterated player observer must have state")
            })
            .collect()
    }

    fn remote_player_state(&self, player_id: ServerPlayerId) -> Option<RemotePlayerState> {
        let player = self.players.get(player_id)?;
        if player.dimension != self.active_dimension.key {
            return None;
        }
        Some(RemotePlayerState {
            player_id,
            appearance: player.appearance,
            position: player.state.position(),
            y_rot_degrees: player.state.y_rot_degrees(),
            x_rot_degrees: player.state.x_rot_degrees(),
            on_ground: player.state.on_ground(),
            publishable: player.state.has_accepted_position() && !player.vitals.is_dead(),
            presentation_epoch: player.presentation_epoch,
            pose_sequence: player.remote_pose_sequence.max(1),
            sample_time_millis: player.remote_pose_sample_time_millis,
        })
    }

    fn reconcile_entities_for_target_observer(&mut self, target: CommandTarget) {
        let observer = DimensionInterestSource::Player(target.player_id());
        let runtime = &mut self.active_dimension;
        let states = runtime.entities.states();
        let chunk_tracking = &runtime.chunk_tracking;
        let routes =
            runtime
                .entity_tracking
                .reconcile_observer(observer, &states, |source, pos| {
                    chunk_tracking.source_tracks_chunk(source, pos)
                });
        self.route_entity_updates(routes);
    }

    fn reconcile_entities_for_observer(&mut self, observer_id: ObserverId) {
        let observer = DimensionInterestSource::Observer(observer_id);
        let runtime = &mut self.active_dimension;
        let states = runtime.entities.states();
        let chunk_tracking = &runtime.chunk_tracking;
        let routes =
            runtime
                .entity_tracking
                .reconcile_observer(observer, &states, |source, pos| {
                    chunk_tracking.source_tracks_chunk(source, pos)
                });
        self.route_entity_updates(routes);
    }

    fn reconcile_entity_subjects(
        &mut self,
        subjects: impl IntoIterator<Item = ServerEntityState>,
        emit_existing_updates: bool,
    ) {
        let observers = self.chunk_tracking.interest_sources();
        let runtime = &mut self.active_dimension;
        let chunk_tracking = &runtime.chunk_tracking;
        let mut routes = Vec::new();
        for subject in subjects {
            routes.extend(runtime.entity_tracking.reconcile_subject(
                subject,
                observers.iter().copied(),
                |source, pos| chunk_tracking.source_tracks_chunk(source, pos),
                emit_existing_updates,
            ));
        }
        self.route_entity_updates(routes);
    }

    fn route_mallard_ecology_cues(
        &mut self,
        entity_updates: &[ServerEntityState],
        calls: Vec<MallardCallCue>,
        tracks: Vec<MallardTrackCue>,
        hatches: Vec<Vec3d>,
    ) {
        for entity in entity_updates.iter().filter(|entity| entity.alive) {
            let observation = match entity.kind {
                EntityKind::Mallard => Some((MallardObservationKind::Seen, 16.0)),
                EntityKind::MallardNest => Some((MallardObservationKind::FoundNest, 10.0)),
                _ => None,
            };
            if let Some((observation, radius)) = observation {
                for player_id in self.mallard_players_in_range(entity.position, radius) {
                    self.observe_mallard(player_id, observation);
                }
            }
        }
        for cue in calls {
            for player_id in
                self.mallard_players_in_range(cue.position, f64::from(cue.audible_radius))
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::MallardCall(cue));
                self.observe_mallard(player_id, MallardObservationKind::HeardCall);
            }
        }
        for cue in tracks {
            for player_id in self.mallard_players_in_range(cue.position, 8.0) {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::MallardTrack(cue));
                self.observe_mallard(player_id, MallardObservationKind::FoundTrack);
            }
        }
        for position in hatches {
            for player_id in self.mallard_players_in_range(position, 16.0) {
                self.observe_mallard(player_id, MallardObservationKind::WitnessedHatch);
            }
        }
    }

    fn route_deer_observations(&mut self, entity_updates: &[ServerEntityState]) {
        for bed in entity_updates
            .iter()
            .filter(|entity| entity.alive && entity.kind == EntityKind::DeerBed)
        {
            for player_id in self.mallard_players_in_range(bed.position, 12.0) {
                self.observe_deer(player_id, mclone_protocol::DeerObservationKind::FoundSign);
            }
        }
        for entity in entity_updates
            .iter()
            .filter(|entity| entity.alive && entity.kind == EntityKind::Deer)
        {
            for player_id in self.mallard_players_in_range(entity.position, 20.0) {
                self.observe_deer(player_id, mclone_protocol::DeerObservationKind::Seen);
                let observation = match entity.deer.map(|deer| deer.behavior) {
                    Some(mclone_protocol::DeerBehavior::Alert) => {
                        Some(mclone_protocol::DeerObservationKind::WitnessedAlert)
                    }
                    Some(mclone_protocol::DeerBehavior::Flee) => {
                        Some(mclone_protocol::DeerObservationKind::WitnessedFlee)
                    }
                    _ => None,
                };
                if let Some(observation) = observation {
                    self.observe_deer(player_id, observation);
                }
            }
        }
    }

    fn route_deer_sounds(&mut self, cues: Vec<mclone_protocol::DeerSoundCue>) {
        for cue in cues {
            for player_id in
                self.mallard_players_in_range(cue.position, f64::from(cue.audible_radius))
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::DeerSound(cue));
            }
        }
    }

    fn route_squirrel_sounds(&mut self, cues: Vec<mclone_protocol::SquirrelSoundCue>) {
        for cue in cues {
            for player_id in
                self.mallard_players_in_range(cue.position, f64::from(cue.audible_radius))
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::SquirrelSound(cue));
            }
        }
    }

    fn apply_bee_pollinations(
        &mut self,
        events: &[crate::entity::BeePollinationEvent],
    ) -> Vec<BlockPos> {
        const OFFSETS: [(i32, i32); 24] = [
            (2, 0),
            (-2, 0),
            (0, 2),
            (0, -2),
            (2, 1),
            (-2, -1),
            (1, 2),
            (-1, -2),
            (3, 0),
            (-3, 0),
            (0, 3),
            (0, -3),
            (3, 2),
            (-3, -2),
            (2, 3),
            (-2, -3),
            (4, 1),
            (-4, -1),
            (1, 4),
            (-1, -4),
            (4, 3),
            (-4, -3),
            (3, 4),
            (-3, -4),
        ];
        let mut placed = Vec::new();
        for event in events {
            let start = (event.colony.least as usize) % OFFSETS.len();
            let flower = match self.scheduler.block_at_world(event.source_flower) {
                Some(DANDELION) => DANDELION,
                Some(POPPY) => POPPY,
                _ if event.source_flower.x.rem_euclid(2) == 0 => DANDELION,
                _ => POPPY,
            };
            for index in 0..OFFSETS.len() {
                let (dx, dz) = OFFSETS[(start + index) % OFFSETS.len()];
                let candidate = event.source_flower.offset(dx, 0, dz);
                if self.scheduler.block_at_world(candidate) == Some(AIR)
                    && self.scheduler.block_at_world(candidate.below()) == Some(GRASS_BLOCK)
                    && self.set_block_from_simulation(candidate, flower)
                {
                    placed.push(candidate);
                    break;
                }
            }
        }
        placed
    }

    fn route_bee_ecology_cues(
        &mut self,
        entity_updates: &[ServerEntityState],
        sounds: Vec<mclone_protocol::BeeSoundCue>,
        pollinations: &[crate::entity::BeePollinationEvent],
        pollinated_positions: &[BlockPos],
    ) {
        for entity in entity_updates.iter().filter(|entity| entity.alive) {
            let observation = match entity.kind {
                EntityKind::Bee => Some((mclone_protocol::BeeObservationKind::Seen, 18.0)),
                EntityKind::BeeNest | EntityKind::BeeHotel => {
                    Some((mclone_protocol::BeeObservationKind::FoundNest, 12.0))
                }
                _ => None,
            };
            if let Some((observation, radius)) = observation {
                for player_id in self.mallard_players_in_range(entity.position, radius) {
                    self.observe_bee(player_id, observation);
                    if entity.kind == EntityKind::Bee {
                        let clip = entity.animation.map(|animation| animation.clip);
                        if clip == Some(mclone_core::AnimationClipId::from_static("forage")) {
                            self.observe_bee(
                                player_id,
                                mclone_protocol::BeeObservationKind::WitnessedForage,
                            );
                        } else if clip == Some(mclone_core::AnimationClipId::from_static("fly"))
                            && pollinations.iter().any(|event| {
                                entity.position.distance_to_sqr(event.position) <= 8.0 * 8.0
                            })
                        {
                            self.observe_bee(
                                player_id,
                                mclone_protocol::BeeObservationKind::WitnessedReturn,
                            );
                        }
                    }
                }
            }
        }
        for cue in sounds {
            for player_id in
                self.mallard_players_in_range(cue.position, f64::from(cue.audible_radius))
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::BeeSound(cue));
            }
        }
        for position in pollinated_positions {
            let world_position = Vec3d::new(
                f64::from(position.x) + 0.5,
                f64::from(position.y),
                f64::from(position.z) + 0.5,
            );
            for player_id in self.mallard_players_in_range(world_position, 20.0) {
                self.observe_bee(
                    player_id,
                    mclone_protocol::BeeObservationKind::WitnessedReturn,
                );
                self.observe_bee(
                    player_id,
                    mclone_protocol::BeeObservationKind::WitnessedPollination,
                );
            }
        }
    }

    fn route_rabbit_ecology_cues(
        &mut self,
        entity_updates: &[ServerEntityState],
        sounds: Vec<mclone_protocol::RabbitSoundCue>,
        completed_digs: &[BlockPos],
        completed_raids: &[BlockPos],
    ) {
        for entity in entity_updates
            .iter()
            .filter(|entity| entity.client_visible())
        {
            let observation = match entity.kind {
                EntityKind::RabbitBurrow => {
                    Some((mclone_protocol::RabbitObservationKind::FoundBurrow, 12.0))
                }
                EntityKind::Rabbit => Some((mclone_protocol::RabbitObservationKind::Seen, 18.0)),
                _ => None,
            };
            if let Some((observation, radius)) = observation {
                for player_id in self.mallard_players_in_range(entity.position, radius) {
                    self.observe_rabbit(player_id, observation);
                    if entity.kind == EntityKind::Rabbit {
                        let clip = entity.animation.map(|animation| animation.clip);
                        if matches!(
                            clip,
                            Some(clip)
                                if clip == mclone_core::AnimationClipId::from_static("enter_burrow")
                                    || clip == mclone_core::AnimationClipId::from_static("emerge")
                        ) {
                            self.observe_rabbit(
                                player_id,
                                mclone_protocol::RabbitObservationKind::WitnessedThresholdUse,
                            );
                        }
                        if entity.width < 0.32 {
                            self.observe_rabbit(
                                player_id,
                                mclone_protocol::RabbitObservationKind::WitnessedFamily,
                            );
                        }
                    }
                }
            }
        }
        for cue in sounds {
            for player_id in
                self.mallard_players_in_range(cue.position, f64::from(cue.audible_radius))
            {
                self.chunk_tracking
                    .queue_update_for_player(player_id, ServerUpdate::RabbitSound(cue));
            }
        }
        for position in completed_digs {
            let world = Vec3d::new(
                f64::from(position.x) + 0.5,
                f64::from(position.y),
                f64::from(position.z) + 0.5,
            );
            for player_id in self.mallard_players_in_range(world, 18.0) {
                self.observe_rabbit(
                    player_id,
                    mclone_protocol::RabbitObservationKind::WitnessedDig,
                );
            }
        }
        for position in completed_raids {
            let world = Vec3d::new(
                f64::from(position.x) + 0.5,
                f64::from(position.y),
                f64::from(position.z) + 0.5,
            );
            for player_id in self.mallard_players_in_range(world, 18.0) {
                self.observe_rabbit(
                    player_id,
                    mclone_protocol::RabbitObservationKind::WitnessedRaid,
                );
            }
        }
    }

    fn mallard_players_in_range(&self, position: Vec3d, radius: f64) -> Vec<ServerPlayerId> {
        let radius_sqr = radius * radius;
        let topology = self.active_dimension.definition.topology;
        self.players
            .iter()
            .filter(|(_, player)| player.dimension == self.active_dimension.key)
            .filter_map(|(player_id, player)| {
                let player_position = player.state.position();
                let lifted = topology.nearest_position_lift(position, player_position);
                let delta = lifted.subtract(player_position);
                (delta.length_sqr() <= radius_sqr).then_some(player_id)
            })
            .collect()
    }

    fn observe_mallard(&mut self, player_id: ServerPlayerId, observation: MallardObservationKind) {
        let Some(progress) = self.players.get_mut(player_id).and_then(|player| {
            player
                .mallard_field_guide
                .observe(observation)
                .then_some(player.mallard_field_guide)
        }) else {
            return;
        };
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::MallardFieldGuide(progress));
    }

    fn observe_deer(
        &mut self,
        player_id: ServerPlayerId,
        observation: mclone_protocol::DeerObservationKind,
    ) {
        let Some(progress) = self.players.get_mut(player_id).and_then(|player| {
            player
                .deer_field_guide
                .observe(observation)
                .then_some(player.deer_field_guide)
        }) else {
            return;
        };
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::DeerFieldGuide(progress));
    }

    fn observe_bee(
        &mut self,
        player_id: ServerPlayerId,
        observation: mclone_protocol::BeeObservationKind,
    ) {
        let Some(progress) = self.players.get_mut(player_id).and_then(|player| {
            player
                .bee_field_guide
                .observe(observation)
                .then_some(player.bee_field_guide)
        }) else {
            return;
        };
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::BeeFieldGuide(progress));
    }

    fn observe_rabbit(
        &mut self,
        player_id: ServerPlayerId,
        observation: mclone_protocol::RabbitObservationKind,
    ) {
        let Some(progress) = self.players.get_mut(player_id).and_then(|player| {
            player
                .rabbit_field_guide
                .observe(observation)
                .then_some(player.rabbit_field_guide)
        }) else {
            return;
        };
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::RabbitFieldGuide(progress));
    }

    fn mark_entity_updates_dirty(&mut self, subjects: &[ServerEntityState]) {
        for subject in subjects {
            if self.entities.is_persistent_entity(subject.id) {
                self.dirty_entity_chunks.insert(subject.chunk_pos());
            }
        }
    }

    fn mark_entity_chunk_index_changes(
        &mut self,
        before: BTreeMap<EntityPersistentId, ChunkPos>,
        after: BTreeMap<EntityPersistentId, ChunkPos>,
    ) {
        for (persistent_id, old_pos) in &before {
            match after.get(persistent_id) {
                Some(new_pos) if new_pos == old_pos => {}
                Some(new_pos) => {
                    self.dirty_entity_chunks.insert(*old_pos);
                    self.dirty_entity_chunks.insert(*new_pos);
                }
                None => {
                    self.dirty_entity_chunks.insert(*old_pos);
                }
            }
        }
        for (persistent_id, new_pos) in after {
            if !before.contains_key(&persistent_id) {
                self.dirty_entity_chunks.insert(new_pos);
            }
        }
    }

    #[cfg(feature = "physics-engine")]
    fn spawn_debug_physics_cube_entity(
        &mut self,
        tick_count: u64,
        physics: ServerPhysicsTickDiagnostics,
    ) -> Option<crate::entity::DebugPhysicsCubeEntitySpawn> {
        let pose = self.physics.debug_cube_pose()?;
        let (position, y_rot_degrees, x_rot_degrees, rotation) =
            debug_physics_cube_entity_pose(pose);
        debug_assert_eq!(physics.test_cube_position, Some(pose.position));
        Some(self.entities.spawn_debug_physics_cube(
            position,
            y_rot_degrees,
            x_rot_degrees,
            rotation,
            tick_count,
        ))
    }

    #[cfg(feature = "physics-engine")]
    fn sync_debug_physics_cube_entity(
        &mut self,
        tick_count: u64,
        physics: ServerPhysicsTickDiagnostics,
    ) -> Option<ServerEntityState> {
        let pose = self.physics.debug_cube_pose()?;
        let (position, y_rot_degrees, x_rot_degrees, rotation) =
            debug_physics_cube_entity_pose(pose);
        debug_assert_eq!(physics.test_cube_position, Some(pose.position));
        Some(self.entities.upsert_debug_physics_cube(
            position,
            y_rot_degrees,
            x_rot_degrees,
            rotation,
            tick_count,
        ))
    }

    #[cfg(feature = "physics-engine")]
    fn sync_debug_physics_player_collider(&mut self) {
        let Some(target) = self.debug_physics_player_target else {
            return;
        };
        let Ok(player) = self.player_for_target(target) else {
            self.debug_physics_player_target = None;
            return;
        };
        self.physics.sync_player_collider(player.position());
    }

    fn player_observers(&self) -> Vec<ServerPlayerId> {
        let dimension = &self.active_dimension.key;
        self.players
            .iter()
            .filter(|(_, player)| &player.dimension == dimension)
            .map(|(player_id, _)| player_id)
            .collect()
    }

    fn player_targets(&self) -> Vec<CommandTarget> {
        let dimension = &self.active_dimension.key;
        self.players
            .iter()
            .filter(|(_, player)| &player.dimension == dimension)
            .map(|(player_id, _)| CommandTarget::Player(player_id))
            .collect()
    }

    fn prepare_publications_for_all_interest_sources(&mut self) -> ChunkStoreResult<()> {
        for target in self.player_targets() {
            self.reconcile_remote_players_for_target_observer(target);
            let initial_spawn_update = self.initial_spawn_update_for_target(target)?;
            self.reconcile_entities_for_target_observer(target);
            if let Some(update) = initial_spawn_update {
                self.chunk_tracking
                    .queue_player_position_before_chunk_updates(target.player_id(), update);
            }
        }
        let observers = self
            .chunk_tracking
            .interest_sources()
            .into_iter()
            .filter_map(|source| match source {
                DimensionInterestSource::Observer(observer_id) => Some(observer_id),
                DimensionInterestSource::Player(_) => None,
            })
            .collect::<Vec<_>>();
        for observer_id in observers {
            self.reconcile_remote_players_for_observer(observer_id);
            self.reconcile_entities_for_observer(observer_id);
        }
        Ok(())
    }

    fn queue_time_update_for_all_interest_sources(&mut self, update: ServerUpdate) {
        let players = self
            .players
            .iter()
            .map(|(player_id, _)| player_id)
            .collect::<Vec<_>>();
        for player_id in players {
            self.queue_update_for_player_in_current_dimension(player_id, update.clone());
        }
        let observers = self.observers.keys().copied().collect::<Vec<_>>();
        for observer_id in observers {
            let Some(dimension) = self.observers.get(&observer_id).cloned() else {
                continue;
            };
            if dimension == self.active_dimension.key {
                self.active_dimension
                    .chunk_tracking
                    .queue_update_for_observer(observer_id, update.clone());
            } else if let Some(runtime) = self.inactive_dimensions.get_mut(&dimension) {
                runtime
                    .chunk_tracking
                    .queue_update_for_observer(observer_id, update.clone());
            }
        }
    }

    fn queue_update_for_player_in_current_dimension(
        &mut self,
        player_id: ServerPlayerId,
        update: ServerUpdate,
    ) {
        let Some(dimension) = self.players.dimension(player_id).cloned() else {
            return;
        };
        if dimension == self.active_dimension.key {
            self.active_dimension
                .chunk_tracking
                .queue_update_for_player(player_id, update);
        } else if let Some(runtime) = self.inactive_dimensions.get_mut(&dimension) {
            runtime
                .chunk_tracking
                .queue_update_for_player(player_id, update);
        }
    }

    fn drain_chunk_updates_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        self.ensure_target_exists(target)?;
        Ok(self.chunk_tracking.drain_updates(target.player_id()))
    }

    fn world_info_update(&self) -> ServerUpdate {
        ServerUpdate::WorldInfo {
            dimension: self.active_dimension.key.clone(),
            biome_zoom_seed: obfuscate_biome_zoom_seed(self.active_dimension.definition.seed),
            topology: self.active_dimension.definition.topology,
        }
    }

    fn initial_spawn_update_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Option<mclone_protocol::PlayerPositionUpdate>> {
        let player_id = target.player_id();
        let player = self.player_for_target(target)?;
        if !player.needs_initial_position_sync() {
            return Ok(None);
        }
        let initial_spawn_route = self
            .players
            .get(player_id)
            .ok_or_else(|| unknown_player_error(player_id))?
            .initial_spawn_route;
        if initial_spawn_route == InitialSpawnRoute::AwaitingPlayerRecord {
            return Ok(None);
        }
        let Some(center) = self.initial_spawn_center_for_target(target)? else {
            return Ok(None);
        };
        if self.pending_player_respawns.contains_key(&player_id) {
            return self.respawn_position_update_for_target(target);
        }
        let resume = self.resume_record_for_target(target)?.cloned();
        let transfer = self.pending_dimension_transfers.get(&player_id).cloned();
        let primary_spawn = (initial_spawn_route == InitialSpawnRoute::RealmPrimary)
            .then(|| self.realm_primary_spawn_intent())
            .transpose()?;
        if let Some(record) = resume.as_ref()
            && !self
                .scheduler
                .client_visible_snapshot(chunk_pos_for_player_position(record.position))
                .is_some()
        {
            return Ok(None);
        }
        if let Some(transfer) = transfer.as_ref()
            && self
                .scheduler
                .client_visible_snapshot(chunk_pos_for_player_position(transfer.preferred_position))
                .is_none()
        {
            return Ok(None);
        }
        if let Some(preferred_position) = primary_spawn
            .as_ref()
            .and_then(|intent| intent.preferred_position)
            && self
                .scheduler
                .client_visible_snapshot(chunk_pos_for_player_position(preferred_position))
                .is_none()
        {
            return Ok(None);
        }
        let exact_resume = resume
            .as_ref()
            .filter(|record| self.player_pose_has_clearance(record.position));
        let exact_transfer = transfer
            .as_ref()
            .filter(|transfer| self.player_pose_has_clearance(transfer.preferred_position));
        let exact_primary_spawn = primary_spawn
            .as_ref()
            .and_then(|intent| intent.preferred_position)
            .filter(|position| self.player_pose_is_safe_spawn(*position));
        let nearby_primary_spawn = primary_spawn
            .as_ref()
            .and_then(|intent| intent.preferred_position)
            .and_then(|position| self.find_safe_spawn_near_preferred(position));
        let position = if let Some(transfer) = exact_transfer {
            transfer.preferred_position
        } else if let Some(record) = exact_resume {
            record.position
        } else if let Some(position) = exact_primary_spawn {
            position
        } else if let Some(position) = nearby_primary_spawn {
            position
        } else {
            let Some(position) = self
                .find_safe_surface_spawn_in_active_dimension(center, |chunk| {
                    self.scheduler.client_visible_snapshot(chunk).is_some()
                })
            else {
                return Ok(None);
            };
            position
        };
        let showcase_enabled = self.intro_homestead_plan.is_none()
            && self.debug_passive_showcase_enabled
            && self
                .debug_auxiliary_player_script
                .is_none_or(|script| script.player_id != player_id);
        let showcase_ids = self
            .entities
            .ensure_debug_passive_showcase_near_spawn(position, showcase_enabled);
        let showcase_states = showcase_ids
            .into_iter()
            .filter_map(|id| self.entities.state(id))
            .collect::<Vec<_>>();
        self.mark_entity_updates_dirty(&showcase_states);
        let simulation_tick = self.simulation_tick;
        let update = if let Some(transfer) = transfer.as_ref() {
            self.player_mut_for_target(target)?.initial_position_update(
                position,
                transfer.y_rot_degrees,
                transfer.x_rot_degrees,
                simulation_tick,
            )
        } else if let Some(record) = exact_resume {
            self.player_mut_for_target(target)?
                .restored_position_update(
                    position,
                    record.y_rot_degrees,
                    record.x_rot_degrees,
                    record.on_ground,
                    simulation_tick,
                )
        } else if let Some(primary_spawn) = primary_spawn {
            self.player_mut_for_target(target)?.initial_position_update(
                position,
                primary_spawn.y_rot_degrees,
                primary_spawn.x_rot_degrees,
                simulation_tick,
            )
        } else {
            self.player_mut_for_target(target)?.initial_position_update(
                position,
                0.0,
                0.0,
                simulation_tick,
            )
        };
        if let Some(transfer) = self.pending_dimension_transfers.get_mut(&player_id) {
            transfer.phase = PlayerDimensionTransferPhase::AwaitingTeleportAck;
        }
        self.take_resume_record_for_target(target)?;
        Ok(Some(update))
    }

    fn respawn_position_update_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Option<mclone_protocol::PlayerPositionUpdate>> {
        let player_id = target.player_id();
        let Some(respawn) = self.pending_player_respawns.get(&player_id).cloned() else {
            return Ok(None);
        };
        if respawn.phase != PlayerDimensionTransferPhase::LoadingDestination {
            return Ok(None);
        }
        if self.active_dimension.key != respawn.destination {
            return Err(ChunkStoreError::InvalidData(format!(
                "respawn destination {} is not the active player dimension",
                respawn.destination
            )));
        }
        let position = if let Some(position) = respawn
            .preferred_position
            .filter(|position| self.player_pose_is_safe_spawn(*position))
        {
            position
        } else if let Some(position) = respawn
            .preferred_position
            .and_then(|position| self.find_safe_spawn_near_preferred(position))
        {
            position
        } else {
            let Some(position) = self
                .find_safe_surface_spawn_in_active_dimension(respawn.spawn_center, |chunk| {
                    self.scheduler.client_visible_snapshot(chunk).is_some()
                })
            else {
                return Ok(None);
            };
            position
        };

        let simulation_tick = self.simulation_tick;
        let (position_update, life, record) = {
            let player = self
                .players
                .get_mut(player_id)
                .ok_or_else(|| unknown_player_error(player_id))?;
            let position_update = player.state.initial_position_update(
                position,
                respawn.y_rot_degrees,
                respawn.x_rot_degrees,
                simulation_tick,
            );
            player.vitals = mclone_protocol::PlayerVitals::default();
            player.pending_death_cause = None;
            player.life_epoch = player.life_epoch.saturating_add(1);
            let life = player_life_state(player);
            let record = player_record_from_current_state(player);
            player.resume_record = record.clone();
            (position_update, life, record)
        };
        if let Some(record) = record {
            self.scheduler.save_player_record(record);
        }
        self.chunk_tracking
            .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
        self.pending_player_respawns
            .get_mut(&player_id)
            .expect("respawn must remain pending until teleport acknowledgement")
            .phase = PlayerDimensionTransferPhase::AwaitingTeleportAck;
        if let Some(transfer) = self.pending_dimension_transfers.get_mut(&player_id) {
            transfer.phase = PlayerDimensionTransferPhase::AwaitingTeleportAck;
            transfer.preferred_position = position;
        }
        Ok(Some(position_update))
    }

    fn resume_record_for_target(
        &self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Option<&PlayerRecord>> {
        let player_id = target.player_id();
        self.players
            .get(player_id)
            .map(|player| player.resume_record.as_ref())
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn take_resume_record_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Option<PlayerRecord>> {
        let player_id = target.player_id();
        self.players
            .get_mut(player_id)
            .map(|player| player.resume_record.take())
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn player_pose_has_clearance(&self, position: Vec3d) -> bool {
        const PLAYER_RADIUS: f64 = mclone_protocol::PLAYER_STANDING_WIDTH * 0.5 - 0.001;
        const PLAYER_HEIGHT: f64 = mclone_protocol::PLAYER_STANDING_HEIGHT - 0.001;
        let xs = [position.x - PLAYER_RADIUS, position.x + PLAYER_RADIUS];
        let ys = [position.y, position.y + PLAYER_HEIGHT];
        let zs = [position.z - PLAYER_RADIUS, position.z + PLAYER_RADIUS];
        let body_clear = xs.into_iter().all(|x| {
            ys.into_iter().all(|y| {
                zs.into_iter().all(|z| {
                    self.scheduler
                        .block_at_world(BlockPos::new(
                            x.floor() as i32,
                            y.floor() as i32,
                            z.floor() as i32,
                        ))
                        .is_some_and(|block| !mclone_worldgen::block::material_blocks_motion(block))
                })
            })
        });
        let support_y = (position.y - 0.08).floor() as i32;
        let solid_support = xs.into_iter().any(|x| {
            zs.into_iter().any(|z| {
                self.scheduler
                    .block_at_world(BlockPos::new(x.floor() as i32, support_y, z.floor() as i32))
                    .is_some_and(mclone_worldgen::block::material_blocks_motion)
            })
        });
        body_clear && solid_support
    }

    fn player_pose_is_safe_spawn(&self, position: Vec3d) -> bool {
        if !self.player_pose_has_clearance(position) {
            return false;
        }
        let feet = BlockPos::containing(position);
        [feet.below(), feet, feet.offset(0, 1, 0)]
            .into_iter()
            .all(|pos| {
                self.scheduler
                    .block_at_world(pos)
                    .is_some_and(|block| !mclone_worldgen::block::has_fluid(block))
            })
    }

    fn find_safe_spawn_near_preferred(&self, preferred: Vec3d) -> Option<Vec3d> {
        const HORIZONTAL_RADIUS: i32 = 8;
        const VERTICAL_RADIUS: i32 = 8;
        let base_x = preferred.x.floor() as i32;
        let base_y = preferred.y.floor() as i32;
        let base_z = preferred.z.floor() as i32;
        for radius in 0..=HORIZONTAL_RADIUS {
            for z_offset in -radius..=radius {
                for x_offset in -radius..=radius {
                    if x_offset.abs().max(z_offset.abs()) != radius {
                        continue;
                    }
                    for vertical_step in 0..=VERTICAL_RADIUS * 2 {
                        let y_offset = if vertical_step == 0 {
                            0
                        } else if vertical_step % 2 == 1 {
                            (vertical_step + 1) / 2
                        } else {
                            -(vertical_step / 2)
                        };
                        let candidate = Vec3d::new(
                            f64::from(base_x + x_offset) + 0.5,
                            f64::from(base_y + y_offset),
                            f64::from(base_z + z_offset) + 0.5,
                        );
                        if self.player_pose_is_safe_spawn(candidate) {
                            return Some(candidate);
                        }
                    }
                }
            }
        }
        None
    }

    fn apply_loaded_player_record(
        &mut self,
        key: &PlayerRecordKey,
        record: Option<PlayerRecord>,
    ) -> ChunkStoreResult<()> {
        let matched = self.players.iter().find_map(|(player_id, candidate)| {
            candidate
                .identity
                .as_ref()
                .is_some_and(|identity| player_record_key(identity.profile_id) == *key)
                .then_some(player_id)
        });
        let Some(player_id) = matched else {
            return Ok(());
        };
        let record = record.filter(|record| {
            player_record_is_usable(record) && self.dimensions.get(&record.dimension).is_some()
        });
        if let Some(record) = record {
            self.relocate_player_membership_for_resume(player_id, record.dimension.clone())?;
            let player = self
                .players
                .get_mut(player_id)
                .expect("matched realm player must exist");
            player.initial_spawn_route = InitialSpawnRoute::RequestedView;
            player.initial_spawn_center = Some(chunk_pos_for_player_position(record.position));
            player
                .inventory
                .restore_selected_hotbar_slot(record.selected_hotbar_slot);
            player.inventory.restore_item_stacks(record.inventory);
            player.total_experience = record.total_experience;
            player.statistics = record.statistics.clone();
            player.mallard_field_guide = record.mallard_field_guide;
            player.deer_field_guide = record.deer_field_guide;
            player.bee_field_guide = record.bee_field_guide;
            player.rabbit_field_guide = record.rabbit_field_guide;
            player.vitals = mclone_protocol::PlayerVitals::new(
                record.health,
                mclone_protocol::DEFAULT_PLAYER_MAX_HEALTH,
            )
            .expect("usable player record must contain valid health");
            player.pending_death_cause = record.pending_death_cause;
            player.player_record_revision = record.revision;
            player.resume_record = Some(record);
            let total_experience = player.total_experience;
            let statistics = player.statistics.clone();
            let inventory = player.inventory.hotbar_item_stacks();
            let mallard_field_guide = player.mallard_field_guide;
            let deer_field_guide = player.deer_field_guide;
            let bee_field_guide = player.bee_field_guide;
            let rabbit_field_guide = player.rabbit_field_guide;
            let life = player_life_state(player);
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::PlayerExperience { total_experience },
            );
            if !statistics.is_empty() {
                self.chunk_tracking.queue_update_for_player(
                    player_id,
                    ServerUpdate::PlayerStatistics { statistics },
                );
            }
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::PlayerInventory { hotbar: inventory },
            );
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::MallardFieldGuide(mallard_field_guide),
            );
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::DeerFieldGuide(deer_field_guide));
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::BeeFieldGuide(bee_field_guide));
            self.chunk_tracking.queue_update_for_player(
                player_id,
                ServerUpdate::RabbitFieldGuide(rabbit_field_guide),
            );
            self.chunk_tracking
                .queue_update_for_player(player_id, ServerUpdate::PlayerLife(life));
            let center = self
                .players
                .get(player_id)
                .and_then(|player| player.initial_spawn_center)
                .expect("loaded realm resume has a spawn center");
            self.retarget_player_view_for_resume(CommandTarget::Player(player_id), center)?;
        } else {
            let primary_spawn = self
                .intro_homestead_plan
                .is_some()
                .then(|| self.realm_primary_spawn_intent())
                .transpose()?;
            let should_retarget = {
                let player = self
                    .players
                    .get_mut(player_id)
                    .expect("matched realm player must exist");
                if player.state.needs_initial_position_sync() && primary_spawn.is_some() {
                    player.initial_spawn_route = InitialSpawnRoute::RealmPrimary;
                    player.initial_spawn_center = primary_spawn.map(|spawn| spawn.center);
                    true
                } else {
                    player.initial_spawn_route = InitialSpawnRoute::RequestedView;
                    false
                }
            };
            if let Some(primary_spawn) = primary_spawn.filter(|_| should_retarget) {
                self.retarget_player_view_for_resume(
                    CommandTarget::Player(player_id),
                    primary_spawn.center,
                )?;
            }
        }
        Ok(())
    }

    fn relocate_player_membership_for_resume(
        &mut self,
        player_id: ServerPlayerId,
        destination: DimensionKey,
    ) -> ChunkStoreResult<()> {
        let source = self
            .players
            .dimension(player_id)
            .cloned()
            .ok_or_else(|| unknown_player_error(player_id))?;
        if source == destination {
            return self.activate_dimension(&destination);
        }
        self.activate_dimension(&source)?;
        let queued_updates = self.chunk_tracking.drain_updates(player_id);
        let routes = self.remote_players.remove_player(player_id);
        self.route_remote_player_updates(routes);
        self.entity_tracking
            .remove_observer(DimensionInterestSource::Player(player_id));
        self.remove_player_chunk_tracking(player_id);

        self.activate_dimension(&destination)?;
        self.players
            .get_mut(player_id)
            .expect("resume player must remain realm-owned")
            .dimension = destination;
        self.chunk_tracking.add_player(player_id);
        self.remote_players.add_player(player_id);
        for update in queued_updates {
            self.chunk_tracking
                .queue_update_for_player(player_id, update);
        }
        let world_info = self.world_info_update();
        let time_update = self.time_update();
        self.chunk_tracking
            .queue_update_for_player(player_id, world_info);
        self.chunk_tracking
            .queue_update_for_player(player_id, time_update);
        Ok(())
    }

    fn retarget_player_view_for_resume(
        &mut self,
        target: CommandTarget,
        center: ChunkPos,
    ) -> ChunkStoreResult<()> {
        let Some(mut view) = self
            .chunk_tracking
            .accepted_view(target.player_id())
            .cloned()
        else {
            return Ok(());
        };
        view.center = center;
        let updates = self.set_chunk_view_for_target(target, view)?;
        for update in updates {
            self.chunk_tracking
                .queue_update_for_player(target.player_id(), update);
        }
        Ok(())
    }

    fn set_initial_spawn_center_for_target(
        &mut self,
        target: CommandTarget,
        center: ChunkPos,
    ) -> ChunkStoreResult<()> {
        let player_id = target.player_id();
        let player = self
            .players
            .get_mut(player_id)
            .ok_or_else(|| unknown_player_error(player_id))?;
        if player.initial_spawn_center.is_none() && player.state.needs_initial_position_sync() {
            player.initial_spawn_center = Some(center);
        }
        Ok(())
    }

    fn initial_spawn_center_for_target(
        &self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Option<ChunkPos>> {
        let player_id = target.player_id();
        self.players
            .get(player_id)
            .map(|player| player.initial_spawn_center)
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn player_for_target(&self, target: CommandTarget) -> ChunkStoreResult<&ServerPlayerState> {
        let player_id = target.player_id();
        self.players
            .get(player_id)
            .map(|player| &player.state)
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn player_mut_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<&mut ServerPlayerState> {
        let player_id = target.player_id();
        self.players
            .get_mut(player_id)
            .map(|player| &mut player.state)
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn inventory_for_target(&self, target: CommandTarget) -> ChunkStoreResult<&ServerInventory> {
        let player_id = target.player_id();
        self.players
            .get(player_id)
            .map(|player| &player.inventory)
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn debug_actions_allowed_for_target(&self, target: CommandTarget) -> ChunkStoreResult<bool> {
        Ok(self
            .players
            .get(target.player_id())
            .ok_or_else(|| unknown_player_error(target.player_id()))?
            .capabilities
            .contains(SessionCapabilities::DEBUG_ACTIONS))
    }

    fn inventory_mut_for_target(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<&mut ServerInventory> {
        let player_id = target.player_id();
        self.players
            .get_mut(player_id)
            .map(|player| &mut player.inventory)
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn ensure_target_exists(&self, target: CommandTarget) -> ChunkStoreResult<()> {
        let player_id = target.player_id();
        if self
            .players
            .get(player_id)
            .is_some_and(|player| player.dimension == self.active_dimension.key)
        {
            Ok(())
        } else {
            Err(unknown_player_error(player_id))
        }
    }

    fn player_is_dead(&self, target: CommandTarget) -> ChunkStoreResult<bool> {
        let player_id = target.player_id();
        self.players
            .get(player_id)
            .map(|player| player.vitals.is_dead())
            .ok_or_else(|| unknown_player_error(player_id))
    }

    fn kill_player_if_touching_lava(
        &mut self,
        target: CommandTarget,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let player_id = target.player_id();
        let Some(player) = self.players.get(player_id) else {
            return Err(unknown_player_error(player_id));
        };
        if player.dimension != self.active_dimension.key
            || player.vitals.is_dead()
            || !player.state.has_accepted_position()
        {
            return Ok(Vec::new());
        }
        let position = player.state.position();
        let touching_lava = player_body_touches_lava(position, |pos| {
            self.scheduler
                .block_at_world(pos)
                .map(|block| BlockStateId(u32::from(block)))
        });
        if !touching_lava {
            return Ok(Vec::new());
        }
        self.kill_player(target, PlayerDamageCause::Lava)
    }

    fn kill_players_touching_lava_in_active_dimension(&mut self) -> ChunkStoreResult<()> {
        let player_ids = self
            .players
            .iter()
            .filter(|(_, player)| {
                player.dimension == self.active_dimension.key
                    && !player.vitals.is_dead()
                    && player.state.has_accepted_position()
            })
            .map(|(player_id, _)| player_id)
            .collect::<Vec<_>>();
        for player_id in player_ids {
            let updates = self.kill_player_if_touching_lava(CommandTarget::Player(player_id))?;
            for update in updates {
                self.chunk_tracking
                    .queue_update_for_player(player_id, update);
            }
        }
        Ok(())
    }

    fn kill_player(
        &mut self,
        target: CommandTarget,
        cause: PlayerDamageCause,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        let player_id = target.player_id();
        self.sleeping_players.remove(&player_id);
        let (life, statistics) = {
            let player = self
                .players
                .get_mut(player_id)
                .ok_or_else(|| unknown_player_error(player_id))?;
            if player.vitals.is_dead() {
                return Ok(Vec::new());
            }
            player.vitals = player
                .vitals
                .with_health(0.0)
                .expect("zero health must be valid for positive maximum health");
            player.pending_death_cause = Some(cause);
            player.life_epoch = player.life_epoch.saturating_add(1);
            player.statistics.increment(StatisticKey::deaths(), 1);
            (player_life_state(player), player.statistics.clone())
        };
        self.pending_dimension_transfers.remove(&player_id);
        self.pending_player_respawns.remove(&player_id);
        self.reconcile_remote_player_subject(player_id, true);
        self.save_player_record(player_id)?;
        let sleep = self.sleep_state_update_after_target_change(player_id);
        Ok(vec![
            sleep,
            ServerUpdate::PlayerLife(life),
            ServerUpdate::PlayerStatistics { statistics },
        ])
    }

    fn mark_player_tick_boundaries(&mut self) {
        for player in self.players.values_mut() {
            player.state.mark_tick_boundary();
        }
    }

    fn remove_player_chunk_tracking(&mut self, player_id: ServerPlayerId) {
        let change = self.chunk_tracking.remove_player(player_id);
        if !change.aggregate_changed {
            return;
        }
        let resident_positions = self.chunk_tracking.aggregate_resident_positions();
        let simulation_positions = self.chunk_tracking.aggregate_simulation_ticket_positions();
        let centers = self.chunk_tracking.aggregate_interest_priority_centers();
        let events = self
            .scheduler
            .apply_player_ticket_positions_with_priority(
                resident_positions,
                simulation_positions,
                centers,
            )
            .expect("failed to reconcile chunk tracking after player disconnect");
        self.route_scheduler_events(events)
            .expect("failed to route scheduler events after player disconnect");
    }
}

/// Current authority role of one in-memory integrated-host connection.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LocalRealmSessionRole {
    Player(ServerPlayerId),
    Observer(ObserverId),
}

/// In-memory integrated-host adapter for one ordinary realm player or a
/// bounded non-player observer that may be promoted into that player.
///
/// The authoritative state remains entirely in [`RealmServer`]. This adapter
/// only remembers which ordinary player or observer belongs to the owning
/// local connection and supplies that id to the shared publication paths.
#[derive(Debug)]
pub struct LocalRealmSession {
    server: RealmServer,
    role: LocalRealmSessionRole,
    pending_player_identity: Option<ClientIdentity>,
}

impl LocalRealmSession {
    pub fn from_server(server: RealmServer) -> Self {
        Self::from_server_with_capabilities(server, SessionCapabilities::DEVELOPMENT_DEFAULT)
    }

    pub fn from_server_with_capabilities(
        mut server: RealmServer,
        capabilities: SessionCapabilities,
    ) -> Self {
        let player_id = server.add_player_with_capabilities(capabilities);
        Self {
            server,
            role: LocalRealmSessionRole::Player(player_id),
            pending_player_identity: None,
        }
    }

    pub fn new(seed: i64) -> Self {
        Self::from_server(RealmServer::new(seed))
    }

    pub fn new_in_realm(realm_id: RealmId, seed: i64) -> Self {
        Self::from_server(RealmServer::new_in_realm(realm_id, seed))
    }

    pub fn local_integrated(seed: i64) -> Self {
        Self::from_server(RealmServer::local_integrated(seed))
    }

    pub fn with_chunk_store(seed: i64, store: Box<dyn ChunkSnapshotStore>) -> Self {
        Self::from_server(RealmServer::with_chunk_store(seed, store))
    }

    pub fn with_world_store(seed: i64, store: Box<dyn WorldStore>) -> Self {
        Self::from_server(RealmServer::with_world_store(seed, store))
    }

    pub fn local_integrated_with_world_store(seed: i64, store: Box<dyn WorldStore>) -> Self {
        Self::from_server(RealmServer::local_integrated_with_world_store(seed, store))
    }

    pub fn local_integrated_with_dimension_definition(
        definition: crate::DimensionDefinition,
    ) -> Self {
        Self::from_server(RealmServer::local_integrated_with_dimension_definition(
            definition,
        ))
    }

    pub fn local_integrated_with_world_store_and_dimension_definition(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_world_store_and_dimension_definition(
                definition, store,
            ),
        )
    }

    pub fn local_integrated_with_external_load_world_store(
        seed: i64,
        store: Box<dyn WorldStore>,
    ) -> Self {
        Self::from_server(RealmServer::local_integrated_with_external_load_world_store(seed, store))
    }

    pub fn local_integrated_with_external_load_world_store_and_dimension_definition(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_external_load_world_store_and_dimension_definition(
                definition, store,
            ),
        )
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_with_threaded_world_store(
        seed: i64,
        store: Box<dyn WorldStore + Send>,
    ) -> ChunkStoreResult<Self> {
        Ok(Self::from_server(
            RealmServer::try_with_threaded_world_store(seed, store)?,
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn try_with_threaded_sqlite_world_dir(
        seed: i64,
        world_dir: impl AsRef<Path>,
    ) -> ChunkStoreResult<Self> {
        Ok(Self::from_server(
            RealmServer::try_with_threaded_sqlite_world_dir(seed, world_dir)?,
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn try_with_threaded_sqlite_world_dir_dimension_definition_and_player_chunk_tracking_policy(
        definition: crate::DimensionDefinition,
        world_dir: impl AsRef<Path>,
        policy: PlayerChunkTrackingPolicy,
    ) -> ChunkStoreResult<Self> {
        Ok(Self::from_server(
            RealmServer::try_with_threaded_sqlite_world_dir_dimension_definition_and_player_chunk_tracking_policy(
                definition,
                world_dir,
                policy,
            )?,
        ))
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn try_with_threaded_world_store_dimension_definition_and_player_chunk_tracking_policy(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore + Send>,
        policy: PlayerChunkTrackingPolicy,
    ) -> ChunkStoreResult<Self> {
        Ok(Self::from_server(
            RealmServer::try_with_threaded_world_store_dimension_definition_and_player_chunk_tracking_policy(
                definition,
                store,
                policy,
            )?,
        ))
    }

    pub(crate) fn with_player_chunk_tracking_policy_and_dimension_definition(
        definition: crate::DimensionDefinition,
        policy: PlayerChunkTrackingPolicy,
    ) -> Self {
        Self::from_server(
            RealmServer::with_player_chunk_tracking_policy_and_dimension_definition(
                definition, policy,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn with_wasm_job_workers(seed: i64, config: WasmServerJobWorkerConfig) -> Self {
        Self::from_server(RealmServer::with_wasm_job_workers(seed, config))
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_wasm_job_workers(
        seed: i64,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(RealmServer::local_integrated_with_wasm_job_workers(
            seed, config,
        ))
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_dimension_definition_and_wasm_job_workers(
                definition, config,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_world_store_and_wasm_job_workers(
        seed: i64,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_world_store_and_wasm_job_workers(
                seed, store, config,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_world_store_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_world_store_dimension_definition_and_wasm_job_workers(
                definition, store, config,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_external_load_world_store_and_wasm_job_workers(
        seed: i64,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_external_load_world_store_and_wasm_job_workers(
                seed, store, config,
            ),
        )
    }

    #[cfg(target_arch = "wasm32")]
    pub fn local_integrated_with_external_load_world_store_dimension_definition_and_wasm_job_workers(
        definition: crate::DimensionDefinition,
        store: Box<dyn WorldStore>,
        config: WasmServerJobWorkerConfig,
    ) -> Self {
        Self::from_server(
            RealmServer::local_integrated_with_external_load_world_store_dimension_definition_and_wasm_job_workers(
                definition, store, config,
            ),
        )
    }

    pub const fn role(&self) -> LocalRealmSessionRole {
        self.role
    }

    pub const fn player_id_opt(&self) -> Option<ServerPlayerId> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => Some(player_id),
            LocalRealmSessionRole::Observer(_) => None,
        }
    }

    pub const fn observer_id(&self) -> Option<ObserverId> {
        match self.role {
            LocalRealmSessionRole::Player(_) => None,
            LocalRealmSessionRole::Observer(observer_id) => Some(observer_id),
        }
    }

    pub fn accepted_local_chunk_view(&self) -> Option<&ChunkView> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                self.server.chunk_tracking.accepted_view(player_id)
            }
            LocalRealmSessionRole::Observer(observer_id) => self
                .server
                .chunk_tracking
                .accepted_observer_view(observer_id),
        }
    }

    pub const fn player_id(&self) -> ServerPlayerId {
        match self.player_id_opt() {
            Some(player_id) => player_id,
            None => panic!("local realm observer has not been promoted to a player"),
        }
    }

    pub fn server(&self) -> &RealmServer {
        &self.server
    }

    pub fn server_mut(&mut self) -> &mut RealmServer {
        &mut self.server
    }

    pub fn configure_local_player_identity(
        &mut self,
        identity: ClientIdentity,
    ) -> ChunkStoreResult<()> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                self.server.configure_player_identity(player_id, identity)
            }
            LocalRealmSessionRole::Observer(_) => {
                self.pending_player_identity = Some(identity);
                Ok(())
            }
        }
    }

    pub fn configure_local_player_identity_blocking(
        &mut self,
        identity: ClientIdentity,
    ) -> ChunkStoreResult<()> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => self
                .server
                .configure_player_identity_blocking(player_id, identity),
            LocalRealmSessionRole::Observer(_) => {
                self.pending_player_identity = Some(identity);
                Ok(())
            }
        }
    }

    pub fn begin_observing(
        &mut self,
        dimension: DimensionKey,
        view: ChunkView,
        simulation: ObserverSimulationInterest,
    ) -> ChunkStoreResult<ObserverId> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                if self
                    .server
                    .players
                    .get(player_id)
                    .is_some_and(|player| player.identity.is_some())
                {
                    return Err(ChunkStoreError::InvalidData(
                        "cannot demote an identified local player to an observer".to_owned(),
                    ));
                }
                self.server.remove_player(player_id);
            }
            LocalRealmSessionRole::Observer(observer_id) => {
                self.server.remove_observer(observer_id)?;
            }
        }
        let observer_id = self.server.add_observer(dimension, view, simulation)?;
        self.role = LocalRealmSessionRole::Observer(observer_id);
        Ok(observer_id)
    }

    pub fn promote_observer_to_player(&mut self) -> ChunkStoreResult<ServerPlayerId> {
        self.promote_observer_to_player_with_identity_load(false)
    }

    pub fn promote_observer_to_player_blocking(&mut self) -> ChunkStoreResult<ServerPlayerId> {
        self.promote_observer_to_player_with_identity_load(true)
    }

    pub fn demote_player_to_observer(&mut self) -> ChunkStoreResult<ObserverId> {
        self.demote_player_to_observer_with_persistence_flush(false)
    }

    pub fn demote_player_to_observer_blocking(&mut self) -> ChunkStoreResult<ObserverId> {
        self.demote_player_to_observer_with_persistence_flush(true)
    }

    /// Host-only deterministic mutation used by the retained-preview smoke.
    /// This is not a client command and grants the observer no gameplay
    /// interaction authority.
    pub fn debug_break_observed_block(&mut self, pos: BlockPos) -> ChunkStoreResult<bool> {
        let LocalRealmSessionRole::Observer(observer_id) = self.role else {
            return Err(ChunkStoreError::InvalidData(
                "debug observed-world mutation requires an observer session".to_owned(),
            ));
        };
        self.activate_observer_dimension(observer_id)?;
        if !self.chunk_tracking.source_tracks_chunk(
            DimensionInterestSource::Observer(observer_id),
            pos.chunk_pos(),
        ) {
            return Err(ChunkStoreError::InvalidData(
                "debug observed-world mutation lies outside observer interest".to_owned(),
            ));
        }
        if !self.world_behavior_profile.allows_player_break() {
            return Ok(false);
        }
        Ok(self.server.set_block_debug(pos, AIR_BLOCK_STATE_ID))
    }

    fn demote_player_to_observer_with_persistence_flush(
        &mut self,
        flush_persistence: bool,
    ) -> ChunkStoreResult<ObserverId> {
        let LocalRealmSessionRole::Player(player_id) = self.role else {
            return self
                .observer_id()
                .ok_or_else(|| ChunkStoreError::InvalidData("local session has no role".into()));
        };
        self.server.activate_player_dimension(player_id)?;
        let dimension = self
            .server
            .players
            .dimension(player_id)
            .cloned()
            .ok_or_else(|| unknown_player_error(player_id))?;
        let view = self
            .server
            .chunk_tracking
            .accepted_view(player_id)
            .cloned()
            .ok_or_else(|| {
                ChunkStoreError::InvalidData(
                    "cannot demote a local player before its chunk view is accepted".to_owned(),
                )
            })?;
        self.pending_player_identity = self
            .server
            .players
            .get(player_id)
            .and_then(|player| player.identity.clone());
        self.server.save_player_record(player_id)?;
        if flush_persistence {
            self.server.scheduler.flush_persistence()?;
        }
        self.server.remove_player(player_id);
        let observer_id = self.server.add_observer(
            dimension,
            view,
            ObserverSimulationInterest::BlockAndEntityTicking,
        )?;
        self.role = LocalRealmSessionRole::Observer(observer_id);
        Ok(observer_id)
    }

    fn promote_observer_to_player_with_identity_load(
        &mut self,
        blocking_identity_load: bool,
    ) -> ChunkStoreResult<ServerPlayerId> {
        let LocalRealmSessionRole::Observer(observer_id) = self.role else {
            return Ok(self.player_id());
        };
        let dimension = self
            .server
            .observer_dimension(observer_id)
            .cloned()
            .ok_or_else(|| unknown_observer_error(observer_id))?;
        let view = self.server.activate_dimension(&dimension).and_then(|_| {
            self.server
                .chunk_tracking
                .accepted_observer_view(observer_id)
                .cloned()
                .ok_or_else(|| unknown_observer_error(observer_id))
        })?;
        self.server.remove_observer(observer_id)?;
        let player_id = self.server.add_player_in_dimension(dimension)?;
        self.role = LocalRealmSessionRole::Player(player_id);
        if let Some(identity) = self.pending_player_identity.take() {
            if blocking_identity_load {
                self.server
                    .configure_player_identity_blocking(player_id, identity)?;
            } else {
                self.server.configure_player_identity(player_id, identity)?;
            }
        }
        let updates = self
            .server
            .try_handle_command_for_player(player_id, ClientCommand::SetChunkView(view))?;
        for update in updates {
            self.server
                .chunk_tracking
                .queue_update_for_player(player_id, update);
        }
        Ok(player_id)
    }

    pub fn handle_command(&mut self, command: ClientCommand) -> Vec<ServerUpdate> {
        self.try_handle_command(command)
            .expect("local realm session command failed")
    }

    pub fn try_handle_command(
        &mut self,
        command: ClientCommand,
    ) -> ChunkStoreResult<Vec<ServerUpdate>> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => self
                .server
                .try_handle_command_for_player(player_id, command),
            LocalRealmSessionRole::Observer(observer_id) => match command {
                ClientCommand::SetChunkView(view) => {
                    self.server.set_observer_interest(
                        observer_id,
                        view,
                        ObserverSimulationInterest::BlockAndEntityTicking,
                    )?;
                    self.server.try_drain_updates_for_observer(observer_id)
                }
                ClientCommand::KeepAlive { .. } => Ok(Vec::new()),
                ClientCommand::Disconnect(_) => {
                    self.server.remove_observer(observer_id)?;
                    Ok(Vec::new())
                }
                command => Err(ChunkStoreError::InvalidData(format!(
                    "non-player observer cannot issue gameplay command {command:?}"
                ))),
            },
        }
    }

    pub fn poll(&mut self) -> Vec<ServerUpdate> {
        self.try_poll().expect("local realm session poll failed")
    }

    pub fn try_poll(&mut self) -> ChunkStoreResult<Vec<ServerUpdate>> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => self.server.try_poll_for_player(player_id),
            LocalRealmSessionRole::Observer(observer_id) => {
                let dimension = self
                    .server
                    .observer_dimension(observer_id)
                    .cloned()
                    .ok_or_else(|| unknown_observer_error(observer_id))?;
                self.server.activate_dimension(&dimension)?;
                let events = self.server.scheduler.poll()?;
                self.server.route_scheduler_events(events)?;
                self.server.try_drain_updates_for_observer(observer_id)
            }
        }
    }

    pub fn try_drain_updates(&mut self) -> ChunkStoreResult<Vec<ServerUpdate>> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                self.server.try_drain_updates_for_player(player_id)
            }
            LocalRealmSessionRole::Observer(observer_id) => {
                self.server.try_drain_updates_for_observer(observer_id)
            }
        }
    }

    pub fn tick(&mut self) -> Vec<ServerUpdate> {
        self.try_tick().expect("local realm session tick failed")
    }

    pub fn try_tick(&mut self) -> ChunkStoreResult<Vec<ServerUpdate>> {
        Ok(self.try_simulation_tick_report()?.updates)
    }

    pub fn tick_report(&mut self) -> ServerTickReport {
        self.try_tick_report()
            .expect("local realm session tick report failed")
    }

    pub fn try_tick_report(&mut self) -> ChunkStoreResult<ServerTickReport> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => self
                .server
                .try_tick_report_for_target(CommandTarget::Player(player_id)),
            LocalRealmSessionRole::Observer(observer_id) => {
                self.activate_observer_dimension(observer_id)?;
                let mut report = self.server.try_tick_report_global()?;
                report.updates = self.server.try_drain_updates_for_observer(observer_id)?;
                Ok(report)
            }
        }
    }

    pub fn simulation_tick_report(&mut self) -> ServerSimulationTickReport {
        self.try_simulation_tick_report()
            .expect("local realm session simulation tick failed")
    }

    pub fn try_simulation_tick_report(&mut self) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.try_simulation_tick_report_with_physics_steps_and_step_dt(
            DEFAULT_PHYSICS_STEPS_PER_GAMEPLAY_TICK,
            DEFAULT_PHYSICS_STEP_DT_SECONDS,
        )
    }

    pub(crate) fn try_closed_wildlife_ecology_tick(
        &mut self,
        entity_ticking_chunks: &[ChunkPos],
    ) -> ChunkStoreResult<()> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                let dimension = self
                    .server
                    .players
                    .get(player_id)
                    .map(|player| player.dimension.clone())
                    .ok_or_else(|| unknown_player_error(player_id))?;
                self.server.activate_dimension(&dimension)?;
            }
            LocalRealmSessionRole::Observer(observer_id) => {
                self.activate_observer_dimension(observer_id)?;
            }
        }
        self.server
            .try_closed_wildlife_ecology_tick(entity_ticking_chunks)
    }

    /// Advances one gameplay tick while allowing a host-owned cadence driver
    /// to schedule physics independently.
    pub fn try_simulation_tick_report_with_physics_steps(
        &mut self,
        physics_steps: u32,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        self.try_simulation_tick_report_with_physics_steps_and_step_dt(
            physics_steps,
            DEFAULT_PHYSICS_STEP_DT_SECONDS,
        )
    }

    /// Advances one gameplay tick with host-selected physics work and step
    /// duration.
    pub fn try_simulation_tick_report_with_physics_steps_and_step_dt(
        &mut self,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerSimulationTickReport> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => self
                .server
                .try_simulation_tick_report_for_target_with_physics_steps(
                    CommandTarget::Player(player_id),
                    physics_steps,
                    physics_step_dt_seconds,
                ),
            LocalRealmSessionRole::Observer(observer_id) => {
                self.activate_observer_dimension(observer_id)?;
                let mut report = self
                    .server
                    .try_simulation_tick_report_global_with_physics_steps(
                        physics_steps,
                        physics_step_dt_seconds,
                    )?;
                report.updates = self.server.try_drain_updates_for_observer(observer_id)?;
                Ok(report)
            }
        }
    }

    #[allow(dead_code)]
    pub(crate) fn try_physics_step_report(
        &mut self,
        physics_steps: u32,
    ) -> ChunkStoreResult<ServerPhysicsStepReport> {
        self.try_physics_step_report_with_step_dt(physics_steps, DEFAULT_PHYSICS_STEP_DT_SECONDS)
    }

    /// Advances host-scheduled physics steps without advancing gameplay.
    pub fn try_physics_step_report_with_step_dt(
        &mut self,
        physics_steps: u32,
        physics_step_dt_seconds: f64,
    ) -> ChunkStoreResult<ServerPhysicsStepReport> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                self.server.try_physics_step_report_for_player_with_step_dt(
                    player_id,
                    physics_steps,
                    physics_step_dt_seconds,
                )
            }
            LocalRealmSessionRole::Observer(observer_id) => {
                self.activate_observer_dimension(observer_id)?;
                let mut report = self.server.try_physics_step_report_global_with_step_dt(
                    physics_steps,
                    physics_step_dt_seconds,
                )?;
                report.updates = self.server.try_drain_updates_for_observer(observer_id)?;
                Ok(report)
            }
        }
    }

    pub fn view_readiness_snapshot(&self) -> Option<ChunkLoadingProgressSnapshot> {
        match self.role {
            LocalRealmSessionRole::Player(player_id) => {
                self.server.view_readiness_snapshot(player_id)
            }
            LocalRealmSessionRole::Observer(observer_id) => {
                let dimension = self.server.observer_dimension(observer_id)?;
                let runtime = self.server.dimension_runtime(dimension)?;
                let view = runtime.chunk_tracking.accepted_observer_view(observer_id)?;
                Some(runtime.scheduler.view_readiness_snapshot(view))
            }
        }
    }

    fn activate_observer_dimension(&mut self, observer_id: ObserverId) -> ChunkStoreResult<()> {
        let dimension = self
            .server
            .observer_dimension(observer_id)
            .cloned()
            .ok_or_else(|| unknown_observer_error(observer_id))?;
        self.server.activate_dimension(&dimension)
    }

    #[cfg(test)]
    pub(crate) fn player(&self) -> &ServerPlayerState {
        self.server
            .players
            .get(self.player_id())
            .map(|player| &player.state)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn player_mut(&mut self) -> &mut ServerPlayerState {
        let player_id = self.player_id();
        self.server
            .players
            .get_mut(player_id)
            .map(|player| &mut player.state)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn inventory(&self) -> &ServerInventory {
        self.server
            .players
            .get(self.player_id())
            .map(|player| &player.inventory)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn inventory_mut(&mut self) -> &mut ServerInventory {
        let player_id = self.player_id();
        self.server
            .players
            .get_mut(player_id)
            .map(|player| &mut player.inventory)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn total_experience(&self) -> u64 {
        self.server
            .players
            .get(self.player_id())
            .map(|player| player.total_experience)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn player_statistics(&self) -> &PlayerStatistics {
        self.server
            .players
            .get(self.player_id())
            .map(|player| &player.statistics)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn player_vitals(&self) -> mclone_protocol::PlayerVitals {
        self.server
            .players
            .get(self.player_id())
            .map(|player| player.vitals)
            .expect("local realm session player must exist")
    }

    #[cfg(test)]
    pub(crate) fn pending_death_cause(&self) -> Option<mclone_protocol::PlayerDamageCause> {
        self.server
            .players
            .get(self.player_id())
            .and_then(|player| player.pending_death_cause)
    }

    #[cfg(test)]
    pub(crate) fn resume_record(&self) -> Option<&PlayerRecord> {
        self.server
            .players
            .get(self.player_id())
            .and_then(|player| player.resume_record.as_ref())
    }
}

impl std::ops::Deref for LocalRealmSession {
    type Target = RealmServer;

    fn deref(&self) -> &Self::Target {
        &self.server
    }
}

impl std::ops::DerefMut for LocalRealmSession {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.server
    }
}

impl CommandTarget {
    const fn player_id(self) -> ServerPlayerId {
        match self {
            Self::Player(player_id) => player_id,
        }
    }
}

fn command_is_allowed_during_dead_lifecycle(command: &ClientCommand) -> bool {
    matches!(
        command,
        ClientCommand::SetChunkView(_)
            | ClientCommand::AcceptTeleport(_)
            | ClientCommand::SetPlayerAppearance(_)
            | ClientCommand::KeepAlive { .. }
            | ClientCommand::Respawn
            | ClientCommand::Disconnect(_)
    )
}

fn next_nonzero_sequence(current: u32) -> u32 {
    let next = current.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

fn player_life_state(player: &crate::players::ServerPlayerEntry) -> PlayerLifeState {
    PlayerLifeState::new(player.life_epoch, player.vitals, player.pending_death_cause)
        .expect("server player lifecycle state must remain internally consistent")
}

fn unknown_player_error(player_id: ServerPlayerId) -> ChunkStoreError {
    ChunkStoreError::InvalidData(format!("unknown server player {player_id}"))
}

fn unknown_observer_error(observer_id: ObserverId) -> ChunkStoreError {
    ChunkStoreError::InvalidData(format!(
        "unknown dimension observer {}",
        observer_id.as_u64()
    ))
}

fn raw_block_id_from_block_state(block_state: BlockStateId) -> Option<RawBlockId> {
    RawBlockId::try_from(block_state.0).ok()
}

const fn wildlife_habitat_source(profile: WorldGenerationProfile) -> WildlifeHabitatSource {
    match profile {
        WorldGenerationProfile::McloneOverworldV1 => WildlifeHabitatSource::McloneOverworldV1,
        WorldGenerationProfile::McloneOverworldV2 => WildlifeHabitatSource::McloneOverworldV2,
        WorldGenerationProfile::McloneOverworldV3 => WildlifeHabitatSource::McloneOverworldV3,
        WorldGenerationProfile::Overworld
        | WorldGenerationProfile::FlatGrassV1
        | WorldGenerationProfile::SmallIslandV1
        | WorldGenerationProfile::TopologyProbeV1
        | WorldGenerationProfile::AlphaV1 { .. }
        | WorldGenerationProfile::BetaV1
        | WorldGenerationProfile::AuthoredOnly { .. } => WildlifeHabitatSource::PublishedBlocks,
    }
}

fn player_record_key(profile_id: PlayerProfileId) -> PlayerRecordKey {
    PlayerRecordKey::from_profile_id(profile_id)
}

fn chunk_pos_for_player_position(position: Vec3d) -> ChunkPos {
    ChunkPos::new(
        block_to_chunk_coord(position.x.floor() as i32),
        block_to_chunk_coord(position.z.floor() as i32),
    )
}

fn homestead_marker_persistent_id(
    bytes: [u8; 16],
    index: u8,
) -> ChunkStoreResult<EntityPersistentId> {
    let most = u64::from_be_bytes(bytes[..8].try_into().expect("fixed persistent id prefix"));
    let base_least = u64::from_be_bytes(bytes[8..].try_into().expect("fixed persistent id suffix"));
    let least = base_least.checked_add(u64::from(index)).ok_or_else(|| {
        ChunkStoreError::InvalidData("intro homestead resident persistent id overflow".to_owned())
    })?;
    Ok(EntityPersistentId::new(most, least))
}

fn homestead_resident_y_rot_degrees(index: u8) -> f32 {
    const ROTATIONS: [f32; 4] = [0.0, 180.0, -90.0, 90.0];
    ROTATIONS[usize::from(index) % ROTATIONS.len()]
}

fn player_record_is_usable(record: &PlayerRecord) -> bool {
    record.codec_version == crate::persistence::PLAYER_RECORD_VERSION
        && record.position.is_finite()
        && record.y_rot_degrees.is_finite()
        && record.x_rot_degrees.is_finite()
        && mclone_protocol::PlayerVitals::new(
            record.health,
            mclone_protocol::DEFAULT_PLAYER_MAX_HEALTH,
        )
        .is_ok()
        && (record.health == 0.0) == record.pending_death_cause.is_some()
}

fn player_record_from_entry(
    player: &mut crate::players::ServerPlayerEntry,
) -> Option<PlayerRecord> {
    let identity = player.identity.as_ref()?;
    let revision = player.player_record_revision.saturating_add(1);
    player.player_record_revision = revision;
    if !player.state.has_accepted_position() {
        let mut record = player.resume_record.clone()?;
        record.revision = revision;
        record.last_known_name = identity.display_name.clone();
        record.dimension = player.dimension.clone();
        record.selected_hotbar_slot = player.inventory.selected_hotbar_slot();
        record.inventory = player.inventory.item_stacks();
        record.total_experience = player.total_experience;
        record.statistics = player.statistics.clone();
        record.mallard_field_guide = player.mallard_field_guide;
        record.deer_field_guide = player.deer_field_guide;
        record.bee_field_guide = player.bee_field_guide;
        record.rabbit_field_guide = player.rabbit_field_guide;
        record.health = player.vitals.health();
        record.pending_death_cause = player.pending_death_cause;
        return Some(record);
    }
    player_record_from_current_state_with_revision(player, revision)
}

fn player_record_from_current_state(
    player: &mut crate::players::ServerPlayerEntry,
) -> Option<PlayerRecord> {
    player.identity.as_ref()?;
    let revision = player.player_record_revision.saturating_add(1);
    player.player_record_revision = revision;
    player_record_from_current_state_with_revision(player, revision)
}

fn player_record_from_current_state_with_revision(
    player: &crate::players::ServerPlayerEntry,
    revision: u64,
) -> Option<PlayerRecord> {
    let identity = player.identity.as_ref()?;
    Some(PlayerRecord {
        player: player_record_key(identity.profile_id),
        codec_version: crate::persistence::PLAYER_RECORD_VERSION,
        revision,
        last_known_name: identity.display_name.clone(),
        dimension: player.dimension.clone(),
        position: player.state.position(),
        y_rot_degrees: player.state.y_rot_degrees(),
        x_rot_degrees: player.state.x_rot_degrees(),
        on_ground: player.state.on_ground(),
        selected_hotbar_slot: player.inventory.selected_hotbar_slot(),
        inventory: player.inventory.item_stacks(),
        total_experience: player.total_experience,
        statistics: player.statistics.clone(),
        mallard_field_guide: player.mallard_field_guide,
        deer_field_guide: player.deer_field_guide,
        bee_field_guide: player.bee_field_guide,
        rabbit_field_guide: player.rabbit_field_guide,
        health: player.vitals.health(),
        pending_death_cause: player.pending_death_cause,
    })
}

#[cfg(feature = "physics-engine")]
#[derive(Clone, Copy, Debug, PartialEq)]
struct DebugPhysicsCubeLaunch {
    position: Vec3d,
    velocity: Vec3d,
}

#[cfg(feature = "physics-engine")]
fn debug_physics_cube_launch(
    player_position: Vec3d,
    y_rot_degrees: f32,
    x_rot_degrees: f32,
) -> DebugPhysicsCubeLaunch {
    let direction = look_direction_from_rot(y_rot_degrees, x_rot_degrees);
    DebugPhysicsCubeLaunch {
        position: player_position
            .add(Vec3d::new(0.0, DEBUG_PHYSICS_CUBE_EYE_HEIGHT, 0.0))
            .add(direction.scale(DEBUG_PHYSICS_CUBE_SPAWN_DISTANCE)),
        velocity: direction.scale(DEBUG_PHYSICS_CUBE_LAUNCH_SPEED),
    }
}

#[cfg(feature = "physics-engine")]
fn debug_physics_cube_entity_pose(
    pose: mclone_physics::PhysicsBodyPose,
) -> (Vec3d, f32, f32, EntityRotation) {
    let position = pose
        .position
        .add(Vec3d::new(0.0, -DEBUG_PHYSICS_CUBE_HALF_EXTENT, 0.0));
    let forward = rotate_debug_physics_vector(pose.rotation, Vec3d::new(0.0, 0.0, 1.0));
    let horizontal_len = (forward.x * forward.x + forward.z * forward.z).sqrt();
    let y_rot_degrees = (-forward.x).atan2(forward.z).to_degrees() as f32;
    let x_rot_degrees = (-forward.y).atan2(horizontal_len).to_degrees() as f32;
    (
        position,
        y_rot_degrees,
        x_rot_degrees,
        debug_physics_entity_rotation(pose.rotation),
    )
}

#[cfg(feature = "physics-engine")]
fn debug_physics_entity_rotation(rotation: mclone_physics::PhysicsRotation) -> EntityRotation {
    let len_sqr = rotation.x * rotation.x
        + rotation.y * rotation.y
        + rotation.z * rotation.z
        + rotation.w * rotation.w;
    if !len_sqr.is_finite() || len_sqr <= f64::EPSILON {
        return EntityRotation::IDENTITY;
    }
    let inv_len = len_sqr.sqrt().recip();
    EntityRotation {
        x: (rotation.x * inv_len) as f32,
        y: (rotation.y * inv_len) as f32,
        z: (rotation.z * inv_len) as f32,
        w: (rotation.w * inv_len) as f32,
    }
}

#[cfg(feature = "physics-engine")]
fn rotate_debug_physics_vector(rotation: mclone_physics::PhysicsRotation, vector: Vec3d) -> Vec3d {
    let len_sqr = rotation.x * rotation.x
        + rotation.y * rotation.y
        + rotation.z * rotation.z
        + rotation.w * rotation.w;
    if !len_sqr.is_finite() || len_sqr <= f64::EPSILON {
        return vector;
    }
    let inv_len = len_sqr.sqrt().recip();
    let qx = rotation.x * inv_len;
    let qy = rotation.y * inv_len;
    let qz = rotation.z * inv_len;
    let qw = rotation.w * inv_len;
    let tx = 2.0 * (qy * vector.z - qz * vector.y);
    let ty = 2.0 * (qz * vector.x - qx * vector.z);
    let tz = 2.0 * (qx * vector.y - qy * vector.x);
    Vec3d::new(
        vector.x + qw * tx + (qy * tz - qz * ty),
        vector.y + qw * ty + (qz * tx - qx * tz),
        vector.z + qw * tz + (qx * ty - qy * tx),
    )
}

fn look_direction_from_rot(y_rot_degrees: f32, x_rot_degrees: f32) -> Vec3d {
    let yaw = f64::from(y_rot_degrees).to_radians();
    let pitch = f64::from(x_rot_degrees).to_radians();
    let pitch_cos = pitch.cos();
    Vec3d::new(-yaw.sin() * pitch_cos, -pitch.sin(), yaw.cos() * pitch_cos)
}

fn deer_attack_line_of_sight<F>(
    from: Vec3d,
    to: Vec3d,
    target_fraction: f64,
    mut block_at: F,
) -> bool
where
    F: FnMut(BlockPos) -> Option<RawBlockId>,
{
    let endpoint = from.add(to.subtract(from).scale(target_fraction));
    let delta = endpoint.subtract(from);
    let distance = delta.length_sqr().sqrt();
    let step_count = (distance / 0.1).ceil() as u32;
    if step_count == 0 {
        return true;
    }
    for step in 1..step_count {
        let point = from.add(delta.scale(f64::from(step) / f64::from(step_count)));
        let pos = BlockPos::containing(point);
        let Some(block) = block_at(pos) else {
            return false;
        };
        if block_collision_aabb(BlockStateId(u32::from(block)), pos)
            .is_some_and(|bounds| bounds.contains(point))
        {
            return false;
        }
    }
    true
}

fn runtime_chunk_target_status(scheduler: &ChunkScheduler) -> mclone_core::ChunkStatus {
    if scheduler.lighting_enabled() {
        mclone_core::ChunkStatus::Light
    } else {
        mclone_core::ChunkStatus::Features
    }
}

fn save_dirty_dimension_runtime(
    runtime: &mut DimensionRuntime,
    simulation_tick: u64,
) -> ChunkStoreResult<usize> {
    let block_ticks = &runtime.block_ticks;
    let liquid_ticks = &runtime.liquid_ticks;
    let entities = &runtime.entities;
    let dirty_entity_chunks = &runtime.dirty_entity_chunks;
    let mut chunk_record_builder = |snapshot: &ChunkSnapshot| {
        chunk_record_with_live_ticks(snapshot, block_ticks, liquid_ticks, simulation_tick)
    };
    let mut entity_record_builder = |pos: ChunkPos, revision: u64| {
        entity_chunk_record_for_persistence(entities, dirty_entity_chunks, pos, revision)
    };
    let mut queued = runtime.scheduler.save_dirty_chunks_with_record_builders(
        &mut chunk_record_builder,
        &mut entity_record_builder,
    )?;
    runtime.dirty_entity_chunks.clear();
    if runtime.deer_population.is_dirty() {
        let record = runtime.deer_population.saved_record()?;
        let revision = record.revision;
        match runtime.scheduler.save_saved_data_blocking(record)? {
            StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {
                runtime.deer_population.mark_saved(revision);
                queued = queued.saturating_add(1);
            }
            StoreWriteOutcome::SkippedCachePressure | StoreWriteOutcome::SkippedOnClose => {}
        }
    }
    if runtime.wildlife_resources.is_dirty() {
        let record = runtime.wildlife_resources.saved_record()?;
        let revision = record.revision;
        match runtime.scheduler.save_saved_data_blocking(record)? {
            StoreWriteOutcome::Written | StoreWriteOutcome::Superseded => {
                runtime.wildlife_resources.mark_saved(revision);
                queued = queued.saturating_add(1);
            }
            StoreWriteOutcome::SkippedCachePressure | StoreWriteOutcome::SkippedOnClose => {}
        }
    }
    Ok(queued)
}

fn chunk_record_with_live_ticks(
    snapshot: &ChunkSnapshot,
    block_ticks: &BlockTickList,
    liquid_ticks: &FluidTickList,
    simulation_tick: u64,
) -> ChunkRecord {
    ChunkRecord::from_snapshot(snapshot.clone())
        .with_scheduled_block_ticks(
            block_ticks.scheduled_chunk_tick_records(snapshot.pos, simulation_tick),
        )
        .with_scheduled_fluid_ticks(
            liquid_ticks.scheduled_chunk_tick_records(snapshot.pos, simulation_tick),
        )
}

fn entity_chunk_record_for_persistence(
    entities: &ServerEntityStore,
    dirty_entity_chunks: &BTreeSet<ChunkPos>,
    pos: ChunkPos,
    revision: u64,
) -> Option<EntityChunkRecord> {
    if dirty_entity_chunks.contains(&pos) || entities.has_persistent_entities_in_chunk(pos) {
        Some(entities.entity_chunk_record(pos, revision))
    } else {
        None
    }
}

fn natural_spawn_tick_seed(world_seed: i64, game_time: u64) -> i64 {
    world_seed
        .wrapping_mul(31)
        .wrapping_add((game_time as i64).wrapping_mul(NATURAL_SPAWN_TICK_SEED_MULTIPLIER))
        .wrapping_add(0x5DEECE66D)
}

fn initial_wildlife_y_rot_degrees(anchor_x: i32, anchor_z: i32, member_index: usize) -> f32 {
    let member_index = i64::try_from(member_index).unwrap_or(i64::MAX);
    (i64::from(anchor_x)
        .wrapping_mul(31)
        .wrapping_add(i64::from(anchor_z).wrapping_mul(17))
        .wrapping_add(member_index.wrapping_mul(97))
        .rem_euclid(360)) as f32
}

fn current_unix_millis() -> u64 {
    #[cfg(target_arch = "wasm32")]
    {
        js_sys::Date::now().max(0.0) as u64
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

fn fresh_realm_id() -> RealmId {
    RealmId::new(*uuid::Uuid::new_v4().as_bytes()).expect("UUID v4 must be non-nil")
}

fn validate_world_metadata(
    metadata: &WorldMetadata,
    requested_seed: i64,
    requested_generation: WorldGenerationProfile,
    requested_starter_content: StarterContentDescriptor,
    requested_behavior: WorldBehaviorProfile,
) -> ChunkStoreResult<()> {
    metadata
        .world_generation_profile
        .validate_availability()
        .map_err(ChunkStoreError::InvalidData)?;
    if metadata.seed != requested_seed {
        return Err(ChunkStoreError::InvalidData(format!(
            "world seed mismatch: stored {}, requested {requested_seed}",
            metadata.seed
        )));
    }
    if metadata.world_generation_profile != requested_generation {
        return Err(ChunkStoreError::InvalidData(format!(
            "world generation profile mismatch: stored {}, requested {}",
            metadata.world_generation_profile.label(),
            requested_generation.label()
        )));
    }
    if metadata.starter_content != requested_starter_content {
        return Err(ChunkStoreError::InvalidData(format!(
            "starter content mismatch: stored {}, requested {}",
            metadata.starter_content.id(),
            requested_starter_content.id()
        )));
    }
    if metadata.world_behavior_profile != requested_behavior {
        return Err(ChunkStoreError::InvalidData(format!(
            "world behavior profile mismatch: stored {}, requested {}",
            metadata.world_behavior_profile.label(),
            requested_behavior.label()
        )));
    }
    Ok(())
}

fn validate_civil_day_tick(day_tick: u32) -> Result<(), CivilTimeMutationError> {
    if u64::from(day_tick) >= mclone_core::time::DAY_LENGTH_TICKS {
        return Err(CivilTimeMutationError::DayTickOutOfRange { day_tick });
    }
    Ok(())
}

fn next_morning_civil_time(day_time: u64) -> Result<u64, CivilTimeMutationError> {
    let day_length = mclone_core::time::DAY_LENGTH_TICKS;
    let day_start = day_time - day_time % day_length;
    day_start
        .checked_add(day_length)
        .ok_or(CivilTimeMutationError::ArithmeticOverflow)
}

fn is_sleep_window(day_time: u64) -> bool {
    let day_tick = (day_time % mclone_core::time::DAY_LENGTH_TICKS) as u32;
    day_tick >= SLEEP_START_DAY_TICK
}

fn snap_sleeping_mat_yaw(y_rot_degrees: f32) -> f32 {
    (y_rot_degrees / 90.0).round() * 90.0
}

fn run_noop_simulation_phase(chunks: &[ChunkPos]) -> usize {
    chunks.iter().fold(0, |count, _pos| count + 1)
}

#[cfg(test)]
mod tests;
