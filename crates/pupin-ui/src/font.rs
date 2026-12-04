//! Spleen bitmap fonts (BSD-2-Clause, see assets/fonts/LICENSE.spleen).

use crate::gfx::{Canvas, H, Rgb, W};
use std::collections::HashMap;
use std::sync::OnceLock;

struct Glyph {
    w: i32,
    h: i32,
    xo: i32,
    yo: i32,
    bits: i32,
    rows: Vec<u32>,
}

pub struct Font {
    pub cw: i32,
    pub ch: i32,
    baseline: i32,
    glyphs: HashMap<u32, Glyph>,
    latin: Vec<Option<Glyph>>,
}

impl Font {
    /// Any fixed-width BDF font, e.g. another Spleen size.
    pub fn parse(src: &str) -> Font {
        let mut cw = 8;
        let mut ch = 16;
        let mut fyo = 0;
        let mut glyphs = HashMap::new();
        let mut lines = src.lines();
        let mut enc: Option<u32> = None;
        let mut bbx = (0, 0, 0, 0);
        while let Some(line) = lines.next() {
            let mut it = line.split_whitespace();
            match it.next() {
                Some("FONTBOUNDINGBOX") => {
                    let v: Vec<i32> = it.filter_map(|s| s.parse().ok()).collect();
                    (cw, ch, fyo) = (v[0], v[1], v[3]);
                }
                Some("ENCODING") => enc = it.next().and_then(|s| s.parse().ok()),
                Some("BBX") => {
                    let v: Vec<i32> = it.filter_map(|s| s.parse().ok()).collect();
                    bbx = (v[0], v[1], v[2], v[3]);
                }
                Some("BITMAP") => {
                    let (w, h, xo, yo) = bbx;
                    let mut rows = Vec::with_capacity(h as usize);
                    let mut bits = 8;
                    for _ in 0..h {
                        let hex = lines.next().unwrap_or("00").trim();
                        bits = hex.len() as i32 * 4;
                        rows.push(u32::from_str_radix(hex, 16).unwrap_or(0));
                    }
                    if let Some(e) = enc.take() {
                        glyphs.insert(e, Glyph { w, h, xo, yo, bits, rows });
                    }
                }
                _ => {}
            }
        }
        let latin = (0..256u32).map(|c| glyphs.remove(&c)).collect();
        Font { cw, ch, baseline: ch + fyo, glyphs, latin }
    }

    fn glyph(&self, chr: char) -> Option<&Glyph> {
        let c = chr as u32;
        let g = if c < 256 { self.latin[c as usize].as_ref() } else { self.glyphs.get(&c) };
        g.or(self.latin['?' as usize].as_ref())
    }

    pub fn width(&self, s: &str) -> i32 {
        s.chars().count() as i32 * self.cw
    }

    pub fn draw(&self, c: &mut Canvas, x: i32, y: i32, s: &str, color: Rgb) -> i32 {
        let lead = s.chars().take_while(|ch| *ch == ' ').count() as i32;
        let ink = s.trim().chars().count() as i32;
        c.note_text(x + lead * self.cw, y, ink * self.cw, self.ch, s.trim());
        let v = color.to565();
        let mut cx = x;
        for chr in s.chars() {
            if chr != ' '
                && let Some(g) = self.glyph(chr)
            {
                let top = y + self.baseline - (g.h + g.yo);
                let left = cx + g.xo;
                let inside = left >= 0 && top >= 0 && left + g.w <= W && top + g.h <= H;
                for (r, &row) in g.rows.iter().enumerate() {
                    let mut bits = (row >> (g.bits - g.w)) & ((1u32 << g.w) - 1);
                    let py = top + r as i32;
                    while bits != 0 {
                        let hi = 31 - bits.leading_zeros() as i32;
                        bits &= !(1 << hi);
                        let px = left + (g.w - 1 - hi);
                        if inside {
                            c.px[(py * W + px) as usize] = v;
                        } else {
                            c.set(px, py, v);
                        }
                    }
                }
            }
            cx += self.cw;
        }
        cx
    }
}

/// 8x16 for body text (the 40x10 grid), 12x24 and 16x32 for big readouts.
pub struct Fonts {
    pub s: Font,
    pub m: Font,
    pub l: Font,
}

pub fn fonts() -> &'static Fonts {
    static F: OnceLock<Fonts> = OnceLock::new();
    F.get_or_init(|| Fonts {
        s: Font::parse(include_str!("../assets/fonts/spleen-8x16.bdf")),
        m: Font::parse(include_str!("../assets/fonts/spleen-12x24.bdf")),
        l: Font::parse(include_str!("../assets/fonts/spleen-16x32.bdf")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spleen_sizes_and_glyphs() {
        let f = fonts();
        assert_eq!((f.s.cw, f.s.ch), (8, 16));
        assert_eq!((f.m.cw, f.m.ch), (12, 24));
        assert_eq!((f.l.cw, f.l.ch), (16, 32));
        let mut c = Canvas::new();
        let end = f.s.draw(&mut c, 0, 0, "A←…", Rgb(255, 255, 255));
        assert_eq!(end, 24);
        assert!(c.px[..W as usize * 16].iter().any(|&p| p != 0));
    }

    #[test]
    fn a_narrow_font_parses() {
        let bdf = "FONTBOUNDINGBOX 6 12 0 -2\nENCODING 65\nBBX 6 12 0 -2\nBITMAP\n" .to_string() + &"FC\n".repeat(12);
        let f = Font::parse(&bdf);
        assert_eq!((f.cw, f.ch), (6, 12));
        let mut c = Canvas::new();
        f.draw(&mut c, 0, 0, "A", Rgb(255, 255, 255));
        assert_eq!(c.px[5], Rgb(255, 255, 255).to565());
        assert_eq!(c.px[6], 0);
    }
}
