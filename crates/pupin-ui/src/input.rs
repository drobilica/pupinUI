//! The CardputerZero keyboard (tca8418) through evdev. The kernel driver does the Fn and Sym
//! layers itself: Fn+F/X/Z/C are arrows, Fn+H Help, Fn+U/I brightness, Fn+S/D volume, Fn+A
//! mute, Fn+J SysRq (screenshot).
//! Derived from zerotag's input.rs, MIT, Copyright (c) 2026 sukoshi1507.

use crate::key::Key;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const REPEAT_DELAY: Duration = Duration::from_millis(350);
pub const REPEAT_EVERY: Duration = Duration::from_millis(70);
pub const REPEAT_MAX: Duration = Duration::from_secs(10);
pub const LOCK_HOLD: Duration = Duration::from_millis(700);
const TAB: u16 = 15;
const EVENT_SIZE: usize = 24;
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

pub struct Keyboard {
    file: File,
    shift: bool,
    buf: Vec<u8>,
    held: Option<(u16, Key, Instant)>,
    repeat_at: Option<Instant>,
    tab: Option<Instant>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub key: Key,
    /// Made up by the software autorepeat of a held key.
    pub repeat: bool,
}

/// The tca8418's event device, found by its driver name.
pub fn find() -> Option<PathBuf> {
    fs::read_dir("/sys/class/input").ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().to_string_lossy().to_string();
        let dev = fs::read_to_string(entry.path().join("device/name")).unwrap_or_default();
        (name.starts_with("event") && dev.trim().starts_with("tca8418")).then(|| PathBuf::from("/dev/input").join(name))
    })
}

impl Keyboard {
    /// Opens and grabs the keyboard, so nothing else sees its keys.
    pub fn open() -> io::Result<Self> {
        let path = find().ok_or_else(|| io::Error::other("tca8418 keyboard not found"))?;
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(path)?;
        let mut kb = Keyboard::from_file(file);
        kb.grab(true)?;
        Ok(kb)
    }

    fn from_file(file: File) -> Keyboard {
        Keyboard { file, shift: false, buf: Vec::new(), held: None, repeat_at: None, tab: None }
    }

    /// The held key stops repeating until it is pressed again.
    pub fn cancel_repeat(&mut self) {
        self.repeat_at = None;
    }

