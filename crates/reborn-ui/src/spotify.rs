//! Native Spotify browsing, search, and settings pages using Y2Reborn's standard UI rows.
use crate::pages::Page;
use crate::{keyboard, Item, RowKind, Ui};
use reborn_core::{AppModel, Effect, Screen, SpotifyRequest};

fn row(label: impl Into<String>, key: impl Into<String>, secondary: impl Into<String>) -> Item {
    Item {
        label: label.into(),
        key: key.into(),
        secondary: secondary.into(),
        enabled: true,
        kind: RowKind::Plain,
        art: None,
    }
}

pub(crate) fn summary(ui: &Ui, m: &AppModel) -> String {
    if !m.settings.spotify_enabled {
        return "Off".into();
    }
    if ui.spotify_status.connect_active {
        return "Playing".into();
    }
    if !ui.spotify_status.account_name.is_empty() {
        return ui.spotify_status.account_name.clone();
    }
    if ui.spotify_status.soloist_logged_in {
        return "Connected".into();
    }
    if ui.spotify_status.web_api_signed_in {
        return "Signed in".into();
    }
    "Set up".into()
}

pub(crate) fn hub_page(ui: &Ui, m: &AppModel) -> Page {
    if !m.settings.spotify_enabled {
        return Page::hero(
            "Spotify Is Off",
            "Turn Spotify on in Settings to browse and stream your library.",
        )
        .with_rows(vec![
            row("Spotify Settings", "spotify_settings", "").with_kind(RowKind::Chevron)
        ]);
    }
    if !ui.spotify_status.web_api_signed_in {
        let text = if ui.spotify_status.soloist_logged_in {
            "Spotify Connect is ready. Add library access to browse albums and playlists here."
        } else {
            "Open Spotify Settings to pair your phone or connect your library."
        };
        return Page::hero("Spotify Connect", text).with_rows(vec![row(
            "Spotify Settings",
            "spotify_settings",
            "",
        )
        .with_kind(RowKind::Chevron)]);
    }
    let account = if !ui.spotify_status.account_name.is_empty() {
        ui.spotify_status.account_name.clone()
    } else {
        "Signed in".into()
    };
    Page::rows(vec![
        row("Liked Songs", "sp:liked", "").with_kind(RowKind::Chevron),
        row("Saved Albums", "sp:albums", "").with_kind(RowKind::Chevron),
        row("Playlists", "sp:playlists", "").with_kind(RowKind::Chevron),
        row("Recently Played", "sp:recent", "").with_kind(RowKind::Chevron),
        row("Search Spotify", "sp:search", "").with_kind(RowKind::Chevron),
        row("Spotify Settings", "spotify_settings", account).with_kind(RowKind::Chevron),
    ])
}

pub(crate) fn tracks_page(ui: &Ui) -> Page {
    if ui.spotify_loading && ui.spotify_tracks.is_empty() {
        return Page::hero("Loading…", "Fetching tracks from Spotify.");
    }
    if ui.spotify_tracks.is_empty() && !ui.spotify_page_failed {
        return Page::hero("No Tracks", "Nothing to show here yet.");
    }
    Page::rows(
        (0..track_count(ui))
            .filter_map(|i| track_row(ui, i))
            .collect(),
    )
}

pub(crate) fn track_count(ui: &Ui) -> usize {
    if ui.spotify_tracks.is_empty() {
        usize::from(ui.spotify_page_failed)
    } else {
        1 + ui.spotify_tracks.len() + usize::from(ui.spotify_page_failed)
    }
}

pub(crate) fn track_row(ui: &Ui, index: usize) -> Option<Item> {
    let n = ui.spotify_tracks.len();
    if ui.spotify_page_failed && index + 1 == track_count(ui) {
        return Some(row("Retry loading songs", "sp:retry", ""));
    }
    if index == 0 && n > 0 {
        let title = if ui.spotify_shuffle_pending {
            "Loading all songs…"
        } else {
            "Shuffle All"
        };
        let detail = if ui.spotify_more {
            format!("{n} loaded")
        } else {
            format!("{n} songs")
        };
        return Some(row(title, "sp:shuffle_tracks", detail));
    }
    let idx = index.checked_sub(1)?;
    let t = ui.spotify_tracks.get(idx)?;
    let dur = format_mm_ss(t.duration_ms);
    let sub = if t.artist.is_empty() {
        dur
    } else {
        format!("{} · {dur}", t.artist)
    };
    Some(row(&t.title, format!("sp:play:{idx}"), sub))
}

