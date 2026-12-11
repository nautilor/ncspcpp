//! Application state, background-task plumbing and key handling.

use crate::api::{Api, PlayReq};
use crate::model::*;
use crate::player::{cmd, cmd_with, repeat_cmds, PlayerState, Repeat, Status};
use anyhow::Result;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

pub enum Msg {
    Player(Value),
    PlayerConn(bool),
    Page { req: u64, append: bool, res: Result<Page, String> },
    Info(String),
    Err(String),
    Reload,
    Liked(Vec<(String, bool)>),
    Playlists(Vec<Entry>),
    Art { url: String, img: Option<image::RgbImage> },
    Meta(Entry),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Queue,
    Browse,
    Search,
    Visualizer,
}

pub enum InputAction {
    Search,
    Find,
    NewPlaylist { add_uris: Vec<String> },
    Rename { id: String },
}

pub enum ConfirmAction {
    DeletePlaylist { uri: String },
    RemoveTrack { playlist_id: String, uri: String },
}

pub enum Modal {
    None,
    Input { title: String, buf: String, action: InputAction },
    Picker { uris: Vec<String>, items: Option<Vec<Entry>>, sel: usize },
    Confirm { text: String, action: ConfirmAction },
    Help,
}

/// Cover art state. `scaled` caches the image resized to (cols, rows * 2) pixels.
#[derive(Default)]
pub struct Art {
    pub url: String,
    pub img: Option<image::RgbImage>,
    pub scaled: Option<((u16, u16), image::RgbImage)>,
}

pub struct App {
    pub screen: Screen,
    pub browse: Vec<Frame>,
    pub search: Vec<Frame>,
    pub search_kind: Kind,
    pub search_q: String,
    pub queue: Frame,
    pub player: PlayerState,
    pub modal: Modal,
    pub status: Option<(String, bool, Instant)>,
    pub liked: HashSet<String>,
    /// A `get_queue` request is in flight: the next `queue_changed` is its answer, not a capped broadcast.
    queue_asked: bool,
    /// Index of the playing track in `queue.entries` (played tracks come before it).
    pub queue_cur: Option<usize>,
    pub ws_addr: String,
    pub progress_rect: Rect,
    pub body_height: usize,
    pub quit: bool,
    pub nerd: bool,
    /// Cover of the current track: url, decoded image, cached half-block scaling.
    pub art: Art,
    pub viz: Option<crate::viz::Viz>,
    /// Visualizer style: false = spectrum, true = waveform.
    pub viz_wave: bool,
    pub viz_source: String,
    /// Empty frame standing in for the visualizer screen.
    blank: Frame,
    /// Full track details (artist, album) for playing items Soloist reports without them.
    meta: std::collections::HashMap<String, Entry>,
    meta_asked: HashSet<String>,
    /// Where the kitty-protocol cover should be drawn this frame (set by the UI).
    pub art_slot: Option<Rect>,
    /// Draw covers with the kitty graphics protocol instead of half-blocks.
    pub kitty: bool,
    /// Terminal cell height / width in pixels.
    pub cell_ratio: f32,
    api: Arc<Api>,
    tx: UnboundedSender<Msg>,
    ws: UnboundedSender<Value>,
    next_req: u64,
    resume_at: Option<Instant>,
    find: String,
    finding: bool,
    find_resume: usize,
    snapshots: Option<tokio::sync::watch::Sender<PlayerState>>,
}

impl App {
    pub fn new(api: Arc<Api>, tx: UnboundedSender<Msg>, ws: UnboundedSender<Value>, device: String, ws_addr: String) -> App {
        App {
            screen: Screen::Browse,
            browse: vec![Frame::root()],
            search: Vec::new(),
            search_kind: Kind::Track,
            search_q: String::new(),
            queue: Frame::new("Queue", Source::Queue),
            player: PlayerState::new(device),
            modal: Modal::None,
            status: None,
            liked: HashSet::new(),
            queue_asked: false,
            queue_cur: None,
            ws_addr,
            progress_rect: Rect::default(),
            body_height: 20,
            quit: false,
            nerd: true,
            art: Art::default(),
            viz: None,
            viz_wave: false,
            viz_source: "@DEFAULT_MONITOR@".into(),
            blank: Frame::new("Visualizer", Source::Queue),
            meta: Default::default(),
            meta_asked: HashSet::new(),
            art_slot: None,
            kitty: false,
            cell_ratio: 2.0,
            api,
            tx,
            ws,
            next_req: 1,
            resume_at: None,
            find: String::new(),
            finding: false,
            find_resume: 0,
            snapshots: None,
        }
    }

    // ---------- helpers ----------

