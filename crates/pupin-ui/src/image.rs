//! PNG icons in and screenshots out.

use crate::gfx::{Canvas, H, Rgb, W, expand565};
use std::io;
use std::path::Path;

#[derive(Clone, Debug, PartialEq)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<(u8, u8, u8, u8)>,
}

impl Image {
    pub fn load(path: &Path) -> io::Result<Image> {
        Self::decode(std::fs::File::open(path)?)
    }

    pub fn decode(r: impl io::Read) -> io::Result<Image> {
        let mut dec = png::Decoder::new(r);
        dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
        let mut reader = dec.read_info().map_err(io::Error::other)?;
        let (w, h) = (reader.info().width as usize, reader.info().height as usize);
        if w == 0 || h == 0 || w > 1024 || h > 1024 {
            return Err(io::Error::other(format!("icon is {w}x{h}")));
        }
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).map_err(io::Error::other)?;
        let px = &buf[..info.buffer_size()];
        let rgba = match info.color_type {
            png::ColorType::Rgba => px.as_chunks::<4>().0.iter().map(|p| (p[0], p[1], p[2], p[3])).collect(),
            png::ColorType::Rgb => px.as_chunks::<3>().0.iter().map(|p| (p[0], p[1], p[2], 255)).collect(),
            png::ColorType::GrayscaleAlpha => px.as_chunks::<2>().0.iter().map(|p| (p[0], p[0], p[0], p[1])).collect(),
            png::ColorType::Grayscale => px.iter().map(|&v| (v, v, v, 255)).collect(),
            png::ColorType::Indexed => return Err(io::Error::other("palette not expanded")),
        };
        Ok(Image { w, h, rgba })
    }

    /// Scaled to fit a `side`x`side` box: whole-number enlargement keeps pixel art sharp,
    /// larger pictures are averaged down.
    pub fn fit(&self, side: usize) -> Image {
        let big = self.w.max(self.h);
        if big <= side {
            let k = side / big;
            if k <= 1 {
                return self.clone();
            }
            let (w, h) = (self.w * k, self.h * k);
            let rgba = (0..w * h).map(|i| self.rgba[(i / w / k) * self.w + (i % w) / k]).collect();
            return Image { w, h, rgba };
        }
        let (w, h) = ((self.w * side / big).max(1), (self.h * side / big).max(1));
        let mut rgba = Vec::with_capacity(w * h);
        for y in 0..h {
            let (y0, y1) = (y * self.h / h, ((y + 1) * self.h / h).max(y * self.h / h + 1));
            for x in 0..w {
                let (x0, x1) = (x * self.w / w, ((x + 1) * self.w / w).max(x * self.w / w + 1));
                let mut sum = [0u32; 4];
                for sy in y0..y1 {
                    for sx in x0..x1 {
                        let (r, g, b, a) = self.rgba[sy * self.w + sx];
                        let a32 = a as u32;
                        sum[0] += r as u32 * a32;
                        sum[1] += g as u32 * a32;
                        sum[2] += b as u32 * a32;
                        sum[3] += a32;
                    }
                }
                let n = ((y1 - y0) * (x1 - x0)) as u32;
                let px = match sum[3] {
                    0 => (0, 0, 0, 0),
                    a => ((sum[0] / a) as u8, (sum[1] / a) as u8, (sum[2] / a) as u8, (a / n) as u8),
                };
                rgba.push(px);
            }
        }
        Image { w, h, rgba }
    }

    /// Every pixel in `c`, keeping its alpha: for one-colour icons drawn in a theme's colour.
    pub fn tinted(&self, c: Rgb) -> Image {
        let rgba = self.rgba.iter().map(|&(r, g, b, a)| {
            let lum = (r as u32 * 3 + g as u32 * 6 + b as u32) / 10;
            let k = |v: u8| (v as u32 * lum / 255) as u8;
            (k(c.0), k(c.1), k(c.2), a)
        });
        Image { w: self.w, h: self.h, rgba: rgba.collect() }
    }
}

pub fn save_png(c: &Canvas, path: &Path) -> io::Result<()> {
    let mut rgb = Vec::with_capacity((W * H * 3) as usize);
    for &p in &c.px {
        let (r, g, b) = expand565(p);
        rgb.extend([r, g, b]);
    }
    let file = io::BufWriter::new(std::fs::File::create(path)?);
    let mut enc = png::Encoder::new(file, W as u32, H as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().map_err(io::Error::other)?.write_image_data(&rgb).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: usize, h: usize, px: (u8, u8, u8, u8)) -> Image {
        Image { w, h, rgba: vec![px; w * h] }
    }

    #[test]
    fn pixel_art_grows_by_whole_steps_and_big_icons_shrink() {
        let small = solid(16, 16, (255, 0, 0, 255)).fit(64);
        assert_eq!((small.w, small.h), (64, 64));
        let odd = solid(30, 20, (1, 2, 3, 255)).fit(64);
        assert_eq!((odd.w, odd.h), (60, 40));
        let big = solid(256, 128, (10, 20, 30, 128)).fit(64);
        assert_eq!((big.w, big.h), (64, 32));
        assert_eq!(big.rgba[0], (10, 20, 30, 128));
    }

    #[test]
    fn screenshots_round_trip_through_png() {
        let mut c = Canvas::new();
        c.fill(10, 10, 20, 20, Rgb(255, 255, 255));
        let path = std::env::temp_dir().join(format!("pupin-ui-shot-{}.png", std::process::id()));
        save_png(&c, &path).unwrap();
        let img = Image::load(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!((img.w, img.h), (W as usize, H as usize));
        assert_eq!(img.rgba[15 * W as usize + 15], (255, 255, 255, 255));
        assert_eq!(img.rgba[0], (0, 0, 0, 255));
    }
}