impl Ui {
    pub fn restore_spotify_album(&self, m: &mut AppModel) {
        if m.screen != Screen::SpotifyAlbums {
            return;
        }
        let n = self.spotify_albums.len();
        let index = self
            .spotify_albums
            .iter()
            .position(|a| !a.id.is_empty() && a.id == m.settings.spotify_album_focus)
            .unwrap_or_else(|| m.navigation.focus.min(n.saturating_sub(1)));
        m.navigation.focus = index;
        m.navigation.scroll = index.saturating_sub(2).min(n.saturating_sub(6));
    }
}
pub(crate) fn albums_page(ui: &Ui) -> Page {
    if ui.spotify_loading && ui.spotify_albums.is_empty() {
        return Page::hero("Loading…", "Fetching saved albums from Spotify.");
    }
    if ui.spotify_albums.is_empty() {
        return Page::hero(
            "No Saved Albums",
            "Save albums on Spotify to browse them here.",
        );
    }
    Page::rows(
        (0..ui.spotify_albums.len())
            .filter_map(|i| album_row(ui, i))
            .collect(),
    )
}
pub(crate) fn album_row(ui: &Ui, idx: usize) -> Option<Item> {
    let a = ui.spotify_albums.get(idx)?;
    let sub = if a.year > 0 {
        format!("{} · {}", a.artist, a.year)
    } else {
        a.artist.clone()
    };
    Some(row(&a.name, format!("sp:album:{idx}"), sub).with_kind(RowKind::Chevron))
}

pub(crate) fn playlists_page(ui: &Ui) -> Page {
    if ui.spotify_loading && ui.spotify_playlists.is_empty() {
        return Page::hero("Loading…", "Fetching playlists from Spotify.");
    }
    if ui.spotify_playlists.is_empty() {
        return Page::hero("No Playlists", "Create or follow playlists on Spotify.");
    }
    let rows = ui
        .spotify_playlists
        .iter()
        .enumerate()
        .map(|(idx, p)| {
            let sub = if p.total_tracks > 0 {
                format!("{} · {} tracks", p.owner, p.total_tracks)
            } else {
                p.owner.clone()
            };
            row(&p.name, format!("sp:playlist:{idx}"), sub).with_kind(RowKind::Chevron)
        })
        .collect();
    Page::rows(rows)
}

pub(crate) fn artists_page(ui: &Ui) -> Page {
    if ui.spotify_loading && ui.spotify_artists.is_empty() {
        return Page::hero("Loading…", "Fetching followed artists from Spotify.");
    }
    if ui.spotify_artists.is_empty() {
        return Page::hero(
            "No Artists",
            "Follow artists on Spotify to browse them here.",
        );
    }
    let rows = ui
        .spotify_artists
        .iter()
        .enumerate()
        .map(|(idx, a)| {
            row(&a.name, format!("sp:artist:{idx}"), &a.genres).with_kind(RowKind::Chevron)
        })
        .collect();
    Page::rows(rows)
}

