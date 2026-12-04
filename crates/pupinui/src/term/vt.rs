//! The screen model: a subset of the Linux console (`TERM=linux`) fed bytes, read as cells.

use std::collections::VecDeque;

pub const SCROLLBACK: usize = 500;
const MAX_PARAMS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Index(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Attr {
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub underline: bool,
    pub reverse: bool,
}

/// `ch` is '\0' in the right half of a wide character.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub ch: char,
    pub attr: Attr,
}

impl Default for Cell {
    fn default() -> Self {
        Cell { ch: ' ', attr: Attr::default() }
    }
}

type Row = Vec<Cell>;

#[derive(Clone, Copy, Default)]
struct Saved {
    x: usize,
    y: usize,
    attr: Attr,
    origin: bool,
    graphics: [bool; 2],
    gl: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Ground,
    Esc,
    EscInter(u8),
    Csi,
    Osc(usize),
    /// DCS, APC, PM and SOS strings, skipped up to their terminator.
    Skip,
    SkipEsc,
}

pub struct Vt {
    cols: usize,
    rows: usize,
    grid: Vec<Row>,
    main: Option<Vec<Row>>,
    pub scrollback: VecDeque<Row>,
    x: usize,
    y: usize,
    wrap_next: bool,
    attr: Attr,
    top: usize,
    bot: usize,
    saved: Saved,
    pub app_cursor: bool,
    pub cursor_visible: bool,
    autowrap: bool,
    insert: bool,
    origin: bool,
    tabs: Vec<bool>,
    graphics: [bool; 2],
    gl: usize,
    state: State,
    params: Vec<u32>,
    param: Option<u32>,
    private: Option<u8>,
    inter: Option<u8>,
    utf8: u32,
    utf8_left: u8,
    last: Option<char>,
    /// Answers to the program's queries, to be written back to it.
    pub reply: Vec<u8>,
}

impl Vt {
    pub fn new(cols: usize, rows: usize) -> Vt {
        Vt {
            cols,
            rows,
            grid: vec![vec![Cell::default(); cols]; rows],
            main: None,
            scrollback: VecDeque::new(),
            x: 0,
            y: 0,
            wrap_next: false,
            attr: Attr::default(),
            top: 0,
            bot: rows - 1,
            saved: Saved::default(),
            app_cursor: false,
            cursor_visible: true,
            autowrap: true,
            insert: false,
            origin: false,
            tabs: (0..cols).map(|i| i % 8 == 0).collect(),
            graphics: [false; 2],
            gl: 0,
            state: State::Ground,
            params: Vec::new(),
            param: None,
            private: None,
            inter: None,
            utf8: 0,
            utf8_left: 0,
            last: None,
            reply: Vec::new(),
        }
    }

    /// Where the cursor is drawn, when it is shown.
    pub fn cursor(&self) -> Option<(usize, usize)> {
        self.cursor_visible.then_some((self.x, self.y))
    }

    pub fn alt_screen(&self) -> bool {
        self.main.is_some()
    }

    /// Row `r` of the screen as seen `back` lines up into the scrollback.
    pub fn line(&self, back: usize, r: usize) -> &[Cell] {
        let n = self.scrollback.len();
        let i = n - back.min(n) + r;
        if i < n { &self.scrollback[i] } else { &self.grid[i - n] }
    }

    #[cfg(test)]
    pub fn text(&self, r: usize) -> String {
        self.grid[r].iter().filter(|c| c.ch != '\0').map(|c| c.ch).collect::<String>().trim_end().to_string()
    }

