//! Soloist v2.0.0 process supervisor and event-driven WebSocket worker.
use crate::spotify::protocol::{SoloistCommand, SoloistMessage, SoloistPlaybackState};
use crate::spotify::ws::{WsClient, WsRead};
use reborn_core::SpotifyTrack;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const DEFAULT_SOLOIST_PATHS: [&str; 3] = [
    "/usr/libexec/soloist",
    "/data/reborn/bin/soloist",
    "/usr/bin/soloist",
];
const WS_READ_SLICE: Duration = Duration::from_millis(60);
const STATE_DEBOUNCE: Duration = Duration::from_millis(250);
const HEARTBEAT_EVERY: Duration = Duration::from_secs(25);
const PORT_WAIT_LIMIT: Duration = Duration::from_secs(20);
const MAX_BACKOFF_SECS: u64 = 30;

/// Launch configuration for the Soloist streaming backend.
#[derive(Debug, Clone)]
pub struct SoloistConfig {
    pub binary_path: Option<PathBuf>,
    pub shim_lib_dir: Option<PathBuf>,
    pub pulse_socket: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub device_name: String,
    pub api_key: String,
    pub cache_size_mb: u32,
}

/// Events emitted by the Soloist supervisor thread to the playback controller.
#[derive(Debug, Clone)]
pub enum SoloistEvent {
    Started { ws_port: u16 },
    AuthState { logged_in: bool },
    PlaybackState(Box<SoloistPlaybackState>),
    QueueUpdated(Vec<SpotifyTrack>),
    VolumeChanged(u8),
    CommandAck(String),
    BackendError(String),
    Disconnected(String),
    Stopped,
}

/// Handle to the running Soloist worker thread.
pub struct SoloistHandle {
    cmd_tx: SyncSender<SoloistCommand>,
    stop: Arc<AtomicBool>,
    pub events: Receiver<SoloistEvent>,
    thread: Option<JoinHandle<()>>,
}

struct SoloistWorker {
    cfg: SoloistConfig,
    cmd_rx: Receiver<SoloistCommand>,
    ev_tx: SyncSender<SoloistEvent>,
    stop: Arc<AtomicBool>,
}

/// Locate the Soloist binary on disk or via `REBORN_SOLOIST_BIN`.
pub fn resolve_soloist_binary(explicit: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    if let Ok(env_path) = std::env::var("REBORN_SOLOIST_BIN") {
        let p = PathBuf::from(env_path);
        if p.is_file() {
            return Some(p);
        }
    }
    for candidate in DEFAULT_SOLOIST_PATHS {
        let p = Path::new(candidate);
        if p.is_file() {
            return Some(p.to_path_buf());
        }
    }
    None
}

impl SoloistHandle {
    pub fn start(cfg: SoloistConfig) -> Result<Self, String> {
        let (cmd_tx, cmd_rx) = sync_channel(64);
        let (ev_tx, events) = sync_channel(128);
        let stop = Arc::new(AtomicBool::new(false));
        let worker = SoloistWorker {
            cfg,
            cmd_rx,
            ev_tx,
            stop: Arc::clone(&stop),
        };
        let thread = thread::Builder::new()
            .name("spotify-soloist".into())
            .spawn(move || worker.run())
            .map_err(|e| format!("failed to spawn soloist worker: {e}"))?;
        Ok(Self {
            cmd_tx,
            stop,
            events,
            thread: Some(thread),
        })
    }