pub(crate) fn search_page(ui: &Ui) -> Page {
    if ui.spotify_loading {
        return Page::hero(
            "Searching Spotify…",
            "Looking up tracks, albums, and artists.",
        );
    }
    let res = &ui.spotify_search;
    if res.tracks.is_empty()
        && res.albums.is_empty()
        && res.artists.is_empty()
        && res.playlists.is_empty()
    {
        return Page::hero("No Matches", "Try another search query.").with_rows(vec![row(
            "Search Again",
            "sp:search",
            "",
        )]);
    }
    let mut rows = Vec::new();
    for (i, t) in res.tracks.iter().enumerate() {
        rows.push(row(
            &t.title,
            format!("sp:splay:{i}"),
            format!("Song · {}", t.artist),
        ));
    }
    for (i, a) in res.albums.iter().enumerate() {
        rows.push(
            row(
                &a.name,
                format!("sp:salbum:{i}"),
                format!("Album · {}", a.artist),
            )
            .with_kind(RowKind::Chevron),
        );
    }
    for (i, p) in res.playlists.iter().enumerate() {
        rows.push(
            row(
                &p.name,
                format!("sp:splaylist:{i}"),
                format!("Playlist · {}", p.owner),
            )
            .with_kind(RowKind::Chevron),
        );
    }
    Page::rows(rows)
}

pub(crate) fn settings_page(ui: &Ui, m: &AppModel) -> Page {
    let st = &ui.spotify_status;
    if st.setup_url.is_some() {
        return Page::rows(vec![row("Cancel Sign-In", "sp:portal_stop", "")]);
    }
    let account = if !st.account_name.is_empty() {
        st.account_name.clone()
    } else if st.web_api_signed_in {
        "Signed in".into()
    } else {
        "Not signed in".into()
    };
    let connect = if st.connect_active {
        format!("Active ({})", st.phase.label())
    } else if st.soloist_logged_in {
        "Paired & Ready".into()
    } else if st.backend_running {
        "Select Y2 in Spotify".into()
    } else if !st.web_api_signed_in && m.settings.spotify_enabled {
        "Sign in first".into()
    } else if m.settings.spotify_enabled {
        "Starting…".into()
    } else {
        "Off".into()
    };
    let mut rows = vec![
        row("Spotify Streaming", "sp:toggle", "")
            .with_kind(RowKind::Toggle(m.settings.spotify_enabled)),
        row("Account", "sp:noop", account),
        row("Connect Device", "sp:noop", connect),
    ];
    if m.settings.spotify_enabled {
        rows.insert(
            1,
            row(
                if st.web_api_signed_in {
                    "Reconnect Spotify"
                } else {
                    "Sign In to Spotify"
                },
                "sp:portal_start",
                "Scan QR code",
            )
            .with_kind(RowKind::Chevron),
        );
    }
    if st.web_api_signed_in {
        rows.push(row("Sign Out of Library", "sp:logout", ""));
    }
    let mut page = Page::rows(rows);
    if let Some(err) = &st.last_error {
        page.status = Some(err.clone());
    }
    page
}

