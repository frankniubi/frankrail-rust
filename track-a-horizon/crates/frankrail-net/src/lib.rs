//! `frankrail-net`: Full-stack Rust multiplayer protocol, dual-protocol Minecraft 1.20.1 SLP ping
//! responder, dynamic 9-region chunk streamer, persistent atomic world delta store with rollback,
//! async 20 TPS `frankrail-tsc` server, non-blocking client handle, and native `frankrailai` HTTP
//! Control API.

pub mod chunk_streamer;
pub mod client;
pub mod error;
pub mod http_api;
pub mod mc_slp;
pub mod protocol;
pub mod server;
pub mod world_delta;

pub use chunk_streamer::{AabbScanResult, CachedRawChunk, ChunkCacheStats, RegionChunkStore, ScannedBlock};
pub use client::{FrankRailNetClient, WelcomeInfo};
pub use error::{NetError, Result};
pub use http_api::{HttpJsonResponse, http_json_request};
pub use mc_slp::{MC_PROTOCOL_1_20_1, MC_VERSION_NAME, McSlpProbeResult, SlpStatusInfo, probe_mc_slp};
pub use protocol::{
    BlockEditEntry, C2S, DecodedChunkBlob, NetLiftCabin, NetPlatformArrival, NetPlatformDoorState,
    NetVehicleCar, PROTOCOL_MAGIC, PROTOCOL_VERSION, PlayerMoveMode, RemotePlayerState, S2C,
    WorldSummary, decode_chunk_blob, encode_chunk_blob,
};
pub use server::{ActiveVehicleSummary, FrankRailNetServer, RouteInfo, ServerConfig, ServerSimStats, StationInfo};
pub use world_delta::{ApplyBatchResult, DeltaStats, RollbackResult, SnapshotRecord, SnapshotSummary, WorldDeltaStore};
