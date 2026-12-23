//! End-to-end loopback integration tests for `frankrail-net` against the real 9-region `jcmbench`
//! Minecraft 1.20.1 world (12,468 rails, 443 stations, 1,306 platforms, 237 lifts, 9 `.mca` regions).

use frankrail_net::{
    BlockEditEntry, DecodedChunkBlob, FrankRailNetClient, FrankRailNetServer, MC_PROTOCOL_1_20_1,
    PlayerMoveMode, RegionChunkStore, S2C, ServerConfig, WorldDeltaStore, decode_chunk_blob,
    encode_chunk_blob, http_json_request, probe_mc_slp,
};
use serde_json::json;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

static TEST_DIR_SEQ: AtomicU64 = AtomicU64::new(1);

fn jcmbench_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("..")
        .join("jcm-accel")
        .join("run")
        .join("saves")
        .join("jcmbench")
}

fn temp_overlay_dir(tag: &str) -> PathBuf {
    let seq = TEST_DIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("frankrail-net-test-{tag}-{pid}-{seq}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp overlay dir");
    dir
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_e2e_two_clients_live_sync_streaming_persistence_and_rollback() {
    let world_dir = jcmbench_dir();
    assert!(
        world_dir.join("region").is_dir(),
        "real jcmbench world must exist at {}",
        world_dir.display()
    );

    let overlay_guard = TempDirGuard(temp_overlay_dir("e2e-multi"));
    let mut cfg = ServerConfig::new(&world_dir, &overlay_guard.0);
    cfg.bind_addr = "127.0.0.1:0".parse().unwrap();
    cfg.http_bind_addr = Some("127.0.0.1:0".parse().unwrap());

    let server = FrankRailNetServer::start(cfg.clone())
        .await
        .expect("start FrankRailNetServer on jcmbench");
    let game_addr = server.game_addr();

    // Verify all 9 regions indexed with zero mutation
    let summary = server.world_summary();
    assert_eq!(summary.rails, 12_468);
    assert_eq!(summary.stations, 443);
    assert_eq!(summary.platforms, 1_306);
    assert_eq!(summary.lifts, 237);
    assert_eq!(summary.region_files, 9);
    assert!(
        summary.indexed_chunks > 5_000,
        "expected >5000 real jcmbench chunks, got {}",
        summary.indexed_chunks
    );

    // Connect 2 concurrent clients: Alice (async connect) & Bob (sync connect on worker thread like play.rs!)
    let alice = FrankRailNetClient::connect_async(game_addr, "Alice")
        .await
        .expect("connect Alice");
    let bob = tokio::task::spawn_blocking(move || FrankRailNetClient::connect(game_addr, "Bob"))
        .await
        .expect("spawn_blocking join")
        .expect("connect Bob");

    assert_ne!(alice.player_id(), bob.player_id());
    assert_eq!(alice.welcome().world_info.rails, 12_468);
    assert_eq!(bob.welcome().world_info.lifts, 237);
    assert!(
        bob.welcome()
            .existing_players
            .iter()
            .any(|p| p.username == "Alice"),
        "Bob Welcome must include Alice in existing_players"
    );

    // Alice sees Bob join
    let join_pkt = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::PlayerJoin { player } if player.username == "Bob")
        })
        .await
        .expect("Alice should receive PlayerJoin for Bob");
    assert!(matches!(join_pkt, S2C::PlayerJoin { .. }));

    // Both Alice & Bob receive live TransitSnapshot with 380+ distinct vehicles & 237 lifts!
    for (label, client) in [("Alice", &alice), ("Bob", &bob)] {
        let snap = client
            .wait_for_event_async(Duration::from_secs(5), |p| {
                matches!(p, S2C::TransitSnapshot { .. })
            })
            .await
            .unwrap_or_else(|| panic!("{label} should receive live TransitSnapshot"));
        if let S2C::TransitSnapshot {
            sim_millis,
            vehicles,
            lifts,
            arrivals,
            ..
        } = snap
        {
            assert!(sim_millis > 0);
            let distinct_vehicles: HashSet<i64> = vehicles.iter().map(|c| c.vehicle_id).collect();
            let sim_active = server.sim_stats().active_vehicles;
            println!(
                "[{label}] TransitSnapshot: sim_millis={sim_millis}, distinct_vehicles={} (sim.active_vehicles={sim_active}), cars={}, lifts={}, arrivals={}",
                distinct_vehicles.len(),
                vehicles.len(),
                lifts.len(),
                arrivals.len()
            );
            assert!(
                distinct_vehicles.len() >= 350 && vehicles.len() >= 900,
                "{label}: expected >=350 live vehicles and >=900 cars from frankrail-tsc, got {} vehicles / {} cars (sim_active={sim_active})",
                distinct_vehicles.len(),
                vehicles.len()
            );
            // Distinct vehicles in TransitSnapshot must track live Simulator::active_vehicle_count() closely
            let diff = distinct_vehicles.len().abs_diff(sim_active);
            assert!(
                diff <= 20,
                "{label}: snapshot distinct_vehicles ({}) diverged from sim.active_vehicles ({sim_active})",
                distinct_vehicles.len()
            );
            assert_eq!(lifts.len(), 237, "{label}: expected all 237 live lifts");
            assert!(!arrivals.is_empty(), "{label}: expected live PIDS arrivals");
        } else {
            unreachable!();
        }
    }

    // Alice moves -> Bob receives PlayerMove with exact coords
    alice
        .send_move(191.25, 72.0, -371.5, 1.25, -0.15, PlayerMoveMode::Fly, None)
        .expect("Alice send_move");
    let move_ev = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::PlayerMove { player_id, x, .. }
                if *player_id == alice.player_id() && (*x - 191.25).abs() < 1e-6
            )
        })
        .await
        .expect("Bob should receive Alice PlayerMove");
    assert!(matches!(
        move_ev,
        S2C::PlayerMove {
            mode: PlayerMoveMode::Fly,
            ..
        }
    ));

    // Alice places mtr:apg_glass at (186, 72, -380) -> Bob receives BlockDelta
    let apg_props = vec![
        ("facing".to_string(), "north".to_string()),
        ("half".to_string(), "lower".to_string()),
    ];
    alice
        .send_block_edit(186, 72, -380, "mtr:apg_glass", apg_props.clone())
        .expect("Alice send_block_edit");
    let delta_ev = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::BlockDelta { x: 186, y: 72, z: -380, block_id, editor_id, .. }
                if block_id == "mtr:apg_glass" && *editor_id == alice.player_id()
            )
        })
        .await
        .expect("Bob should receive Alice BlockDelta");
    if let S2C::BlockDelta { properties, .. } = delta_ev {
        assert_eq!(properties, apg_props);
    }

    // Record Alice's edit snapshot ID so we can test rollback after restart
    let alice_snap_id = server
        .delta_store()
        .latest_snapshot_id()
        .expect("Alice edit must create a rollback snapshot");

    // Alice sends `/station 树园北` -> receives real bilingual station coordinates
    alice
        .send_chat("/station 树园北")
        .expect("Alice /station query");
    let st_reply = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::ChatBroadcast { is_system: true, text, .. }
                if text.contains("树园北") && text.contains("@ (")
            )
        })
        .await
        .expect("Alice should receive bilingual station lookup for 树园北");
    assert!(matches!(st_reply, S2C::ChatBroadcast { .. }));

    // Alice sends `/time sunset`, `/metrics`, `/train list`, `/save`
    alice.send_chat("/time sunset").expect("Alice /time sunset");
    let ts_ev = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::TimeSync { time_of_day, .. } if (*time_of_day - 0.74).abs() < 0.02)
        })
        .await
        .expect("Bob should receive TimeSync for /time sunset");
    assert!(matches!(ts_ev, S2C::TimeSync { .. }));

    alice.send_chat("/metrics").expect("Alice /metrics");
    let met_ev = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::ChatBroadcast { is_system: true, text, .. } if text.contains("TPS "))
        })
        .await
        .expect("Alice should receive /metrics output");
    assert!(matches!(met_ev, S2C::ChatBroadcast { .. }));

    // Test /tp, /train list, /save, and @ai inbox command
    alice.send_chat("/tp 200.5 75.0 -360.25").expect("Alice /tp");
    let tp_move = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::PlayerMove { player_id, x, y, z, .. }
                if *player_id == alice.player_id()
                    && (*x - 200.5).abs() < 1e-6
                    && (*y - 75.0).abs() < 1e-6
                    && (*z + 360.25).abs() < 1e-6
            )
        })
        .await
        .expect("Bob should see Alice teleport via /tp");
    assert!(matches!(tp_move, S2C::PlayerMove { .. }));

    alice.send_chat("/train list").expect("Alice /train list");
    let tr_ev = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::ChatBroadcast { is_system: true, text, .. } if text.starts_with("Trains:"))
        })
        .await
        .expect("Alice should receive /train list summary");
    assert!(matches!(tr_ev, S2C::ChatBroadcast { .. }));

    alice.send_chat("/save").expect("Alice /save");
    let save_ev = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::ChatBroadcast { is_system: true, text, .. } if text.contains("Saved delta overlay:"))
        })
        .await
        .expect("Alice should receive /save confirmation");
    assert!(matches!(save_ev, S2C::ChatBroadcast { .. }));

    alice.send_chat("@ai check shuyuan north").expect("Alice @ai");
    let ai_chat = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::ChatBroadcast { sender, text, is_system: false } if sender == "Alice" && text.starts_with("@ai "))
        })
        .await
        .expect("Bob should see Alice @ai chat");
    assert!(matches!(ai_chat, S2C::ChatBroadcast { .. }));

    // Alice sends public chat -> Bob receives ChatBroadcast
    alice
        .send_chat("Hello from Shuyuan North!")
        .expect("Alice chat");
    let chat_ev = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::ChatBroadcast { sender, text, is_system: false }
                if sender == "Alice" && text == "Hello from Shuyuan North!"
            )
        })
        .await
        .expect("Bob should receive Alice chat broadcast");
    assert!(matches!(chat_ev, S2C::ChatBroadcast { .. }));

    // Test Ping -> Pong & RTT measurement
    let ping_nonce = alice.send_ping().expect("Alice ping");
    let pong_ev = alice
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::Pong { nonce, .. } if *nonce == ping_nonce)
        })
        .await
        .expect("Alice should receive Pong");
    assert!(matches!(pong_ev, S2C::Pong { .. }));
    assert!(alice.rtt_ms().is_some(), "Alice RTT should be recorded");

    // Dynamic multi-region chunk streaming across r.0.-1.mca, r.0.-2.mca, r.-1.-1.mca!
    let cs = server.chunk_store();
    let chunk_r0_m1 = (11, -24); // Contains (186, 72, -380) in r.0.-1.mca!
    assert!(cs.has_chunk(chunk_r0_m1.0, chunk_r0_m1.1));
    let chunk_r0_m2 = *cs
        .list_region_chunks(0, -2)
        .first()
        .expect("r.0.-2.mca must have chunks");
    let chunk_rm1_m1 = *cs
        .list_region_chunks(-1, -1)
        .first()
        .expect("r.-1.-1.mca must have chunks");

    bob.request_chunks(vec![chunk_r0_m1, chunk_r0_m2, chunk_rm1_m1])
        .expect("Bob request chunks across 3 regions");

    let mut received_regions = HashSet::new();
    let mut saw_overlay_in_chunk = false;
    for target in [chunk_r0_m1, chunk_r0_m2, chunk_rm1_m1] {
        let blob_pkt = bob
            .wait_for_event_async(Duration::from_secs(10), |p| {
                matches!(p, S2C::ChunkBlob { cx, cz, .. } if (*cx, *cz) == target)
            })
            .await
            .unwrap_or_else(|| panic!("Bob should receive ChunkBlob for {target:?}"));
        if let S2C::ChunkBlob {
            cx,
            cz,
            zstd_payload,
        } = blob_pkt
        {
            assert!(!zstd_payload.is_empty());
            let decoded = decode_chunk_blob(&zstd_payload).expect("decode zstd ChunkBlob + CRC32");
            assert_eq!((decoded.cx, decoded.cz), (cx, cz));
            assert_eq!(decoded.data_version, 3465, "jcmbench is MC 1.20.1 DV 3465");
            assert_eq!(
                decoded.raw_nbt.first().copied(),
                Some(10u8),
                "NBT root tag compound"
            );
            received_regions.insert(decoded.region_file.clone());
            if (cx, cz) == chunk_r0_m1 {
                saw_overlay_in_chunk = decoded.delta_blocks.iter().any(|e| {
                    (e.x, e.y, e.z) == (186, 72, -380) && e.block_id == "mtr:apg_glass"
                });
            }
        }
    }
    assert!(received_regions.contains("r.0.-1.mca"));
    assert!(received_regions.contains("r.0.-2.mca"));
    assert!(received_regions.contains("r.-1.-1.mca"));
    assert!(
        saw_overlay_in_chunk,
        "ChunkBlob (11,-24) must carry Alice's active mtr:apg_glass delta overlay"
    );

    // Non-blocking drain_events() check & verify PlayerLeave broadcast when Alice disconnects
    let _drained = alice.drain_events();
    let alice_id = alice.player_id();
    alice.disconnect();
    let leave_ev = bob
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(
                p,
                S2C::PlayerLeave { player_id, username }
                if *player_id == alice_id && username == "Alice"
            )
        })
        .await
        .expect("Bob should receive PlayerLeave when Alice disconnects");
    assert!(matches!(leave_ev, S2C::PlayerLeave { .. }));

    // Shutdown server cleanly and restart against the SAME overlay_dir -> verify persistence!
    bob.disconnect();
    server.shutdown().await;

    let server2 = FrankRailNetServer::start(cfg)
        .await
        .expect("restart FrankRailNetServer with persisted overlay");
    let http2 = server2.http_addr().expect("HTTP API bound");

    // Verify Alice's edit persisted across restart
    let persisted = server2
        .delta_store()
        .get_block(186, 72, -380)
        .expect("mtr:apg_glass edit must survive server restart");
    assert_eq!(persisted.block_id, "mtr:apg_glass");
    assert_eq!(persisted.properties, apg_props);

    let scan_before = http_json_request(
        http2,
        "GET",
        "/api/v1/scan?x1=186&y1=72&z1=-380&x2=186&y2=72&z2=-380",
        None,
    )
    .await
    .expect("HTTP scan after restart");
    assert_eq!(scan_before.status, 200);
    assert_eq!(scan_before.body["overlay_hits"].as_u64(), Some(1));
    assert_eq!(
        scan_before.body["blocks"][0]["block_id"].as_str(),
        Some("mtr:apg_glass")
    );

    // Rollback Alice's persisted edit via HTTP /api/v1/rollback!
    let rb = http_json_request(
        http2,
        "POST",
        "/api/v1/rollback",
        Some(&json!({ "snapshot_id": alice_snap_id })),
    )
    .await
    .expect("HTTP rollback");
    assert_eq!(rb.status, 200);
    assert_eq!(rb.body["ok"].as_bool(), Some(true));
    assert_eq!(rb.body["reverted_blocks"].as_u64(), Some(1));
    assert!(
        server2.delta_store().get_block(186, 72, -380).is_none(),
        "rollback must remove edit from overlay"
    );

    let scan_after = http_json_request(
        http2,
        "GET",
        "/api/v1/scan?x1=186&y1=72&z1=-380&x2=186&y2=72&z2=-380",
        None,
    )
    .await
    .expect("HTTP scan after rollback");
    assert_eq!(scan_after.status, 200);
    assert_eq!(scan_after.body["overlay_hits"].as_u64(), Some(0));
    assert_eq!(
        scan_after.body["blocks"][0]["from_overlay"].as_bool(),
        Some(false)
    );

    server2.shutdown().await;
}

