//! A desktop window standing in for the panel and keyboard (feature `sim`).
//! Arrows, Enter, Esc, Backspace, Tab, Ctrl and letters type as on the device; F1 is Help; a click on
//! the softkey bar presses the number key under it. F5/F6 brightness, F7/F8 volume, F9 mute
//! and F12 screenshot stand in for the Fn-layer keys.

use crate::gfx::{Canvas, H, W, expand565};
use crate::key::Key;
use crate::ui::{FOOT_Y, KEY_CENTERS};
use minifb::{Key as K, KeyRepeat, MouseButton, MouseMode, WindowOptions};

pub struct Window {
    win: minifb::Window,
    buf: Vec<u32>,
    scale: usize,
    was_down: bool,
}

impl Window {
    pub fn open(title: &str, scale: usize) -> Result<Window, String> {
        let mut win = minifb::Window::new(title, W as usize * scale, H as usize * scale, WindowOptions::default()).map_err(|e| e.to_string())?;
        win.set_target_fps(30);
        Ok(Window { win, buf: vec![0; (W * H) as usize * scale * scale], scale, was_down: false })
    }

    pub fn is_open(&self) -> bool {
        self.win.is_open()
    }

    pub fn set_title(&mut self, title: &str) {
        self.win.set_title(title);
    }

    /// Shows `canvas` at `light` percent (0 is a dark screen); waits for the next frame.
    pub fn show(&mut self, canvas: &Canvas, light: u8) {
        let (s, w) = (self.scale, W as usize * self.scale);
        let k = u32::from(light.min(100));
        for (i, px) in self.buf.iter_mut().enumerate() {
            let (x, y) = (i % w / s, i / w / s);
            let (r, g, b) = expand565(canvas.px[y * W as usize + x]);
            let f = |v: u8| v as u32 * k / 100;
            *px = f(r) << 16 | f(g) << 8 | f(b);
        }
        let _ = self.win.update_with_buffer(&self.buf, w, H as usize * s);
    }

    pub fn keys(&mut self) -> Vec<Key> {
        let shift = self.win.is_key_down(K::LeftShift) || self.win.is_key_down(K::RightShift);
        let ctrl = self.win.is_key_down(K::LeftCtrl) || self.win.is_key_down(K::RightCtrl);
        let mut keys: Vec<Key> = self
            .win
            .get_keys_pressed(KeyRepeat::Yes)
            .into_iter()
            .filter_map(|k| map(k, shift))
            .map(|k| match k {
                Key::Char(c) if ctrl => Key::Ctrl(c.to_ascii_lowercase()),
                k => k,
            })
            .collect();
        let down = self.win.get_mouse_down(MouseButton::Left);
        if down && !self.was_down
            && let Some((x, y)) = self.win.get_mouse_pos(MouseMode::Discard)
        {
            let (x, y) = (x as i32 / self.scale as i32, y as i32 / self.scale as i32);
            if y >= FOOT_Y
                && let Some((i, _)) = KEY_CENTERS.iter().enumerate().find(|(_, c)| (x - **c).abs() <= 28)
            {
                keys.push(Key::Char((b'4' + i as u8) as char));
            }
        }
        self.was_down = down;
        keys
    }
}

fn map(k: K, shift: bool) -> Option<Key> {
    Some(match k {
        K::Up if shift => Key::PageUp,
        K::Down if shift => Key::PageDown,
        K::Up => Key::Up,
        K::Down => Key::Down,
        K::Tab => Key::Tab,
        K::Left => Key::Left,
        K::Right => Key::Right,
        K::Enter | K::NumPadEnter => Key::Enter,
        K::Escape => Key::Esc,
        K::Backspace => Key::Back,
        K::F1 => Key::Help,
        K::F5 => Key::BrightnessDown,
        K::F6 => Key::BrightnessUp,
        K::F7 => Key::VolumeDown,
        K::F8 => Key::VolumeUp,
        K::F9 => Key::Mute,
        K::F12 => Key::Screenshot,
        K::Space => Key::Char(' '),
        K::Minus => Key::Char(if shift { '_' } else { '-' }),
        other => {
            let name = format!("{other:?}");
            let c = match name.as_str() {
                n if n.len() == 1 => n.chars().next()?,
                n if n.starts_with("Key") && n.len() == 4 => n.chars().nth(3)?,
                _ => return None,
            };
            Key::Char(if shift { c.to_ascii_uppercase() } else { c.to_ascii_lowercase() })
        }
    })
}