/// Handle a `sp:*` row selection across all native Spotify screens.
pub(crate) fn select(ui: &mut Ui, m: &mut AppModel, key: &str) -> Effect {
    match key {
        "sp:noop" => Effect::None,
        "sp:toggle" => Effect::Spotify(Box::new(SpotifyRequest::ToggleEnabled)),
        "sp:portal_start" => Effect::Spotify(Box::new(SpotifyRequest::StartAuthPortal)),
        "sp:portal_stop" => Effect::Spotify(Box::new(SpotifyRequest::StopAuthPortal)),
        "sp:logout" => Effect::Spotify(Box::new(SpotifyRequest::Logout)),
        "sp:liked" => {
            ui.spotify_loading = true;
            ui.spotify_more = false;
            ui.spotify_tracks.clear();
            ui.spotify_tracks_title = "Liked Songs".into();
            Ui::go(m, Screen::SpotifyTracks, "Liked Songs");
            Effect::Spotify(Box::new(SpotifyRequest::LikedSongs))
        }
        "sp:recent" => {
            ui.spotify_loading = true;
            ui.spotify_more = false;
            ui.spotify_tracks.clear();
            ui.spotify_tracks_title = "Recently Played".into();
            Ui::go(m, Screen::SpotifyTracks, "Recently Played");
            Effect::Spotify(Box::new(SpotifyRequest::RecentlyPlayed))
        }
        "sp:albums" => {
            ui.spotify_loading = true;
            Ui::go(m, Screen::SpotifyAlbums, "");
            ui.restore_spotify_album(m);
            Effect::Spotify(Box::new(SpotifyRequest::SavedAlbums))
        }
        "sp:playlists" => {
            ui.spotify_loading = true;
            Ui::go(m, Screen::SpotifyPlaylists, "");
            Effect::Spotify(Box::new(SpotifyRequest::Playlists))
        }
        "sp:artists" => {
            ui.spotify_loading = true;
            Ui::go(m, Screen::SpotifyArtists, "");
            Effect::Spotify(Box::new(SpotifyRequest::Artists))
        }
        "sp:search" => {
            ui.keyboard = Some(keyboard::Keyboard::new(
                keyboard::Purpose::SpotifySearch,
                "",
            ));
            Effect::None
        }
        "sp:retry" => Effect::Spotify(Box::new(SpotifyRequest::RetryPage)),
        "sp:shuffle_tracks" => Effect::Spotify(Box::new(SpotifyRequest::PlayTracks {
            tracks: ui.spotify_tracks.clone(),
            selected: 0,
            shuffle: true,
            source: ui.spotify_tracks_title.clone(),
        })),
        k if k.starts_with("sp:play:") => {
            let idx = k
                .trim_start_matches("sp:play:")
                .parse::<usize>()
                .unwrap_or(0);
            Effect::Spotify(Box::new(SpotifyRequest::PlayTracks {
                tracks: ui.spotify_tracks.clone(),
                selected: idx,
                shuffle: false,
                source: ui.spotify_tracks_title.clone(),
            }))
        }
        k if k.starts_with("sp:splay:") => {
            let idx = k
                .trim_start_matches("sp:splay:")
                .parse::<usize>()
                .unwrap_or(0);
            Effect::Spotify(Box::new(SpotifyRequest::PlayTracks {
                tracks: ui.spotify_search.tracks.clone(),
                selected: idx,
                shuffle: false,
                source: format!("Spotify “{}”", ui.spotify_search.query),
            }))
        }
        k if k.starts_with("sp:album:") => {
            let idx = k
                .trim_start_matches("sp:album:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(a) = ui.spotify_albums.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = a.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &a.name);
                Effect::Spotify(Box::new(SpotifyRequest::AlbumTracks {
                    id: a.id,
                    name: a.name,
                }))
            } else {
                Effect::None
            }
        }
        k if k.starts_with("sp:salbum:") => {
            let idx = k
                .trim_start_matches("sp:salbum:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(a) = ui.spotify_search.albums.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = a.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &a.name);
                Effect::Spotify(Box::new(SpotifyRequest::AlbumTracks {
                    id: a.id,
                    name: a.name,
                }))
            } else {
                Effect::None
            }
        }
        k if k.starts_with("sp:playlist:") => {
            let idx = k
                .trim_start_matches("sp:playlist:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(p) = ui.spotify_playlists.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = p.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &p.name);
                Effect::Spotify(Box::new(SpotifyRequest::PlaylistTracks {
                    id: p.id,
                    name: p.name,
                }))
            } else {
                Effect::None
            }
        }
        k if k.starts_with("sp:splaylist:") => {
            let idx = k
                .trim_start_matches("sp:splaylist:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(p) = ui.spotify_search.playlists.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = p.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &p.name);
                Effect::Spotify(Box::new(SpotifyRequest::PlaylistTracks {
                    id: p.id,
                    name: p.name,
                }))
            } else {
                Effect::None
            }
        }
        k if k.starts_with("sp:artist:") => {
            let idx = k
                .trim_start_matches("sp:artist:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(a) = ui.spotify_artists.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = a.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &a.name);
                Effect::Spotify(Box::new(SpotifyRequest::ArtistDetail {
                    id: a.id,
                    name: a.name,
                }))
            } else {
                Effect::None
            }
        }
        k if k.starts_with("sp:sartist:") => {
            let idx = k
                .trim_start_matches("sp:sartist:")
                .parse::<usize>()
                .unwrap_or(0);
            if let Some(a) = ui.spotify_search.artists.get(idx).cloned() {
                ui.spotify_loading = true;
                ui.spotify_more = false;
                ui.spotify_tracks.clear();
                ui.spotify_tracks_title = a.name.clone();
                Ui::go(m, Screen::SpotifyTracks, &a.name);
                Effect::Spotify(Box::new(SpotifyRequest::ArtistDetail {
                    id: a.id,
                    name: a.name,
                }))
            } else {
                Effect::None
            }
        }
        _ => Effect::None,
    }
}