#[tokio::test]
async fn test_e2e_mc_1_20_1_slp_ping_on_same_port_with_live_players() {
    let world_dir = jcmbench_dir();
    let overlay_guard = TempDirGuard(temp_overlay_dir("slp"));
    let mut cfg = ServerConfig::new(&world_dir, &overlay_guard.0);
    cfg.bind_addr = "127.0.0.1:0".parse().unwrap();
    cfg.http_bind_addr = None;

    let server = FrankRailNetServer::start(cfg)
        .await
        .expect("start server for SLP test");
    let game_addr = server.game_addr();

    // Connect 2 live Rust clients on the same port (works even on single-threaded #[tokio::test]!)
    let alice = FrankRailNetClient::connect_async(game_addr, "Alice")
        .await
        .expect("connect Alice");
    let bob = FrankRailNetClient::connect_async(game_addr, "Bob")
        .await
        .expect("connect Bob");

    // Probe the EXACT SAME TCP port using standard Minecraft Java 1.20.1 SLP protocol 763!
    let nonce: i64 = 0x1122_3344_5566_7788;
    let slp = probe_mc_slp(game_addr, nonce)
        .await
        .expect("MC 1.20.1 SLP ping must succeed on dual-protocol port");

    assert_eq!(slp.protocol, MC_PROTOCOL_1_20_1);
    assert!(
        slp.version_name.contains("1.20.1"),
        "unexpected version_name: {}",
        slp.version_name
    );
    assert_eq!(slp.players_online, 2);
    assert!(slp.sample_names.contains(&"Alice".to_string()));
    assert!(slp.sample_names.contains(&"Bob".to_string()));
    assert!(
        slp.motd.contains("FrankRail") && slp.motd.contains("12,468"),
        "unexpected MOTD: {}",
        slp.motd
    );
    assert_eq!(
        slp.pong_nonce, nonce,
        "Pong must echo exact i64 Ping timestamp/nonce"
    );
    assert!(slp.rtt_ms >= 0.0 && slp.rtt_ms < 5000.0);

    alice.disconnect();
    bob.disconnect();
    server.shutdown().await;
}