    #[cfg(test)]
    pub fn cell(&self, x: usize, y: usize) -> Cell {
        self.grid[y][x]
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        if self.utf8_left > 0 {
            if b & 0xc0 == 0x80 {
                self.utf8 = (self.utf8 << 6) | u32::from(b & 0x3f);
                self.utf8_left -= 1;
                if self.utf8_left == 0 {
                    self.print(char::from_u32(self.utf8).unwrap_or('\u{fffd}'));
                }
                return;
            }
            self.utf8_left = 0;
            self.print('\u{fffd}');
        }
        match self.state {
            State::Osc(n) => return self.osc(b, n),
            State::Skip => {
                match b {
                    0x1b => self.state = State::SkipEsc,
                    0x07 | 0x18 | 0x1a => self.state = State::Ground,
                    _ => {}
                }
                return;
            }
            State::SkipEsc if b == b'\\' => {
                self.state = State::Ground;
                return;
            }
            State::SkipEsc => self.state = State::Esc,
            _ => {}
        }
        if b < 0x20 || b == 0x7f {
            return self.control(b);
        }
        match self.state {
            State::Ground => match b {
                0x20..=0x7e => self.print(b as char),
                0xc2..=0xdf => (self.utf8, self.utf8_left) = (u32::from(b & 0x1f), 1),
                0xe0..=0xef => (self.utf8, self.utf8_left) = (u32::from(b & 0x0f), 2),
                0xf0..=0xf4 => (self.utf8, self.utf8_left) = (u32::from(b & 0x07), 3),
                _ => self.print('\u{fffd}'),
            },
            State::Esc => self.esc(b),
            State::EscInter(i) => {
                self.state = State::Ground;
                match (i, b) {
                    (b'(', _) => self.graphics[0] = b == b'0',
                    (b')', _) => self.graphics[1] = b == b'0',
                    (b'#', b'8') => {
                        for row in &mut self.grid {
                            row.fill(Cell { ch: 'E', attr: Attr::default() });
                        }
                    }
                    _ => {}
                }
            }
            State::Csi => self.csi_byte(b),
            _ => {}
        }
    }

    fn osc(&mut self, b: u8, n: usize) {
        let first = n == 0;
        self.state = match b {
            0x07 | 0x18 | 0x1a => State::Ground,
            0x1b => State::SkipEsc,
            b'R' if first => State::Ground,
            b'P' if first => State::Osc(100),
            _ if n == 106 => State::Ground,
            _ if n >= 100 => State::Osc(n + 1),
            _ => State::Osc(1),
        };
    }

    fn control(&mut self, b: u8) {
        match b {
            0x08 => {
                self.wrap_next = false;
                self.x = self.x.saturating_sub(1);
            }
            0x09 => self.tab(1),
            0x0a..=0x0c => self.linefeed(),
            0x0d => {
                self.wrap_next = false;
                self.x = 0;
            }
            0x0e => self.gl = 1,
            0x0f => self.gl = 0,
            0x18 | 0x1a => self.state = State::Ground,
            0x1b => self.state = State::Esc,
            _ => {}
        }
    }

    fn esc(&mut self, b: u8) {
        self.state = State::Ground;
        match b {
            b'[' => {
                self.state = State::Csi;
                self.params.clear();
                self.param = None;
                self.private = None;
                self.inter = None;
            }
            b']' => self.state = State::Osc(0),
            b'P' | b'X' | b'^' | b'_' => self.state = State::Skip,
            b'(' | b')' | b'#' | b'%' | b' ' | b'*' | b'+' => self.state = State::EscInter(b),
            b'7' => self.save(),
            b'8' => self.restore(),
            b'D' => self.linefeed(),
            b'E' => {
                self.x = 0;
                self.linefeed();
            }
            b'M' => self.reverse_index(),
            b'H' => self.tabs[self.x] = true,
            b'c' => self.reset(),
            _ => {}
        }
    }

