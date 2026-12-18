//! Runtime integration for unified Spotify playback, mixed queues, Connect, and browsing.
use crate::spotify::{ControllerEvent, TrackList};
use crate::*;
use reborn_core::{QueueOwner, SpotifyRequest};

impl Runtime {
    /// Handle a `SpotifyRequest` emitted by Settings or native Spotify browse screens.
    pub(crate) fn on_spotify(&mut self, req: SpotifyRequest) -> Result<(), String> {
        self.ui.spotify_shuffle_pending = false;
        if matches!(
            &req,
            SpotifyRequest::Related { .. }
                | SpotifyRequest::LikedSongs
                | SpotifyRequest::RecentlyPlayed
                | SpotifyRequest::AlbumTracks { .. }
                | SpotifyRequest::ArtistDetail { .. }
                | SpotifyRequest::PlaylistTracks { .. }
        ) {
            self.ui.spotify_page_failed = false;
        }
        match req {
            SpotifyRequest::RetryPage => {
                self.spotify.more_tracks()?;
                self.ui.spotify_page_failed = false;
                self.ui.spotify_loading = true;
                self.dirty.mark_render();
            }
            SpotifyRequest::ToggleEnabled => {
                let next = !self.model.settings.spotify_enabled;
                self.model.settings.spotify_enabled = next;
                self.spotify.set_enabled(next);
                if !next && self.model.current().is_some_and(Track::is_spotify) {
                    self.pause();
                    self.model.playback = PlaybackState::Stopped;
                }
                self.sync_spotify_ui_status();
                self.checkpoint();
                self.dirty.mark_render();
            }
            SpotifyRequest::StartAuthPortal => {
                let ip = self.wifi_state.ip.clone();
                self.spotify.start_auth_portal(&ip)?;
                self.model.navigation.focus = 0;
                self.model.navigation.scroll = 0;
                self.sync_spotify_ui_status();

                self.dirty.mark_render();
            }
            SpotifyRequest::StopAuthPortal => {
                self.spotify.stop_auth_portal();
                self.sync_spotify_ui_status();
                self.dirty.mark_render();
            }
            SpotifyRequest::Logout => {
                self.spotify.logout();
                self.model.settings.spotify_album_focus.clear();
                self.ui.spotify_albums.clear();
                self.sync_spotify_ui_status();
                self.ui.flash("Signed out of Spotify");
                self.dirty.mark_render();
            }
            SpotifyRequest::RefreshStatus => {
                self.sync_spotify_ui_status();
                self.dirty.mark_render();
            }
            SpotifyRequest::Related { uri, artist } => {
                self.spotify.browse(TrackList::Related(uri, artist))?;
            }
            SpotifyRequest::LikedSongs => {
                self.spotify.browse(TrackList::Liked)?;
            }
            SpotifyRequest::SavedAlbums => {
                self.spotify.request_saved_albums();
            }
            SpotifyRequest::Playlists => {
                self.spotify.request_playlists();
            }
            SpotifyRequest::Artists => {
                self.spotify.request_artists();
            }
            SpotifyRequest::RecentlyPlayed => {
                self.spotify.browse(TrackList::Recent)?;
            }
            SpotifyRequest::Search(query) => {
                self.spotify.request_search(query);
            }
            SpotifyRequest::AlbumTracks { id, name } => {
                let cover = self
                    .ui
                    .spotify_albums
                    .iter()
                    .chain(&self.ui.spotify_search.albums)
                    .find(|v| v.id == id)
                    .map(|v| v.cover_url.clone())
                    .unwrap_or_default();
                self.spotify.browse(TrackList::Album(id, name, cover))?;
            }
            SpotifyRequest::ArtistDetail { id, name } => {
                self.spotify.browse(TrackList::Artist(id, name))?;
            }
            SpotifyRequest::PlaylistTracks { id, name: _ } => {
                let cover = self
                    .ui
                    .spotify_playlists
                    .iter()
                    .chain(&self.ui.spotify_search.playlists)
                    .find(|v| v.id == id)
                    .map(|v| v.cover_url.clone())
                    .unwrap_or_default();
                self.spotify.browse(TrackList::Playlist(id, cover))?;
            }
            SpotifyRequest::PlayTracks {
                tracks,
                selected,
                shuffle,
                source,
            } => {
                if shuffle && self.ui.spotify_more {
                    if self.ui.spotify_page_failed {
                        return Err("Retry loading songs first".into());
                    }
                    self.ui.spotify_page_failed = false;
                    self.ui.spotify_shuffle_pending = true;
                    self.dirty.mark_render();
                    return Ok(());
                }
                if tracks.is_empty() {
                    return Err("no Spotify tracks to play".into());
                }
                let unified: Vec<Track> = tracks.iter().map(Track::from_spotify).collect();
                let start = selected.min(unified.len().saturating_sub(1));
                self.model.replace_queue(unified, start)?;
                self.model.set_source(source, None);
                if shuffle {
                    self.model.shuffle_new_queue(shuffle_seed());
                    self.model.settings.set_shuffle_mode(ShuffleMode::Songs);
                } else {
                    match self.model.settings.shuffle_mode() {
                        ShuffleMode::Songs => {
                            self.model.shuffle_source(shuffle_seed());
                        }
                        ShuffleMode::Albums => {
                            self.model.shuffle_source_albums(shuffle_seed());
                        }
                        ShuffleMode::Off => {}
                    }
                }
                self.model.position_ms = 0;
                Ui::go(&mut self.model, Screen::NowPlaying, "");
                self.load()?;
                self.checkpoint();
            }
            SpotifyRequest::QueueTracks { tracks, next } => {
                if tracks.is_empty() {
                    return Ok(());
                }
                let unified: Vec<Track> = tracks.iter().map(Track::from_spotify).collect();
                let count = unified.len();
                let started = if next {
                    self.model.queue_next(unified)?
                } else {
                    self.model.queue_last(unified)?
                };
                if started {
                    self.load()?;
                } else {
                    self.upcoming_changed();
                }
                let label = if next {
                    "Playing next"
                } else {
                    "Added to queue"
                };
                self.ui.flash(format!("{label} ({count})"));
                self.checkpoint();
            }
        }
        Ok(())
    }