#[tokio::test]
async fn test_e2e_http_control_api_status_mtr_apply_scan_rollback() {
    let world_dir = jcmbench_dir();
    let overlay_guard = TempDirGuard(temp_overlay_dir("http-api"));
    let mut cfg = ServerConfig::new(&world_dir, &overlay_guard.0);
    cfg.bind_addr = "127.0.0.1:0".parse().unwrap();
    cfg.http_bind_addr = Some("127.0.0.1:0".parse().unwrap());

    let server = FrankRailNetServer::start(cfg)
        .await
        .expect("start server for HTTP API test");
    let http_addr = server.http_addr().expect("HTTP API bound");
    let inspector = FrankRailNetClient::connect_async(server.game_addr(), "Inspector")
        .await
        .expect("connect Inspector");

    // 1) GET /api/v1/status
    let st = http_json_request(http_addr, "GET", "/api/v1/status", None)
        .await
        .expect("GET /api/v1/status");
    assert_eq!(st.status, 200);
    assert_eq!(st.body["ok"].as_bool(), Some(true));
    assert_eq!(st.body["world"]["rails"].as_u64(), Some(12_468));
    assert_eq!(st.body["world"]["lifts"].as_u64(), Some(237));
    assert_eq!(st.body["chunks"]["region_files"].as_u64(), Some(9));
    assert_eq!(st.body["player_count"].as_u64(), Some(1));

    // 2) GET /api/v1/mtr?q=%E6%A0%91%E5%9B%AD%E5%8C%97 (URL-encoded "树园北")
    let mtr = http_json_request(
        http_addr,
        "GET",
        "/api/v1/mtr?q=%E6%A0%91%E5%9B%AD%E5%8C%97&limit=10",
        None,
    )
    .await
    .expect("GET /api/v1/mtr");
    assert_eq!(mtr.status, 200);
    assert_eq!(mtr.body["totals"]["rails"].as_u64(), Some(12_468));
    assert!(
        mtr.body["stations"].as_array().is_some_and(|arr| arr
            .iter()
            .any(|s| s["name"].as_str().is_some_and(|n| n.contains("树园北")))),
        "MTR query should find 树园北 station"
    );
    assert!(
        mtr.body["active_vehicles"]
            .as_array()
            .is_some_and(|arr| !arr.is_empty()),
        "MTR query should list live vehicles"
    );

    // 3) POST /api/v1/apply (2 blocks atomically) -> verify Inspector gets live BlockDelta
    let apply = http_json_request(
        http_addr,
        "POST",
        "/api/v1/apply",
        Some(&json!({
            "label": "shuyuan-pids-upgrade",
            "actor": "frankrailai",
            "edits": [
                {
                    "x": 186, "y": 73, "z": -380,
                    "block_id": "mtr:pids_3",
                    "properties": [["facing", "east"]]
                },
                {
                    "x": 187, "y": 73, "z": -380,
                    "block_id": "minecraft:sea_lantern",
                    "properties": []
                }
            ]
        })),
    )
    .await
    .expect("POST /api/v1/apply");
    assert_eq!(apply.status, 200);
    assert_eq!(apply.body["ok"].as_bool(), Some(true));
    assert_eq!(apply.body["applied_count"].as_u64(), Some(2));
    let snap_id = apply.body["snapshot_id"]
        .as_str()
        .expect("snapshot_id present")
        .to_string();

    let d1 = inspector
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::BlockDelta { x: 186, y: 73, z: -380, block_id, .. } if block_id == "mtr:pids_3")
        })
        .await;
    let d2 = inspector
        .wait_for_event_async(Duration::from_secs(5), |p| {
            matches!(p, S2C::BlockDelta { x: 187, y: 73, z: -380, block_id, .. } if block_id == "minecraft:sea_lantern")
        })
        .await;
    assert!(
        d1.is_some() && d2.is_some(),
        "connected client must receive API BlockDeltas"
    );

    // 4) GET /api/v1/scan across the edited AABB
    let scan = http_json_request(
        http_addr,
        "GET",
        "/api/v1/scan?x1=186&y1=73&z1=-380&x2=187&y2=73&z2=-380",
        None,
    )
    .await
    .expect("GET /api/v1/scan");
    assert_eq!(scan.status, 200);
    assert_eq!(scan.body["overlay_hits"].as_u64(), Some(2));
    assert_eq!(scan.body["returned"].as_u64(), Some(2));

    // 5) POST /api/v1/rollback -> reverts both blocks & notifies Inspector
    let rb = http_json_request(
        http_addr,
        "POST",
        "/api/v1/rollback",
        Some(&json!({ "snapshot_id": snap_id })),
    )
    .await
    .expect("POST /api/v1/rollback");
    assert_eq!(rb.status, 200);
    assert_eq!(rb.body["ok"].as_bool(), Some(true));
    assert_eq!(rb.body["reverted_blocks"].as_u64(), Some(2));

    let scan_after = http_json_request(
        http_addr,
        "GET",
        "/api/v1/scan?x1=186&y1=73&z1=-380&x2=187&y2=73&z2=-380",
        None,
    )
    .await
    .expect("GET /api/v1/scan after rollback");
    assert_eq!(scan_after.status, 200);
    assert_eq!(scan_after.body["overlay_hits"].as_u64(), Some(0));

    inspector.disconnect();
    server.shutdown().await;
}

