//! Typed serde wire protocol for Soloist v2.0.0 WebSocket commands and events.
use reborn_core::SpotifyTrack;
use serde::{Deserialize, Serialize};

/// Every supported command that Y2Reborn can send to Soloist over loopback WS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SoloistCommand {
    GetAuthState,
    GetState,
    GetQueue { limit: u32 },
    Play,
    PlayUri(String),
    Pause,
    SkipNext,
    SkipPrev,
    Seek(u32),
    SetVolume(u8),
    SetShuffle(bool),
    SetRepeatContext(bool),
    SetRepeatTrack(bool),
    Deactivate,
}

#[derive(Serialize)]
struct CmdBasic<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'a str,
}

#[derive(Serialize)]
struct CmdQueue {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    limit: u32,
}

#[derive(Serialize)]
struct CmdPlayUri<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    uri: &'a str,
}

#[derive(Serialize)]
struct CmdSeek {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    position_ms: u32,
}

#[derive(Serialize)]
struct CmdVolume {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'static str,
    volume: u8,
}

#[derive(Serialize)]
struct CmdEnabled<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    command: &'a str,
    enabled: bool,
}

impl SoloistCommand {
    pub fn to_json(&self) -> Result<String, serde_json::Error> {
        match self {
            Self::GetAuthState => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "get_auth_state",
            }),
            Self::GetState => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "get_state",
            }),
            Self::GetQueue { limit } => serde_json::to_string(&CmdQueue {
                kind: "command",
                command: "get_queue",
                limit: *limit,
            }),
            Self::Play => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "play",
            }),
            Self::PlayUri(uri) => serde_json::to_string(&CmdPlayUri {
                kind: "command",
                command: "play",
                uri,
            }),
            Self::Pause => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "pause",
            }),
            Self::SkipNext => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "skip_next",
            }),
            Self::SkipPrev => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "skip_prev",
            }),
            Self::Seek(position_ms) => serde_json::to_string(&CmdSeek {
                kind: "command",
                command: "seek",
                position_ms: *position_ms,
            }),
            Self::SetVolume(volume) => serde_json::to_string(&CmdVolume {
                kind: "command",
                command: "set_volume",
                volume: (*volume).min(100),
            }),
            Self::SetShuffle(enabled) => serde_json::to_string(&CmdEnabled {
                kind: "command",
                command: "set_shuffle",
                enabled: *enabled,
            }),
            Self::SetRepeatContext(enabled) => serde_json::to_string(&CmdEnabled {
                kind: "command",
                command: "set_repeat_context",
                enabled: *enabled,
            }),
            Self::SetRepeatTrack(enabled) => serde_json::to_string(&CmdEnabled {
                kind: "command",
                command: "set_repeat_track",
                enabled: *enabled,
            }),
            Self::Deactivate => serde_json::to_string(&CmdBasic {
                kind: "command",
                command: "deactivate",
            }),
        }
    }
}