    /// Open the shared `SinkWorker` for a Spotify track and dispatch playback to Soloist.
    pub(crate) fn open_spotify_sink(&mut self) -> Result<(), String> {
        self.prepare_spotify_sink(false)
    }
    fn prepare_spotify_sink(&mut self, reuse: bool) -> Result<(), String> {
        let output = self.model.output.clone();
        let speaker = self.speaker_route();
        self.model.speaker_active = speaker;
        let bluetooth_pcm = match &output {
            AudioOutput::Bluetooth(address) => Some(self.bt_state.playback_pcm(address)?),
            AudioOutput::Wired => None,
        };
        let generation = self.model.generation.wrapping_add(1);
        let correlation = self.log.correlation();
        let volume = self.sink_volume();
        let log = self.log.clone();
        run_sink_reconfiguration(
            &mut self.playback,
            generation,
            |kept| {
                let fits = match &bluetooth_pcm {
                    Some(pcm) => keeps_bluetooth_sink(kept, &output, pcm),
                    None => keeps_wired_sink(kept, &output) && kept.speaker == speaker,
                };
                (reuse && fits).then(|| kept.clone())
            },
            || {
                let mut spec = match bluetooth_pcm.as_ref() {
                    Some(pcm) => {
                        reborn_audio::AlsaSink::plan_bluetooth(&output, pcm, log, correlation)?.0
                    }
                    None => reborn_audio::AlsaSink::plan(&output, log, correlation)?.0,
                };
                spec.speaker = speaker;
                Ok(spec)
            },
            |playback, spec| playback.open_external_sink(spec, generation, volume, correlation),
        )?;
        self.spotify.configure_eq(&self.model.settings);
        self.spotify.set_sink_generation(generation);
        self.model.generation = generation;
        self.active_transport_generation =
            bluetooth_pcm.as_ref().map(|pcm| pcm.transport_generation);
        Ok(())
    }

    pub(crate) fn load_spotify_track(&mut self, track: Track) -> Result<(), String> {
        self.seek_until = None;
        self.prepare_spotify_sink(true)?;
        self.spotify.play_track(&track, self.model.generation)?;
        self.model.playback = PlaybackState::Buffering;
        self.model.position_ms = 0;
        self.model.reopening = false;
        self.fetch_spotify_cover(&track);
        self.sync_spotify_ui_status();
        self.dirty.mark_both();
        Ok(())
    }

