//! ncmpcpp-flavoured rendering.

use crate::app::{App, Modal, Screen};
use crate::model::*;
use crate::player::{Repeat, Status};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, Paragraph};
use ratatui::Frame as Tui;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

const ACCENT: Color = Color::Green;

fn fit(s: &str, w: usize) -> String {
    let mut out = String::new();
    let mut used = 0;
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if s.width() > w && w > 1 {
        // replace last visible cell with an ellipsis
        while out.width() >= w {
            out.pop();
        }
        out.push('…');
        used = out.width();
    }
    out.push_str(&" ".repeat(w.saturating_sub(used)));
    out
}

pub fn draw(f: &mut Tui, app: &mut App) {
    let area = f.area();
    let rows = Layout::vertical([Constraint::Length(2), Constraint::Min(1), Constraint::Length(3)]).split(area);
    app.body_height = rows[1].height as usize;
    draw_header(f, app, rows[0]);
    draw_body(f, app, rows[1]);
    draw_footer(f, app, rows[2]);
    draw_modal(f, app, area);
}

fn draw_header(f: &mut Tui, app: &App, area: Rect) {
    let (name, count) = match app.cur_ref() {
        Some(fr) => (fr.title.clone(), fr.entries.len()),
        None => ("Search".to_string(), 0),
    };
    let screen = match app.screen {
        Screen::Queue => "Queue".to_string(),
        Screen::Browse => format!("Library \u{203a} {name}").replace("Library \u{203a} Library", "Library"),
        Screen::Search => name,
    };
    let mut spans = vec![Span::styled(screen, Style::new().add_modifier(Modifier::BOLD))];
    if app.screen == Screen::Search && app.search.len() <= 1 {
        spans.push(Span::raw("   "));
        for k in Kind::SEARCH {
            let st = if k == app.search_kind { Style::new().fg(ACCENT).add_modifier(Modifier::BOLD) } else { Style::new().fg(Color::DarkGray) };
            spans.push(Span::styled(format!("[{}] ", k.label()), st));
        }
    }
    let right = format!("Items: {count}");
    let used: usize = spans.iter().map(|s| s.content.width()).sum();
    let pad = (area.width as usize).saturating_sub(used + right.len());
    spans.push(Span::raw(" ".repeat(pad)));
    spans.push(Span::styled(right, Style::new().fg(Color::DarkGray)));
    let rule = "─".repeat(area.width as usize);
    f.render_widget(
        Paragraph::new(vec![Line::from(spans), Line::styled(rule, Style::new().fg(ACCENT))]),
        area,
    );
}

fn draw_body(f: &mut Tui, app: &mut App, area: Rect) {
    let h = area.height as usize;
    let w = area.width as usize;
    let playing_uri = app.player.item.as_ref().map(|i| i.uri.clone());
    let liked = app.liked.clone();
    let screen = app.screen;
    let queue_empty_hint = screen == Screen::Queue;
    let Some(fr) = (match screen {
        Screen::Queue => Some(&mut app.queue),
        Screen::Browse => app.browse.last_mut(),
        Screen::Search => app.search.last_mut(),
    }) else {
        f.render_widget(Paragraph::new("Press / to search").style(Style::new().fg(Color::DarkGray)), area);
        return;
    };

    // keep selection visible
    if fr.sel < fr.top {
        fr.top = fr.sel;
    } else if h > 0 && fr.sel >= fr.top + h {
        fr.top = fr.sel + 1 - h;
    }

    let mut lines: Vec<Line> = Vec::new();
    let tracky = fr.entries.iter().any(|e| e.kind == Kind::Track);
    let time_w = 7;
    let (c1, c2) = if tracky {
        let rest = w.saturating_sub(time_w + 4);
        (rest * 30 / 100, rest * 40 / 100)
    } else {
        (w * 55 / 100, w * 25 / 100)
    };
    for (i, e) in fr.entries.iter().enumerate().skip(fr.top).take(h) {
        let sel = i == fr.sel;
        let mark = if e.kind == Kind::Track && liked.contains(&e.uri) { "♥" } else { " " };
        let text = match e.kind {
            Kind::Track => {
                let c3 = w.saturating_sub(c1 + c2 + time_w + 4);
                format!(
                    "{mark}{} {} {} {}",
                    fit(&e.artist, c1.saturating_sub(1)),
                    fit(&e.name, c2),
                    fit(&e.album, c3.saturating_sub(1)),
                    format_args!("{:>6}", fmt_time(e.duration_ms))
                )
            }
            Kind::Menu => format!(" {}", e.name),
            Kind::Album => format!(" [Album]    {}  {}", fit(&e.name, c1.saturating_sub(12)), fit(&format!("{}  {}", e.artist, e.info), c2 + 12)),
            Kind::Artist => format!(" [Artist]   {}", e.name),
            Kind::Playlist => format!(
                " [Playlist] {}  {}",
                fit(&e.name, c1.saturating_sub(12)),
                fit(&format!("{} {}{}", e.artist, e.info, if e.owned { "" } else { "  (read-only)" }), c2 + 12)
            ),
        };
        let is_playing = playing_uri.as_deref() == Some(e.uri.as_str()) && !e.uri.is_empty();
        let style = if sel {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD).fg(ACCENT)
        } else if is_playing {
            Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD)
        } else if e.kind != Kind::Track {
            Style::new().fg(Color::Cyan)
        } else {
            Style::new()
        };
        let padded = fit(&text, w);
        lines.push(Line::styled(padded, style));
    }
    if fr.entries.is_empty() {
        let msg = if let Some(e) = &fr.error {
            format!("error: {e}")
        } else if fr.loading {
            "Loading...".into()
        } else if queue_empty_hint {
            "Queue is empty (play something, or press space on a song to queue it)".into()
        } else {
            "(empty)".into()
        };
        lines.push(Line::styled(msg, Style::new().fg(Color::DarkGray)));
    } else if fr.loading {
        // subtle loading hint on the last row
        if let Some(last) = lines.last_mut() {
            if lines_len(last) + 10 < w {
                last.spans.push(Span::styled(" loading…", Style::new().fg(Color::DarkGray)));
            }
        }
    }
    f.render_widget(Paragraph::new(lines), area);
}