    /// Share player state with the MPRIS service.
    pub fn set_snapshots(&mut self, tx: tokio::sync::watch::Sender<PlayerState>) {
        self.snapshots = Some(tx);
        self.publish();
    }

    fn publish(&self) {
        if let Some(tx) = &self.snapshots {
            tx.send_replace(self.player.clone());
        }
    }

    pub fn cur(&mut self) -> &mut Frame {
        match self.screen {
            Screen::Queue => &mut self.queue,
            Screen::Visualizer => &mut self.blank,
            Screen::Browse => self.browse.last_mut().expect("browse stack never empty"),
            Screen::Search => {
                if self.search.is_empty() {
                    self.search.push(Frame::new("Search", Source::Search { q: String::new(), kind: Kind::Track }));
                }
                self.search.last_mut().unwrap()
            }
        }
    }

    pub fn cur_ref(&self) -> Option<&Frame> {
        match self.screen {
            Screen::Queue => Some(&self.queue),
            Screen::Visualizer => Some(&self.blank),
            Screen::Browse => self.browse.last(),
            Screen::Search => self.search.last(),
        }
    }

    fn info(&mut self, m: impl Into<String>) {
        self.status = Some((m.into(), false, Instant::now()));
    }

    fn error(&mut self, m: impl Into<String>) {
        self.status = Some((m.into(), true, Instant::now()));
    }

    fn send(&self, v: Value) {
        let _ = self.ws.send(v);
    }