    fn csi_byte(&mut self, b: u8) {
        match b {
            b'0'..=b'9' => self.param = Some((self.param.unwrap_or(0) * 10 + u32::from(b - b'0')).min(9999)),
            b';' | b':' => {
                if self.params.len() < MAX_PARAMS {
                    self.params.push(self.param.unwrap_or(0));
                }
                self.param = None;
            }
            b'<'..=b'?' => {
                if self.params.is_empty() && self.param.is_none() {
                    self.private = Some(b);
                }
            }
            0x20..=0x2f => self.inter = Some(b),
            0x40..=0x7e => {
                if (self.param.is_some() || !self.params.is_empty()) && self.params.len() < MAX_PARAMS {
                    self.params.push(self.param.unwrap_or(0));
                }
                self.state = State::Ground;
                self.csi(b);
            }
            _ => self.state = State::Ground,
        }
    }

    fn p(&self, i: usize, default: usize) -> usize {
        match self.params.get(i) {
            Some(&v) if v > 0 => v as usize,
            _ => default,
        }
    }

    fn csi(&mut self, f: u8) {
        if self.inter.is_some() {
            if self.inter == Some(b'!') && f == b'p' {
                self.soft_reset();
            }
            return;
        }
        if self.private == Some(b'?') {
            if f == b'h' || f == b'l' {
                for m in self.params.clone() {
                    self.private_mode(m, f == b'h');
                }
            }
            return;
        }
        if self.private.is_some() {
            return;
        }
        let n = self.p(0, 1);
        if !matches!(f, b'm' | b'n' | b'c' | b'h' | b'l' | b'g' | b's') {
            self.wrap_next = false;
        }
        match f {
            b'@' => self.insert_chars(n),
            b'A' => self.y = if self.y >= self.top { self.y.saturating_sub(n).max(self.top) } else { self.y.saturating_sub(n) },
            b'B' | b'e' => self.down(n),
            b'C' | b'a' => self.x = (self.x + n).min(self.cols - 1),
            b'D' => self.x = self.x.saturating_sub(n),
            b'E' => {
                self.down(n);
                self.x = 0;
            }
            b'F' => {
                self.y = if self.y >= self.top { self.y.saturating_sub(n).max(self.top) } else { self.y.saturating_sub(n) };
                self.x = 0;
            }
            b'G' | b'`' => self.x = (n - 1).min(self.cols - 1),
            b'H' | b'f' => {
                let (r, c) = (self.p(0, 1), self.p(1, 1));
                self.goto(r - 1, c - 1);
            }
            b'd' => self.goto(n - 1, self.x),
            b'J' => self.erase_display(self.p(0, 0)),
            b'K' => self.erase_line(self.p(0, 0)),
            b'L' => self.insert_lines(n),
            b'M' => self.delete_lines(n),
            b'P' => self.delete_chars(n),
            b'X' => {
                let blank = self.blank();
                let end = (self.x + n).min(self.cols);
                self.grid[self.y][self.x..end].fill(blank);
            }
            b'S' => self.scroll_up(n),
            b'T' => self.scroll_down(n),
            b'I' => self.tab(n),
            b'Z' => {
                for _ in 0..n {
                    self.x = (0..self.x).rev().find(|&i| self.tabs[i]).unwrap_or(0);
                }
            }
            b'b' => {
                if let Some(c) = self.last {
                    for _ in 0..n.min(self.cols * self.rows) {
                        self.print(c);
                    }
                }
            }
            b'c' => self.reply.extend_from_slice(b"\x1b[?6c"),
            b'g' => match self.p(0, 0) {
                0 => self.tabs[self.x] = false,
                3 => self.tabs.fill(false),
                _ => {}
            },
            b'h' | b'l' if self.params.contains(&4) => self.insert = f == b'h',
            b'm' => self.sgr(),
            b'n' => match self.p(0, 0) {
                5 => self.reply.extend_from_slice(b"\x1b[0n"),
                6 => {
                    let row = if self.origin { self.y.saturating_sub(self.top) } else { self.y };
                    self.reply.extend_from_slice(format!("\x1b[{};{}R", row + 1, self.x + 1).as_bytes());
                }
                _ => {}
            },
            b'r' => {
                let (t, b) = (self.p(0, 1) - 1, self.p(1, self.rows).min(self.rows) - 1);
                if t < b {
                    (self.top, self.bot) = (t, b);
                    self.goto(0, 0);
                }
            }
            b's' => self.save(),
            b'u' => self.restore(),
            _ => {}
        }
    }

