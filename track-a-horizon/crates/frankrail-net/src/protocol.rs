//! FrankRail Native Rust Multiplayer Protocol v1 (`FRNK`).
//!
//! Wire framing:
//! - Connection header: 4-byte magic `b"FRNK"` (auto-distinguished from Minecraft Java VarInt
//!   handshake packets whose packet ID byte is `0x00`, never `b'R' = 0x52`).
//! - Frames: `[u32 BE payload_len][u8 kind_and_flags][payload bytes]`.
//!   Bit 7 (`0x80`) of `kind_and_flags` indicates that `payload` is Zstd-compressed; bulk packets
//!   such as `TransitSnapshot` and large `Welcome` packets are automatically Zstd-compressed, while
//!   `ChunkBlob` carries an already Zstd-compressed compact binary payload directly (`raw_nbt` +
//!   CRC32 + active `WorldDeltaStore` block overlay).

use crate::error::{NetError, Result};
use serde::{Deserialize, Serialize};
use std::io::Cursor;
use tokio::io::{AsyncRead, AsyncWrite};

pub const PROTOCOL_MAGIC: [u8; 4] = *b"FRNK";
pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_FRAME_LEN: usize = 16 * 1024 * 1024; // 16 MiB safety bound
pub const FLAG_ZSTD: u8 = 0x80;
pub const ZSTD_AUTO_THRESHOLD: usize = 512;
pub const CHUNK_BLOB_MAGIC: u32 = 0x4652_4348; // "FRCH"

// C2S packet kind discriminants (bits 0..7)
const C2S_HELLO: u8 = 0x01;
const C2S_MOVE: u8 = 0x02;
const C2S_REQUEST_CHUNKS: u8 = 0x03;
const C2S_BLOCK_EDIT: u8 = 0x04;
const C2S_CHAT_OR_COMMAND: u8 = 0x05;
const C2S_PING: u8 = 0x06;

