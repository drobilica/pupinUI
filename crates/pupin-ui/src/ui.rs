//! Shared widgets on the 40x10 cell grid (8x16 Spleen cells).

use crate::font::fonts;
use crate::gfx::{Canvas, Rgb, W};
use crate::key::Key;
use crate::theme::{Focus, Theme};

pub const CELL_W: i32 = 8;
pub const CELL_H: i32 = 16;
pub const STATUS_H: i32 = 16;
pub const CONTENT_Y: i32 = 17;
pub const CONTENT_H: i32 = 136;
pub const FOOT_Y: i32 = 154;
pub const PAD: i32 = 4;
pub const IN_X: i32 = PAD;
pub const IN_Y: i32 = CONTENT_Y + PAD;
pub const IN_W: i32 = W - 2 * PAD;
pub const IN_H: i32 = CONTENT_H - 2 * PAD;
pub const LIST_ROWS: usize = (IN_H / CELL_H) as usize;

#[derive(Clone, Copy)]
pub enum Tone {
    Text,
    Dim,
    Live,
    Badge(Rgb),
}

impl Tone {
    pub fn color(self, th: &Theme) -> Rgb {
        match self {
            Tone::Text => th.text,
            Tone::Dim => th.dim,
            Tone::Live => th.live,
            Tone::Badge(c) => c,
        }
    }
}

pub fn spans(c: &mut Canvas, th: &Theme, x: i32, y: i32, parts: &[(&str, Tone)]) -> i32 {
    let f = &fonts().s;
    let mut cx = x;
    for (text, tone) in parts {
        if let Tone::Badge(bg) = tone {
            c.fill(cx, y, f.width(text), CELL_H, *bg);
            cx = f.draw(c, cx, y, text, th.on_badge);
        } else {
            cx = f.draw(c, cx, y, text, tone.color(th));
        }
    }
    cx
}

pub fn spans_width(parts: &[(&str, Tone)]) -> i32 {
    parts.iter().map(|(t, _)| fonts().s.width(t)).sum()
}

use std::sync::atomic::{AtomicU8, Ordering};

static BATTERY: AtomicU8 = AtomicU8::new(NO_GAUGE);
const NO_GAUGE: u8 = u8::MAX;
static CHARGING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DEBUG: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

static CRUMBS: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// The breadcrumb of the last screen drawn, e.g. "Sub-GHz > Transmit".
pub fn crumbs() -> String {
    CRUMBS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub fn set_debug(on: bool) {
    DEBUG.store(on, Ordering::Relaxed);
}

/// None when there is no fuel gauge: the status bar shows "--".
pub fn set_battery(pct: Option<u8>, charging: bool) {
    BATTERY.store(pct.map_or(NO_GAUGE, |p| p.min(100)), Ordering::Relaxed);
    CHARGING.store(charging, Ordering::Relaxed);
}

const BOLT: [(i32, i32); 7] = [(3, 2), (2, 2), (1, 2), (0, 5), (2, 2), (1, 2), (0, 2)];

pub fn battery(c: &mut Canvas, th: &Theme) -> i32 {
    let f = &fonts().s;
    let raw = BATTERY.load(Ordering::Relaxed);
    let known = raw != NO_GAUGE;
    let pct = if known { raw as i32 } else { 0 };
    let col = if !known { th.dim } else if pct <= 15 { th.tx } else { th.text };
    let text = if known { format!("{pct}%") } else { "--".into() };
    let tx = W - PAD - f.width(&text);
    f.draw(c, tx, 0, &text, col);
    let ix = tx - 17;
    c.round_stroke(ix, 4, 13, 8, 1, 1, th.dim);
    c.fill(ix + 13, 6, 2, 4, th.dim);
    if known {
        c.fill(ix + 2, 6, (pct * 9 / 100).max(1), 4, col);
    }
    if CHARGING.load(Ordering::Relaxed) {
        let bx = ix - 8;
        for (row, &(x, w)) in BOLT.iter().enumerate() {
            c.fill(bx + x, 5 + row as i32, w, 1, th.live);
        }
        return bx;
    }
    ix
}

pub fn fit_crumbs(crumbs: &[&str], room: usize) -> Vec<String> {
    let len = |v: &[String]| v.iter().map(|s| s.chars().count()).sum::<usize>() + v.len().saturating_sub(1);
    let mut v: Vec<String> = crumbs.iter().map(|s| s.to_string()).collect();
    if len(&v) <= room || v.is_empty() {
        return v;
    }
    while v.len() > 1 && len(&v) > room {
        if v[0] == "…" {
            if v.len() == 2 {
                break;
            }
            v.remove(1);
        } else {
            v[0] = "…".into();
        }
    }
    if len(&v) <= room {
        return v;
    }
    let other = len(&v) - v.last().map(|s| s.chars().count()).unwrap_or(0);
    let keep = room.saturating_sub(other).max(3);
    let last: Vec<char> = v.last().unwrap().chars().collect();
    if last.len() > keep {
        let head = (keep - 1) / 3;
        let tail = keep - 1 - head;
        let s: String = last[..head].iter().chain(std::iter::once(&'…')).chain(&last[last.len() - tail..]).collect();
        *v.last_mut().unwrap() = s;
    }
    v
}

/// What the status bar shows right of the breadcrumb, besides the battery.
#[derive(Clone, Copy, Debug, Default)]
pub struct Status<'a> {
    pub clock: Option<&'a str>,
    pub wifi: bool,
    pub bt: bool,
    /// Position `.0` of `.1`, as page dots.
    pub page: Option<(usize, usize)>,
}