fn lines_len(l: &Line) -> usize {
    l.spans.iter().map(|s| s.content.width()).sum()
}

fn draw_footer(f: &mut Tui, app: &mut App, area: Rect) {
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1)]).split(area);
    let p = &app.player;

    // line 1: now playing + flags
    let (tag, color) = match p.status {
        Status::Playing => ("[playing]", Color::Green),
        Status::Paused => ("[paused] ", Color::Yellow),
        Status::Buffering => ("[buffering]", Color::Yellow),
        Status::Idle => ("[stopped]", Color::DarkGray),
    };
    let title = match &p.item {
        Some(i) if !i.artist.is_empty() => format!("{} - {}", i.artist, i.name),
        Some(i) => i.name.clone(),
        None => String::new(),
    };
    let flags = format!(
        "Vol: {}%  [{}{}]",
        p.volume,
        if p.repeat != Repeat::Off { if p.repeat == Repeat::Track { "1" } else { "r" } } else { "-" },
        if p.shuffle { "z" } else { "-" }
    );
    let left_w = (rows[0].width as usize).saturating_sub(flags.len() + 1);
    let left = Line::from(vec![
        Span::styled(format!("{tag} "), Style::new().fg(color).add_modifier(Modifier::BOLD)),
        Span::raw(fit(&title, left_w.saturating_sub(tag.len() + 1))),
        Span::raw(" "),
        Span::styled(flags, Style::new().fg(Color::DarkGray)),
    ]);
    f.render_widget(Paragraph::new(left), rows[0]);

    // line 2: progress bar
    let pos = p.position_ms();
    let dur = p.duration_ms();
    let label = format!("{}/{} ", fmt_time(pos), fmt_time(dur));
    let bar_w = (rows[1].width as usize).saturating_sub(label.len());
    app.progress_rect = Rect { x: rows[1].x + label.len() as u16, y: rows[1].y, width: bar_w as u16, height: 1 };
    let filled = if dur > 0 { (bar_w as f64 * pos as f64 / dur as f64) as usize } else { 0 }.min(bar_w);
    let mut bar = String::new();
    for i in 0..bar_w {
        bar.push(if i + 1 == filled { '>' } else if i < filled { '=' } else { '-' });
    }
    f.render_widget(
        Paragraph::new(Line::from(vec![Span::raw(label), Span::styled(bar, Style::new().fg(ACCENT))])),
        rows[1],
    );

    // line 3: message or connection state
    let line = if let Some((m, is_err, _)) = &app.status {
        Line::styled(m.clone(), Style::new().fg(if *is_err { Color::Red } else { Color::White }))
    } else if !p.connected {
        Line::styled(
            format!("Soloist not reachable at ws://{} (retrying)... press ? for help", app.ws_addr),
            Style::new().fg(Color::Red),
        )
    } else if !p.logged_in {
        Line::styled("Soloist not paired: pick its device in the Spotify app once", Style::new().fg(Color::Yellow))
    } else {
        Line::styled(
            format!("{}  ? help  q quit", if p.context.is_empty() { String::new() } else { format!("Context: {}  ", p.context) }),
            Style::new().fg(Color::DarkGray),
        )
    };
    f.render_widget(Paragraph::new(line), rows[2]);
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

