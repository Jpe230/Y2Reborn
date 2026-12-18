//! Event-driven Spotify playback state machine and monotonic playback clock.
use crate::spotify::protocol::SoloistPlaybackState;
use reborn_core::{PlaybackState, QueueOwner, SpotifyPhase, SpotifyTrack};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PENDING_TRACK_WINDOW: Duration = Duration::from_millis(4_000);
const PENDING_SEEK_WINDOW: Duration = Duration::from_millis(2_500);
const PENDING_PLAY_WINDOW: Duration = Duration::from_millis(1_800);
const SEEK_TOLERANCE_MS: u64 = 1_500;
const TRACK_END_MARGIN_MS: u64 = 2_000;

#[derive(Debug, Clone)]
struct PendingTrack {
    uri: String,
    issued_at: Instant,
}

#[derive(Debug, Clone)]
struct PendingSeek {
    target_ms: u64,
    issued_at: Instant,
}

#[derive(Debug, Clone)]
struct PendingPlay {
    playing: bool,
    issued_at: Instant,
}

/// Authoritative monotonic playback clock that accounts for backend position,
/// playback speed, and hardware ALSA/BlueALSA sink delay without drift.
#[derive(Debug, Clone)]
pub struct PlaybackClock {
    base_ms: u64,
    sampled_at: Instant,
    speed: f64,
    duration_ms: u64,
    sink_delay_ms: u64,
    running: bool,
}

impl PlaybackClock {
    pub fn new(now: Instant) -> Self {
        Self {
            base_ms: 0,
            sampled_at: now,
            speed: 0.0,
            duration_ms: 0,
            sink_delay_ms: 0,
            running: false,
        }
    }

    pub fn set_sink_delay_ms(&mut self, delay_ms: u64) {
        self.sink_delay_ms = delay_ms.min(2_000);
    }

    pub fn sink_delay_ms(&self) -> u64 {
        self.sink_delay_ms
    }

    /// Snap the clock to a known position (e.g. seek or new track).
    pub fn reset(&mut self, position_ms: u64, duration_ms: u64, running: bool, now: Instant) {
        self.base_ms = position_ms;
        self.sampled_at = now;
        self.duration_ms = duration_ms;
        self.speed = if running { 1.0 } else { 0.0 };
        self.running = running;
    }

    /// Freeze the clock at its current audible position (pause, buffering, stall).
    pub fn freeze(&mut self, now: Instant) {
        self.base_ms = self.position_at(now);
        self.sampled_at = now;
        self.speed = 0.0;
        self.running = false;
    }

    /// Update from Soloist's `(position_ms, timestamp_ms, speed)` sample.
    pub fn reconcile(
        &mut self,
        position: &super::protocol::SoloistPosition,
        duration_ms: u64,
        playing: bool,
        now: Instant,
        now_epoch_ms: u64,
    ) {
        let backend_pos_ms = position.position_ms;
        let timestamp_ms = position.timestamp_ms;
        let speed = position.speed;
        let clamped_speed = if playing {
            if speed <= 0.0 {
                1.0
            } else {
                speed.clamp(0.0, 4.0)
            }
        } else {
            0.0
        };
        let elapsed_since_sample = if timestamp_ms > 0 && now_epoch_ms >= timestamp_ms {
            now_epoch_ms.saturating_sub(timestamp_ms).min(30_000)
        } else {
            0
        };
        let advanced =
            backend_pos_ms.saturating_add((elapsed_since_sample as f64 * clamped_speed) as u64);
        let audible = if playing && clamped_speed > 0.0 {
            advanced.saturating_sub(self.sink_delay_ms)
        } else {
            advanced
        };
        let clamped = if duration_ms > 0 {
            audible.min(duration_ms)
        } else {
            audible
        };
        self.base_ms = clamped;
        self.sampled_at = now;
        self.speed = clamped_speed;
        self.duration_ms = duration_ms;
        self.running = playing && clamped_speed > 0.0;
    }

