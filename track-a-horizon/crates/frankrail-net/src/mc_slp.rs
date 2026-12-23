//! Minecraft Java Edition 1.20.1 (`protocol 763`) Server List Ping (SLP) responder & probe client.
//!
//! Runs directly on the SAME TCP port as the native `FRNK` protocol! When the server's dual-protocol
//! acceptor reads the first 4 bytes and sees they are NOT `b"FRNK"`, it hands those buffered prefix
//! bytes + the `TcpStream` to [`handle_slp_connection`], which decodes the standard Minecraft Java
//! VarInt Handshake packet (`0x00`), replies to Status Request (`0x00`) with full 1.20.1 JSON MOTD
//! and live online players, and echoes Ping (`0x01`) -> Pong (`0x01`) with exact timestamp parity.

use crate::error::{NetError, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::net::SocketAddr;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const MC_PROTOCOL_1_20_1: i32 = 763;
pub const MC_VERSION_NAME: &str = "1.20.1 (FrankRail Rust)";

/// Live server status snapshot used to populate Minecraft 1.20.1 SLP JSON responses.
#[derive(Debug, Clone)]
pub struct SlpStatusInfo {
    pub motd: String,
    pub max_players: u32,
    pub online_players: Vec<String>,
    pub rails_count: usize,
}

/// Decoded result of probing a Minecraft Java 1.20.1 server via [`probe_mc_slp`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McSlpProbeResult {
    pub version_name: String,
    pub protocol: i32,
    pub players_max: u32,
    pub players_online: u32,
    pub sample_names: Vec<String>,
    pub motd: String,
    pub raw_json: serde_json::Value,
    pub ping_nonce: i64,
    pub pong_nonce: i64,
    pub rtt_ms: f64,
}

/// Prefixed async reader that replays the already-read 4-byte protocol peek header before reading
/// remaining bytes from the underlying TCP stream.
struct PrefixedReader<R> {
    prefix: [u8; 4],
    prefix_pos: usize,
    inner: R,
}

impl<R: AsyncRead + Unpin> PrefixedReader<R> {
    fn new(prefix: [u8; 4], inner: R) -> Self {
        Self {
            prefix,
            prefix_pos: 0,
            inner,
        }
    }

    async fn read_u8(&mut self) -> Result<u8> {
        if self.prefix_pos < self.prefix.len() {
            let b = self.prefix[self.prefix_pos];
            self.prefix_pos += 1;
            return Ok(b);
        }
        let mut buf = [0u8; 1];
        match self.inner.read_exact(&mut buf).await {
            Ok(_) => Ok(buf[0]),
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Err(NetError::Disconnected),
            Err(e) => Err(NetError::Io(e)),
        }
    }

    async fn read_exact_vec(&mut self, len: usize) -> Result<Vec<u8>> {
        let mut out = vec![0u8; len];
        let mut filled = 0usize;
        while filled < len && self.prefix_pos < self.prefix.len() {
            out[filled] = self.prefix[self.prefix_pos];
            self.prefix_pos += 1;
            filled += 1;
        }
        if filled < len {
            self.inner.read_exact(&mut out[filled..]).await?;
        }
        Ok(out)
    }

    async fn read_varint(&mut self) -> Result<i32> {
        let mut num_read = 0u32;
        let mut result = 0i32;
        loop {
            let byte = self.read_u8().await?;
            let value = (byte & 0x7F) as i32;
            result |= value << (7 * num_read);
            num_read += 1;
            if num_read > 5 {
                return Err(NetError::Protocol("MC VarInt too big".into()));
            }
            if (byte & 0x80) == 0 {
                return Ok(result);
            }
        }
    }

    async fn read_mc_packet(&mut self) -> Result<(i32, Vec<u8>)> {
        let pkt_len = self.read_varint().await?;
        if pkt_len <= 0 || pkt_len > 65_536 {
            return Err(NetError::Protocol(format!(
                "invalid MC SLP packet length {pkt_len}"
            )));
        }
        let raw = self.read_exact_vec(pkt_len as usize).await?;
        let mut cursor = 0usize;
        let pkt_id = decode_varint_slice(&raw, &mut cursor)?;
        Ok((pkt_id, raw[cursor..].to_vec()))
    }
}