    pub fn grab(&mut self, on: bool) -> io::Result<()> {
        // SAFETY: EVIOCGRAB takes an int flag on an evdev descriptor we own.
        let r = unsafe { libc::ioctl(self.file.as_raw_fd(), EVIOCGRAB as _, on as libc::c_int) };
        if r != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Drops everything queued and forgets held keys: what another program's user typed.
    pub fn discard(&mut self) {
        let mut chunk = [0u8; EVENT_SIZE * 32];
        while matches!(self.file.read(&mut chunk), Ok(n) if n > 0) {}
        self.buf.clear();
        self.held = None;
        self.repeat_at = None;
        self.tab = None;
        self.shift = false;
    }

    /// When a held key next repeats or a held Tab locks; the keyboard has no autorepeat of
    /// its own.
    pub fn repeat_at(&self) -> Option<Instant> {
        let lock = self.tab.map(|t| t + LOCK_HOLD);
        match (self.repeat_at, lock) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    /// Keys pressed since the last call, and a repeat of the held key when it is due. A key
    /// held longer than [`REPEAT_MAX`] stops repeating.
    pub fn read(&mut self, now: Instant) -> Vec<Press> {
        let mut chunk = [0u8; EVENT_SIZE * 16];
        while let Ok(n @ 1..) = self.file.read(&mut chunk) {
            self.buf.extend_from_slice(&chunk[..n]);
        }
        let mut keys = Vec::new();
        let whole = self.buf.len() / EVENT_SIZE * EVENT_SIZE;
        let events: Vec<u8> = self.buf.drain(..whole).collect();
        for ev in events.as_chunks::<EVENT_SIZE>().0 {
            let kind = u16::from_le_bytes([ev[16], ev[17]]);
            let code = u16::from_le_bytes([ev[18], ev[19]]);
            let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
            if let Some(key) = self.event(kind, code, value, now) {
                keys.push(Press { key, repeat: false });
            }
        }
        if let Some(t) = self.tab
            && now >= t + LOCK_HOLD
        {
            self.tab = None;
            keys.push(Press { key: Key::Lock, repeat: false });
        }
        if let (Some((_, key, since)), Some(at)) = (self.held, self.repeat_at)
            && now >= at
        {
            if now >= since + REPEAT_MAX {
                self.repeat_at = None;
            } else {
                keys.push(Press { key, repeat: true });
                self.repeat_at = Some((at + REPEAT_EVERY).max(now));
            }
        }
        keys
    }

    fn event(&mut self, kind: u16, code: u16, value: i32, now: Instant) -> Option<Key> {
        if kind != 1 {
            return None;
        }
        if code == TAB {
            if value != 2 {
                self.tab = (value == 1).then_some(now);
            }
            return None;
        }
        if code == 42 || code == 54 {
            self.shift = value != 0;
            return None;
        }
        if value == 0 && self.held.is_some_and(|(c, _, _)| c == code) {
            self.held = None;
            self.repeat_at = None;
        }
        if value != 1 {
            return None;
        }
        let k = map_key(code, self.shift);
        self.held = k.map(|k| (code, k, now));
        self.repeat_at = (k.is_some() && repeats(code)).then(|| now + REPEAT_DELAY);
        k
    }
}

impl AsRawFd for Keyboard {
    fn as_raw_fd(&self) -> RawFd {
        self.file.as_raw_fd()
    }
}

fn repeats(code: u16) -> bool {
    matches!(code, 103 | 108 | 105 | 106 | 33 | 45 | 44 | 46 | 14 | 111 | 224 | 225 | 114 | 115)
}

/// An evdev key code as a key; Shift picks capitals and the upper symbols.
pub fn map_key(code: u16, shift: bool) -> Option<Key> {
    let pick = |plain: &[u8], shifted: &[u8], i: usize| (if shift { shifted[i] } else { plain[i] }) as char;
    let letter = |row: &[u8], i: usize| {
        let c = row[i] as char;
        if shift { c.to_ascii_uppercase() } else { c }
    };
    let alt = |plain: char, shifted: char| Key::Char(if shift { shifted } else { plain });
    Some(match code {
        1 => Key::Esc,
        14 | 111 => Key::Back,
        28 | 96 => Key::Enter,
        103 => Key::Up,
        108 => Key::Down,
        105 => Key::Left,
        106 => Key::Right,
        138 => Key::Help,
        224 => Key::BrightnessDown,
        225 => Key::BrightnessUp,
        114 => Key::VolumeDown,
        115 => Key::VolumeUp,
        113 => Key::Mute,
        99 => Key::Screenshot,
        2..=11 => Key::Char(pick(b"1234567890", b"!@#$%^&*()", (code - 2) as usize)),
        12 | 71 => alt('-', '_'),
        70 => Key::Char('_'),
        72 => Key::Char('+'),
        73 => Key::Char('='),
        57 => Key::Char(' '),
        16..=25 => Key::Char(letter(b"qwertyuiop", (code - 16) as usize)),
        30..=38 => Key::Char(letter(b"asdfghjkl", (code - 30) as usize)),
        44..=50 => Key::Char(letter(b"zxcvbnm", (code - 44) as usize)),
        26 => alt('[', '{'),
        27 => alt(']', '}'),
        39 => alt(';', ':'),
        40 => alt('\'', '"'),
        41 => alt('`', '~'),
        43 => alt('\\', '|'),
        51 => alt(',', '<'),
        52 => alt('.', '>'),
        53 => alt('/', '?'),
        55 => Key::Char('*'),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_codes_map_like_the_device_keyboard() {
        assert_eq!(map_key(103, false), Some(Key::Up));
        assert_eq!(map_key(5, false), Some(Key::Char('4')));
        assert_eq!(map_key(5, true), Some(Key::Char('$')));
        assert_eq!(map_key(16, true), Some(Key::Char('Q')));
        assert_eq!(map_key(28, false), Some(Key::Enter));
        assert_eq!(map_key(225, false), Some(Key::BrightnessUp));
        assert_eq!(map_key(99, false), Some(Key::Screenshot));
        assert_eq!(map_key(999, false), None);
    }

    #[test]
    fn held_keys_repeat_for_at_most_ten_seconds() {
        let mut kb = Keyboard::from_file(File::open("/dev/null").unwrap());
        let t0 = Instant::now();
        assert_eq!(kb.event(1, 106, 1, t0), Some(Key::Right));
        assert!(kb.read(t0 + Duration::from_millis(100)).is_empty());
        assert_eq!(kb.read(t0 + REPEAT_DELAY), vec![Press { key: Key::Right, repeat: true }]);
        assert!(kb.read(t0 + REPEAT_MAX).is_empty());
        assert_eq!(kb.repeat_at(), None);
        kb.event(1, 106, 0, t0 + REPEAT_MAX);
        kb.event(1, 103, 1, t0 + REPEAT_MAX);
        kb.cancel_repeat();
        assert!(kb.read(t0 + REPEAT_MAX + REPEAT_DELAY).is_empty());
    }

    #[test]
    fn holding_tab_locks_once() {
        let mut kb = Keyboard::from_file(File::open("/dev/null").unwrap());
        let t0 = Instant::now();
        assert_eq!(kb.event(1, TAB, 1, t0), None);
        assert_eq!(kb.repeat_at(), Some(t0 + LOCK_HOLD));
        assert!(kb.read(t0 + LOCK_HOLD / 2).is_empty());
        assert_eq!(kb.read(t0 + LOCK_HOLD), vec![Press { key: Key::Lock, repeat: false }]);
        assert!(kb.read(t0 + LOCK_HOLD * 3).is_empty(), "once per hold");
        kb.event(1, TAB, 0, t0 + LOCK_HOLD * 3);
        kb.event(1, TAB, 1, t0 + LOCK_HOLD * 4);
        kb.event(1, TAB, 0, t0 + LOCK_HOLD * 4 + LOCK_HOLD / 2);
        assert!(kb.read(t0 + LOCK_HOLD * 6).is_empty(), "a short press does nothing");
    }
}
