//! Phase 2b End-to-End Integration Suite for `frankrail-horizon-transit`:
//! 1. Live loopback `--dedicated` binary test:
//!    - Upstream Horizon `.horizon/engine.json` TCP control supervision (`auth`, `server-status`, `memory`)
//!    - Standard Minecraft Java 1.20.1 (`protocol 763`) Server List Ping (SLP)
//!    - Two concurrent `FRNK` Rust multiplayer clients syncing movement, chat, `TransitSnapshot`
//!      (converted to authentic `.bbmodel` 3D car poses via `snapshot_from_network`), and `BlockDelta`
//!    - Native `frankrailai` HTTP Control API (`/api/v1/status`, `/api/v1/mtr`, `/api/v1/apply`,
//!      `/api/v1/scan`, `/api/v1/rollback`) with persistent non-destructive `--overlay-dir`
//!    - Clean `stop` shutdown with exit code `0` and zero orphaned processes!
//! 2. Interactive gameplay, `ChunkStreamManager::ingest_network_chunk_blob`, 9-slot Hotbar
//!    properties, and System Map modal rasterization & click hit-testing!

use frankrail_block_models::{AtlasConfig, BlockModelEngine};
use frankrail_horizon_transit::mtr_data::load_mtr_overworld;
use frankrail_horizon_transit::pids_atlas::load_font_pair;
use frankrail_horizon_transit::sim::{build_siding_car_model_map, snapshot_from_network};
use frankrail_horizon_transit::ui_overlay::{
    HOTBAR_SLOTS, SystemMapData, SystemMapState, draw_system_map_modal,
};
use frankrail_horizon_transit::world_loader::{ChunkStreamManager, DEFAULT_Y_MAX, DEFAULT_Y_MIN};
use frankrail_net::{
    FrankRailNetClient, MC_PROTOCOL_1_20_1, PlayerMoveMode, S2C, decode_chunk_blob,
    http_json_request, probe_mc_slp,
};
use glam::DVec3;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;

static SEQ: AtomicU64 = AtomicU64::new(1);

fn jcmbench_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("..")
        .join("jcm-accel")
        .join("run")
        .join("saves")
        .join("jcmbench")
}

fn pick_free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .expect("bind ephemeral port")
        .local_addr()
        .unwrap()
        .port()
}

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "frankrail-p2b-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct ChildGuard(Option<Child>);

