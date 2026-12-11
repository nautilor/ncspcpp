//! Spotify Web API client (library, search, playlists, context playback).
//!
//! Endpoint names follow the post-February-2026 API: `/playlists/{id}/items`,
//! `POST /me/playlists`, and `/me/library` for save/follow.

use crate::auth::Auth;
use crate::model::*;
use anyhow::{anyhow, bail, Result};
use reqwest::Method;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::sync::{Mutex, OnceCell};

const BASE: &str = "https://api.spotify.com/v1";

pub enum PlayReq {
    Context { uri: String, offset_uri: Option<String> },
    Uris(Vec<String>),
}

fn q50<'a>(extra: &[(&'a str, &str)]) -> Vec<(&'a str, String)> {
    let mut v = vec![("limit", "50".to_string())];
    v.extend(extra.iter().map(|(k, val)| (*k, val.to_string())));
    v
}

pub struct Api {
    http: reqwest::Client,
    auth: Arc<Auth>,
    me: OnceCell<String>,
    device: Mutex<Option<String>>,
}

impl Api {
    pub fn new(http: reqwest::Client, auth: Arc<Auth>) -> Api {
        Api { http, auth, me: OnceCell::new(), device: Mutex::new(None) }
    }

    pub fn http(&self) -> reqwest::Client {
        self.http.clone()
    }

    /// Single track details (used to complete items Soloist reports without artist / album).
    pub async fn track(&self, id: &str) -> Result<Entry> {
        let v = self.call(Method::GET, &format!("/tracks/{id}"), &[], None).await?;
        crate::model::parse_track(&v, "").ok_or_else(|| anyhow::anyhow!("not a track"))
    }

