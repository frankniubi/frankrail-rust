//! Non-blocking FrankRail Multiplayer Client (`FrankRailNetClient`).
//!
//! Designed to plug directly into BOTH synchronous render/game loops (such as `play.rs`'s `winit`
//! event loop via [`FrankRailNetClient::connect`] + [`FrankRailNetClient::drain_events`]) AND async
//! Tokio tasks/tests (via [`FrankRailNetClient::connect_async`] +
//! [`FrankRailNetClient::wait_for_event_async`]) with zero executor starvation:
//! - Background OS thread owns a dedicated single-threaded Tokio I/O runtime.
//! - Low-contention polling queues (`drain_events()`, `send_move()`, `request_chunks()`,
//!   `send_block_edit()`, `send_chat()`, `rtt_ms()`).

use crate::error::{NetError, Result};
use crate::protocol::{
    C2S, PROTOCOL_MAGIC, PROTOCOL_VERSION, PlayerMoveMode, RemotePlayerState, S2C, WorldSummary,
    now_unix_ms, read_s2c, write_c2s,
};
use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, oneshot};

const CLIENT_OUTBOX_CAP: usize = 512;
const CLIENT_EVENT_QUEUE_MAX: usize = 2048;

#[derive(Debug, Clone)]
pub struct WelcomeInfo {
    pub player_id: u32,
    pub spawn: [f64; 3],
    pub time_of_day: f32,
    pub world_info: WorldSummary,
    pub existing_players: Vec<RemotePlayerState>,
}

struct SharedEventQueue {
    events: Mutex<VecDeque<S2C>>,
    sync_notify: Condvar,
    async_notify: Notify,
}

impl SharedEventQueue {
    fn new() -> Self {
        Self {
            events: Mutex::new(VecDeque::with_capacity(256)),
            sync_notify: Condvar::new(),
            async_notify: Notify::new(),
        }
    }

    fn push(&self, pkt: S2C) {
        let mut q = self.events.lock();
        if q.len() >= CLIENT_EVENT_QUEUE_MAX {
            // Drop oldest coalesceable snapshot first so reliable events are never lost
            if let Some(pos) = q.iter().position(|p| p.is_coalesceable_snapshot()) {
                q.remove(pos);
            } else {
                q.pop_front();
            }
        }
        q.push_back(pkt);
        self.sync_notify.notify_all();
        self.async_notify.notify_waiters();
    }

    fn drain_all(&self) -> Vec<S2C> {
        let mut q = self.events.lock();
        q.drain(..).collect()
    }
}

pub struct FrankRailNetClient {
    username: String,
    welcome: WelcomeInfo,
    outbox: mpsc::UnboundedSender<C2S>,
    events: Arc<SharedEventQueue>,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    rtt_micros: Arc<AtomicU64>,
    ping_seq: AtomicU64,
    io_thread: Option<JoinHandle<()>>,
}

struct SpawnedClientIo {
    username: String,
    outbox: mpsc::UnboundedSender<C2S>,
    events: Arc<SharedEventQueue>,
    connected: Arc<AtomicBool>,
    shutdown: Arc<AtomicBool>,
    shutdown_notify: Arc<Notify>,
    rtt_micros: Arc<AtomicU64>,
    io_thread: JoinHandle<()>,
    ready_rx: oneshot::Receiver<Result<WelcomeInfo>>,
}

