use anyhow::{bail, Context, Result};
use serde::Deserialize;
use std::path::PathBuf;

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// Client ID of your own app from https://developer.spotify.com/dashboard
    pub client_id: String,
    /// Loopback port for the OAuth callback. Register http://127.0.0.1:<port>/callback in the app.
    pub redirect_port: u16,
    /// Expose an MPRIS D-Bus service so `playerctl` and media keys work.
    pub mpris: bool,
    /// Use Nerd Font glyphs (needs a patched font in the terminal); false = plain ASCII/Unicode.
    pub nerd_fonts: bool,
    /// Cover art in the queue view: "auto" (kitty protocol if the terminal supports it, else
    /// half-blocks), "kitty", or "blocks".
    pub cover_art: String,
    /// Audio source the visualizer listens to (`pactl list short sources`); default is the output monitor.
    pub visualizer_source: String,
    pub soloist: SoloistConfig,
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct SoloistConfig {
    /// ws address of the Soloist WebSocket API (`soloist --ws ADDR:PORT`).
    pub ws_addr: String,
    /// Spawn Soloist ourselves and stop it when we exit.
    pub autostart: bool,
    pub binary: String,
    pub device_name: String,
    /// File containing the Soloist API key (used when autostart = true). Falls back to $SOLOIST_API_KEY.
    pub api_key_file: String,
    /// Extra environment variables for the Soloist process (e.g. PIPEWIRE_CONFIG_DIR on NixOS).
    pub env: std::collections::HashMap<String, String>,
    /// Desktop notifications when the Soloist build is about to expire (builds last 90 days).
    pub notify_expiry: bool,
    /// Start warning this many days before expiry (at most one notification per day).
    pub notify_days: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config { client_id: String::new(), redirect_port: 8898, mpris: true, nerd_fonts: true, cover_art: "auto".into(), visualizer_source: "@DEFAULT_MONITOR@".into(), soloist: SoloistConfig::default() }
    }
}

impl Default for SoloistConfig {
    fn default() -> Self {
        SoloistConfig {
            ws_addr: "127.0.0.1:9090".into(),
            autostart: false,
            binary: "soloist".into(),
            device_name: "ncspcpp".into(),
            api_key_file: String::new(),
            env: Default::default(),
            notify_expiry: false,
            notify_days: 14,
        }
    }
}

const TEMPLATE: &str = r#"# ncspcpp configuration

# Create an app at https://developer.spotify.com/dashboard and paste its Client ID here.
# Add this Redirect URI to the app: http://127.0.0.1:8898/callback
client_id = ""
redirect_port = 8898
# Expose an MPRIS D-Bus service (playerctl, media keys, desktop widgets).
mpris = true
# Nerd Font icons (set false if your terminal font is not a Nerd Font).
nerd_fonts = true
# Cover art in the queue view: "auto" (kitty graphics protocol when supported, else half-blocks),
# "kitty" (force protocol) or "blocks" (always half-blocks).
cover_art = "auto"
# Visualizer (key 4) audio source: whatever your speakers play. Needs `parec` (PipeWire or PulseAudio).
# List sources with `pactl list short sources`.
visualizer_source = "@DEFAULT_MONITOR@"

[soloist]
# Address of Soloist's WebSocket API: soloist --device-name ncspcpp --api-key KEY --ws 127.0.0.1:9090
ws_addr = "127.0.0.1:9090"
# Let ncspcpp start (and stop) Soloist for you.
autostart = false
binary = "soloist"
device_name = "ncspcpp"
# File holding your Soloist API key (only used with autostart). $SOLOIST_API_KEY also works.
api_key_file = ""
# Desktop notification before the Soloist build expires (builds stop working after 90 days).
notify_expiry = false
notify_days = 14
# Extra environment for Soloist, e.g. on NixOS (path of `nix build nixpkgs#pipewire --no-link --print-out-paths`):
# [soloist.env]
# PIPEWIRE_CONFIG_DIR = "/nix/store/...-pipewire-.../share/pipewire"
"#;

/// Expand a leading `~` / `~/` to the home directory (std::fs does not).
pub fn expand_tilde(p: &str) -> PathBuf {
    if p == "~" {
        return dirs::home_dir().unwrap_or_else(|| PathBuf::from(p));
    }
    match (p.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => PathBuf::from(p),
    }
}

pub fn user_config_path() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("ncspcpp/config.toml")
}

pub fn data_dir() -> Result<PathBuf> {
    let d = dirs::data_dir().context("no data dir")?.join("ncspcpp");
    std::fs::create_dir_all(&d)?;
    Ok(d)
}

impl Config {
    pub fn load() -> Result<Config> {
        let mut candidates = Vec::new();
        if let Ok(p) = std::env::var("NCSPCPP_CONFIG") {
            candidates.push(PathBuf::from(p));
        }
        candidates.push(user_config_path());
        candidates.push(PathBuf::from("/etc/xdg/ncspcpp/config.toml"));

        let mut cfg = Config::default();
        if let Some(path) = candidates.iter().find(|p| p.is_file()) {
            let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
            cfg = toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))?;
        } else {
            let path = user_config_path();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&path, TEMPLATE)?;
            eprintln!("Wrote default config to {}", path.display());
        }
        if let Ok(id) = std::env::var("NCSPCPP_CLIENT_ID") {
            cfg.client_id = id;
        }
        if cfg.client_id.trim().is_empty() {
            bail!(
                "no client_id configured.\n\
                 1. Create an app at https://developer.spotify.com/dashboard\n\
                 2. Add redirect URI http://127.0.0.1:{}/callback\n\
                 3. Put its Client ID in {} (client_id = \"...\") or export NCSPCPP_CLIENT_ID",
                cfg.redirect_port,
                user_config_path().display()
            );
        }
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_expands() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_tilde("~/.soloist/key"), home.join(".soloist/key"));
        assert_eq!(expand_tilde("/abs/key"), PathBuf::from("/abs/key"));
        assert_eq!(expand_tilde("rel/~/key"), PathBuf::from("rel/~/key"));
    }
}
