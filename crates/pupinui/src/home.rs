//! Home: entries as a grid of live tiles in pages, or a carousel of one big entry.

use pupin_gfx::font::fonts;
use pupin_gfx::gfx::Canvas;
use pupin_gfx::image::Image;
use pupin_gfx::theme::{Focus, Theme};
use pupin_gfx::ui::{self, CELL_H, CELL_W, IN_H, IN_W, IN_X, IN_Y};
use pupin_gfx::Key;

pub const COLS: usize = 3;
pub const PER_PAGE: usize = 6;

pub fn pages(n: usize) -> usize {
    n.div_ceil(PER_PAGE).max(1)
}

/// Arrows on the grid: ← → walk a row and flip to the neighbouring page past its edge
/// (stopping at the first and last page), ↑ ↓ switch rows on the page.
pub fn grid_key(sel: usize, n: usize, k: Key) -> usize {
    if n == 0 {
        return 0;
    }
    let sel = sel.min(n - 1);
    let (page, pos) = (sel / PER_PAGE, sel % PER_PAGE);
    let (row, col) = (pos / COLS, pos % COLS);
    let start = page * PER_PAGE;
    match k {
        Key::Left if col > 0 => sel - 1,
        Key::Left if page > 0 => start - PER_PAGE + row * COLS + COLS - 1,
        Key::Right if col + 1 < COLS && sel + 1 < n => sel + 1,
        Key::Right if start + PER_PAGE < n => (start + PER_PAGE + row * COLS).min(n - 1),
        Key::Up | Key::Down => {
            let other = start + (1 - row) * COLS + col;
            if row == 1 || other < n {
                other
            } else if start + COLS < n {
                n - 1
            } else {
                sel
            }
        }
        _ => sel,
    }
}

/// Arrows on the carousel: any of them moves one entry, wrapping round.
pub fn carousel_key(sel: usize, n: usize, k: Key) -> usize {
    if n == 0 {
        return 0;
    }
    let sel = sel.min(n - 1);
    match k {
        Key::Left | Key::Up => (sel + n - 1) % n,
        Key::Right | Key::Down => (sel + 1) % n,
        _ => sel,
    }
}

/// The first entry whose name starts with `prefix`, case ignored.
pub fn jump(names: &[&str], prefix: &str) -> Option<usize> {
    if prefix.is_empty() {
        return None;
    }
    let p = prefix.to_lowercase();
    names.iter().position(|n| n.to_lowercase().starts_with(&p))
}

/// The saved order, without entries that are gone, then new ones in `installed` order.
pub fn arrange(saved: &[String], installed: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in saved.iter().chain(installed) {
        if installed.contains(id) && !out.contains(id) {
            out.push(id.clone());
        }
    }
    out
}

/// `order` with the entry at `from` taken out and put back at `to`.
pub fn move_entry(order: &mut [String], from: usize, to: usize) {
    if from < order.len() && to < order.len() {
        if from < to {
            order[from..=to].rotate_left(1);
        } else {
            order[to..=from].rotate_right(1);
        }
    }
}

pub struct Tile<'a> {
    pub name: &'a str,
    pub line: &'a str,
    pub line_live: bool,
    pub badge: Option<&'a str>,
    pub icon: Option<&'a Image>,
    /// A one-colour icon, drawn in the theme's text colour.
    pub tint: bool,
}

const GAP: i32 = 4;

/// One colour on transparent, as the built-in icons are: drawn in the theme's colour.
pub fn one_colour(icon: &Image) -> bool {
    let mut opaque = icon.rgba.iter().filter(|p| p.3 > 0).map(|&(r, g, b, _)| (r, g, b));
    opaque.next().is_some_and(|first| opaque.all(|p| p == first))
}

