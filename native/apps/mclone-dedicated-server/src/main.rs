mod connection;
mod dedicated_smoke;
mod session;
mod websocket_connection;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::net::TcpListener;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use mclone_core::{AxisTopology, HorizontalTopology};
use mclone_protocol::{DisconnectReason, DisconnectReasonCode, PROTOCOL_VERSION};
use mclone_server::{
    RealmServer, SimulationCadence, SimulationCadenceConfig, WorldGenerationProfile,
};

use crate::connection::{
    DedicatedConnectionId, DedicatedNetwork, DedicatedNetworkEvent, DedicatedOutboundQueueMetrics,
};
use crate::session::{
    DedicatedCommandOutcome, DedicatedLivenessAction, DedicatedSession, DedicatedSessionDiagnostics,
};

const DEFAULT_LISTEN_ADDR: &str = "127.0.0.1:25565";
const DEFAULT_SEED: i64 = 12345;
const DEFAULT_WORLD_ROOT: &str = "worlds";
const DEFAULT_WORLD_NAME: &str = "world";
const AUTOSAVE_INTERVAL_GAMEPLAY_TICKS: u64 = 6_000;

#[cfg(test)]
static DEDICATED_NETWORK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn main() -> Result<()> {
    env_logger::init();
    run_server(Cli::parse(std::env::args().skip(1))?)
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Cli {
    listen: String,
    listen_ws: Option<String>,
    seed: i64,
    world_generation_profile: WorldGenerationProfile,
    world_topology: HorizontalTopology,
    enable_udp: bool,
    serve_once: bool,
    multi_client_smoke: bool,
    world: DedicatedWorldSelection,
}

impl Default for Cli {
    fn default() -> Self {
        Self {
            listen: DEFAULT_LISTEN_ADDR.to_owned(),
            listen_ws: None,
            seed: DEFAULT_SEED,
            world_generation_profile: WorldGenerationProfile::McloneOverworldV1,
            world_topology: HorizontalTopology::UNBOUNDED,
            enable_udp: true,
            serve_once: false,
            multi_client_smoke: false,
            world: DedicatedWorldSelection::Transient,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum DedicatedWorldSelection {
    Transient,
    Persistent { dir: PathBuf },
}

impl DedicatedWorldSelection {
    fn is_persistent(&self) -> bool {
        matches!(self, Self::Persistent { .. })
    }

    fn description(&self) -> String {
        match self {
            Self::Transient => "transient".to_owned(),
            Self::Persistent { dir } => format!("persistent {}", dir.display()),
        }
    }
}

impl Cli {
    fn parse(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut cli = Self::default();
        let mut args = args.into_iter();
        let mut explicit_transient = false;
        let mut world_dir: Option<PathBuf> = None;
        let mut world_root: Option<PathBuf> = None;
        let mut world_name: Option<String> = None;

        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--listen" => {
                    cli.listen = args.next().context("--listen requires HOST:PORT")?;
                }
                "--listen-ws" => {
                    cli.listen_ws = Some(args.next().context("--listen-ws requires HOST:PORT")?);
                }
                "--seed" => {
                    cli.seed = parse_i64_arg("--seed", args.next())?;
                }
                "--generation-profile" => {
                    let value = args.next().context(
                        "--generation-profile requires overworld, flat-grass-v1, small-island-v1, mclone-overworld-v1, topology-probe-v1, alpha-v1, alpha-v1-winter, beta-v1, or authored-only",
                    )?;
                    cli.world_generation_profile =
                        WorldGenerationProfile::parse_available_label(&value)
                            .map_err(anyhow::Error::msg)?;
                }
                "--world-topology" => {
                    let value = args.next().context(
                        "--world-topology requires plane, cylinder-x, or cylinder-x:<period-chunks>",
                    )?;
                    cli.world_topology = parse_world_topology_arg("--world-topology", &value)?;
                }
                "--serve-once" => {
                    cli.serve_once = true;
                }
                "--disable-udp" => {
                    cli.enable_udp = false;
                }
                "--multi-client-smoke" => {
                    cli.multi_client_smoke = true;
                }
                "--transient" => {
                    explicit_transient = true;
                }
                "--world-dir" => {
                    world_dir = Some(PathBuf::from(
                        args.next().context("--world-dir requires PATH")?,
                    ));
                }
                "--world-root" => {
                    world_root = Some(PathBuf::from(
                        args.next().context("--world-root requires PATH")?,
                    ));
                }
                "--world-name" => {
                    world_name = Some(parse_world_name_arg(
                        "--world-name",
                        args.next().context("--world-name requires NAME")?,
                    )?);
                }
                "--help" | "-h" => {
                    print_help();
                    std::process::exit(0);
                }
                _ => bail!("unknown argument `{arg}`; pass --help for usage"),
            }
        }

        cli.world = resolve_world_selection(explicit_transient, world_dir, world_root, world_name)?;
        Ok(cli)
    }
}

fn resolve_world_selection(
    explicit_transient: bool,
    world_dir: Option<PathBuf>,
    world_root: Option<PathBuf>,
    world_name: Option<String>,
) -> Result<DedicatedWorldSelection> {
    if explicit_transient && (world_dir.is_some() || world_root.is_some() || world_name.is_some()) {
        bail!("--transient cannot be combined with persistent world arguments");
    }
    if world_dir.is_some() && (world_root.is_some() || world_name.is_some()) {
        bail!("--world-dir cannot be combined with --world-root or --world-name");
    }
    if explicit_transient {
        return Ok(DedicatedWorldSelection::Transient);
    }
    if let Some(dir) = world_dir {
        return Ok(DedicatedWorldSelection::Persistent { dir });
    }
    if world_root.is_some() || world_name.is_some() {
        let root = world_root.unwrap_or_else(|| PathBuf::from(DEFAULT_WORLD_ROOT));
        let name = world_name.unwrap_or_else(|| DEFAULT_WORLD_NAME.to_owned());
        return Ok(DedicatedWorldSelection::Persistent {
            dir: root.join(name),
        });
    }
    Ok(DedicatedWorldSelection::Transient)
}

fn parse_world_name_arg(flag: &str, value: String) -> Result<String> {
    if value.is_empty() || value == "." || value == ".." {
        bail!("{flag} must be a non-empty world name");
    }
    if value.contains('/') || value.contains('\\') {
        bail!("{flag} must be a world name, not a path");
    }
    Ok(value)
}

fn parse_i64_arg(flag: &str, value: Option<String>) -> Result<i64> {
    let value = value.with_context(|| format!("{flag} requires a value"))?;
    value
        .parse::<i64>()
        .with_context(|| format!("{flag} requires a signed 64-bit integer, got `{value}`"))
}

fn parse_world_topology_arg(flag: &str, value: &str) -> Result<HorizontalTopology> {
    if matches!(value, "plane" | "unbounded" | "euclidean") {
        return Ok(HorizontalTopology::UNBOUNDED);
    }
    let period = if value == "cylinder-x" {
        32
    } else if let Some(period) = value.strip_prefix("cylinder-x:") {
        period
            .parse::<u32>()
            .with_context(|| format!("invalid X-cylinder period `{period}` for {flag}"))?
    } else {
        bail!("{flag} must be plane, cylinder-x, or cylinder-x:<period-chunks>, got `{value}`");
    };
    let topology =
        HorizontalTopology::new(AxisTopology::periodic(0, period), AxisTopology::Unbounded);
    topology
        .validate()
        .map_err(|error| anyhow::anyhow!("invalid {flag}: {error}"))?;
    Ok(topology)
}

fn world_topology_label(topology: HorizontalTopology) -> String {
    match (topology.x, topology.z) {
        (AxisTopology::Unbounded, AxisTopology::Unbounded) => "plane".to_owned(),
        (
            AxisTopology::Periodic {
                minimum_chunk: 0,
                period_chunks,
            },
            AxisTopology::Unbounded,
        ) => format!("cylinder-x:{period_chunks}"),
        _ => format!("{topology:?}"),
    }
}

fn print_help() {
    println!(
        "mclone-dedicated-server\n\n\
         Usage:\n\
           mclone-dedicated-server [--listen 127.0.0.1:25565] [--disable-udp] [--seed 12345] [--generation-profile overworld|flat-grass-v1|small-island-v1|mclone-overworld-v1|topology-probe-v1|alpha-v1|alpha-v1-winter|beta-v1|authored-only] [--world-topology plane|cylinder-x|cylinder-x:32] [--world-dir ./worlds/world] [--serve-once]\n\
           mclone-dedicated-server [--listen 127.0.0.1:25565] [--listen-ws 127.0.0.1:25566] [--seed 12345] [--world-root ./worlds] [--world-name world]\n\
           mclone-dedicated-server --multi-client-smoke [--seed 12345]\n\n\
         The server accepts persistent native TCP command streams from multiple clients and companion UDP pose traffic on the same numeric port. --disable-udp selects the reliable-only compatibility profile. --generation-profile authored-only makes absent chunks deterministic void instead of running overworld generation. --world-topology selects plane or a periodic X cylinder. --world-dir opens a persistent SQLite-backed world; --world-root/--world-name select a named world directory. Without a world argument, or with --transient, the server uses explicit transient storage. --listen-ws accepts browser clients into the same authoritative host as native peers. --serve-once is intended for loopback smokes and exits after the first connection closes."
    );
}

fn run_server(cli: Cli) -> Result<()> {
    if cli.multi_client_smoke {
        if cli.serve_once {
            bail!("--multi-client-smoke cannot be combined with --serve-once");
        }
        if cli.listen_ws.is_some() {
            bail!("--multi-client-smoke cannot be combined with --listen-ws");
        }
        if cli.listen != DEFAULT_LISTEN_ADDR {
            bail!("--multi-client-smoke binds its own ephemeral loopback listener");
        }
        if cli.world.is_persistent() {
            bail!("--multi-client-smoke cannot be combined with persistent world arguments");
        }
        let smoke_profile = WorldGenerationProfile::runtime_default();
        if cli.world_generation_profile != smoke_profile {
            bail!(
                "--multi-client-smoke requires --generation-profile {}",
                smoke_profile.label()
            );
        }
        if !cli.world_topology.is_unbounded() {
            bail!("--multi-client-smoke requires --world-topology plane");
        }
        return dedicated_smoke::run_multi_client_smoke(cli.seed);
    }

    let listener = TcpListener::bind(&cli.listen)
        .with_context(|| format!("failed to bind dedicated server to {}", cli.listen))?;
    let local_addr = listener
        .local_addr()
        .context("failed to read listen addr")?;
    println!(
        "mclone dedicated server listening on {local_addr} seed={} protocol {} world={} generation={} topology={}",
        cli.seed,
        PROTOCOL_VERSION,
        cli.world.description(),
        cli.world_generation_profile.label(),
        world_topology_label(cli.world_topology),
    );

    let mode = if cli.serve_once {
        ServerRunMode::ServeOnce
    } else {
        ServerRunMode::Forever
    };
    if let Some(listen_ws) = cli.listen_ws.as_deref() {
        return run_server_with_websocket(
            listener,
            listen_ws,
            cli.seed,
            cli.world_generation_profile,
            cli.world_topology,
            cli.world,
            mode,
            cli.enable_udp,
        );
    }
    run_server_loop_with_profile_and_topology(
        listener,
        cli.seed,
        cli.world_generation_profile,
        cli.world_topology,
        cli.world,
        mode,
        cli.enable_udp,
    )
}

fn open_dedicated_server(
    seed: i64,
    profile: WorldGenerationProfile,
    topology: HorizontalTopology,
    world: &DedicatedWorldSelection,
) -> Result<RealmServer> {
    profile
        .validate_topology(topology)
        .map_err(anyhow::Error::msg)?;
    let mut definition = mclone_server::DimensionDefinition::overworld(seed, profile);
    definition.topology = topology;
    let mut server = match world {
        DedicatedWorldSelection::Transient => {
            Ok(RealmServer::with_world_store_and_dimension_definition(
                definition.clone(),
                Box::<mclone_server::NullWorldStore>::default(),
            ))
        }
        DedicatedWorldSelection::Persistent { dir } => {
            RealmServer::try_with_threaded_sqlite_world_dir_dimension_definition(definition, dir)
                .with_context(|| format!("failed to open dedicated world at {}", dir.display()))
        }
    }?;
    if matches!(world, DedicatedWorldSelection::Persistent { .. }) {
        server
            .initialize_world_metadata_blocking()
            .context("failed to initialize authoritative world metadata")?;
    }
    Ok(server)
}

fn run_server_with_websocket(
    listener: TcpListener,
    listen_ws: &str,
    seed: i64,
    profile: WorldGenerationProfile,
    topology: HorizontalTopology,
    world: DedicatedWorldSelection,
    mode: ServerRunMode,
    enable_udp: bool,
) -> Result<()> {
    let ws_listener = TcpListener::bind(listen_ws)
        .with_context(|| format!("failed to bind dedicated websocket listener to {listen_ws}"))?;
    let ws_addr = ws_listener
        .local_addr()
        .context("failed to read websocket listen addr")?;
    println!("mclone dedicated websocket listening on ws://{ws_addr}");
    run_server_loop_with_listeners(
        listener,
        Some(ws_listener),
        seed,
        profile,
        topology,
        world,
        mode,
        enable_udp,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ServerRunMode {
    Forever,
    ServeOnce,
    #[cfg(test)]
    UntilDisconnects(usize),
}

#[cfg(test)]
fn run_server_loop(
    listener: TcpListener,
    seed: i64,
    world: DedicatedWorldSelection,
    mode: ServerRunMode,
) -> Result<()> {
    run_server_loop_with_profile(
        listener,
        seed,
        WorldGenerationProfile::Overworld,
        world,
        mode,
    )
}

fn run_server_loop_with_profile(
    listener: TcpListener,
    seed: i64,
    profile: WorldGenerationProfile,
    world: DedicatedWorldSelection,
    mode: ServerRunMode,
) -> Result<()> {
    run_server_loop_with_profile_and_topology(
        listener,
        seed,
        profile,
        HorizontalTopology::UNBOUNDED,
        world,
        mode,
        true,
    )
}

fn run_server_loop_with_profile_and_topology(
    listener: TcpListener,
    seed: i64,
    profile: WorldGenerationProfile,
    topology: HorizontalTopology,
    world: DedicatedWorldSelection,
    mode: ServerRunMode,
    enable_udp: bool,
) -> Result<()> {
    run_server_loop_with_listeners(
        listener, None, seed, profile, topology, world, mode, enable_udp,
    )
}

fn run_server_loop_with_listeners(
    listener: TcpListener,
    websocket_listener: Option<TcpListener>,
    seed: i64,
    profile: WorldGenerationProfile,
    topology: HorizontalTopology,
    world: DedicatedWorldSelection,
    mode: ServerRunMode,
    enable_udp: bool,
) -> Result<()> {
    let network =
        DedicatedNetwork::start_with_websocket_and_udp(listener, websocket_listener, enable_udp)?;
    let mut server = open_dedicated_server(seed, profile, topology, &world)?;
    let loop_result = run_server_loop_inner(network, &mut server, mode);
    let shutdown_result = server
        .shutdown_persistence()
        .context("failed to save and close dedicated world persistence");
    if let Err(error) = shutdown_result {
        if loop_result.is_err() {
            log::warn!("{error:#}");
            loop_result
        } else {
            Err(error)
        }
    } else {
        loop_result
    }
}

fn run_server_loop_inner(
    network: DedicatedNetwork,
    server: &mut RealmServer,
    mode: ServerRunMode,
) -> Result<()> {
    let mut sessions = BTreeMap::<DedicatedConnectionId, DedicatedSession>::new();
    let mut session_profiles =
        BTreeMap::<DedicatedConnectionId, mclone_protocol::PlayerProfileId>::new();
    let mut active_profiles =
        BTreeMap::<mclone_protocol::PlayerProfileId, DedicatedConnectionId>::new();
    let mut outbound = BTreeMap::<DedicatedConnectionId, connection::DedicatedOutbound>::new();
    let mut session_command_counts = BTreeMap::<DedicatedConnectionId, usize>::new();
    let mut summary = DedicatedServerSummary::default();
    let cadence_config = SimulationCadenceConfig::default();
    server
        .set_gameplay_rate_hz(cadence_config.gameplay_rate_hz)
        .context("failed to publish dedicated gameplay cadence")?;
    let host_interval = Duration::from_secs_f64(1.0 / f64::from(cadence_config.host_rate_hz));
    let mut cadence = SimulationCadence::new(cadence_config)
        .expect("default dedicated simulation cadence must be valid");
    let mut next_host_boundary = Instant::now();
    let mut pending_events = VecDeque::new();
    #[cfg(test)]
    let mut completed_connections = 0_usize;

    loop {
        let now = Instant::now();
        if now < next_host_boundary {
            if let Some(event) = network.recv_timeout(next_host_boundary - now)? {
                pending_events.push_back(event);
            }
            continue;
        }

        while let Some(event) = network.recv_timeout(Duration::ZERO)? {
            pending_events.push_back(event);
        }

        let mut active_summary_connections = BTreeSet::new();
        let mut exit_after_boundary = false;
        let mut exit_error = None;

        while let Some(event) = pending_events.pop_front() {
            match event {
                DedicatedNetworkEvent::Connected {
                    id,
                    peer_addr,
                    identity,
                    capabilities,
                    ephemeral_transport,
                    outbound: connection_outbound,
                } => {
                    if let Some(existing) = active_profiles.get(&identity.profile_id) {
                        let message = format!(
                            "profile {:?} is already connected as {existing}",
                            identity.profile_id
                        );
                        let _ = connection_outbound.close(DisconnectReason::new(
                            DisconnectReasonCode::DuplicateProfile,
                            message.clone(),
                        ));
                        log::warn!(
                            "rejected duplicate dedicated client {id} from {peer_addr}: {message}"
                        );
                        continue;
                    }
                    let player_id = match server
                        .add_player_with_identity_capabilities_and_pose_transport(
                            identity.clone(),
                            capabilities,
                            ephemeral_transport,
                        ) {
                        Ok(player_id) => player_id,
                        Err(error) => {
                            let message = format!(
                                "failed to load player record for {:?}: {error}",
                                identity.profile_id
                            );
                            let _ = connection_outbound.close(DisconnectReason::new(
                                DisconnectReasonCode::InternalError,
                                message.clone(),
                            ));
                            log::warn!(
                                "rejected dedicated client {id} from {peer_addr}: {message}"
                            );
                            continue;
                        }
                    };
                    sessions.insert(
                        id,
                        DedicatedSession::new_with_capabilities(player_id, capabilities),
                    );
                    session_profiles.insert(id, identity.profile_id);
                    active_profiles.insert(identity.profile_id, id);
                    outbound.insert(id, connection_outbound);
                    session_command_counts.insert(id, 0);
                    log::info!(
                        "accepted dedicated client {id} from {peer_addr} as {} ({:?})",
                        identity.display_name,
                        identity.profile_id
                    );
                }
                DedicatedNetworkEvent::Command {
                    id,
                    peer_addr,
                    command,
                } => {
                    let Some(session) = sessions.get_mut(&id) else {
                        let message = format!("received command for disconnected client {id}");
                        if let Some(connection_outbound) = outbound.remove(&id) {
                            let _ = connection_outbound.close(DisconnectReason::new(
                                DisconnectReasonCode::ProtocolViolation,
                                message.clone(),
                            ));
                        }
                        log::warn!("{message}");
                        continue;
                    };
                    match session.handle_client_command(server, command) {
                        Ok(DedicatedCommandOutcome::Continue) => {
                            summary.record_command();
                            let connection_command_count =
                                session_command_counts.entry(id).or_default();
                            *connection_command_count = connection_command_count.saturating_add(1);
                            if should_emit_active_summary(*connection_command_count) {
                                active_summary_connections.insert(id);
                            }
                        }
                        Ok(DedicatedCommandOutcome::Disconnect(reason)) => {
                            summary.record_command();
                            let connection_command_count =
                                session_command_counts.entry(id).or_default();
                            *connection_command_count = connection_command_count.saturating_add(1);
                            if let Some(connection_outbound) = outbound.remove(&id) {
                                let _ = connection_outbound.close(reason);
                            }
                            remove_session_player(
                                server,
                                &mut sessions,
                                &mut session_profiles,
                                &mut active_profiles,
                                id,
                            );
                        }
                        Err(err) => {
                            let message = format!("{err:#}");
                            if let Some(connection_outbound) = outbound.remove(&id) {
                                let _ = connection_outbound.close(DisconnectReason::new(
                                    DisconnectReasonCode::InternalError,
                                    message.clone(),
                                ));
                            }
                            remove_session_player(
                                server,
                                &mut sessions,
                                &mut session_profiles,
                                &mut active_profiles,
                                id,
                            );
                            session_command_counts.remove(&id);
                            if mode == ServerRunMode::ServeOnce {
                                exit_error = Some(
                                    anyhow::anyhow!(err)
                                        .context(format!("failed to serve {id} {peer_addr}")),
                                );
                                exit_after_boundary = true;
                            } else {
                                log::warn!(
                                    "failed to serve dedicated client {id} {peer_addr}: {message}"
                                );
                            }
                        }
                    }
                }
                DedicatedNetworkEvent::Disconnected {
                    id,
                    peer_addr,
                    command_count,
                    reason,
                } => {
                    outbound.remove(&id);
                    remove_session_player(
                        server,
                        &mut sessions,
                        &mut session_profiles,
                        &mut active_profiles,
                        id,
                    );
                    let connection_command_count =
                        session_command_counts.remove(&id).unwrap_or(command_count);
                    println!(
                        "{}",
                        summary.marker_line("final", id, connection_command_count, sessions.len())
                    );
                    #[cfg(test)]
                    {
                        completed_connections += 1;
                    }
                    if let Some(reason) = reason.as_deref() {
                        log::warn!(
                            "dedicated client {id} {peer_addr} disconnected after {command_count} commands: {reason}"
                        );
                    } else {
                        log::info!(
                            "dedicated client {id} {peer_addr} disconnected after {command_count} commands"
                        );
                    }
                    match mode {
                        ServerRunMode::Forever => {}
                        ServerRunMode::ServeOnce => {
                            if command_count == 0 {
                                let message = reason.map_or_else(
                                    || format!(
                                        "connection {id} {peer_addr} closed without client command"
                                    ),
                                    |reason| format!(
                                        "connection {id} {peer_addr} closed without client command: {reason}"
                                    ),
                                );
                                exit_error = Some(anyhow::anyhow!(message));
                            }
                            exit_after_boundary = true;
                        }
                        #[cfg(test)]
                        ServerRunMode::UntilDisconnects(target) => {
                            if completed_connections >= target {
                                exit_after_boundary = true;
                            }
                        }
                    }
                }
                DedicatedNetworkEvent::AcceptFailed { message } => {
                    if mode == ServerRunMode::ServeOnce {
                        exit_error = Some(anyhow::anyhow!(message));
                        exit_after_boundary = true;
                    } else {
                        log::warn!("{message}");
                    }
                }
            }
        }

        if let Some(diagnostics) =
            advance_dedicated_host_frame(server, &mut sessions, &mut cadence)?
        {
            summary.record_tick(diagnostics);
        }

        let liveness_now = Instant::now();
        let mut liveness_disconnects = Vec::new();
        for (&id, session) in &mut sessions {
            match session.poll_liveness(liveness_now) {
                DedicatedLivenessAction::None => {}
                DedicatedLivenessAction::Send(update) => {
                    let publish_result = outbound
                        .get(&id)
                        .context("dedicated connection has no outbound writer")
                        .and_then(|connection_outbound| {
                            connection_outbound.publish(vec![update])?;
                            Ok(connection_outbound.queue_metrics())
                        });
                    match publish_result {
                        Ok(queue_metrics) => {
                            summary.record_publication(1);
                            summary.record_outbound_pressure(queue_metrics);
                        }
                        Err(error) => liveness_disconnects.push((
                            id,
                            DisconnectReason::new(
                                DisconnectReasonCode::InternalError,
                                format!("failed to queue keepalive: {error:#}"),
                            ),
                        )),
                    }
                }
                DedicatedLivenessAction::Disconnect(reason) => {
                    liveness_disconnects.push((id, reason));
                }
            }
        }
        for (id, reason) in liveness_disconnects {
            if let Some(connection_outbound) = outbound.remove(&id) {
                let _ = connection_outbound.close(reason);
            }
            remove_session_player(
                server,
                &mut sessions,
                &mut session_profiles,
                &mut active_profiles,
                id,
            );
        }

        let mut failed_publications = Vec::new();
        for (&id, session) in &sessions {
            let updates = server
                .try_drain_updates_for_player(session.player_id())
                .with_context(|| format!("failed to drain publications for client {id}"))?;
            if updates.is_empty() {
                continue;
            }
            let update_count = updates.len();
            let publish_result = outbound
                .get(&id)
                .context("dedicated connection has no outbound writer")
                .and_then(|connection_outbound| {
                    connection_outbound.publish(updates)?;
                    Ok(connection_outbound.queue_metrics())
                });
            match publish_result {
                Ok(queue_metrics) => {
                    summary.record_publication(update_count);
                    summary.record_outbound_pressure(queue_metrics);
                }
                Err(error) => failed_publications.push((id, update_count, error)),
            }
        }
        for (id, update_count, error) in failed_publications {
            summary.record_publication_disconnect(error.to_string().contains("queue reached"));
            if let Some(connection_outbound) = outbound.remove(&id) {
                let code = if error.to_string().contains("queue reached") {
                    DisconnectReasonCode::Kicked
                } else {
                    DisconnectReasonCode::InternalError
                };
                let _ = connection_outbound.close(DisconnectReason::new(
                    code,
                    format!("failed to queue server updates: {error:#}"),
                ));
            }
            remove_session_player(
                server,
                &mut sessions,
                &mut session_profiles,
                &mut active_profiles,
                id,
            );
            let command_count = session_command_counts.remove(&id).unwrap_or_default();
            println!(
                "{}",
                summary.marker_line("final", id, command_count, sessions.len())
            );
            log::warn!("dedicated client {id} could not queue {update_count} updates: {error:#}");
        }

        for id in active_summary_connections {
            let command_count = session_command_counts.get(&id).copied().unwrap_or_default();
            println!(
                "{}",
                summary.marker_line("active", id, command_count, sessions.len())
            );
        }

        if let Some(error) = exit_error {
            return Err(error);
        }
        if exit_after_boundary {
            return Ok(());
        }

        next_host_boundary += host_interval;
        let max_catch_up = host_interval * cadence_config.max_catch_up_host_frames;
        if Instant::now().saturating_duration_since(next_host_boundary) > max_catch_up {
            next_host_boundary = Instant::now() + host_interval;
        }
    }
}

fn advance_dedicated_host_frame(
    server: &mut RealmServer,
    sessions: &mut BTreeMap<DedicatedConnectionId, DedicatedSession>,
    cadence: &mut SimulationCadence,
) -> Result<Option<DedicatedSessionDiagnostics>> {
    for session in sessions.values_mut() {
        session.finish_tick_boundary(server)?;
    }

    let frame = cadence.advance_host_frame();
    if frame.gameplay_ticks > 1 || frame.physics_steps > 1 {
        bail!(
            "dedicated default cadence produced unsupported frame gameplay_ticks={} physics_steps={}",
            frame.gameplay_ticks,
            frame.physics_steps
        );
    }
    let diagnostics = if frame.gameplay_ticks == 1 {
        let report = server
            .try_simulation_tick_report_global_with_physics_steps(0, 1.0 / 60.0)
            .context("failed to advance autonomous dedicated gameplay simulation")?;
        if should_autosave(report.simulation_tick) {
            server
                .save_dirty_chunks()
                .context("failed to queue dedicated autosave")?;
            server
                .save_all_player_records()
                .context("failed to queue dedicated player autosave")?;
            server
                .save_world_metadata_blocking()
                .context("failed to save dedicated world metadata")?;
        }
        Some(DedicatedSessionDiagnostics::from_report(
            &report,
            server.pending_job_count(),
            server.pending_publication_count(),
        ))
    } else {
        None
    };
    if frame.physics_steps == 1 {
        server
            .try_physics_step_report_global_with_step_dt(1, 1.0 / 60.0)
            .context("failed to advance autonomous dedicated physics simulation")?;
    }
    Ok(diagnostics)
}

const fn should_autosave(simulation_tick: u64) -> bool {
    simulation_tick > 0 && simulation_tick.is_multiple_of(AUTOSAVE_INTERVAL_GAMEPLAY_TICKS)
}

#[derive(Clone, Debug, Default)]
struct DedicatedServerSummary {
    command_count: usize,
    update_batches: usize,
    updates_sent: usize,
    max_update_batch: usize,
    max_outbound_queue_frames: usize,
    max_outbound_queue_bytes: usize,
    publication_disconnects: usize,
    slow_consumer_disconnects: usize,
    total_tick_us: u128,
    max_tick_us: u128,
    total_scheduler_tick_us: u128,
    total_scheduler_publish_completed_us: u128,
    completed_feature_jobs_drained: usize,
    feature_chunks_published: usize,
    feature_chunks_skipped: usize,
    completed_light_statuses_drained: usize,
    light_statuses_published: usize,
    light_statuses_skipped: usize,
    last: DedicatedSessionDiagnostics,
}

impl DedicatedServerSummary {
    fn record_command(&mut self) {
        self.command_count = self.command_count.saturating_add(1);
    }

    fn record_publication(&mut self, update_count: usize) {
        self.update_batches = self.update_batches.saturating_add(1);
        self.updates_sent = self.updates_sent.saturating_add(update_count);
        self.max_update_batch = self.max_update_batch.max(update_count);
    }

    fn record_outbound_pressure(&mut self, metrics: DedicatedOutboundQueueMetrics) {
        self.max_outbound_queue_frames = self
            .max_outbound_queue_frames
            .max(metrics.max_queued_frames);
        self.max_outbound_queue_bytes = self.max_outbound_queue_bytes.max(metrics.max_queued_bytes);
    }

    fn record_publication_disconnect(&mut self, slow_consumer: bool) {
        self.publication_disconnects = self.publication_disconnects.saturating_add(1);
        if slow_consumer {
            self.slow_consumer_disconnects = self.slow_consumer_disconnects.saturating_add(1);
        }
    }

    fn record_tick(&mut self, diagnostics: DedicatedSessionDiagnostics) {
        self.total_tick_us = self.total_tick_us.saturating_add(diagnostics.tick_total_us);
        self.max_tick_us = self.max_tick_us.max(diagnostics.tick_total_us);
        self.total_scheduler_tick_us = self
            .total_scheduler_tick_us
            .saturating_add(diagnostics.scheduler_tick_us);
        self.total_scheduler_publish_completed_us = self
            .total_scheduler_publish_completed_us
            .saturating_add(diagnostics.scheduler_publish_completed_us);
        self.completed_feature_jobs_drained = self
            .completed_feature_jobs_drained
            .saturating_add(diagnostics.publication.completed_feature_jobs_drained);
        self.feature_chunks_published = self
            .feature_chunks_published
            .saturating_add(diagnostics.publication.feature_chunks_published);
        self.feature_chunks_skipped = self
            .feature_chunks_skipped
            .saturating_add(diagnostics.publication.feature_chunks_skipped);
        self.completed_light_statuses_drained = self
            .completed_light_statuses_drained
            .saturating_add(diagnostics.publication.completed_light_statuses_drained);
        self.light_statuses_published = self
            .light_statuses_published
            .saturating_add(diagnostics.publication.light_statuses_published);
        self.light_statuses_skipped = self
            .light_statuses_skipped
            .saturating_add(diagnostics.publication.light_statuses_skipped);
        self.last = diagnostics;
    }

    fn marker_line(
        &self,
        phase: &str,
        connection_id: DedicatedConnectionId,
        connection_command_count: usize,
        active_sessions: usize,
    ) -> String {
        format!(
            "MCLONE_DEDICATED_SERVER_SUMMARY phase={phase} connection={connection_id} connection_commands={connection_command_count} commands={} update_batches={} updates_sent={} max_update_batch={} max_outbound_queue_frames={} max_outbound_queue_bytes={} publication_disconnects={} slow_consumer_disconnects={} tick_total_ms={:.3} tick_max_ms={:.3} scheduler_tick_ms={:.3} scheduler_publish_completed_ms={:.3} completed_feature_jobs_drained={} feature_chunks_published={} feature_chunks_skipped={} completed_light_statuses_drained={} light_statuses_published={} light_statuses_skipped={} pending_jobs={} pending_publications={} pending_worldgen_publication_jobs={} pending_worldgen_publication_chunks={} pending_light_publications={} active_sessions={} last_simulation_tick={}",
            self.command_count,
            self.update_batches,
            self.updates_sent,
            self.max_update_batch,
            self.max_outbound_queue_frames,
            self.max_outbound_queue_bytes,
            self.publication_disconnects,
            self.slow_consumer_disconnects,
            micros_to_ms(self.total_tick_us),
            micros_to_ms(self.max_tick_us),
            micros_to_ms(self.total_scheduler_tick_us),
            micros_to_ms(self.total_scheduler_publish_completed_us),
            self.completed_feature_jobs_drained,
            self.feature_chunks_published,
            self.feature_chunks_skipped,
            self.completed_light_statuses_drained,
            self.light_statuses_published,
            self.light_statuses_skipped,
            self.last.pending_jobs_after,
            self.last.pending_publications_after,
            self.last.publication.pending_worldgen_publication_jobs,
            self.last.publication.pending_worldgen_publication_chunks,
            self.last.publication.pending_light_publications,
            active_sessions,
            self.last.simulation_tick
        )
    }
}

fn should_emit_active_summary(connection_command_count: usize) -> bool {
    connection_command_count == 1 || connection_command_count % 16 == 0
}

fn micros_to_ms(value: u128) -> f64 {
    value as f64 / 1000.0
}

fn remove_session_player(
    server: &mut RealmServer,
    sessions: &mut BTreeMap<DedicatedConnectionId, DedicatedSession>,
    session_profiles: &mut BTreeMap<DedicatedConnectionId, mclone_protocol::PlayerProfileId>,
    active_profiles: &mut BTreeMap<mclone_protocol::PlayerProfileId, DedicatedConnectionId>,
    connection_id: DedicatedConnectionId,
) {
    if let Some(profile_id) = session_profiles.remove(&connection_id) {
        active_profiles.remove(&profile_id);
    }
    let Some(session) = sessions.remove(&connection_id) else {
        return;
    };
    if let Err(error) = server.save_player_record(session.player_id()) {
        log::warn!(
            "failed to save player {} for connection {connection_id}: {error}",
            session.player_id()
        );
    }
    server.remove_player(session.player_id());
}

#[cfg(test)]
mod tests {
    use super::*;
    use mclone_core::{
        AIR_BLOCK_STATE_ID, BlockPos, BlockStateId, ChunkPos, ChunkSnapshot, Direction, Vec3d,
        block_to_section_coord, chunk_section_index, local_block_coord, local_section_block_coord,
    };
    use mclone_net::NativeClientIoSession;
    use mclone_protocol::{
        AcceptTeleportCommand, ChunkView, ClientCommand, ClientIdentity, MovePlayerCommand,
        PlayerActionCommand, PlayerActionKind, PlayerProfileId, RemotePlayerId, ServerUpdate,
    };
    use mclone_server::{SqliteWorldStore, WorldStore};

    fn latest_time_update(updates: &[ServerUpdate]) -> Option<(u64, u64, bool)> {
        updates.iter().rev().find_map(|update| match update {
            ServerUpdate::TimeUpdate {
                game_time,
                day_time,
                daylight_cycle_running,
                ..
            } => Some((*game_time, *day_time, *daylight_cycle_running)),
            _ => None,
        })
    }

    #[test]
    fn cli_defaults_to_localhost_server() {
        assert_eq!(Cli::parse([]).unwrap(), Cli::default());
    }

    #[test]
    fn cli_parses_listen_seed_and_serve_once() {
        assert_eq!(
            Cli::parse([
                "--listen".to_owned(),
                "127.0.0.1:0".to_owned(),
                "--seed".to_owned(),
                "-7".to_owned(),
                "--generation-profile".to_owned(),
                "authored-only".to_owned(),
                "--serve-once".to_owned(),
            ])
            .unwrap(),
            Cli {
                listen: "127.0.0.1:0".to_owned(),
                listen_ws: None,
                seed: -7,
                world_generation_profile: WorldGenerationProfile::authored_only(),
                world_topology: HorizontalTopology::UNBOUNDED,
                enable_udp: true,
                serve_once: true,
                multi_client_smoke: false,
                world: DedicatedWorldSelection::Transient,
            }
        );
    }

    #[test]
    fn cli_parses_beta_world_generation_profile() {
        let cli = Cli::parse([
            "--generation-profile".to_owned(),
            "beta-v1".to_owned(),
            "--seed".to_owned(),
            "12345".to_owned(),
        ])
        .unwrap();

        assert_eq!(cli.world_generation_profile, WorldGenerationProfile::BetaV1);
        assert_eq!(cli.seed, 12_345);
    }

    #[test]
    fn cli_parses_cylinder_world_topology() {
        let cli = Cli::parse([
            "--generation-profile".to_owned(),
            "flat-grass-v1".to_owned(),
            "--world-topology".to_owned(),
            "cylinder-x:48".to_owned(),
        ])
        .unwrap();

        assert_eq!(cli.world_topology, HorizontalTopology::cylinder_x(0, 48));
    }

    #[test]
    fn cli_parses_websocket_listener() {
        assert_eq!(
            Cli::parse([
                "--listen".to_owned(),
                "127.0.0.1:0".to_owned(),
                "--listen-ws".to_owned(),
                "127.0.0.1:0".to_owned(),
                "--seed".to_owned(),
                "17".to_owned(),
            ])
            .unwrap(),
            Cli {
                listen: "127.0.0.1:0".to_owned(),
                listen_ws: Some("127.0.0.1:0".to_owned()),
                seed: 17,
                world_generation_profile: WorldGenerationProfile::McloneOverworldV1,
                world_topology: HorizontalTopology::UNBOUNDED,
                enable_udp: true,
                serve_once: false,
                multi_client_smoke: false,
                world: DedicatedWorldSelection::Transient,
            }
        );
    }

    #[test]
    fn cli_can_disable_udp_pose_transport() {
        let cli = Cli::parse(["--disable-udp".to_owned()]).unwrap();
        assert!(!cli.enable_udp);
    }

    #[test]
    fn cli_parses_multi_client_smoke() {
        assert_eq!(
            Cli::parse([
                "--multi-client-smoke".to_owned(),
                "--seed".to_owned(),
                "99".to_owned(),
            ])
            .unwrap(),
            Cli {
                listen: DEFAULT_LISTEN_ADDR.to_owned(),
                listen_ws: None,
                seed: 99,
                world_generation_profile: WorldGenerationProfile::McloneOverworldV1,
                world_topology: HorizontalTopology::UNBOUNDED,
                enable_udp: true,
                serve_once: false,
                multi_client_smoke: true,
                world: DedicatedWorldSelection::Transient,
            }
        );
    }

    #[test]
    fn cli_parses_persistent_world_dir() {
        assert_eq!(
            Cli::parse([
                "--world-dir".to_owned(),
                "/tmp/mclone-world".to_owned(),
                "--seed".to_owned(),
                "77".to_owned(),
            ])
            .unwrap(),
            Cli {
                listen: DEFAULT_LISTEN_ADDR.to_owned(),
                listen_ws: None,
                seed: 77,
                world_generation_profile: WorldGenerationProfile::McloneOverworldV1,
                world_topology: HorizontalTopology::UNBOUNDED,
                enable_udp: true,
                serve_once: false,
                multi_client_smoke: false,
                world: DedicatedWorldSelection::Persistent {
                    dir: PathBuf::from("/tmp/mclone-world"),
                },
            }
        );
    }

    #[test]
    fn cli_parses_named_world_under_root() {
        assert_eq!(
            Cli::parse([
                "--world-root".to_owned(),
                "/tmp/mclone-worlds".to_owned(),
                "--world-name".to_owned(),
                "alpha".to_owned(),
            ])
            .unwrap()
            .world,
            DedicatedWorldSelection::Persistent {
                dir: PathBuf::from("/tmp/mclone-worlds").join("alpha"),
            }
        );
    }

    #[test]
    fn cli_rejects_transient_with_world_dir() {
        let err = Cli::parse([
            "--transient".to_owned(),
            "--world-dir".to_owned(),
            "/tmp/mclone-world".to_owned(),
        ])
        .unwrap_err()
        .to_string();
        assert!(err.contains("--transient cannot be combined"));
    }

    #[test]
    fn transient_server_discards_player_saves_without_failing() {
        let mut server = open_dedicated_server(
            12_345,
            WorldGenerationProfile::McloneOverworldV1,
            HorizontalTopology::UNBOUNDED,
            &DedicatedWorldSelection::Transient,
        )
        .unwrap();
        server
            .scheduler_mut()
            .save_player_record_blocking(mclone_server::PlayerRecord::new(
                mclone_server::PlayerRecordKey::Uuid(
                    "5a5a5a5a-5a5a-4a5a-9a5a-5a5a5a5a5a5a".to_owned(),
                ),
                1,
                "Transient",
                Vec3d::new(0.5, 80.0, 0.5),
            ))
            .unwrap();
        server.scheduler_mut().flush_persistence().unwrap();
        server.shutdown_persistence().unwrap();
    }

    #[test]
    fn dedicated_server_summary_marker_reports_host_side_scheduler_fields() {
        let mut summary = DedicatedServerSummary::default();
        summary.record_command();
        summary.record_publication(11);
        summary.record_outbound_pressure(DedicatedOutboundQueueMetrics {
            queued_frames: 1,
            queued_bytes: 256,
            max_queued_frames: 3,
            max_queued_bytes: 1_024,
        });
        summary.record_tick(DedicatedSessionDiagnostics {
            simulation_tick: 7,
            tick_total_us: 2_500,
            scheduler_tick_us: 1_250,
            scheduler_publish_completed_us: 750,
            publication: mclone_server::ChunkSchedulerPublicationDiagnostics {
                completed_feature_jobs_drained: 2,
                feature_chunks_published: 3,
                feature_chunks_skipped: 1,
                completed_light_statuses_drained: 4,
                light_statuses_published: 5,
                light_statuses_skipped: 1,
                pending_worldgen_publication_jobs: 6,
                pending_worldgen_publication_chunks: 7,
                pending_light_publications: 8,
                ..Default::default()
            },
            pending_jobs_after: 9,
            pending_publications_after: 10,
        });

        let line = summary.marker_line("active", DedicatedConnectionId::test_new(12), 1, 0);

        assert!(line.starts_with("MCLONE_DEDICATED_SERVER_SUMMARY "));
        assert!(line.contains("phase=active"));
        assert!(line.contains("connection=#12"));
        assert!(line.contains("commands=1"));
        assert!(line.contains("updates_sent=11"));
        assert!(line.contains("max_outbound_queue_frames=3"));
        assert!(line.contains("max_outbound_queue_bytes=1024"));
        assert!(line.contains("tick_total_ms=2.500"));
        assert!(line.contains("scheduler_tick_ms=1.250"));
        assert!(line.contains("feature_chunks_published=3"));
        assert!(line.contains("light_statuses_published=5"));
        assert!(line.contains("pending_worldgen_publication_chunks=7"));
        assert!(line.contains("last_simulation_tick=7"));
    }

    #[test]
    fn dedicated_host_advances_without_clients() {
        let mut server = RealmServer::new(DEFAULT_SEED);
        let start_day_time = server.day_time();
        let mut sessions = BTreeMap::new();
        let mut cadence = SimulationCadence::default();

        for _ in 0..60 {
            advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
        }

        assert_eq!(server.simulation_tick(), 20);
        assert_eq!(server.day_time(), start_day_time + 20);
    }

    #[test]
    fn aggregate_command_volume_does_not_advance_host_clock() {
        let mut server = RealmServer::new(DEFAULT_SEED);
        let player_a = server.add_player();
        let player_b = server.add_player();
        let id_a = DedicatedConnectionId::test_new(1);
        let id_b = DedicatedConnectionId::test_new(2);
        let mut sessions = BTreeMap::from([
            (id_a, DedicatedSession::new(player_a)),
            (id_b, DedicatedSession::new(player_b)),
        ]);

        for index in 0..100 {
            let id = if index % 2 == 0 { id_a } else { id_b };
            sessions
                .get_mut(&id)
                .unwrap()
                .handle_client_command(
                    &mut server,
                    ClientCommand::move_player(MovePlayerCommand::Pos {
                        position: Vec3d::new(f64::from(index), 64.0, 0.0),
                        on_ground: true,
                    }),
                )
                .unwrap();
        }
        assert_eq!(server.simulation_tick(), 0);

        let mut cadence = SimulationCadence::default();
        for _ in 0..3 {
            advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
        }
        assert_eq!(server.simulation_tick(), 1);
    }

    #[test]
    fn dedicated_chunk_view_returns_before_snapshot_and_pushes_later() {
        let mut server = RealmServer::new(DEFAULT_SEED);
        server.set_lighting_enabled(false);
        let player = server.add_player();
        server.try_drain_updates_for_player(player).unwrap();
        let id = DedicatedConnectionId::test_new(1);
        let mut sessions = BTreeMap::from([(id, DedicatedSession::new(player))]);

        let command_start = Instant::now();
        sessions
            .get_mut(&id)
            .unwrap()
            .handle_client_command(
                &mut server,
                ClientCommand::SetChunkView(ChunkView {
                    center: ChunkPos::new(0, 0),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                }),
            )
            .unwrap();
        assert!(command_start.elapsed() < Duration::from_millis(100));
        assert!(
            server
                .try_drain_updates_for_player(player)
                .unwrap()
                .iter()
                .all(|update| !matches!(update, ServerUpdate::ChunkSnapshot(_)))
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cadence = SimulationCadence::default();
        loop {
            advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
            let updates = server.try_drain_updates_for_player(player).unwrap();
            if chunk_snapshot_opt(&updates, ChunkPos::new(0, 0)).is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "snapshot was never published");
            std::thread::yield_now();
        }
    }

    #[test]
    fn idle_observer_receives_remote_player_movement() {
        let mut server = RealmServer::new(DEFAULT_SEED);
        server.set_lighting_enabled(false);
        let player_a = server.add_player();
        let player_b = server.add_player();
        let id_a = DedicatedConnectionId::test_new(1);
        let id_b = DedicatedConnectionId::test_new(2);
        let mut sessions = BTreeMap::from([
            (id_a, DedicatedSession::new(player_a)),
            (id_b, DedicatedSession::new(player_b)),
        ]);
        for id in [id_a, id_b] {
            sessions
                .get_mut(&id)
                .unwrap()
                .handle_client_command(
                    &mut server,
                    ClientCommand::SetChunkView(ChunkView {
                        center: ChunkPos::new(0, 0),
                        render_distance: 0,
                        chunk_tracking_radius: 0,
                    }),
                )
                .unwrap();
        }

        let deadline = Instant::now() + Duration::from_secs(10);
        let mut cadence = SimulationCadence::default();
        let mut spawn_a = None;
        let mut spawn_b = None;
        while spawn_a.is_none() || spawn_b.is_none() {
            advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
            for (player, spawn) in [(player_a, &mut spawn_a), (player_b, &mut spawn_b)] {
                for update in server.try_drain_updates_for_player(player).unwrap() {
                    if let ServerUpdate::PlayerPosition(position) = update {
                        *spawn = Some(position);
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "spawn positions were never published"
            );
            std::thread::yield_now();
        }
        for (id, spawn) in [(id_a, spawn_a.unwrap()), (id_b, spawn_b.unwrap())] {
            sessions
                .get_mut(&id)
                .unwrap()
                .handle_client_command(
                    &mut server,
                    ClientCommand::AcceptTeleport(AcceptTeleportCommand {
                        id: spawn.teleport_id,
                    }),
                )
                .unwrap();
        }
        advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
        server.try_drain_updates_for_player(player_a).unwrap();
        server.try_drain_updates_for_player(player_b).unwrap();

        let spawn_position = spawn_a.unwrap().position;
        let moved = Vec3d::new(spawn_position.x + 0.25, spawn_position.y, spawn_position.z);
        sessions
            .get_mut(&id_a)
            .unwrap()
            .handle_client_command(
                &mut server,
                ClientCommand::move_player(MovePlayerCommand::PosRot {
                    position: moved,
                    y_rot_degrees: 90.0,
                    x_rot_degrees: -15.0,
                    on_ground: true,
                }),
            )
            .unwrap();
        advance_dedicated_host_frame(&mut server, &mut sessions, &mut cadence).unwrap();
        let observer_updates = server.try_drain_updates_for_player(player_b).unwrap();
        assert!(observer_updates.iter().any(|update| match update {
            ServerUpdate::RemotePlayerUpdate(remote) => {
                remote.id == RemotePlayerId(player_a.as_u64()) && remote.position == moved
            }
            ServerUpdate::EphemeralFallback(
                mclone_protocol::ServerEphemeralMessage::RemoteBodyPose(sample),
            ) => sample.id == RemotePlayerId(player_a.as_u64()) && sample.pose.position == moved,
            _ => false,
        }));
    }

    #[test]
    fn zero_command_client_receives_periodic_time_push() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            run_server_loop(
                listener,
                DEFAULT_SEED,
                DedicatedWorldSelection::Transient,
                ServerRunMode::UntilDisconnects(1),
            )
            .unwrap();
        });
        let mut session = NativeClientIoSession::connect(addr).unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            let mut times = updates.iter().filter_map(|update| match update {
                ServerUpdate::TimeUpdate { day_time, .. } => Some(*day_time),
                _ => None,
            });
            let Some(first) = times.next() else {
                return false;
            };
            times.any(|time| time >= first + 20)
        });
        assert!(
            updates
                .iter()
                .filter(|update| matches!(update, ServerUpdate::TimeUpdate { .. }))
                .count()
                >= 2
        );
        drop(session);
        server.join().unwrap();
    }

    #[test]
    fn dedicated_autosave_period_is_six_thousand_gameplay_ticks() {
        assert!(!should_autosave(0));
        assert!(!should_autosave(5_999));
        assert!(should_autosave(6_000));
        assert!(!should_autosave(6_001));
        assert!(should_autosave(12_000));
    }

    #[test]
    fn server_loop_serves_multiple_persistent_clients() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            run_server_loop(
                listener,
                DEFAULT_SEED,
                DedicatedWorldSelection::Transient,
                ServerRunMode::UntilDisconnects(2),
            )
            .unwrap();
        });

        let client_a = std::thread::spawn(move || {
            let identity =
                ClientIdentity::new(PlayerProfileId::new([0xA1; 16]), "PlayerA").unwrap();
            let mut session =
                NativeClientIoSession::connect_with_identity(addr, &identity).unwrap();
            session
                .send_command_only(ClientCommand::SetChunkView(ChunkView {
                    center: ChunkPos::new(0, 0),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                }))
                .unwrap();
            wait_for_remote_updates(&mut session, |updates| {
                chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
            })
        });
        let client_b = std::thread::spawn(move || {
            let identity =
                ClientIdentity::new(PlayerProfileId::new([0xB2; 16]), "PlayerB").unwrap();
            let mut session =
                NativeClientIoSession::connect_with_identity(addr, &identity).unwrap();
            session
                .send_command_only(ClientCommand::SetChunkView(ChunkView {
                    center: ChunkPos::new(1, 0),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                }))
                .unwrap();
            wait_for_remote_updates(&mut session, |updates| {
                chunk_snapshot_opt(updates, ChunkPos::new(1, 0)).is_some()
            })
        });

        let updates_a = client_a.join().unwrap();
        let updates_b = client_b.join().unwrap();
        server.join().unwrap();

        assert!(
            updates_a
                .iter()
                .any(|update| matches!(update, ServerUpdate::TimeUpdate { .. }))
        );
        assert!(
            updates_b
                .iter()
                .any(|update| matches!(update, ServerUpdate::TimeUpdate { .. }))
        );
    }

    #[test]
    fn persistent_world_dir_survives_dedicated_server_restart() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let root = unique_temp_dir("dedicated-persistent-world-restart");
        let world = DedicatedWorldSelection::Persistent { dir: root.clone() };
        let (target, saved_time) = {
            let (server, addr) = spawn_serve_once_server(DEFAULT_SEED, world.clone());
            let mut session = NativeClientIoSession::connect(addr).unwrap();
            session
                .send_command_only(ClientCommand::SetChunkView(ChunkView {
                    center: ChunkPos::new(0, 0),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                }))
                .unwrap();
            let updates = wait_for_remote_updates(&mut session, |updates| {
                chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
                    && player_position_teleport_id_opt(updates).is_some()
            });
            let snapshot = chunk_snapshot(&updates, ChunkPos::new(0, 0));
            let target = first_non_air_block(snapshot);
            let teleport_id = player_position_teleport_id(&updates);
            session
                .send_command_only(ClientCommand::AcceptTeleport(AcceptTeleportCommand {
                    id: teleport_id,
                }))
                .unwrap();
            session
                .send_command_only(move_near_block_command(target))
                .unwrap();
            session
                .send_command_only(break_block_command(target))
                .unwrap();
            let break_updates = wait_for_remote_updates(&mut session, |updates| {
                has_block_delta_for_block(updates, target, AIR_BLOCK_STATE_ID)
            });
            assert!(has_block_delta_for_block(
                &break_updates,
                target,
                AIR_BLOCK_STATE_ID
            ));
            drop(session);
            server.join().unwrap().unwrap();
            let mut store = SqliteWorldStore::open_world_dir(&root).unwrap();
            let metadata = store
                .load_world_metadata()
                .unwrap()
                .record
                .expect("dedicated shutdown should save world metadata");
            (target, (metadata.game_time, metadata.day_time))
        };

        let (server, addr) = spawn_serve_once_server(DEFAULT_SEED, world.clone());
        let mut session = NativeClientIoSession::connect(addr).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: target.chunk_pos(),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            chunk_snapshot_opt(updates, target.chunk_pos()).is_some()
                && latest_time_update(updates).is_some()
        });
        let snapshot = chunk_snapshot(&updates, target.chunk_pos());
        assert_eq!(snapshot_block_state(snapshot, target), AIR_BLOCK_STATE_ID);
        let resumed_time = latest_time_update(&updates).unwrap();
        assert!(resumed_time.0 >= saved_time.0);
        assert!(resumed_time.1 >= saved_time.1);
        assert!(resumed_time.2);
        drop(session);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn stable_identity_resumes_pose_and_statistics_after_dedicated_restart() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let root = unique_temp_dir("dedicated-player-record-restart");
        let world = DedicatedWorldSelection::Persistent { dir: root.clone() };
        let identity = ClientIdentity::new(PlayerProfileId::new([0xD4; 16]), "Jumper").unwrap();
        let saved_position = {
            let (server, addr) = spawn_serve_once_server(DEFAULT_SEED, world.clone());
            let mut session =
                NativeClientIoSession::connect_with_identity(addr, &identity).unwrap();
            session
                .send_command_only(ClientCommand::SetChunkView(ChunkView {
                    center: ChunkPos::new(0, 0),
                    render_distance: 0,
                    chunk_tracking_radius: 0,
                }))
                .unwrap();
            let updates = wait_for_remote_updates(&mut session, |updates| {
                player_position_update_opt(updates).is_some()
            });
            let spawn = player_position_update_opt(&updates).unwrap().clone();
            session
                .send_command_only(ClientCommand::AcceptTeleport(AcceptTeleportCommand {
                    id: spawn.teleport_id,
                }))
                .unwrap();
            session
                .send_command_only(ClientCommand::move_player(MovePlayerCommand::Pos {
                    position: spawn.position,
                    on_ground: true,
                }))
                .unwrap();
            let jump_position = spawn.position.add(Vec3d::new(0.0, 0.42, 0.0));
            session
                .send_command_only(ClientCommand::move_player(MovePlayerCommand::Pos {
                    position: jump_position,
                    on_ground: false,
                }))
                .unwrap();
            let statistics = wait_for_remote_updates(&mut session, |updates| {
                updates.iter().any(|update| {
                    matches!(
                        update,
                        ServerUpdate::PlayerStatistics { statistics }
                            if statistics.jump_count() == 1
                    )
                })
            });
            assert!(statistics.iter().any(|update| matches!(
                update,
                ServerUpdate::PlayerStatistics { statistics }
                    if statistics.jump_count() == 1
            )));
            session
                .send_command_only(ClientCommand::move_player(MovePlayerCommand::Pos {
                    position: spawn.position,
                    on_ground: true,
                }))
                .unwrap();
            drop(session);
            server.join().unwrap().unwrap();
            spawn.position
        };

        let (server, addr) = spawn_serve_once_server(DEFAULT_SEED, world);
        let mut session = NativeClientIoSession::connect_with_identity(addr, &identity).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: BlockPos::new(
                    saved_position.x.floor() as i32,
                    saved_position.y.floor() as i32,
                    saved_position.z.floor() as i32,
                )
                .chunk_pos(),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let resumed = wait_for_remote_updates(&mut session, |updates| {
            player_position_update_opt(updates).is_some()
                && updates.iter().any(|update| {
                    matches!(
                        update,
                        ServerUpdate::PlayerStatistics { statistics }
                            if statistics.jump_count() == 1
                    )
                })
        });
        assert_eq!(
            player_position_update_opt(&resumed).unwrap().position,
            saved_position
        );
        drop(session);
        server.join().unwrap().unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn dedicated_server_serves_persistent_authored_fixture() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let root = unique_temp_dir("dedicated-authored-fixture");
        let manifest = mclone_server::write_authored_world_fixture_dir(
            &root,
            mclone_server::AuthoredWorldFixtureKind::Island,
        )
        .unwrap();
        let world = DedicatedWorldSelection::Persistent { dir: root.clone() };
        let (server, addr) = spawn_serve_once_server_with_profile(
            manifest.seed,
            manifest.world_generation_profile,
            world,
        );

        let mut session = NativeClientIoSession::connect(addr).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: ChunkPos::new(manifest.center_chunk[0], manifest.center_chunk[1]),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
                && player_position_teleport_id_opt(updates).is_some()
        });
        let snapshot = chunk_snapshot(&updates, ChunkPos::new(0, 0));
        assert_ne!(
            snapshot_block_state(snapshot, BlockPos::new(8, 64, 8)),
            AIR_BLOCK_STATE_ID
        );
        let expected_spawn = manifest.expected_spawn;
        assert!(updates.iter().any(|update| matches!(
            update,
            ServerUpdate::PlayerPosition(position)
                if position.position == Vec3d::new(
                    expected_spawn[0],
                    expected_spawn[1],
                    expected_spawn[2]
                )
        )));

        drop(session);
        server.join().unwrap().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn dedicated_server_serves_flat_grass_profile_and_origin_spawn() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let (server, addr) = spawn_serve_once_server_with_profile(
            12_345,
            WorldGenerationProfile::FlatGrassV1,
            DedicatedWorldSelection::Transient,
        );

        let mut session = NativeClientIoSession::connect(addr).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: ChunkPos::new(0, 0),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
                && player_position_update_opt(updates).is_some()
        });
        let snapshot = chunk_snapshot(&updates, ChunkPos::new(0, 0));
        let bedrock = snapshot_block_state(snapshot, BlockPos::new(8, 0, 8));
        let dirt = snapshot_block_state(snapshot, BlockPos::new(8, 1, 8));
        let grass = snapshot_block_state(snapshot, BlockPos::new(8, 3, 8));
        assert_ne!(bedrock, AIR_BLOCK_STATE_ID);
        assert_ne!(dirt, AIR_BLOCK_STATE_ID);
        assert_ne!(grass, AIR_BLOCK_STATE_ID);
        assert_ne!(bedrock, dirt);
        assert_ne!(dirt, grass);
        assert_eq!(snapshot_block_state(snapshot, BlockPos::new(8, 2, 8)), dirt);
        assert_eq!(
            snapshot_block_state(snapshot, BlockPos::new(8, 4, 8)),
            AIR_BLOCK_STATE_ID
        );
        assert!(snapshot.biomes.iter().all(|biome| *biome == 1));
        let spawn = player_position_update_opt(&updates).unwrap().position;
        assert_eq!(spawn.y, 4.0);
        assert!((0.0..16.0).contains(&spawn.x));
        assert!((0.0..16.0).contains(&spawn.z));

        drop(session);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn dedicated_server_serves_small_island_profile_and_safe_origin_spawn() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let (server, addr) = spawn_serve_once_server_with_profile(
            12_345,
            WorldGenerationProfile::SmallIslandV1,
            DedicatedWorldSelection::Transient,
        );

        let mut session = NativeClientIoSession::connect(addr).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: ChunkPos::new(0, 0),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
                && player_position_update_opt(updates).is_some()
        });
        let snapshot = chunk_snapshot(&updates, ChunkPos::new(0, 0));
        assert_ne!(
            snapshot_block_state(snapshot, BlockPos::new(0, 80, 0)),
            AIR_BLOCK_STATE_ID
        );
        assert_eq!(
            snapshot_block_state(snapshot, BlockPos::new(0, 81, 0)),
            AIR_BLOCK_STATE_ID
        );
        assert!(snapshot.biomes.contains(&1));
        let spawn = player_position_update_opt(&updates).unwrap().position;
        assert_eq!(spawn, Vec3d::new(0.5, 81.0, 0.5));

        drop(session);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn dedicated_tcp_cylinder_publishes_topology_and_canonical_chunk() {
        let _guard = DEDICATED_NETWORK_TEST_LOCK.lock().unwrap();
        let topology = HorizontalTopology::cylinder_x(0, 32);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            run_server_loop_with_profile_and_topology(
                listener,
                12_345,
                WorldGenerationProfile::FlatGrassV1,
                topology,
                DedicatedWorldSelection::Transient,
                ServerRunMode::ServeOnce,
                true,
            )
        });

        let mut session = NativeClientIoSession::connect(addr).unwrap();
        session
            .send_command_only(ClientCommand::SetChunkView(ChunkView {
                center: ChunkPos::new(32, 0),
                render_distance: 0,
                chunk_tracking_radius: 0,
            }))
            .unwrap();
        let updates = wait_for_remote_updates(&mut session, |updates| {
            chunk_snapshot_opt(updates, ChunkPos::new(0, 0)).is_some()
                && updates.iter().any(|update| {
                    matches!(
                        update,
                        ServerUpdate::WorldInfo { topology: received, .. }
                            if *received == topology
                    )
                })
        });
        assert!(
            updates
                .iter()
                .all(|update| !matches!(update, ServerUpdate::ChunkSnapshot(snapshot) if snapshot.pos.x == 32))
        );

        drop(session);
        server.join().unwrap().unwrap();
    }

    fn spawn_serve_once_server(
        seed: i64,
        world: DedicatedWorldSelection,
    ) -> (std::thread::JoinHandle<Result<()>>, std::net::SocketAddr) {
        spawn_serve_once_server_with_profile(seed, WorldGenerationProfile::Overworld, world)
    }

    fn spawn_serve_once_server_with_profile(
        seed: i64,
        profile: WorldGenerationProfile,
        world: DedicatedWorldSelection,
    ) -> (std::thread::JoinHandle<Result<()>>, std::net::SocketAddr) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            run_server_loop_with_profile(listener, seed, profile, world, ServerRunMode::ServeOnce)
        });
        (server, addr)
    }

    fn chunk_snapshot(updates: &[ServerUpdate], pos: ChunkPos) -> &ChunkSnapshot {
        chunk_snapshot_opt(updates, pos)
            .unwrap_or_else(|| panic!("missing chunk snapshot for {pos:?}"))
    }

    fn chunk_snapshot_opt(updates: &[ServerUpdate], pos: ChunkPos) -> Option<&ChunkSnapshot> {
        updates.iter().find_map(|update| match update {
            ServerUpdate::ChunkSnapshot(snapshot) if snapshot.pos == pos => Some(snapshot),
            _ => None,
        })
    }

    fn player_position_teleport_id(updates: &[ServerUpdate]) -> u32 {
        player_position_teleport_id_opt(updates).expect("missing player position update")
    }

    fn player_position_teleport_id_opt(updates: &[ServerUpdate]) -> Option<u32> {
        player_position_update_opt(updates).map(|update| update.teleport_id)
    }

    fn player_position_update_opt(
        updates: &[ServerUpdate],
    ) -> Option<&mclone_protocol::PlayerPositionUpdate> {
        updates.iter().find_map(|update| match update {
            ServerUpdate::PlayerPosition(update) => Some(update),
            _ => None,
        })
    }

    fn wait_for_remote_updates(
        session: &mut NativeClientIoSession,
        ready: impl Fn(&[ServerUpdate]) -> bool,
    ) -> Vec<ServerUpdate> {
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut updates = Vec::new();
        loop {
            while let Some(batch) = session.try_drain_update_batch().unwrap() {
                updates.extend(batch.into_updates());
            }
            if ready(&updates) {
                return updates;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for autonomous dedicated publication; received {} updates",
                updates.len()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn first_non_air_block(snapshot: &ChunkSnapshot) -> BlockPos {
        let max_break_y = (snapshot.min_y + snapshot.height - 1).min(255);
        for y in (snapshot.min_y..=max_break_y).rev() {
            for local_z in 0..16 {
                for local_x in 0..16 {
                    let pos = BlockPos::new(
                        snapshot.pos.min_block_x() + local_x,
                        y,
                        snapshot.pos.min_block_z() + local_z,
                    );
                    if snapshot_block_state(snapshot, pos) != AIR_BLOCK_STATE_ID {
                        return pos;
                    }
                }
            }
        }
        panic!("snapshot for {:?} had no non-air blocks", snapshot.pos);
    }

    fn snapshot_block_state(snapshot: &ChunkSnapshot, pos: BlockPos) -> BlockStateId {
        if pos.chunk_pos() != snapshot.pos
            || pos.y < snapshot.min_y
            || pos.y >= snapshot.min_y + snapshot.height
        {
            return AIR_BLOCK_STATE_ID;
        }
        let section_y = block_to_section_coord(pos.y);
        let Some(section) = snapshot
            .sections
            .iter()
            .find(|section| section.section_y == section_y)
        else {
            return AIR_BLOCK_STATE_ID;
        };
        let local_x = local_block_coord(pos.x);
        let local_y = local_section_block_coord(pos.y);
        let local_z = local_block_coord(pos.z);
        let blocks = section.unpack_block_state_ids();
        blocks[chunk_section_index(local_x, local_y, local_z)]
    }

    fn move_near_block_command(pos: BlockPos) -> ClientCommand {
        ClientCommand::move_player(MovePlayerCommand::PosRot {
            position: Vec3d::new(pos.x as f64 + 0.5, pos.y as f64, pos.z as f64 + 0.5),
            y_rot_degrees: 0.0,
            x_rot_degrees: 0.0,
            on_ground: true,
        })
    }

    fn break_block_command(pos: BlockPos) -> ClientCommand {
        ClientCommand::PlayerAction(PlayerActionCommand {
            pos,
            direction: Direction::Up,
            kind: PlayerActionKind::DebugInstantBreak,
        })
    }

    fn has_block_delta_for_block(
        updates: &[ServerUpdate],
        pos: BlockPos,
        block_state: BlockStateId,
    ) -> bool {
        let chunk_pos = pos.chunk_pos();
        let section_y = block_to_section_coord(pos.y);
        let local_x = local_block_coord(pos.x) as u8;
        let local_y = local_section_block_coord(pos.y) as u8;
        let local_z = local_block_coord(pos.z) as u8;

        updates.iter().any(|update| match update {
            ServerUpdate::SectionBlockUpdates {
                pos,
                section_y: update_section_y,
                updates,
            } if *pos == chunk_pos && *update_section_y == section_y => {
                updates.iter().any(|update| {
                    update.local_x == local_x
                        && update.local_y == local_y
                        && update.local_z == local_z
                        && update.block_state == block_state
                })
            }
            _ => false,
        })
    }

    fn unique_temp_dir(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        path.push(format!("mclone-{name}-{}-{nanos}", std::process::id()));
        path
    }
}
