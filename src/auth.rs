//! Spotify OAuth Authorization Code + PKCE (loopback redirect), with token refresh.

use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use rand::{distributions::Alphanumeric, Rng};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::Mutex;

const SCOPES: &str = "user-library-read user-library-modify playlist-read-private \
playlist-read-collaborative playlist-modify-private playlist-modify-public user-follow-read \
user-follow-modify user-read-playback-state user-modify-playback-state";

#[derive(Serialize, Deserialize, Clone, Default)]
struct Token {
    access: String,
    refresh: String,
    expires_at: u64,
}

pub struct Auth {
    client_id: String,
    port: u16,
    http: reqwest::Client,
    path: PathBuf,
    token: Mutex<Token>,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

impl Auth {
    pub fn new(client_id: String, port: u16, http: reqwest::Client) -> Result<Auth> {
        let path = crate::config::data_dir()?.join("token.json");
        let token = std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default();
        Ok(Auth { client_id, port, http, path, token: Mutex::new(token) })
    }

    pub async fn has_token(&self) -> bool {
        !self.token.lock().await.refresh.is_empty()
    }

    fn save(&self, t: &Token) -> Result<()> {
        use std::os::unix::fs::OpenOptionsExt;
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&self.path)?;
        f.write_all(serde_json::to_string(t)?.as_bytes())?;
        Ok(())
    }

    /// Valid access token, refreshing when it expires within a minute.
    pub async fn access_token(&self) -> Result<String> {
        let mut t = self.token.lock().await;
        if t.refresh.is_empty() {
            bail!("not logged in (run `ncspcpp login`)");
        }
        if t.expires_at > now() + 60 {
            return Ok(t.access.clone());
        }
        let resp = self
            .http
            .post("https://accounts.spotify.com/api/token")
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", t.refresh.as_str()),
                ("client_id", self.client_id.as_str()),
            ])
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("token refresh failed ({}): run `ncspcpp login` again", resp.status());
        }
        let r: TokenResponse = resp.json().await?;
        t.access = r.access_token;
        if let Some(rt) = r.refresh_token {
            t.refresh = rt;
        }
        t.expires_at = now() + r.expires_in;
        self.save(&t)?;
        Ok(t.access.clone())
    }

    fn redirect_uri(&self) -> String {
        format!("http://127.0.0.1:{}/callback", self.port)
    }

    /// Interactive login: prints the URL, opens a browser, waits for the loopback callback.
    pub async fn login(&self) -> Result<()> {
        let verifier: String = rand::thread_rng().sample_iter(&Alphanumeric).take(96).map(char::from).collect();
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let state: String = rand::thread_rng().sample_iter(&Alphanumeric).take(24).map(char::from).collect();

        let mut url = url::Url::parse("https://accounts.spotify.com/authorize")?;
        url.query_pairs_mut()
            .append_pair("response_type", "code")
            .append_pair("client_id", &self.client_id)
            .append_pair("scope", SCOPES)
            .append_pair("redirect_uri", &self.redirect_uri())
            .append_pair("state", &state)
            .append_pair("code_challenge_method", "S256")
            .append_pair("code_challenge", &challenge);

        let listener = TcpListener::bind(("127.0.0.1", self.port))
            .await
            .with_context(|| format!("cannot listen on 127.0.0.1:{} for the OAuth callback", self.port))?;

        eprintln!("Open this URL to authorize ncspcpp:\n\n{url}\n");
        let _ = std::process::Command::new("xdg-open")
            .arg(url.as_str())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();

        let code = tokio::time::timeout(std::time::Duration::from_secs(300), wait_for_code(&listener, &state))
            .await
            .map_err(|_| anyhow!("timed out waiting for authorization"))??;

        let resp = self
            .http
            .post("https://accounts.spotify.com/api/token")
            .form(&[
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
                ("redirect_uri", self.redirect_uri().as_str()),
                ("client_id", self.client_id.as_str()),
                ("code_verifier", verifier.as_str()),
            ])
            .send()
            .await?;
        if !resp.status().is_success() {
            bail!("token exchange failed: {} {}", resp.status(), resp.text().await.unwrap_or_default());
        }
        let r: TokenResponse = resp.json().await?;
        let t = Token {
            access: r.access_token,
            refresh: r.refresh_token.ok_or_else(|| anyhow!("no refresh token returned"))?,
            expires_at: now() + r.expires_in,
        };
        self.save(&t)?;
        *self.token.lock().await = t;
        eprintln!("Logged in.");
        Ok(())
    }
}

async fn wait_for_code(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut sock, _) = listener.accept().await?;
        let mut buf = vec![0u8; 8192];
        let n = sock.read(&mut buf).await.unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
        let parsed = url::Url::parse(&format!("http://127.0.0.1{target}"));
        let Ok(u) = parsed else { continue };
        if u.path() != "/callback" {
            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            continue;
        }
        let q: std::collections::HashMap<_, _> = u.query_pairs().into_owned().collect();
        let (status, msg, result) = if q.get("state").map(String::as_str) != Some(state) {
            ("400 Bad Request", "State mismatch.", Err(anyhow!("OAuth state mismatch")))
        } else if let Some(e) = q.get("error") {
            ("400 Bad Request", "Authorization denied.", Err(anyhow!("authorization failed: {e}")))
        } else if let Some(c) = q.get("code") {
            ("200 OK", "ncspcpp authorized. You can close this tab.", Ok(c.clone()))
        } else {
            ("400 Bad Request", "Missing code.", Err(anyhow!("callback without code")))
        };
        let body = format!("<html><body><h3>{msg}</h3></body></html>");
        let resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = sock.write_all(resp.as_bytes()).await;
        return result;
    }
}
