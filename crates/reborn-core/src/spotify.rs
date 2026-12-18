//! Spotify domain types shared by the model, UI screens, and platform worker.
use serde::{Deserialize, Serialize};

/// `Track::source_id` value identifying a Spotify streaming track in the queue.
pub const SPOTIFY_SOURCE: &str = "spotify";

/// Deterministic negative track id for a Spotify URI so it never collides with
/// SQLite library row ids (>= 1) or radio stations (-1).
pub fn spotify_track_id(uri: &str) -> i64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in uri.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    let positive = (hash & 0x3fff_ffff_ffff_ffff).max(2) as i64;
    -positive
}

/// High-level playback synchronization phase of the Spotify backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SpotifyPhase {
    #[default]
    Idle,
    Loading,
    Buffering,
    Playing,
    Paused,
    Seeking,
    Reconnecting,
    Error,
}

impl SpotifyPhase {
    pub fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Loading => "Loading",
            Self::Buffering => "Buffering",
            Self::Playing => "Playing",
            Self::Paused => "Paused",
            Self::Seeking => "Seeking",
            Self::Reconnecting => "Reconnecting",
            Self::Error => "Error",
        }
    }
}

/// Which component currently owns queue advancement when Spotify is playing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum QueueOwner {
    /// Y2Reborn owns the unified queue (supports Local + Spotify mixed queues).
    #[default]
    Native,
    /// An external Spotify Connect client owns the remote context and queue.
    RemoteConnect,
}

/// Snapshot of Spotify account, backend, and connection status for Settings & UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifyStatus {
    pub enabled: bool,
    pub backend_running: bool,
    pub soloist_logged_in: bool,
    pub web_api_signed_in: bool,
    pub connect_active: bool,
    pub account_name: String,
    pub device_name: String,
    #[serde(skip)]
    pub setup_url: Option<String>,
    pub phase: SpotifyPhase,
    pub queue_owner: QueueOwner,
    pub last_error: Option<String>,
}

/// A Spotify track item returned by the Web API or Soloist state/queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifyTrack {
    pub uri: String,
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: String,
    pub artist_id: String,
    pub duration_ms: u64,
    pub track_number: u32,
    pub disc_number: u32,
    pub cover_url: String,
    pub explicit: bool,
}

/// A Spotify album summary for browse and search lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifyAlbum {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub artist: String,
    pub year: u16,
    pub total_tracks: u32,
    pub cover_url: String,
}

/// A Spotify artist summary for browse and search lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifyArtist {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub genres: String,
    pub cover_url: String,
}

/// A Spotify playlist summary for browse and search lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifyPlaylist {
    pub id: String,
    pub uri: String,
    pub name: String,
    pub owner: String,
    pub total_tracks: u32,
    pub cover_url: String,
}

/// Combined catalogue search results across tracks, albums, artists, playlists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SpotifySearchResults {
    pub query: String,
    pub tracks: Vec<SpotifyTrack>,
    pub albums: Vec<SpotifyAlbum>,
    pub artists: Vec<SpotifyArtist>,
    pub playlists: Vec<SpotifyPlaylist>,
}

/// What the Spotify screens and Settings ask the player runtime to perform.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpotifyRequest {
    ToggleEnabled,
    StartAuthPortal,
    StopAuthPortal,
    Logout,
    RefreshStatus,
    Related {
        uri: String,
        artist: bool,
    },
    RetryPage,
    LikedSongs,
    SavedAlbums,
    Playlists,
    Artists,
    RecentlyPlayed,
    Search(String),
    AlbumTracks {
        id: String,
        name: String,
    },
    ArtistDetail {
        id: String,
        name: String,
    },
    PlaylistTracks {
        id: String,
        name: String,
    },
    PlayTracks {
        tracks: Vec<SpotifyTrack>,
        selected: usize,
        shuffle: bool,
        source: String,
    },
    QueueTracks {
        tracks: Vec<SpotifyTrack>,
        next: bool,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spotify_track_ids_are_negative_and_deterministic() {
        let a = spotify_track_id("spotify:track:4cOdK2wGLETKBW3PvgPWqT");
        let b = spotify_track_id("spotify:track:4cOdK2wGLETKBW3PvgPWqT");
        let c = spotify_track_id("spotify:track:0VjIjW4GlUZAMYd2vXMi3b");
        assert!(a < -1);
        assert_eq!(a, b);
        assert_ne!(a, c);
    }
}