    fn private_mode(&mut self, mode: u32, on: bool) {
        match mode {
            1 => self.app_cursor = on,
            6 => {
                self.origin = on;
                self.goto(0, 0);
            }
            7 => self.autowrap = on,
            25 => self.cursor_visible = on,
            47 | 1047 => self.alt(on),
            1048 => {
                if on {
                    self.save();
                } else {
                    self.restore();
                }
            }
            1049 => {
                if on {
                    self.save();
                    self.alt(true);
                    self.erase_display(2);
                } else {
                    self.alt(false);
                    self.restore();
                }
            }
            _ => {}
        }
    }

    fn alt(&mut self, on: bool) {
        if on && self.main.is_none() {
            let blank = vec![vec![Cell::default(); self.cols]; self.rows];
            self.main = Some(std::mem::replace(&mut self.grid, blank));
        } else if !on && let Some(m) = self.main.take() {
            self.grid = m;
        }
    }

    fn sgr(&mut self) {
        if self.params.is_empty() {
            self.attr = Attr::default();
        }
        let mut i = 0;
        while i < self.params.len() {
            let a = &mut self.attr;
            match self.params[i] {
                0 => *a = Attr::default(),
                1 => a.bold = true,
                4 => a.underline = true,
                7 => a.reverse = true,
                21 | 22 => a.bold = false,
                24 => a.underline = false,
                27 => a.reverse = false,
                n @ 30..=37 => a.fg = Color::Index((n - 30) as u8),
                39 => a.fg = Color::Default,
                n @ 40..=47 => a.bg = Color::Index((n - 40) as u8),
                49 => a.bg = Color::Default,
                n @ 90..=97 => a.fg = Color::Index((n - 90 + 8) as u8),
                n @ 100..=107 => a.bg = Color::Index((n - 100 + 8) as u8),
                n @ (38 | 48) => {
                    let p = &self.params[i + 1..];
                    let (c, used) = match p {
                        [5, idx, ..] => (Some(from256(*idx)), 2),
                        [2, r, g, b, ..] => (Some(nearest(((*r).min(255) as u8, (*g).min(255) as u8, (*b).min(255) as u8))), 4),
                        _ => (None, p.len()),
                    };
                    if let Some(c) = c {
                        if n == 38 {
                            self.attr.fg = Color::Index(c);
                        } else {
                            self.attr.bg = Color::Index(c);
                        }
                    }
                    i += used;
                }
                _ => {}
            }
            i += 1;
        }
    }

    fn blank(&self) -> Cell {
        Cell { ch: ' ', attr: Attr { bg: self.attr.bg, ..Attr::default() } }
    }

    fn blank_row(&self) -> Row {
        vec![self.blank(); self.cols]
    }

    fn print(&mut self, c: char) {
        let c = if self.graphics[self.gl] { dec_graphics(c) } else { c };
        let w = width(c);
        if w == 0 {
            return;
        }
        if self.wrap_next && self.autowrap {
            self.x = 0;
            self.linefeed();
        }
        self.wrap_next = false;
        if w == 2 && self.x == self.cols - 1 {
            if !self.autowrap {
                return;
            }
            self.grid[self.y][self.x] = self.blank();
            self.x = 0;
            self.linefeed();
        }
        let attr = self.attr;
        let (x, cols) = (self.x, self.cols);
        let row = &mut self.grid[self.y];
        if self.insert {
            for _ in 0..w {
                row.pop();
                row.insert(x, Cell::default());
            }
        }
        row[x] = Cell { ch: c, attr };
        if w == 2 {
            row[x + 1] = Cell { ch: '\0', attr };
        }
        if x + w >= cols {
            self.x = cols - 1;
            self.wrap_next = self.autowrap;
        } else {
            self.x += w;
        }
        self.last = Some(c);
    }