fn format_mm_ss(ms: u64) -> String {
    let total_s = ms / 1000;
    format!("{}:{:02}", total_s / 60, total_s % 60)
}

/// Resolve only rows being drawn so scrolling does not fetch an entire collection.
pub(crate) fn cover<'a>(ui: &'a Ui, key: &str) -> Option<&'a str> {
    let (kind, index) = key.strip_prefix("sp:")?.split_once(':')?;
    let i = index.parse::<usize>().ok()?;
    let url = match kind {
        "play" => &ui.spotify_tracks.get(i)?.cover_url,
        "album" => &ui.spotify_albums.get(i)?.cover_url,
        "playlist" => &ui.spotify_playlists.get(i)?.cover_url,
        "artist" => &ui.spotify_artists.get(i)?.cover_url,
        "splay" => &ui.spotify_search.tracks.get(i)?.cover_url,
        "salbum" => &ui.spotify_search.albums.get(i)?.cover_url,
        "splaylist" => &ui.spotify_search.playlists.get(i)?.cover_url,
        "sartist" => &ui.spotify_search.artists.get(i)?.cover_url,
        _ => return None,
    };
    (!url.is_empty()).then_some(url.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;
    use reborn_core::{SpotifyTrack, Track};
    #[test]
    fn spotify_album_flow_beyond_first_page() {
        let mut ui = Ui::default();
        let mut m = AppModel {
            screen: Screen::SpotifyAlbums,
            ..Default::default()
        };
        ui.spotify_albums = vec![Default::default(); 101];
        ui.spotify_albums[100].name = "Last".into();
        ui.spotify_albums[100].cover_url = "image".into();
        m.navigation.focus = 100;
        assert_eq!(ui.row_count(&m, &[]), 101);
        let rows = ui.visible_rows(&m, &[], 99, 6);
        assert_eq!(cover(&ui, &rows[1].key), Some("image"));
        assert_eq!(
            crate::views_coverflow::captions(&ui, &m, &[]).expect("caption")[0],
            "Last"
        );
        assert!(matches!(
            select(&mut ui, &mut m, &rows[1].key),
            Effect::Spotify(_)
        ));
        assert_eq!(m.screen, Screen::SpotifyTracks);
    }
    #[test]
    fn spotify_windows_keep_absolute_indices_and_retry_after_last_row() {
        let mut ui = Ui::default();
        let m = AppModel {
            screen: Screen::SpotifyTracks,
            ..Default::default()
        };
        ui.spotify_tracks = vec![SpotifyTrack::default(); 150];
        ui.spotify_page_failed = true;
        assert_eq!(ui.row_count(&m, &[]), 152);
        let rows = ui.visible_rows(&m, &[], 148, 6);
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            ["sp:play:147", "sp:play:148", "sp:play:149", "sp:retry"]
        );
    }
    #[test]
    fn spotify_links_from_now_playing_and_list_rows() {
        for playing in [true, false] {
            for artist in [true, false] {
                let mut ui = Ui::default();
                let mut m = AppModel::default();
                let t = SpotifyTrack {
                    uri: "spotify:track:abc".into(),
                    artist: "Artist".into(),
                    album: "Album".into(),
                    title: "Song".into(),
                    ..Default::default()
                };
                if playing {
                    assert!(m.replace_queue(vec![Track::from_spotify(&t)], 0).is_ok());
                    m.screen = Screen::NowPlaying;
                } else {
                    ui.spotify_tracks.push(t);
                    m.screen = Screen::SpotifyTracks;
                    m.navigation.focus = 1;
                }
                ui.open_context(&mut m, &[]);
                let key = if artist { "go_artist" } else { "go_album" };
                let rows = ui.modal_rows(&m, &[]);
                if artist {
                    assert!(!rows.iter().any(|r| r.key == key));
                    continue;
                }
                let i = rows
                    .iter()
                    .position(|r| r.key == key)
                    .expect("missing album link");
                m.navigation.modal_focus = i;
                let effect = ui.modal_action(&mut m, &[]);
                assert!(
                    matches!(effect,Effect::Spotify(req) if *req==SpotifyRequest::Related{
                    uri:"spotify:track:abc".into(),artist})
                );
                assert_eq!(m.screen, Screen::SpotifyTracks);
                assert_eq!(
                    ui.spotify_tracks_title,
                    if artist { "Artist" } else { "Album" }
                );
            }
        }
    }
}