/// Typed incoming messages from Soloist's WebSocket server.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SoloistMessage {
    AuthState {
        #[serde(default)]
        logged_in: bool,
    },
    PlaybackState(Box<SoloistPlaybackState>),
    PlaybackChanged {
        #[serde(default)]
        status: String,
        #[serde(default)]
        is_active: bool,
    },
    QueueChanged {
        #[serde(default)]
        upcoming: Vec<SoloistQueueEntry>,
    },
    TrackChanged,
    DeviceChanged,
    ContextChanged,
    OptionsChanged,
    PositionSync {
        #[serde(default)]
        position_ms: Option<u64>,
        #[serde(default)]
        timestamp_ms: Option<u64>,
        #[serde(default)]
        speed: Option<f64>,
    },
    VolumeChanged {
        volume: u8,
    },
    CommandResult {
        #[serde(default)]
        command: String,
    },
    Error {
        #[serde(default)]
        message: String,
    },
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistPlaybackState {
    #[serde(default)]
    pub is_active: bool,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub volume: u8,
    #[serde(default)]
    pub position: SoloistPosition,
    #[serde(default)]
    pub context: Option<SoloistContext>,
    #[serde(default)]
    pub options: SoloistOptions,
    #[serde(default)]
    pub item: Option<SoloistEntity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistPosition {
    #[serde(default)]
    pub position_ms: u64,
    #[serde(default)]
    pub timestamp_ms: u64,
    #[serde(default)]
    pub speed: f64,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistContext {
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub entity_type: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistOptions {
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistQueueEntry {
    #[serde(default)]
    pub item: Option<SoloistEntity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistEntity {
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub entity_type: String,
    #[serde(default)]
    pub decorations: Option<SoloistDecorations>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistDecorations {
    #[serde(default)]
    pub identity: Option<SoloistIdentity>,
    #[serde(default)]
    pub playback: Option<SoloistPlaybackDeco>,
    #[serde(default)]
    pub visual_identity: Option<SoloistVisualIdentity>,
    #[serde(default)]
    pub parent: Option<SoloistLinkedEntity>,
    #[serde(default)]
    pub creators: Vec<SoloistLinkedEntity>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistIdentity {
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistPlaybackDeco {
    #[serde(default)]
    pub duration_ms: u64,
    #[serde(default)]
    pub content_ratings: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistVisualIdentity {
    #[serde(default)]
    pub cover: Vec<SoloistCover>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistCover {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub size: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SoloistLinkedEntity {
    #[serde(default)]
    pub entity: Option<Box<SoloistEntity>>,
}

impl SoloistEntity {
    /// Convert a Soloist entity decoration tree into a unified `SpotifyTrack`.
    pub fn to_spotify_track(&self) -> SpotifyTrack {
        let id = self.uri.rsplit(':').next().unwrap_or_default().to_owned();
        let dec = self.decorations.as_ref();
        let title = dec
            .and_then(|d| d.identity.as_ref())
            .map(|i| i.name.clone())
            .unwrap_or_default();
        let duration_ms = dec
            .and_then(|d| d.playback.as_ref())
            .map(|p| p.duration_ms)
            .unwrap_or(0);
        let explicit = dec
            .and_then(|d| d.playback.as_ref())
            .is_some_and(|p| p.content_ratings.iter().any(|r| r == "explicit"));
        let album_entity = dec
            .and_then(|d| d.parent.as_ref())
            .and_then(|p| p.entity.as_deref());
        let album = album_entity
            .and_then(|e| e.decorations.as_ref())
            .and_then(|d| d.identity.as_ref())
            .map(|i| i.name.clone())
            .unwrap_or_default();
        let album_id = album_entity
            .and_then(|e| e.uri.rsplit(':').next())
            .unwrap_or_default()
            .to_owned();
        let artist_names: Vec<String> = dec
            .map(|d| {
                d.creators
                    .iter()
                    .filter_map(|c| c.entity.as_deref())
                    .filter_map(|e| e.decorations.as_ref())
                    .filter_map(|d| d.identity.as_ref())
                    .map(|i| i.name.clone())
                    .filter(|n| !n.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let artist_id = dec
            .and_then(|d| d.creators.first())
            .and_then(|c| c.entity.as_deref())
            .and_then(|e| e.uri.rsplit(':').next())
            .unwrap_or_default()
            .to_owned();
        let cover_url = dec
            .and_then(|d| d.visual_identity.as_ref())
            .map(|v| pick_cover(&v.cover))
            .unwrap_or_default();

        SpotifyTrack {
            uri: self.uri.clone(),
            id,
            title,
            artist: artist_names.join(", "),
            album,
            album_id,
            artist_id,
            duration_ms,
            track_number: 0,
            disc_number: 0,
            cover_url,
            explicit,
        }
    }
}

fn pick_cover(covers: &[SoloistCover]) -> String {
    for wanted in ["default", "large", "small"] {
        if let Some(c) = covers
            .iter()
            .find(|c| c.size.eq_ignore_ascii_case(wanted) && !c.url.is_empty())
        {
            return c.url.clone();
        }
    }
    covers
        .iter()
        .find(|c| !c.url.is_empty())
        .map(|c| c.url.clone())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_commands_and_parses_playback_state() {
        let cmd = SoloistCommand::Seek(42_500).to_json().expect("json");
        assert_eq!(
            cmd,
            r#"{"type":"command","command":"seek","position_ms":42500}"#
        );

        let raw = r#"{
            "type": "playback_state",
            "is_active": true,
            "status": "playing",
            "volume": 80,
            "position": {"position_ms": 12000, "timestamp_ms": 1700000000000, "speed": 1.0},
            "options": {"shuffle": true, "repeat": "context"},
            "item": {
                "uri": "spotify:track:abc123",
                "entity_type": "track",
                "decorations": {
                    "identity": {"name": "Midnight"},
                    "playback": {"duration_ms": 215000, "content_ratings": ["explicit"]},
                    "visual_identity": {
                        "cover": [{"url": "https://i.scdn.co/a", "size": "default"}]
                    },
                    "parent": {
                        "entity": {
                            "uri": "spotify:album:alb1",
                            "decorations": {"identity": {"name": "Nocturne"}}
                        }
                    },
                    "creators": [{
                        "entity": {
                            "uri": "spotify:artist:art1",
                            "decorations": {"identity": {"name": "Luna"}}
                        }
                    }]
                }
            }
        }"#;
        let msg: SoloistMessage = serde_json::from_str(raw).expect("parse state");
        let SoloistMessage::PlaybackState(st) = msg else {
            panic!("expected playback_state");
        };
        assert!(st.is_active);
        assert_eq!(st.status, "playing");
        let track = st.item.expect("item").to_spotify_track();
        assert_eq!(track.uri, "spotify:track:abc123");
        assert_eq!(track.title, "Midnight");
        assert_eq!(track.artist, "Luna");
        assert_eq!(track.album, "Nocturne");
        assert_eq!(track.duration_ms, 215_000);
        assert_eq!(track.cover_url, "https://i.scdn.co/a");
        assert!(track.explicit);
    }
}