    fn tab(&mut self, n: usize) {
        self.wrap_next = false;
        for _ in 0..n {
            self.x = (self.x + 1..self.cols).find(|&i| self.tabs[i]).unwrap_or(self.cols - 1);
        }
    }

    fn down(&mut self, n: usize) {
        let limit = if self.y <= self.bot { self.bot } else { self.rows - 1 };
        self.y = (self.y + n).min(limit);
    }

    fn goto(&mut self, r: usize, c: usize) {
        self.wrap_next = false;
        self.x = c.min(self.cols - 1);
        self.y = if self.origin { (self.top + r).min(self.bot) } else { r.min(self.rows - 1) };
    }

    fn linefeed(&mut self) {
        self.wrap_next = false;
        if self.y == self.bot {
            self.scroll_up(1);
        } else if self.y < self.rows - 1 {
            self.y += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.wrap_next = false;
        if self.y == self.top {
            self.scroll_down(1);
        } else {
            self.y = self.y.saturating_sub(1);
        }
    }

    fn scroll_up(&mut self, n: usize) {
        for _ in 0..n.min(self.bot - self.top + 1) {
            let gone = self.grid.remove(self.top);
            if self.top == 0 && self.main.is_none() {
                if self.scrollback.len() == SCROLLBACK {
                    self.scrollback.pop_front();
                }
                self.scrollback.push_back(gone);
            }
            let blank = self.blank_row();
            self.grid.insert(self.bot, blank);
        }
    }

    fn scroll_down(&mut self, n: usize) {
        for _ in 0..n.min(self.bot - self.top + 1) {
            self.grid.remove(self.bot);
            let blank = self.blank_row();
            self.grid.insert(self.top, blank);
        }
    }

    fn insert_lines(&mut self, n: usize) {
        if !(self.top..=self.bot).contains(&self.y) {
            return;
        }
        for _ in 0..n.min(self.bot - self.y + 1) {
            self.grid.remove(self.bot);
            let blank = self.blank_row();
            self.grid.insert(self.y, blank);
        }
        self.x = 0;
    }

    fn delete_lines(&mut self, n: usize) {
        if !(self.top..=self.bot).contains(&self.y) {
            return;
        }
        for _ in 0..n.min(self.bot - self.y + 1) {
            self.grid.remove(self.y);
            let blank = self.blank_row();
            self.grid.insert(self.bot, blank);
        }
        self.x = 0;
    }

    fn insert_chars(&mut self, n: usize) {
        let (x, blank) = (self.x, self.blank());
        let row = &mut self.grid[self.y];
        for _ in 0..n.min(self.cols - x) {
            row.pop();
            row.insert(x, blank);
        }
    }

    fn delete_chars(&mut self, n: usize) {
        let (x, blank) = (self.x, self.blank());
        let row = &mut self.grid[self.y];
        for _ in 0..n.min(self.cols - x) {
            row.remove(x);
            row.push(blank);
        }
    }

    fn erase_line(&mut self, how: usize) {
        let blank = self.blank();
        let row = &mut self.grid[self.y];
        match how {
            0 => row[self.x..].fill(blank),
            1 => row[..=self.x].fill(blank),
            2 => row.fill(blank),
            _ => {}
        }
    }

    fn erase_display(&mut self, how: usize) {
        let blank = self.blank();
        match how {
            0 => {
                self.erase_line(0);
                self.grid[self.y + 1..].iter_mut().for_each(|r| r.fill(blank));
            }
            1 => {
                self.erase_line(1);
                self.grid[..self.y].iter_mut().for_each(|r| r.fill(blank));
            }
            2 => self.grid.iter_mut().for_each(|r| r.fill(blank)),
            3 if self.main.is_none() => self.scrollback.clear(),
            _ => {}
        }
    }

    fn save(&mut self) {
        self.saved = Saved { x: self.x, y: self.y, attr: self.attr, origin: self.origin, graphics: self.graphics, gl: self.gl };
    }

    fn restore(&mut self) {
        let s = self.saved;
        (self.x, self.y, self.attr, self.origin, self.graphics, self.gl) = (s.x.min(self.cols - 1), s.y.min(self.rows - 1), s.attr, s.origin, s.graphics, s.gl);
        self.wrap_next = false;
    }

    fn soft_reset(&mut self) {
        (self.insert, self.origin, self.autowrap, self.cursor_visible, self.app_cursor) = (false, false, true, true, false);
        (self.top, self.bot) = (0, self.rows - 1);
        self.attr = Attr::default();
        (self.graphics, self.gl) = ([false; 2], 0);
        self.saved = Saved::default();
    }

    fn reset(&mut self) {
        let scrollback = std::mem::take(&mut self.scrollback);
        *self = Vt { scrollback, ..Vt::new(self.cols, self.rows) };
    }
}

/// Columns a character takes, close to glibc's wcwidth for what shows up in a shell.
fn width(c: char) -> usize {
    let u = c as u32;
    if u < 0x300 {
        return 1;
    }
    match u {
        0x300..=0x36f | 0x200b..=0x200f | 0x20d0..=0x20ff | 0xfe00..=0xfe0f => 0,
        0x1100..=0x115f | 0x2e80..=0x303e | 0x3041..=0x33ff | 0x3400..=0x4dbf | 0x4e00..=0x9fff | 0xa000..=0xa4cf | 0xac00..=0xd7a3 | 0xf900..=0xfaff | 0xfe30..=0xfe4f | 0xff00..=0xff60 | 0xffe0..=0xffe6 | 0x1f300..=0x1f64f | 0x1f900..=0x1f9ff | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

fn dec_graphics(c: char) -> char {
    const MAP: &str = " ◆▒␉␌␍␊°±␤␋┘┐┌└┼⎺⎻─⎼⎽├┤┴┬│≤≥π≠£·";
    match c {
        '_'..='~' => MAP.chars().nth(c as usize - '_' as usize).unwrap_or(c),
        _ => c,
    }
}

const XTERM16: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn nearest(rgb: (u8, u8, u8)) -> u8 {
    let d = |c: &(u8, u8, u8)| [(c.0, rgb.0), (c.1, rgb.1), (c.2, rgb.2)].iter().map(|&(a, b)| (i32::from(a) - i32::from(b)).pow(2)).sum::<i32>();
    (0..16).min_by_key(|&i| d(&XTERM16[i])).unwrap_or(7) as u8
}

fn from256(i: u32) -> u8 {
    match i {
        0..=15 => i as u8,
        16..=231 => {
            let i = i - 16;
            let v = |n: u32| if n == 0 { 0 } else { (55 + n * 40) as u8 };
            nearest((v(i / 36), v(i / 6 % 6), v(i % 6)))
        }
        232..=255 => {
            let g = (8 + (i - 232) * 10) as u8;
            nearest((g, g, g))
        }
        _ => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vt(bytes: &[u8]) -> Vt {
        let mut v = Vt::new(10, 4);
        v.feed(bytes);
        v
    }

    fn screen(v: &Vt) -> Vec<String> {
        (0..v.rows).map(|r| v.text(r)).collect()
    }

    #[test]
    fn prints_and_wraps() {
        let v = vt(b"hello\r\nworld 0123456789");
        assert_eq!(screen(&v), ["hello", "world 0123", "456789", ""]);
        assert_eq!(v.cursor(), Some((6, 2)));
    }

    #[test]
    fn wrap_waits_for_the_next_character() {
        let v = vt(b"0123456789\r\nx");
        assert_eq!(screen(&v), ["0123456789", "x", "", ""]);
    }

    #[test]
    fn scrolls_into_the_scrollback() {
        let v = vt(b"1\r\n2\r\n3\r\n4\r\n5\r\n6");
        assert_eq!(screen(&v), ["3", "4", "5", "6"]);
        assert_eq!(v.scrollback.len(), 2);
        assert_eq!(v.line(2, 0)[0].ch, '1');
        assert_eq!(v.line(1, 3)[0].ch, '5');
        assert_eq!(v.line(99, 0)[0].ch, '1');
    }

    #[test]
    fn scrollback_is_capped() {
        let mut v = Vt::new(10, 4);
        for _ in 0..SCROLLBACK + 50 {
            v.feed(b"x\r\n");
        }
        assert_eq!(v.scrollback.len(), SCROLLBACK);
    }

    #[test]
    fn backspace_cr_and_tab() {
        let v = vt(b"abc\x08\x08X\rY\tZ");
        assert_eq!(screen(&v)[0], "YXc     Z");
    }

    #[test]
    fn cursor_movement() {
        let v = vt(b"\x1b[3;5Ha\x1b[2Ab\x1b[10Cc\x1b[2Gd\x1b[4de\x1b[3Df\x1b[Bg");
        assert_eq!(screen(&v), [" d   b   c", "", "    a", "fge"]);
        assert_eq!(v.cursor(), Some((2, 3)));
    }

    #[test]
    fn erase_line_and_display() {
        let mut v = vt(b"aaaa\r\nbbbb\r\ncccc\x1b[2;3H\x1b[K");
        assert_eq!(screen(&v), ["aaaa", "bb", "cccc", ""]);
        v.feed(b"\x1b[1K");
        assert_eq!(screen(&v), ["aaaa", "", "cccc", ""]);
        v.feed(b"\x1b[J");
        assert_eq!(screen(&v), ["aaaa", "", "", ""]);
        v.feed(b"\x1b[2J");
        assert_eq!(screen(&v), ["", "", "", ""]);
    }

    #[test]
    fn erase_keeps_the_background() {
        let v = vt(b"\x1b[44m\x1b[2J");
        assert_eq!(v.cell(3, 3).attr.bg, Color::Index(4));
    }

    #[test]
    fn scroll_region() {
        let mut v = vt(b"1\r\n2\r\n3\r\n4\x1b[2;3r\x1b[3;1H\nX");
        assert_eq!(screen(&v), ["1", "3", "X", "4"]);
        assert!(v.scrollback.is_empty(), "a region does not feed the scrollback");
        v.feed(b"\x1b[2;1H\x1bMY");
        assert_eq!(screen(&v), ["1", "Y", "3", "4"]);
    }

    #[test]
    fn insert_and_delete_lines_and_chars() {
        let mut v = vt(b"1\r\n2\r\n3\r\n4\x1b[2;1H\x1b[L");
        assert_eq!(screen(&v), ["1", "", "2", "3"]);
        v.feed(b"\x1b[2M");
        assert_eq!(screen(&v), ["1", "3", "", ""]);
        v.feed(b"\x1b[1;1Habcdef\x1b[1;2H\x1b[2P");
        assert_eq!(screen(&v)[0], "adef");
        v.feed(b"\x1b[3@");
        assert_eq!(screen(&v)[0], "a   def");
        v.feed(b"\x1b[1;1H\x1b[2X");
        assert_eq!(screen(&v)[0], "    def");
    }

    #[test]
    fn insert_mode() {
        let v = vt(b"abc\r\x1b[4hXY\x1b[4lZ");
        assert_eq!(screen(&v)[0], "XYZbc");
    }

    #[test]
    fn colours_bold_and_reverse() {
        let v = vt(b"\x1b[1;31ma\x1b[0;7;42mb\x1b[38;5;196mc\x1b[38;2;0;0;250md\x1b[mx\x1b[94my");
        let a = v.cell(0, 0).attr;
        assert!(a.bold && a.fg == Color::Index(1));
        let b = v.cell(1, 0).attr;
        assert!(b.reverse && !b.bold && b.bg == Color::Index(2));
        assert_eq!(v.cell(2, 0).attr.fg, Color::Index(9));
        assert_eq!(v.cell(3, 0).attr.fg, Color::Index(4));
        assert_eq!(v.cell(4, 0).attr, Attr::default());
        assert_eq!(v.cell(5, 0).attr.fg, Color::Index(12));
    }

    #[test]
    fn save_and_restore_cursor() {
        let v = vt(b"ab\x1b7\x1b[4;4Hx\x1b8c\x1b[s\x1b[1;9H\x1b[ud");
        assert_eq!(screen(&v)[0], "abcd");
    }

    #[test]
    fn alternate_screen() {
        let mut v = vt(b"shell\x1b[?1049h\x1b[Hfull");
        assert!(v.alt_screen());
        assert_eq!(screen(&v), ["full", "", "", ""]);
        v.feed(b"\r\n\r\n\r\n\r\n");
        assert!(v.scrollback.is_empty());
        v.feed(b"\x1b[?1049l!");
        assert_eq!(screen(&v), ["shell!", "", "", ""]);
    }

    #[test]
    fn modes() {
        let mut v = vt(b"\x1b[?1h\x1b[?25l");
        assert!(v.app_cursor);
        assert_eq!(v.cursor(), None);
        v.feed(b"\x1b[?1l\x1b[?25h\x1b[?7l0123456789AB");
        assert!(!v.app_cursor);
        assert_eq!(screen(&v)[0], "012345678B");
    }

    #[test]
    fn utf8_and_wide_characters() {
        let v = vt("č→日x".as_bytes());
        assert_eq!(screen(&v)[0], "č→日x");
        assert_eq!(v.cursor(), Some((5, 0)));
        let v = vt(b"a\xffb\xe2\x86");
        assert_eq!(screen(&v)[0], "a\u{fffd}b");
    }

    #[test]
    fn line_drawing_charset() {
        let v = vt(b"\x1b)0\x0elqk\x0fq\x1b(0x\x1b(B");
        assert_eq!(screen(&v)[0], "┌─┐q│");
    }

    #[test]
    fn answers_queries() {
        let mut v = vt(b"\x1b[2;3H\x1b[6n\x1b[c");
        assert_eq!(std::mem::take(&mut v.reply), b"\x1b[2;3R\x1b[?6c");
        v.feed(b"\x1b[5n");
        assert_eq!(v.reply, b"\x1b[0n");
    }

    #[test]
    fn unknown_and_string_sequences_are_skipped() {
        let v = vt(b"a\x1b]0;title\x07b\x1b]Rc\x1b]P0123456d\x1bPq#junk\x1b\\e\x1b[?2004h\x1b[>c\x1b[?1c\x1b[11m\x1b[5 q\x1b=f");
        assert_eq!(screen(&v)[0], "abcdef");
        assert!(v.reply.is_empty());
    }

    #[test]
    fn reset_clears_the_screen() {
        let v = vt(b"abc\x1b[31m\x1b[?25l\x1bc");
        assert_eq!(screen(&v)[0], "");
        assert_eq!(v.cursor(), Some((0, 0)));
    }

    #[test]
    fn a_flood_of_garbage_does_not_panic() {
        let mut v = Vt::new(40, 9);
        let mut x: u32 = 1;
        let bytes: Vec<u8> = (0..200_000)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                [0x1b, b'[', b';', b'?', b'9', b'H', b'r', b'L', b'M', b'@', b'P', b'J', b'\n', b'\r', b'b', b'1'][(x % 16) as usize].max((x >> 8) as u8 & 0x80)
            })
            .collect();
        v.feed(&bytes);
    }
}
