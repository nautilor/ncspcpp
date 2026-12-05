# ncspcpp

An ncmpcpp-style terminal Spotify client written in Rust.

- **Playback** goes through [Spotify Soloist](https://developer.spotify.com/blog/2026-08-13-introducing-spotify-soloist), a headless Spotify Connect client. ncspcpp controls it over Soloist's local WebSocket API.
- **Library, search and playlists** use the Spotify Web API (OAuth PKCE). Playlist and library changes sync with Spotify immediately.

Soloist only plays audio and controls playback. It has no catalogue or playlist API, which is why the Web API is needed too.

<img src="assets/screenshots/queue.png" alt="Queue view with cover art">

## Features

- **ncmpcpp-style UI:** two-line status header, centered screen title, list, clickable progress bar.
- **Queue** with cover art (kitty graphics protocol, half-block fallback).
- **Library:** liked songs, albums, playlists and artists, with like / save / follow.
- **Search** for songs, albums, artists and playlists.
- **Playlist editing:** create, rename, delete, add and remove songs, reorder.
- **Find** in the current list.
- **Music visualizer:** spectrum or waveform.
- **MPRIS:** `playerctl`, media keys and status bars work.
- **Nerd Font icons**, with a plain fallback.
- **Soloist management:** optional autostart and expiry notifications.

## Screenshots

| Library | Search prompt |
|---|---|
| <img src="assets/screenshots/library.png" alt="Library"> | <img src="assets/screenshots/search.png" alt="Search prompt"> |

| Search results | Queue |
|---|---|
| <img src="assets/screenshots/search_results.png" alt="Search results"> | <img src="assets/screenshots/queue.png" alt="Queue"> |

| Visualizer: spectrum | Visualizer: wave |
|---|---|
| <img src="assets/screenshots/spectrum.png" alt="Visualizer: spectrum"> | <img src="assets/screenshots/wave.png" alt="Visualizer: wave"> |

## Installation

### Requirements

- Linux
- Spotify Premium
- [Spotify Soloist](https://developer.spotify.com/documentation/soloist/tutorials/getting-started) and your own Spotify app (see [Setup](#setup))
- `parec` for the visualizer (PipeWire's PulseAudio layer or PulseAudio)
- Optional: a [Nerd Font](https://www.nerdfonts.com/) (v3+)

### With Nix

From a clone of this repository:

```sh
nix run .                    # build and run
nix profile install .        # install into your user profile
nix develop                  # dev shell; builds target/release/ncspcpp and puts it on PATH
```

Flakes only see git-tracked files: `git add` new files before `nix build .`.

### NixOS module

```nix
{
  inputs.ncspcpp.url = "path:/home/edoardo/Sources/PERSONAL/ncspcpp"; # or a git URL

  outputs = { nixpkgs, ncspcpp, ... }: {
    nixosConfigurations.host = nixpkgs.lib.nixosSystem {
      modules = [
        ncspcpp.nixosModules.default
        {
          programs.ncspcpp.enable = true;
          # Optional system-wide defaults (/etc/xdg/ncspcpp/config.toml). No secrets here.
          programs.ncspcpp.settings.client_id = "your-client-id";
        }
      ];
    };
  };
}
```

### With Cargo

With a Rust toolchain installed, from a clone of this repository:

```sh
cargo install --path .       # installs to ~/.cargo/bin/ncspcpp
```

## Setup

1. **Spotify app.** Create one at <https://developer.spotify.com/dashboard>. Add the redirect URI `http://127.0.0.1:8898/callback`. Copy the Client ID.
2. **Soloist.** Soloist is not in nixpkgs and its binaries may not be redistributed. Download it from the [Soloist docs](https://developer.spotify.com/documentation/soloist/tutorials/getting-started). Get your API key from <https://developer.spotify.com/dashboard/soloist> (Premium required). Builds expire after 90 days.
3. **Config**, `~/.config/ncspcpp/config.toml`. It is created on first run.

   ```toml
   client_id = "your-client-id"

   [soloist]
   ws_addr = "127.0.0.1:9090"
   autostart = true                 # ncspcpp starts and stops Soloist
   binary = "/path/to/soloist"
   device_name = "ncspcpp"
   api_key_file = "/path/to/key"    # or export SOLOIST_API_KEY
   ```

   Without `autostart`, run Soloist yourself: `soloist --device-name ncspcpp --api-key KEY --ws 127.0.0.1:9090`.
4. **Pair once.** With Soloist running, open the Spotify app on the same network and select the `ncspcpp` device. Soloist stores the session.
5. **Log in.** The first `ncspcpp` run opens a browser for authorization. `ncspcpp login` redoes it.

## Keybinds

`?` or `F1` shows the help inside the client.

### Views and search

| Keys | Action |
|---|---|
| `1` / `2` / `3` / `4` | queue / library / search / visualizer |
| `v` | switch spectrum / wave (in the visualizer) |
| `/` | search Spotify |
| `Tab` / `Shift+Tab` | next / previous search type (songs, albums, artists, playlists) |
| `F`, `]`, `[` | find in the current list; next / previous match |

### Movement

| Keys | Action |
|---|---|
| `j` `k` / `↓` `↑`, mouse wheel | move down / up |
| `g` `G` / `Home` `End` | top / bottom |
| `PgUp` `PgDn` / `Ctrl+u` `Ctrl+d` | page up / down |
| `Enter` | open, or play song in its album / playlist |
| `l` / `→` | open |
| `h` / `←` / `Backspace` | back |

### Playback

| Keys | Action |
|---|---|
| `P` | play whole album, playlist or artist |
| `p` / `s` | pause or resume / stop |
| `>` / `<` | next / previous |
| `f` / `b`, click the progress bar | seek forward / back 10 s, or to the clicked point |
| `+` / `-` | volume up / down |
| `z` / `r` | shuffle / repeat (off, context, track) |
| `Space` | add song to the queue |

### Library and playlists

| Keys | Action |
|---|---|
| `L` | like / save / follow |
| `d` | remove: unlike, unsave, unfollow, delete playlist, remove track from playlist |
| `a` | add song to a playlist (or create one) |
| `n` / `R` | new / rename playlist |
| `J` / `K` | move track down / up |
| `u` | refresh |
| `q` / `Ctrl+c` | quit |

## playerctl / media keys

ncspcpp registers `org.mpris.MediaPlayer2.ncspcpp` on the session D-Bus (disable with `mpris = false`), so these work while it runs:

```sh
playerctl -p ncspcpp play-pause | next | previous | stop
playerctl -p ncspcpp position 30        # seek to 30 s;  position 10+ / 10-  is relative
playerctl -p ncspcpp volume 0.5
playerctl -p ncspcpp shuffle toggle
playerctl -p ncspcpp loop Track         # None | Track | Playlist
playerctl -p ncspcpp metadata --format '{{artist}} - {{title}}'
```

Desktop media keys, `waybar`/`polybar` modules and notification daemons see it too.

## Nerd Font icons

List rows use [Nerd Font](https://www.nerdfonts.com/) glyphs (heart for liked songs, album/artist/playlist icons). Your terminal needs a Nerd Font (v3+). Without one, set `nerd_fonts = false` for the plain ASCII look.

## Queue view and cover art

All views share ncmpcpp's alternative UI layout: a two-line status header (time, state, title, artist - album, volume, flags), a centered screen title between rules, the list, and a progress bar on the bottom row. The queue (`1`) adds cover art and artist / title / album columns. The cover is drawn with the kitty graphics protocol on kitty, ghostty and WezTerm, and with half-block characters elsewhere (and inside tmux). Force it with `cover_art = "kitty"` or `"blocks"` in the config.

## Visualizer

Key `4` shows a music visualizer: spectrum bars, or a waveform with `v`. Soloist has no audio tap, so it listens to your system output through `parec` (PipeWire's PulseAudio layer or PulseAudio) on `@DEFAULT_MONITOR@`, which means it reacts to anything you play. Capture only runs while the visualizer is open. Change the source with `visualizer_source` (see `pactl list short sources`).

## Soloist expiry reminder

Soloist builds stop working 90 days after their build date (exit code 10). To get a desktop notification before that, and again once it has happened:

```toml
[soloist]
notify_expiry = true   # default: false
notify_days = 14       # start warning this many days ahead; at most one notification per day
```

ncspcpp runs `<binary> --version` at startup and every 6 hours to read the build date, and sends the notification over D-Bus (any notification daemon works). The expiry notification stays until dismissed. Replace the binary with a fresh download; pairing and API key stay valid.

## NixOS troubleshooting

- **Device never shows in the Spotify app:** the firewall blocks mDNS (UDP 5353) or Soloist's random ZeroConf TCP port. Open them on your LAN interface, e.g. `networking.firewall.interfaces.wlp1s0 = { allowedUDPPorts = [ 5353 ]; allowedTCPPortRanges = [ { from = 1024; to = 65535; } ]; };`.
- **Track "plays" but there is no sound / stays paused, log says `PipeWire not available: libpipewire-0.3.so.0`:** Soloist is a generic binary and cannot find PipeWire. Add `programs.nix-ld.libraries = [ pkgs.pipewire ];`, or as a quick test set `LD_LIBRARY_PATH` under `[soloist.env]` in the config. If the log also says `client.conf not found`, set `PIPEWIRE_CONFIG_DIR` to `<pipewire>/share/pipewire` the same way.
- Soloist's output goes to `~/.local/share/ncspcpp/soloist.log` (autostart). `NCSPCPP_DEBUG=1 ncspcpp` logs WebSocket and API traffic to `~/.local/share/ncspcpp/debug.log`.

## Caveats

- **Playlists you do not own are play-only.** Since the February 2026 API change, Spotify's Web API returns `403` for the tracks of playlists you merely follow (including Spotify's own). Enter or `P` on such a playlist plays it, but ncspcpp cannot list or copy its tracks. Only apps in Spotify's Extended Quota Mode are exempt.
- The Spotify February 2026 API changes are applied (`/playlists/{id}/items`, `POST /me/playlists`, `/me/library`). Development Mode apps are limited (Premium owner, 5 users, search returns 10 per page).
- `/me/library` sends the URIs in both the query and the body because the docs do not say which, and playlist reordering reuses the old `range_start` / `insert_before` body.
- Soloist's WebSocket API has no authentication. Keep it bound to `127.0.0.1`. Its API key is passed on its command line when `autostart` is on, so it is visible in `ps` to other local users.
- Context play (album/playlist from a chosen track) goes through the Web API on the Soloist device. If that fails, ncspcpp falls back to playing the single track over WebSocket.