    /// Compute the current audible position at monotonic `now`.
    pub fn position_at(&self, now: Instant) -> u64 {
        let pos = if self.running && self.speed > 0.0 {
            let dt_ms = now.saturating_duration_since(self.sampled_at).as_millis() as f64;
            self.base_ms.saturating_add((dt_ms * self.speed) as u64)
        } else {
            self.base_ms
        };
        if self.duration_ms > 0 {
            pos.min(self.duration_ms)
        } else {
            pos
        }
    }
}

/// Side effects emitted when backend state is reconciled with user intent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncEffect {
    None,
    /// Stale or out-of-order backend event was rejected by generation/URI fence.
    StaleRejected(&'static str),
    /// Active native Spotify track reached its end; unified queue should advance.
    NativeTrackFinished,
    /// External Spotify Connect client started or transferred playback here.
    RemoteTakeover(SpotifyTrack),
    /// Remote Spotify Connect track changed while Connect owns the queue.
    RemoteTrackChanged(SpotifyTrack),
    /// Playback was transferred away to another Spotify Connect device.
    TransferredAway,
}

/// Unified event-driven Spotify playback synchronization state machine.
#[derive(Debug, Clone)]
pub struct SpotifySync {
    pub phase: SpotifyPhase,
    pub queue_owner: QueueOwner,
    pub command_gen: u64,
    pub current_track: Option<SpotifyTrack>,
    pub backend_active: bool,
    pub backend_volume: u8,
    pub stale_events_rejected: u64,
    pub last_error: Option<String>,
    clock: PlaybackClock,
    pending_track: Option<PendingTrack>,
    pending_seek: Option<PendingSeek>,
    pending_play: Option<PendingPlay>,
    was_playing_native: bool,
    sink_anchor: Option<(u64, u64)>,
    last_audible: Option<(u64, Instant)>,
}

impl SpotifySync {
    pub fn new(now: Instant) -> Self {
        Self {
            phase: SpotifyPhase::Idle,
            queue_owner: QueueOwner::Native,
            command_gen: 0,
            current_track: None,
            backend_active: false,
            backend_volume: 100,
            stale_events_rejected: 0,
            last_error: None,
            clock: PlaybackClock::new(now),
            pending_track: None,
            pending_seek: None,
            pending_play: None,
            was_playing_native: false,
            sink_anchor: None,
            last_audible: None,
        }
    }

    pub fn set_sink_delay_ms(&mut self, delay_ms: u64) {
        self.clock.set_sink_delay_ms(delay_ms);
    }

    pub fn sink_delay_ms(&self) -> u64 {
        self.clock.sink_delay_ms()
    }

    /// Map internal `SpotifyPhase` to Y2Reborn's unified `PlaybackState`.
    pub fn unified_state(&self) -> PlaybackState {
        match self.phase {
            SpotifyPhase::Idle => PlaybackState::Stopped,
            SpotifyPhase::Loading | SpotifyPhase::Buffering | SpotifyPhase::Reconnecting => {
                PlaybackState::Buffering
            }
            SpotifyPhase::Playing | SpotifyPhase::Seeking => {
                if self.pending_play.as_ref().is_some_and(|p| !p.playing) {
                    PlaybackState::Paused
                } else {
                    PlaybackState::Playing
                }
            }
            SpotifyPhase::Paused => PlaybackState::Paused,
            SpotifyPhase::Error => PlaybackState::Error,
        }
    }

    /// Audible playback position at `now`, protected against backward seek jumps.
    pub fn position_ms(&self, now: Instant) -> u64 {
        if let Some(seek) = &self.pending_seek {
            if now.saturating_duration_since(seek.issued_at) < PENDING_SEEK_WINDOW {
                return seek.target_ms;
            }
        }
        self.clock.position_at(now)
    }

