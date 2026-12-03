//! MPRIS (org.mpris.MediaPlayer2) service so `playerctl`, media keys and desktop widgets work.
//!
//! Reads a snapshot of the player state from a watch channel; control calls are translated
//! into Soloist WebSocket commands.

use crate::model::Entry;
use crate::player::{cmd, cmd_with, repeat_cmds, PlayerState, Repeat, Status};
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, OwnedValue, Value as ZValue};
use zbus::{connection, interface};

const PATH: &str = "/org/mpris/MediaPlayer2";
const NO_TRACK: &str = "/org/mpris/MediaPlayer2/TrackList/NoTrack";

struct Root;

#[interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {}
    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }
    #[zbus(property)]
    fn identity(&self) -> String {
        "ncspcpp".into()
    }
    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        vec!["spotify".into()]
    }
    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        vec![]
    }
}

struct Player {
    state: watch::Receiver<PlayerState>,
    ws: UnboundedSender<Value>,
}

impl Player {
    fn send(&self, v: Value) {
        let _ = self.ws.send(v);
    }

    fn snap(&self) -> PlayerState {
        self.state.borrow().clone()
    }
}

fn track_path(item: &Entry) -> String {
    let id: String = item.uri.rsplit(':').next().unwrap_or("").chars().filter(char::is_ascii_alphanumeric).collect();
    if id.is_empty() {
        NO_TRACK.to_string()
    } else {
        format!("/org/ncspcpp/track/{id}")
    }
}

fn status_str(s: Status) -> &'static str {
    match s {
        Status::Playing | Status::Buffering => "Playing",
        Status::Paused => "Paused",
        Status::Idle => "Stopped",
    }
}

fn loop_str(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => "None",
        Repeat::Context => "Playlist",
        Repeat::Track => "Track",
    }
}

fn metadata(item: Option<&Entry>) -> HashMap<String, OwnedValue> {
    let mut m: HashMap<String, OwnedValue> = HashMap::new();
    let Some(i) = item else { return m };
    let mut put = |k: &str, v: ZValue<'_>| {
        if let Ok(v) = OwnedValue::try_from(v) {
            m.insert(k.to_string(), v);
        }
    };
    if let Ok(p) = ObjectPath::try_from(track_path(i)) {
        put("mpris:trackid", ZValue::ObjectPath(p));
    }
    if i.duration_ms > 0 {
        put("mpris:length", ZValue::I64(i.duration_ms as i64 * 1000));
    }
    if !i.art.is_empty() {
        put("mpris:artUrl", ZValue::new(i.art.as_str()));
    }
    put("xesam:title", ZValue::new(i.name.as_str()));
    if !i.album.is_empty() {
        put("xesam:album", ZValue::new(i.album.as_str()));
    }
    if !i.artist.is_empty() {
        let artists: Vec<&str> = i.artist.split(", ").collect();
        put("xesam:artist", ZValue::new(artists));
    }
    if !i.uri.is_empty() {
        put("xesam:url", ZValue::new(i.uri.as_str()));
    }
    m
}

#[interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn play(&self) {
        self.send(cmd("play"));
    }
    fn pause(&self) {
        self.send(cmd("pause"));
    }
    fn play_pause(&self) {
        let playing = matches!(self.snap().status, Status::Playing | Status::Buffering);
        self.send(cmd(if playing { "pause" } else { "play" }));
    }
    fn stop(&self) {
        self.send(cmd("pause"));
        self.send(cmd_with("seek", json!({"position_ms": 0})));
    }
    fn next(&self) {
        self.send(cmd("skip_next"));
    }
    fn previous(&self) {
        self.send(cmd("skip_prev"));
    }
    /// Relative seek, microseconds.
    fn seek(&self, offset_us: i64) {
        let s = self.snap();
        let target = (s.position_ms() as i64 + offset_us / 1000).clamp(0, s.duration_ms().max(1) as i64);
        self.send(cmd_with("seek", json!({"position_ms": target})));
    }
    fn set_position(&self, track_id: ObjectPath<'_>, position_us: i64) {
        let s = self.snap();
        // Ignore stale requests for a track that is no longer playing.
        if s.item.as_ref().map(track_path).as_deref() == Some(track_id.as_str()) && position_us >= 0 {
            self.send(cmd_with("seek", json!({"position_ms": position_us / 1000})));
        }
    }
    fn open_uri(&self, uri: String) {
        if uri.starts_with("spotify:") {
            self.send(cmd_with("play", json!({"uri": uri})));
        }
    }

    #[zbus(property)]
    fn playback_status(&self) -> String {
        status_str(self.snap().status).into()
    }
    #[zbus(property)]
    fn loop_status(&self) -> String {
        loop_str(self.snap().repeat).into()
    }
    #[zbus(property)]
    fn set_loop_status(&mut self, v: String) -> zbus::Result<()> {
        let mode = match v.as_str() {
            "None" => Repeat::Off,
            "Playlist" => Repeat::Context,
            "Track" => Repeat::Track,
            other => return Err(zbus::Error::Failure(format!("invalid LoopStatus {other}"))),
        };
        for c in repeat_cmds(mode) {
            self.send(c);
        }
        Ok(())
    }
    #[zbus(property)]
    fn rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        1.0
    }
    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.snap().shuffle
    }
    #[zbus(property)]
    fn set_shuffle(&mut self, on: bool) {
        self.send(cmd_with("set_shuffle", json!({"enabled": on})));
    }
    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        metadata(self.snap().item.as_ref())
    }
    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.snap().volume as f64 / 100.0
    }
    #[zbus(property)]
    fn set_volume(&mut self, v: f64) {
        let pct = (v.clamp(0.0, 1.0) * 100.0).round() as u32;
        self.send(cmd_with("set_volume", json!({"volume": pct})));
    }
    /// Microseconds; read live, never signalled (per the MPRIS spec).
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.snap().position_ms() as i64 * 1000
    }
    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.snap().logged_in
    }
    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.snap().logged_in
    }
    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.snap().logged_in
    }
    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.snap().logged_in
    }
    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.snap().item.is_some()
    }
    #[zbus(property)]
    fn can_control(&self) -> bool {
        true
    }

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position_us: i64) -> zbus::Result<()>;
}