fn spawn_client_io(
    addr: impl ToSocketAddrs,
    username: impl Into<String>,
    view_distance: u8,
) -> Result<SpawnedClientIo> {
    let sock_addr: SocketAddr = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| NetError::Protocol("could not resolve server address".into()))?;
    let username = username.into();
    let uname_thread = username.clone();

    let (outbox_tx, mut outbox_rx) = mpsc::unbounded_channel::<C2S>();
    let events = Arc::new(SharedEventQueue::new());
    let connected = Arc::new(AtomicBool::new(false));
    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_notify = Arc::new(Notify::new());
    let rtt_micros = Arc::new(AtomicU64::new(u64::MAX));
    let (ready_tx, ready_rx) = oneshot::channel::<Result<WelcomeInfo>>();

    let ev_bg = events.clone();
    let conn_bg = connected.clone();
    let shut_bg = shutdown.clone();
    let shut_notify_bg = shutdown_notify.clone();
    let rtt_bg = rtt_micros.clone();

    let io_thread = thread::Builder::new()
        .name(format!("frankrail-client-{username}"))
        .spawn(move || {
            let rt = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    let _ = ready_tx.send(Err(NetError::Io(e)));
                    return;
                }
            };

            rt.block_on(async move {
                let connect_res = tokio::time::timeout(
                    Duration::from_secs(10),
                    TcpStream::connect(sock_addr),
                )
                .await;
                let mut stream = match connect_res {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => {
                        let _ = ready_tx.send(Err(NetError::Io(e)));
                        return;
                    }
                    Err(_) => {
                        let _ =
                            ready_tx.send(Err(NetError::Timeout("TCP connect timeout".into())));
                        return;
                    }
                };
                let _ = stream.set_nodelay(true);

                // Send 4-byte FRNK protocol magic + Hello packet
                if let Err(e) = stream.write_all(&PROTOCOL_MAGIC).await {
                    let _ = ready_tx.send(Err(NetError::Io(e)));
                    return;
                }
                let hello = C2S::Hello {
                    protocol_version: PROTOCOL_VERSION,
                    username: uname_thread,
                    client_view_distance: view_distance,
                };
                if let Err(e) = write_c2s(&mut stream, &hello).await {
                    let _ = ready_tx.send(Err(e));
                    return;
                }

                // Wait for S2C::Welcome
                let first_pkt =
                    match tokio::time::timeout(Duration::from_secs(10), read_s2c(&mut stream)).await
                    {
                        Ok(Ok(p)) => p,
                        Ok(Err(e)) => {
                            let _ = ready_tx.send(Err(e));
                            return;
                        }
                        Err(_) => {
                            let _ =
                                ready_tx.send(Err(NetError::Timeout("S2C::Welcome timeout".into())));
                            return;
                        }
                    };

                let welcome_info = match &first_pkt {
                    S2C::Welcome {
                        player_id,
                        spawn,
                        time_of_day,
                        world_info,
                        existing_players,
                    } => WelcomeInfo {
                        player_id: *player_id,
                        spawn: *spawn,
                        time_of_day: *time_of_day,
                        world_info: world_info.clone(),
                        existing_players: existing_players.clone(),
                    },
                    S2C::Error { code, message } => {
                        let _ = ready_tx.send(Err(NetError::Protocol(format!(
                            "server rejected handshake ({code}): {message}"
                        ))));
                        return;
                    }
                    other => {
                        let _ = ready_tx.send(Err(NetError::Protocol(format!(
                            "expected Welcome packet, got kind {}",
                            other.kind_id()
                        ))));
                        return;
                    }
                };

                ev_bg.push(first_pkt);
                conn_bg.store(true, Ordering::Relaxed);
                let _ = ready_tx.send(Ok(welcome_info));

                let (mut reader, mut writer) = stream.into_split();
                let ping_times: Arc<Mutex<std::collections::HashMap<u64, Instant>>> =
                    Arc::new(Mutex::new(std::collections::HashMap::new()));
                let ping_times_w = ping_times.clone();
                let shut_w = shut_bg.clone();
                let shut_notify_w = shut_notify_bg.clone();

                // Writer + periodic keepalive ping task
                let writer_handle = tokio::spawn(async move {
                    let mut keepalive = tokio::time::interval(Duration::from_secs(2));
                    keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                    let mut auto_nonce: u64 = 0x8000_0000_0000_0000;
                    let mut pending_batch = Vec::with_capacity(CLIENT_OUTBOX_CAP);

                    loop {
                        if shut_w.load(Ordering::Relaxed) {
                            break;
                        }
                        tokio::select! {
                            _ = shut_notify_w.notified() => {
                                break;
                            }
                            maybe_pkt = outbox_rx.recv() => {
                                let Some(pkt) = maybe_pkt else { break };
                                pending_batch.push(pkt);
                                while let Ok(more) = outbox_rx.try_recv() {
                                    pending_batch.push(more);
                                    if pending_batch.len() >= 32 {
                                        break;
                                    }
                                }
                                for p in pending_batch.drain(..) {
                                    if let C2S::Ping { nonce, .. } = p {
                                        ping_times_w.lock().insert(nonce, Instant::now());
                                    }
                                    if write_c2s(&mut writer, &p).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            _ = keepalive.tick() => {
                                auto_nonce = auto_nonce.wrapping_add(1);
                                ping_times_w.lock().insert(auto_nonce, Instant::now());
                                let ping = C2S::Ping {
                                    nonce: auto_nonce,
                                    client_ms: now_unix_ms(),
                                };
                                if write_c2s(&mut writer, &ping).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                });

                // Reader loop with instant shutdown wakeup
                loop {
                    if shut_bg.load(Ordering::Relaxed) {
                        break;
                    }
                    let pkt = tokio::select! {
                        _ = shut_notify_bg.notified() => break,
                        res = read_s2c(&mut reader) => match res {
                            Ok(p) => p,
                            Err(_) => break,
                        }
                    };
                    if let S2C::Pong { nonce, .. } = &pkt
                        && let Some(sent_at) = ping_times.lock().remove(nonce)
                    {
                        rtt_bg.store(sent_at.elapsed().as_micros() as u64, Ordering::Relaxed);
                    }
                    ev_bg.push(pkt);
                }

                writer_handle.abort();
                conn_bg.store(false, Ordering::Relaxed);
            });
        })?;

    Ok(SpawnedClientIo {
        username,
        outbox: outbox_tx,
        events,
        connected,
        shutdown,
        shutdown_notify,
        rtt_micros,
        io_thread,
        ready_rx,
    })
}

impl FrankRailNetClient {
    /// Synchronously connect to a `FrankRailNetServer` (ideal for synchronous game loops like
    /// `play.rs`). When calling from inside a single-threaded Tokio runtime running the server on
    /// the same thread, prefer [`Self::connect_async`].
    pub fn connect(addr: impl ToSocketAddrs, username: impl Into<String>) -> Result<Self> {
        Self::connect_with_view_distance(addr, username, 12)
    }

    pub fn connect_with_view_distance(
        addr: impl ToSocketAddrs,
        username: impl Into<String>,
        view_distance: u8,
    ) -> Result<Self> {
        let mut spawned = spawn_client_io(addr, username, view_distance)?;
        let deadline = Instant::now() + Duration::from_secs(12);
        let welcome = loop {
            match spawned.ready_rx.try_recv() {
                Ok(res) => break res?,
                Err(oneshot::error::TryRecvError::Closed) => return Err(NetError::Disconnected),
                Err(oneshot::error::TryRecvError::Empty) => {
                    if Instant::now() >= deadline {
                        return Err(NetError::Timeout("client handshake timeout".into()));
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            }
        };
        Ok(Self::from_spawned(spawned, welcome))
    }

    /// Asynchronously connect to a `FrankRailNetServer` without blocking the caller's Tokio worker.
    pub async fn connect_async(
        addr: impl ToSocketAddrs,
        username: impl Into<String>,
    ) -> Result<Self> {
        Self::connect_async_with_view_distance(addr, username, 12).await
    }

    pub async fn connect_async_with_view_distance(
        addr: impl ToSocketAddrs,
        username: impl Into<String>,
        view_distance: u8,
    ) -> Result<Self> {
        let spawned = spawn_client_io(addr, username, view_distance)?;
        let welcome = tokio::time::timeout(Duration::from_secs(12), spawned.ready_rx)
            .await
            .map_err(|_| NetError::Timeout("client handshake timeout".into()))?
            .map_err(|_| NetError::Disconnected)??;
        Ok(Self::from_spawned(
            SpawnedClientIo {
                username: spawned.username,
                outbox: spawned.outbox,
                events: spawned.events,
                connected: spawned.connected,
                shutdown: spawned.shutdown,
                shutdown_notify: spawned.shutdown_notify,
                rtt_micros: spawned.rtt_micros,
                io_thread: spawned.io_thread,
                ready_rx: oneshot::channel().1,
            },
            welcome,
        ))
    }

    fn from_spawned(spawned: SpawnedClientIo, welcome: WelcomeInfo) -> Self {
        Self {
            username: spawned.username,
            welcome,
            outbox: spawned.outbox,
            events: spawned.events,
            connected: spawned.connected,
            shutdown: spawned.shutdown,
            shutdown_notify: spawned.shutdown_notify,
            rtt_micros: spawned.rtt_micros,
            ping_seq: AtomicU64::new(1),
            io_thread: Some(spawned.io_thread),
        }
    }

    pub fn player_id(&self) -> u32 {
        self.welcome.player_id
    }

    pub fn username(&self) -> &str {
        &self.username
    }

    pub fn welcome(&self) -> &WelcomeInfo {
        &self.welcome
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// Drain all queued inbound `S2C` packets without blocking (ready for per-frame game loops).
    pub fn drain_events(&self) -> Vec<S2C> {
        self.events.drain_all()
    }

    /// Synchronously wait up to `timeout` for the first inbound `S2C` packet matching `pred`.
    pub fn wait_for_event<F>(&self, timeout: Duration, mut pred: F) -> Option<S2C>
    where
        F: FnMut(&S2C) -> bool,
    {
        let deadline = Instant::now() + timeout;
        let mut q = self.events.events.lock();
        loop {
            if let Some(pos) = q.iter().position(&mut pred) {
                return q.remove(pos);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            self.events.sync_notify.wait_for(&mut q, deadline - now);
        }
    }

    /// Asynchronously wait up to `timeout` for the first inbound `S2C` packet matching `pred`
    /// without blocking the caller's Tokio runtime.
    pub async fn wait_for_event_async<F>(&self, timeout: Duration, mut pred: F) -> Option<S2C>
    where
        F: FnMut(&S2C) -> bool,
    {
        let deadline = Instant::now() + timeout;
        loop {
            // Register notification BEFORE checking queue so no wakeup is ever missed
            let notified = self.events.async_notify.notified();
            {
                let mut q = self.events.events.lock();
                if let Some(pos) = q.iter().position(&mut pred) {
                    return q.remove(pos);
                }
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            if tokio::time::timeout(deadline - now, notified)
                .await
                .is_err()
            {
                let mut q = self.events.events.lock();
                return q.iter().position(&mut pred).and_then(|pos| q.remove(pos));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_move(
        &self,
        x: f64,
        y: f64,
        z: f64,
        yaw: f32,
        pitch: f32,
        mode: PlayerMoveMode,
        riding_vehicle_id: Option<i64>,
    ) -> Result<()> {
        self.send_raw(C2S::Move {
            x,
            y,
            z,
            yaw,
            pitch,
            mode,
            riding_vehicle_id,
        })
    }

    pub fn request_chunks(&self, chunks: Vec<(i32, i32)>) -> Result<()> {
        self.send_raw(C2S::RequestChunks { chunks })
    }

    pub fn send_block_edit(
        &self,
        x: i32,
        y: i32,
        z: i32,
        block_id: impl Into<String>,
        properties: Vec<(String, String)>,
    ) -> Result<()> {
        self.send_raw(C2S::BlockEdit {
            x,
            y,
            z,
            block_id: block_id.into(),
            properties,
        })
    }

    pub fn send_chat(&self, text: impl Into<String>) -> Result<()> {
        self.send_raw(C2S::ChatOrCommand { text: text.into() })
    }

    pub fn send_ping(&self) -> Result<u64> {
        let nonce = self.ping_seq.fetch_add(1, Ordering::Relaxed);
        self.send_raw(C2S::Ping {
            nonce,
            client_ms: now_unix_ms(),
        })?;
        Ok(nonce)
    }

    /// Last measured round-trip time in milliseconds, if at least one `Pong` has arrived.
    pub fn rtt_ms(&self) -> Option<f64> {
        let us = self.rtt_micros.load(Ordering::Relaxed);
        if us == u64::MAX {
            None
        } else {
            Some(us as f64 / 1000.0)
        }
    }

    pub fn disconnect(mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.shutdown_notify.notify_waiters();
        if let Some(th) = self.io_thread.take() {
            let _ = th.join();
        }
    }

    fn send_raw(&self, pkt: C2S) -> Result<()> {
        if !self.is_connected() {
            return Err(NetError::Disconnected);
        }
        self.outbox.send(pkt).map_err(|_| NetError::Disconnected)
    }
}

impl Drop for FrankRailNetClient {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        self.shutdown_notify.notify_waiters();
        if let Some(th) = self.io_thread.take() {
            let _ = th.join();
        }
    }
}