    pub async fn call(&self, method: Method, path: &str, query: &[(&str, String)], body: Option<Value>) -> Result<Value> {
        let url = if path.starts_with("http") { path.to_string() } else { format!("{BASE}{path}") };
        let method_name = method.to_string();
        let mut req = self.http.request(method, &url).bearer_auth(self.auth.access_token().await?);
        if !query.is_empty() {
            req = req.query(query);
        }
        if let Some(b) = body {
            req = req.json(&b);
        }
        let resp = req.send().await?;
        let status = resp.status();
        crate::player::debug_log("api", &format!("{} {} -> {}", method_name, url, status));
        let retry = resp.headers().get("retry-after").and_then(|v| v.to_str().ok()).map(str::to_string);
        let text = resp.text().await?;
        if status.is_success() {
            return Ok(serde_json::from_str(&text).unwrap_or(Value::Null));
        }
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.pointer("/error/message").and_then(Value::as_str).map(str::to_string))
            .unwrap_or_else(|| text.chars().take(200).collect());
        if status.as_u16() == 429 {
            bail!("rate limited, retry in {}s", retry.unwrap_or_else(|| "?".into()));
        }
        Err(anyhow!("{} {}: {}", status.as_u16(), path.split('?').next().unwrap_or(path), msg))
    }

    pub async fn me(&self) -> Result<String> {
        self.me
            .get_or_try_init(|| async {
                let v = self.call(Method::GET, "/me", &[], None).await?;
                Ok::<_, anyhow::Error>(v.get("id").and_then(Value::as_str).unwrap_or("").to_string())
            })
            .await
            .cloned()
    }

    /// Context URI of the user's Liked Songs collection.
    pub async fn liked_uri(&self) -> Result<String> {
        Ok(format!("spotify:user:{}:collection", self.me().await?))
    }

    /// Fetch one page for `src`; `next` is the continuation URL from the previous page.
    pub async fn fetch(&self, src: &Source, next: Option<String>) -> Result<Page> {
        let me = self.me().await.unwrap_or_default();
        let (path, query): (String, Vec<(&str, String)>) = match (&next, src) {
            (Some(url), _) => (url.clone(), vec![]),
            (None, Source::Liked) => ("/me/tracks".into(), q50(&[])),
            (None, Source::Albums) => ("/me/albums".into(), q50(&[])),
            (None, Source::Playlists) => ("/me/playlists".into(), q50(&[])),
            (None, Source::Artists) => ("/me/following".into(), q50(&[("type", "artist")])),
            (None, Source::AlbumTracks { id, .. }) => (format!("/albums/{id}/tracks"), q50(&[])),
            (None, Source::PlaylistItems { id, .. }) => (format!("/playlists/{id}/items"), q50(&[])),
            (None, Source::ArtistAlbums { id }) => {
                (format!("/artists/{id}/albums"), q50(&[("include_groups", "album,single")]))
            }
            (None, Source::Search { q, kind }) => (
                "/search".into(),
                vec![("q", q.clone()), ("type", kind.api_type().to_string()), ("limit", "10".to_string())],
            ),
            (None, Source::Root | Source::Queue) => bail!("source is not fetchable"),
        };
        let v = self.call(Method::GET, &path, &query, None).await.map_err(|e| {
            if matches!(src, Source::PlaylistItems { .. }) && e.to_string().starts_with("403") {
                anyhow!("Spotify only lets apps read tracks of playlists you own or collaborate on ({e})")
            } else {
                e
            }
        })?;

        // Where the paging object lives depends on the endpoint.
        let paging = match src {
            Source::Artists => v.get("artists"),
            Source::Search { kind, .. } => v.get(format!("{}s", kind.api_type())),
            _ => Some(&v),
        }
        .ok_or_else(|| anyhow!("unexpected response shape"))?;

        let items = paging.get("items").and_then(Value::as_array).cloned().unwrap_or_default();
        let next = paging.get("next").and_then(Value::as_str).map(str::to_string);
        let entries = items
            .iter()
            .filter_map(|it| match src {
                Source::Liked => parse_track(it.get("track")?, ""),
                Source::Albums => parse_album(it.get("album")?),
                Source::Playlists => parse_playlist(it, &me),
                Source::Artists => parse_artist(it),
                Source::AlbumTracks { name, .. } => parse_track(it, name),
                Source::PlaylistItems { .. } => parse_track(it.get("item").or_else(|| it.get("track"))?, ""),
                Source::ArtistAlbums { .. } => parse_album(it),
                Source::Search { kind, .. } => match kind {
                    Kind::Track => parse_track(it, ""),
                    Kind::Album => parse_album(it),
                    Kind::Artist => parse_artist(it),
                    Kind::Playlist => parse_playlist(it, &me),
                    Kind::Menu => None,
                },
                Source::Root | Source::Queue => None,
            })
            .collect();
        Ok(Page { entries, next })
    }

    /// All playlists the user can modify (for the "add to playlist" picker).
    pub async fn owned_playlists(&self) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        let mut next = None;
        for _ in 0..20 {
            let page = self.fetch(&Source::Playlists, next).await?;
            out.extend(page.entries.into_iter().filter(|e| e.owned));
            next = page.next;
            if next.is_none() {
                break;
            }
        }
        Ok(out)
    }

    pub async fn create_playlist(&self, name: &str) -> Result<Entry> {
        let v = self
            .call(Method::POST, "/me/playlists", &[], Some(json!({"name": name, "public": false})))
            .await?;
        let me = self.me().await.unwrap_or_default();
        parse_playlist(&v, &me).ok_or_else(|| anyhow!("unexpected response creating playlist"))
    }

    pub async fn rename_playlist(&self, id: &str, name: &str) -> Result<()> {
        self.call(Method::PUT, &format!("/playlists/{id}"), &[], Some(json!({"name": name}))).await?;
        Ok(())
    }

    pub async fn add_to_playlist(&self, id: &str, uris: &[String]) -> Result<()> {
        for chunk in uris.chunks(100) {
            self.call(Method::POST, &format!("/playlists/{id}/items"), &[], Some(json!({"uris": chunk}))).await?;
        }
        Ok(())
    }

    pub async fn remove_from_playlist(&self, id: &str, uri: &str) -> Result<()> {
        self.call(
            Method::DELETE,
            &format!("/playlists/{id}/items"),
            &[],
            Some(json!({"items": [{"uri": uri}]})),
        )
        .await?;
        Ok(())
    }

    pub async fn move_in_playlist(&self, id: &str, from: usize, insert_before: usize) -> Result<()> {
        self.call(
            Method::PUT,
            &format!("/playlists/{id}/items"),
            &[],
            Some(json!({"range_start": from, "insert_before": insert_before, "range_length": 1})),
        )
        .await?;
        Ok(())
    }

    /// Save / follow (`add = true`) or remove / unfollow tracks, albums, artists and playlists.
    /// URIs are sent both as query and body: the docs only say "URIs", not where.
    pub async fn library(&self, add: bool, uris: &[String]) -> Result<()> {
        let method = if add { Method::PUT } else { Method::DELETE };
        self.call(method, "/me/library", &[("uris", uris.join(","))], Some(json!({"uris": uris}))).await?;
        Ok(())
    }

    pub async fn contains(&self, uris: &[String]) -> Result<Vec<bool>> {
        let v = self.call(Method::GET, "/me/library/contains", &[("uris", uris.join(","))], None).await?;
        Ok(v.as_array().map(|a| a.iter().map(|b| b.as_bool().unwrap_or(false)).collect()).unwrap_or_default())
    }

    async fn device_id(&self, name: &str, refresh: bool) -> Result<String> {
        let mut cached = self.device.lock().await;
        if !refresh {
            if let Some(id) = cached.as_ref() {
                return Ok(id.clone());
            }
        }
        let v = self.call(Method::GET, "/me/player/devices", &[], None).await?;
        let id = v
            .get("devices")
            .and_then(Value::as_array)
            .and_then(|d| d.iter().find(|x| x.get("name").and_then(Value::as_str) == Some(name)))
            .and_then(|d| d.get("id").and_then(Value::as_str))
            .ok_or_else(|| anyhow!("Spotify does not list a device named '{name}' (is Soloist paired and running?)"))?
            .to_string();
        *cached = Some(id.clone());
        Ok(id)
    }

    /// Start playback of a context (album/playlist/artist) or a list of tracks on the Soloist device.
    pub async fn play(&self, device_name: &str, req: &PlayReq) -> Result<()> {
        let body = match req {
            PlayReq::Context { uri, offset_uri: Some(o) } => json!({"context_uri": uri, "offset": {"uri": o}}),
            PlayReq::Context { uri, offset_uri: None } => json!({"context_uri": uri}),
            PlayReq::Uris(u) => json!({"uris": u}),
        };
        for attempt in 0..2 {
            let id = self.device_id(device_name, attempt == 1).await?;
            match self.call(Method::PUT, "/me/player/play", &[("device_id", id)], Some(body.clone())).await {
                Ok(_) => return Ok(()),
                Err(e) if attempt == 0 && e.to_string().starts_with("404") => continue,
                Err(e) => return Err(e),
            }
        }
        unreachable!()
    }
}
