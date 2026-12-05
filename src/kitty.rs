//! Cover art through the kitty graphics protocol (kitty, ghostty, WezTerm).
//!
//! The UI leaves the art rectangle blank and records it in `App::art_slot`; after each frame
//! `Kitty::sync` uploads the image once and (re)places it when the rectangle changes.

use crate::app::Art;
use base64::Engine;
use ratatui::layout::Rect;
use std::io::{self, Write};

const ID: u32 = 7;

pub fn detect() -> bool {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    if !env("TMUX").is_empty() || env("TERM").starts_with("screen") {
        return false; // tmux needs passthrough wrapping; use half-blocks there
    }
    env("TERM").contains("kitty")
        || env("TERM").contains("ghostty")
        || !env("KITTY_WINDOW_ID").is_empty()
        || matches!(env("TERM_PROGRAM").as_str(), "ghostty" | "WezTerm")
}

#[derive(Default)]
pub struct Kitty {
    uploaded: String,
    placed: Option<Rect>,
}

impl Kitty {
    /// Forget what is on screen (the terminal drops images when it clears, e.g. on resize).
    pub fn reset(&mut self) {
        self.uploaded.clear();
        self.placed = None;
    }

    pub fn sync(&mut self, art: &Art, want: Option<Rect>, out: &mut impl Write) -> io::Result<()> {
        let want = want.filter(|_| art.img.is_some());
        let Some(rect) = want else {
            if self.placed.take().is_some() {
                write!(out, "\x1b_Ga=d,d=i,i={ID},q=2\x1b\\")?;
                out.flush()?;
            }
            return Ok(());
        };
        let img = art.img.as_ref().unwrap();
        let mut dirty = false;
        if self.uploaded != art.url {
            write!(out, "\x1b_Ga=d,d=I,i={ID},q=2\x1b\\")?;
            let data = base64::engine::general_purpose::STANDARD.encode(img.as_raw());
            let mut chunks = data.as_bytes().chunks(4096).peekable();
            let mut first = true;
            while let Some(c) = chunks.next() {
                let more = u8::from(chunks.peek().is_some());
                if first {
                    write!(out, "\x1b_Ga=t,f=24,s={},v={},i={ID},q=2,m={more};", img.width(), img.height())?;
                    first = false;
                } else {
                    write!(out, "\x1b_Gm={more};")?;
                }
                out.write_all(c)?;
                write!(out, "\x1b\\")?;
            }
            self.uploaded = art.url.clone();
            self.placed = None;
            dirty = true;
        }
        if self.placed != Some(rect) {
            write!(
                out,
                "\x1b7\x1b[{};{}H\x1b_Ga=p,i={ID},p=1,c={},r={},C=1,q=2\x1b\\\x1b8",
                rect.y + 1,
                rect.x + 1,
                rect.width,
                rect.height
            )?;
            self.placed = Some(rect);
            dirty = true;
        }
        if dirty {
            out.flush()?;
        }
        Ok(())
    }
}