    pub fn send(&self, cmd: SoloistCommand) -> Result<(), String> {
        self.cmd_tx
            .try_send(cmd)
            .map_err(|_| "soloist command queue full or closed".into())
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.cmd_tx.try_send(SoloistCommand::Deactivate);
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for SoloistHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

impl SoloistWorker {
    fn run(self) {
        let mut backoff_secs: u64 = 1;
        while !self.stop.load(Ordering::Acquire) {
            let Some(bin) = resolve_soloist_binary(self.cfg.binary_path.as_deref()) else {
                let _ = self.ev_tx.try_send(SoloistEvent::BackendError(
                    "soloist binary not installed".into(),
                ));
                self.sleep_interruptible(Duration::from_secs(10));
                continue;
            };
            if self.cfg.api_key.trim().is_empty() {
                let _ = self.ev_tx.try_send(SoloistEvent::BackendError(
                    "soloist API key not configured".into(),
                ));
                self.sleep_interruptible(Duration::from_secs(5));
                continue;
            }
            match self.run_once(&bin) {
                Ok(()) => break,
                Err(reason) => {
                    let _ = self.ev_tx.try_send(SoloistEvent::Disconnected(reason));
                    if self.stop.load(Ordering::Acquire) {
                        break;
                    }
                    self.sleep_interruptible(Duration::from_secs(backoff_secs));
                    backoff_secs = (backoff_secs * 2).min(MAX_BACKOFF_SECS);
                }
            }
        }
        let _ = self.ev_tx.try_send(SoloistEvent::Stopped);
    }

    fn run_once(&self, bin: &Path) -> Result<(), String> {
        std::fs::create_dir_all(&self.cfg.data_dir).map_err(|e| format!("create data dir: {e}"))?;
        std::fs::create_dir_all(&self.cfg.cache_dir)
            .map_err(|e| format!("create cache dir: {e}"))?;
        let _ = std::fs::remove_file(self.cfg.data_dir.join("ws.port"));
        let _ = std::fs::remove_file(self.cfg.data_dir.join("ws.addr"));

        let mut cmd = Command::new(bin);
        cmd.arg("--device-name")
            .arg(&self.cfg.device_name)
            .arg("--api-key")
            .arg(&self.cfg.api_key)
            .arg("--ws")
            .arg("127.0.0.1:0")
            .arg("--cache-size")
            .arg(self.cfg.cache_size_mb.max(100).to_string())
            .arg("--data-dir")
            .arg(&self.cfg.data_dir)
            .arg("--cache-dir")
            .arg(&self.cfg.cache_dir)
            .env("PIPEWIRE_REMOTE", "y2reborn-no-pipewire")
            .env("Y2_PULSE_SOCKET", &self.cfg.pulse_socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        if let Some(lib_dir) = &self.cfg.shim_lib_dir {
            let merged = match std::env::var("LD_LIBRARY_PATH") {
                Ok(existing) if !existing.is_empty() => {
                    format!("{}:{existing}", lib_dir.display())
                }
                _ => lib_dir.display().to_string(),
            };
            cmd.env("LD_LIBRARY_PATH", merged);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn soloist failed: {e}"))?;

        let port = match self.wait_for_port(&mut child) {
            Ok(p) => p,
            Err(e) => {
                terminate_child(&mut child);
                return Err(e);
            }
        };

        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let mut ws = match WsClient::connect(addr, Duration::from_secs(5)) {
            Ok(w) => w,
            Err(e) => {
                terminate_child(&mut child);
                return Err(format!("soloist ws connect failed: {e}"));
            }
        };
        let _ = ws.set_read_timeout(Some(WS_READ_SLICE));
        let _ = self.ev_tx.try_send(SoloistEvent::Started { ws_port: port });

        // Query initial auth and playback state immediately.
        let _ = send_cmd(&mut ws, &SoloistCommand::GetAuthState);
        let _ = send_cmd(&mut ws, &SoloistCommand::GetState);

        let result = self.event_loop(&mut child, &mut ws);
        let _ = ws.send_close();
        terminate_child(&mut child);
        result
    }

    fn wait_for_port(&self, child: &mut Child) -> Result<u16, String> {
        let deadline = Instant::now() + PORT_WAIT_LIMIT;
        let port_file = self.cfg.data_dir.join("ws.port");
        let addr_file = self.cfg.data_dir.join("ws.addr");
        while Instant::now() < deadline && !self.stop.load(Ordering::Acquire) {
            if let Ok(Some(status)) = child.try_wait() {
                if status.code() == Some(10) {
                    return Err("soloist build expired (exit code 10)".into());
                }
                return Err(format!("soloist exited early: {status}"));
            }
            if let (Ok(addr_txt), Ok(port_txt)) = (
                std::fs::read_to_string(&addr_file),
                std::fs::read_to_string(&port_file),
            ) {
                if addr_txt.trim() == "127.0.0.1" {
                    if let Ok(port) = port_txt.trim().parse::<u16>() {
                        if port > 0 {
                            return Ok(port);
                        }
                    }
                }
            }
            thread::sleep(Duration::from_millis(80));
        }
        Err("timed out waiting for soloist websocket port".into())
    }

    fn event_loop(&self, child: &mut Child, ws: &mut WsClient) -> Result<(), String> {
        let mut last_heartbeat = Instant::now();
        let mut state_due: Option<Instant> = None;
        let mut queue_due = false;

        while !self.stop.load(Ordering::Acquire) {
            if let Ok(Some(status)) = child.try_wait() {
                return Err(format!("soloist process exited: {status}"));
            }

            // 1. Drain outbound commands immediately.
            loop {
                match self.cmd_rx.try_recv() {
                    Ok(cmd) => {
                        send_cmd(ws, &cmd)?;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }

            // 2. Execute debounced state/queue refresh.
            if let Some(due) = state_due {
                if Instant::now() >= due {
                    state_due = None;
                    send_cmd(ws, &SoloistCommand::GetState)?;
                    if queue_due {
                        queue_due = false;
                        send_cmd(ws, &SoloistCommand::GetQueue { limit: 50 })?;
                    }
                }
            }

            // 3. Periodic lightweight heartbeat.
            if last_heartbeat.elapsed() >= HEARTBEAT_EVERY {
                last_heartbeat = Instant::now();
                send_cmd(ws, &SoloistCommand::GetAuthState)?;
                send_cmd(ws, &SoloistCommand::GetState)?;
            }

            // 4. Read incoming push event or command response.
            match ws.read_text() {
                Ok(WsRead::Timeout) => {}
                Ok(WsRead::Closed) => return Err("soloist websocket closed".into()),
                Err(e) => return Err(format!("soloist websocket read error: {e}")),
                Ok(WsRead::Text(raw)) => {
                    self.handle_message(&raw, &mut state_due, &mut queue_due);
                }
            }
        }
        Ok(())
    }

    fn handle_message(&self, raw: &str, state_due: &mut Option<Instant>, queue_due: &mut bool) {
        let Ok(msg) = serde_json::from_str::<SoloistMessage>(raw) else {
            return;
        };
        match msg {
            SoloistMessage::AuthState { logged_in } => {
                let _ = self.ev_tx.try_send(SoloistEvent::AuthState { logged_in });
                if logged_in {
                    *state_due = Some(Instant::now());
                }
            }
            SoloistMessage::PlaybackState(st) => {
                let _ = self.ev_tx.try_send(SoloistEvent::PlaybackState(st));
            }
            SoloistMessage::QueueChanged { upcoming } => {
                let tracks: Vec<SpotifyTrack> = upcoming
                    .into_iter()
                    .filter_map(|e| e.item)
                    .map(|e| e.to_spotify_track())
                    .filter(|t| !t.uri.is_empty())
                    .collect();
                let _ = self.ev_tx.try_send(SoloistEvent::QueueUpdated(tracks));
            }
            SoloistMessage::VolumeChanged { volume } => {
                let _ = self.ev_tx.try_send(SoloistEvent::VolumeChanged(volume));
                schedule_debounce(state_due);
            }
            SoloistMessage::TrackChanged | SoloistMessage::OptionsChanged => {
                *queue_due = true;
                schedule_debounce(state_due);
            }
            SoloistMessage::PlaybackChanged { .. }
            | SoloistMessage::DeviceChanged
            | SoloistMessage::ContextChanged
            | SoloistMessage::PositionSync { .. } => {
                schedule_debounce(state_due);
            }
            SoloistMessage::CommandResult { command } => {
                let _ = self.ev_tx.try_send(SoloistEvent::CommandAck(command));
            }
            SoloistMessage::Error { message } => {
                let _ = self.ev_tx.try_send(SoloistEvent::BackendError(message));
            }
            SoloistMessage::Unknown => {}
        }
    }

    fn sleep_interruptible(&self, dur: Duration) {
        let deadline = Instant::now() + dur;
        while Instant::now() < deadline && !self.stop.load(Ordering::Acquire) {
            thread::sleep(Duration::from_millis(100));
        }
    }
}

fn schedule_debounce(slot: &mut Option<Instant>) {
    let target = Instant::now() + STATE_DEBOUNCE;
    if slot.is_none() {
        *slot = Some(target);
    }
}

fn send_cmd(ws: &mut WsClient, cmd: &SoloistCommand) -> Result<(), String> {
    let json = cmd
        .to_json()
        .map_err(|e| format!("serialize soloist cmd: {e}"))?;
    ws.send_text(&json)
        .map_err(|e| format!("send soloist cmd: {e}"))
}

fn terminate_child(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