    /// Run a background job; Ok((message, reload)) shows the message and optionally reloads the view.
    fn spawn<F>(&self, fut: F)
    where
        F: Future<Output = Result<(String, bool)>> + Send + 'static,
    {
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match fut.await {
                Ok((m, reload)) => {
                    if !m.is_empty() {
                        let _ = tx.send(Msg::Info(m));
                    }
                    if reload {
                        let _ = tx.send(Msg::Reload);
                    }
                }
                Err(e) => {
                    let _ = tx.send(Msg::Err(format!("{e:#}")));
                }
            }
        });
    }

    // ---------- loading ----------

    pub fn load(&mut self, append: bool) {
        let id = self.next_req;
        self.next_req += 1;
        let api = self.api.clone();
        let tx = self.tx.clone();
        let f = self.cur();
        if matches!(f.source, Source::Root | Source::Queue) || f.loading {
            return;
        }
        f.loading = true;
        f.error = None;
        f.req = id;
        let src = f.source.clone();
        let next = if append { f.next.clone() } else { None };
        tokio::spawn(async move {
            let res = api.fetch(&src, next).await.map_err(|e| format!("{e:#}"));
            let _ = tx.send(Msg::Page { req: id, append, res });
        });
    }

    fn reload(&mut self) {
        let f = self.cur();
        f.loading = false;
        f.next = None;
        self.load(false);
    }

    fn on_page(&mut self, req: u64, append: bool, res: Result<Page, String>) {
        let mut check = Vec::new();
        let frames = self.browse.iter_mut().chain(self.search.iter_mut());
        for f in frames {
            if f.req != req {
                continue;
            }
            f.loading = false;
            match &res {
                Ok(p) => {
                    if !append {
                        f.entries.clear();
                    }
                    check.extend(p.entries.iter().filter(|e| e.kind == Kind::Track).map(|e| e.uri.clone()));
                    f.entries.extend(p.entries.iter().cloned());
                    f.next = p.next.clone();
                    f.clamp();
                }
                Err(e) => f.error = Some(e.clone()),
            }
            if matches!(f.source, Source::Liked) {
                self.liked.extend(check.drain(..));
            }
        }
        if let Err(e) = &res {
            self.error(e.clone());
        }
        if self.finding {
            // A find was waiting for more pages: continue where the loaded entries ended.
            self.finding = false;
            if res.is_ok() {
                self.find_step(self.find_resume, true);
            }
        }
        check.retain(|u| !self.liked.contains(u));
        if !check.is_empty() {
            let api = self.api.clone();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let mut out = Vec::new();
                for chunk in check.chunks(40) {
                    if let Ok(flags) = api.contains(chunk).await {
                        out.extend(chunk.iter().cloned().zip(flags));
                    }
                }
                let _ = tx.send(Msg::Liked(out));
            });
        }
    }

    fn ask_queue(&mut self) {
        self.queue_asked = true;
        self.send(crate::player::get_queue());
    }

    /// Queue view: played tracks (oldest first), the playing track, then upcoming ones.
    /// Indexes of the same songs stay put as playback advances, so the cursor keeps its song.
    fn rebuild_queue(&mut self) {
        let mut v: Vec<Entry> = self.player.previous.iter().rev().cloned().collect();
        self.queue_cur = self.player.item.clone().map(|it| {
            v.push(it);
            v.len() - 1
        });
        v.extend(self.player.queue.iter().cloned());
        self.queue.entries = v;
        self.queue.clamp();
    }

    fn snap_queue_to_current(&mut self) {
        if let Some(c) = self.queue_cur {
            self.queue.sel = c;
            self.queue.top = c.saturating_sub(3);
        }
    }

    /// Soloist sometimes reports the playing item without artist / album: complete it from the Web API.
    fn fill_item(&mut self) {
        let Some(item) = &mut self.player.item else { return };
        if item.kind != Kind::Track || !(item.artist.is_empty() || item.album.is_empty()) {
            return;
        }
        if let Some(m) = self.meta.get(&item.uri) {
            if item.artist.is_empty() {
                item.artist = m.artist.clone();
            }
            if item.album.is_empty() {
                item.album = m.album.clone();
            }
            return;
        }
        let uri = item.uri.clone();
        let Some(id) = uri.strip_prefix("spotify:track:").map(str::to_string) else { return };
        if !self.meta_asked.insert(uri) {
            return;
        }
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            if let Ok(e) = api.track(&id).await {
                let _ = tx.send(Msg::Meta(e));
            }
        });
    }

    /// Capture audio only while the visualizer screen is showing.
    pub fn sync_viz(&mut self) {
        match (self.screen == Screen::Visualizer, self.viz.is_some()) {
            (true, false) => self.viz = Some(crate::viz::Viz::start(self.viz_source.clone())),
            (false, true) => self.viz = None,
            _ => {}
        }
    }

    /// Fetch the cover of the current track when it changes.
    fn sync_art(&mut self) {
        self.fill_item();
        let url = self.player.item.as_ref().map(|i| i.art.clone()).unwrap_or_default();
        if url == self.art.url {
            return;
        }
        self.art = Art { url: url.clone(), ..Art::default() };
        if url.is_empty() {
            return;
        }
        let http = self.api.http();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let img = async {
                let bytes = http.get(&url).send().await.ok()?.error_for_status().ok()?.bytes().await.ok()?;
                image::load_from_memory(&bytes).ok().map(|i| i.thumbnail(512, 512).to_rgb8())
            }
            .await;
            let _ = tx.send(Msg::Art { url, img });
        });
    }

    pub fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Player(v) => {
                if self.player.apply(&v) {
                    self.rebuild_queue();
                    if std::mem::take(&mut self.queue_asked) {
                        // answer to our get_queue: complete as far as QUEUE_LIMIT
                    } else if self.player.queue.len() >= 10 || self.player.previous.len() >= 10 {
                        // broadcasts stop at 10 entries: fetch the rest
                        self.ask_queue();
                    }
                }
                self.sync_art();
                self.publish();
                if v.get("type").and_then(Value::as_str) == Some("auth_state") && self.player.logged_in {
                    // queries need a logged-in session; re-ask now that it is
                    self.send(cmd("get_state"));
                    self.ask_queue();
                }
                if v.get("type").and_then(Value::as_str) == Some("auth_state")
                    && !self.player.logged_in
                {
                    self.error("Soloist is not paired: open Spotify, pick the Soloist device (see README)");
                }
            }
            Msg::PlayerConn(c) => {
                self.player.connected = c;
                if !c {
                    self.player.status = Status::Idle;
                }
                self.publish();
            }
            Msg::Page { req, append, res } => self.on_page(req, append, res),
            Msg::Info(s) => self.info(s),
            Msg::Err(s) => self.error(s),
            Msg::Reload => self.reload(),
            Msg::Liked(v) => {
                for (u, on) in v {
                    if on {
                        self.liked.insert(u);
                    }
                }
            }
            Msg::Meta(e) => {
                self.meta.insert(e.uri.clone(), e);
                self.fill_item();
                self.publish();
            }
            Msg::Art { url, img } => {
                if url == self.art.url {
                    self.art.img = img;
                    self.art.scaled = None;
                }
            }
            Msg::Playlists(items) => {
                if let Modal::Picker { items: slot, .. } = &mut self.modal {
                    *slot = Some(items);
                }
            }
        }
    }

    // ---------- navigation ----------

    fn push(&mut self, f: Frame) {
        match self.screen {
            Screen::Search => self.search.push(f),
            _ => {
                self.screen = Screen::Browse;
                self.browse.push(f)
            }
        }
        self.load(false);
    }

    fn back(&mut self) {
        match self.screen {
            Screen::Browse if self.browse.len() > 1 => {
                self.browse.pop();
            }
            Screen::Search if self.search.len() > 1 => {
                self.search.pop();
            }
            _ => {}
        }
    }

    fn open_selected(&mut self) {
        let Some(e) = self.cur().selected().cloned() else { return };
        let (title, src) = match e.kind {
            Kind::Menu => match e.menu.clone() {
                Some(s) => (e.name.clone(), s),
                None => return,
            },
            Kind::Album => (
                e.name.clone(),
                Source::AlbumTracks { id: e.id.clone(), uri: e.uri.clone(), name: e.name.clone() },
            ),
            // Since Feb 2026 the Web API only lists tracks of playlists you own or collaborate on.
            Kind::Playlist if !e.owned => {
                self.play_container();
                return;
            }
            Kind::Playlist => (
                e.name.clone(),
                Source::PlaylistItems { id: e.id.clone(), uri: e.uri.clone(), owned: e.owned },
            ),
            Kind::Artist => (e.name.clone(), Source::ArtistAlbums { id: e.id.clone() }),
            Kind::Track => return,
        };
        self.push(Frame::new(title, src));
    }

    fn activate(&mut self) {
        let is_track = self.cur().selected().map(|e| e.kind == Kind::Track).unwrap_or(false);
        if is_track {
            self.play_selected();
        } else {
            self.open_selected();
        }
    }

    // ---------- playback ----------

    fn play_selected(&mut self) {
        if self.screen == Screen::Queue {
            self.skip_to_queued();
            return;
        }
        let device = self.player.device_name.clone();
        let f = self.cur();
        let Some(e) = f.selected().cloned() else { return };
        let req = match &f.source {
            Source::AlbumTracks { uri, .. } | Source::PlaylistItems { uri, .. } => {
                PlayReq::Context { uri: uri.clone(), offset_uri: Some(e.uri.clone()) }
            }
            _ => PlayReq::Uris(
                f.entries.iter().skip(f.sel).filter(|x| x.kind == Kind::Track).take(100).map(|x| x.uri.clone()).collect(),
            ),
        };
        let liked = matches!(f.source, Source::Liked);
        self.send(cmd("activate"));
        self.resume_at = Some(Instant::now() + Duration::from_secs(2));
        let api = self.api.clone();
        let ws = self.ws.clone();
        let name = format!("{} - {}", e.artist, e.name);
        self.spawn(async move {
            // Liked Songs: play the whole collection starting at this track, so playback
            // continues past what is loaded; fall back to the loaded URIs.
            if liked {
                if let Ok(uri) = api.liked_uri().await {
                    let ctx = PlayReq::Context { uri, offset_uri: Some(e.uri.clone()) };
                    if api.play(&device, &ctx).await.is_ok() {
                        return Ok((String::new(), false));
                    }
                }
            }
            if let Err(err) = api.play(&device, &req).await {
                let _ = ws.send(cmd_with("play", json!({"uri": e.uri})));
                return Ok((format!("Playing {name} (single track; context play failed: {err})"), false));
            }
            Ok((String::new(), false))
        });
    }

    /// Jump to the selected queue entry without replacing the queue. Soloist has no
    /// "skip to" command, so skip forward / back once per entry between it and the playing one.
    fn skip_to_queued(&mut self) {
        let Some(e) = self.queue.selected().cloned() else { return };
        let Some(cur) = self.queue_cur else {
            self.error("Nothing is playing");
            return;
        };
        let sel = self.queue.sel;
        if sel == cur {
            self.send(cmd_with("seek", json!({"position_ms": 0})));
            return;
        }
        let (c, mut n) = if sel > cur { ("skip_next", sel - cur) } else { ("skip_prev", cur - sel) };
        // past the first seconds, skip_prev restarts the current track instead of going back
        if c == "skip_prev" && self.player.position_ms() > 3000 {
            n += 1;
        }
        for _ in 0..n {
            self.send(cmd(c));
        }
        self.info(format!("Skipping to {} - {}", e.artist, e.name));
    }

    fn play_container(&mut self) {
        let device = self.player.device_name.clone();
        let f = self.cur();
        let in_liked = matches!(f.source, Source::Liked);
        let Some(e) = f.selected().cloned() else {
            if in_liked {
                self.play_liked();
            }
            return;
        };
        if in_liked || matches!(e.menu, Some(Source::Liked)) {
            self.play_liked();
            return;
        }
        if !matches!(e.kind, Kind::Album | Kind::Playlist | Kind::Artist) {
            self.info("P plays an album, playlist, artist or Liked Songs");
            return;
        }
        self.send(cmd("activate"));
        self.resume_at = Some(Instant::now() + Duration::from_secs(2));
        let api = self.api.clone();
        let ws = self.ws.clone();
        self.spawn(async move {
            let req = PlayReq::Context { uri: e.uri.clone(), offset_uri: None };
            if api.play(&device, &req).await.is_err() {
                let _ = ws.send(cmd_with("play", json!({"uri": e.uri})));
            }
            let note = if e.kind == Kind::Playlist && !e.owned {
                " (read-only: Spotify does not let apps list tracks of playlists you don't own)"
            } else {
                ""
            };
            Ok((format!("Playing {}{note}", e.name), false))
        });
    }

    /// Play the whole Liked Songs collection from the top.
    fn play_liked(&mut self) {
        let device = self.player.device_name.clone();
        self.send(cmd("activate"));
        self.resume_at = Some(Instant::now() + Duration::from_secs(2));
        let api = self.api.clone();
        self.spawn(async move {
            let uri = api.liked_uri().await?;
            api.play(&device, &PlayReq::Context { uri, offset_uri: None }).await?;
            Ok(("Playing Liked Songs".into(), false))
        });
    }

    fn toggle_pause(&mut self) {
        match self.player.status {
            Status::Playing | Status::Buffering => self.send(cmd("pause")),
            _ => self.send(cmd("play")),
        }
    }

    fn seek_by(&mut self, delta: i64) {
        let d = self.player.duration_ms() as i64;
        let target = (self.player.position_ms() as i64 + delta).clamp(0, d.max(0));
        self.send(cmd_with("seek", json!({"position_ms": target})));
    }

    fn set_volume(&mut self, delta: i32) {
        let v = (self.player.volume as i32 + delta).clamp(0, 100);
        self.send(cmd_with("set_volume", json!({"volume": v})));
    }

    fn cycle_repeat(&mut self) {
        let next = match self.player.repeat {
            Repeat::Off => Repeat::Context,
            Repeat::Context => Repeat::Track,
            Repeat::Track => Repeat::Off,
        };
        for c in repeat_cmds(next) {
            self.send(c);
        }
        self.player.repeat = next;
        self.publish();
    }

    // ---------- library / playlist management ----------

    fn toggle_like(&mut self) {
        let Some(e) = self.cur().selected().cloned() else { return };
        if e.kind == Kind::Menu {
            return;
        }
        let add = !(e.kind == Kind::Track && self.liked.contains(&e.uri));
        if e.kind == Kind::Track {
            if add {
                self.liked.insert(e.uri.clone());
            } else {
                self.liked.remove(&e.uri);
            }
        }
        let api = self.api.clone();
        self.spawn(async move {
            api.library(add, std::slice::from_ref(&e.uri)).await?;
            Ok((format!("{} {}", if add { "Saved" } else { "Removed" }, e.name), false))
        });
    }

    fn remove_selected(&mut self) {
        let f = self.cur();
        let Some(e) = f.selected().cloned() else { return };
        let src = f.source.clone();
        match (&src, e.kind) {
            (Source::PlaylistItems { id, owned: true, .. }, Kind::Track) => {
                self.modal = Modal::Confirm {
                    text: format!("Remove '{}' from this playlist?", e.name),
                    action: ConfirmAction::RemoveTrack { playlist_id: id.clone(), uri: e.uri },
                };
            }
            (Source::PlaylistItems { .. }, _) => self.error("Playlist is not yours to edit"),
            (Source::Playlists, Kind::Playlist) | (Source::Search { .. }, Kind::Playlist) => {
                self.modal = Modal::Confirm {
                    text: format!("Delete (unfollow) playlist '{}'?", e.name),
                    action: ConfirmAction::DeletePlaylist { uri: e.uri },
                };
            }
            (Source::Liked | Source::Albums | Source::Artists, _) => {
                let api = self.api.clone();
                self.spawn(async move {
                    api.library(false, std::slice::from_ref(&e.uri)).await?;
                    Ok((format!("Removed {}", e.name), true))
                });
            }
            _ => self.error("Nothing to remove here"),
        }
    }

    fn confirmed(&mut self, action: ConfirmAction) {
        let api = self.api.clone();
        match action {
            ConfirmAction::DeletePlaylist { uri } => self.spawn(async move {
                api.library(false, &[uri]).await?;
                Ok(("Playlist deleted".into(), true))
            }),
            ConfirmAction::RemoveTrack { playlist_id, uri } => self.spawn(async move {
                api.remove_from_playlist(&playlist_id, &uri).await?;
                Ok(("Removed from playlist".into(), true))
            }),
        }
    }

    fn open_picker(&mut self) {
        let Some(e) = self.cur().selected().cloned() else { return };
        if e.kind != Kind::Track {
            self.info("Select a song to add to a playlist");
            return;
        }
        self.modal = Modal::Picker { uris: vec![e.uri], items: None, sel: 0 };
        let api = self.api.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            match api.owned_playlists().await {
                Ok(p) => {
                    let _ = tx.send(Msg::Playlists(p));
                }
                Err(e) => {
                    let _ = tx.send(Msg::Err(format!("{e:#}")));
                    let _ = tx.send(Msg::Playlists(Vec::new()));
                }
            }
        });
    }

    fn move_track(&mut self, down: bool) {
        let f = self.cur();
        let Source::PlaylistItems { id, owned: true, .. } = f.source.clone() else {
            return;
        };
        let n = f.entries.len();
        let from = f.sel;
        if (down && from + 1 >= n) || (!down && from == 0) || f.next.is_some() {
            return;
        }
        let (to, before) = if down { (from + 1, from + 2) } else { (from - 1, from - 1) };
        f.entries.swap(from, to);
        f.sel = to;
        let api = self.api.clone();
        self.spawn(async move {
            api.move_in_playlist(&id, from, before).await?;
            Ok((String::new(), false))
        });
    }

    // ---------- input ----------

    pub fn on_mouse(&mut self, m: MouseEvent) {
        match m.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                let r = self.progress_rect;
                let d = self.player.duration_ms();
                if d > 0 && r.width > 0 && m.row == r.y && m.column >= r.x && m.column < r.x + r.width {
                    let frac = (m.column - r.x) as f64 / r.width as f64;
                    self.send(cmd_with("seek", json!({"position_ms": (frac * d as f64) as u64})));
                }
            }
            MouseEventKind::ScrollDown => self.cur().move_sel(3),
            MouseEventKind::ScrollUp => self.cur().move_sel(-3),
            _ => {}
        }
        self.maybe_more();
    }

    fn maybe_more(&mut self) {
        let Some(f) = self.cur_ref() else { return };
        if f.next.is_some() && !f.loading && f.sel + 10 >= f.entries.len() {
            self.load(true);
        }
    }

    pub fn on_key(&mut self, k: KeyEvent) {
        if !matches!(self.modal, Modal::None) {
            self.on_modal_key(k);
            return;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let page = self.body_height.max(2) as isize - 1;
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('c') if ctrl => self.quit = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.modal = Modal::Help,
            KeyCode::Char('1') => {
                self.screen = Screen::Queue;
                self.rebuild_queue();
                self.snap_queue_to_current();
            }
            KeyCode::Char('2') => self.screen = Screen::Browse,
            KeyCode::Char('3') => self.screen = Screen::Search,
            KeyCode::Char('4') => self.screen = Screen::Visualizer,
            KeyCode::Char('v') if self.screen == Screen::Visualizer => self.viz_wave = !self.viz_wave,
            KeyCode::Char('/') => {
                self.modal = Modal::Input { title: "Search Spotify".into(), buf: self.search_q.clone(), action: InputAction::Search }
            }
            KeyCode::Char('F') => {
                self.modal = Modal::Input { title: "Find in this list".into(), buf: self.find.clone(), action: InputAction::Find }
            }
            KeyCode::Char(']') => {
                let s = self.cur().sel + 1;
                self.find_step(s, true);
            }
            KeyCode::Char('[') => match self.cur().sel.checked_sub(1) {
                Some(s) => self.find_step(s, false),
                None => self.info("No earlier match"),
            },
            KeyCode::Char('j') | KeyCode::Down => self.cur().move_sel(1),
            KeyCode::Char('k') | KeyCode::Up => self.cur().move_sel(-1),
            KeyCode::PageDown | KeyCode::Char('d') if ctrl || k.code == KeyCode::PageDown => self.cur().move_sel(page),
            KeyCode::PageUp | KeyCode::Char('u') if ctrl || k.code == KeyCode::PageUp => self.cur().move_sel(-page),
            KeyCode::Home | KeyCode::Char('g') => self.cur().sel = 0,
            KeyCode::End | KeyCode::Char('G') => {
                let n = self.cur().entries.len();
                self.cur().sel = n.saturating_sub(1);
            }
            KeyCode::Enter => self.activate(),
            KeyCode::Right | KeyCode::Char('l') => self.open_selected(),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::Backspace => self.back(),
            KeyCode::Tab | KeyCode::BackTab if self.screen == Screen::Search && self.search.len() <= 1 => {
                let kinds = Kind::SEARCH;
                let i = kinds.iter().position(|x| *x == self.search_kind).unwrap_or(0);
                let n = kinds.len();
                self.search_kind = kinds[if k.code == KeyCode::Tab { (i + 1) % n } else { (i + n - 1) % n }];
                self.run_search();
            }
            KeyCode::Char('p') => self.toggle_pause(),
            KeyCode::Char('s') => {
                self.send(cmd("pause"));
                self.send(cmd_with("seek", json!({"position_ms": 0})));
            }
            KeyCode::Char('>') => self.send(cmd("skip_next")),
            KeyCode::Char('<') => self.send(cmd("skip_prev")),
            KeyCode::Char('f') => self.seek_by(10_000),
            KeyCode::Char('b') => self.seek_by(-10_000),
            KeyCode::Char('+') | KeyCode::Char('=') => self.set_volume(5),
            KeyCode::Char('-') => self.set_volume(-5),
            KeyCode::Char('z') => {
                let on = !self.player.shuffle;
                self.player.shuffle = on;
                self.send(cmd_with("set_shuffle", json!({"enabled": on})));
                self.publish();
            }
            KeyCode::Char('r') => self.cycle_repeat(),
            KeyCode::Char(' ') => {
                if let Some(e) = self.cur().selected().cloned() {
                    if e.kind == Kind::Track {
                        self.send(cmd_with("add_to_queue", json!({"uri": e.uri})));
                        self.info(format!("Queued {}", e.name));
                    } else {
                        self.info("Space queues a song; P plays a whole album/playlist");
                    }
                }
            }
            KeyCode::Char('P') => self.play_container(),
            KeyCode::Char('L') => self.toggle_like(),
            KeyCode::Char('a') => self.open_picker(),
            KeyCode::Char('d') => self.remove_selected(),
            KeyCode::Char('n') => {
                self.modal = Modal::Input { title: "New playlist name".into(), buf: String::new(), action: InputAction::NewPlaylist { add_uris: vec![] } }
            }
            KeyCode::Char('R') => {
                if let Some(e) = self.cur().selected().cloned() {
                    if e.kind == Kind::Playlist && e.owned {
                        self.modal = Modal::Input { title: "Rename playlist".into(), buf: e.name, action: InputAction::Rename { id: e.id } };
                    } else {
                        self.info("Select one of your playlists to rename");
                    }
                }
            }
            KeyCode::Char('J') => self.move_track(true),
            KeyCode::Char('K') => self.move_track(false),
            KeyCode::Char('u') => self.reload(),
            _ => {}
        }
        self.maybe_more();
    }

    /// Move the cursor to the next (or previous) entry of the current list matching the find text,
    /// loading further pages when searching forward past the loaded entries.
    fn find_step(&mut self, start: usize, forward: bool) {
        let pat = self.find.clone();
        if pat.is_empty() {
            self.info("Press F to enter a find text");
            return;
        }
        let f = self.cur();
        let hit = if forward {
            (start..f.entries.len()).find(|&i| entry_matches(&f.entries[i], &pat))
        } else {
            (0..=start.min(f.entries.len().saturating_sub(1))).rev().find(|&i| entry_matches(&f.entries[i], &pat))
        };
        let more = f.next.is_some();
        let loaded = f.entries.len();
        match hit {
            Some(i) => {
                f.sel = i;
                self.finding = false;
            }
            None if forward && more => {
                self.finding = true;
                self.find_resume = loaded;
                self.info(format!("Looking for '{pat}'..."));
                self.load(true);
            }
            None => {
                self.finding = false;
                self.info(format!("No more matches for '{pat}'"));
            }
        }
    }

    fn run_search(&mut self) {
        if self.search_q.trim().is_empty() {
            return;
        }
        self.screen = Screen::Search;
        self.search.clear();
        self.search.push(Frame::new(
            format!("Search: {}", self.search_q),
            Source::Search { q: self.search_q.clone(), kind: self.search_kind },
        ));
        self.load(false);
    }

    fn on_modal_key(&mut self, k: KeyEvent) {
        let modal = std::mem::replace(&mut self.modal, Modal::None);
        match modal {
            Modal::None => {}
            Modal::Help => {} // any key closes
            Modal::Input { title, mut buf, action } => match k.code {
                KeyCode::Esc => {}
                KeyCode::Enter => self.submit_input(buf, action),
                KeyCode::Backspace => {
                    buf.pop();
                    self.modal = Modal::Input { title, buf, action };
                }
                KeyCode::Char(c) if !k.modifiers.contains(KeyModifiers::CONTROL) => {
                    buf.push(c);
                    self.modal = Modal::Input { title, buf, action };
                }
                _ => self.modal = Modal::Input { title, buf, action },
            },
            Modal::Confirm { text, action } => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.confirmed(action),
                KeyCode::Char('n') | KeyCode::Esc | KeyCode::Char('q') => {}
                _ => self.modal = Modal::Confirm { text, action },
            },
            Modal::Picker { uris, items, mut sel } => {
                let len = items.as_ref().map(|i| i.len() + 1).unwrap_or(0);
                match k.code {
                    KeyCode::Esc | KeyCode::Char('q') => {}
                    KeyCode::Down | KeyCode::Char('j') => {
                        sel = (sel + 1).min(len.saturating_sub(1));
                        self.modal = Modal::Picker { uris, items, sel };
                    }
                    KeyCode::Up | KeyCode::Char('k') => {
                        sel = sel.saturating_sub(1);
                        self.modal = Modal::Picker { uris, items, sel };
                    }
                    KeyCode::Enter if items.is_some() => {
                        if sel == 0 {
                            self.modal = Modal::Input {
                                title: "New playlist name".into(),
                                buf: String::new(),
                                action: InputAction::NewPlaylist { add_uris: uris },
                            };
                        } else if let Some(p) = items.as_ref().and_then(|i| i.get(sel - 1)).cloned() {
                            let api = self.api.clone();
                            self.spawn(async move {
                                api.add_to_playlist(&p.id, &uris).await?;
                                Ok((format!("Added to {}", p.name), false))
                            });
                        }
                    }
                    _ => self.modal = Modal::Picker { uris, items, sel },
                }
            }
        }
    }

    fn submit_input(&mut self, buf: String, action: InputAction) {
        let text = buf.trim().to_string();
        if text.is_empty() {
            return;
        }
        let api = self.api.clone();
        match action {
            InputAction::Search => {
                self.search_q = text;
                self.run_search();
            }
            InputAction::Find => {
                self.find = text.to_lowercase();
                let s = self.cur().sel;
                self.find_step(s, true);
            }
            InputAction::NewPlaylist { add_uris } => self.spawn(async move {
                let p = api.create_playlist(&text).await?;
                if !add_uris.is_empty() {
                    api.add_to_playlist(&p.id, &add_uris).await?;
                }
                Ok((format!("Created playlist {}", p.name), true))
            }),
            InputAction::Rename { id } => self.spawn(async move {
                api.rename_playlist(&id, &text).await?;
                Ok((format!("Renamed to {text}"), true))
            }),
        }
    }

    pub fn expire_status(&mut self) {
        // Web API play can leave Soloist loaded but paused: nudge it once.
        if let Some(at) = self.resume_at {
            if Instant::now() >= at {
                self.resume_at = None;
                if self.player.status == Status::Paused {
                    self.send(cmd("play"));
                }
            }
        }
        if let Some((_, _, at)) = &self.status {
            if at.elapsed() > Duration::from_secs(6) {
                self.status = None;
            }
        }
    }
}

