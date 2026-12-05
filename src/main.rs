mod api;
mod app;
mod auth;
mod config;
mod kitty;
mod model;
mod mpris;
mod notify;
mod player;
mod ui;
mod viz;

use anyhow::{Context, Result};
use app::{App, Msg};
use crossterm::event::{DisableMouseCapture, EnableMouseCapture, Event, EventStream, KeyEventKind};
use crossterm::execute;
use crossterm::terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen};
use futures_util::StreamExt;
use ratatui::backend::CrosstermBackend;
use ratatui::Terminal;
use std::sync::Arc;
use std::time::Duration;

const USAGE: &str = "ncspcpp - ncmpcpp-style Spotify client (playback via Spotify Soloist)

USAGE:
    ncspcpp            start the client
    ncspcpp login      (re)authorize with Spotify
    ncspcpp --help     this text

Config: ~/.config/ncspcpp/config.toml (see README). Press ? inside the client for key bindings.";

#[tokio::main]
async fn main() -> Result<()> {
    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("-h" | "--help") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("-V" | "--version") => {
            println!("ncspcpp {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        _ => {}
    }

    let cfg = config::Config::load()?;
    let http = reqwest::Client::builder().user_agent("ncspcpp").build()?;
    let auth = Arc::new(auth::Auth::new(cfg.client_id.clone(), cfg.redirect_port, http.clone())?);
    if arg.as_deref() == Some("login") || !auth.has_token().await {
        auth.login().await?;
        if arg.as_deref() == Some("login") {
            return Ok(());
        }
    }
    let api = Arc::new(api::Api::new(http, auth));

    // Optionally run Soloist ourselves; killed when `_soloist` drops.
    let mut soloist = if cfg.soloist.autostart { Some(start_soloist(&cfg.soloist)?) } else { None };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Msg>();
    let (ws_tx, ws_rx) = tokio::sync::mpsc::unbounded_channel();
    player::spawn(cfg.soloist.ws_addr.clone(), tx.clone(), ws_rx);
    let mut app = App::new(api, tx.clone(), ws_tx.clone(), cfg.soloist.device_name.clone(), cfg.soloist.ws_addr.clone());
    app.nerd = cfg.nerd_fonts;
    app.viz_source = cfg.visualizer_source.clone();
    app.kitty = match cfg.cover_art.as_str() {
        "kitty" => true,
        "blocks" => false,
        _ => kitty::detect(),
    };
    if cfg.soloist.notify_expiry {
        tokio::spawn(notify::watch(cfg.soloist.binary.clone(), cfg.soloist.notify_days, tx.clone()));
    }
    if cfg.mpris {
        let (snap_tx, snap_rx) = tokio::sync::watch::channel(player::PlayerState::new(cfg.soloist.device_name.clone()));
        app.set_snapshots(snap_tx);
        let err_tx = tx.clone();
        tokio::spawn(async move {
            if let Err(e) = mpris::run(snap_rx, ws_tx).await {
                let _ = err_tx.send(Msg::Err(format!("MPRIS disabled: {e}")));
            }
        });
    }

    // Restore the terminal even on panic.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let _ = restore();
        hook(info);
    }));

    enable_raw_mode()?;
    let mut out = std::io::stdout();
    execute!(out, EnterAlternateScreen, EnableMouseCapture)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(out))?;

    let result = run(&mut terminal, &mut app, &mut rx, &mut soloist).await;
    restore()?;
    result
}

fn restore() -> Result<()> {
    disable_raw_mode()?;
    execute!(std::io::stdout(), LeaveAlternateScreen, DisableMouseCapture)?;
    Ok(())
}

async fn run(
    terminal: &mut Terminal<CrosstermBackend<std::io::Stdout>>,
    app: &mut App,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<Msg>,
    soloist: &mut Option<tokio::process::Child>,
) -> Result<()> {
    let mut events = EventStream::new();
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut kitty = kitty::Kitty::default();
    let mut last_size = None;
    let mut viz_tick = tokio::time::interval(Duration::from_millis(40));
    loop {
        app.sync_viz();
        if let Ok(ws) = crossterm::terminal::window_size() {
            if ws.width > 0 && ws.height > 0 && ws.columns > 0 && ws.rows > 0 {
                app.cell_ratio = (ws.height as f32 / ws.rows as f32) / (ws.width as f32 / ws.columns as f32);
            }
        }
        terminal.draw(|f| ui::draw(f, app))?;
        if app.kitty {
            // a resize makes ratatui clear the screen, which also wipes the image
            let size = terminal.size()?;
            if last_size != Some(size) {
                kitty.reset();
                last_size = Some(size);
            }
            let slot = if matches!(app.modal, app::Modal::None) { app.art_slot } else { None };
            kitty.sync(&app.art, slot, terminal.backend_mut())?;
        }
        tokio::select! {
            ev = events.next() => match ev {
                Some(Ok(Event::Key(k))) if k.kind != KeyEventKind::Release => app.on_key(k),
                Some(Ok(Event::Mouse(m))) => app.on_mouse(m),
                Some(Err(e)) => return Err(e.into()),
                None => break,
                _ => {}
            },
            Some(m) = rx.recv() => app.on_msg(m),
            _ = viz_tick.tick(), if app.screen == app::Screen::Visualizer => {}
            _ = tick.tick() => {
                app.expire_status();
                if let Some(child) = soloist.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        *soloist = None;
                        app.on_msg(Msg::Err(format!(
                            "Soloist exited ({status}); see {}",
                            config::data_dir().map(|d| d.join("soloist.log").display().to_string()).unwrap_or_default()
                        )));
                    }
                }
            }
        }
        if app.quit {
            break;
        }
    }
    Ok(())
}

fn start_soloist(c: &config::SoloistConfig) -> Result<tokio::process::Child> {
    let key = if !c.api_key_file.is_empty() {
        let path = config::expand_tilde(&c.api_key_file);
        std::fs::read_to_string(&path)
            .with_context(|| format!("reading soloist api_key_file {}", path.display()))?
            .trim()
            .to_string()
    } else {
        std::env::var("SOLOIST_API_KEY").context("autostart needs soloist.api_key_file or $SOLOIST_API_KEY")?
    };
    let log_path = config::data_dir()?.join("soloist.log");
    let log = std::fs::File::create(&log_path).with_context(|| format!("creating {}", log_path.display()))?;
    tokio::process::Command::new(config::expand_tilde(&c.binary))
        .args(["--device-name", &c.device_name, "--api-key", &key, "--ws", &c.ws_addr, "--verbose"])
        .envs(&c.env)
        .stdin(std::process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", c.binary))
}
