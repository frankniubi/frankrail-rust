//! Full Async Multiplayer FrankRail Rust Server (`FrankRailNetServer`).
//!
//! Features:
//! - Dual-protocol TCP acceptor on one port: auto-detects `b"FRNK"` (native Rust multiplayer
//!   protocol v1) vs Minecraft Java Edition 1.20.1 (`protocol 763`) SLP Ping!
//! - Dedicated 20 TPS `frankrail_tsc::Simulator` loop running all 12,468 rails, 443 stations,
//!   1,306 platforms, 304 routes, 175 sidings, 380+ live vehicles, and 237 lifts, publishing
//!   Zstd-compressed `TransitSnapshot`s (with live APG/PSD platform door states & PIDS arrivals)
//!   at 20 Hz to all connected clients.
//! - On-demand 9-region chunk streaming (`RegionChunkStore`) overlaid with atomic persistent edits
//!   (`WorldDeltaStore`).
//! - Full multiplayer avatar sync, chat, and slash commands (`/tp`, `/station <query>`, `/time`,
//!   `/train list`, `/save`, `/metrics`, `/help`, `@ai ...`).
//! - Native `frankrailai` HTTP Control API (`/api/v1/status`, `/api/v1/mtr`, `/api/v1/apply`,
//!   `/api/v1/rollback`, `/api/v1/scan`).

use crate::chunk_streamer::RegionChunkStore;
use crate::error::{NetError, Result};
use crate::http_api;
use crate::mc_slp::{SlpStatusInfo, handle_slp_connection};
use crate::protocol::{
    BlockEditEntry, C2S, NetLiftCabin, NetPlatformArrival, NetPlatformDoorState, NetVehicleCar,
    PROTOCOL_MAGIC, PROTOCOL_VERSION, PlayerMoveMode, RemotePlayerState, S2C, WorldSummary,
    now_unix_ms, read_c2s, write_s2c,
};
use crate::world_delta::WorldDeltaStore;
use ahash::AHashMap;
use frankrail_tsc::model::{Lift, PathData};
use frankrail_tsc::sim::SidingRuntime;
use frankrail_tsc::types::{binary_search_conditional, clamp_safe_f64, Vector};
use frankrail_tsc::{Simulator, WorldData};
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

const MSPT_WINDOW: usize = 200;
const PLAYER_CHANNEL_CAP: usize = 512;
const WATCHED_PIDS_PLATFORMS: usize = 32;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub world_dir: PathBuf,
    pub overlay_dir: PathBuf,
    pub bind_addr: SocketAddr,
    pub http_bind_addr: Option<SocketAddr>,
    pub motd: Option<String>,
    pub max_players: u32,
    pub chunk_cache_capacity: usize,
    pub spawn_pos: [f64; 3],
    pub snapshot_hz: u32,
}