const WIFI: [&str; 9] = ["..#####..", ".#.....#.", "#..###..#", "..#...#..", ".#.###.#.", "...#.#...", "....#....", "....#....", "........."];
const BT: [&str; 11] = ["..##...", "..#.#..", "#.#..#.", ".##.#..", "..##...", ".##.#..", "#.#..#.", "..#.#..", "..##...", ".......", "......."];

fn glyph(c: &mut Canvas, x: i32, rows: &[&str], col: Rgb) -> i32 {
    let top = (CELL_H - rows.len() as i32) / 2;
    for (y, row) in rows.iter().enumerate() {
        for (i, b) in row.bytes().enumerate() {
            if b == b'#' {
                c.fill_px(x + i as i32, top + y as i32, 1, 1, col);
            }
        }
    }
    rows[0].len() as i32
}

/// The status bar: breadcrumb (shortened to fit), then right to left battery, clock, page
/// dots and the Wi-Fi and Bluetooth glyphs.
pub fn status_bar(c: &mut Canvas, th: &Theme, crumbs: &[&str], st: &Status) {
    let mut right: Vec<(&str, Tone)> = Vec::new();
    if let Some(t) = st.clock {
        right.push((t, Tone::Text));
    }
    chrome_inner(c, th, crumbs, &right, |c, mut x| {
        if let Some((i, n)) = st.page.filter(|(_, n)| *n > 1) {
            x = page_dots(c, th, x - CELL_W, n, i);
        }
        if st.bt {
            x -= CELL_W + 7;
            glyph(c, x, &BT, th.text);
        }
        if st.wifi {
            x -= CELL_W + 9;
            glyph(c, x, &WIFI, th.text);
        }
        x
    });
}

pub fn chrome(c: &mut Canvas, th: &Theme, crumbs: &[&str], right: &[(&str, Tone)]) {
    chrome_inner(c, th, crumbs, right, |_, x| x);
}

fn chrome_inner(c: &mut Canvas, th: &Theme, crumbs: &[&str], right: &[(&str, Tone)], more: impl FnOnce(&mut Canvas, i32) -> i32) {
    if DEBUG.load(Ordering::Relaxed) {
        *CRUMBS.lock().unwrap_or_else(|e| e.into_inner()) = crumbs.join(" > ");
    }
    c.clear(th.bg);
    c.fill(0, 0, W, STATUS_H, th.bar);
    c.hline(0, STATUS_H, W, th.rule);
    c.hline(0, FOOT_Y - 1, W, th.rule);
    c.fill(0, FOOT_Y, W, CELL_H, th.bar);

    let f = &fonts().s;
    let mut bx = battery(c, th);
    if DEBUG.load(Ordering::Relaxed) {
        let w = fonts().s.width("DBG");
        bx -= w + 4;
        c.fill(bx, 0, w, CELL_H, th.tx);
        fonts().s.draw(c, bx, 0, "DBG", th.bg);
    }
    let rw = spans_width(right);
    let rx = if rw > 0 { bx - 8 - rw } else { bx };
    spans(c, th, rx, 0, right);
    let rx = more(c, rx);

    let room = ((rx - CELL_W - PAD) / CELL_W).max(4) as usize;
    let mut x = PAD;
    let shown = fit_crumbs(crumbs, room);
    let n = shown.len();
    for (i, crumb) in shown.iter().enumerate() {
        let last = i + 1 == n;
        let col = if last { th.text } else { th.dim };
        x = f.draw(c, x, 0, crumb, col);
        if !last {
            x = f.draw(c, x, 0, "/", th.dim);
        }
    }
}

