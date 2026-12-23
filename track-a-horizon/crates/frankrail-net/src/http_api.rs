//! Native `frankrailai` Async HTTP/1.1 Control API.
//!
//! Zero external HTTP framework dependencies — runs directly on `tokio::net::TcpListener` with
//! full JSON request/response support, UTF-8 percent-decoding for bilingual CJK+EN queries, and
//! immediate multiplayer broadcast on `/api/v1/apply` & `/api/v1/rollback`:
//! - `GET  /api/v1/status`   — TPS, MSPT, online players, world & transit stats, chunk cache, deltas
//! - `GET  /api/v1/mtr`      — Stations, routes, active vehicles, lifts (`?q=<filter>&limit=<n>`)
//! - `POST /api/v1/apply`    — Atomic batch block edits with labelled snapshot + live client sync
//! - `POST /api/v1/rollback` — Instant undo to `snapshot_id` + live client delta broadcast
//! - `GET/POST /api/v1/scan` — AABB block query with active `WorldDeltaStore` overlay applied

use crate::error::{NetError, Result};
use crate::protocol::{BlockEditEntry, S2C};
use crate::server::ServerState;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Deserialize)]
struct ApplyRequest {
    #[serde(default)]
    label: String,
    #[serde(default)]
    actor: String,
    edits: Vec<BlockEditEntry>,
}

#[derive(Debug, Deserialize)]
struct RollbackRequest {
    snapshot_id: String,
}

#[derive(Debug, Deserialize)]
struct ScanRequest {
    #[serde(default)]
    min: Option<[i32; 3]>,
    #[serde(default)]
    max: Option<[i32; 3]>,
    #[serde(default)]
    x1: Option<i32>,
    #[serde(default)]
    y1: Option<i32>,
    #[serde(default)]
    z1: Option<i32>,
    #[serde(default)]
    x2: Option<i32>,
    #[serde(default)]
    y2: Option<i32>,
    #[serde(default)]
    z2: Option<i32>,
    #[serde(default)]
    x: Option<i32>,
    #[serde(default)]
    y: Option<i32>,
    #[serde(default)]
    z: Option<i32>,
    #[serde(default)]
    non_air: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HttpJsonResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

/// Serve the native `frankrailai` HTTP Control API until `state.shutdown_flag` is set.
pub(crate) async fn serve_http(listener: TcpListener, state: Arc<ServerState>) {
    loop {
        if state.shutdown_flag.load(Ordering::Relaxed) {
            break;
        }
        let accept_res =
            tokio::time::timeout(Duration::from_millis(100), listener.accept()).await;
        let Ok(Ok((stream, _peer))) = accept_res else {
            continue;
        };
        let st = state.clone();
        tokio::spawn(async move {
            let _ = handle_http_conn(stream, st).await;
        });
    }
}

async fn handle_http_conn(mut stream: TcpStream, state: Arc<ServerState>) -> Result<()> {
    let _ = stream.set_nodelay(true);

    // Read headers until `\r\n\r\n`
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 2048];
    let header_end = loop {
        if let Some(idx) = find_subslice(&buf, b"\r\n\r\n") {
            break idx;
        }
        if buf.len() >= MAX_HEADER_BYTES {
            send_json(&mut stream, 400, &json!({ "ok": false, "error": "headers too large" })).await?;
            return Ok(());
        }
        let n = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut tmp))
            .await
            .map_err(|_| NetError::Timeout("HTTP header read timeout".into()))??;
        if n == 0 {
            return Ok(());
        }
        buf.extend_from_slice(&tmp[..n]);
    };

    let header_str = String::from_utf8_lossy(&buf[..header_end]);
    let mut lines = header_str.split("\r\n");
    let Some(req_line) = lines.next() else {
        send_json(&mut stream, 400, &json!({ "ok": false, "error": "empty request" })).await?;
        return Ok(());
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("/");

    let mut content_length: usize = 0;
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
            && let Ok(cl) = v.trim().parse::<usize>()
        {
            content_length = cl;
        }
    }
    if content_length > MAX_BODY_BYTES {
        send_json(&mut stream, 413, &json!({ "ok": false, "error": "body too large" })).await?;
        return Ok(());
    }

    let body_start = header_end + 4;
    let mut body = buf[body_start..].to_vec();
    while body.len() < content_length {
        let remain = content_length - body.len();
        let mut chunk = vec![0u8; remain.min(65_536)];
        let n = tokio::time::timeout(Duration::from_secs(10), stream.read(&mut chunk))
            .await
            .map_err(|_| NetError::Timeout("HTTP body read timeout".into()))??;
        if n == 0 {
            break;
        }
        body.extend_from_slice(&chunk[..n]);
    }
    body.truncate(content_length);

    let (path, query_str) = match raw_target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (raw_target, ""),
    };
    let query = parse_query(query_str);

    let (status, resp_json) = dispatch_request(method, path, &query, &body, &state).await;
    send_json(&mut stream, status, &resp_json).await?;
    Ok(())
}