    /// Anchor this output stream to the song timeline. Only music actually
    /// written past the device delay can advance the fallback clock.
    pub fn anchor_sink(&mut self, heard_us: u64, position_ms: u64) {
        self.sink_anchor = Some((heard_us, position_ms));
        self.last_audible = None;
    }
    pub fn observe_sink(&mut self, heard_us: u64, now: Instant) {
        let Some((start, base)) = self.sink_anchor else {
            return;
        };
        if heard_us <= start || self.last_audible.is_some_and(|(prev, _)| prev == heard_us) {
            return;
        }
        if matches!(
            self.phase,
            SpotifyPhase::Idle | SpotifyPhase::Paused | SpotifyPhase::Reconnecting
        ) {
            return;
        }
        self.last_audible = Some((heard_us, now));
        let pos = base + (heard_us - start) / 1000;
        if self.pending_seek.is_some() && heard_us - start < 300_000 {
            return;
        }
        self.pending_seek = None;
        let duration = self.current_track.as_ref().map_or(0, |t| t.duration_ms);
        self.clock.reset(pos, duration, false, now);
        self.phase = SpotifyPhase::Playing;
        self.was_playing_native = self.queue_owner == QueueOwner::Native;
    }

    /// User selected or skipped to a specific Spotify track in Y2Reborn's native queue.
    pub fn intent_play_track(&mut self, track: SpotifyTrack, now: Instant) -> u64 {
        self.command_gen = self.command_gen.wrapping_add(1);
        self.queue_owner = QueueOwner::Native;
        self.phase = SpotifyPhase::Loading;
        self.last_error = None;
        self.anchor_sink(0, 0);
        self.clock.reset(0, track.duration_ms, false, now);
        self.pending_track = Some(PendingTrack {
            uri: track.uri.clone(),
            issued_at: now,
        });
        self.pending_seek = None;
        self.pending_play = Some(PendingPlay {
            playing: true,
            issued_at: now,
        });
        self.current_track = Some(track);
        self.was_playing_native = false;
        self.command_gen
    }

    /// User toggled play/pause on the device; updates UI immediately without blocking.
    pub fn intent_set_playing(&mut self, playing: bool, now: Instant) -> u64 {
        self.command_gen = self.command_gen.wrapping_add(1);
        self.pending_play = Some(PendingPlay {
            playing,
            issued_at: now,
        });
        if playing {
            let pos = self.position_ms(now);
            let dur = self.current_track.as_ref().map_or(0, |t| t.duration_ms);
            self.phase = SpotifyPhase::Playing;
            self.clock.reset(pos, dur, true, now);
        } else {
            self.was_playing_native = false;
            self.phase = SpotifyPhase::Paused;
            self.clock.freeze(now);
        }
        self.command_gen
    }

    /// User initiated a seek to `target_ms`.
    pub fn intent_seek(&mut self, target_ms: u64, now: Instant) -> u64 {
        self.command_gen = self.command_gen.wrapping_add(1);
        let dur = self.current_track.as_ref().map_or(0, |t| t.duration_ms);
        let clamped = if dur > 0 {
            target_ms.min(dur)
        } else {
            target_ms
        };
        let was_playing = matches!(self.phase, SpotifyPhase::Playing | SpotifyPhase::Seeking);
        self.pending_seek = Some(PendingSeek {
            target_ms: clamped,
            issued_at: now,
        });
        self.phase = if was_playing {
            SpotifyPhase::Seeking
        } else {
            SpotifyPhase::Paused
        };
        self.clock.reset(clamped, dur, was_playing, now);
        self.command_gen
    }

    /// Local music took audio ownership; deactivate Spotify state cleanly.
    pub fn intent_stop_for_local(&mut self, now: Instant) {
        self.command_gen = self.command_gen.wrapping_add(1);
        self.phase = SpotifyPhase::Idle;
        self.queue_owner = QueueOwner::Native;
        self.backend_active = false;
        self.pending_track = None;
        self.pending_seek = None;
        self.pending_play = None;
        self.was_playing_native = false;
        self.clock.freeze(now);
    }

    /// Mark connection loss / backend restart without corrupting active metadata.
    pub fn on_disconnected(&mut self, reason: String, now: Instant) {
        self.clock.freeze(now);
        self.last_error = Some(reason);
        if self.backend_active || self.pending_track.is_some() {
            self.phase = SpotifyPhase::Reconnecting;
        }
    }