/// Key hints along the bottom, for screens without softkeys.
pub fn hints(c: &mut Canvas, th: &Theme, hints: &[(&str, &str)]) {
    let f = &fonts().s;
    let mut x = PAD;
    for (key, label) in hints {
        if let Some((kb, kf)) = th.key_chip {
            c.fill(x, FOOT_Y, f.width(key), CELL_H, kb);
            x = f.draw(c, x, FOOT_Y, key, kf);
        } else {
            x = f.draw(c, x, FOOT_Y, key, th.text);
        }
        x = f.draw(c, x, FOOT_Y, &format!(" {label}"), th.dim);
        x += 2 * CELL_W;
    }
}

pub struct SelColors {
    pub fg: Rgb,
    pub dim: Rgb,
    pub live: Rgb,
}

pub fn select_box(c: &mut Canvas, th: &Theme, x: i32, y: i32, w: i32, h: i32, selected: bool, boxed: bool) -> SelColors {
    if selected {
        match th.focus {
            Focus::Outline => {
                c.round_fill(x, y, w, h, th.radius, th.sel_bg);
                c.round_stroke(x, y, w, h, th.radius, if boxed { 2 } else { 1 }, th.accent);
            }
            Focus::Fill => c.round_fill(x, y, w, h, th.radius, th.sel_bg),
        }
        SelColors { fg: th.sel_fg, dim: th.sel_dim, live: th.sel_live }
    } else {
        if boxed {
            c.round_fill(x, y, w, h, th.radius, th.panel);
            c.round_stroke(x, y, w, h, th.radius, 1, th.rule);
        }
        SelColors { fg: th.text, dim: th.dim, live: th.live }
    }
}

pub struct Row<'a> {
    pub label: &'a str,
    pub right: &'a str,
    pub right_tone: Tone,
}

/// `text` cut to `w` pixels, ending in "…" when cut.
pub fn fit_px(f: &crate::font::Font, text: &str, w: i32) -> String {
    if f.width(text) <= w {
        return text.to_string();
    }
    let mut s: String = text.to_string();
    while !s.is_empty() && f.width(&format!("{s}…")) > w {
        s.pop();
    }
    if s.is_empty() { String::new() } else { format!("{s}…") }
}

/// `text` cut to `max` characters, ending in "…" when cut.
pub fn fit_chars(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    match max {
        0 => String::new(),
        _ => text.chars().take(max - 1).collect::<String>() + "…",
    }
}

/// `text` hard-cut to its first `max` characters.
pub fn clip(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Words joined into at most `max_lines` lines, each as long as `fits` allows.
pub fn wrap_words(text: &str, max_lines: usize, fits: impl Fn(&str) -> bool) -> Vec<String> {
    let mut lines = vec![String::new()];
    for word in text.split_whitespace() {
        let line = lines.last_mut().expect("never empty");
        if line.is_empty() {
            line.push_str(word);
        } else if fits(&format!("{line} {word}")) {
            line.push(' ');
            line.push_str(word);
        } else if lines.len() == max_lines {
            break;
        } else {
            lines.push(word.to_string());
        }
    }
    lines
}

/// 0-3 dots, cycling a few times a second, after "Listening" and the like.
pub fn dots(t: u64) -> &'static str {
    ["", ".", "..", "..."][((t / 10) % 4) as usize]
}

/// A status message: `title`, a half-row gap, then dim `body` lines. An empty line is a half-row gap.
pub fn message(c: &mut Canvas, th: &Theme, y: i32, title: &str, body: &[&str]) {
    let f = &fonts().s;
    f.draw(c, IN_X, y, title, th.text);
    let mut y = y + CELL_H + CELL_H / 2;
    for line in body {
        if line.is_empty() {
            y += CELL_H / 2;
            continue;
        }
        f.draw(c, IN_X, y, line, th.dim);
        y += CELL_H;
    }
}