pub fn draw_grid(c: &mut Canvas, th: &Theme, tiles: &[Tile], sel: usize, moving: bool) {
    let f = &fonts().s;
    let tw = (IN_W - 2 * GAP) / COLS as i32;
    let th_ = (IN_H - GAP) / 2;
    let start = sel / PER_PAGE * PER_PAGE;
    for (i, t) in tiles.iter().enumerate().skip(start).take(PER_PAGE) {
        let pos = (i - start) as i32;
        let (x, y) = (IN_X + (pos % COLS as i32) * (tw + GAP), IN_Y + (pos / COLS as i32) * (th_ + GAP));
        let selected = i == sel;
        let s = ui::select_box(c, th, x, y, tw, th_, selected, true);
        if selected && moving {
            c.round_stroke(x, y, tw, th_, th.radius, 2, th.tx);
        }
        let room = tw - 8;
        let mut name = ui::wrap_words(t.name, 2, |l| f.width(l) <= room);
        if name.len() == 2 && t.name.split_whitespace().collect::<Vec<_>>().join(" ") != name.join(" ") {
            name[1] = ui::fit_px(f, &format!("{}…", name[1]), room);
        }
        for l in name.iter_mut() {
            *l = ui::fit_px(f, l, room);
        }
        let lines = name.len() as i32 + i32::from(!t.line.is_empty());
        let mut ty = y + (th_ - lines * CELL_H) / 2;
        let name_col = if selected && th.focus == Focus::Outline { th.accent } else { s.fg };
        for l in &name {
            f.draw(c, x + 4, ty, l, name_col);
            ty += CELL_H;
        }
        if !t.line.is_empty() {
            f.draw(c, x + 4, ty, &ui::fit_px(f, t.line, room), if t.line_live { s.live } else { s.dim });
        }
        if let Some(b) = t.badge {
            badge(c, th, x + tw - 3, y + 3, b);
        }
    }
}

/// A small marker in a tile's top-right corner (`right` is its right edge), e.g. for updates.
fn badge(c: &mut Canvas, th: &Theme, right: i32, y: i32, text: &str) {
    let f = &fonts().s;
    let w = f.width(text) + 4;
    c.round_fill(right - w, y, w, CELL_H, th.radius, th.tx);
    f.draw(c, right - w + 2, y, text, th.on_badge);
}

const SIDE: i32 = 64;