    /// Poll Spotify audio bridge, Soloist events, auth portal, and Web API replies.
    pub(crate) fn poll_spotify(&mut self) {
        if !self.spotify.is_enabled() && !self.model.settings.spotify_enabled {
            return;
        }
        if self.model.screen != Screen::SpotifySettings && self.spotify.status.setup_url.is_some() {
            self.spotify.stop_auth_portal();
            self.sync_spotify_ui_status();
        }
        if self.model.screen == Screen::SpotifyAlbums {
            if let Some(album) = self.ui.spotify_albums.get(self.model.navigation.focus) {
                if !album.id.is_empty() && self.model.settings.spotify_album_focus != album.id {
                    self.model
                        .settings
                        .spotify_album_focus
                        .clone_from(&album.id);
                    self.dirty.mark_both();
                }
            }
        }
        let active_is_spotify = self.model.current().is_some_and(Track::is_spotify);
        if self.model.screen != Screen::SpotifyTracks {
            self.ui.spotify_shuffle_pending = false;
        }
        if self.model.screen == Screen::SpotifyTracks
            && !self.ui.spotify_page_failed
            && self.ui.spotify_more
            && !self.ui.spotify_loading
            && (self.ui.spotify_shuffle_pending
                || self.spotify.prefetch_liked()
                || self.model.navigation.focus + 10 >= self.ui.spotify_tracks.len())
        {
            self.ui.spotify_loading = true;
            self.dirty.mark_render();
            if let Err(e) = self.spotify.more_tracks() {
                self.ui.spotify_page_failed = true;
                self.ui.spotify_loading = false;
                self.ui.spotify_shuffle_pending = false;
                self.ui.flash(e);
            }
        }
        if active_is_spotify
            && matches!(
                self.model.playback,
                PlaybackState::Playing | PlaybackState::Buffering | PlaybackState::Paused
            )
        {
            self.spotify.mirror_volume(self.model.settings.volume);
        }
        let events = self.spotify.poll(&self.playback, active_is_spotify);
        if active_is_spotify && self.jack_resume.is_some() && self.headphones == Some(false) {
            // A late uncork must not release the sink between unplug and replug.
            self.playback.hold(true);
        }
        for ev in events {
            match ev {
                ControllerEvent::RemoteVolume(v) => {
                    if active_is_spotify && self.model.playback != PlaybackState::Stopped {
                        let delta = v as i8 - self.model.settings.volume as i8;
                        if delta != 0 {
                            let _ = self.on_adjust_volume(delta);
                        }
                    }
                }
                ControllerEvent::StateUpdated {
                    playback,
                    position_ms,
                } => {
                    if !active_is_spotify || self.spotify.cued {
                        continue;
                    }
                    // Stale playing/buffering events must not release an unplugged pause.
                    if self.jack_resume.is_some()
                        && self.headphones == Some(false)
                        && self.model.playback == PlaybackState::Paused
                    {
                        self.playback.hold(true);
                        continue;
                    }
                    let sec_changed = position_ms / 1000 != self.model.position_ms / 1000;
                    let state_changed = self.model.playback != playback;
                    if state_changed
                        && playback == PlaybackState::Playing
                        && self.seek_until.is_none()
                    {
                        self.playback.hold(false);
                    }
                    if state_changed && playback == PlaybackState::Paused {
                        self.playback.hold(true);
                    }
                    self.model.playback = playback;
                    if self.seek_until.is_none() {
                        self.model.position_ms = position_ms;
                    }
                    if state_changed
                        || (sec_changed
                            && self.model.screen == Screen::NowPlaying
                            && !self.model.screen_off)
                    {
                        self.dirty.mark_render();
                    }
                }
                ControllerEvent::TrackFinished => {
                    if active_is_spotify && self.spotify.sync.queue_owner == QueueOwner::Native {
                        if let Err(e) = self.finish_track() {
                            self.fail("spotify", e);
                        }
                    }
                }
                ControllerEvent::RemoteTakeover(track) => {
                    self.handle_spotify_remote_takeover(track);
                }
                ControllerEvent::RemoteTrackChanged(track) => {
                    if self.spotify.sync.queue_owner == QueueOwner::RemoteConnect {
                        if !self.model.current().is_some_and(Track::is_spotify)
                            || self.model.playback == PlaybackState::Stopped
                        {
                            self.handle_spotify_remote_takeover(track);
                            continue;
                        }
                        self.replace_connect_queue(vec![track.clone()]);
                        self.seek_until = None;
                        self.playback
                            .hold(self.model.playback == PlaybackState::Paused);
                        self.fetch_spotify_cover(&track);
                        self.dirty.mark_both();
                    }
                }
                ControllerEvent::TransferredAway => {
                    self.jack_resume = None;
                    if active_is_spotify {
                        self.model.playback = PlaybackState::Stopped;
                        self.playback.stop(self.model.generation);
                        self.dirty.mark_both();
                    }
                }
                ControllerEvent::RemoteQueueUpdated(upcoming) => {
                    if self.spotify.sync.queue_owner == QueueOwner::RemoteConnect
                        && self.spotify.sync.backend_active
                    {
                        if let Some(current) = self.model.current().cloned() {
                            let mut combined = Vec::with_capacity(1 + upcoming.len());
                            combined.push(current);
                            combined.extend(upcoming);
                            self.replace_connect_queue(combined);
                            self.dirty.mark_render();
                        }
                    }
                }
                ControllerEvent::StatusChanged => {
                    self.sync_spotify_ui_status();
                    self.dirty.mark_render();
                }
                ControllerEvent::TracksLoaded {
                    append,
                    tracks,
                    more,
                } => {
                    if !append {
                        self.ui.spotify_tracks.clear();
                    }
                    self.ui.spotify_tracks.extend(tracks);
                    self.ui.spotify_more = more;
                    if self.ui.spotify_tracks.len() >= reborn_core::MAX_QUEUE && more {
                        self.ui.spotify_more = false;
                        self.ui.spotify_shuffle_pending = false;
                        self.ui.flash("Queue limit reached (5,000 songs)");
                    }
                    if self.ui.spotify_shuffle_pending && !more {
                        let request = SpotifyRequest::PlayTracks {
                            tracks: self.ui.spotify_tracks.clone(),
                            selected: 0,
                            shuffle: true,
                            source: self.ui.spotify_tracks_title.clone(),
                        };
                        if let Err(e) = self.on_spotify(request) {
                            self.ui.flash(e);
                        }
                    }
                    self.ui.spotify_loading = false;
                    self.dirty.mark_render();
                }
                ControllerEvent::AlbumsLoaded(albums) => {
                    self.ui.spotify_albums = albums;
                    self.ui.restore_spotify_album(&mut self.model);
                    self.ui.spotify_loading = false;
                    self.dirty.mark_render();
                }
                ControllerEvent::PlaylistsLoaded(playlists) => {
                    self.ui.spotify_playlists = playlists;
                    self.ui.spotify_loading = false;
                    self.dirty.mark_render();
                }
                ControllerEvent::ArtistsLoaded(artists) => {
                    self.ui.spotify_artists = artists;
                    self.ui.spotify_loading = false;
                    self.dirty.mark_render();
                }
                ControllerEvent::SearchLoaded(results) => {
                    self.ui.spotify_search = results;
                    self.ui.spotify_loading = false;
                    self.dirty.mark_render();
                }
                ControllerEvent::PageFailed(msg) => {
                    self.ui.spotify_page_failed = true;
                    self.ui.spotify_shuffle_pending = false;
                    self.ui.spotify_loading = false;
                    self.ui.flash(msg);
                    self.dirty.mark_render();
                }
                ControllerEvent::Notice(msg) => {
                    self.ui.spotify_shuffle_pending = false;
                    self.ui.spotify_loading = false;
                    self.ui.flash(msg);
                    self.dirty.mark_render();
                }
            }
        }
    }