/// Dim labels, each with its value `key_w` pixels to the right, one per row.
pub fn fields(c: &mut Canvas, th: &Theme, y: i32, key_w: i32, rows: &[(&str, &str)]) {
    let f = &fonts().s;
    for (i, (k, v)) in rows.iter().enumerate() {
        let y = y + i as i32 * CELL_H;
        f.draw(c, IN_X, y, k, th.dim);
        f.draw(c, IN_X + key_w, y, v, th.text);
    }
}

/// The first row shown when `sel` is selected in a list of `visible` rows.
pub fn list_scroll(visible: usize, sel: usize) -> usize {
    if sel >= visible { sel + 1 - visible } else { 0 }
}

pub fn list(c: &mut Canvas, th: &Theme, x: i32, y: i32, w: i32, visible: usize, rows: &[Row], sel: usize) {
    let sel = sel.min(rows.len().saturating_sub(1));
    let scroll = list_scroll(visible, sel);
    list_window(c, th, x, y, w, visible, &rows[scroll.min(rows.len())..], sel - scroll, rows.len(), scroll);
}

/// [`list`] filling the content area.
pub fn page_list(c: &mut Canvas, th: &Theme, rows: &[Row], sel: usize) {
    list(c, th, IN_X, IN_Y, IN_W, LIST_ROWS, rows, sel);
}

/// [`list`] given only the rows from `scroll` on: `sel` counts from there, `total` is the whole
/// list's length for the scrollbar.
pub fn list_window(c: &mut Canvas, th: &Theme, x: i32, y: i32, w: i32, visible: usize, rows: &[Row], sel: usize, total: usize, scroll: usize) {
    let f = &fonts().s;
    let overflow = total > visible;
    let inner_w = if overflow { w - 4 } else { w };
    for (i, row) in rows.iter().enumerate().take(visible) {
        let ry = y + i as i32 * CELL_H;
        let s = select_box(c, th, x, ry, inner_w, CELL_H, i == sel, false);
        let room = inner_w - 8;
        let right = fit_px(f, row.right, room / 2);
        let gap = if right.is_empty() { 0 } else { f.width(&right) + CELL_W };
        f.draw(c, x + 4, ry, &fit_px(f, row.label, room - gap), s.fg);
        if !right.is_empty() {
            let col = match row.right_tone {
                Tone::Dim => s.dim,
                Tone::Live => s.live,
                Tone::Text => s.fg,
                Tone::Badge(b) => b,
            };
            f.draw(c, x + inner_w - 4 - f.width(&right), ry, &right, col);
        }
    }
    if overflow {
        let track_h = visible as i32 * CELL_H;
        c.fill(x + w - 2, y, 2, track_h, th.rule);
        let thumb_h = (track_h * visible as i32 / total as i32).max(6);
        let max_scroll = (total - visible) as i32;
        let thumb_y = y + (track_h - thumb_h) * scroll as i32 / max_scroll.max(1);
        c.fill(x + w - 2, thumb_y, 2, thumb_h, th.dim);
    }
}

/// Centered modal; `danger` paints the frame in the transmit colour.
/// Characters a dialog line holds before it is cut with …
pub const DIALOG_CHARS: usize = 32;

pub fn dialog(c: &mut Canvas, th: &Theme, title: &str, body: &[&str], buttons: &[(&str, &str)], danger: bool) {
    let f = &fonts().s;
    let w = (DIALOG_CHARS as i32 + 2) * CELL_W;
    let h = (body.len() as i32 + if buttons.is_empty() { 1 } else { 3 }) * CELL_H + 8;
    let x = (W - w) / 2;
    let y = CONTENT_Y + (CONTENT_H - h) / 2;
    let frame = if danger { th.tx } else { th.accent };
    c.round_fill(x, y, w, h, th.radius, th.panel);
    c.round_stroke(x, y, w, h, th.radius, 1, frame);
    f.draw(c, x + 8, y + 4, &fit_chars(title, DIALOG_CHARS), frame);
    for (i, line) in body.iter().enumerate() {
        f.draw(c, x + 8, y + 4 + (i as i32 + 1) * CELL_H, &fit_chars(line, DIALOG_CHARS), th.text);
    }
    let by = y + 4 + (body.len() as i32 + 2) * CELL_H - 4;
    let mut bx = x + 8;
    for (key, label) in buttons {
        bx = spans(c, th, bx, by, &[(key, Tone::Badge(frame)), (&format!(" {label}"), Tone::Text)]) + 2 * CELL_W;
    }
}

