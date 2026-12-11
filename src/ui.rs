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

/// Glyph set for list rows: Nerd Font (Material Design icons) or plain fallback.
struct Icons {
    liked: &'static str,
    not_liked: &'static str,
    album: &'static str,
    artist: &'static str,
    playlist: &'static str,
}

const NERD: Icons = Icons { liked: "\u{f02d1}", not_liked: " ", album: "\u{f0025}", artist: "\u{f0803}", playlist: "\u{f0cb8}" };

const PLAIN: Icons = Icons { liked: "\u{2665}", not_liked: " ", album: "[Album]", artist: "[Artist]", playlist: "[Playlist]" };

fn icons(app: &App) -> &'static Icons {
    if app.nerd {
        &NERD
    } else {
        &PLAIN
    }
}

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
    app.art_slot = None;
    draw_screen(f, app, area);
    draw_modal(f, app, area);
}

fn draw_body(f: &mut Tui, app: &mut App, area: Rect) {
    let h = area.height as usize;
    let w = area.width as usize;
    let playing_uri = app.player.item.as_ref().map(|i| i.uri.clone());
    let liked = app.liked.clone();
    let ic = icons(app);
    let nerd = app.nerd;
    let screen = app.screen;
    let queue_empty_hint = screen == Screen::Queue;
    let Some(fr) = (match screen {
        Screen::Queue => Some(&mut app.queue),
        Screen::Browse => app.browse.last_mut(),
        Screen::Search => app.search.last_mut(),
        Screen::Visualizer => return,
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
    // width of the leading "[Album]  " style tag / icon column for non-track rows
    let tagw = if nerd { 4 } else { 12 };
    let tag = |glyph: &str| if nerd { format!(" {glyph}  ") } else { format!(" {glyph:<11}") };
    for (i, e) in fr.entries.iter().enumerate().skip(fr.top).take(h) {
        let sel = i == fr.sel;
        let mark = if e.kind == Kind::Track && liked.contains(&e.uri) { ic.liked } else { ic.not_liked };
        let text = match e.kind {
            Kind::Track => {
                let c3 = w.saturating_sub(c1 + c2 + time_w + 4);
                format!(
                    "{mark} {} {} {} {}",
                    fit(&e.artist, c1.saturating_sub(2)),
                    fit(&e.name, c2),
                    fit(&e.album, c3.saturating_sub(1)),
                    format_args!("{:>6}", fmt_time(e.duration_ms))
                )
            }
            Kind::Menu => {
                let g = match e.menu {
                    Some(Source::Liked) => ic.liked,
                    Some(Source::Albums) => ic.album,
                    Some(Source::Playlists) => ic.playlist,
                    Some(Source::Artists) => ic.artist,
                    _ => "",
                };
                if nerd {
                    format!(" {g}  {}", e.name)
                } else {
                    format!(" {}", e.name)
                }
            }
            Kind::Album => format!(
                "{}{}  {}",
                tag(ic.album),
                fit(&e.name, c1.saturating_sub(tagw)),
                fit(&format!("{}  {}", e.artist, e.info), c2 + tagw)
            ),
            Kind::Artist => format!("{}{}", tag(ic.artist), e.name),
            Kind::Playlist => format!(
                "{}{}  {}",
                tag(ic.playlist),
                fit(&e.name, c1.saturating_sub(tagw)),
                fit(&format!("{} {}{}", e.artist, e.info, if e.owned { "" } else { "  (read-only)" }), c2 + tagw)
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

/// "1 hour, 45 minutes, 6 seconds" (ncmpcpp style).
fn long_time(ms: u64) -> String {
    let s = ms / 1000;
    let (h, m, s) = (s / 3600, (s / 60) % 60, s % 60);
    let unit = |n: u64, w: &str| format!("{n} {w}{}", if n == 1 { "" } else { "s" });
    let mut parts = Vec::new();
    if h > 0 {
        parts.push(unit(h, "hour"));
    }
    if h > 0 || m > 0 {
        parts.push(unit(m, "minute"));
    }
    parts.push(unit(s, "second"));
    parts.join(", ")
}

const ORANGE: Color = Color::Indexed(208);

/// left / centre / right text on one line `w` cells wide.
fn three<'a>(w: usize, left: Vec<Span<'a>>, centre: Vec<Span<'a>>, right: Vec<Span<'a>>) -> Line<'a> {
    let width = |v: &[Span]| v.iter().map(|s| s.content.width()).sum::<usize>();
    let (lw, cw, rw) = (width(&left), width(&centre), width(&right));
    let cstart = (w.saturating_sub(cw) / 2).max(lw + 1);
    let rstart = w.saturating_sub(rw).max(cstart + cw + 1);
    let mut out = left;
    out.push(Span::raw(" ".repeat(cstart.saturating_sub(lw))));
    out.extend(centre);
    out.push(Span::raw(" ".repeat(rstart.saturating_sub(cstart + cw))));
    out.extend(right);
    Line::from(out)
}

/// Shared screen shell, laid out like ncmpcpp's alternative UI: two-line status header,
/// centered screen title between rules, body, progress bar. The queue body adds cover art, cover art on the left and artist / title / album columns.
fn draw_screen(f: &mut Tui, app: &mut App, area: Rect) {
    let dim = Style::new().fg(Color::DarkGray);

    // status / connection message lives in the bottom border
    let msg = if let Some((m, is_err, _)) = &app.status {
        Some((m.clone(), if *is_err { Color::Red } else { Color::White }))
    } else if !app.player.connected {
        Some((format!("Soloist not reachable at ws://{} (retrying)... press ? for help", app.ws_addr), Color::Red))
    } else if !app.player.logged_in {
        Some(("Soloist not paired: pick its device in the Spotify app once".to_string(), Color::Yellow))
    } else {
        None
    };
    let inner = Rect { x: area.x + 1, width: area.width.saturating_sub(2), ..area };
    if inner.height < 6 || inner.width < 10 {
        return;
    }
    let w = inner.width as usize;
    let rows = Layout::vertical([
        Constraint::Length(2),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(0),
        Constraint::Length(1),
        Constraint::Length(msg.is_some() as u16),
    ])
    .split(inner);
    if let Some((m, c)) = &msg {
        f.render_widget(Paragraph::new(m.clone()).style(Style::new().fg(*c)), rows[6]);
    }

    // ---- header: time / status | title, artist - album | volume / flags ----
    let p = &app.player;
    let pos = p.position_ms();
    let dur = p.duration_ms();
    let status = match p.status {
        Status::Playing => "[playing]",
        Status::Paused => "[paused]",
        Status::Buffering => "[buffering]",
        Status::Idle => "[stopped]",
    };
    let (title, artist, album) = match &p.item {
        Some(i) => (i.name.clone(), i.artist.clone(), i.album.clone()),
        None => Default::default(),
    };
    let rep = |on: bool, c: char| if on { c } else { '-' };
    let flags = format!(
        "[{}{}{}---]",
        rep(p.repeat != Repeat::Off, 'r'),
        rep(p.shuffle, 'z'),
        rep(p.repeat == Repeat::Track, 's')
    );
    let l1_centre = if title.is_empty() {
        vec![]
    } else {
        vec![
            Span::styled("─┤ ", dim),
            Span::styled(title, Style::new().fg(Color::Magenta).add_modifier(Modifier::BOLD)),
            Span::styled(" ├─", dim),
        ]
    };
    let l2_centre = if artist.is_empty() && album.is_empty() {
        vec![]
    } else {
        vec![
            Span::styled(format!("{artist} - "), Style::new().fg(ORANGE).add_modifier(Modifier::BOLD)),
            Span::styled(album, Style::new().fg(Color::Cyan)),
        ]
    };
    let hdr = vec![
        three(
            w,
            vec![Span::styled(format!("{}/{}", fmt_time(pos), fmt_time(dur)), Style::new().add_modifier(Modifier::BOLD))],
            l1_centre,
            vec![Span::styled(format!("Vol: {}%", p.volume), Style::new().add_modifier(Modifier::BOLD))],
        ),
        three(
            w,
            vec![Span::styled(status, Style::new().add_modifier(Modifier::BOLD))],
            l2_centre,
            vec![Span::styled(flags, Style::new().add_modifier(Modifier::BOLD))],
        ),
    ];
    f.render_widget(Paragraph::new(hdr), rows[0]);

    // ---- rule, title, rule ----
    let rule = || Paragraph::new("─".repeat(w)).style(dim);
    f.render_widget(rule(), rows[1]);
    let bold = Style::new().add_modifier(Modifier::BOLD);
    let mut head: Vec<Span> = Vec::new();
    match app.screen {
        Screen::Queue => {
            // count from the playing track on: played ones are listed but not "in the queue"
            let left = &app.queue.entries[app.queue_cur.unwrap_or(0).min(app.queue.entries.len())..];
            let total: u64 = left.iter().map(|e| e.duration_ms).sum();
            let n = left.len();
            head.push(Span::styled(
                format!("Queue ({n} item{}, length: {})", if n == 1 { "" } else { "s" }, long_time(total)),
                bold,
            ));
        }
        Screen::Visualizer => {
            head.push(Span::styled(format!("Music visualizer ({})", if app.viz_wave { "wave" } else { "spectrum" }), bold));
        }
        Screen::Browse | Screen::Search => {
            let (name, n) = app.cur_ref().map(|fr| (fr.title.clone(), fr.entries.len())).unwrap_or_default();
            if app.screen == Screen::Search && app.search.len() <= 1 {
                head.push(Span::styled("Search  ", bold));
                for k in Kind::SEARCH {
                    let st = if k == app.search_kind { Style::new().fg(ACCENT).add_modifier(Modifier::BOLD) } else { dim };
                    head.push(Span::styled(format!("[{}] ", k.label()), st));
                }
            } else {
                let name = if app.screen == Screen::Browse { format!("Library \u{203a} {name}").replace("Library \u{203a} Library", "Library") } else { name };
                head.push(Span::styled(format!("{name} ({n} item{})", if n == 1 { "" } else { "s" }), bold));
            }
        }
    }
    let hw: usize = head.iter().map(|s| s.content.width()).sum();
    head.insert(0, Span::raw(" ".repeat(w.saturating_sub(hw) / 2)));
    f.render_widget(Paragraph::new(Line::from(head)), rows[2]);
    f.render_widget(rule(), rows[3]);

    // ---- body ----
    app.body_height = rows[4].height as usize;
    if app.screen == Screen::Queue {
        draw_queue_body(f, app, rows[4]);
    } else if app.screen == Screen::Visualizer {
        draw_viz(f, app, rows[4]);
    } else {
        draw_body(f, app, rows[4]);
    }

    // ---- progress bar (bottom row) ----
    let bar = rows[5];
    app.progress_rect = bar;
    let filled = if dur > 0 { (bar.width as f64 * pos as f64 / dur as f64) as usize } else { 0 }.min(bar.width as usize);
    f.render_widget(Paragraph::new("▬".repeat(filled)).style(Style::new().fg(ACCENT)), bar);
}

fn bar_color(frac: f32) -> Color {
    if frac < 0.5 {
        Color::Green
    } else if frac < 0.8 {
        Color::Yellow
    } else {
        Color::Red
    }
}

/// Spectrum bars (eighth blocks) or a braille waveform of the audio being played.
fn draw_viz(f: &mut Tui, app: &mut App, area: Rect) {
    let dim = Style::new().fg(Color::DarkGray);
    let (w, h) = (area.width as usize, area.height as usize);
    if w == 0 || h == 0 {
        return;
    }
    let Some(viz) = &app.viz else { return };
    let d = viz.data.lock().unwrap();
    if let Some(e) = &d.error {
        f.render_widget(Paragraph::new(format!("Visualizer unavailable: {e}")).style(Style::new().fg(Color::Red)), area);
        return;
    }
    if !d.got_audio {
        f.render_widget(Paragraph::new("Listening for audio... (play something)").style(dim), area);
        return;
    }
    let mut lines: Vec<Line> = Vec::new();
    if app.viz_wave {
        // braille canvas: 2x4 dots per cell
        let (pw, ph) = (w * 2, h * 4);
        let mut dots = vec![false; pw * ph];
        let n = d.wave.len().max(1);
        let y_of = |x: usize| {
            let s = d.wave.get(x * n / pw).copied().unwrap_or(0.0) * 2.5;
            (((1.0 - s.clamp(-1.0, 1.0)) / 2.0) * (ph - 1) as f32).round() as usize
        };
        let mut prev = y_of(0);
        for x in 0..pw {
            let y = y_of(x);
            for yy in prev.min(y)..=prev.max(y) {
                dots[yy * pw + x] = true;
            }
            prev = y;
        }
        const BIT: [[u32; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
        for cy in 0..h {
            let mut row = String::new();
            for cx in 0..w {
                let mut bits = 0;
                for (dy, b) in BIT.iter().enumerate() {
                    for (dx, bit) in b.iter().enumerate() {
                        if dots[(cy * 4 + dy) * pw + cx * 2 + dx] {
                            bits |= bit;
                        }
                    }
                }
                row.push(char::from_u32(0x2800 + bits).unwrap());
            }
            lines.push(Line::styled(row, Style::new().fg(Color::Green)));
        }
    } else {
        const EIGHTHS: [char; 8] = ['\u{2581}', '\u{2582}', '\u{2583}', '\u{2584}', '\u{2585}', '\u{2586}', '\u{2587}', '\u{2588}'];
        // one column per bar, resampled from the bands
        let b = &d.bands;
        let vals: Vec<f32> = (0..w)
            .map(|x| {
                let pos = x as f32 * (b.len() - 1) as f32 / (w.max(2) - 1) as f32;
                let i = pos.floor() as usize;
                let t = pos - i as f32;
                b[i] * (1.0 - t) + b[(i + 1).min(b.len() - 1)] * t
            })
            .collect();
        for row in 0..h {
            let from_bottom = h - 1 - row;
            let spans: Vec<Span> = vals
                .iter()
                .map(|v| {
                    let eighths = (v * h as f32 * 8.0).round() as usize;
                    let full = eighths / 8;
                    let ch = if from_bottom < full {
                        '\u{2588}'
                    } else if from_bottom == full && eighths % 8 > 0 {
                        EIGHTHS[eighths % 8 - 1]
                    } else {
                        ' '
                    };
                    Span::styled(ch.to_string(), Style::new().fg(bar_color(from_bottom as f32 / h as f32)))
                })
                .collect();
            lines.push(Line::from(spans));
        }
    }
    drop(d);
    f.render_widget(Paragraph::new(lines), area);
}

fn draw_queue_body(f: &mut Tui, app: &mut App, body: Rect) {
    let dim = Style::new().fg(Color::DarkGray);
    let h = body.height as usize;
    let mut art_cols = 0u16;
    if !app.art.url.is_empty() && body.width >= 50 && body.height >= 3 {
        let ratio = app.cell_ratio.clamp(1.0, 3.0);
        let mut ah = body.height;
        let mut aw = (ah as f32 * ratio).round() as u16;
        let max_w = body.width * 40 / 100;
        if aw > max_w {
            aw = max_w;
            ah = ((aw as f32 / ratio).round() as u16).clamp(1, body.height);
        }
        if aw >= 4 {
            let r = Rect { x: body.x, y: body.y, width: aw, height: ah };
            if app.kitty {
                if app.art.img.is_some() {
                    app.art_slot = Some(r);
                }
            } else {
                draw_art(f, app, r);
            }
            art_cols = aw + 2;
        }
    }
    let list = Rect { x: body.x + art_cols, width: body.width.saturating_sub(art_cols), ..body };
    let lw = list.width as usize;
    let playing_uri = app.player.item.as_ref().map(|i| i.uri.clone());
    let cur = app.queue_cur;
    let fr = &mut app.queue;
    if fr.sel < fr.top {
        fr.top = fr.sel;
    } else if h > 0 && fr.sel >= fr.top + h {
        fr.top = fr.sel + 1 - h;
    }
    if fr.entries.is_empty() {
        f.render_widget(
            Paragraph::new("Queue is empty (play something, or press space on a song to queue it)").style(dim),
            list,
        );
    } else {
        let c1 = lw * 30 / 100;
        let c2 = lw * 40 / 100;
        let mut lines: Vec<Line> = Vec::new();
        for (i, e) in fr.entries.iter().enumerate().skip(fr.top).take(h) {
            let is_playing = match cur {
                Some(c) => i == c,
                None => playing_uri.as_deref() == Some(e.uri.as_str()) && !e.uri.is_empty(),
            };
            let played = cur.is_some_and(|c| i < c);
            let bold = if is_playing {
                Modifier::BOLD
            } else if played {
                Modifier::DIM
            } else {
                Modifier::empty()
            };
            let (s1, s2, s3) = if i == fr.sel {
                let st = Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD).fg(ACCENT);
                (st, st, st)
            } else {
                (
                    Style::new().fg(ACCENT).add_modifier(bold),
                    Style::new().add_modifier(bold),
                    Style::new().fg(Color::Cyan).add_modifier(bold),
                )
            };
            lines.push(Line::from(vec![
                Span::styled(fit(&e.artist, c1.saturating_sub(3)) + "   ", s1),
                Span::styled(fit(&e.name, c2.saturating_sub(3)) + "   ", s2),
                Span::styled(fit(&e.album, lw.saturating_sub(c1 + c2)), s3),
            ]));
        }
        f.render_widget(Paragraph::new(lines), list);
    }

}

/// Half-block rendering: foreground = upper pixel, background = lower pixel.
fn draw_art(f: &mut Tui, app: &mut App, r: Rect) {
    let Some(img) = &app.art.img else {
        f.render_widget(Paragraph::new("…").style(Style::new().fg(Color::DarkGray)), r);
        return;
    };
    let key = (r.width, r.height);
    if app.art.scaled.as_ref().map(|(k, _)| *k) != Some(key) {
        let scaled = image::imageops::resize(img, r.width as u32, r.height as u32 * 2, image::imageops::FilterType::Triangle);
        app.art.scaled = Some((key, scaled));
    }
    let (_, px) = app.art.scaled.as_ref().unwrap();
    let c = |x: u32, y: u32| {
        let p = px.get_pixel(x, y);
        Color::Rgb(p[0], p[1], p[2])
    };
    let lines: Vec<Line> = (0..r.height as u32)
        .map(|y| {
            Line::from(
                (0..r.width as u32)
                    .map(|x| Span::styled("\u{2580}", Style::new().fg(c(x, y * 2)).bg(c(x, y * 2 + 1))))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    f.render_widget(Paragraph::new(lines), r);
}

fn lines_len(l: &Line) -> usize {
    l.spans.iter().map(|s| s.content.width()).sum()
}

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

const HELP: &str = "\
 Views        1 queue   2 library   3 search   4 visualizer (v spectrum/wave)   / search   Tab search type
 Find         F find in this list   ] next match   [ previous match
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
            let r = centered(area, 100, 16);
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
        for nerd in [true, false] {
            a.nerd = nerd;
            for (w, h) in [(120, 40), (80, 24), (20, 6), (5, 3), (1, 1)] {
                let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
                for modal in [Modal::None, Modal::Help] {
                    a.modal = modal;
                    term.draw(|f| draw(f, &mut a)).unwrap();
                }
                for scr in [Screen::Queue, Screen::Search, Screen::Browse, Screen::Visualizer] {
                    a.screen = scr;
                    term.draw(|f| draw(f, &mut a)).unwrap();
                }
            }
        }
    }

    fn screen_text(a: &mut App, w: u16, h: u16) -> String {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| draw(f, a)).unwrap();
        let buf = term.backend().buffer().clone();
        (0..h).map(|y| (0..w).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>().join("\n")
    }

    #[tokio::test]
    async fn queue_view_layout() {
        let mut a = app();
        a.screen = Screen::Queue;
        a.queue.entries = (0..30).map(track).collect();
        a.player.item = Some(a.queue.entries[3].clone());
        a.player.volume = 100;
        a.art.url = "x".into();
        a.art.img = Some(image::RgbImage::from_pixel(64, 64, image::Rgb([200, 30, 30])));
        for (w, h) in [(120, 30), (60, 12), (30, 5), (4, 3)] {
            let t = screen_text(&mut a, w, h);
            if w == 120 {
                assert!(t.contains("Queue (30 items, length: 1 hour, 40 minutes, 0 seconds)"), "{t}");
                assert!(t.contains('\u{2580}'), "{t}");
                println!("{t}");
            }
        }
    }

    #[tokio::test]
    async fn visualizer_renders() {
        let mut a = app();
        a.screen = Screen::Visualizer;
        let bands = (0..crate::viz::BANDS).map(|i| 1.0 - i as f32 / crate::viz::BANDS as f32).collect();
        let wave = (0..1024).map(|i| (i as f32 / 20.0).sin() * 0.4).collect();
        a.viz = Some(crate::viz::Viz::fake(crate::viz::VizData { bands, wave, error: None, got_audio: true }));
        for wavemode in [false, true] {
            a.viz_wave = wavemode;
            for (w, h) in [(80, 20), (3, 7), (200, 60)] {
                let t = screen_text(&mut a, w, h);
                if w == 80 {
                    println!("{t}");
                }
            }
        }
    }

    #[tokio::test]
    async fn icons_follow_setting() {
        let mut a = app();
        a.screen = Screen::Browse; // root menu: Liked Songs, Albums, Playlists, Artists
        a.nerd = true;
        let nerd = screen_text(&mut a, 80, 12);
        assert!(nerd.contains('\u{f02d1}') && nerd.contains('\u{f0cb8}'), "{nerd}");
        a.nerd = false;
        let plain = screen_text(&mut a, 80, 12);
        assert!(!plain.chars().any(|c| ('\u{f0000}'..='\u{f1af0}').contains(&c)), "{plain}");
        println!("{nerd}");
    }
}