impl ServerConfig {
    pub fn new(world_dir: impl Into<PathBuf>, overlay_dir: impl Into<PathBuf>) -> Self {
        Self {
            world_dir: world_dir.into(),
            overlay_dir: overlay_dir.into(),
            bind_addr: "127.0.0.1:25575".parse().unwrap(),
            http_bind_addr: Some("127.0.0.1:25580".parse().unwrap()),
            motd: None,
            max_players: 64,
            chunk_cache_capacity: 512,
            spawn_pos: [186.5, 72.0, -368.5], // Shuyuan North / 树园北
            snapshot_hz: 20,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StationInfo {
    pub id: i64,
    pub name: String,
    pub display_name: String,
    pub center: [f64; 3],
    pub exits: Vec<String>,
    pub platform_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteInfo {
    pub id: i64,
    pub name: String,
    pub color: [u8; 3],
    pub platform_count: usize,
    pub transport_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveVehicleSummary {
    pub vehicle_id: i64,
    pub siding_id: i64,
    pub route_name: String,
    pub speed_mps: f32,
    pub on_route: bool,
    pub car_count: u8,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerSimStats {
    pub ticks_executed: u64,
    pub sim_millis: i64,
    pub tps: f32,
    pub mean_mspt: f64,
    pub p50_mspt: f64,
    pub p95_mspt: f64,
    pub p99_mspt: f64,
    pub max_mspt: f64,
    pub active_sidings: usize,
    pub active_vehicles: usize,
    pub on_route_vehicles: usize,
    pub active_cars: usize,
    pub active_lifts: usize,
}

pub(crate) struct LiveSimState {
    pub latest_snapshot: Arc<S2C>,
    pub stats: ServerSimStats,
    pub active_vehicles_summary: Vec<ActiveVehicleSummary>,
}

struct PlayerSlot {
    state: RemotePlayerState,
    tx: mpsc::Sender<Arc<S2C>>,
}

pub(crate) struct ServerState {
    pub world_summary: WorldSummary,
    pub motd: String,
    pub max_players: u32,
    pub spawn_pos: [f64; 3],
    pub stations_index: Vec<StationInfo>,
    pub routes_index: Vec<RouteInfo>,
    pub chunk_store: Arc<RegionChunkStore>,
    pub delta_store: Arc<WorldDeltaStore>,
    pub sim_state: RwLock<LiveSimState>,
    pub time_of_day: RwLock<f32>,
    players: RwLock<AHashMap<u32, PlayerSlot>>,
    pub ai_inbox: Mutex<VecDeque<(u64, String, String)>>,
    next_player_id: AtomicU32,
    pub shutdown_flag: AtomicBool,
}

impl ServerState {
    pub(crate) fn list_players(&self) -> Vec<RemotePlayerState> {
        let mut list: Vec<RemotePlayerState> = self
            .players
            .read()
            .values()
            .map(|p| p.state.clone())
            .collect();
        list.sort_by_key(|p| p.player_id);
        list
    }

    pub(crate) fn online_usernames(&self) -> Vec<String> {
        let mut names: Vec<(u32, String)> = self
            .players
            .read()
            .values()
            .map(|p| (p.state.player_id, p.state.username.clone()))
            .collect();
        names.sort_by_key(|(id, _)| *id);
        names.into_iter().map(|(_, n)| n).collect()
    }

    pub(crate) fn broadcast_reliable(&self, pkt: Arc<S2C>, exclude_id: Option<u32>) {
        let targets: Vec<mpsc::Sender<Arc<S2C>>> = self
            .players
            .read()
            .iter()
            .filter(|&(&id, _)| exclude_id != Some(id))
            .map(|(_, slot)| slot.tx.clone())
            .collect();
        for tx in targets {
            let _ = tx.try_send(pkt.clone());
        }
    }

    pub(crate) fn broadcast_snapshot(&self, pkt: Arc<S2C>) {
        let targets: Vec<mpsc::Sender<Arc<S2C>>> = self
            .players
            .read()
            .values()
            .map(|slot| slot.tx.clone())
            .collect();
        for tx in targets {
            // Preserve headroom for reliable packets (BlockDelta, Chat, ChunkBlob, Pong)
            if tx.capacity() > 64 {
                let _ = tx.try_send(pkt.clone());
            }
        }
    }

    fn send_to_player(&self, player_id: u32, pkt: Arc<S2C>) {
        let tx_opt = self.players.read().get(&player_id).map(|s| s.tx.clone());
        if let Some(tx) = tx_opt {
            let _ = tx.try_send(pkt);
        }
    }
}

/// Running instance of [`FrankRailNetServer`] with bound addresses and clean shutdown.
pub struct FrankRailNetServer {
    game_addr: SocketAddr,
    http_addr: Option<SocketAddr>,
    state: Arc<ServerState>,
    accept_task: Option<tokio::task::JoinHandle<()>>,
    http_task: Option<tokio::task::JoinHandle<()>>,
    sim_thread: Option<JoinHandle<()>>,
}

impl FrankRailNetServer {
    /// Start the full-stack Rust multiplayer server (dual-protocol TCP + 20 TPS `frankrail-tsc`
    /// simulator + 9-region chunk streamer + persistent delta store + optional HTTP Control API).
    pub async fn start(config: ServerConfig) -> Result<Self> {
        let mtr_dir = config
            .world_dir
            .join("mtr")
            .join("minecraft")
            .join("overworld");
        let world = if mtr_dir.is_dir() {
            WorldData::load_from_dir(&mtr_dir, true).map_err(NetError::Protocol)?
        } else {
            WorldData::load_from_dir(std::path::Path::new(""), false)
                .map_err(NetError::Protocol)?
        };

        let chunk_store = Arc::new(RegionChunkStore::open(
            &config.world_dir,
            config.chunk_cache_capacity,
        )?);
        let delta_store = Arc::new(WorldDeltaStore::open(&config.overlay_dir)?);

        let world_name = config
            .world_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("frankrail")
            .to_string();

        let world_summary = WorldSummary {
            world_name,
            rails: world.rails.len(),
            stations: world.stations.len(),
            platforms: world.platforms.len(),
            routes: world.routes.len(),
            depots: world.depots.len(),
            sidings: world.sidings.len(),
            lifts: world.lifts.len(),
            region_files: chunk_store.region_count(),
            indexed_chunks: chunk_store.indexed_chunk_count(),
        };

        let stations_index = build_stations_index(&world);
        let routes_index = build_routes_index(&world);
        let (watched, watched_map) = build_watched_platforms(&world);

        let mut sim = Simulator::from_world(world);
        // Warm up 2 ticks so initial occupancy, signals, and depot-spawned vehicles are fully live
        sim.tick(50);
        sim.tick(50);
        let (init_snap, init_vehicles, init_cars, init_lifts) =
            build_transit_snapshot(&sim, &watched, &watched_map);

        let init_stats = ServerSimStats {
            ticks_executed: 2,
            sim_millis: sim.current_millis,
            tps: 20.0,
            mean_mspt: 0.0,
            p50_mspt: 0.0,
            p95_mspt: 0.0,
            p99_mspt: 0.0,
            max_mspt: 0.0,
            active_sidings: sim.sidings.len(),
            active_vehicles: sim.active_vehicle_count(),
            on_route_vehicles: sim.on_route_vehicle_count(),
            active_cars: init_cars,
            active_lifts: init_lifts,
        };

        let state = Arc::new(ServerState {
            world_summary,
            motd: config.motd.unwrap_or_default(),
            max_players: config.max_players,
            spawn_pos: config.spawn_pos,
            stations_index,
            routes_index,
            chunk_store,
            delta_store,
            sim_state: RwLock::new(LiveSimState {
                latest_snapshot: Arc::new(init_snap),
                stats: init_stats,
                active_vehicles_summary: init_vehicles,
            }),
            time_of_day: RwLock::new(0.25),
            players: RwLock::new(AHashMap::new()),
            ai_inbox: Mutex::new(VecDeque::with_capacity(64)),
            next_player_id: AtomicU32::new(1),
            shutdown_flag: AtomicBool::new(false),
        });

        let game_listener = TcpListener::bind(config.bind_addr).await?;
        let game_addr = game_listener.local_addr()?;

        let (http_addr, http_task) = if let Some(haddr) = config.http_bind_addr {
            let hlistener = TcpListener::bind(haddr).await?;
            let actual = hlistener.local_addr()?;
            let hstate = state.clone();
            let handle = tokio::spawn(async move {
                http_api::serve_http(hlistener, hstate).await;
            });
            (Some(actual), Some(handle))
        } else {
            (None, None)
        };

        // Dedicated 20 TPS OS thread running `frankrail_tsc::Simulator`
        let sim_state_ref = state.clone();
        let snap_stride = (20 / config.snapshot_hz.clamp(1, 20)).max(1) as u64;
        let sim_thread = thread::Builder::new()
            .name("frankrail-net-tsc-sim".into())
            .spawn(move || {
                run_sim_loop(sim, watched, watched_map, sim_state_ref, snap_stride);
            })?;

        // Dual-protocol TCP accept loop
        let accept_state = state.clone();
        let accept_task = tokio::spawn(async move {
            run_accept_loop(game_listener, accept_state).await;
        });

        Ok(Self {
            game_addr,
            http_addr,
            state,
            accept_task: Some(accept_task),
            http_task,
            sim_thread: Some(sim_thread),
        })
    }

    pub fn game_addr(&self) -> SocketAddr {
        self.game_addr
    }

    pub fn http_addr(&self) -> Option<SocketAddr> {
        self.http_addr
    }

    pub fn world_summary(&self) -> &WorldSummary {
        &self.state.world_summary
    }

    pub fn delta_store(&self) -> Arc<WorldDeltaStore> {
        self.state.delta_store.clone()
    }

    pub fn chunk_store(&self) -> Arc<RegionChunkStore> {
        self.state.chunk_store.clone()
    }

    pub fn online_player_count(&self) -> usize {
        self.state.players.read().len()
    }

    pub fn sim_stats(&self) -> ServerSimStats {
        self.state.sim_state.read().stats.clone()
    }

    /// Gracefully stop all server tasks, flush the delta journal, and join the simulation thread.
    pub async fn shutdown(mut self) {
        self.stop_inner();
        if let Some(t) = self.accept_task.take() {
            let _ = t.await;
        }
        if let Some(t) = self.http_task.take() {
            let _ = t.await;
        }
        if let Some(th) = self.sim_thread.take() {
            let _ = th.join();
        }
    }

    fn stop_inner(&self) {
        self.state.shutdown_flag.store(true, Ordering::Relaxed);
        let _ = self.state.delta_store.save_now();
    }
}

impl Drop for FrankRailNetServer {
    fn drop(&mut self) {
        self.stop_inner();
        if let Some(t) = self.accept_task.take() {
            t.abort();
        }
        if let Some(t) = self.http_task.take() {
            t.abort();
        }
        if let Some(th) = self.sim_thread.take() {
            let _ = th.join();
        }
    }
}

async fn run_accept_loop(listener: TcpListener, state: Arc<ServerState>) {
    loop {
        if state.shutdown_flag.load(Ordering::Relaxed) {
            break;
        }
        let accept = tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        let Ok(Ok((stream, _peer))) = accept else {
            continue;
        };
        let st = state.clone();
        tokio::spawn(async move {
            let _ = handle_incoming_tcp(stream, st).await;
        });
    }
}

async fn handle_incoming_tcp(mut stream: TcpStream, state: Arc<ServerState>) -> Result<()> {
    let _ = stream.set_nodelay(true);

    let mut head4 = [0u8; 4];
    match tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut head4)).await {
        Ok(Ok(_)) => {}
        // Silent TCP readiness probe or timeout -> close cleanly
        _ => return Ok(()),
    }

    if head4 == PROTOCOL_MAGIC {
        handle_frnk_client(stream, state).await
    } else {
        let slp = SlpStatusInfo {
            motd: state.motd.clone(),
            max_players: state.max_players,
            online_players: state.online_usernames(),
            rails_count: state.world_summary.rails,
        };
        handle_slp_connection(head4, stream, slp).await
    }
}

async fn handle_frnk_client(stream: TcpStream, state: Arc<ServerState>) -> Result<()> {
    let (mut reader, mut writer) = stream.into_split();

    // 1) Expect C2S::Hello
    let first = tokio::time::timeout(Duration::from_secs(5), read_c2s(&mut reader))
        .await
        .map_err(|_| NetError::Timeout("C2S::Hello timeout".into()))??;

    let (protocol_version, username) = match first {
        C2S::Hello {
            protocol_version,
            username,
            ..
        } => (protocol_version, username),
        other => {
            let _ = write_s2c(
                &mut writer,
                &S2C::Error {
                    code: 400,
                    message: format!("expected Hello packet first, got {:?}", other.kind_id()),
                },
            )
            .await;
            return Ok(());
        }
    };

    if protocol_version != PROTOCOL_VERSION {
        let _ = write_s2c(
            &mut writer,
            &S2C::Error {
                code: 426,
                message: format!(
                    "unsupported protocol version {protocol_version}; server expects {PROTOCOL_VERSION}"
                ),
            },
        )
        .await;
        return Ok(());
    }

    let clean_name = {
        let trimmed = username.trim();
        if trimmed.is_empty() {
            "Player".to_string()
        } else {
            trimmed.chars().take(32).collect()
        }
    };

    let player_id = state.next_player_id.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::channel::<Arc<S2C>>(PLAYER_CHANNEL_CAP);

    let new_player = RemotePlayerState {
        player_id,
        username: clean_name.clone(),
        x: state.spawn_pos[0],
        y: state.spawn_pos[1],
        z: state.spawn_pos[2],
        yaw: 0.0,
        pitch: 0.0,
        mode: PlayerMoveMode::Walk,
        riding_vehicle_id: None,
    };

    let initial_snap = state.sim_state.read().latest_snapshot.clone();
    let time_of_day = *state.time_of_day.read();

    // Register player and send Welcome + initial TransitSnapshot BEFORE inserting `tx` into
    // `state.players` so no concurrent 20 Hz broadcast can ever overtake `S2C::Welcome`!
    let existing_players = {
        let mut map = state.players.write();
        let existing: Vec<RemotePlayerState> = map.values().map(|s| s.state.clone()).collect();
        let welcome = Arc::new(S2C::Welcome {
            player_id,
            spawn: state.spawn_pos,
            time_of_day,
            world_info: state.world_summary.clone(),
            existing_players: existing.clone(),
        });
        let _ = tx.try_send(welcome);
        let _ = tx.try_send(initial_snap);
        map.insert(
            player_id,
            PlayerSlot {
                state: new_player.clone(),
                tx: tx.clone(),
            },
        );
        existing
    };
    let _ = existing_players;

    // Notify existing players
    state.broadcast_reliable(
        Arc::new(S2C::PlayerJoin {
            player: new_player.clone(),
        }),
        Some(player_id),
    );
    state.broadcast_reliable(
        Arc::new(S2C::ChatBroadcast {
            sender: "Server".to_string(),
            text: format!("{clean_name} joined FrankRail Horizon"),
            is_system: true,
        }),
        None,
    );

    // Spawn writer task
    let writer_task = tokio::spawn(async move {
        while let Some(pkt) = rx.recv().await {
            if write_s2c(&mut writer, &pkt).await.is_err() {
                break;
            }
        }
    });

    // Reader loop
    loop {
        if state.shutdown_flag.load(Ordering::Relaxed) {
            break;
        }
        let pkt = match read_c2s(&mut reader).await {
            Ok(p) => p,
            Err(_) => break,
        };
        match pkt {
            C2S::Hello { .. } => {}
            C2S::Move {
                x,
                y,
                z,
                yaw,
                pitch,
                mode,
                riding_vehicle_id,
            } => {
                if let Some(slot) = state.players.write().get_mut(&player_id) {
                    slot.state.x = x;
                    slot.state.y = y;
                    slot.state.z = z;
                    slot.state.yaw = yaw;
                    slot.state.pitch = pitch;
                    slot.state.mode = mode;
                    slot.state.riding_vehicle_id = riding_vehicle_id;
                }
                state.broadcast_reliable(
                    Arc::new(S2C::PlayerMove {
                        player_id,
                        x,
                        y,
                        z,
                        yaw,
                        pitch,
                        mode,
                        riding_vehicle_id,
                    }),
                    Some(player_id),
                );
            }
            C2S::RequestChunks { chunks } => {
                let chunk_store = state.chunk_store.clone();
                let delta_store = state.delta_store.clone();
                let tx_chunks = tx.clone();
                // Serve up to 64 chunks per request on blocking threadpool
                let batch: Vec<(i32, i32)> = chunks.into_iter().take(64).collect();
                tokio::spawn(async move {
                    for (cx, cz) in batch {
                        let cs = chunk_store.clone();
                        let ds = delta_store.clone();
                        let blob_res =
                            tokio::task::spawn_blocking(move || cs.get_chunk_blob(cx, cz, &ds))
                                .await;
                        if let Ok(Ok(Some(zstd_payload))) = blob_res
                            && tx_chunks
                                .send(Arc::new(S2C::ChunkBlob {
                                    cx,
                                    cz,
                                    zstd_payload,
                                }))
                                .await
                                .is_err()
                        {
                            break;
                        }
                    }
                });
            }
            C2S::BlockEdit {
                x,
                y,
                z,
                block_id,
                properties,
            } => {
                let edit = BlockEditEntry {
                    x,
                    y,
                    z,
                    block_id: block_id.clone(),
                    properties: properties.clone(),
                };
                match state.delta_store.apply_batch(
                    format!("player-edit-{clean_name}"),
                    clean_name.clone(),
                    vec![edit],
                ) {
                    Ok(_) => {
                        state.broadcast_reliable(
                            Arc::new(S2C::BlockDelta {
                                x,
                                y,
                                z,
                                block_id,
                                properties,
                                editor_id: player_id,
                            }),
                            None,
                        );
                    }
                    Err(e) => {
                        state.send_to_player(
                            player_id,
                            Arc::new(S2C::ChatBroadcast {
                                sender: "Server".to_string(),
                                text: format!("Block edit failed: {e}"),
                                is_system: true,
                            }),
                        );
                    }
                }
            }
            C2S::ChatOrCommand { text } => {
                handle_chat_or_command(&state, player_id, &clean_name, &text);
            }
            C2S::Ping { nonce, client_ms } => {
                state.send_to_player(
                    player_id,
                    Arc::new(S2C::Pong {
                        nonce,
                        client_ms,
                        server_ms: now_unix_ms(),
                    }),
                );
            }
        }
    }

    // Cleanup on disconnect
    state.players.write().remove(&player_id);
    writer_task.abort();
    state.broadcast_reliable(
        Arc::new(S2C::PlayerLeave {
            player_id,
            username: clean_name.clone(),
        }),
        None,
    );
    state.broadcast_reliable(
        Arc::new(S2C::ChatBroadcast {
            sender: "Server".to_string(),
            text: format!("{clean_name} left FrankRail Horizon"),
            is_system: true,
        }),
        None,
    );
    Ok(())
}

fn handle_chat_or_command(
    state: &Arc<ServerState>,
    player_id: u32,
    username: &str,
    raw_text: &str,
) {
    let text = raw_text.trim();
    if text.is_empty() {
        return;
    }

    if let Some(cmd_line) = text.strip_prefix('/') {
        let mut parts = cmd_line.split_whitespace();
        let cmd = parts.next().unwrap_or("").to_ascii_lowercase();
        let rest: String = cmd_line
            .get(cmd.len()..)
            .unwrap_or("")
            .trim()
            .to_string();

        match cmd.as_str() {
            "tp" => {
                let coords: Vec<f64> = rest
                    .split_whitespace()
                    .filter_map(|t| t.parse::<f64>().ok())
                    .collect();
                if coords.len() == 3 {
                    let (x, y, z) = (coords[0], coords[1], coords[2]);
                    let mut mode = PlayerMoveMode::Walk;
                    let mut yaw = 0.0;
                    let mut pitch = 0.0;
                    if let Some(slot) = state.players.write().get_mut(&player_id) {
                        slot.state.x = x;
                        slot.state.y = y;
                        slot.state.z = z;
                        slot.state.riding_vehicle_id = None;
                        mode = slot.state.mode;
                        yaw = slot.state.yaw;
                        pitch = slot.state.pitch;
                    }
                    state.broadcast_reliable(
                        Arc::new(S2C::PlayerMove {
                            player_id,
                            x,
                            y,
                            z,
                            yaw,
                            pitch,
                            mode,
                            riding_vehicle_id: None,
                        }),
                        None,
                    );
                    send_sys(
                        state,
                        player_id,
                        format!("Teleported {username} to ({x:.1}, {y:.1}, {z:.1})"),
                    );
                } else {
                    send_sys(state, player_id, "Usage: /tp <x> <y> <z>".to_string());
                }
            }
            "station" => {
                if rest.is_empty() {
                    send_sys(
                        state,
                        player_id,
                        format!(
                            "Usage: /station <query> ({} stations indexed)",
                            state.stations_index.len()
                        ),
                    );
                } else {
                    let needle = rest.to_lowercase();
                    let matches: Vec<&StationInfo> = state
                        .stations_index
                        .iter()
                        .filter(|s| {
                            s.name.to_lowercase().contains(&needle)
                                || s.display_name.to_lowercase().contains(&needle)
                        })
                        .take(5)
                        .collect();
                    if matches.is_empty() {
                        send_sys(
                            state,
                            player_id,
                            format!("No stations matching \"{rest}\""),
                        );
                    } else {
                        let summary: Vec<String> = matches
                            .iter()
                            .map(|s| {
                                format!(
                                    "{} @ ({:.1}, {:.1}, {:.1}) [{} plats, {} exits]",
                                    s.display_name,
                                    s.center[0],
                                    s.center[1],
                                    s.center[2],
                                    s.platform_count,
                                    s.exits.len()
                                )
                            })
                            .collect();
                        send_sys(state, player_id, format!("Stations: {}", summary.join(" ; ")));
                    }
                }
            }
            "time" => {
                let new_tod = match rest.to_ascii_lowercase().as_str() {
                    "day" => Some(0.25f32),
                    "noon" => Some(0.50f32),
                    "sunset" => Some(0.74f32),
                    "night" => Some(0.0f32),
                    other => other.parse::<f32>().ok().map(|v| v.rem_euclid(1.0)),
                };
                if let Some(tod) = new_tod {
                    *state.time_of_day.write() = tod;
                    let st = state.sim_state.read().stats.clone();
                    state.broadcast_reliable(
                        Arc::new(S2C::TimeSync {
                            time_of_day: tod,
                            server_tps: st.tps,
                            server_mspt: st.mean_mspt as f32,
                        }),
                        None,
                    );
                    state.broadcast_reliable(
                        Arc::new(S2C::ChatBroadcast {
                            sender: "Server".to_string(),
                            text: format!("{username} set time_of_day to {tod:.2} ({rest})"),
                            is_system: true,
                        }),
                        None,
                    );
                } else {
                    send_sys(
                        state,
                        player_id,
                        "Usage: /time day|sunset|night|<0.0..1.0>".to_string(),
                    );
                }
            }
            "train" => {
                let guard = state.sim_state.read();
                let st = &guard.stats;
                let samples: Vec<String> = guard
                    .active_vehicles_summary
                    .iter()
                    .filter(|v| v.on_route)
                    .take(5)
                    .map(|v| {
                        format!(
                            "#{} {} ({:.1}m/s @ {:.0},{:.0},{:.0})",
                            v.vehicle_id, v.route_name, v.speed_mps, v.x, v.y, v.z
                        )
                    })
                    .collect();
                send_sys(
                    state,
                    player_id,
                    format!(
                        "Trains: {} active ({} on-route, {} cars, {} lifts) | {}",
                        st.active_vehicles,
                        st.on_route_vehicles,
                        st.active_cars,
                        st.active_lifts,
                        samples.join("; ")
                    ),
                );
            }
            "save" => match state.delta_store.save_now() {
                Ok(ds) => send_sys(
                    state,
                    player_id,
                    format!(
                        "Saved delta overlay: {} active edits across {} chunks ({} snapshots)",
                        ds.active_edits, ds.affected_chunks, ds.snapshots
                    ),
                ),
                Err(e) => send_sys(state, player_id, format!("Save failed: {e}")),
            },
            "metrics" => {
                let st = state.sim_state.read().stats.clone();
                let cs = state.chunk_store.stats();
                let ds = state.delta_store.stats();
                send_sys(
                    state,
                    player_id,
                    format!(
                        "TPS {:.1} | MSPT avg {:.2}ms (p95 {:.2}ms) | {} players | {} vehicles, {} lifts | chunks {}/{} (hits={}, misses={}) | {} delta edits",
                        st.tps,
                        st.mean_mspt,
                        st.p95_mspt,
                        state.players.read().len(),
                        st.active_vehicles,
                        st.active_lifts,
                        cs.cached_raw_chunks,
                        cs.indexed_chunks,
                        cs.cache_hits,
                        cs.cache_misses,
                        ds.active_edits
                    ),
                );
            }
            "help" => {
                send_sys(
                    state,
                    player_id,
                    "Commands: /tp <x> <y> <z>, /station <query>, /time day|sunset|night, /train list, /save, /metrics, /help, @ai <msg>".to_string(),
                );
            }
            other => {
                send_sys(
                    state,
                    player_id,
                    format!("Unknown command '/{other}'. Type /help for commands."),
                );
            }
        }
        return;
    }

    if text.starts_with("@ai ") || text == "@ai" {
        let mut inbox = state.ai_inbox.lock();
        if inbox.len() >= 256 {
            inbox.pop_front();
        }
        inbox.push_back((now_unix_ms(), username.to_string(), text.to_string()));
        drop(inbox);
    }

    state.broadcast_reliable(
        Arc::new(S2C::ChatBroadcast {
            sender: username.to_string(),
            text: text.to_string(),
            is_system: false,
        }),
        None,
    );
}

fn send_sys(state: &Arc<ServerState>, player_id: u32, text: String) {
    state.send_to_player(
        player_id,
        Arc::new(S2C::ChatBroadcast {
            sender: "Server".to_string(),
            text,
            is_system: true,
        }),
    );
}

// ============================================================================
// 20 TPS `frankrail_tsc::Simulator` Loop & TransitSnapshot Builder
// ============================================================================

#[derive(Debug, Clone)]
struct WatchedPlatform {
    platform_id: i64,
    platform_name: String,
    station_name: String,
    default_route_name: String,
    default_destination: String,
    default_color: [u8; 3],
    default_cars: u8,
}

fn run_sim_loop(
    mut sim: Simulator,
    watched: Vec<WatchedPlatform>,
    watched_map: HashMap<i64, usize>,
    state: Arc<ServerState>,
    snap_stride: u64,
) {
    let mut tick: u64 = 3;
    let mut mspt_ring: VecDeque<f64> = VecDeque::with_capacity(MSPT_WINDOW);
    let mut max_mspt: f64 = 0.0;
    let mut scratch: Vec<f64> = Vec::with_capacity(MSPT_WINDOW);

    while !state.shutdown_flag.load(Ordering::Relaxed) {
        let t0 = Instant::now();
        sim.tick(50);
        let tick_ms = t0.elapsed().as_secs_f64() * 1000.0;

        if mspt_ring.len() == MSPT_WINDOW {
            mspt_ring.pop_front();
        }
        mspt_ring.push_back(tick_ms);
        if tick_ms > max_mspt {
            max_mspt = tick_ms;
        }

        let (snap_pkt, vehicles_summary, active_cars, active_lifts) =
            build_transit_snapshot(&sim, &watched, &watched_map);
        let snap_arc = Arc::new(snap_pkt);

        scratch.clear();
        scratch.extend(mspt_ring.iter().copied());
        scratch.sort_by(|a, b| a.total_cmp(b));
        let n = scratch.len().max(1);
        let mean = scratch.iter().sum::<f64>() / n as f64;
        let p50 = scratch[n / 2];
        let p95 = scratch[((n as f64 * 0.95) as usize).min(n - 1)];
        let p99 = scratch[((n as f64 * 0.99) as usize).min(n - 1)];
        let tps = if mean > 50.0 {
            (1000.0 / mean) as f32
        } else {
            20.0
        };

        let new_stats = ServerSimStats {
            ticks_executed: tick,
            sim_millis: sim.current_millis,
            tps,
            mean_mspt: mean,
            p50_mspt: p50,
            p95_mspt: p95,
            p99_mspt: p99,
            max_mspt,
            active_sidings: sim.sidings.len(),
            active_vehicles: sim.active_vehicle_count(),
            on_route_vehicles: sim.on_route_vehicle_count(),
            active_cars,
            active_lifts,
        };

        {
            let mut guard = state.sim_state.write();
            guard.latest_snapshot = snap_arc.clone();
            guard.stats = new_stats.clone();
            guard.active_vehicles_summary = vehicles_summary;
        }

        if tick.is_multiple_of(snap_stride) {
            state.broadcast_snapshot(snap_arc);
        }
        if tick.is_multiple_of(20) {
            let tod = *state.time_of_day.read();
            state.broadcast_snapshot(Arc::new(S2C::TimeSync {
                time_of_day: tod,
                server_tps: new_stats.tps,
                server_mspt: new_stats.mean_mspt as f32,
            }));
        }

        tick += 1;
        let used = t0.elapsed();
        if let Some(rem) = Duration::from_millis(50).checked_sub(used) {
            thread::sleep(rem);
        }
    }
}

fn hex_to_rgb_u8(c: i64) -> [u8; 3] {
    let u = (c as u32) & 0x00FF_FFFF;
    if u == 0 {
        return [54, 131, 93];
    }
    [
        ((u >> 16) & 0xFF) as u8,
        ((u >> 8) & 0xFF) as u8,
        (u & 0xFF) as u8,
    ]
}

fn format_mtr_name(raw: &str) -> String {
    let main = raw.split("||").next().unwrap_or(raw);
    let parts: Vec<&str> = main
        .split('|')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(2)
        .collect();
    if parts.is_empty() {
        raw.trim().to_string()
    } else {
        parts.join(" | ")
    }
}

fn build_stations_index(world: &WorldData) -> Vec<StationInfo> {
    let mut plat_counts: AHashMap<usize, (usize, f64, f64, f64)> = AHashMap::new();
    for p in &world.platforms {
        if let Some(si) = p.station_idx {
            let mid = p.mid_position();
            let entry = plat_counts.entry(si).or_insert((0, 0.0, 0.0, 0.0));
            entry.0 += 1;
            entry.1 += mid.x as f64;
            entry.2 += mid.y as f64;
            entry.3 += mid.z as f64;
        }
    }

    world
        .stations
        .iter()
        .enumerate()
        .map(|(si, st)| {
            let (pcount, center) = if let Some(&(cnt, sx, sy, sz)) = plat_counts.get(&si)
                && cnt > 0
            {
                (cnt, [sx / cnt as f64, sy / cnt as f64, sz / cnt as f64])
            } else {
                let cx = ((st.min_x() as f64) + (st.max_x() as f64)) * 0.5;
                let cz = ((st.min_z() as f64) + (st.max_z() as f64)) * 0.5;
                (0, [cx, 64.0, cz])
            };
            StationInfo {
                id: st.id,
                name: st.name.clone(),
                display_name: format_mtr_name(&st.name),
                center,
                exits: st.exits.iter().map(|e| e.name.clone()).collect(),
                platform_count: pcount,
            }
        })
        .collect()
}

fn build_routes_index(world: &WorldData) -> Vec<RouteInfo> {
    world
        .routes
        .iter()
        .map(|r| RouteInfo {
            id: r.id,
            name: format_mtr_name(&r.name),
            color: hex_to_rgb_u8(r.color),
            platform_count: r.route_platform_data.len(),
            transport_mode: format!("{:?}", r.transport_mode).to_ascii_uppercase(),
        })
        .collect()
}

fn build_watched_platforms(world: &WorldData) -> (Vec<WatchedPlatform>, HashMap<i64, usize>) {
    let center_x = 186.5f64;
    let center_z = -368.5f64;

    let mut candidates: Vec<(f64, usize)> = world
        .platforms
        .iter()
        .enumerate()
        .filter(|(pi, p)| {
            !p.name.is_empty() && p.station_idx.is_some() && !world.platform_routes[*pi].is_empty()
        })
        .map(|(pi, p)| {
            let mid = p.mid_position();
            let dx = mid.x as f64 - center_x;
            let dz = mid.z as f64 - center_z;
            let dist = (dx * dx + dz * dz).sqrt();
            let boost = p
                .station_idx
                .map(|si| {
                    let nm = &world.stations[si].name;
                    if nm.contains("树园北") || nm.contains("North Treetrunk") {
                        -10_000.0
                    } else {
                        0.0
                    }
                })
                .unwrap_or(0.0);
            (dist + boost, pi)
        })
        .collect();

    candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut watched = Vec::with_capacity(WATCHED_PIDS_PLATFORMS);
    let mut id_map = HashMap::new();
    for (_, pi) in candidates.into_iter().take(WATCHED_PIDS_PLATFORMS) {
        let p = &world.platforms[pi];
        let station_name = p
            .station_idx
            .map(|si| format_mtr_name(&world.stations[si].name))
            .unwrap_or_else(|| "Station".into());
        let route_idx = world.platform_routes[pi]
            .iter()
            .copied()
            .find(|&ri| !world.routes[ri].hidden)
            .or_else(|| world.platform_routes[pi].first().copied());

        let (route_name, dest_name, color) = if let Some(ri) = route_idx {
            let r = &world.routes[ri];
            let rname = format_mtr_name(&r.name);
            let custom = r
                .route_platform_data
                .iter()
                .find(|rp| rp.platform_id == p.id && !rp.custom_destination.is_empty())
                .map(|rp| format_mtr_name(&rp.custom_destination));
            let terminus = r
                .route_platform_data
                .last()
                .and_then(|rp| world.platform_id_to_idx.get(&rp.platform_id))
                .and_then(|&last_pi| world.platforms[last_pi].station_idx)
                .map(|si| format_mtr_name(&world.stations[si].name));
            let dest = custom.or(terminus).unwrap_or_else(|| rname.clone());
            let col = if r.color != 0 {
                hex_to_rgb_u8(r.color)
            } else {
                [54, 131, 93]
            };
            (rname, dest, col)
        } else {
            ("Local".into(), station_name.clone(), [54, 131, 93])
        };

        let idx = watched.len();
        id_map.insert(p.id, idx);
        watched.push(WatchedPlatform {
            platform_id: p.id,
            platform_name: p.name.clone(),
            station_name,
            default_route_name: route_name,
            default_destination: dest_name,
            default_color: color,
            default_cars: 6,
        });
    }
    (watched, id_map)
}

fn eval_path_pos(siding: &SidingRuntime, world: &WorldData, progress: f64) -> Option<Vector> {
    if siding.path.is_empty() {
        return None;
    }
    let clamped = progress.clamp(0.0, siding.total_distance.max(0.0));
    let idx =
        binary_search_conditional(&siding.path, |pd: &PathData| clamped >= pd.start_distance)?;
    let pd = &siding.path[idx];
    let raw = clamped - pd.start_distance;
    if let Some(ri) = pd.rail_idx {
        Some(world.rails[ri].rail_math.get_position(raw, pd.reverse_positions))
    } else {
        let ratio = clamp_safe_f64(raw / pd.cached_rail_length.max(1e-6), 0.0, 1.0);
        Some(Vector::new(
            pd.start_position.x as f64
                + ratio * (pd.end_position.x - pd.start_position.x) as f64
                + 0.5,
            pd.start_position.y as f64
                + ratio * (pd.end_position.y - pd.start_position.y) as f64
                + 0.5,
            pd.start_position.z as f64
                + ratio * (pd.end_position.z - pd.start_position.z) as f64
                + 0.5,
        ))
    }
}

fn eval_lift_cabin(lift: &Lift) -> NetLiftCabin {
    let (mut cx, mut cy, mut cz) = if let Some(f0) = lift.floors.first() {
        (
            f0.position.x as f64,
            f0.position.y as f64,
            f0.position.z as f64,
        )
    } else {
        (0.0, 64.0, 0.0)
    };
    let mut current_floor = lift
        .floors
        .first()
        .map(|f| f.number.clone())
        .unwrap_or_default();

    if lift.floors.len() >= 2 && lift.distances.len() == lift.floors.len() {
        let prog = lift.rail_progress.max(0.0);
        for i in 1..lift.floors.len() {
            let d0 = lift.distances[i - 1] as f64;
            let d1 = lift.distances[i] as f64;
            if prog <= d1 || i + 1 == lift.floors.len() {
                let t = if (d1 - d0).abs() > 1e-6 {
                    ((prog - d0) / (d1 - d0)).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let p0 = lift.floors[i - 1].position;
                let p1 = lift.floors[i].position;
                cx = p0.x as f64 + (p1.x - p0.x) as f64 * t;
                cy = p0.y as f64 + (p1.y - p0.y) as f64 * t;
                cz = p0.z as f64 + (p1.z - p0.z) as f64 * t;
                current_floor = if t >= 0.5 {
                    lift.floors[i].number.clone()
                } else {
                    lift.floors[i - 1].number.clone()
                };
                break;
            }
        }
    }

    let h = (lift.height as f32).clamp(2.0, 4.0);
    NetLiftCabin {
        lift_id: lift.id,
        name: format_mtr_name(&lift.name),
        x: cx + lift.offset_x + 0.5,
        y: cy + lift.offset_y + (h as f64) * 0.5,
        z: cz + lift.offset_z + 0.5,
        width: (lift.width as f32).clamp(2.0, 6.0),
        height: h,
        depth: (lift.depth as f32).clamp(2.0, 6.0),
        angle_deg: lift.angle.angle_degrees(),
        door_open: if lift.stopping_cool_down > 0 { 1.0 } else { 0.0 },
        color_rgb: hex_to_rgb_u8(lift.color),
        current_floor,
    }
}

struct ArrivalCandidate {
    eta_s: u32,
    route_name: String,
    dest: String,
    color: [u8; 3],
    cars: u8,
}

fn build_transit_snapshot(
    sim: &Simulator,
    watched: &[WatchedPlatform],
    watched_map: &HashMap<i64, usize>,
) -> (S2C, Vec<ActiveVehicleSummary>, usize, usize) {
    let mut vehicles = Vec::with_capacity(sim.active_vehicle_count() * 4);
    let mut summaries = Vec::with_capacity(sim.active_vehicle_count());
    let mut doors_map: AHashMap<i64, NetPlatformDoorState> = AHashMap::new();
    let mut arrivals_by_plat: HashMap<i64, Vec<ArrivalCandidate>> =
        HashMap::with_capacity(watched.len());

    for siding in &sim.sidings {
        let model_siding = &sim.world.sidings[siding.siding_idx];
        let depot_opt = siding.depot_idx.map(|di| &sim.world.depots[di]);

        let (route_name, route_color_i64, route_dest) = depot_opt
            .and_then(|d| d.route_ids.first())
            .and_then(|rid| sim.world.route_id_to_idx.get(rid))
            .map(|&ri| {
                let r = &sim.world.routes[ri];
                let dest = r
                    .route_platform_data
                    .last()
                    .and_then(|rp| sim.world.platform_id_to_idx.get(&rp.platform_id))
                    .and_then(|&pi| sim.world.platforms[pi].station_idx)
                    .map(|si| format_mtr_name(&sim.world.stations[si].name))
                    .unwrap_or_else(|| format_mtr_name(&r.name));
                (format_mtr_name(&r.name), r.color, dest)
            })
            .unwrap_or_else(|| {
                let col = depot_opt.map(|d| d.color).unwrap_or(model_siding.color);
                (format_mtr_name(&model_siding.name), col, String::new())
            });

        let livery_rgb = hex_to_rgb_u8(route_color_i64);
        let mode_str = format!("{:?}", siding.transport_mode).to_ascii_uppercase();
        let car_specs = &model_siding.vehicle_cars;
        let car_count_u8 = car_specs.len().clamp(1, 24) as u8;

        for v in &siding.vehicles {
            let speed_mps = (v.speed * 1000.0) as f32;
            let door_open = if v.door_target {
                1.0
            } else if v.door_cooldown > 0 {
                (v.door_cooldown as f32 / 4200.0).clamp(0.0, 1.0)
            } else {
                0.0
            };

            let mut head_xyz = None;
            if !siding.path.is_empty() && !car_specs.is_empty() {
                let mut cursor = v.rail_progress;
                let ncars = car_specs.len();
                for (ci, spec) in car_specs.iter().enumerate() {
                    let car_total = spec.total_length(ci == 0, ci + 1 == ncars).max(4.0);
                    let car_len = (spec.length as f32).clamp(3.0, 28.0);
                    let car_w = (spec.width as f32).clamp(2.0, 4.0);
                    let mid_prog = cursor - car_total * 0.5;
                    let bogie_span = (car_len as f64 * 0.35).max(1.0);
                    if let (Some(pf), Some(pb)) = (
                        eval_path_pos(siding, &sim.world, mid_prog + bogie_span),
                        eval_path_pos(siding, &sim.world, mid_prog - bogie_span),
                    ) {
                        let cx = (pf.x + pb.x) * 0.5;
                        let cy = (pf.y + pb.y) * 0.5 + 1.85;
                        let cz = (pf.z + pb.z) * 0.5;
                        let dx = pf.x - pb.x;
                        let dy = pf.y - pb.y;
                        let dz = pf.z - pb.z;
                        let horiz = (dx * dx + dz * dz).sqrt().max(1e-6);
                        let yaw = dx.atan2(dz) as f32;
                        let pitch = (-dy).atan2(horiz).clamp(-0.5, 0.5) as f32;
                        if head_xyz.is_none() {
                            head_xyz = Some((cx, cy, cz));
                        }
                        vehicles.push(NetVehicleCar {
                            vehicle_id: v.id,
                            siding_id: siding.siding_id,
                            car_index: ci as u8,
                            car_count: car_count_u8,
                            is_cab: ci == 0 || ci + 1 == ncars,
                            x: cx,
                            y: cy,
                            z: cz,
                            yaw,
                            pitch,
                            length: car_len,
                            width: car_w,
                            height: 3.1,
                            speed_mps,
                            door_open,
                            livery_rgb,
                            transport_mode: mode_str.clone(),
                        });
                    }
                    cursor -= car_total;
                }
            }

            let (hx, hy, hz) = head_xyz.unwrap_or_else(|| {
                let m = model_siding.mid_position();
                let (x, y, z) = (m.x as f64 + 0.5, m.y as f64 + 1.85, m.z as f64 + 0.5);
                vehicles.push(NetVehicleCar {
                    vehicle_id: v.id,
                    siding_id: siding.siding_id,
                    car_index: 0,
                    car_count: car_count_u8,
                    is_cab: true,
                    x,
                    y,
                    z,
                    yaw: 0.0,
                    pitch: 0.0,
                    length: 16.0,
                    width: 2.8,
                    height: 3.1,
                    speed_mps,
                    door_open,
                    livery_rgb,
                    transport_mode: mode_str.clone(),
                });
                (x, y, z)
            });
            summaries.push(ActiveVehicleSummary {
                vehicle_id: v.id,
                siding_id: siding.siding_id,
                route_name: route_name.clone(),
                speed_mps,
                on_route: v.is_on_route(siding.default_position),
                car_count: car_count_u8,
                x: hx,
                y: hy,
                z: hz,
            });

            // Platform door sync when vehicle doors are active at a platform
            if door_open > 0.0 && !siding.path.is_empty() {
                let cur_idx = binary_search_conditional(&siding.path, |pd: &PathData| {
                    v.rail_progress >= pd.start_distance
                })
                .unwrap_or(0);
                let prev_pid = cur_idx
                    .checked_sub(1)
                    .and_then(|i| siding.path.get(i))
                    .map(|pd| pd.saved_rail_base_id)
                    .filter(|id| *id != 0 && sim.world.platform_id_to_idx.contains_key(id));
                let cur_pid = siding
                    .path
                    .get(cur_idx)
                    .map(|pd| pd.saved_rail_base_id)
                    .filter(|id| *id != 0 && sim.world.platform_id_to_idx.contains_key(id));
                if let Some(pid) = prev_pid.or(cur_pid) {
                    doors_map.insert(
                        pid,
                        NetPlatformDoorState {
                            platform_id: pid,
                            open_ratio: door_open,
                            vehicle_id: Some(v.id),
                        },
                    );
                }
            }

            // Live ETA computation for watched PIDS platforms
            if v.is_on_route(siding.default_position) && !siding.path.is_empty() {
                let start_idx = binary_search_conditional(&siding.path, |pd: &PathData| {
                    v.rail_progress >= pd.start_distance
                })
                .unwrap_or(0);
                let est_speed_mps = (v.speed * 1000.0).max(12.0);
                for pd in &siding.path[start_idx..] {
                    if pd.saved_rail_base_id != 0
                        && watched_map.contains_key(&pd.saved_rail_base_id)
                    {
                        let rem = (pd.end_distance - v.rail_progress).max(0.0);
                        let eta_s = if rem < 1.5 && v.speed < 0.001 {
                            0
                        } else {
                            (rem / est_speed_mps).round() as u32
                        };
                        if eta_s <= 3600 {
                            arrivals_by_plat
                                .entry(pd.saved_rail_base_id)
                                .or_default()
                                .push(ArrivalCandidate {
                                    eta_s,
                                    route_name: route_name.clone(),
                                    dest: route_dest.clone(),
                                    color: livery_rgb,
                                    cars: car_count_u8,
                                });
                        }
                    }
                }
            }
        }
    }

    let lifts: Vec<NetLiftCabin> = sim.world.lifts.iter().map(eval_lift_cabin).collect();
    let platform_doors: Vec<NetPlatformDoorState> = doors_map.into_values().collect();

    let mut arrivals = Vec::with_capacity(watched.len());
    for wp in watched {
        if let Some(list) = arrivals_by_plat.get_mut(&wp.platform_id) {
            list.sort_by_key(|a| a.eta_s);
            let first = &list[0];
            let next_eta = if list.len() >= 2 {
                list[1].eta_s
            } else {
                first.eta_s.saturating_add(180)
            };
            arrivals.push(NetPlatformArrival {
                platform_id: wp.platform_id,
                station_name: wp.station_name.clone(),
                platform_name: wp.platform_name.clone(),
                route_name: if first.route_name.is_empty() {
                    wp.default_route_name.clone()
                } else {
                    first.route_name.clone()
                },
                destination: if first.dest.is_empty() {
                    wp.default_destination.clone()
                } else {
                    first.dest.clone()
                },
                route_color: first.color,
                eta_seconds: first.eta_s,
                car_count: first.cars,
                next_eta_seconds: next_eta,
                is_live_eta: true,
            });
        } else {
            arrivals.push(NetPlatformArrival {
                platform_id: wp.platform_id,
                station_name: wp.station_name.clone(),
                platform_name: wp.platform_name.clone(),
                route_name: wp.default_route_name.clone(),
                destination: wp.default_destination.clone(),
                route_color: wp.default_color,
                eta_seconds: 0,
                car_count: wp.default_cars,
                next_eta_seconds: 0,
                is_live_eta: false,
            });
        }
    }

    let car_count = vehicles.len();
    let lift_count = lifts.len();
    let snap = S2C::TransitSnapshot {
        sim_millis: sim.current_millis,
        vehicles,
        lifts,
        platform_doors,
        arrivals,
    };
    (snap, summaries, car_count, lift_count)
}
