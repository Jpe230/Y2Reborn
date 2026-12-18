//! Unified Spotify playback, Connect, auth portal, and async Web API controller.
mod eq;
mod volume;
use crate::playback::Playback;
use reborn_core::{
    PlaybackState, SpotifyAlbum, SpotifyArtist, SpotifyPhase, SpotifyPlaylist,
    SpotifySearchResults, SpotifyStatus, SpotifyTrack, Track,
};
use reborn_observability::{Level, Observer};
use reborn_platform::spotify::audio_bridge::{AudioBridge, BridgeEvent};
use reborn_platform::spotify::auth::{AuthPortal, PortalEvent, StoredAuth, PORTAL_PORT};
use reborn_platform::spotify::protocol::SoloistCommand;
use reborn_platform::spotify::soloist::{SoloistConfig, SoloistEvent, SoloistHandle};
use reborn_platform::spotify::sync::{SpotifySync, SyncEffect};
use reborn_platform::spotify::web_api::WebApiClient;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::thread;
use std::time::{Duration, Instant};

/// Events delivered from `SpotifyController::poll` into `Runtime` and `AppModel`.
#[derive(Debug, Clone)]
pub enum ControllerEvent {
    PageFailed(String),
    RemoteVolume(u8),
    StateUpdated {
        playback: PlaybackState,
        position_ms: u64,
    },
    TrackFinished,
    RemoteTakeover(Track),
    RemoteTrackChanged(Track),
    TransferredAway,
    RemoteQueueUpdated(Vec<Track>),
    StatusChanged,
    TracksLoaded {
        append: bool,
        tracks: Vec<SpotifyTrack>,
        more: bool,
    },
    AlbumsLoaded(Vec<SpotifyAlbum>),
    PlaylistsLoaded(Vec<SpotifyPlaylist>),
    ArtistsLoaded(Vec<SpotifyArtist>),
    SearchLoaded(SpotifySearchResults),
    Notice(String),
}

#[derive(Clone)]
pub enum TrackList {
    Related(String, bool),
    Liked,
    Recent,
    Album(String, String, String),
    Artist(String, String),
    Playlist(String, String),
}
enum ApiJob {
    UpdateAuth(StoredAuth),
    FetchProfile,
    Page(TrackList, u64, u32),
    SavedAlbums,
    Playlists,
    Artists,
    Search(String),
}

enum ApiReply {
    Profile(Result<String, String>),
    Page(u64, u32, Result<(Vec<SpotifyTrack>, bool), String>),
    Albums(Result<Vec<SpotifyAlbum>, String>),
    Playlists(Result<Vec<SpotifyPlaylist>, String>),
    Artists(Result<Vec<SpotifyArtist>, String>),
    Search(Result<SpotifySearchResults, String>),
}

/// Coordinates Soloist, the PCM audio bridge, playback sync/clock, auth, and Web API.
pub struct SpotifyController {
    root: PathBuf,
    auth_path: PathBuf,
    auth: StoredAuth,
    log: Observer,
    boot: Instant,
    enabled: bool,
    bridge: Option<AudioBridge>,
    soloist: Option<SoloistHandle>,
    portal: Option<AuthPortal>,
    pub sync: SpotifySync,
    pub status: SpotifyStatus,
    list: Option<TrackList>,
    request_id: u64,
    next_offset: Option<u32>,
    api_tx: SyncSender<ApiJob>,
    api_rx: Receiver<ApiReply>,
    pub cued: bool,
    sink_generation: u64,
    equalizer: eq::Equalizer,
    volume: volume::VolumeSync,
    stream_rate: u32,
    first_pcm_logged: bool,
    pending_pcm: Option<Vec<u8>>,
    discard_pcm_until: Option<Instant>,
    last_state_refresh: Option<Instant>,
}