/// A softkey: a label drawn above number keys 4-8 and the key it stands for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Soft {
    pub label: &'static str,
    pub key: Key,
    pub danger: bool,
}

pub const fn soft(label: &'static str, key: Key) -> Soft {
    Soft { label, key, danger: false }
}

pub const fn danger(label: &'static str, key: Key) -> Soft {
    Soft { label, key, danger: true }
}

pub const BACK: Soft = soft("Back", Key::Esc);

/// The softkey a number key 4-8 presses when `softs` are shown.
pub fn soft_for(softs: &[Soft], digit: char) -> Option<Key> {
    let pos = (digit as usize).checked_sub('4' as usize).filter(|p| *p < 5)?;
    let i = soft_groups(softs.len()).iter().position(|g| g.contains(&pos))?;
    softs.get(i).map(|s| s.key)
}

/// A message over the status bar: an "OK" badge, or "!" in the alert colour when `error`.
pub fn toast(c: &mut Canvas, th: &Theme, msg: &str, error: bool) {
    c.fill(0, 0, W, CELL_H, th.bar);
    let bx = battery(c, th);
    let room = ((bx - PAD - 8) / CELL_W - 3).max(0) as usize;
    let msg = fit_chars(msg, room);
    let (badge, col) = if error { ("!", th.tx) } else { ("OK", th.live) };
    spans(c, th, PAD, 0, &[(badge, Tone::Badge(col)), (&format!(" {msg}"), Tone::Text)]);
}

/// Width [`page_dots`] takes for `n` positions.
pub fn page_dots_width(n: usize) -> i32 {
    match n {
        0 | 1 => 0,
        n if n <= MAX_DOTS => n as i32 * 8 - 3,
        n => fonts().s.width(&format!("{n}/{n}")),
    }
}

const MAX_DOTS: usize = 10;

/// Position `i` of `n` in the status bar, ending at `right`: dots, or "3/23" when there are many.
pub fn page_dots(c: &mut Canvas, th: &Theme, right: i32, n: usize, i: usize) -> i32 {
    let w = page_dots_width(n);
    let x = right - w;
    if n > MAX_DOTS {
        fonts().s.draw(c, x, 0, &format!("{}/{n}", i + 1), th.dim);
    } else if n > 1 {
        for d in 0..n {
            let (col, size) = if d == i { (th.accent, 5) } else { (th.dim, 3) };
            let off = (5 - size) / 2;
            c.fill(x + d as i32 * 8 + off, 6 + off, size, size, col);
        }
    }
    x
}

/// The key list a Help press shows.
pub fn help_screen(c: &mut Canvas, th: &Theme, keys: &[(&str, &str)]) {
    let f = &fonts().s;
    chrome(c, th, &["Keys"], &[]);
    softkey_bar(c, th, &[soft("Close", Key::Esc)]);
    let key_w = keys.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(4) as i32 + 1;
    let room = (W - 2 * PAD) / CELL_W - key_w;
    for (i, (k, label)) in keys.iter().take((IN_H / CELL_H) as usize).enumerate() {
        let y = IN_Y + i as i32 * CELL_H;
        f.draw(c, PAD, y, k, th.live);
        f.draw(c, PAD + key_w * CELL_W, y, &clip(label, room.max(0) as usize), th.text);
    }
}

pub const KEY_CENTERS: [i32; 5] = [49, 105, 161, 217, 273];
const KEY_W: i32 = 56;

pub fn soft_groups(n: usize) -> &'static [&'static [usize]] {
    match n {
        1 => &[&[0, 1, 2, 3, 4]],
        2 => &[&[0, 1], &[3, 4]],
        _ => &[&[0, 1], &[2], &[3, 4]],
    }
}