    fn replace_connect_queue(&mut self, tracks: Vec<Track>) {
        if tracks.first().map(|t| t.id) != self.model.current().map(|t| t.id) {
            self.jack_resume = None;
        }
        let paused_at = self.jack_resume.map(|_| self.model.position_ms);
        // The bridge keeps feeding the same open sink across Connect queue edits.
        let generation = self.model.generation;
        if self.model.replace_queue(tracks, 0).is_ok() {
            self.model.generation = generation;
            self.model.set_source("Spotify Connect", None);
            if let Some(position) = paused_at {
                self.model.playback = PlaybackState::Paused;
                self.model.position_ms = position;
            } else {
                self.model.playback = self.spotify.sync.unified_state();
                self.model.position_ms = self.spotify.live_position_ms();
            }
        }
    }

    fn handle_spotify_remote_takeover(&mut self, track: Track) {
        if let Err(e) = self.open_spotify_sink() {
            self.spotify.set_playing(false);
            self.ui.flash(e);
            return;
        }
        self.seek_until = None;
        self.replace_connect_queue(vec![track.clone()]);
        self.playback
            .hold(self.model.playback == PlaybackState::Paused);
        self.fetch_spotify_cover(&track);
        self.sync_spotify_ui_status();
        self.dirty.mark_both();
    }

    pub(crate) fn fetch_spotify_cover(&mut self, track: &Track) {
        let next_key = track.spotify_cover_url().map(reborn_core::logo_key);
        if self.radio_art != next_key {
            self.radio_art = None;
            self.radio_art_pending = None;
            self.art = false;
            self.art_owner = None;
            self.art_held = None;
        }
        if let Some(url) = track.spotify_cover_url() {
            if let Some(fetcher) = &mut self.radio_logos {
                fetcher.want(reborn_core::logo_key(url), url);
            }
        }
    }

    pub(crate) fn sync_spotify_ui_status(&mut self) {
        self.ui.spotify_status = self.spotify.status.clone();
    }
}