impl SpotifyController {
    pub fn new(root: &Path, log: Observer) -> Self {
        let auth_path = root.join("state/spotify-auth.json");
        let auth = StoredAuth::load(&auth_path);
        let (api_tx, api_job_rx) = sync_channel::<ApiJob>(24);
        let (api_reply_tx, api_rx) = sync_channel::<ApiReply>(24);

        let worker_auth_path = auth_path.clone();
        let worker_auth = auth.clone();
        let _ = thread::Builder::new()
            .name("spotify-web-api".into())
            .spawn(move || run_api_worker(worker_auth_path, worker_auth, api_job_rx, api_reply_tx));

        let now = Instant::now();
        let status = SpotifyStatus {
            enabled: false,
            backend_running: false,
            soloist_logged_in: false,
            web_api_signed_in: auth.has_web_tokens(),
            connect_active: false,
            account_name: auth.account_name.clone(),
            device_name: auth.device_name.clone(),
            setup_url: None,
            phase: SpotifyPhase::Idle,
            queue_owner: reborn_core::QueueOwner::Native,
            last_error: None,
        };

        Self {
            root: root.to_path_buf(),
            auth_path,
            auth,
            log,
            boot: now,
            enabled: false,
            bridge: None,
            soloist: None,
            portal: None,
            sync: SpotifySync::new(now),
            status,
            list: None,
            request_id: 0,
            next_offset: None,
            api_tx,
            api_rx,
            cued: false,
            sink_generation: 0,
            equalizer: Default::default(),
            volume: Default::default(),
            stream_rate: 44_100,
            first_pcm_logged: false,
            pending_pcm: None,
            discard_pcm_until: None,
            last_state_refresh: None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// Lazily start or stop the Spotify streaming backend without affecting local playback.
    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        self.enabled = enabled;
        self.status.enabled = enabled;
        if !enabled {
            self.stop_backend();
            self.stop_auth_portal();
            self.status.backend_running = false;
            self.status.soloist_logged_in = false;
            self.status.connect_active = false;
            self.status.phase = SpotifyPhase::Idle;
            self.sync.intent_stop_for_local(Instant::now());
            return;
        }
        self.start_backend();
        if self.auth.has_web_tokens() {
            let _ = self.api_tx.try_send(ApiJob::FetchProfile);
        }
    }

    fn start_backend(&mut self) {
        if self.auth.soloist_api_key.is_empty() {
            self.status.last_error = Some("Open Spotify setup to connect this player".into());
            return;
        }
        let sock_path = self.root.join("cache/spotify-pcm.sock");
        if self.bridge.is_none() {
            match AudioBridge::bind(&sock_path) {
                Ok(b) => {
                    self.emit_diag(
                        Level::Info,
                        "audio_bridge_bound",
                        "Spotify PCM audio bridge ready",
                        json!({"socket": sock_path.display().to_string()}),
                    );
                    self.bridge = Some(b);
                }
                Err(e) => {
                    self.status.last_error = Some(format!("audio bridge failed: {e}"));
                    self.emit_diag(
                        Level::Warn,
                        "audio_bridge_failed",
                        "Could not bind Spotify audio bridge",
                        json!({"error": e.to_string()}),
                    );
                    return;
                }
            }
        }

        if self.soloist.is_none() {
            let shim_dir = std::env::var("REBORN_PULSE_SHIM_DIR")
                .ok()
                .map(PathBuf::from)
                .or_else(|| {
                    let p = PathBuf::from("/usr/lib/reborn");
                    p.is_dir().then_some(p)
                });
            let cfg = SoloistConfig {
                binary_path: Some(reborn_platform::spotify::installer::binary(&self.auth_path)),
                shim_lib_dir: shim_dir,
                pulse_socket: sock_path,
                data_dir: self.root.join("state/spotify/soloist"),
                cache_dir: self.root.join("cache/spotify"),
                device_name: self.auth.device_name.clone(),
                api_key: self.auth.soloist_api_key.clone(),
                cache_size_mb: 128,
            };
            match SoloistHandle::start(cfg) {
                Ok(h) => {
                    self.soloist = Some(h);
                    self.emit_diag(
                        Level::Info,
                        "soloist_supervisor_started",
                        "Soloist supervisor started",
                        json!({"device_name": self.auth.device_name}),
                    );
                }
                Err(e) => {
                    self.status.last_error = Some(e.clone());
                    self.emit_diag(
                        Level::Warn,
                        "soloist_start_failed",
                        "Could not start Soloist supervisor",
                        json!({"error": e}),
                    );
                }
            }
        }
    }

    fn stop_backend(&mut self) {
        if let Some(mut s) = self.soloist.take() {
            s.stop();
        }
        self.bridge = None;
    }

    pub fn start_auth_portal(&mut self, host_ip: &str) -> Result<String, String> {
        self.stop_auth_portal();
        if !host_ip
            .parse::<std::net::Ipv4Addr>()
            .is_ok_and(|ip| ip.is_private())
        {
            return Err("Connect to a private Wi-Fi network first".into());
        }
        let host = host_ip;
        let portal =
            AuthPortal::start(PORTAL_PORT, host, self.auth.clone(), self.auth_path.clone())?;
        let url = portal.url.clone();
        self.portal = Some(portal);
        self.status.setup_url = Some(url.clone());
        self.emit_diag(
            Level::Info,
            "auth_portal_started",
            "Spotify LAN setup portal started",
            json!({}),
        );
        Ok(url)
    }

    pub fn stop_auth_portal(&mut self) {
        if let Some(mut p) = self.portal.take() {
            p.stop();
        }
        self.status.setup_url = None;
    }

    pub fn logout(&mut self) {
        self.auth.clear_tokens();
        let _ = self.auth.save(&self.auth_path);
        let _ = self.api_tx.try_send(ApiJob::UpdateAuth(self.auth.clone()));
        self.status.web_api_signed_in = false;
        self.status.account_name.clear();
        if let Some(s) = &self.soloist {
            let _ = s.send(SoloistCommand::Deactivate);
        }
        self.sync.intent_stop_for_local(Instant::now());
        self.emit_diag(
            Level::Info,
            "logout",
            "Spotify account signed out",
            json!({}),
        );
    }

    /// Start playing a Spotify track from Y2Reborn's unified queue.
    pub fn set_sink_generation(&mut self, sink_generation: u64) {
        self.sync
            .anchor_sink(0, self.sync.position_ms(Instant::now()));
        self.sink_generation = sink_generation;
        self.pending_pcm = None;
    }

    fn drain_stale_pcm(&mut self, gate: Duration) {
        self.pending_pcm = None;
        if let Some(bridge) = &self.bridge {
            while let Ok(ev) = bridge.events.try_recv() {
                if let BridgeEvent::Open { rate, .. } = ev {
                    self.equalizer.reset();
                    self.stream_rate = rate.max(44_100);
                }
            }
        }
        self.discard_pcm_until = Some(Instant::now() + gate);
    }

    pub fn play_track(&mut self, track: &Track, sink_generation: u64) -> Result<(), String> {
        let Some(uri) = track.spotify_uri() else {
            return Err("not a Spotify track".into());
        };
        if !self.enabled {
            self.set_enabled(true);
        }
        let now = Instant::now();
        self.sink_generation = sink_generation;
        self.volume = Default::default();
        self.first_pcm_logged = false;
        self.last_state_refresh = None;
        self.drain_stale_pcm(Duration::from_millis(650));

        let sp_track = SpotifyTrack {
            uri: uri.to_owned(),
            id: uri.rsplit(':').next().unwrap_or_default().to_owned(),
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            duration_ms: track.duration_ms,
            cover_url: track.spotify_cover_url().unwrap_or_default().to_owned(),
            ..Default::default()
        };
        self.cued = false;
        let cmd_gen = self.sync.intent_play_track(sp_track, now);
        self.status.phase = self.sync.phase;
        self.emit_diag(
            Level::Info,
            "cmd_play_track",
            "Dispatched Spotify track play",
            json!({"cmd_gen": cmd_gen, "uri": uri, "generation": sink_generation}),
        );
        if let Some(s) = &self.soloist {
            s.send(SoloistCommand::PlayUri(uri.to_owned()))?;
            Ok(())
        } else {
            Err("Spotify backend is not running".into())
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        let now = Instant::now();
        let cmd_gen = self.sync.intent_set_playing(playing, now);
        self.status.phase = self.sync.phase;
        self.emit_diag(
            Level::Info,
            "cmd_play_pause",
            "Dispatched Spotify play/pause",
            json!({"cmd_gen": cmd_gen, "playing": playing}),
        );
        if let Some(s) = &self.soloist {
            let cmd = if playing {
                SoloistCommand::Play
            } else {
                SoloistCommand::Pause
            };
            let _ = s.send(cmd);
        }
    }

    pub fn seek(&mut self, target_ms: u64, heard_us: u64) {
        if self.cued {
            return;
        }
        self.sync.anchor_sink(heard_us, target_ms);
        let now = Instant::now();
        let cmd_gen = self.sync.intent_seek(target_ms, now);
        self.status.phase = self.sync.phase;
        self.drain_stale_pcm(Duration::from_millis(450));
        self.emit_diag(
            Level::Info,
            "cmd_seek",
            "Dispatched Spotify seek",
            json!({"cmd_gen": cmd_gen, "target_ms": target_ms}),
        );
        if let Some(s) = &self.soloist {
            let _ = s.send(SoloistCommand::Seek(target_ms.min(u32::MAX as u64) as u32));
        }
    }

    pub fn skip_remote(&mut self, next: bool) {
        if let Some(s) = &self.soloist {
            let cmd = if next {
                SoloistCommand::SkipNext
            } else {
                SoloistCommand::SkipPrev
            };
            let _ = s.send(cmd);
        }
    }

    /// Release Spotify playback cleanly when local music or radio takes audio ownership.
    pub fn stop_for_local(&mut self) {
        self.cued = false;
        self.drain_stale_pcm(Duration::from_millis(250));
        if self.sync.backend_active || self.sync.phase != SpotifyPhase::Idle {
            self.sync.intent_stop_for_local(Instant::now());
            self.status.phase = SpotifyPhase::Idle;
            self.status.connect_active = false;
            if let Some(s) = &self.soloist {
                let _ = s.send(SoloistCommand::Pause);
            }
            self.emit_diag(
                Level::Info,
                "source_switch_to_local",
                "Spotify yielded audio ownership to local playback",
                json!({}),
            );
        }
    }

    pub fn browse(&mut self, list: TrackList) -> Result<(), String> {
        self.request_id = self.request_id.wrapping_add(1);
        self.list = Some(list);
        self.next_offset = Some(0);
        self.more_tracks()
    }
    pub fn prefetch_liked(&self) -> bool {
        matches!(self.list, Some(TrackList::Liked))
    }
    pub fn more_tracks(&mut self) -> Result<(), String> {
        if let (Some(list), Some(offset)) = (&self.list, self.next_offset) {
            self.api_tx
                .try_send(ApiJob::Page(list.clone(), self.request_id, offset))
                .map_err(|_| "Spotify busy, reopen list".to_string())?;
            self.next_offset = None;
        }
        Ok(())
    }
    pub fn request_saved_albums(&self) {
        let _ = self.api_tx.try_send(ApiJob::SavedAlbums);
    }

    pub fn request_playlists(&self) {
        let _ = self.api_tx.try_send(ApiJob::Playlists);
    }

    pub fn request_artists(&self) {
        let _ = self.api_tx.try_send(ApiJob::Artists);
    }

    pub fn request_search(&self, query: String) {
        let _ = self.api_tx.try_send(ApiJob::Search(query));
    }

    pub fn configure_eq(&mut self, settings: &reborn_core::Settings) {
        self.equalizer.configure(settings.active_eq());
    }
    // The integrated shim transports unity PCM. Reborn applies the gain once.
    pub fn mirror_volume(&mut self, volume: u8) {
        let now = Instant::now();
        if !self.status.backend_running || self.volume.outgoing(volume, now).is_none() {
            return;
        }
        if let Some(s) = &self.soloist {
            if s.send(SoloistCommand::SetVolume(volume)).is_ok() {
                self.volume.sent(volume, now);
            }
        }
    }
    /// Live audible position of the active Spotify stream.
    pub fn live_position_ms(&self) -> u64 {
        self.sync.position_ms(Instant::now())
    }

    /// Drain all asynchronous audio bridge, Soloist, auth portal, and Web API events.
    pub fn poll(&mut self, playback: &Playback, active_is_spotify: bool) -> Vec<ControllerEvent> {
        let mut out = Vec::new();
        let now = Instant::now();

        let active_is_spotify = active_is_spotify && !self.cued;
        if active_is_spotify && !playback.is_held() {
            self.sync.observe_sink(playback.audible_us(), now);
        }
        self.poll_audio_bridge(playback, active_is_spotify, now);
        self.poll_soloist(now, &mut out);
        if out.iter().any(|e| {
            matches!(
                e,
                ControllerEvent::RemoteTrackChanged(_) | ControllerEvent::RemoteTakeover(_)
            )
        }) {
            self.cued = false;
            self.sync
                .anchor_sink(playback.audible_us(), self.sync.position_ms(now));
        }
        self.poll_portal(&mut out);
        self.poll_api(&mut out);

        if active_is_spotify && self.sync.phase == SpotifyPhase::Playing {
            out.push(ControllerEvent::StateUpdated {
                playback: self.sync.unified_state(),
                position_ms: self.sync.position_ms(now),
            });
        }
        out
    }

    /// Feed queued music around synchronous display operations.
    pub fn feed_before_display(&mut self, playback: &Playback) {
        if !self.cued && !playback.is_held() {
            self.poll_audio_bridge(playback, true, Instant::now());
        }
    }
    fn poll_audio_bridge(&mut self, playback: &Playback, active_is_spotify: bool, now: Instant) {
        let delay_ms = playback.buffered_delay_ms();
        self.sync.set_sink_delay_ms(delay_ms);

        if active_is_spotify {
            if let Some(pending) = self.pending_pcm.take() {
                let pos = self.sync.position_ms(now);
                if !playback.push_external_pcm(
                    self.sink_generation,
                    &pending,
                    self.stream_rate,
                    pos,
                ) {
                    self.pending_pcm = Some(pending);
                    return;
                }
            }
        } else {
            self.pending_pcm = None;
        }

        if let Some(bridge) = &self.bridge {
            bridge
                .timing
                .sink_usec
                .store(delay_ms.saturating_mul(1_000), Ordering::Relaxed);
        }
        // Leave later controls in order on the bridge when the sink is full.
        for _ in 0..32 {
            let Some(ev) = self.bridge.as_ref().and_then(|b| b.events.try_recv().ok()) else {
                break;
            };
            match ev {
                BridgeEvent::Open { rate, channels } => {
                    self.equalizer.reset();
                    self.stream_rate = rate.max(44_100);
                    self.first_pcm_logged = false;
                    self.pending_pcm = None;
                    self.discard_pcm_until = None;
                    self.emit_diag(
                        Level::Info,
                        "audio_pipeline_open",
                        "Soloist opened PCM bridge stream",
                        json!({"rate": rate, "channels": channels}),
                    );
                }
                BridgeEvent::Pcm(mut pcm) => {
                    if let Some(until) = self.discard_pcm_until {
                        if now < until {
                            continue;
                        }
                        self.discard_pcm_until = None;
                    }
                    if !self.first_pcm_logged {
                        self.first_pcm_logged = true;
                        self.emit_diag(
                            Level::Info,
                            "first_pcm_arrival",
                            "First Spotify PCM block arrived",
                            json!({
                                "bytes": pcm.len(),
                                "sink_delay_ms": delay_ms,
                                "sink_gen": self.sink_generation,
                                "active": active_is_spotify,
                            }),
                        );
                    }
                    if active_is_spotify {
                        // Refresh after startup and periodically during playback.
                        // Soloist can omit position notifications on a reused stream.
                        let interval = if self.sync.phase == SpotifyPhase::Playing {
                            Duration::from_secs(4)
                        } else {
                            Duration::from_secs(1)
                        };
                        if self
                            .last_state_refresh
                            .is_none_or(|t| now.saturating_duration_since(t) >= interval)
                        {
                            self.last_state_refresh = Some(now);
                            if let Some(s) = &self.soloist {
                                let _ = s.send(SoloistCommand::GetState);
                            }
                        }
                        let pos = self.sync.position_ms(now);
                        self.equalizer.process(&mut pcm, self.stream_rate);
                        if !playback.push_external_pcm(
                            self.sink_generation,
                            &pcm,
                            self.stream_rate,
                            pos,
                        ) {
                            self.pending_pcm = Some(pcm);
                            break;
                        }
                    }
                }
                BridgeEvent::Flush => {
                    self.equalizer.reset();
                    self.pending_pcm = None;
                    self.discard_pcm_until = None;
                    if active_is_spotify {
                        playback.hold(self.sync.phase == SpotifyPhase::Paused);
                    }
                    self.emit_diag(
                        Level::Info,
                        "audio_flush",
                        "Soloist flushed audio buffer",
                        json!({}),
                    );
                }
                BridgeEvent::Cork(corked) => {
                    if active_is_spotify {
                        playback.hold(corked || self.sync.phase == SpotifyPhase::Paused);
                    }
                }
                BridgeEvent::Volume(_) | BridgeEvent::Close => {}
            }
        }
    }

    fn poll_soloist(&mut self, now: Instant, out: &mut Vec<ControllerEvent>) {
        let mut drained = Vec::new();
        if let Some(s) = &self.soloist {
            for _ in 0..32 {
                match s.events.try_recv() {
                    Ok(ev) => drained.push(ev),
                    Err(_) => break,
                }
            }
        }
        for ev in drained {
            match ev {
                SoloistEvent::Started { ws_port } => {
                    self.volume = Default::default();
                    self.status.backend_running = true;
                    self.status.last_error = None;
                    self.emit_diag(
                        Level::Info,
                        "soloist_connected",
                        "Connected to Soloist WebSocket",
                        json!({"ws_port": ws_port}),
                    );
                    out.push(ControllerEvent::StatusChanged);
                }
                SoloistEvent::AuthState { logged_in } => {
                    self.status.soloist_logged_in = logged_in;
                    out.push(ControllerEvent::StatusChanged);
                }
                SoloistEvent::PlaybackState(st) => {
                    let effect = self.sync.apply_backend_state(&st, now);
                    if matches!(effect, SyncEffect::TransferredAway) {
                        self.volume = Default::default();
                    } else if st.is_active && !matches!(effect, SyncEffect::StaleRejected(_)) {
                        if let Some(level) = self.volume.confirmed(st.volume, now) {
                            out.push(ControllerEvent::RemoteVolume(level));
                        }
                    }
                    self.status.connect_active = self.sync.backend_active;
                    self.status.phase = self.sync.phase;
                    self.status.queue_owner = self.sync.queue_owner;
                    match effect {
                        SyncEffect::StaleRejected(reason) => {
                            self.emit_diag(
                                Level::Info,
                                "stale_event_rejected",
                                "Rejected stale Soloist playback event",
                                json!({
                                    "reason": reason,
                                    "total_rejected": self.sync.stale_events_rejected
                                }),
                            );
                        }
                        SyncEffect::NativeTrackFinished => {
                            self.emit_diag(
                                Level::Info,
                                "native_track_finished",
                                "Spotify track finished in unified queue",
                                json!({}),
                            );
                            out.push(ControllerEvent::TrackFinished);
                        }
                        SyncEffect::RemoteTakeover(sp_track) => {
                            self.emit_diag(
                                Level::Info,
                                "connect_takeover",
                                "Spotify Connect initiated playback on Y2Reborn",
                                json!({"uri": sp_track.uri}),
                            );
                            out.push(ControllerEvent::RemoteTakeover(Track::from_spotify(
                                &sp_track,
                            )));
                        }
                        SyncEffect::RemoteTrackChanged(sp_track) => {
                            self.pending_pcm = None;
                            self.equalizer.reset();
                            if let Some(s) = &self.soloist {
                                let _ = s.send(SoloistCommand::GetQueue { limit: 50 });
                            }
                            self.emit_diag(
                                Level::Info,
                                "connect_track_changed",
                                "Spotify Connect changed active track",
                                json!({"uri": sp_track.uri}),
                            );
                            out.push(ControllerEvent::RemoteTrackChanged(Track::from_spotify(
                                &sp_track,
                            )));
                        }
                        SyncEffect::TransferredAway => {
                            self.emit_diag(
                                Level::Info,
                                "connect_transferred_away",
                                "Spotify playback transferred to another device",
                                json!({}),
                            );
                            out.push(ControllerEvent::TransferredAway);
                        }
                        SyncEffect::None => {
                            out.push(ControllerEvent::StateUpdated {
                                playback: self.sync.unified_state(),
                                position_ms: self.sync.position_ms(now),
                            });
                        }
                    }
                }
                SoloistEvent::QueueUpdated(tracks) => {
                    let unified: Vec<Track> = tracks.iter().map(Track::from_spotify).collect();
                    out.push(ControllerEvent::RemoteQueueUpdated(unified));
                }
                SoloistEvent::VolumeChanged(v) => {
                    if self.sync.backend_active {
                        self.volume.notified(v, now);
                    }
                }
                SoloistEvent::CommandAck(_) => {}
                SoloistEvent::BackendError(msg) => {
                    self.status.last_error = Some(msg.clone());
                    self.emit_diag(
                        Level::Warn,
                        "soloist_error",
                        "Soloist reported backend error",
                        json!({"error": msg}),
                    );
                    out.push(ControllerEvent::StatusChanged);
                }
                SoloistEvent::Disconnected(reason) => {
                    self.status.backend_running = false;
                    self.status.last_error = Some(reason.clone());
                    self.sync.on_disconnected(reason.clone(), now);
                    self.status.phase = self.sync.phase;
                    self.emit_diag(
                        Level::Warn,
                        "soloist_disconnected",
                        "Soloist backend disconnected; scheduling recovery",
                        json!({"reason": reason}),
                    );
                    out.push(ControllerEvent::StatusChanged);
                }
                SoloistEvent::Stopped => {
                    self.status.backend_running = false;
                    out.push(ControllerEvent::StatusChanged);
                }
            }
        }
    }

    fn poll_portal(&mut self, out: &mut Vec<ControllerEvent>) {
        let mut drained = Vec::new();
        let finished = self.portal.as_ref().is_some_and(AuthPortal::finished);
        if let Some(p) = &self.portal {
            while let Ok(ev) = p.events.try_recv() {
                drained.push(ev);
            }
        }
        if finished && drained.is_empty() {
            self.stop_auth_portal();
            out.push(ControllerEvent::StatusChanged);
            out.push(ControllerEvent::Notice(
                "Sign-in expired. Scan a new code.".into(),
            ));
        }
        for ev in drained {
            match ev {
                PortalEvent::AuthUpdated(new_auth) => {
                    self.stop_auth_portal();
                    self.status.last_error = None;
                    let key_changed = self.auth.soloist_api_key != new_auth.soloist_api_key;
                    self.auth = new_auth;
                    self.status.web_api_signed_in = self.auth.has_web_tokens();
                    self.status.account_name = self.auth.account_name.clone();
                    let _ = self.api_tx.try_send(ApiJob::UpdateAuth(self.auth.clone()));
                    if self.auth.has_web_tokens() {
                        let _ = self.api_tx.try_send(ApiJob::FetchProfile);
                    }
                    if key_changed && self.enabled {
                        self.stop_backend();
                        self.start_backend();
                    }
                    out.push(ControllerEvent::StatusChanged);
                    out.push(ControllerEvent::Notice("Signed in to Spotify".into()));
                }
                PortalEvent::EngineInstalled => {
                    if self.enabled && !self.auth.soloist_api_key.is_empty() {
                        self.stop_backend();
                        self.start_backend();
                    }
                    out.push(ControllerEvent::Notice("Soloist installed".into()));
                }
                PortalEvent::Failed(err) => {
                    self.status.last_error = Some(err.clone());
                    out.push(ControllerEvent::Notice(format!("Spotify sign-in: {err}")));
                }
            }
        }
    }

    fn poll_api(&mut self, out: &mut Vec<ControllerEvent>) {
        while let Ok(reply) = self.api_rx.try_recv() {
            match reply {
                ApiReply::Profile(Ok(name)) => {
                    self.auth.account_name = name.clone();
                    self.status.account_name = name;
                    self.status.web_api_signed_in = true;
                    out.push(ControllerEvent::StatusChanged);
                }
                ApiReply::Profile(Err(e)) => {
                    self.status.last_error = Some(e);
                    out.push(ControllerEvent::StatusChanged);
                }
                ApiReply::Page(id, offset, result) => {
                    if id != self.request_id {
                        continue;
                    }
                    match result {
                        Ok((tracks, more)) => {
                            let step = match self.list {
                                Some(TrackList::Artist(..) | TrackList::Related(_, true)) => 10,
                                _ => 50,
                            };
                            self.next_offset = more.then_some(offset + step);
                            out.push(ControllerEvent::TracksLoaded {
                                append: offset != 0,
                                tracks,
                                more,
                            });
                        }
                        Err(e) => {
                            self.next_offset = Some(offset);
                            out.push(ControllerEvent::PageFailed(e));
                        }
                    }
                }
                ApiReply::Albums(Ok(albums)) => out.push(ControllerEvent::AlbumsLoaded(albums)),
                ApiReply::Albums(Err(e)) => out.push(ControllerEvent::Notice(e)),
                ApiReply::Playlists(Ok(lists)) => out.push(ControllerEvent::PlaylistsLoaded(lists)),
                ApiReply::Playlists(Err(e)) => out.push(ControllerEvent::Notice(e)),
                ApiReply::Artists(Ok(artists)) => out.push(ControllerEvent::ArtistsLoaded(artists)),
                ApiReply::Artists(Err(e)) => out.push(ControllerEvent::Notice(e)),
                ApiReply::Search(Ok(res)) => out.push(ControllerEvent::SearchLoaded(res)),
                ApiReply::Search(Err(e)) => out.push(ControllerEvent::Notice(e)),
            }
        }
    }

    fn emit_diag(&self, level: Level, event: &str, msg: &str, mut fields: serde_json::Value) {
        if let Some(obj) = fields.as_object_mut() {
            obj.insert(
                "mono_ms".into(),
                json!(self.boot.elapsed().as_millis() as u64),
            );
        }
        self.log.emit(level, "spotify", event, msg, None, fields);
    }
}

fn run_api_worker(
    auth_path: PathBuf,
    auth: StoredAuth,
    rx: Receiver<ApiJob>,
    tx: SyncSender<ApiReply>,
) {
    reborn_platform::lower_thread_priority();
    let mut client = WebApiClient::new(auth_path, auth);
    while let Ok(job) = rx.recv() {
        let reply = match job {
            ApiJob::UpdateAuth(new_auth) => {
                client.update_auth(new_auth);
                continue;
            }
            ApiJob::FetchProfile => ApiReply::Profile(client.me_display_name()),
            ApiJob::Page(list, id, offset) => {
                let result = match list {
                    TrackList::Related(uri, artist) => client.track(&uri).and_then(|t| {
                        if artist && !t.artist_id.is_empty() {
                            client.artist_tracks(
                                &t.artist_id,
                                t.artist.split(", ").next().unwrap_or_default(),
                                offset,
                            )
                        } else if !artist && !t.album_id.is_empty() {
                            with_cover(
                                client.album_tracks(&t.album_id, &t.album, offset),
                                t.cover_url,
                            )
                        } else {
                            Err("Spotify details unavailable".into())
                        }
                    }),
                    TrackList::Liked => client.liked_songs(50, offset),
                    TrackList::Recent => client.recently_played(50).map(|v| (v, false)),
                    TrackList::Artist(key, name) => client.artist_tracks(&key, &name, offset),
                    TrackList::Album(key, name, cover) => {
                        with_cover(client.album_tracks(&key, &name, offset), cover)
                    }
                    TrackList::Playlist(key, cover) => {
                        with_cover(client.playlist_tracks(&key, offset), cover)
                    }
                };
                ApiReply::Page(id, offset, result)
            }
            ApiJob::SavedAlbums => ApiReply::Albums(client.saved_albums()),
            ApiJob::Playlists => ApiReply::Playlists(client.playlists(50, 0)),
            ApiJob::Artists => ApiReply::Artists(client.followed_artists()),
            ApiJob::Search(query) => ApiReply::Search(client.search(&query, 10)),
        };
        if tx.send(reply).is_err() {
            break;
        }
    }
}

fn with_cover(
    mut page: Result<(Vec<SpotifyTrack>, bool), String>,
    cover: String,
) -> Result<(Vec<SpotifyTrack>, bool), String> {
    if let Ok((tracks, _)) = &mut page {
        for track in tracks.iter_mut().filter(|t| t.cover_url.is_empty()) {
            track.cover_url.clone_from(&cover);
        }
    }
    page
}
