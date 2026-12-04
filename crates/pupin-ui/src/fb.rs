//! The 320x170 RGB565 panel through /dev/fb*, sending only the rows that changed.
//! The changed-row flush derives from zerotag's fb.rs, MIT, Copyright (c) 2026 sukoshi1507.

use crate::gfx::{Canvas, H, W};
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::PathBuf;

pub struct Framebuffer {
    file: File,
    device: PathBuf,
    stride: usize,
    prev: Canvas,
    full: bool,
}

impl Framebuffer {
    pub fn open() -> io::Result<Self> {
        for entry in fs::read_dir("/sys/class/graphics")?.flatten() {
            let dir = entry.path();
            let read = |f: &str| fs::read_to_string(dir.join(f)).map(|s| s.trim().to_string());
            let (Ok(size), Ok(bpp), Ok(stride)) = (read("virtual_size"), read("bits_per_pixel"), read("stride")) else { continue };
            if size == format!("{W},{H}") && bpp == "16" {
                let name = entry.file_name().to_string_lossy().to_string();
                let file = OpenOptions::new().read(true).write(true).open(format!("/dev/{name}"))?;
                let stride = stride.parse().map_err(|_| io::Error::other("bad stride"))?;
                return Ok(Framebuffer { file, device: dir.join("device"), stride, prev: Canvas::new(), full: true });
            }
        }
        Err(io::Error::other("no 320x170 16 bpp framebuffer"))
    }

    /// Powers the panel up and re-initialises the ST7789 (it can lose its state; the kernel
    /// cannot tell). Keeps the framebuffer contents and takes about 0.25 s.
    pub fn reset_panel(&self) -> io::Result<()> {
        let on = unblank(&self.file);
        let reset = fs::write(self.device.join("reset"), "1");
        on.and(reset)
    }

    /// The next [`present`](Self::present) sends every row.
    pub fn invalidate(&mut self) {
        self.full = true;
    }

    /// Writes the rows that differ from the last frame; returns how many were sent.
    pub fn present(&mut self, canvas: &Canvas) -> io::Result<i32> {
        let runs = if self.full { vec![(0, H)] } else { canvas.changed_rows(&self.prev) };
        self.full = false;
        let mut scratch = Vec::new();
        let mut rows = 0;
        for (y0, n) in runs {
            let bytes = encode_rows(canvas, y0, n, self.stride, &mut scratch);
            self.file.write_all_at(bytes, y0 as u64 * self.stride as u64)?;
            rows += n;
        }
        self.prev.px.copy_from_slice(&canvas.px);
        Ok(rows)
    }
}

const FBIOBLANK: libc::c_ulong = 0x4611;
const FB_BLANK_UNBLANK: libc::c_int = 0;

/// With fbcon off nothing else powers the panel up, and it shows static until unblanked.
fn unblank(file: &File) -> io::Result<()> {
    // SAFETY: FBIOBLANK takes its argument by value; the fd is open for the call.
    if unsafe { libc::ioctl(file.as_raw_fd(), FBIOBLANK as _, FB_BLANK_UNBLANK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Rows `y0..y0+n` as little-endian RGB565, padded to the framebuffer's `stride`.
pub fn encode_rows<'a>(canvas: &'a Canvas, y0: i32, n: i32, stride: usize, scratch: &'a mut Vec<u8>) -> &'a [u8] {
    scratch.clear();
    for y in y0..y0 + n {
        for &p in &canvas.px[(y * W) as usize..((y + 1) * W) as usize] {
            scratch.extend(p.to_le_bytes());
        }
        scratch.resize(scratch.len() + stride.saturating_sub(W as usize * 2), 0);
    }
    scratch
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_padded_to_the_stride() {
        let mut c = Canvas::new();
        c.px[W as usize] = 0x1234;
        let mut scratch = Vec::new();
        let bytes = encode_rows(&c, 1, 2, 700, &mut scratch);
        assert_eq!(bytes.len(), 1400);
        assert_eq!(&bytes[..2], &[0x34, 0x12]);
    }
}