const HELP: &str = "\
 Views        1 queue   2 library   3 search   / new search   Tab search type
 Move         j/k up/down   g/G top/bottom   PgUp/PgDn   Enter/l open or play   h/Backspace back
 Playback     Enter play song (in its album/playlist)   P play album/playlist/artist
              p pause/resume   s stop   > next   < prev   f/b seek +/-10s (click bar to seek)
              + / - volume   z shuffle   r repeat (off/context/track)   Space add song to queue
 Library      L like/save/follow   d remove (unlike, unsave, unfollow, delete playlist,
              remove track from playlist)   u refresh
 Playlists    a add song to playlist   n new playlist   R rename   J/K move track down/up
 Other        ?  help   q quit

 Press any key to close";

fn draw_modal(f: &mut Tui, app: &App, area: Rect) {
    match &app.modal {
        Modal::None => {}
        Modal::Help => {
            let r = centered(area, 100, 15);
            f.render_widget(Clear, r);
            f.render_widget(
                Paragraph::new(HELP).block(Block::default().borders(Borders::ALL).title(" ncspcpp help ")),
                r,
            );
        }
        Modal::Input { title, buf, .. } => {
            let r = centered(area, 60, 3);
            f.render_widget(Clear, r);
            f.render_widget(
                Paragraph::new(format!("{buf}█")).block(Block::default().borders(Borders::ALL).title(format!(" {title} "))),
                r,
            );
        }
        Modal::Confirm { text, .. } => {
            let r = centered(area, (text.width() as u16 + 6).max(30), 3);
            f.render_widget(Clear, r);
            f.render_widget(
                Paragraph::new(format!("{text}  [y/N]")).block(Block::default().borders(Borders::ALL).title(" Confirm ")),
                r,
            );
        }
        Modal::Picker { items, sel, .. } => {
            let n = items.as_ref().map(|i| i.len() + 1).unwrap_or(1);
            let r = centered(area, 60, (n as u16 + 2).min(area.height.saturating_sub(2)).max(3));
            f.render_widget(Clear, r);
            let mut lines = Vec::new();
            match items {
                None => lines.push(Line::raw("Loading playlists...")),
                Some(items) => {
                    let all: Vec<String> = std::iter::once("+ New playlist...".to_string())
                        .chain(items.iter().map(|p| p.name.clone()))
                        .collect();
                    let h = r.height.saturating_sub(2) as usize;
                    let top = sel.saturating_sub(h.saturating_sub(1));
                    for (i, name) in all.iter().enumerate().skip(top).take(h) {
                        let st = if i == *sel { Style::new().add_modifier(Modifier::REVERSED) } else { Style::new() };
                        lines.push(Line::styled(fit(name, r.width as usize - 2), st));
                    }
                }
            }
            f.render_widget(
                Paragraph::new(lines).block(Block::default().borders(Borders::ALL).title(" Add to playlist ")),
                r,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Api;
    use crate::app::{App, Modal};
    use crate::auth::Auth;
    use ratatui::{backend::TestBackend, Terminal};
    use std::sync::Arc;

    fn app() -> App {
        std::env::set_var("XDG_DATA_HOME", std::env::temp_dir().join("ncspcpp-test"));
        let http = reqwest::Client::new();
        let auth = Arc::new(Auth::new("x".into(), 1, http.clone()).unwrap());
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        let (ws, _wrx) = tokio::sync::mpsc::unbounded_channel();
        App::new(Arc::new(Api::new(http, auth)), tx, ws, "dev".into(), "127.0.0.1:1".into())
    }

    fn track(n: usize) -> Entry {
        Entry {
            kind: Kind::Track,
            uri: format!("spotify:track:{n}"),
            id: n.to_string(),
            name: format!("Söng \u{65e5}\u{672c}\u{8a9e} {n}"),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 200_000,
            info: String::new(),
            owned: false,
            menu: None,
            art: String::new(),
        }
    }

    #[tokio::test]
    async fn renders_without_panic_at_any_size() {
        let mut a = app();
        a.browse.last_mut().unwrap().entries = (0..50).map(track).collect();
        a.browse.last_mut().unwrap().sel = 30;
        for (w, h) in [(120, 40), (80, 24), (20, 6), (5, 3), (1, 1)] {
            let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
            for modal in [Modal::None, Modal::Help] {
                a.modal = modal;
                term.draw(|f| draw(f, &mut a)).unwrap();
            }
            for scr in [Screen::Queue, Screen::Search, Screen::Browse] {
                a.screen = scr;
                term.draw(|f| draw(f, &mut a)).unwrap();
            }
        }
    }
}