pub fn encode_varint(mut value: i32, out: &mut Vec<u8>) {
    let mut u = value as u32;
    loop {
        let mut temp = (u & 0x7F) as u8;
        u >>= 7;
        if u != 0 {
            temp |= 0x80;
        }
        out.push(temp);
        if u == 0 {
            break;
        }
    }
    let _ = &mut value;
}

pub fn decode_varint_slice(buf: &[u8], cursor: &mut usize) -> Result<i32> {
    let mut num_read = 0u32;
    let mut result = 0i32;
    loop {
        if *cursor >= buf.len() {
            return Err(NetError::Protocol("truncated MC VarInt".into()));
        }
        let byte = buf[*cursor];
        *cursor += 1;
        result |= ((byte & 0x7F) as i32) << (7 * num_read);
        num_read += 1;
        if num_read > 5 {
            return Err(NetError::Protocol("MC VarInt overflow".into()));
        }
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
    }
}

pub fn encode_mc_string(s: &str, out: &mut Vec<u8>) {
    let bytes = s.as_bytes();
    encode_varint(bytes.len() as i32, out);
    out.extend_from_slice(bytes);
}

pub fn decode_mc_string(buf: &[u8], cursor: &mut usize) -> Result<String> {
    let len = decode_varint_slice(buf, cursor)?;
    if len < 0 || (*cursor + len as usize) > buf.len() {
        return Err(NetError::Protocol("truncated MC string".into()));
    }
    let s = String::from_utf8_lossy(&buf[*cursor..*cursor + len as usize]).into_owned();
    *cursor += len as usize;
    Ok(s)
}

async fn write_mc_packet<W: AsyncWrite + Unpin>(
    w: &mut W,
    pkt_id: i32,
    payload: &[u8],
) -> Result<()> {
    let mut body = Vec::with_capacity(5 + payload.len());
    encode_varint(pkt_id, &mut body);
    body.extend_from_slice(payload);

    let mut frame = Vec::with_capacity(5 + body.len());
    encode_varint(body.len() as i32, &mut frame);
    frame.extend_from_slice(&body);
    w.write_all(&frame).await?;
    w.flush().await?;
    Ok(())
}