// S2C packet kind discriminants (bits 0..7)
const S2C_WELCOME: u8 = 0x01;
const S2C_CHUNK_BLOB: u8 = 0x02;
const S2C_BLOCK_DELTA: u8 = 0x03;
const S2C_PLAYER_JOIN: u8 = 0x04;
const S2C_PLAYER_MOVE: u8 = 0x05;
const S2C_PLAYER_LEAVE: u8 = 0x06;
const S2C_TRANSIT_SNAPSHOT: u8 = 0x07;
const S2C_CHAT_BROADCAST: u8 = 0x08;
const S2C_TIME_SYNC: u8 = 0x09;
const S2C_PONG: u8 = 0x0A;
const S2C_ERROR: u8 = 0x7F;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PlayerMoveMode {
    #[default]
    Walk,
    Fly,
    Ride,
    Spectate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockEditEntry {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub block_id: String,
    #[serde(default)]
    pub properties: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorldSummary {
    pub world_name: String,
    pub rails: usize,
    pub stations: usize,
    pub platforms: usize,
    pub routes: usize,
    pub depots: usize,
    pub sidings: usize,
    pub lifts: usize,
    pub region_files: usize,
    pub indexed_chunks: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemotePlayerState {
    pub player_id: u32,
    pub username: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub mode: PlayerMoveMode,
    pub riding_vehicle_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetVehicleCar {
    pub vehicle_id: i64,
    pub siding_id: i64,
    pub car_index: u8,
    pub car_count: u8,
    pub is_cab: bool,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f32,
    pub pitch: f32,
    pub length: f32,
    pub width: f32,
    pub height: f32,
    pub speed_mps: f32,
    pub door_open: f32,
    pub livery_rgb: [u8; 3],
    pub transport_mode: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetLiftCabin {
    pub lift_id: i64,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub width: f32,
    pub height: f32,
    pub depth: f32,
    pub angle_deg: f32,
    pub door_open: f32,
    pub color_rgb: [u8; 3],
    pub current_floor: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetPlatformDoorState {
    pub platform_id: i64,
    pub open_ratio: f32,
    pub vehicle_id: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetPlatformArrival {
    pub platform_id: i64,
    pub station_name: String,
    pub platform_name: String,
    pub route_name: String,
    pub destination: String,
    pub route_color: [u8; 3],
    pub eta_seconds: u32,
    pub car_count: u8,
    pub next_eta_seconds: u32,
    pub is_live_eta: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum C2S {
    Hello {
        protocol_version: u32,
        username: String,
        client_view_distance: u8,
    },
    Move {
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        mode: PlayerMoveMode,
        riding_vehicle_id: Option<i64>,
    },
    RequestChunks {
        chunks: Vec<(i32, i32)>,
    },
    BlockEdit {
        x: i32,
        y: i32,
        z: i32,
        block_id: String,
        properties: Vec<(String, String)>,
    },
    ChatOrCommand {
        text: String,
    },
    Ping {
        nonce: u64,
        client_ms: u64,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum S2C {
    Welcome {
        player_id: u32,
        spawn: [f64; 3],
        time_of_day: f32,
        world_info: WorldSummary,
        existing_players: Vec<RemotePlayerState>,
    },
    ChunkBlob {
        cx: i32,
        cz: i32,
        zstd_payload: Vec<u8>,
    },
    BlockDelta {
        x: i32,
        y: i32,
        z: i32,
        block_id: String,
        properties: Vec<(String, String)>,
        editor_id: u32,
    },
    PlayerJoin {
        player: RemotePlayerState,
    },
    PlayerMove {
        player_id: u32,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        mode: PlayerMoveMode,
        riding_vehicle_id: Option<i64>,
    },
    PlayerLeave {
        player_id: u32,
        username: String,
    },
    TransitSnapshot {
        sim_millis: i64,
        vehicles: Vec<NetVehicleCar>,
        lifts: Vec<NetLiftCabin>,
        platform_doors: Vec<NetPlatformDoorState>,
        arrivals: Vec<NetPlatformArrival>,
    },
    ChatBroadcast {
        sender: String,
        text: String,
        is_system: bool,
    },
    TimeSync {
        time_of_day: f32,
        server_tps: f32,
        server_mspt: f32,
    },
    Pong {
        nonce: u64,
        client_ms: u64,
        server_ms: u64,
    },
    Error {
        code: u16,
        message: String,
    },
}

impl C2S {
    pub fn kind_id(&self) -> u8 {
        match self {
            Self::Hello { .. } => C2S_HELLO,
            Self::Move { .. } => C2S_MOVE,
            Self::RequestChunks { .. } => C2S_REQUEST_CHUNKS,
            Self::BlockEdit { .. } => C2S_BLOCK_EDIT,
            Self::ChatOrCommand { .. } => C2S_CHAT_OR_COMMAND,
            Self::Ping { .. } => C2S_PING,
        }
    }
}

impl S2C {
    pub fn kind_id(&self) -> u8 {
        match self {
            Self::Welcome { .. } => S2C_WELCOME,
            Self::ChunkBlob { .. } => S2C_CHUNK_BLOB,
            Self::BlockDelta { .. } => S2C_BLOCK_DELTA,
            Self::PlayerJoin { .. } => S2C_PLAYER_JOIN,
            Self::PlayerMove { .. } => S2C_PLAYER_MOVE,
            Self::PlayerLeave { .. } => S2C_PLAYER_LEAVE,
            Self::TransitSnapshot { .. } => S2C_TRANSIT_SNAPSHOT,
            Self::ChatBroadcast { .. } => S2C_CHAT_BROADCAST,
            Self::TimeSync { .. } => S2C_TIME_SYNC,
            Self::Pong { .. } => S2C_PONG,
            Self::Error { .. } => S2C_ERROR,
        }
    }

    pub fn is_coalesceable_snapshot(&self) -> bool {
        matches!(self, Self::TransitSnapshot { .. } | Self::TimeSync { .. })
    }
}

/// Decoded contents of `S2C::ChunkBlob::zstd_payload`.
#[derive(Debug, Clone)]
pub struct DecodedChunkBlob {
    pub cx: i32,
    pub cz: i32,
    pub data_version: i32,
    pub raw_nbt_crc32: u32,
    pub region_file: String,
    /// Full uncompressed Minecraft 1.20.1 Anvil chunk NBT (blocks, SkyLight, BlockLight, block_entities).
    pub raw_nbt: Vec<u8>,
    /// Active `WorldDeltaStore` block overlay edits within `(cx, cz)`.
    pub delta_blocks: Vec<BlockEditEntry>,
}

/// Encode a `DecodedChunkBlob` into a compact Zstd-compressed binary payload.
pub fn encode_chunk_blob(blob: &DecodedChunkBlob) -> Result<Vec<u8>> {
    use byteorder::{BigEndian, WriteBytesExt};
    let mut raw = Vec::with_capacity(64 + blob.region_file.len() + blob.raw_nbt.len());
    raw.write_u32::<BigEndian>(CHUNK_BLOB_MAGIC)?;
    raw.write_i32::<BigEndian>(blob.cx)?;
    raw.write_i32::<BigEndian>(blob.cz)?;
    raw.write_i32::<BigEndian>(blob.data_version)?;
    raw.write_u32::<BigEndian>(blob.raw_nbt_crc32)?;

    let reg_bytes = blob.region_file.as_bytes();
    let reg_len = u16::try_from(reg_bytes.len())
        .map_err(|_| NetError::Protocol("region file name too long".into()))?;
    raw.write_u16::<BigEndian>(reg_len)?;
    raw.extend_from_slice(reg_bytes);

    let nbt_len = u32::try_from(blob.raw_nbt.len())
        .map_err(|_| NetError::Protocol("chunk NBT too large".into()))?;
    raw.write_u32::<BigEndian>(nbt_len)?;
    raw.extend_from_slice(&blob.raw_nbt);

    let delta_len = u32::try_from(blob.delta_blocks.len())
        .map_err(|_| NetError::Protocol("too many delta blocks in chunk".into()))?;
    raw.write_u32::<BigEndian>(delta_len)?;
    for edit in &blob.delta_blocks {
        raw.write_i32::<BigEndian>(edit.x)?;
        raw.write_i32::<BigEndian>(edit.y)?;
        raw.write_i32::<BigEndian>(edit.z)?;
        let bid = edit.block_id.as_bytes();
        let bid_len = u16::try_from(bid.len())
            .map_err(|_| NetError::Protocol("block_id too long".into()))?;
        raw.write_u16::<BigEndian>(bid_len)?;
        raw.extend_from_slice(bid);

        let prop_len = u16::try_from(edit.properties.len())
            .map_err(|_| NetError::Protocol("too many block properties".into()))?;
        raw.write_u16::<BigEndian>(prop_len)?;
        for (k, v) in &edit.properties {
            let kb = k.as_bytes();
            let vb = v.as_bytes();
            raw.write_u16::<BigEndian>(
                u16::try_from(kb.len())
                    .map_err(|_| NetError::Protocol("property key too long".into()))?,
            )?;
            raw.extend_from_slice(kb);
            raw.write_u16::<BigEndian>(
                u16::try_from(vb.len())
                    .map_err(|_| NetError::Protocol("property val too long".into()))?,
            )?;
            raw.extend_from_slice(vb);
        }
    }

    zstd::bulk::compress(&raw, 3).map_err(|e| NetError::Compression(e.to_string()))
}

/// Decompress and verify CRC32 on a `ChunkBlob::zstd_payload`.
pub fn decode_chunk_blob(zstd_payload: &[u8]) -> Result<DecodedChunkBlob> {
    use byteorder::{BigEndian, ReadBytesExt};
    let raw = zstd::stream::decode_all(Cursor::new(zstd_payload))
        .map_err(|e| NetError::Compression(e.to_string()))?;
    let mut r = Cursor::new(raw.as_slice());

    let magic = r.read_u32::<BigEndian>()?;
    if magic != CHUNK_BLOB_MAGIC {
        return Err(NetError::Protocol(format!(
            "invalid ChunkBlob magic 0x{magic:08X}"
        )));
    }
    let cx = r.read_i32::<BigEndian>()?;
    let cz = r.read_i32::<BigEndian>()?;
    let data_version = r.read_i32::<BigEndian>()?;
    let raw_nbt_crc32 = r.read_u32::<BigEndian>()?;

    let reg_len = r.read_u16::<BigEndian>()? as usize;
    let pos = r.position() as usize;
    if pos + reg_len > raw.len() {
        return Err(NetError::Protocol("truncated ChunkBlob region name".into()));
    }
    let region_file = String::from_utf8_lossy(&raw[pos..pos + reg_len]).into_owned();
    r.set_position((pos + reg_len) as u64);

    let nbt_len = r.read_u32::<BigEndian>()? as usize;
    let pos = r.position() as usize;
    if pos + nbt_len > raw.len() {
        return Err(NetError::Protocol("truncated ChunkBlob raw_nbt".into()));
    }
    let raw_nbt = raw[pos..pos + nbt_len].to_vec();
    r.set_position((pos + nbt_len) as u64);

    let actual_crc = crc32fast::hash(&raw_nbt);
    if actual_crc != raw_nbt_crc32 {
        return Err(NetError::Protocol(format!(
            "ChunkBlob ({cx},{cz}) CRC32 mismatch: expected 0x{raw_nbt_crc32:08X}, got 0x{actual_crc:08X}"
        )));
    }

    let delta_len = r.read_u32::<BigEndian>()? as usize;
    let mut delta_blocks = Vec::with_capacity(delta_len.min(4096));
    for _ in 0..delta_len {
        let x = r.read_i32::<BigEndian>()?;
        let y = r.read_i32::<BigEndian>()?;
        let z = r.read_i32::<BigEndian>()?;

        let bid_len = r.read_u16::<BigEndian>()? as usize;
        let p = r.position() as usize;
        if p + bid_len > raw.len() {
            return Err(NetError::Protocol("truncated delta block_id".into()));
        }
        let block_id = String::from_utf8_lossy(&raw[p..p + bid_len]).into_owned();
        r.set_position((p + bid_len) as u64);

        let prop_len = r.read_u16::<BigEndian>()? as usize;
        let mut properties = Vec::with_capacity(prop_len);
        for _ in 0..prop_len {
            let k_len = r.read_u16::<BigEndian>()? as usize;
            let pk = r.position() as usize;
            if pk + k_len > raw.len() {
                return Err(NetError::Protocol("truncated property key".into()));
            }
            let k = String::from_utf8_lossy(&raw[pk..pk + k_len]).into_owned();
            r.set_position((pk + k_len) as u64);

            let v_len = r.read_u16::<BigEndian>()? as usize;
            let pv = r.position() as usize;
            if pv + v_len > raw.len() {
                return Err(NetError::Protocol("truncated property value".into()));
            }
            let v = String::from_utf8_lossy(&raw[pv..pv + v_len]).into_owned();
            r.set_position((pv + v_len) as u64);
            properties.push((k, v));
        }

        delta_blocks.push(BlockEditEntry {
            x,
            y,
            z,
            block_id,
            properties,
        });
    }

    Ok(DecodedChunkBlob {
        cx,
        cz,
        data_version,
        raw_nbt_crc32,
        region_file,
        raw_nbt,
        delta_blocks,
    })
}

/// Write a `C2S` packet frame (`[u32 BE len][u8 kind|flags][payload]`).
pub async fn write_c2s<W: AsyncWrite + Unpin>(w: &mut W, pkt: &C2S) -> Result<()> {
    let raw = serde_json::to_vec(pkt)?;
    write_framed_bytes(w, pkt.kind_id(), &raw, raw.len() >= ZSTD_AUTO_THRESHOLD, 3).await
}

/// Read a `C2S` packet frame.
pub async fn read_c2s<R: AsyncRead + Unpin>(r: &mut R) -> Result<C2S> {
    let (_kind, payload) = read_framed_bytes(r).await?;
    Ok(serde_json::from_slice(&payload)?)
}

/// Write an `S2C` packet frame (`[u32 BE len][u8 kind|flags][payload]`).
/// `ChunkBlob` uses direct binary framing to avoid double-compressing `zstd_payload`.
/// `TransitSnapshot` and other bulk packets are Zstd-compressed automatically.
pub async fn write_s2c<W: AsyncWrite + Unpin>(w: &mut W, pkt: &S2C) -> Result<()> {
    match pkt {
        S2C::ChunkBlob {
            cx,
            cz,
            zstd_payload,
        } => {
            let mut buf = Vec::with_capacity(8 + zstd_payload.len());
            buf.extend_from_slice(&cx.to_be_bytes());
            buf.extend_from_slice(&cz.to_be_bytes());
            buf.extend_from_slice(zstd_payload);
            write_framed_bytes(w, S2C_CHUNK_BLOB, &buf, false, 0).await
        }
        _ => {
            let raw = serde_json::to_vec(pkt)?;
            let is_snap = matches!(pkt, S2C::TransitSnapshot { .. });
            let compress = is_snap || raw.len() >= ZSTD_AUTO_THRESHOLD;
            let level = if is_snap { 1 } else { 3 };
            write_framed_bytes(w, pkt.kind_id(), &raw, compress, level).await
        }
    }
}

/// Read an `S2C` packet frame.
pub async fn read_s2c<R: AsyncRead + Unpin>(r: &mut R) -> Result<S2C> {
    let (kind, payload) = read_framed_bytes(r).await?;
    if kind == S2C_CHUNK_BLOB {
        if payload.len() < 8 {
            return Err(NetError::Protocol("truncated S2C ChunkBlob frame".into()));
        }
        let cx = i32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]);
        let cz = i32::from_be_bytes([payload[4], payload[5], payload[6], payload[7]]);
        return Ok(S2C::ChunkBlob {
            cx,
            cz,
            zstd_payload: payload[8..].to_vec(),
        });
    }
    Ok(serde_json::from_slice(&payload)?)
}

async fn write_framed_bytes<W: AsyncWrite + Unpin>(
    w: &mut W,
    kind: u8,
    raw: &[u8],
    compress: bool,
    zstd_level: i32,
) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    let (wire_kind, owned_compressed): (u8, Option<Vec<u8>>) = if compress {
        let compressed = zstd::bulk::compress(raw, zstd_level)
            .map_err(|e| NetError::Compression(e.to_string()))?;
        if compressed.len() < raw.len() {
            (kind | FLAG_ZSTD, Some(compressed))
        } else {
            (kind, None)
        }
    } else {
        (kind, None)
    };
    let body = owned_compressed.as_deref().unwrap_or(raw);
    if body.len() > MAX_FRAME_LEN {
        return Err(NetError::Protocol(format!(
            "outbound frame too large: {} bytes",
            body.len()
        )));
    }
    let mut header = [0u8; 5];
    header[0..4].copy_from_slice(&(body.len() as u32).to_be_bytes());
    header[4] = wire_kind;
    w.write_all(&header).await?;
    w.write_all(body).await?;
    w.flush().await?;
    Ok(())
}

async fn read_framed_bytes<R: AsyncRead + Unpin>(r: &mut R) -> Result<(u8, Vec<u8>)> {
    use tokio::io::AsyncReadExt;
    let mut header = [0u8; 5];
    match r.read_exact(&mut header).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            return Err(NetError::Disconnected);
        }
        Err(e) => return Err(NetError::Io(e)),
    }
    let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    if len > MAX_FRAME_LEN {
        return Err(NetError::Protocol(format!(
            "inbound frame exceeds limit: {len} > {MAX_FRAME_LEN}"
        )));
    }
    let wire_kind = header[4];
    let is_zstd = (wire_kind & FLAG_ZSTD) != 0;
    let kind = wire_kind & !FLAG_ZSTD;

    let mut body = vec![0u8; len];
    r.read_exact(&mut body).await?;

    if is_zstd {
        let decoded = zstd::stream::decode_all(Cursor::new(&body))
            .map_err(|e| NetError::Compression(e.to_string()))?;
        Ok((kind, decoded))
    } else {
        Ok((kind, body))
    }
}

/// Current Unix epoch time in milliseconds.
pub fn now_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn test_wire_framing_roundtrip_and_zstd_bulk_compression() {
        // Small packet (uncompressed)
        let mut buf = Vec::new();
        let ping = C2S::Ping {
            nonce: 42,
            client_ms: 1_700_000_000_000,
        };
        write_c2s(&mut buf, &ping).await.unwrap();
        assert_eq!(buf[4] & FLAG_ZSTD, 0, "small Ping should not set FLAG_ZSTD");
        let mut cur = Cursor::new(buf.as_slice());
        let decoded = read_c2s(&mut cur).await.unwrap();
        assert!(matches!(decoded, C2S::Ping { nonce: 42, .. }));

        // Bulk TransitSnapshot (auto zstd-compressed with FLAG_ZSTD)
        let vehicles: Vec<NetVehicleCar> = (0..64)
            .map(|i| NetVehicleCar {
                vehicle_id: 1000 + i,
                siding_id: 200,
                car_index: 0,
                car_count: 4,
                is_cab: true,
                x: 186.5 + i as f64,
                y: 72.0,
                z: -368.5,
                yaw: 0.0,
                pitch: 0.0,
                length: 20.0,
                width: 3.0,
                height: 3.1,
                speed_mps: 18.5,
                door_open: 0.0,
                livery_rgb: [54, 131, 93],
                transport_mode: "TRAIN".into(),
            })
            .collect();
        let snap = S2C::TransitSnapshot {
            sim_millis: 123_456_789,
            vehicles,
            lifts: vec![],
            platform_doors: vec![],
            arrivals: vec![],
        };
        let raw_json_len = serde_json::to_vec(&snap).unwrap().len();
        let mut wire = Vec::new();
        write_s2c(&mut wire, &snap).await.unwrap();
        assert_ne!(
            wire[4] & FLAG_ZSTD,
            0,
            "bulk TransitSnapshot must set FLAG_ZSTD"
        );
        assert!(
            wire.len() < raw_json_len / 2,
            "zstd should compress repetitive TransitSnapshot >2x (raw={raw_json_len}, wire={})",
            wire.len()
        );
        let mut cur = Cursor::new(wire.as_slice());
        let back = read_s2c(&mut cur).await.unwrap();
        match back {
            S2C::TransitSnapshot {
                sim_millis,
                vehicles,
                ..
            } => {
                assert_eq!(sim_millis, 123_456_789);
                assert_eq!(vehicles.len(), 64);
            }
            _ => panic!("expected TransitSnapshot"),
        }
    }
}