#[test]
fn spotify_home_and_restored_album_priority() {
    let mut ui = Ui::default();
    let mut m = AppModel::default();
    m.settings.spotify_enabled = true;
    let home = crate::pages::home_rows(&m.settings, (false, false));
    assert!(home
        .windows(2)
        .any(|r| r[0].key == "music" && r[1].key == "spotify"));
    assert!(!hub_page(&ui, &m).rows.iter().any(|r| r.key == "sp:artists"));
    m.settings.album_view = reborn_core::AlbumView::CoverFlow;
    m.settings.spotify_album_focus = "90".into();
    ui.spotify_albums = (0..100)
        .map(|i| reborn_core::SpotifyAlbum {
            id: i.to_string(),
            cover_url: format!("art{i}"),
            ..Default::default()
        })
        .collect();
    ui.spotify_albums.insert(0, Default::default());
    select(&mut ui, &mut m, "sp:albums");
    assert_eq!(m.navigation.focus, 91);
    ui.draw(&m, &[], false);
    assert_eq!(
        ui.take_wanted_logos().first().map(|v| v.1.as_str()),
        Some("art90")
    );
}

#[test]
fn spotify_loading_bar_only_animates_visible_work() {
    let mut ui = Ui::default();
    let mut m = AppModel {
        screen: Screen::SpotifyAlbums,
        ..Default::default()
    };
    ui.spotify_loading = true;
    ui.draw(&m, &[], false);
    assert!(ui.loading_bar_drawn.get() && ui.animating());
    m.screen = Screen::Home;
    ui.draw(&m, &[], false);
    assert!(!ui.loading_bar_drawn.get());
    m.screen = Screen::SpotifyAlbums;
    m.settings.album_view = reborn_core::AlbumView::CoverFlow;
    ui.spotify_loading = false;
    ui.spotify_albums.push(reborn_core::SpotifyAlbum {
        cover_url: "cover".into(),
        ..Default::default()
    });
    ui.artwork_loading = true;
    ui.draw(&m, &[], false);
    assert!(ui.loading_bar_drawn.get());
    let key = reborn_core::logo_key("cover");
    ui.set_resident_thumbs([key]);
    ui.draw(&m, &[], false);
    assert!(!ui.loading_bar_drawn.get());
    assert_eq!(ui.take_cover_request(), Some((key, 0)));
    ui.collection_art.set(Some(key));
    let frame = ui.draw(&m, &[], false);
    assert!(frame
        .iter()
        .any(|q| matches!(q.tex, reborn_graphics::Tex::CollectionArt)));
    assert!(ui.take_cover_request().is_none());
}

#[test]
fn spotify_sign_in_uses_native_qr_and_cancel() {
    let mut ui = Ui::default();
    let mut m = AppModel {
        screen: Screen::SpotifySettings,
        ..Default::default()
    };
    m.settings.spotify_enabled = true;
    ui.spotify_status.setup_url = Some("http://192.0.2.1:8989/abcdefghijklmnopqrstuvwx/".into());
    assert_eq!(ui.row_count(&m, &[]), 1);
    assert!(ui.draw(&m, &[], false).len() > 100);
    let effect = ui.action(&mut m, &[], reborn_core::Action::Select);
    assert!(matches!(effect,Effect::Spotify(r) if *r==SpotifyRequest::StopAuthPortal));
}
