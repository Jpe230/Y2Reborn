//! Spotify Web API client using `/usr/bin/curl` with rate-limit cooldown and bounded caching.
use crate::spotify::auth::{refresh_token, url_encode, StoredAuth};
use reborn_core::{
    SpotifyAlbum, SpotifyArtist, SpotifyPlaylist, SpotifySearchResults, SpotifyTrack,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const CURL: &str = "/usr/bin/curl";
const API_BASE: &str = "https://api.spotify.com/v1";
const CACHE_TTL: Duration = Duration::from_secs(600);
const CACHE_MAX_ENTRIES: usize = 48;
const MAX_RETRY_AFTER_SECS: u64 = 30;

struct CacheEntry {
    stored_at: Instant,
    body: String,
}

/// Synchronous Spotify Web API client intended to run on a dedicated background thread.
pub struct WebApiClient {
    auth_path: PathBuf,
    auth: StoredAuth,
    cooldown_until: Option<Instant>,
    cache: HashMap<String, CacheEntry>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConnectDevice {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub volume_percent: Option<u8>,
}

impl WebApiClient {
    pub fn new(auth_path: PathBuf, auth: StoredAuth) -> Self {
        Self {
            auth_path,
            auth,
            cooldown_until: None,
            cache: HashMap::new(),
        }
    }

    pub fn update_auth(&mut self, auth: StoredAuth) {
        self.auth = auth;
        self.cache.clear();
    }

    pub fn auth(&self) -> &StoredAuth {
        &self.auth
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }

    pub fn me_display_name(&mut self) -> Result<String, String> {
        let raw = self.get_cached("/me", false)?;
        let me: ApiMe = serde_json::from_str(&raw).map_err(|e| format!("parse /me: {e}"))?;
        let name = if !me.display_name.is_empty() {
            me.display_name
        } else {
            me.id
        };
        if !name.is_empty() && self.auth.account_name != name {
            self.auth.account_name = name.clone();
            let _ = self.auth.save(&self.auth_path);
        }
        Ok(name)
    }

    pub fn devices(&mut self) -> Result<Vec<ConnectDevice>, String> {
        let raw = self.get_cached("/me/player/devices", false)?;
        let resp: ApiDevices =
            serde_json::from_str(&raw).map_err(|e| format!("parse devices: {e}"))?;
        Ok(resp.devices)
    }

    pub fn transfer_playback(&mut self, device_id: &str, play: bool) -> Result<(), String> {
        let body = serde_json::json!({
            "device_ids": [device_id],
            "play": play
        })
        .to_string();
        self.request("PUT", "/me/player", Some(&body)).map(|_| ())
    }

    pub fn play_uris(
        &mut self,
        device_id: Option<&str>,
        uris: &[String],
        position_ms: u64,
    ) -> Result<(), String> {
        let path = match device_id {
            Some(id) if !id.is_empty() => format!("/me/player/play?device_id={}", url_encode(id)),
            _ => "/me/player/play".into(),
        };
        let body = serde_json::json!({
            "uris": uris,
            "position_ms": position_ms
        })
        .to_string();
        self.request("PUT", &path, Some(&body)).map(|_| ())
    }

    pub fn liked_songs(
        &mut self,
        limit: u32,
        offset: u32,
    ) -> Result<(Vec<SpotifyTrack>, bool), String> {
        let path = format!("/me/tracks?limit={}&offset={}", limit.min(50), offset);
        let raw = self.get_cached(&path, true)?;
        let page: ApiSavedTracks =
            serde_json::from_str(&raw).map_err(|e| format!("parse liked songs: {e}"))?;
        Ok((
            page.items
                .into_iter()
                .filter_map(|i| i.track)
                .map(ApiTrack::into_core)
                .collect(),
            page.next.is_some(),
        ))
    }

    pub fn saved_albums(&mut self) -> Result<Vec<SpotifyAlbum>, String> {
        let mut albums = Vec::new();
        let mut offset = 0;
        loop {
            let path = format!("/me/albums?limit=50&offset={offset}");
            let raw = self.get_cached(&path, true)?;
            let page: ApiSavedAlbums =
                serde_json::from_str(&raw).map_err(|e| format!("parse saved albums: {e}"))?;
            if page.items.is_empty() {
                break;
            }
            offset += page.items.len();
            albums.extend(
                page.items
                    .into_iter()
                    .filter_map(|i| i.album)
                    .map(ApiAlbum::into_core),
            );
            if page.next.is_none() {
                break;
            }
        }
        Ok(albums)
    }

    pub fn playlists(&mut self, limit: u32, offset: u32) -> Result<Vec<SpotifyPlaylist>, String> {
        let path = format!("/me/playlists?limit={}&offset={}", limit.min(50), offset);
        let raw = self.get_cached(&path, true)?;
        let page: ApiPlaylists =
            serde_json::from_str(&raw).map_err(|e| format!("parse playlists: {e}"))?;
        Ok(page
            .items
            .into_iter()
            .flatten()
            .map(ApiPlaylist::into_core)
            .collect())
    }

    pub fn followed_artists(&mut self) -> Result<Vec<SpotifyArtist>, String> {
        let mut artists = Vec::new();
        let mut cursor = String::new();
        loop {
            let path = format!("/me/following?type=artist&limit=50{cursor}");
            let raw = self.get_cached(&path, true)?;
            let page: ApiFollowedArtists =
                serde_json::from_str(&raw).map_err(|e| format!("parse artists: {e}"))?;
            let Some(last) = page.artists.items.last() else {
                break;
            };
            let next = format!("&after={}", url_encode(&last.id));
            if next == cursor {
                break;
            }
            cursor = next;
            artists.extend(page.artists.items.into_iter().map(ApiArtist::into_core));
            if page.artists.next.is_none() {
                break;
            }
        }
        Ok(artists)
    }

    pub fn recently_played(&mut self, limit: u32) -> Result<Vec<SpotifyTrack>, String> {
        let path = format!("/me/player/recently-played?limit={}", limit.min(50));
        let raw = self.get_cached(&path, false)?;
        let page: ApiRecentlyPlayed =
            serde_json::from_str(&raw).map_err(|e| format!("parse recently played: {e}"))?;
        Ok(page
            .items
            .into_iter()
            .filter_map(|i| i.track)
            .map(ApiTrack::into_core)
            .collect())
    }

    pub fn album_tracks(
        &mut self,
        album_id: &str,
        album_name: &str,
        offset: u32,
    ) -> Result<(Vec<SpotifyTrack>, bool), String> {
        let path = format!(
            "/albums/{}/tracks?limit=50&offset={offset}",
            url_encode(album_id)
        );
        let raw = self.get_cached(&path, true)?;
        let page: ApiSimpleTracks =
            serde_json::from_str(&raw).map_err(|e| format!("parse album tracks: {e}"))?;
        Ok((
            page.items
                .into_iter()
                .map(|t| {
                    let mut track = t.into_core();
                    if track.album.is_empty() {
                        track.album = album_name.to_owned();
                    }
                    if track.album_id.is_empty() {
                        track.album_id = album_id.to_owned();
                    }
                    track
                })
                .collect(),
            page.next.is_some(),
        ))
    }

    pub fn track(&mut self, uri: &str) -> Result<SpotifyTrack, String> {
        let id = uri
            .strip_prefix("spotify:track:")
            .ok_or("Not a Spotify song")?;
        let raw = self.get_cached(&format!("/tracks/{}", url_encode(id)), true)?;
        serde_json::from_str::<ApiTrack>(&raw)
            .map(ApiTrack::into_core)
            .map_err(|e| format!("parse track: {e}"))
    }

    /// Development mode no longer exposes top tracks. Match credits by ID
    /// so similarly named artists can't leak into the results.
    pub fn artist_tracks(
        &mut self,
        id: &str,
        name: &str,
        offset: u32,
    ) -> Result<(Vec<SpotifyTrack>, bool), String> {
        let query = url_encode(&format!(r#"artist:"{name}""#));
        let raw = self.get_cached(
            &format!("/search?q={query}&type=track&limit=10&offset={offset}"),
            true,
        )?;
        let page: ApiSearch =
            serde_json::from_str(&raw).map_err(|e| format!("parse artist songs: {e}"))?;
        let Some(page) = page.tracks else {
            return Ok((Vec::new(), false));
        };
        Ok(page.for_artist(id, offset))
    }

    pub fn playlist_tracks(
        &mut self,
        playlist_id: &str,
        offset: u32,
    ) -> Result<(Vec<SpotifyTrack>, bool), String> {
        let path = format!(
            "/playlists/{}/items?limit=50&offset={offset}",
            url_encode(playlist_id)
        );
        let raw = self.get_cached(&path, true)?;
        let page: ApiPlaylistItems =
            serde_json::from_str(&raw).map_err(|e| format!("parse playlist items: {e}"))?;
        Ok((
            page.items
                .into_iter()
                .filter_map(|i| i.track.or(i.item))
                .filter(|t| t.uri.starts_with("spotify:track:"))
                .map(ApiTrack::into_core)
                .collect(),
            page.next.is_some(),
        ))
    }

    pub fn search(&mut self, query: &str, limit: u32) -> Result<SpotifySearchResults, String> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Ok(SpotifySearchResults::default());
        }
        let path = format!(
            "/search?q={}&type=track,album,playlist&limit={}",
            url_encode(trimmed),
            limit.min(10)
        );
        let raw = self.get_cached(&path, true)?;
        let resp: ApiSearch =
            serde_json::from_str(&raw).map_err(|e| format!("parse search: {e}"))?;
        Ok(SpotifySearchResults {
            query: trimmed.to_owned(),
            tracks: resp
                .tracks
                .map(|p| p.items.into_iter().map(ApiTrack::into_core).collect())
                .unwrap_or_default(),
            albums: resp
                .albums
                .map(|p| p.items.into_iter().map(ApiAlbum::into_core).collect())
                .unwrap_or_default(),
            artists: resp
                .artists
                .map(|p| p.items.into_iter().map(ApiArtist::into_core).collect())
                .unwrap_or_default(),
            playlists: resp
                .playlists
                .map(|p| {
                    p.items
                        .into_iter()
                        .flatten()
                        .map(ApiPlaylist::into_core)
                        .collect()
                })
                .unwrap_or_default(),
        })
    }

    fn get_cached(&mut self, path: &str, allow_cache: bool) -> Result<String, String> {
        if allow_cache {
            if let Some(entry) = self.cache.get(path) {
                if entry.stored_at.elapsed() < CACHE_TTL {
                    return Ok(entry.body.clone());
                }
            }
        }
        let body = self.request("GET", path, None)?;
        if allow_cache {
            if self.cache.len() >= CACHE_MAX_ENTRIES {
                if let Some(oldest_key) = self
                    .cache
                    .iter()
                    .min_by_key(|(_, v)| v.stored_at)
                    .map(|(k, _)| k.clone())
                {
                    self.cache.remove(&oldest_key);
                }
            }
            self.cache.insert(
                path.to_owned(),
                CacheEntry {
                    stored_at: Instant::now(),
                    body: body.clone(),
                },
            );
        }
        Ok(body)
    }

    fn request(&mut self, method: &str, path: &str, body: Option<&str>) -> Result<String, String> {
        if let Some(until) = self.cooldown_until {
            if Instant::now() < until {
                return Err("Spotify rate limit active; try again shortly".into());
            }
            self.cooldown_until = None;
        }
        if !self.auth.has_web_tokens() {
            return Err("Spotify account not signed in".into());
        }
        if self.auth.needs_refresh() {
            refresh_token(&mut self.auth, &self.auth_path)?;
        }

        let (status, text) = self.exec_curl(method, path, body)?;
        if status == 401 {
            refresh_token(&mut self.auth, &self.auth_path)?;
            let (retry_status, retry_text) = self.exec_curl(method, path, body)?;
            return self.classify_status(retry_status, retry_text);
        }
        self.classify_status(status, text)
    }

    fn classify_status(&mut self, status: u16, text: String) -> Result<String, String> {
        if (200..300).contains(&status) {
            return Ok(text);
        }
        if status == 429 {
            self.cooldown_until = Some(Instant::now() + Duration::from_secs(MAX_RETRY_AFTER_SECS));
            return Err("Spotify API rate limited (429)".into());
        }
        if status == 401 || status == 403 {
            return Err(format!("Spotify authorization error ({status})"));
        }
        Err(format!("Spotify API error ({status})"))
    }

    fn exec_curl(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<(u16, String), String> {
        let curl = std::env::var("REBORN_CURL").unwrap_or_else(|_| CURL.into());
        let url = format!("{API_BASE}{path}");
        let mut cmd = Command::new(curl);
        cmd.args([
            "-sS",
            "--max-time",
            "12",
            "-X",
            method,
            "-H",
            "@-",
            "-w",
            "\n%{http_code}",
        ]);
        if let Some(json) = body {
            cmd.args(["-H", "Content-Type: application/json", "--data-raw", json]);
        }
        cmd.arg(&url);

        // Keep bearer credentials out of process listings and diagnostics.
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("curl failed: {e}"))?;
        let sent = child.stdin.take().is_some_and(|mut input| {
            writeln!(input, "Authorization: Bearer {}", self.auth.access_token).is_ok()
        });
        let out = child
            .wait_with_output()
            .map_err(|e| format!("curl failed: {e}"))?;
        if !sent {
            return Err("Failed to pass credentials to curl".into());
        }
        if !out.status.success() {
            return Err("Network error contacting Spotify".into());
        }
        let raw = String::from_utf8_lossy(&out.stdout);
        let (resp_body, code_str) = raw.rsplit_once('\n').unwrap_or(("", raw.as_ref()));
        let status = code_str.trim().parse::<u16>().unwrap_or(0);
        Ok((status, resp_body.to_owned()))
    }
}

/* ------------------------- Typed Web API DTOs ------------------------- */

#[derive(Deserialize)]
struct ApiMe {
    #[serde(default)]
    id: String,
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct ApiDevices {
    #[serde(default)]
    devices: Vec<ConnectDevice>,
}

#[derive(Deserialize)]
struct ApiImage {
    width: Option<u32>,
    #[serde(default)]
    url: String,
}

#[derive(Deserialize)]
struct ApiArtistRef {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
}

#[derive(Deserialize)]
struct ApiAlbumRef {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    images: Vec<ApiImage>,
}

#[derive(Deserialize)]
struct ApiTrack {
    #[serde(default)]
    id: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    track_number: u32,
    #[serde(default)]
    disc_number: u32,
    #[serde(default)]
    explicit: bool,
    #[serde(default)]
    artists: Vec<ApiArtistRef>,
    #[serde(default)]
    album: Option<ApiAlbumRef>,
}

impl ApiTrack {
    fn into_core(self) -> SpotifyTrack {
        let artist = self
            .artists
            .iter()
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let artist_id = self
            .artists
            .first()
            .map(|a| a.id.clone())
            .unwrap_or_default();
        let (album, album_id, cover_url) = match self.album {
            Some(a) => (a.name, a.id, pick_image(&a.images)),
            None => (String::new(), String::new(), String::new()),
        };
        SpotifyTrack {
            uri: self.uri,
            id: self.id,
            title: self.name,
            artist,
            album,
            album_id,
            artist_id,
            duration_ms: self.duration_ms,
            track_number: self.track_number,
            disc_number: self.disc_number,
            cover_url,
            explicit: self.explicit,
        }
    }
}

#[derive(Deserialize)]
struct ApiSavedTrackItem {
    #[serde(default)]
    track: Option<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiSavedTracks {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiSavedTrackItem>,
}

#[derive(Deserialize)]
struct ApiAlbum {
    #[serde(default)]
    id: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    release_date: String,
    #[serde(default)]
    total_tracks: u32,
    #[serde(default)]
    artists: Vec<ApiArtistRef>,
    #[serde(default)]
    images: Vec<ApiImage>,
}

impl ApiAlbum {
    fn into_core(self) -> SpotifyAlbum {
        let artist = self
            .artists
            .iter()
            .map(|a| a.name.as_str())
            .filter(|n| !n.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        let year = self
            .release_date
            .get(0..4)
            .and_then(|y| y.parse::<u16>().ok())
            .unwrap_or(0);
        SpotifyAlbum {
            id: self.id,
            uri: self.uri,
            name: self.name,
            artist,
            year,
            total_tracks: self.total_tracks,
            cover_url: pick_image(&self.images),
        }
    }
}

#[derive(Deserialize)]
struct ApiSavedAlbumItem {
    #[serde(default)]
    album: Option<ApiAlbum>,
}

#[derive(Deserialize)]
struct ApiSavedAlbums {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiSavedAlbumItem>,
}

#[derive(Deserialize)]
struct ApiOwner {
    #[serde(default)]
    display_name: String,
}

#[derive(Deserialize)]
struct ApiTracksCount {
    #[serde(default)]
    total: u32,
}

#[derive(Deserialize)]
struct ApiPlaylist {
    #[serde(default)]
    id: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    owner: Option<ApiOwner>,
    #[serde(default)]
    tracks: Option<ApiTracksCount>,
    #[serde(default)]
    images: Vec<ApiImage>,
}

impl ApiPlaylist {
    fn into_core(self) -> SpotifyPlaylist {
        SpotifyPlaylist {
            id: self.id,
            uri: self.uri,
            name: self.name,
            owner: self.owner.map(|o| o.display_name).unwrap_or_default(),
            total_tracks: self.tracks.map(|t| t.total).unwrap_or(0),
            cover_url: pick_image(&self.images),
        }
    }
}

#[derive(Deserialize)]
struct ApiPlaylists {
    #[serde(default)]
    items: Vec<Option<ApiPlaylist>>,
}

#[derive(Deserialize)]
struct ApiArtist {
    #[serde(default)]
    id: String,
    #[serde(default)]
    uri: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    genres: Vec<String>,
    #[serde(default)]
    images: Vec<ApiImage>,
}

impl ApiArtist {
    fn into_core(self) -> SpotifyArtist {
        SpotifyArtist {
            id: self.id,
            uri: self.uri,
            name: self.name,
            genres: self
                .genres
                .into_iter()
                .take(2)
                .collect::<Vec<_>>()
                .join(", "),
            cover_url: pick_image(&self.images),
        }
    }
}

#[derive(Default, Deserialize)]
struct ApiArtistPage {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiArtist>,
}

#[derive(Deserialize)]
struct ApiFollowedArtists {
    #[serde(default)]
    artists: ApiArtistPage,
}

#[derive(Deserialize)]
struct ApiRecentlyPlayedItem {
    #[serde(default)]
    track: Option<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiRecentlyPlayed {
    #[serde(default)]
    items: Vec<ApiRecentlyPlayedItem>,
}

#[derive(Deserialize)]
struct ApiSimpleTracks {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiPlaylistItemEntry {
    #[serde(default)]
    track: Option<ApiTrack>,
    #[serde(default)]
    item: Option<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiPlaylistItems {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiPlaylistItemEntry>,
}

#[derive(Deserialize)]
struct ApiSearchTracks {
    next: Option<String>,
    #[serde(default)]
    items: Vec<ApiTrack>,
}

#[derive(Deserialize)]
struct ApiSearchAlbums {
    #[serde(default)]
    items: Vec<ApiAlbum>,
}

#[derive(Deserialize)]
struct ApiSearch {
    #[serde(default)]
    tracks: Option<ApiSearchTracks>,
    #[serde(default)]
    albums: Option<ApiSearchAlbums>,
    #[serde(default)]
    artists: Option<ApiArtistPage>,
    #[serde(default)]
    playlists: Option<ApiPlaylists>,
}

fn pick_image(images: &[ApiImage]) -> String {
    // Use the smallest source that fills Now Playing and Cover Flow.
    // Prefer a known adequate image, then an unspecified size, then the largest small one.
    images
        .iter()
        .filter(|i| !i.url.is_empty())
        .min_by_key(|i| match i.width {
            Some(w) if w >= 180 => (0, w),
            None | Some(0) => (1, 0),
            Some(w) => (2, u32::MAX - w),
        })
        .map(|i| i.url.clone())
        .unwrap_or_default()
}

impl ApiSearchTracks {
    fn for_artist(self, id: &str, offset: u32) -> (Vec<SpotifyTrack>, bool) {
        let more = self.next.is_some() && !self.items.is_empty() && offset < 990;
        let tracks = self
            .items
            .into_iter()
            .filter(|t| t.artists.iter().any(|a| a.id == id))
            .map(ApiTrack::into_core)
            .collect();
        (tracks, more)
    }
}
#[test]
fn spotify_artist_search_matches_guest_by_id() -> Result<(), serde_json::Error> {
    let page: ApiSearchTracks = serde_json::from_str(
        r#"{"items":[
 {"name":"other","artists":[{"id":"x"}]},
 {"name":"guest","artists":[{"id":"x"},{"id":"y"}]}],"next":"more"}"#,
    )?;
    let (songs, more) = page.for_artist("y", 0);
    assert!(more);
    assert_eq!(songs.len(), 1);
    assert_eq!(songs[0].title, "guest");
    Ok(())
}

#[test]
fn spotify_cover_size_fits_display_without_fetching_largest() {
    let img = |width| ApiImage {
        width: Some(width),
        url: width.to_string(),
    };
    assert_eq!(pick_image(&[img(640), img(300), img(64)]), "300");
    assert_eq!(pick_image(&[img(64), img(640)]), "640");
    assert_eq!(pick_image(&[img(128), img(64)]), "128");
}