impl ChildGuard {
    fn shutdown_cleanly(&mut self) -> i32 {
        let Some(mut child) = self.0.take() else {
            return 0;
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = writeln!(stdin, "stop");
            let _ = stdin.flush();
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Ok(Some(status)) = child.try_wait() {
                return status.code().unwrap_or(-1);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return -1;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn dedicated_binary_hosts_real_mp_slp_http_control_and_2client_sync() {
    let world_dir = jcmbench_dir();
    if !world_dir.join("region").is_dir() {
        return;
    }

    let tmp = TempDirGuard::new("dedicated-e2e");
    let overlay_dir = tmp.0.join("overlay");
    let ctrl_json = tmp.0.join(".horizon").join("engine.json");
    let game_port = pick_free_port();
    let http_port = pick_free_port();

    let exe = env!("CARGO_BIN_EXE_frankrail-horizon-transit");
    let mut child = Command::new(exe)
        .args([
            "--dedicated",
            "--world",
            world_dir.to_str().unwrap(),
            "--overlay-dir",
            overlay_dir.to_str().unwrap(),
            "--port",
            &game_port.to_string(),
            "--http-port",
            &http_port.to_string(),
            "--control-socket",
            ctrl_json.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn --dedicated binary");

    let stdout = child.stdout.take().expect("capture stdout");
    let mut guard = ChildGuard(Some(child));

    // Wait for exact upstream Horizon readiness line (`Done (...)! For help, type "help"`)
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if line.contains("Done (") && line.contains("For help, type \"help\"") {
                let _ = ready_tx.send(true);
            }
        }
    });
    assert!(
        ready_rx.recv_timeout(Duration::from_secs(20)).unwrap_or(false),
        "--dedicated binary must emit Horizon readiness line within 20s"
    );

    // 1. Verify upstream Horizon `.horizon/engine.json` TCP control supervision!
    let ctrl_raw = std::fs::read_to_string(&ctrl_json).expect("read engine.json");
    let ctrl_val: serde_json::Value = serde_json::from_str(&ctrl_raw).unwrap();
    let ctrl_port = ctrl_val["port"].as_u64().unwrap() as u16;
    let ctrl_tok = ctrl_val["token"].as_str().unwrap();
    {
        let mut s = TcpStream::connect(("127.0.0.1", ctrl_port)).expect("connect control socket");
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut r = BufReader::new(s.try_clone().unwrap());
        writeln!(s, "auth {ctrl_tok}").unwrap();
        let mut line = String::new();
        r.read_line(&mut line).unwrap();
        let auth_v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(auth_v["ok"], json!(true));

        line.clear();
        writeln!(s, "server-status").unwrap();
        r.read_line(&mut line).unwrap();
        let st_v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(st_v["frankrail_tsc"]["rails"], json!(12468));
        assert_eq!(st_v["frankrail_tsc"]["stations"], json!(443));
        assert_eq!(st_v["frankrail_tsc"]["active_lifts"], json!(237));

        line.clear();
        writeln!(s, "memory").unwrap();
        r.read_line(&mut line).unwrap();
        let mem_v: serde_json::Value = serde_json::from_str(&line).unwrap();
        let rss_mb = mem_v["rss_bytes"].as_u64().unwrap_or(0) as f64 / (1024.0 * 1024.0);
        println!("--dedicated live RSS = {rss_mb:.1} MiB");
        assert!(rss_mb < 350.0, "headless --dedicated RSS must stay slim, got {rss_mb:.1} MiB");
    }

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let game_addr: SocketAddr = format!("127.0.0.1:{game_port}").parse().unwrap();
    let http_addr: SocketAddr = format!("127.0.0.1:{http_port}").parse().unwrap();

    // 2. Standard Minecraft 1.20.1 (`protocol 763`) SLP Ping on SAME port!
    let slp = rt
        .block_on(probe_mc_slp(game_addr, 2026_1220))
        .expect("MC 1.20.1 SLP ping must succeed");
    assert_eq!(slp.protocol, MC_PROTOCOL_1_20_1);
    assert!(
        slp.version_name.contains("1.20.1"),
        "expected 1.20.1 version name, got {}",
        slp.version_name
    );
    assert_eq!(slp.pong_nonce, 2026_1220);

    // 3. Connect 2 concurrent FRNK Rust clients (Alice + Bob) & verify live sync!
    let alice = FrankRailNetClient::connect(game_addr, "Alice").expect("connect Alice");
    let bob = FrankRailNetClient::connect(game_addr, "Bob").expect("connect Bob");
    assert_ne!(alice.player_id(), bob.player_id());
    assert_eq!(alice.welcome().world_info.rails, 12_468);
    assert_eq!(bob.welcome().world_info.lifts, 237);

    // Receive live TransitSnapshot and verify conversion to authentic `.bbmodel` poses!
    let world = load_mtr_overworld(&world_dir).expect("load world");
    let model_map = build_siding_car_model_map(&world);
    let snap_pkt = alice
        .wait_for_event(Duration::from_secs(5), |p| {
            matches!(p, S2C::TransitSnapshot { .. })
        })
        .expect("Alice must receive TransitSnapshot");
    if let S2C::TransitSnapshot {
        sim_millis,
        vehicles,
        lifts,
        arrivals,
        ..
    } = snap_pkt
    {
        let converted =
            snapshot_from_network(1, sim_millis, &vehicles, &lifts, &arrivals, &model_map);
        assert!(converted.cars.len() >= 800, "expected >=800 live 3D cars");
        assert_eq!(converted.lifts.len(), 237, "expected all 237 live lifts");
        assert!(
            converted.cars.iter().any(|c| !c.vehicle_id.is_empty()),
            "network cars must resolve authentic model IDs"
        );
    }

    // Alice moves -> Bob receives PlayerMove
    alice
        .send_move(188.5, 70.0, -379.5, 45.0, 5.0, PlayerMoveMode::Walk, None)
        .unwrap();
    let mv = bob.wait_for_event(Duration::from_secs(5), |p| {
        matches!(p, S2C::PlayerMove { player_id, x, .. } if *player_id == alice.player_id() && (*x - 188.5).abs() < 1e-4)
    });
    assert!(mv.is_some(), "Bob must receive Alice's movement");

    // Alice edits block -> Bob receives BlockDelta & chunk stream returns overlay!
    alice
        .send_block_edit(186, 74, -382, "minecraft:pearlescent_froglight", Vec::new())
        .unwrap();
    let bd = bob.wait_for_event(Duration::from_secs(5), |p| {
        matches!(p, S2C::BlockDelta { x: 186, y: 74, z: -382, block_id, .. } if block_id == "minecraft:pearlescent_froglight")
    });
    assert!(bd.is_some(), "Bob must receive Alice's BlockDelta");

    // Bob requests chunk (11, -24) and ingests `DecodedChunkBlob` into `ChunkStreamManager`!
    bob.request_chunks(vec![(11, -24)]).unwrap();
    let cblob = bob
        .wait_for_event(Duration::from_secs(5), |p| {
            matches!(p, S2C::ChunkBlob { cx: 11, cz: -24, .. })
        })
        .expect("Bob must receive ChunkBlob (11,-24)");
    if let S2C::ChunkBlob { zstd_payload, .. } = cblob {
        let decoded = decode_chunk_blob(&zstd_payload).expect("decode ChunkBlob CRC32");
        assert!(
            decoded
                .delta_blocks
                .iter()
                .any(|e| e.x == 186 && e.y == 74 && e.z == -382 && e.block_id == "minecraft:pearlescent_froglight"),
            "ChunkBlob must carry Alice's persistent overlay edit!"
        );
        let engine = Arc::new(BlockModelEngine::load_default(AtlasConfig::compact_2048()));
        let mut mgr = ChunkStreamManager::new(
            world_dir.clone(),
            engine,
            6,
            DEFAULT_Y_MIN,
            DEFAULT_Y_MAX,
        );
        let meshes = mgr.ingest_network_chunk_blob(&decoded);
        assert!(!meshes.is_empty());
        let blk = mgr.collision_world().get_block(186, 74, -382).unwrap();
        assert_eq!(blk.name, "minecraft:pearlescent_froglight");
    }

    // 4. Native `frankrailai` HTTP Control API: status, mtr, apply, scan, rollback!
    let status_resp = rt
        .block_on(http_json_request(http_addr, "GET", "/api/v1/status", None))
        .expect("HTTP /api/v1/status");
    assert_eq!(status_resp.status, 200);
    assert_eq!(status_resp.body["player_count"], json!(2));
    assert_eq!(status_resp.body["world"]["rails"], json!(12468));

    let mtr_resp = rt
        .block_on(http_json_request(
            http_addr,
            "GET",
            "/api/v1/mtr?q=%E6%A0%91%E5%9B%AD%E5%8C%97",
            None,
        ))
        .expect("HTTP /api/v1/mtr bilingual query");
    assert_eq!(mtr_resp.status, 200);
    assert!(!mtr_resp.body["stations"].as_array().unwrap().is_empty());

    let apply_resp = rt
        .block_on(http_json_request(
            http_addr,
            "POST",
            "/api/v1/apply",
            Some(&json!({
                "label": "phase2b-e2e-apply",
                "actor": "test",
                "edits": [{
                    "x": 187, "y": 74, "z": -382,
                    "block_id": "mtr:apg_glass",
                    "properties": [["facing", "north"], ["half", "lower"], ["side", "single"]]
                }]
            })),
        ))
        .expect("HTTP /api/v1/apply");
    assert_eq!(apply_resp.status, 200);
    let snap_id = apply_resp.body["snapshot_id"].as_str().unwrap().to_string();

    // Verify scan sees the applied modded block
    let scan_resp = rt
        .block_on(http_json_request(
            http_addr,
            "GET",
            "/api/v1/scan?x=187&y=74&z=-382",
            None,
        ))
        .expect("HTTP /api/v1/scan");
    assert_eq!(scan_resp.status, 200);
    assert_eq!(scan_resp.body["blocks"][0]["block_id"], json!("mtr:apg_glass"));

    // Rollback snapshot -> verify clean revert!
    let rb_resp = rt
        .block_on(http_json_request(
            http_addr,
            "POST",
            "/api/v1/rollback",
            Some(&json!({ "snapshot_id": snap_id })),
        ))
        .expect("HTTP /api/v1/rollback");
    assert_eq!(rb_resp.status, 200);
    assert_eq!(rb_resp.body["reverted_blocks"], json!(1));

    alice.disconnect();
    bob.disconnect();

    let exit_code = guard.shutdown_cleanly();
    assert_eq!(exit_code, 0, "--dedicated binary must exit cleanly with code 0");
}

#[test]
fn hotbar_slots_and_system_map_modal_work_end_to_end() {
    assert_eq!(HOTBAR_SLOTS.len(), 9);
    let plat_props = HOTBAR_SLOTS[5].placement_properties("north");
    assert!(plat_props.iter().any(|(k, v)| k == "facing" && v == "north"));
    let apg_props = HOTBAR_SLOTS[6].placement_properties("east");
    assert!(apg_props.iter().any(|(k, v)| k == "half" && v == "lower"));
    let esc_props = HOTBAR_SLOTS[7].placement_properties("south");
    assert!(esc_props.iter().any(|(k, v)| k == "orientation" && v == "flat"));

    let world_dir = jcmbench_dir();
    if !world_dir.join("mtr").join("minecraft").join("overworld").exists() {
        return;
    }
    let world = load_mtr_overworld(&world_dir).expect("load world");
    let map_data = SystemMapData::build(&world);
    assert_eq!(map_data.rails.len(), 12_468);
    assert_eq!(map_data.stations.len(), 443);

    let fonts = load_font_pair(None);
    let mut pm = Pixmap::new(1280, 720).unwrap();
    let state = SystemMapState::default();
    let snap = frankrail_horizon_transit::sim::TransitSimSnapshot::default();
    draw_system_map_modal(
        &mut pm,
        &fonts,
        &map_data,
        &state,
        &snap,
        DVec3::new(186.5, 72.0, -389.5),
        0.0,
        &[([184.5, -378.2], [48, 196, 146])],
    );
    let opaque_px = pm.data().chunks_exact(4).filter(|p| p[3] > 200).count();
    assert!(opaque_px > 200_000);
}