/// Registers `org.mpris.MediaPlayer2.ncspcpp` on the session bus and keeps properties in sync.
pub async fn run(state: watch::Receiver<PlayerState>, ws: UnboundedSender<Value>) -> zbus::Result<()> {
    let conn = connection::Builder::session()?
        .name("org.mpris.MediaPlayer2.ncspcpp")?
        .serve_at(PATH, Root)?
        .serve_at(PATH, Player { state: state.clone(), ws })?
        .build()
        .await?;
    let iface = conn.object_server().interface::<_, Player>(PATH).await?;

    let mut rx = state;
    let mut last = rx.borrow().clone();
    while rx.changed().await.is_ok() {
        let cur = rx.borrow_and_update().clone();
        let player = iface.get().await;
        let ctx = iface.signal_emitter();
        if status_str(cur.status) != status_str(last.status) {
            player.playback_status_changed(ctx).await?;
        }
        let key = |s: &PlayerState| s.item.as_ref().map(|i| (i.uri.clone(), i.name.clone(), i.art.clone(), i.duration_ms));
        if key(&cur) != key(&last) {
            player.metadata_changed(ctx).await?;
        }
        if cur.volume != last.volume {
            player.volume_changed(ctx).await?;
        }
        if cur.shuffle != last.shuffle {
            player.shuffle_changed(ctx).await?;
        }
        if cur.repeat != last.repeat {
            player.loop_status_changed(ctx).await?;
        }
        if cur.logged_in != last.logged_in {
            player.can_play_changed(ctx).await?;
            player.can_pause_changed(ctx).await?;
            player.can_go_next_changed(ctx).await?;
            player.can_go_previous_changed(ctx).await?;
        }
        if key(&cur) == key(&last) && cur.status == last.status {
            // Same track and state but the position anchor moved: the user (or Spotify) seeked.
            let jump = cur.position_ms() as i64 - last.position_ms() as i64;
            if jump.abs() > 1500 {
                Player::seeked(ctx, cur.position_ms() as i64 * 1000).await?;
            }
        }
        last = cur;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end over the real session bus; skipped when none is available.
    #[tokio::test]
    async fn serves_state_and_forwards_commands() {
        if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none() {
            return;
        }
        let (snap_tx, snap_rx) = watch::channel(PlayerState::new("dev".into()));
        let (ws_tx, mut ws_rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(run(snap_rx, ws_tx));

        let mut st = PlayerState::new("dev".into());
        st.apply(&json!({"type":"playback_state","status":"playing","volume":40,
            "item":{"uri":"spotify:track:abc123","entity_type":"track","decorations":{
                "identity":{"name":"Song"},"playback":{"duration_ms":180000},
                "creators":[{"decorations":{"identity":{"name":"Art"}}}]}},
            "position":{"position_ms":1000,"timestamp_ms":0,"speed":1.0}}));
        snap_tx.send_replace(st);

        let conn = zbus::Connection::session().await.unwrap();
        let mut proxy = None;
        for _ in 0..50 {
            if let Ok(p) = zbus::Proxy::new(&conn, "org.mpris.MediaPlayer2.ncspcpp", PATH, "org.mpris.MediaPlayer2.Player").await {
                if p.get_property::<String>("PlaybackStatus").await.is_ok() {
                    proxy = Some(p);
                    break;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        let proxy = proxy.expect("mpris service did not appear on the bus");
        assert_eq!(proxy.get_property::<String>("PlaybackStatus").await.unwrap(), "Playing");
        assert!((proxy.get_property::<f64>("Volume").await.unwrap() - 0.4).abs() < 1e-9);
        let md: HashMap<String, OwnedValue> = proxy.get_property("Metadata").await.unwrap();
        assert_eq!(String::try_from(md["xesam:title"].try_clone().unwrap()).unwrap(), "Song");
        assert_eq!(i64::try_from(md["mpris:length"].try_clone().unwrap()).unwrap(), 180_000_000);

        proxy.call_method("Pause", &()).await.unwrap();
        assert_eq!(ws_rx.recv().await.unwrap()["command"], "pause");
        proxy.call_method("Next", &()).await.unwrap();
        assert_eq!(ws_rx.recv().await.unwrap()["command"], "skip_next");
        proxy.set_property("Volume", 0.25f64).await.unwrap();
        let v = ws_rx.recv().await.unwrap();
        assert_eq!((v["command"].as_str().unwrap(), v["volume"].as_u64().unwrap()), ("set_volume", 25));
    }
}