async fn dispatch_request(
    method: &str,
    path: &str,
    query: &HashMap<String, String>,
    body: &[u8],
    state: &Arc<ServerState>,
) -> (u16, serde_json::Value) {
    match (method, path) {
        ("GET", "/api/v1/status") => {
            let sim_stats = state.sim_state.read().stats.clone();
            let players = state.list_players();
            let chunk_stats = state.chunk_store.stats();
            let delta_stats = state.delta_store.stats();
            let tod = *state.time_of_day.read();
            let ai_inbox_count = state.ai_inbox.lock().len();

            (
                200,
                json!({
                    "ok": true,
                    "server": "FrankRail Horizon Rust Server",
                    "protocol_version": crate::protocol::PROTOCOL_VERSION,
                    "mc_slp_protocol": crate::mc_slp::MC_PROTOCOL_1_20_1,
                    "tps": sim_stats.tps,
                    "mspt": {
                        "mean": sim_stats.mean_mspt,
                        "p50": sim_stats.p50_mspt,
                        "p95": sim_stats.p95_mspt,
                        "p99": sim_stats.p99_mspt,
                        "max": sim_stats.max_mspt,
                    },
                    "ticks_executed": sim_stats.ticks_executed,
                    "sim_millis": sim_stats.sim_millis,
                    "time_of_day": tod,
                    "player_count": players.len(),
                    "max_players": state.max_players,
                    "players": players,
                    "world": state.world_summary,
                    "transit": {
                        "active_sidings": sim_stats.active_sidings,
                        "active_vehicles": sim_stats.active_vehicles,
                        "on_route_vehicles": sim_stats.on_route_vehicles,
                        "active_cars": sim_stats.active_cars,
                        "active_lifts": sim_stats.active_lifts,
                    },
                    "chunks": chunk_stats,
                    "delta": delta_stats,
                    "ai_inbox_messages": ai_inbox_count,
                }),
            )
        }
        ("GET", "/api/v1/mtr") => {
            let q = query.get("q").map(|s| s.to_lowercase());
            let limit = query
                .get("limit")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(64)
                .clamp(1, 500);

            let stations: Vec<_> = state
                .stations_index
                .iter()
                .filter(|st| {
                    q.as_ref().is_none_or(|needle| {
                        st.name.to_lowercase().contains(needle)
                            || st.display_name.to_lowercase().contains(needle)
                    })
                })
                .take(limit)
                .cloned()
                .collect();

            let routes: Vec<_> = state
                .routes_index
                .iter()
                .filter(|r| {
                    q.as_ref()
                        .is_none_or(|needle| r.name.to_lowercase().contains(needle))
                })
                .take(limit)
                .cloned()
                .collect();

            let (sim_stats, active_vehicles) = {
                let guard = state.sim_state.read();
                (
                    guard.stats.clone(),
                    guard
                        .active_vehicles_summary
                        .iter()
                        .take(limit)
                        .cloned()
                        .collect::<Vec<_>>(),
                )
            };

            (
                200,
                json!({
                    "ok": true,
                    "totals": {
                        "rails": state.world_summary.rails,
                        "stations": state.world_summary.stations,
                        "platforms": state.world_summary.platforms,
                        "routes": state.world_summary.routes,
                        "depots": state.world_summary.depots,
                        "sidings": state.world_summary.sidings,
                        "lifts": state.world_summary.lifts,
                        "active_vehicles": sim_stats.active_vehicles,
                        "on_route_vehicles": sim_stats.on_route_vehicles,
                    },
                    "stations": stations,
                    "routes": routes,
                    "active_vehicles": active_vehicles,
                }),
            )
        }
        ("POST", "/api/v1/apply") => {
            let req: ApplyRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    return (
                        400,
                        json!({ "ok": false, "error": format!("invalid apply JSON: {e}") }),
                    );
                }
            };
            let label = if req.label.is_empty() {
                "api-apply".to_string()
            } else {
                req.label
            };
            let actor = if req.actor.is_empty() {
                "frankrailai".to_string()
            } else {
                req.actor
            };
            let edits_for_broadcast = req.edits.clone();
            match state.delta_store.apply_batch(label, actor, req.edits) {
                Ok(res) => {
                    for edit in edits_for_broadcast {
                        state.broadcast_reliable(
                            Arc::new(S2C::BlockDelta {
                                x: edit.x,
                                y: edit.y,
                                z: edit.z,
                                block_id: edit.block_id,
                                properties: edit.properties,
                                editor_id: 0,
                            }),
                            None,
                        );
                    }
                    (
                        200,
                        json!({
                            "ok": true,
                            "snapshot_id": res.snapshot_id,
                            "label": res.label,
                            "applied_count": res.applied_count,
                        }),
                    )
                }
                Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
            }
        }
        ("POST", "/api/v1/rollback") => {
            let req: RollbackRequest = match serde_json::from_slice(body) {
                Ok(r) => r,
                Err(e) => {
                    return (
                        400,
                        json!({ "ok": false, "error": format!("invalid rollback JSON: {e}") }),
                    );
                }
            };
            match state.delta_store.rollback(&req.snapshot_id) {
                Ok(res) => {
                    let reverted_count = res.reverted_positions.len();
                    let chunk_store = state.chunk_store.clone();
                    let delta_store = state.delta_store.clone();
                    let reverted = res.reverted_positions;

                    // Resolve restored base blocks on blocking pool so Tokio I/O stays crisp
                    let restored_deltas: Vec<S2C> = tokio::task::spawn_blocking(move || {
                        reverted
                            .into_iter()
                            .map(|((x, y, z), opt_overlay)| match opt_overlay {
                                Some(entry) => S2C::BlockDelta {
                                    x,
                                    y,
                                    z,
                                    block_id: entry.block_id,
                                    properties: entry.properties,
                                    editor_id: 0,
                                },
                                None => {
                                    let base = chunk_store.get_block(x, y, z, &delta_store).ok();
                                    let (bid, props) = base
                                        .map(|b| (b.block_id, b.properties))
                                        .unwrap_or_else(|| ("minecraft:air".to_string(), Vec::new()));
                                    S2C::BlockDelta {
                                        x,
                                        y,
                                        z,
                                        block_id: bid,
                                        properties: props,
                                        editor_id: 0,
                                    }
                                }
                            })
                            .collect()
                    })
                    .await
                    .unwrap_or_default();

                    for pkt in restored_deltas {
                        state.broadcast_reliable(Arc::new(pkt), None);
                    }

                    (
                        200,
                        json!({
                            "ok": true,
                            "rolled_back_snapshots": res.rolled_back_snapshots,
                            "reverted_blocks": reverted_count,
                        }),
                    )
                }
                Err(NetError::SnapshotNotFound(id)) => (
                    404,
                    json!({ "ok": false, "error": format!("snapshot not found: {id}") }),
                ),
                Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
            }
        }
        ("GET" | "POST", "/api/v1/scan") => {
            let (x1, y1, z1, x2, y2, z2, non_air_only, max_results) = if method == "POST" {
                let req: ScanRequest = match serde_json::from_slice(body) {
                    Ok(r) => r,
                    Err(e) => {
                        return (
                            400,
                            json!({ "ok": false, "error": format!("invalid scan JSON: {e}") }),
                        );
                    }
                };
                let min_v = if let Some(m) = req.min {
                    m
                } else {
                    let (Some(a), Some(b), Some(c)) = (
                        req.x1.or(req.x),
                        req.y1.or(req.y),
                        req.z1.or(req.z),
                    ) else {
                        return (
                            400,
                            json!({
                                "ok": false,
                                "error": "missing required coordinates min:[x,y,z] or x1,y1,z1 (or x,y,z)"
                            }),
                        );
                    };
                    [a, b, c]
                };
                let max_v = if let Some(m) = req.max {
                    m
                } else {
                    [
                        req.x2.unwrap_or(min_v[0]),
                        req.y2.unwrap_or(min_v[1]),
                        req.z2.unwrap_or(min_v[2]),
                    ]
                };
                (
                    min_v[0],
                    min_v[1],
                    min_v[2],
                    max_v[0],
                    max_v[1],
                    max_v[2],
                    req.non_air.unwrap_or(false),
                    req.limit.unwrap_or(4096).clamp(1, 65_536),
                )
            } else {
                let parse_i32 = |k: &str| query.get(k).and_then(|v| v.parse::<i32>().ok());
                let (Some(x1), Some(y1), Some(z1)) = (
                    parse_i32("x1").or_else(|| parse_i32("x")),
                    parse_i32("y1").or_else(|| parse_i32("y")),
                    parse_i32("z1").or_else(|| parse_i32("z")),
                ) else {
                    return (
                        400,
                        json!({
                            "ok": false,
                            "error": "missing required query params x1,y1,z1 (or x,y,z)"
                        }),
                    );
                };
                let x2 = parse_i32("x2").unwrap_or(x1);
                let y2 = parse_i32("y2").unwrap_or(y1);
                let z2 = parse_i32("z2").unwrap_or(z1);
                let non_air_only = query
                    .get("non_air")
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                let max_results = query
                    .get("limit")
                    .and_then(|v| v.parse::<usize>().ok())
                    .unwrap_or(4096)
                    .clamp(1, 65_536);
                (x1, y1, z1, x2, y2, z2, non_air_only, max_results)
            };

            let chunk_store = state.chunk_store.clone();
            let delta_store = state.delta_store.clone();
            let scan_res = tokio::task::spawn_blocking(move || {
                chunk_store.scan_aabb(
                    [x1, y1, z1],
                    [x2, y2, z2],
                    &delta_store,
                    non_air_only,
                    max_results,
                )
            })
            .await;

            match scan_res {
                Ok(Ok(result)) => (
                    200,
                    json!({
                        "ok": true,
                        "bounds": { "min": result.min, "max": result.max },
                        "total_volume": result.total_volume,
                        "returned": result.returned,
                        "overlay_hits": result.overlay_hits,
                        "blocks": result.blocks,
                    }),
                ),
                Ok(Err(e)) => (400, json!({ "ok": false, "error": e.to_string() })),
                Err(e) => (500, json!({ "ok": false, "error": e.to_string() })),
            }
        }
        (_, "/api/v1/status" | "/api/v1/mtr" | "/api/v1/apply" | "/api/v1/rollback" | "/api/v1/scan") => {
            (405, json!({ "ok": false, "error": "method not allowed" }))
        }
        _ => (404, json!({ "ok": false, "error": format!("unknown endpoint: {path}") })),
    }
}