pub fn softkey_bar(c: &mut Canvas, th: &Theme, softs: &[Soft]) {
    let f = &fonts().s;
    c.fill(0, FOOT_Y, W, CELL_H, th.bar);
    for (soft, keys) in softs.iter().zip(soft_groups(softs.len())) {
        let first = *keys.first().unwrap_or(&0);
        let last = *keys.last().unwrap_or(&0);
        let x0 = KEY_CENTERS[first] - KEY_W / 2 + 2;
        let x1 = KEY_CENTERS[last] + KEY_W / 2 - 2;
        let (bg, fg) = th.key_chip.unwrap_or((th.panel, th.text));
        let fg = if soft.danger { th.tx } else { fg };
        c.round_fill(x0, FOOT_Y, x1 - x0, CELL_H, th.radius, bg);
        if let Some(line) = if soft.danger { Some(th.tx) } else { th.soft_outline } {
            c.round_stroke(x0, FOOT_Y, x1 - x0, CELL_H, th.radius, 1, line);
        }
        let label = clip(soft.label, ((x1 - x0 - 4) / CELL_W) as usize);
        f.draw(c, x0 + (x1 - x0 - f.width(&label)) / 2, FOOT_Y, &label, fg);
    }
}

pub fn signal(c: &mut Canvas, x: i32, y: i32, dbm: i32, on: Rgb, off: Rgb) {
    let lvl = match dbm {
        d if d > -55 => 5,
        d if d > -65 => 4,
        d if d > -75 => 3,
        d if d > -85 => 2,
        _ => 1,
    };
    for i in 0..5 {
        let h = 3 + i * 2;
        c.fill(x + i * 4, y + 13 - h, 3, h, if i < lvl { on } else { off });
    }
}

pub fn center_line(c: &mut Canvas, y: i32, text: &str, col: Rgb) {
    let f = &fonts().s;
    f.draw(c, (W - f.width(text)) / 2, y, text, col);
}

/// A screen whose subject is gone (deleted, out of range): only why.
pub fn gone(c: &mut Canvas, th: &Theme, crumbs: &[&str], why: &str) {
    chrome(c, th, crumbs, &[]);
    center_line(c, IN_Y + 48, why, th.dim);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_keys_press_the_softkey_above_them() {
        let two = [BACK, soft("Open", Key::Enter)];
        assert_eq!(soft_for(&two, '4'), Some(Key::Esc));
        assert_eq!(soft_for(&two, '5'), Some(Key::Esc));
        assert_eq!(soft_for(&two, '6'), None, "6 is the dead gap");
        assert_eq!(soft_for(&two, '8'), Some(Key::Enter));
        assert_eq!(soft_for(&[BACK], '7'), Some(Key::Esc));
        let three = [BACK, soft("Mid", Key::Help), soft("Go", Key::Enter)];
        assert_eq!(soft_for(&three, '6'), Some(Key::Help));
        assert_eq!(soft_for(&three, '3'), None);
        assert_eq!(soft_for(&three, '9'), None);
    }

    #[test]
    fn many_pages_switch_from_dots_to_a_count() {
        assert_eq!(page_dots_width(1), 0);
        assert_eq!(page_dots_width(3), 21);
        assert_eq!(page_dots_width(23), fonts().s.width("23/23"));
    }

    #[test]
    fn crumbs_that_fit_are_untouched() {
        assert_eq!(fit_crumbs(&["Sub-GHz", "Saved", "doorbell"], 30), vec!["Sub-GHz", "Saved", "doorbell"]);
    }

    #[test]
    fn leading_crumbs_collapse_first() {
        assert_eq!(fit_crumbs(&["Sub-GHz", "Saved", "garage-left"], 20), vec!["…", "Saved", "garage-left"]);
        assert_eq!(fit_crumbs(&["Sub-GHz", "Saved", "garage-left"], 14), vec!["…", "garage-left"]);
    }

    #[test]
    fn long_last_crumb_is_shortened_in_the_middle() {
        let v = fit_crumbs(&["Sub-GHz", "Saved", "scan1752-04-princeton"], 20);
        let total: usize = v.iter().map(|s| s.chars().count()).sum::<usize>() + v.len() - 1;
        assert!(total <= 20, "{v:?}");
        assert_eq!(v[0], "…");
        assert!(v[1].starts_with("scan") && v[1].ends_with("princeton") && v[1].contains('…'), "{v:?}");
    }
}