/// Generate a deterministic RFC 4122 offline-player UUID string for SLP player samples.
fn offline_uuid_str(username: &str) -> String {
    let h1 = crc32fast::hash(format!("OfflinePlayer:{username}").as_bytes());
    let h2 = crc32fast::hash(format!("FrankRail:{username}:v1").as_bytes());
    let h3 = crc32fast::hash(format!("Horizon:{username}:p3").as_bytes());
    let h4 = crc32fast::hash(format!("Transit:{username}:p4").as_bytes());
    let b = [
        ((h1 >> 24) & 0xFF) as u8,
        ((h1 >> 16) & 0xFF) as u8,
        ((h1 >> 8) & 0xFF) as u8,
        (h1 & 0xFF) as u8,
        ((h2 >> 24) & 0xFF) as u8,
        ((h2 >> 16) & 0xFF) as u8,
        (((h2 >> 8) & 0x0F) | 0x30) as u8, // UUID version 3
        (h2 & 0xFF) as u8,
        (((h3 >> 24) & 0x3F) | 0x80) as u8, // RFC 4122 variant
        ((h3 >> 16) & 0xFF) as u8,
        ((h3 >> 8) & 0xFF) as u8,
        (h3 & 0xFF) as u8,
        ((h4 >> 24) & 0xFF) as u8,
        ((h4 >> 16) & 0xFF) as u8,
        ((h4 >> 8) & 0xFF) as u8,
        (h4 & 0xFF) as u8,
    ];
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn format_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

/// Handle a Minecraft Java 1.20.1 SLP connection given the first 4 bytes already read.
pub async fn handle_slp_connection(
    prefix: [u8; 4],
    stream: TcpStream,
    status: SlpStatusInfo,
) -> Result<()> {
    let (read_half, mut write_half) = stream.into_split();
    let mut reader = PrefixedReader::new(prefix, read_half);

    // 1) Read Handshake packet (ID = 0x00)
    let (pkt_id, payload) =
        tokio::time::timeout(Duration::from_secs(5), reader.read_mc_packet())
            .await
            .map_err(|_| NetError::Timeout("MC handshake timeout".into()))??;
    if pkt_id != 0x00 {
        return Err(NetError::Protocol(format!(
            "expected MC Handshake packet 0x00, got 0x{pkt_id:02X}"
        )));
    }
    let mut cur = 0usize;
    let _client_protocol = decode_varint_slice(&payload, &mut cur)?;
    let _server_addr = decode_mc_string(&payload, &mut cur)?;
    if cur + 2 > payload.len() {
        return Err(NetError::Protocol("truncated MC Handshake port".into()));
    }
    cur += 2; // u16 server_port
    let next_state = decode_varint_slice(&payload, &mut cur)?;

    match next_state {
        1 => {
            // 2) Status Request (0x00)
            let (req_id, _req_payload) =
                tokio::time::timeout(Duration::from_secs(5), reader.read_mc_packet())
                    .await
                    .map_err(|_| NetError::Timeout("MC status request timeout".into()))??;
            if req_id != 0x00 {
                return Err(NetError::Protocol(format!(
                    "expected MC Status Request 0x00, got 0x{req_id:02X}"
                )));
            }

            let sample: Vec<serde_json::Value> = status
                .online_players
                .iter()
                .take(12)
                .map(|name| {
                    json!({
                        "name": name,
                        "id": offline_uuid_str(name),
                    })
                })
                .collect();

            let motd = if status.motd.is_empty() {
                format!(
                    "FrankRail Horizon Rust Server · {} Rails",
                    format_thousands(status.rails_count)
                )
            } else {
                status.motd.clone()
            };

            let status_json = json!({
                "version": {
                    "name": MC_VERSION_NAME,
                    "protocol": MC_PROTOCOL_1_20_1
                },
                "players": {
                    "max": status.max_players,
                    "online": status.online_players.len(),
                    "sample": sample
                },
                "description": {
                    "text": motd
                },
                "enforcesSecureChat": false,
                "previewsChat": false
            })
            .to_string();

            let mut resp_payload = Vec::with_capacity(status_json.len() + 5);
            encode_mc_string(&status_json, &mut resp_payload);
            write_mc_packet(&mut write_half, 0x00, &resp_payload).await?;

            // 3) Optional Ping Request (0x01) -> exact Pong Response (0x01)
            if let Ok(Ok((ping_id, ping_payload))) =
                tokio::time::timeout(Duration::from_secs(5), reader.read_mc_packet()).await
                && ping_id == 0x01
                && ping_payload.len() == 8
            {
                write_mc_packet(&mut write_half, 0x01, &ping_payload).await?;
            }
            Ok(())
        }
        2 => {
            // Login attempt from a vanilla MC client -> send polite Login Disconnect JSON (0x00)
            let _ = tokio::time::timeout(Duration::from_secs(2), reader.read_mc_packet()).await;
            let msg = json!({
                "text": "FrankRail Horizon Rust Server: please connect with FrankRail Horizon Rust Client (FRNK v1)."
            })
            .to_string();
            let mut disc_payload = Vec::with_capacity(msg.len() + 5);
            encode_mc_string(&msg, &mut disc_payload);
            write_mc_packet(&mut write_half, 0x00, &disc_payload).await?;
            Ok(())
        }
        other => Err(NetError::Protocol(format!(
            "unsupported MC Handshake next_state {other}"
        ))),
    }
}

/// Active Minecraft Java Edition 1.20.1 (`protocol 763`) SLP probe client (for live monitoring & tests).
pub async fn probe_mc_slp(addr: SocketAddr, ping_nonce: i64) -> Result<McSlpProbeResult> {
    let mut stream = TcpStream::connect(addr).await?;
    let _ = stream.set_nodelay(true);

    // 1) Send Handshake (0x00): protocol=763, host, port, next_state=1 (Status)
    let mut hs = Vec::new();
    encode_varint(MC_PROTOCOL_1_20_1, &mut hs);
    encode_mc_string(&addr.ip().to_string(), &mut hs);
    hs.extend_from_slice(&addr.port().to_be_bytes());
    encode_varint(1, &mut hs);
    write_mc_packet(&mut stream, 0x00, &hs).await?;

    // 2) Send Status Request (0x00, empty)
    write_mc_packet(&mut stream, 0x00, &[]).await?;

    // 3) Read Status Response (0x00)
    let (resp_id, resp_payload) = read_mc_packet_direct(&mut stream).await?;
    if resp_id != 0x00 {
        return Err(NetError::Protocol(format!(
            "expected Status Response 0x00, got 0x{resp_id:02X}"
        )));
    }
    let mut cur = 0usize;
    let json_str = decode_mc_string(&resp_payload, &mut cur)?;
    let raw_json: serde_json::Value = serde_json::from_str(&json_str)?;

    // 4) Send Ping (0x01) with exact i64 nonce & measure RTT
    let t_ping = Instant::now();
    write_mc_packet(&mut stream, 0x01, &ping_nonce.to_be_bytes()).await?;

    let (pong_id, pong_payload) = read_mc_packet_direct(&mut stream).await?;
    let rtt_ms = t_ping.elapsed().as_secs_f64() * 1000.0;
    if pong_id != 0x01 || pong_payload.len() != 8 {
        return Err(NetError::Protocol(format!(
            "invalid Pong response: id=0x{pong_id:02X}, len={}",
            pong_payload.len()
        )));
    }
    let pong_nonce = i64::from_be_bytes([
        pong_payload[0],
        pong_payload[1],
        pong_payload[2],
        pong_payload[3],
        pong_payload[4],
        pong_payload[5],
        pong_payload[6],
        pong_payload[7],
    ]);

    let version_name = raw_json["version"]["name"]
        .as_str()
        .unwrap_or("")
        .to_string();
    let protocol = raw_json["version"]["protocol"].as_i64().unwrap_or(0) as i32;
    let players_max = raw_json["players"]["max"].as_u64().unwrap_or(0) as u32;
    let players_online = raw_json["players"]["online"].as_u64().unwrap_or(0) as u32;
    let sample_names = raw_json["players"]["sample"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v["name"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let motd = raw_json["description"]["text"]
        .as_str()
        .or_else(|| raw_json["description"].as_str())
        .unwrap_or("")
        .to_string();

    Ok(McSlpProbeResult {
        version_name,
        protocol,
        players_max,
        players_online,
        sample_names,
        motd,
        raw_json,
        ping_nonce,
        pong_nonce,
        rtt_ms,
    })
}

async fn read_varint_direct<R: AsyncRead + Unpin>(r: &mut R) -> Result<i32> {
    let mut num_read = 0u32;
    let mut result = 0i32;
    loop {
        let mut b = [0u8; 1];
        r.read_exact(&mut b).await?;
        result |= ((b[0] & 0x7F) as i32) << (7 * num_read);
        num_read += 1;
        if num_read > 5 {
            return Err(NetError::Protocol("MC VarInt too big".into()));
        }
        if (b[0] & 0x80) == 0 {
            return Ok(result);
        }
    }
}

async fn read_mc_packet_direct<R: AsyncRead + Unpin>(r: &mut R) -> Result<(i32, Vec<u8>)> {
    let len = read_varint_direct(r).await?;
    if len <= 0 || len > 1_048_576 {
        return Err(NetError::Protocol(format!("invalid MC packet len {len}")));
    }
    let mut raw = vec![0u8; len as usize];
    r.read_exact(&mut raw).await?;
    let mut cur = 0usize;
    let id = decode_varint_slice(&raw, &mut cur)?;
    Ok((id, raw[cur..].to_vec()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_varint_and_thousands_formatting() {
        for val in [0, 1, 127, 128, 763, 25565, 2_097_151, -1, i32::MAX] {
            let mut buf = Vec::new();
            encode_varint(val, &mut buf);
            let mut cur = 0;
            let back = decode_varint_slice(&buf, &mut cur).unwrap();
            assert_eq!(back, val);
            assert_eq!(cur, buf.len());
        }
        assert_eq!(format_thousands(0), "0");
        assert_eq!(format_thousands(999), "999");
        assert_eq!(format_thousands(12_468), "12,468");
        assert_eq!(format_thousands(1_234_567), "1,234,567");
    }
}
