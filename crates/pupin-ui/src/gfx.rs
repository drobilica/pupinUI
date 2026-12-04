//! Software canvas in the panel's native RGB565 format (320x170).

pub const W: i32 = 320;
pub const H: i32 = 170;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

impl Rgb {
    pub const fn hex(v: u32) -> Self {
        Rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub const fn to565(self) -> u16 {
        (((self.0 as u16) >> 3) << 11) | (((self.1 as u16) >> 2) << 5) | ((self.2 as u16) >> 3)
    }
}

pub fn expand565(v: u16) -> (u8, u8, u8) {
    let r = ((v >> 11) & 0x1f) as u8;
    let g = ((v >> 5) & 0x3f) as u8;
    let b = (v & 0x1f) as u8;
    ((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2))
}

pub struct Canvas {
    pub px: Vec<u16>,
    pub texts: Vec<(i32, i32, i32, i32, String)>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new()
    }
}

impl Canvas {
    pub fn new() -> Self {
        Canvas { px: vec![0; (W * H) as usize], texts: Vec::new() }
    }

    #[inline]
    pub fn set(&mut self, x: i32, y: i32, c: u16) {
        if (0..W).contains(&x) && (0..H).contains(&y) {
            self.px[(y * W + x) as usize] = c;
        }
    }

    pub fn clear(&mut self, c: Rgb) {
        self.px.fill(c.to565());
        self.texts.clear();
    }

    pub fn note_text(&mut self, x: i32, y: i32, w: i32, h: i32, text: &str) {
        if w > 0 {
            self.texts.push((x, y, w, h, text.to_string()));
        }
    }

    pub fn text_dump(&self, sel_bg: Rgb) -> String {
        let (cols, rows) = ((W / 8) as usize, ((H + 15) / 16) as usize);
        let mut grid = vec![vec![' '; cols]; rows];
        let sel = sel_bg.to565();
        let mut pieces: Vec<(usize, usize, usize, bool)> = Vec::new();
        for (x, y, w, h, text) in &self.texts {
            let row = ((y + h / 2) / 16).clamp(0, rows as i32 - 1) as usize;
            let col = (x / 8).max(0) as usize;
            let (bx, by) = ((x - 2).max(0), (y + h / 2).min(H - 1));
            pieces.push((row, col, ((x + w) / 8) as usize, self.px[(by * W + bx) as usize] == sel));
            for (cell, ch) in grid[row].iter_mut().skip(col).zip(text.chars()) {
                *cell = ch;
            }
        }
        pieces.sort();
        let mut prev: Option<(usize, usize, bool)> = None;
        for (row, start, end, selected) in pieces {
            let continues = matches!(prev, Some((r, e, true)) if r == row && start <= e + 2);
            if selected && !continues && start > 0 && grid[row][start - 1] == ' ' {
                grid[row][start - 1] = '>';
            }
            prev = Some((row, end, selected));
        }
        grid.iter().map(|r| r.iter().collect::<String>().trim_end().to_string()).collect::<Vec<_>>().join("\n")
    }

    /// Text drawn off screen or over other text, for layout tests.
    pub fn layout_problems(&self) -> Vec<String> {
        let mut out = Vec::new();
        for (i, a) in self.texts.iter().enumerate() {
            if a.0 < 0 || a.1 < 0 || a.0 + a.2 > W || a.1 + a.3 > H {
                out.push(format!("text off screen at {a:?}"));
            }
            for b in &self.texts[i + 1..] {
                let ix = (a.0 + a.2).min(b.0 + b.2) - a.0.max(b.0);
                let iy = (a.1 + a.3).min(b.1 + b.3) - a.1.max(b.1);
                if ix > 0 && iy > 0 {
                    out.push(format!("text overlaps: {a:?} and {b:?}"));
                }
            }
        }
        out
    }

    pub fn fill(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        self.fill_px(x, y, w, h, c);
        if w >= 8 && h >= 16 {
            self.texts.retain(|t| !(t.0 >= x && t.1 >= y && t.0 + t.2 <= x + w && t.1 + t.3 <= y + h));
        }
    }

    pub fn fill_px(&mut self, x: i32, y: i32, w: i32, h: i32, c: Rgb) {
        let (x0, y0) = (x.max(0), y.max(0));
        let (x1, y1) = ((x + w).min(W), (y + h).min(H));
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let v = c.to565();
        for yy in y0..y1 {
            let row = (yy * W) as usize;
            self.px[row + x0 as usize..row + x1 as usize].fill(v);
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, c: Rgb) {
        self.fill(x, y, w, 1, c);
    }

    pub fn round_fill(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, c: Rgb) {
        if r <= 0 {
            return self.fill(x, y, w, h, c);
        }
        for i in 0..h {
            let inset = corner_inset(r, i, h);
            self.fill_px(x + inset, y + i, w - 2 * inset, 1, c);
        }
        self.texts.retain(|t| !(t.0 >= x && t.1 >= y && t.0 + t.2 <= x + w && t.1 + t.3 <= y + h));
    }

    pub fn round_stroke(&mut self, x: i32, y: i32, w: i32, h: i32, r: i32, t: i32, c: Rgb) {
        for i in 0..h {
            let inset = if r > 0 { corner_inset(r, i, h) } else { 0 };
            if i < t || i >= h - t {
                self.fill_px(x + inset, y + i, w - 2 * inset, 1, c);
            } else {
                self.fill_px(x + inset, y + i, t, 1, c);
                self.fill_px(x + w - inset - t, y + i, t, 1, c);
            }
        }
    }

    /// `img` with its top-left corner at (x, y), alpha-blended over what is there.
    pub fn blit(&mut self, img: &crate::image::Image, x: i32, y: i32) {
        for iy in 0..img.h {
            for ix in 0..img.w {
                let (r, g, b, a) = img.rgba[iy * img.w + ix];
                if a == 0 {
                    continue;
                }
                let (px, py) = (x + ix as i32, y + iy as i32);
                if !(0..W).contains(&px) || !(0..H).contains(&py) {
                    continue;
                }
                let i = (py * W + px) as usize;
                let c = if a == 255 {
                    Rgb(r, g, b)
                } else {
                    let (br, bg, bb) = expand565(self.px[i]);
                    let mix = |f: u8, b: u8| ((f as u32 * a as u32 + b as u32 * (255 - a as u32)) / 255) as u8;
                    Rgb(mix(r, br), mix(g, bg), mix(b, bb))
                };
                self.px[i] = c.to565();
            }
        }
    }

    /// Rows that differ from `prev`, as (first_row, row_count) runs.
    pub fn changed_rows(&self, prev: &Canvas) -> Vec<(i32, i32)> {
        let mut runs = Vec::new();
        let mut start: Option<i32> = None;
        for y in 0..H {
            let a = &self.px[(y * W) as usize..((y + 1) * W) as usize];
            let b = &prev.px[(y * W) as usize..((y + 1) * W) as usize];
            match (a != b, start) {
                (true, None) => start = Some(y),
                (false, Some(s)) => {
                    runs.push((s, y - s));
                    start = None;
                }
                _ => {}
            }
        }
        if let Some(s) = start {
            runs.push((s, H - s));
        }
        runs
    }
}

fn corner_inset(r: i32, i: i32, h: i32) -> i32 {
    let d = if i < r { r - i } else if i >= h - r { i - (h - r) + 1 } else { 0 };
    if d == 0 {
        return 0;
    }
    let dy = d as f32 - 0.5;
    let dx = ((r * r) as f32 - dy * dy).max(0.0).sqrt();
    (r as f32 - dx).round() as i32
}
