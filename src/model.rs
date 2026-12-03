//! Display model shared by the UI, the Web API client and the player.

use serde_json::Value;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Track,
    Album,
    Artist,
    Playlist,
    Menu,
}

impl Kind {
    pub const SEARCH: [Kind; 4] = [Kind::Track, Kind::Album, Kind::Artist, Kind::Playlist];

    pub fn api_type(self) -> &'static str {
        match self {
            Kind::Track => "track",
            Kind::Album => "album",
            Kind::Artist => "artist",
            Kind::Playlist => "playlist",
            Kind::Menu => "",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Kind::Track => "Songs",
            Kind::Album => "Albums",
            Kind::Artist => "Artists",
            Kind::Playlist => "Playlists",
            Kind::Menu => "",
        }
    }
}

#[derive(Clone, Debug)]
pub enum Source {
    Root,
    Liked,
    Albums,
    Playlists,
    Artists,
    AlbumTracks { id: String, uri: String, name: String },
    PlaylistItems { id: String, uri: String, owned: bool },
    ArtistAlbums { id: String },
    Search { q: String, kind: Kind },
    Queue,
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub kind: Kind,
    pub uri: String,
    pub id: String,
    pub name: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    /// Secondary text for containers (track count, owner, year...).
    pub info: String,
    /// Playlists: true when the current user may modify it.
    pub owned: bool,
    pub menu: Option<Source>,
    /// Cover art URL (only known for items reported by Soloist).
    pub art: String,
}

impl Entry {
    fn blank(kind: Kind) -> Self {
        Entry {
            kind,
            uri: String::new(),
            id: String::new(),
            name: String::new(),
            artist: String::new(),
            album: String::new(),
            duration_ms: 0,
            info: String::new(),
            owned: false,
            menu: None,
            art: String::new(),
        }
    }

    pub fn menu(name: &str, src: Source) -> Self {
        Entry { name: name.into(), menu: Some(src), ..Entry::blank(Kind::Menu) }
    }
}

pub struct Page {
    pub entries: Vec<Entry>,
    pub next: Option<String>,
}

pub struct Frame {
    pub title: String,
    pub source: Source,
    pub entries: Vec<Entry>,
    pub sel: usize,
    pub top: usize,
    pub next: Option<String>,
    pub loading: bool,
    pub req: u64,
    pub error: Option<String>,
}

impl Frame {
    pub fn new(title: impl Into<String>, source: Source) -> Self {
        Frame {
            title: title.into(),
            source,
            entries: Vec::new(),
            sel: 0,
            top: 0,
            next: None,
            loading: false,
            req: 0,
            error: None,
        }
    }

    pub fn root() -> Self {
        let mut f = Frame::new("Library", Source::Root);
        f.entries = vec![
            Entry::menu("Liked Songs", Source::Liked),
            Entry::menu("Albums", Source::Albums),
            Entry::menu("Playlists", Source::Playlists),
            Entry::menu("Artists", Source::Artists),
        ];
        f
    }

    pub fn selected(&self) -> Option<&Entry> {
        self.entries.get(self.sel)
    }

    pub fn move_sel(&mut self, delta: isize) {
        if self.entries.is_empty() {
            self.sel = 0;
            return;
        }
        let max = self.entries.len() as isize - 1;
        self.sel = (self.sel as isize + delta).clamp(0, max) as usize;
    }

    pub fn clamp(&mut self) {
        if self.sel >= self.entries.len() {
            self.sel = self.entries.len().saturating_sub(1);
        }
    }
}

pub fn fmt_time(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn artists_of(v: &Value) -> String {
    v.get("artists")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default()
}

pub fn parse_track(v: &Value, album_fallback: &str) -> Option<Entry> {
    if !v.is_object() {
        return None;
    }
    if let Some(t) = v.get("type").and_then(Value::as_str) {
        if t != "track" {
            return None; // episodes etc.
        }
    }
    if v.get("is_local").and_then(Value::as_bool) == Some(true) {
        return None; // not playable through Connect
    }
    let uri = s(v, "uri");
    if uri.is_empty() {
        return None;
    }
    let album = v
        .pointer("/album/name")
        .and_then(Value::as_str)
        .unwrap_or(album_fallback)
        .to_string();
    Some(Entry {
        id: s(v, "id"),
        name: s(v, "name"),
        artist: artists_of(v),
        album,
        duration_ms: v.get("duration_ms").and_then(Value::as_u64).unwrap_or(0),
        uri,
        ..Entry::blank(Kind::Track)
    })
}

pub fn parse_album(v: &Value) -> Option<Entry> {
    let uri = s(v, "uri");
    if !v.is_object() || uri.is_empty() {
        return None;
    }
    let year = s(v, "release_date").chars().take(4).collect::<String>();
    let n = v.get("total_tracks").and_then(Value::as_u64);
    let info = match (year.is_empty(), n) {
        (false, Some(n)) => format!("{year}, {n} tracks"),
        (false, None) => year,
        (true, Some(n)) => format!("{n} tracks"),
        _ => String::new(),
    };
    Some(Entry { id: s(v, "id"), name: s(v, "name"), artist: artists_of(v), uri, info, ..Entry::blank(Kind::Album) })
}

pub fn parse_artist(v: &Value) -> Option<Entry> {
    let uri = s(v, "uri");
    if !v.is_object() || uri.is_empty() {
        return None;
    }
    Some(Entry { id: s(v, "id"), name: s(v, "name"), uri, ..Entry::blank(Kind::Artist) })
}

pub fn parse_playlist(v: &Value, me: &str) -> Option<Entry> {
    let uri = s(v, "uri");
    if !v.is_object() || uri.is_empty() {
        return None;
    }
    let owner_id = v.pointer("/owner/id").and_then(Value::as_str).unwrap_or("");
    let collab = v.get("collaborative").and_then(Value::as_bool).unwrap_or(false);
    let total = v
        .pointer("/items/total")
        .or_else(|| v.pointer("/tracks/total"))
        .and_then(Value::as_u64);
    let owner = v.pointer("/owner/display_name").and_then(Value::as_str).unwrap_or(owner_id);
    let info = match total {
        Some(n) => format!("{n} tracks"),
        None => String::new(),
    };
    Some(Entry {
        id: s(v, "id"),
        name: s(v, "name"),
        artist: owner.to_string(),
        uri,
        info,
        owned: (!me.is_empty() && owner_id == me) || collab,
        ..Entry::blank(Kind::Playlist)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn track_parses_and_skips_episodes() {
        let t = json!({"type":"track","uri":"spotify:track:1","id":"1","name":"Song",
            "artists":[{"name":"A"},{"name":"B"}],"album":{"name":"Alb"},"duration_ms":65000});
        let e = parse_track(&t, "").unwrap();
        assert_eq!((e.name.as_str(), e.artist.as_str(), e.album.as_str()), ("Song", "A, B", "Alb"));
        assert!(parse_track(&json!({"type":"episode","uri":"x"}), "").is_none());
        assert!(parse_track(&json!(null), "").is_none());
    }

    #[test]
    fn playlist_owned_and_totals() {
        let p = json!({"uri":"spotify:playlist:1","id":"1","name":"P","owner":{"id":"me"},"items":{"total":3}});
        let e = parse_playlist(&p, "me").unwrap();
        assert!(e.owned);
        assert_eq!(e.info, "3 tracks");
        assert!(!parse_playlist(&p, "other").unwrap().owned);
    }

    #[test]
    fn time_format() {
        assert_eq!(fmt_time(65_000), "1:05");
        assert_eq!(fmt_time(3_661_000), "1:01:01");
    }
}