async fn send_json(stream: &mut TcpStream, status: u16, value: &serde_json::Value) -> Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        _ => "Internal Server Error",
    };
    let payload = serde_json::to_vec(value)?;
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    stream.write_all(header.as_bytes()).await?;
    stream.write_all(&payload).await?;
    stream.flush().await?;
    Ok(())
}

/// Lightweight async HTTP/1.1 JSON client helper for calling the native `frankrailai` Control API.
pub async fn http_json_request(
    addr: SocketAddr,
    method: &str,
    path_and_query: &str,
    body: Option<&serde_json::Value>,
) -> Result<HttpJsonResponse> {
    let mut stream = TcpStream::connect(addr).await?;
    let _ = stream.set_nodelay(true);
    let body_bytes = match body {
        Some(v) => serde_json::to_vec(v)?,
        None => Vec::new(),
    };
    let req = format!(
        "{method} {path_and_query} HTTP/1.1\r\nHost: {addr}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body_bytes.len()
    );
    stream.write_all(req.as_bytes()).await?;
    if !body_bytes.is_empty() {
        stream.write_all(&body_bytes).await?;
    }
    stream.flush().await?;

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await?;

    let Some(split) = find_subslice(&raw, b"\r\n\r\n") else {
        return Err(NetError::Protocol("malformed HTTP response".into()));
    };
    let hdr = String::from_utf8_lossy(&raw[..split]);
    let status = hdr
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    let body_slice = &raw[split + 4..];
    let parsed: serde_json::Value = serde_json::from_slice(body_slice)?;
    Ok(HttpJsonResponse {
        status,
        body: parsed,
    })
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_query(q: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    if q.is_empty() {
        return map;
    }
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                    out.push((hi << 4) | lo);
                    i += 3;
                } else {
                    out.push(b'%');
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