pub fn draw_carousel(c: &mut Canvas, th: &Theme, tiles: &[Tile], sel: usize, moving: bool) {
    let n = tiles.len();
    if n == 0 {
        return;
    }
    let sel = sel.min(n - 1);
    let f = &fonts().s;
    let (x, w) = (IN_X + SIDE, IN_W - 2 * SIDE);
    let s = ui::select_box(c, th, x, IN_Y, w, IN_H, true, true);
    if moving {
        c.round_stroke(x, IN_Y, w, IN_H, th.radius, 2, th.tx);
    }
    let t = &tiles[sel];
    let name_col = if th.focus == Focus::Outline { th.accent } else { s.fg };
    let center = |c: &mut Canvas, font: &pupin_gfx::font::Font, y: i32, text: &str, col| {
        let text = ui::fit_px(font, text, w - 8);
        font.draw(c, x + (w - font.width(&text)) / 2, y, &text, col);
    };
    let line_col = if t.line_live { s.live } else { s.dim };
    if let Some(icon) = t.icon {
        let icon = if t.tint { icon.tinted(s.fg) } else { icon.clone() };
        let top = IN_Y + 10;
        c.blit(&icon, x + (w - icon.w as i32) / 2, top + (64 - icon.h as i32) / 2);
        center(c, &fonts().m, top + 64 + 6, t.name, name_col);
        center(c, f, top + 64 + 6 + 24, t.line, line_col);
    } else {
        let fs = fonts();
        let big = [&fs.l, &fs.m].into_iter().find(|font| font.width(t.name) <= w - 8).unwrap_or(&fs.m);
        let h = big.ch + 8 + CELL_H;
        let y = IN_Y + (IN_H - h) / 2;
        center(c, big, y, t.name, name_col);
        center(c, f, y + big.ch + 8, t.line, line_col);
    }
    if let Some(b) = t.badge {
        badge(c, th, x + w - 3, IN_Y + 3, b);
    }
    if n < 2 {
        return;
    }
    let room = ((SIDE - 4) / CELL_W) as usize;
    let mid = IN_Y + IN_H / 2 - CELL_H;
    let right = &tiles[(sel + 1) % n];
    let rx = x + w + 4;
    f.draw(c, rx, mid, "→", th.dim);
    f.draw(c, rx, mid + CELL_H, &ui::fit_chars(right.name, room), th.dim);
    if n > 2 {
        let left = &tiles[(sel + n - 1) % n];
        let name = ui::fit_chars(left.name, room);
        f.draw(c, x - 4 - CELL_W, mid, "←", th.dim);
        f.draw(c, x - 4 - f.width(&name), mid + CELL_H, &name, th.dim);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn one_colour_icons_take_the_theme_colour() {
        let icon = |rgba: Vec<(u8, u8, u8, u8)>| super::Image { w: rgba.len(), h: 1, rgba };
        assert!(super::one_colour(&icon(vec![(255, 255, 255, 255), (0, 0, 0, 0), (255, 255, 255, 90)])));
        assert!(!super::one_colour(&icon(vec![(255, 255, 255, 255), (200, 30, 30, 255)])));
        assert!(!super::one_colour(&icon(vec![(0, 0, 0, 0)])));
    }

    use super::*;

    #[test]
    fn grid_rows_and_page_flips() {
        assert_eq!(grid_key(0, 14, Key::Right), 1);
        assert_eq!(grid_key(2, 14, Key::Right), 6, "past the right edge: next page, same row");
        assert_eq!(grid_key(5, 14, Key::Right), 9);
        assert_eq!(grid_key(6, 14, Key::Left), 2, "past the left edge: previous page, last column");
        assert_eq!(grid_key(9, 14, Key::Left), 5);
        assert_eq!(grid_key(0, 14, Key::Left), 0, "first page stops");
        assert_eq!(grid_key(14 - 1, 14, Key::Right), 13, "last entry stops");
        assert_eq!(grid_key(11, 14, Key::Right), 13, "a short next page lands on its last entry");
        assert_eq!(grid_key(1, 14, Key::Down), 4);
        assert_eq!(grid_key(4, 14, Key::Up), 1);
        assert_eq!(grid_key(4, 14, Key::Down), 1, "rows toggle");
        assert_eq!(grid_key(13, 14, Key::Down), 13, "a one-row page has nowhere to go");
        assert_eq!(grid_key(2, 5, Key::Down), 4, "down into a short row lands on its last tile");
        assert_eq!(grid_key(0, 0, Key::Right), 0);
        assert_eq!(pages(0), 1);
        assert_eq!(pages(6), 1);
        assert_eq!(pages(7), 2);
    }

    #[test]
    fn carousel_wraps_round() {
        assert_eq!(carousel_key(0, 5, Key::Left), 4);
        assert_eq!(carousel_key(4, 5, Key::Right), 0);
        assert_eq!(carousel_key(2, 5, Key::Down), 3);
        assert_eq!(carousel_key(9, 5, Key::Right), 0, "a stale index is clamped first");
        assert_eq!(carousel_key(0, 0, Key::Right), 0);
        assert_eq!(carousel_key(0, 1, Key::Left), 0);
    }

    #[test]
    fn typing_jumps_to_the_first_match() {
        let names = ["Settings", "Terminal", "Pulse", "RF Heatmap", "Rec"];
        assert_eq!(jump(&names, "r"), Some(3));
        assert_eq!(jump(&names, "rec"), Some(4));
        assert_eq!(jump(&names, "PUL"), Some(2));
        assert_eq!(jump(&names, "q"), None);
        assert_eq!(jump(&names, ""), None);
    }

    #[test]
    fn order_keeps_the_user_choice_and_appends_new_apps() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let installed = ids(&[":settings", ":terminal", "a", "b", "c"]);
        assert_eq!(arrange(&[], &installed), installed);
        assert_eq!(arrange(&ids(&["b", "gone", ":settings"]), &installed), ids(&["b", ":settings", ":terminal", "a", "c"]));
        let mut order = ids(&["a", "b", "c", "d"]);
        move_entry(&mut order, 0, 2);
        assert_eq!(order, ids(&["b", "c", "a", "d"]));
        move_entry(&mut order, 3, 0);
        assert_eq!(order, ids(&["d", "b", "c", "a"]));
        move_entry(&mut order, 1, 9);
        assert_eq!(order, ids(&["d", "b", "c", "a"]));
    }
}
