//! Soloist WebSocket client and playback state.

use crate::app::Msg;
use crate::model::*;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message;

/// Append to ~/.local/share/ncspcpp/debug.log when NCSPCPP_DEBUG is set.
pub fn debug_log(dir: &str, line: &str) {
    if std::env::var_os("NCSPCPP_DEBUG").is_none() {
        return;
    }
    if let Ok(d) = crate::config::data_dir() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(d.join("debug.log")) {
            let _ = writeln!(f, "{dir} {line}");
        }
    }
}

pub fn cmd(name: &str) -> Value {
    json!({"type": "command", "command": name})
}

/// Upcoming entries to ask for. Soloist's unsolicited `queue_changed` broadcasts are capped at 10;
/// `get_queue` with a limit returns more (0 = everything, which can be a whole Liked Songs library).
pub const QUEUE_LIMIT: u64 = 500;

pub fn get_queue() -> Value {
    cmd_with("get_queue", json!({"limit": QUEUE_LIMIT}))
}

pub fn cmd_with(name: &str, extra: Value) -> Value {
    let mut v = cmd(name);
    if let (Some(o), Some(e)) = (v.as_object_mut(), extra.as_object()) {
        o.extend(e.clone());
    }
    v
}

/// Connects (and reconnects) to Soloist; forwards events as `Msg::Player` and sends queued commands.
pub fn spawn(addr: String, tx: UnboundedSender<Msg>, mut cmds: UnboundedReceiver<Value>) {
    tokio::spawn(async move {
        let url = format!("ws://{addr}");
        loop {
            match tokio_tungstenite::connect_async(&url).await {
                Ok((ws, _)) => {
                    let _ = tx.send(Msg::PlayerConn(true));
                    let (mut sink, mut stream) = ws.split();
                    let _ = sink.send(Message::text(cmd("get_auth_state").to_string())).await;
                    let _ = sink.send(Message::text(cmd("get_state").to_string())).await;
                    // get_state does not include the queue: ask for it so it survives an app restart
                    let _ = sink.send(Message::text(get_queue().to_string())).await;
                    loop {
                        tokio::select! {
                            frame = stream.next() => match frame {
                                Some(Ok(Message::Text(t))) => {
                                    debug_log("<-", &t);
                                    if let Ok(v) = serde_json::from_str::<Value>(&t) {
                                        let _ = tx.send(Msg::Player(v));
                                    }
                                }
                                Some(Ok(Message::Ping(p))) => { let _ = sink.send(Message::Pong(p)).await; }
                                Some(Ok(_)) => {}
                                _ => break,
                            },
                            c = cmds.recv() => match c {
                                Some(c) => { debug_log("->", &c.to_string()); if sink.send(Message::text(c.to_string())).await.is_err() { break; } }
                                None => return,
                            },
                        }
                    }
                    let _ = tx.send(Msg::PlayerConn(false));
                }
                Err(_) => {
                    let _ = tx.send(Msg::PlayerConn(false));
                }
            }
            // Drop commands issued while disconnected so they don't replay later.
            while cmds.try_recv().is_ok() {}
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Status {
    Idle,
    Playing,
    Paused,
    Buffering,
}

/// Commands that put Soloist into a repeat mode (order matters: clear the other mode first).
pub fn repeat_cmds(r: Repeat) -> Vec<Value> {
    let ctx = |on: bool| cmd_with("set_repeat_context", json!({"enabled": on}));
    let track = |on: bool| cmd_with("set_repeat_track", json!({"enabled": on}));
    match r {
        Repeat::Off => vec![track(false), ctx(false)],
        Repeat::Context => vec![track(false), ctx(true)],
        Repeat::Track => vec![ctx(false), track(true)],
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Repeat {
    Off,
    Context,
    Track,
}

#[derive(Clone)]
pub struct PlayerState {
    pub connected: bool,
    pub logged_in: bool,
    pub device_name: String,
    pub status: Status,
    pub item: Option<Entry>,
    pub context: String,
    pub volume: u8,
    pub shuffle: bool,
    pub repeat: Repeat,
    pub queue: Vec<Entry>,
    /// Already played, most recent first (as Soloist sends it).
    pub previous: Vec<Entry>,
    base_ms: u64,
    base_at: Instant,
    speed: f64,
}

impl PlayerState {
    pub fn new(device_name: String) -> Self {
        PlayerState {
            connected: false,
            logged_in: false,
            device_name,
            status: Status::Idle,
            item: None,
            context: String::new(),
            volume: 0,
            shuffle: false,
            repeat: Repeat::Off,
            queue: Vec::new(),
            previous: Vec::new(),
            base_ms: 0,
            base_at: Instant::now(),
            speed: 0.0,
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.item.as_ref().map(|i| i.duration_ms).unwrap_or(0)
    }

    pub fn position_ms(&self) -> u64 {
        let moving = matches!(self.status, Status::Playing) && self.speed > 0.0;
        let elapsed = if moving { (self.base_at.elapsed().as_millis() as f64 * self.speed) as u64 } else { 0 };
        let p = self.base_ms + elapsed;
        match self.duration_ms() {
            0 => p,
            d => p.min(d),
        }
    }

    fn set_position(&mut self, p: &Value) {
        let ms = p.get("position_ms").and_then(Value::as_u64).unwrap_or(0);
        let speed = p.get("speed").and_then(Value::as_f64).unwrap_or(1.0);
        // Account for the time between the server's timestamp and now.
        let age = p
            .get("timestamp_ms")
            .and_then(Value::as_u64)
            .map(|ts| {
                let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(ts);
                now.saturating_sub(ts).min(2_000)
            })
            .unwrap_or(0);
        self.base_ms = ms + (age as f64 * speed) as u64;
        self.base_at = Instant::now();
        self.speed = speed;
    }

    fn set_status(&mut self, s: &str) {
        self.status = match s {
            "playing" => Status::Playing,
            "paused" => Status::Paused,
            "buffering" => Status::Buffering,
            _ => Status::Idle,
        };
        // Freeze/unfreeze the interpolated position at the current value.
        let now = self.position_ms();
        self.base_ms = now;
        self.base_at = Instant::now();
        if self.speed == 0.0 && self.status == Status::Playing {
            self.speed = 1.0;
        }
    }

    fn set_options(&mut self, o: &Value) {
        if let Some(s) = o.get("shuffle").and_then(Value::as_bool) {
            self.shuffle = s;
        }
        if let Some(r) = o.get("repeat").and_then(Value::as_str) {
            self.repeat = match r {
                "context" => Repeat::Context,
                "track" => Repeat::Track,
                _ => Repeat::Off,
            };
        }
    }

    /// Returns true when the queue changed.
    pub fn apply(&mut self, v: &Value) -> bool {
        let Some(t) = v.get("type").and_then(Value::as_str) else { return false };
        match t {
            "auth_state" => {
                self.logged_in = v.get("logged_in").and_then(Value::as_bool).unwrap_or(false);
                if let Some(n) = v.get("device_name").and_then(Value::as_str) {
                    self.device_name = n.to_string();
                }
            }
            "playback_state" => {
                if let Some(s) = v.get("status").and_then(Value::as_str) {
                    self.status = match s {
                        "playing" => Status::Playing,
                        "paused" => Status::Paused,
                        "buffering" => Status::Buffering,
                        _ => Status::Idle,
                    };
                }
                self.item = v.get("item").and_then(parse_entity);
                self.context = v.get("context").and_then(parse_entity).map(|e| e.name).unwrap_or_default();
                if let Some(p) = v.get("position") {
                    self.set_position(p);
                }
                if let Some(vol) = v.get("volume").and_then(Value::as_u64) {
                    self.volume = vol.min(100) as u8;
                }
                if let Some(o) = v.get("options") {
                    self.set_options(o);
                }
            }
            "track_changed" => {
                self.item = v.get("item").and_then(parse_entity);
                self.base_ms = 0;
                self.base_at = Instant::now();
            }
            "playback_changed" => {
                if let Some(s) = v.get("status").and_then(Value::as_str) {
                    self.set_status(s);
                }
            }
            "volume_changed" => {
                if let Some(vol) = v.get("volume").and_then(Value::as_u64) {
                    self.volume = vol.min(100) as u8;
                }
            }
            "context_changed" => {
                self.context = v.get("context").and_then(parse_entity).map(|e| e.name).unwrap_or_default();
            }
            "options_changed" => {
                if let Some(o) = v.get("options") {
                    self.set_options(o);
                }
            }
            "position_sync" => {
                if let Some(p) = v.get("position") {
                    self.set_position(p);
                }
            }
            "queue_changed" => {
                let list = |k: &str| {
                    v.get(k)
                        .and_then(Value::as_array)
                        .map(|a| a.iter().filter_map(|q| q.get("item").and_then(parse_entity)).collect())
                        .unwrap_or_default()
                };
                self.queue = list("upcoming");
                self.previous = list("previous");
                return true;
            }
            _ => {}
        }
        false
    }
}

fn name_of(e: &Value) -> Option<&str> {
    e.pointer("/decorations/identity/name").and_then(Value::as_str)
}

/// Soloist "entity" envelope -> display entry.
pub fn parse_entity(e: &Value) -> Option<Entry> {
    if !e.is_object() {
        return None;
    }
    let uri = e.get("uri").and_then(Value::as_str).unwrap_or("").to_string();
    let name = name_of(e).unwrap_or("").to_string();
    if uri.is_empty() && name.is_empty() {
        return None;
    }
    let names = |ptr: &str| {
        e.pointer(ptr)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|c| name_of(c).or_else(|| c.get("name").and_then(Value::as_str))).collect::<Vec<_>>().join(", "))
            .unwrap_or_default()
    };
    let mut artist = names("/decorations/creators");
    if artist.is_empty() {
        artist = names("/decorations/parent/entity/decorations/creators");
    }
    if artist.is_empty() {
        artist = names("/artists");
    }
    let album = e
        .pointer("/decorations/parent/entity")
        .and_then(name_of)
        .unwrap_or("")
        .to_string();
    let duration_ms = e.pointer("/decorations/playback/duration_ms").and_then(Value::as_u64).unwrap_or(0);
    let kind = match e.get("entity_type").and_then(Value::as_str) {
        Some("album") => Kind::Album,
        Some("artist") => Kind::Artist,
        Some("playlist") => Kind::Playlist,
        _ => Kind::Track,
    };
    let art = e
        .pointer("/decorations/visual_identity/cover")
        .and_then(Value::as_array)
        .and_then(|c| {
            ["large", "default", "xlarge", "small"]
                .iter()
                .find_map(|size| c.iter().find(|x| x.get("size").and_then(Value::as_str) == Some(size)))
                .or_else(|| c.first())
        })
        .and_then(|c| c.get("url").and_then(Value::as_str))
        .unwrap_or("")
        .to_string();
    Some(Entry { kind, uri, id: String::new(), name, artist, album, duration_ms, info: String::new(), owned: false, menu: None, art })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_item() -> Value {
        json!({"uri":"spotify:track:1","entity_type":"track","decorations":{
            "identity":{"name":"Song"},
            "creators":[{"uri":"spotify:artist:1","entity_type":"artist","decorations":{"identity":{"name":"Art"}}}],
            "parent":{"entity":{"uri":"spotify:album:1","entity_type":"album","decorations":{"identity":{"name":"Alb"}}}},
            "playback":{"duration_ms":180000}}})
    }

    #[test]
    fn entity_parses() {
        let e = parse_entity(&sample_item()).unwrap();
        assert_eq!((e.name.as_str(), e.artist.as_str(), e.album.as_str(), e.duration_ms), ("Song", "Art", "Alb", 180000));
    }

    #[test]
    fn state_machine() {
        let mut p = PlayerState::new("x".into());
        p.apply(&json!({"type":"playback_state","status":"playing","item":sample_item(),"volume":40,
            "position":{"position_ms":1000,"timestamp_ms":0,"speed":1.0},
            "options":{"shuffle":true,"repeat":"context"}}));
        assert_eq!(p.status, Status::Playing);
        assert_eq!((p.volume, p.shuffle, p.repeat), (40, true, Repeat::Context));
        assert!(p.position_ms() >= 1000);
        p.apply(&json!({"type":"playback_changed","status":"paused"}));
        let a = p.position_ms();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(a, p.position_ms());
        assert!(p.apply(&json!({"type":"queue_changed","upcoming":[{"uid":"1","item":sample_item()}]})));
        assert_eq!(p.queue.len(), 1);
    }
}