fn entry_matches(e: &Entry, pat_lower: &str) -> bool {
    [&e.name, &e.artist, &e.album].iter().any(|s| s.to_lowercase().contains(pat_lower))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::Auth;

    fn app() -> App {
        std::env::set_var("XDG_DATA_HOME", std::env::temp_dir().join("ncspcpp-test"));
        let http = reqwest::Client::new();
        let auth = Arc::new(Auth::new("x".into(), 1, http.clone()).unwrap());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (ws, _wrx) = tokio::sync::mpsc::unbounded_channel();
        App::new(Arc::new(Api::new(http, auth)), tx, ws, "dev".into(), "127.0.0.1:1".into())
    }

    fn playlist(name: &str) -> Entry {
        parse_playlist(&json!({"uri": format!("spotify:playlist:{name}"), "id": name, "name": name, "owner": {"id": "me"}}), "me").unwrap()
    }

    #[tokio::test]
    async fn find_jumps_forwards_and_backwards_case_insensitively() {
        let mut a = app();
        a.browse.last_mut().unwrap().entries = ["Rock", "Jazz Classics", "Lo-fi", "jazz night"].map(playlist).to_vec();
        a.find = "jazz".into();
        a.find_step(0, true);
        assert_eq!(a.cur().sel, 1);
        a.find_step(2, true);
        assert_eq!(a.cur().sel, 3);
        a.find_step(2, false);
        assert_eq!(a.cur().sel, 1);
        a.find_step(4, true); // nothing after the last match, no more pages
        assert_eq!(a.cur().sel, 1);
        assert!(!a.finding);
    }

    #[tokio::test]
    async fn find_loads_next_page_when_no_match_yet() {
        let mut a = app();
        let f = a.browse.last_mut().unwrap();
        f.entries = ["Rock", "Pop"].map(playlist).to_vec();
        f.source = Source::Liked; // any fetchable source
        f.next = Some("https://invalid.example/next".into());
        a.find = "jazz".into();
        a.find_step(0, true);
        assert!(a.finding);
        assert_eq!(a.find_resume, 2);
        // the next page arrives with a match
        let req = a.cur().req;
        let page = Page { entries: vec![playlist("Late Jazz")], next: None };
        a.on_page(req, true, Ok(page));
        assert_eq!(a.cur().sel, 2);
        assert!(!a.finding);
    }
}