#[test]
fn test_delta_store_stacked_snapshots_and_chunk_blob_crc32() {
    let overlay_guard = TempDirGuard(temp_overlay_dir("delta-unit"));
    let store = WorldDeltaStore::open(&overlay_guard.0).expect("open delta store");

    let s1 = store
        .apply_batch(
            "layer-1",
            "builder",
            vec![
                BlockEditEntry {
                    x: 10,
                    y: 64,
                    z: -20,
                    block_id: "minecraft:stone".into(),
                    properties: vec![],
                },
                BlockEditEntry {
                    x: 11,
                    y: 64,
                    z: -20,
                    block_id: "minecraft:glass".into(),
                    properties: vec![],
                },
            ],
        )
        .expect("apply s1");

    let s2 = store
        .apply_batch(
            "layer-2",
            "builder",
            vec![
                BlockEditEntry {
                    x: 11,
                    y: 64,
                    z: -20,
                    block_id: "mtr:apg_glass".into(),
                    properties: vec![("facing".into(), "east".into())],
                },
                BlockEditEntry {
                    x: 12,
                    y: 64,
                    z: -20,
                    block_id: "minecraft:sea_lantern".into(),
                    properties: vec![],
                },
            ],
        )
        .expect("apply s2");

    // Roll back only s2 -> (11,64,-20) must revert to minecraft:glass, (12,64,-20) to None!
    let r2 = store.rollback(&s2.snapshot_id).expect("rollback s2");
    assert_eq!(r2.rolled_back_snapshots, vec![s2.snapshot_id]);
    assert_eq!(
        store.get_block(11, 64, -20).unwrap().block_id,
        "minecraft:glass"
    );
    assert!(store.get_block(12, 64, -20).is_none());
    assert_eq!(
        store.get_block(10, 64, -20).unwrap().block_id,
        "minecraft:stone"
    );

    // Roll back s1 -> overlay completely empty
    store.rollback(&s1.snapshot_id).expect("rollback s1");
    assert_eq!(store.stats().active_edits, 0);

    // Verify ChunkBlob encode/decode + CRC32 integrity
    let raw_nbt = vec![10, 0, 0, 0]; // Minimal valid empty NBT compound
    let blob = DecodedChunkBlob {
        cx: 0,
        cz: -2,
        data_version: 3465,
        raw_nbt_crc32: crc32fast::hash(&raw_nbt),
        region_file: "r.0.-1.mca".into(),
        raw_nbt: raw_nbt.clone(),
        delta_blocks: vec![],
    };
    let zstd_bytes = encode_chunk_blob(&blob).expect("encode chunk blob");
    let decoded = decode_chunk_blob(&zstd_bytes).expect("decode chunk blob");
    assert_eq!(decoded.raw_nbt, raw_nbt);
    assert_eq!(decoded.region_file, "r.0.-1.mca");

    // Tampered CRC32 must fail decode!
    let bad_blob = DecodedChunkBlob {
        raw_nbt_crc32: blob.raw_nbt_crc32 ^ 0xDEAD_BEEF,
        ..blob
    };
    let bad_zstd = encode_chunk_blob(&bad_blob).expect("encode bad blob");
    assert!(
        decode_chunk_blob(&bad_zstd).is_err(),
        "corrupted CRC32 must be rejected"
    );

    // Verify 9-region index on jcmbench directly
    let cs = RegionChunkStore::open(jcmbench_dir(), 64).expect("open 9-region store");
    assert_eq!(cs.region_count(), 9);
    assert!(cs.indexed_chunk_count() > 5_000);
}