    /// Reconcile an authoritative `playback_state` snapshot from Soloist.
    pub fn apply_backend_state(
        &mut self,
        state: &SoloistPlaybackState,
        now: Instant,
    ) -> SyncEffect {
        let epoch_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        self.apply_backend_state_at(state, now, epoch_ms)
    }

    /// Deterministic version of `apply_backend_state` for unit tests.
    pub fn apply_backend_state_at(
        &mut self,
        state: &SoloistPlaybackState,
        now: Instant,
        now_epoch_ms: u64,
    ) -> SyncEffect {
        self.backend_volume = state.volume;
        let incoming_track = state
            .item
            .as_ref()
            .filter(|e| !e.uri.is_empty())
            .map(|e| e.to_spotify_track());
        let incoming_uri = incoming_track.as_ref().map(|t| t.uri.as_str());

        // 1. Reject stale intermediate track metadata while a newer track load is pending.
        if let Some(pending) = &self.pending_track {
            let age = now.saturating_duration_since(pending.issued_at);
            let fresh = age < PENDING_TRACK_WINDOW;
            let same_title = incoming_track.as_ref().is_some_and(|inc| {
                self.current_track
                    .as_ref()
                    .is_some_and(|cur| !cur.title.is_empty() && cur.title == inc.title)
            });
            if same_title && state.is_active && state.status == "playing" {
                // Adopt the market-specific URI without handing the native queue to Connect.
                if let (Some(cur), Some(uri)) = (&mut self.current_track, incoming_uri) {
                    cur.uri = uri.to_owned();
                }
            }
            let relinked_playing = state.is_active
                && state.status == "playing"
                && (same_title || age >= Duration::from_millis(1_500));
            if fresh && !relinked_playing {
                if incoming_uri != Some(pending.uri.as_str()) {
                    self.stale_events_rejected = self.stale_events_rejected.saturating_add(1);
                    return SyncEffect::StaleRejected("obsolete_track_during_skip");
                }
                self.pending_track = None;
            } else {
                self.pending_track = None;
            }
        }

        // 2. Detect transfer away from Y2Reborn.
        if self.backend_active && !state.is_active {
            self.backend_active = false;
            self.phase = SpotifyPhase::Idle;
            self.pending_seek = None;
            self.pending_play = None;
            self.clock.freeze(now);
            self.was_playing_native = false;
            return SyncEffect::TransferredAway;
        }

        let prev_active = self.backend_active;
        self.backend_active = state.is_active;

        // 3. Detect natural end-of-track in Native queue mode.
        let status = state.status.as_str();
        if self.queue_owner == QueueOwner::Native && self.was_playing_native {
            let current_dur = self.current_track.as_ref().map_or(0, |t| t.duration_ms);
            let near_end = current_dur > 0
                && self
                    .clock
                    .position_at(now)
                    .saturating_add(TRACK_END_MARGIN_MS)
                    >= current_dur;
            let ended_idle = matches!(status, "idle" | "stopped")
                || (status == "paused"
                    && near_end
                    && (state.position.position_ms == 0
                        || state.position.position_ms >= current_dur));
            let drifted_to_other_track = incoming_uri.is_some()
                && self.current_track.as_ref().map(|t| t.uri.as_str()) != incoming_uri;
            if ended_idle || (drifted_to_other_track && near_end) {
                self.was_playing_native = false;
                self.phase = SpotifyPhase::Idle;
                self.clock.freeze(now);
                return SyncEffect::NativeTrackFinished;
            }
        }

        // 4. Detect external Spotify Connect takeover or remote track change.
        let mut effect = SyncEffect::None;
        if state.is_active {
            if let Some(track) = incoming_track {
                let current_uri = self.current_track.as_ref().map(|t| t.uri.as_str());
                let is_different = current_uri != Some(track.uri.as_str());
                if is_different {
                    // A phone can start another track while this device stays active.
                    // A seek or pause for the old track must not suppress that change.
                    self.pending_seek = None;
                    self.pending_play = None;
                    self.was_playing_native = false;
                    self.sink_anchor = None;
                    self.last_audible = None;
                    self.queue_owner = QueueOwner::RemoteConnect;
                    self.current_track = Some(track.clone());
                    effect = if prev_active {
                        SyncEffect::RemoteTrackChanged(track)
                    } else {
                        SyncEffect::RemoteTakeover(track)
                    };
                } else if let Some(cur) = &mut self.current_track {
                    // Refresh duration/artwork/title if richer decorations arrived.
                    if cur.duration_ms == 0 && track.duration_ms > 0 {
                        cur.duration_ms = track.duration_ms;
                    }
                    if cur.cover_url.is_empty() && !track.cover_url.is_empty() {
                        cur.cover_url = track.cover_url;
                    }
                }
            }
        }

        // Soloist can publish zero for the entire stream, including during
        // headset pause/resume. Keep the audible sample across a transport gap.
        // Track changes and explicit seeks have their own new clock origin.
        let keep_position = state.is_active
            && effect == SyncEffect::None
            && matches!(status, "paused" | "buffering" | "playing")
            && self.pending_seek.is_none()
            && state.position.position_ms == 0
            && self.clock.position_at(now) > 0;
        // 5. Reconcile play/pause/buffering status with optimistic user intent.
        let backend_playing = state.is_active && status == "playing";
        if let Some(pending) = &self.pending_play {
            let fresh = now.saturating_duration_since(pending.issued_at) < PENDING_PLAY_WINDOW;
            if fresh && !pending.playing && status == "buffering" {
                return SyncEffect::StaleRejected("buffering_after_pause");
            }
            if fresh && pending.playing != backend_playing && status != "buffering" {
                self.stale_events_rejected = self.stale_events_rejected.saturating_add(1);
                return SyncEffect::StaleRejected("stale_play_state");
            }
            if pending.playing == backend_playing || !fresh {
                self.pending_play = None;
            }
        }

        // 6. Reconcile seek target so timeline never jumps backward to pre-seek position.
        if let Some(seek) = &self.pending_seek {
            let fresh = now.saturating_duration_since(seek.issued_at) < PENDING_SEEK_WINDOW;
            let diff = state.position.position_ms.abs_diff(seek.target_ms);
            if fresh && diff > SEEK_TOLERANCE_MS {
                self.stale_events_rejected = self.stale_events_rejected.saturating_add(1);
                return SyncEffect::StaleRejected("pre_seek_position");
            }
            self.pending_seek = None;
        }

        if state.is_active
            && matches!(status, "playing" | "buffering")
            && self.phase == SpotifyPhase::Playing
        {
            if let Some((heard, at)) = self.last_audible {
                if now.saturating_duration_since(at) < Duration::from_millis(800) {
                    let pos = state.position.position_ms;
                    if status == "playing"
                        && pos > 0
                        && self.clock.position_at(now).abs_diff(pos) > 250
                    {
                        // Both samples represent playback position. The hardware
                        // delay was already removed from the output frame count.
                        self.sink_anchor = Some((heard, pos));
                        self.clock.reset(pos, self.clock.duration_ms, false, now);
                    }
                    return effect;
                }
            }
        }
        self.phase = match status {
            "playing" if state.is_active => SpotifyPhase::Playing,
            "buffering" => SpotifyPhase::Buffering,
            "paused" => SpotifyPhase::Paused,
            _ => SpotifyPhase::Idle,
        };
        if self.queue_owner == QueueOwner::Native && self.phase == SpotifyPhase::Playing {
            self.was_playing_native = true;
        }

        if keep_position {
            self.clock.freeze(now);
            return effect;
        }
        let duration_ms = self.current_track.as_ref().map_or(0, |t| t.duration_ms);
        self.clock.reconcile(
            &state.position,
            duration_ms,
            self.phase == SpotifyPhase::Playing,
            now,
            now_epoch_ms,
        );
        effect
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spotify::protocol::{
        SoloistDecorations, SoloistEntity, SoloistIdentity, SoloistPlaybackDeco, SoloistPosition,
    };

    fn make_track(uri: &str, title: &str, dur_ms: u64) -> SpotifyTrack {
        SpotifyTrack {
            uri: uri.into(),
            title: title.into(),
            duration_ms: dur_ms,
            ..Default::default()
        }
    }

    fn make_state(
        uri: &str,
        title: &str,
        status: &str,
        pos_ms: u64,
        ts_ms: u64,
        speed: f64,
        dur_ms: u64,
    ) -> SoloistPlaybackState {
        SoloistPlaybackState {
            is_active: true,
            status: status.into(),
            volume: 80,
            position: SoloistPosition {
                position_ms: pos_ms,
                timestamp_ms: ts_ms,
                speed,
            },
            item: Some(SoloistEntity {
                uri: uri.into(),
                entity_type: "track".into(),
                decorations: Some(SoloistDecorations {
                    identity: Some(SoloistIdentity { name: title.into() }),
                    playback: Some(SoloistPlaybackDeco {
                        duration_ms: dur_ms,
                        content_ratings: vec![],
                    }),
                    ..Default::default()
                }),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn paused_at_duration_advances_unless_listener_paused() {
        for manual in [false, true] {
            let now = Instant::now();
            let mut sync = SpotifySync::new(now);
            let uri = "spotify:track:a";
            sync.intent_play_track(make_track(uri, "A", 180_000), now);
            let playing = make_state(uri, "A", "playing", 179_900, 1000, 1.0, 180_000);
            sync.apply_backend_state_at(&playing, now, 1000);
            if manual {
                sync.intent_set_playing(false, now);
            }
            let paused = make_state(uri, "A", "paused", 180_000, 1100, 0.0, 180_000);
            let effect =
                sync.apply_backend_state_at(&paused, now + Duration::from_millis(100), 1100);
            assert_eq!(effect == SyncEffect::NativeTrackFinished, !manual);
        }
    }

    #[test]
    fn rapid_next_three_times_rejects_obsolete_intermediate_tracks() {
        let t0 = Instant::now();
        let mut sync = SpotifySync::new(t0);
        sync.intent_play_track(make_track("spotify:track:1", "One", 180_000), t0);
        sync.intent_play_track(
            make_track("spotify:track:2", "Two", 180_000),
            t0 + Duration::from_millis(80),
        );
        sync.intent_play_track(
            make_track("spotify:track:3", "Three", 200_000),
            t0 + Duration::from_millis(160),
        );

        let stale1 = make_state("spotify:track:1", "One", "playing", 500, 1000, 1.0, 180_000);
        let eff1 = sync.apply_backend_state_at(&stale1, t0 + Duration::from_millis(200), 1000);
        assert_eq!(
            eff1,
            SyncEffect::StaleRejected("obsolete_track_during_skip")
        );
        assert_eq!(
            sync.current_track.as_ref().map(|t| t.title.as_str()),
            Some("Three")
        );

        let final_st = make_state(
            "spotify:track:3",
            "Three",
            "playing",
            100,
            1200,
            1.0,
            200_000,
        );
        let eff2 = sync.apply_backend_state_at(&final_st, t0 + Duration::from_millis(400), 1200);
        assert_eq!(eff2, SyncEffect::None);
        assert_eq!(sync.phase, SpotifyPhase::Playing);
        assert_eq!(sync.stale_events_rejected, 1);
    }

    #[test]
    fn seek_never_jumps_backward_on_stale_pre_seek_position() {
        let t0 = Instant::now();
        let mut sync = SpotifySync::new(t0);
        sync.intent_play_track(make_track("spotify:track:a", "Song", 200_000), t0);
        let playing = make_state(
            "spotify:track:a",
            "Song",
            "playing",
            10_000,
            1000,
            1.0,
            200_000,
        );
        sync.apply_backend_state_at(&playing, t0 + Duration::from_millis(100), 1000);

        sync.intent_seek(90_000, t0 + Duration::from_millis(200));
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(250)), 90_000);

        // Backend sends an obsolete pre-seek position (10_500ms)
        let pre_seek = make_state(
            "spotify:track:a",
            "Song",
            "playing",
            10_500,
            1250,
            1.0,
            200_000,
        );
        let eff = sync.apply_backend_state_at(&pre_seek, t0 + Duration::from_millis(300), 1250);
        assert_eq!(eff, SyncEffect::StaleRejected("pre_seek_position"));
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(350)), 90_000);

        // Backend confirms post-seek position
        let post_seek = make_state(
            "spotify:track:a",
            "Song",
            "playing",
            90_200,
            1400,
            1.0,
            200_000,
        );
        let eff2 = sync.apply_backend_state_at(&post_seek, t0 + Duration::from_millis(400), 1400);
        assert_eq!(eff2, SyncEffect::None);
        assert_eq!(sync.phase, SpotifyPhase::Playing);
        assert!(sync.position_ms(t0 + Duration::from_millis(400)) >= 90_000);
    }

    #[test]
    fn clock_subtracts_sink_delay_and_freezes_on_pause_or_buffering() {
        let t0 = Instant::now();
        let mut sync = SpotifySync::new(t0);
        sync.set_sink_delay_ms(120);
        sync.intent_play_track(make_track("spotify:track:a", "Song", 200_000), t0);

        let st = make_state(
            "spotify:track:a",
            "Song",
            "playing",
            5_000,
            10_000,
            1.0,
            200_000,
        );
        sync.apply_backend_state_at(&st, t0 + Duration::from_millis(100), 10_000);
        // 5000 - 120 = 4880ms at sample instant; +500ms later = 5380ms
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(100)), 4_880);
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(600)), 5_380);

        // Buffering stalls the clock
        let buf = make_state(
            "spotify:track:a",
            "Song",
            "buffering",
            5_500,
            10_600,
            0.0,
            200_000,
        );
        sync.apply_backend_state_at(&buf, t0 + Duration::from_millis(700), 10_600);
        assert_eq!(sync.phase, SpotifyPhase::Buffering);
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(700)), 5_500);
        assert_eq!(sync.position_ms(t0 + Duration::from_millis(2_700)), 5_500);
    }

    #[test]
    fn audible_frames_override_zero_buffering_and_stop_on_pause() {
        let now = Instant::now();
        let mut sync = SpotifySync::new(now);
        let uri = "spotify:track:a";
        sync.intent_play_track(make_track(uri, "A", 100_000), now);
        let zero = make_state(uri, "A", "buffering", 0, 1000, 0., 100_000);
        sync.apply_backend_state_at(&zero, now, 1000);
        sync.observe_sink(2_420_000, now);
        sync.apply_backend_state_at(&zero, now, 1000);
        assert_eq!(sync.position_ms(now), 2420);
        assert_eq!(sync.unified_state(), PlaybackState::Playing);
        sync.intent_set_playing(false, now);
        sync.observe_sink(3_000_000, now);
        assert_eq!(sync.position_ms(now), 2420);
        sync.intent_set_playing(true, now);
        sync.intent_seek(35_000, now);
        sync.anchor_sink(3_000_000, 35_000);
        sync.observe_sink(3_700_000, now);
        assert_eq!(sync.position_ms(now), 35700);
    }

    #[test]
    fn align_with_connect_without_subtracting_output_latency_twice() {
        let now = Instant::now();
        let uri = "spotify:track:a";
        let mut sync = SpotifySync::new(now);
        sync.intent_play_track(make_track(uri, "Song", 180_000), now);
        sync.set_sink_delay_ms(400);
        sync.observe_sink(19_000_000, now);
        let backend = make_state(uri, "Song", "playing", 18_000, 1000, 1., 180_000);
        sync.apply_backend_state_at(&backend, now, 1000);
        assert_eq!(sync.position_ms(now), 18_000);
        sync.observe_sink(19_500_000, now);
        assert_eq!(sync.position_ms(now), 18_500);
    }

    #[test]
    fn headset_pause_reopen_and_zero_snapshots_keep_audible_position() {
        let now = Instant::now();
        let uri = "spotify:track:a";
        let mut sync = SpotifySync::new(now);
        sync.intent_play_track(make_track(uri, "Song", 180_000), now);
        let snapshot = |status| make_state(uri, "Song", status, 0, 1000, 0., 180_000);
        sync.apply_backend_state_at(&snapshot("buffering"), now, 1000);
        sync.observe_sink(79_000_000, now);
        let later = now + Duration::from_secs(5);
        for status in ["paused", "buffering", "playing"] {
            sync.apply_backend_state_at(&snapshot(status), later, 6000);
            assert_eq!(sync.position_ms(later), 79_000);
        }
        sync.anchor_sink(0, sync.position_ms(later));
        sync.observe_sink(1_500_000, later);
        assert_eq!(sync.position_ms(later), 80_500);
        sync.intent_seek(0, later);
        sync.anchor_sink(1_500_000, 0);
        sync.apply_backend_state_at(&snapshot("paused"), later, 6000);
        assert_eq!(sync.position_ms(later), 0);
    }

    #[test]
    fn unplug_pause_freezes_clock_through_buffering_and_zero_ack() {
        let now = Instant::now();
        let mut sync = SpotifySync::new(now);
        let uri = "spotify:track:a";
        sync.intent_play_track(make_track(uri, "Song", 180_000), now);
        let playing = make_state(uri, "Song", "playing", 52_000, 1000, 1., 180_000);
        sync.apply_backend_state_at(&playing, now, 1000);
        sync.intent_set_playing(false, now);
        for status in ["buffering", "paused"] {
            let st = make_state(uri, "Song", status, 0, 1000, 0., 180_000);
            sync.apply_backend_state_at(&st, now, 1000);
            assert_eq!(sync.unified_state(), PlaybackState::Paused);
            assert_eq!(sync.position_ms(now), 52_000);
        }
        sync.intent_set_playing(true, now);
        assert_eq!(sync.position_ms(now + Duration::from_secs(1)), 53_000);
    }

    #[test]
    fn phone_replaces_a_native_track_during_seek() {
        let now = Instant::now();
        let mut sync = SpotifySync::new(now);
        sync.intent_play_track(make_track("spotify:track:a", "A", 180_000), now);
        let a = make_state("spotify:track:a", "A", "playing", 10000, 1000, 1., 180_000);
        sync.apply_backend_state_at(&a, now, 1000);
        sync.intent_seek(60000, now);
        let b = make_state("spotify:track:b", "B", "playing", 500, 1100, 1., 210_000);
        let later = now + Duration::from_millis(100);
        let event = sync.apply_backend_state_at(&b, later, 1100);
        assert!(matches!(event,SyncEffect::RemoteTrackChanged(t) if t.title=="B"));
        assert_eq!(sync.queue_owner, QueueOwner::RemoteConnect);
        assert_eq!(sync.position_ms(later), 500);
        assert_eq!(
            sync.apply_backend_state_at(&b, later, 1100),
            SyncEffect::None
        );
    }

    #[test]
    fn detects_spotify_connect_remote_takeover_and_transfer_away() {
        let t0 = Instant::now();
        let mut sync = SpotifySync::new(t0);
        let remote = make_state(
            "spotify:track:ext",
            "Remote Song",
            "playing",
            3_000,
            1000,
            1.0,
            180_000,
        );
        let eff = sync.apply_backend_state_at(&remote, t0, 1000);
        assert!(matches!(eff, SyncEffect::RemoteTakeover(_)));
        assert_eq!(sync.queue_owner, QueueOwner::RemoteConnect);

        let mut away = remote;
        away.is_active = false;
        let eff2 = sync.apply_backend_state_at(&away, t0 + Duration::from_secs(5), 6000);
        assert_eq!(eff2, SyncEffect::TransferredAway);
        assert_eq!(sync.phase, SpotifyPhase::Idle);
    }
}
