//! The CardputerZero keyboard (tca8418) through evdev. The kernel driver does the Fn and Sym
//! layers itself: Fn+F/X/Z/C are arrows, Fn+H Help, Fn+U/I brightness, Fn+S/D volume, Fn+A
//! mute, Fn+J SysRq (screenshot). A short Tab press is Tab, a held one locks. Each key also
//! reports its matrix position (MSC_SCAN, row << 4 | column) whatever layer is on.
//! Derived from zerotag's input.rs, MIT, Copyright (c) 2026 sukoshi1507.

use crate::key::Key;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const REPEAT_DELAY: Duration = Duration::from_millis(350);
pub const REPEAT_EVERY: Duration = Duration::from_millis(70);
pub const REPEAT_MAX: Duration = Duration::from_secs(10);
pub const LOCK_HOLD: Duration = Duration::from_millis(700);
const TAB: u16 = 15;
const EVENT_SIZE: usize = 24;
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

struct Dev {
    path: PathBuf,
    file: File,
    buf: Vec<u8>,
    builtin: bool,
}

/// The built-in keyboard and any other keyboard plugged in or paired, behind one epoll fd.
pub struct Keyboard {
    epoll: OwnedFd,
    devs: Vec<Dev>,
    grabbed: bool,
    shift: bool,
    ctrl: bool,
    alt: bool,
    held: Option<(u16, Key, Instant)>,
    repeat_at: Option<Instant>,
    tab: Option<Instant>,
    scan: Option<u8>,
    scans: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Press {
    pub key: Key,
    /// Made up by the software autorepeat of a held key.
    pub repeat: bool,
}

/// Whether a `capabilities/key` bitmap has the letter rows Q-P and A: a keyboard, not a
/// headphone jack or remote.
fn has_letters(bitmap: &str) -> bool {
    let low = bitmap.split_whitespace().last().and_then(|w| u64::from_str_radix(w, 16).ok()).unwrap_or(0);
    (16..=25).chain([30]).all(|b| low & (1 << b) != 0)
}

/// Event devices of every keyboard, the tca8418 first.
pub fn find() -> Vec<PathBuf> {
    let mut found: Vec<(bool, PathBuf)> = fs::read_dir("/sys/class/input")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let caps = fs::read_to_string(entry.path().join("device/capabilities/key")).unwrap_or_default();
            if !name.starts_with("event") || !has_letters(&caps) {
                return None;
            }
            let path = PathBuf::from("/dev/input").join(name);
            Some((!builtin(&path), path))
        })
        .collect();
    found.sort();
    found.into_iter().map(|(_, p)| p).collect()
}

fn builtin(path: &std::path::Path) -> bool {
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    fs::read_to_string(PathBuf::from("/sys/class/input").join(name).join("device/name")).is_ok_and(|n| n.trim().starts_with("tca8418"))
}

fn epoll() -> io::Result<OwnedFd> {
    // SAFETY: creates a new descriptor that we own from here on.
    let fd = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: fd was just returned by epoll_create1 and is not owned elsewhere.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn grab_fd(file: &File, on: bool) -> io::Result<()> {
    // SAFETY: EVIOCGRAB takes an int flag on an evdev descriptor we own.
    let r = unsafe { libc::ioctl(file.as_raw_fd(), EVIOCGRAB as _, on as libc::c_int) };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Keyboard {
    /// Opens and grabs every keyboard, so nothing else sees their keys.
    pub fn open() -> io::Result<Self> {
        let paths = find();
        if paths.is_empty() {
            return Err(io::Error::other("no keyboard found"));
        }
        let mut kb = Keyboard::new()?;
        kb.grabbed = true;
        let mut first = None;
        for p in paths {
            if let Err(e) = kb.add(p.clone()) {
                eprintln!("pupinui: keyboard {}: {e}", p.display());
                first.get_or_insert(e);
            }
        }
        match first {
            Some(e) if kb.devs.is_empty() => Err(e),
            _ => Ok(kb),
        }
    }

    fn new() -> io::Result<Keyboard> {
        Ok(Keyboard { epoll: epoll()?, devs: Vec::new(), grabbed: false, shift: false, ctrl: false, alt: false, held: None, repeat_at: None, tab: None, scan: None, scans: Vec::new() })
    }

    fn add(&mut self, path: PathBuf) -> io::Result<()> {
        let file = OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(&path)?;
        if self.grabbed {
            grab_fd(&file, true)?;
        }
        self.watch(&file)?;
        let builtin = builtin(&path);
        self.devs.push(Dev { path, file, buf: Vec::new(), builtin });
        Ok(())
    }

    fn watch(&self, file: &File) -> io::Result<()> {
        let mut ev = libc::epoll_event { events: libc::EPOLLIN as u32, u64: 0 };
        // SAFETY: both descriptors are open; the kernel copies the event struct.
        if unsafe { libc::epoll_ctl(self.epoll.as_raw_fd(), libc::EPOLL_CTL_ADD, file.as_raw_fd(), &mut ev) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Picks up keyboards connected since the last call and drops the ones gone.
    pub fn rescan(&mut self) {
        let before = self.devs.len();
        self.devs.retain(|d| match (fs::metadata(&d.path), d.file.metadata()) {
            (Ok(a), Ok(b)) => a.ino() == b.ino(),
            _ => false,
        });
        if self.devs.len() < before {
            self.forget();
        }
        for p in find() {
            if !self.devs.iter().any(|d| d.path == p)
                && let Err(e) = self.add(p.clone())
            {
                eprintln!("pupinui: keyboard {}: {e}", p.display());
            }
        }
    }

    #[cfg(test)]
    fn from_file(file: File) -> Keyboard {
        let mut kb = Keyboard::new().unwrap();
        kb.devs.push(Dev { path: PathBuf::new(), file, buf: Vec::new(), builtin: true });
        kb
    }

    /// The held key stops repeating until it is pressed again.
    pub fn cancel_repeat(&mut self) {
        self.repeat_at = None;
    }

    pub fn grab(&mut self, on: bool) -> io::Result<()> {
        self.grabbed = on;
        let mut first = Ok(());
        for d in &self.devs {
            if let Err(e) = grab_fd(&d.file, on)
                && first.is_ok()
            {
                first = Err(e);
            }
        }
        first
    }

    /// Drops everything queued and forgets held keys: what another program's user typed.
    pub fn discard(&mut self) {
        let mut chunk = [0u8; EVENT_SIZE * 32];
        for d in &mut self.devs {
            while matches!(d.file.read(&mut chunk), Ok(n) if n > 0) {}
            d.buf.clear();
        }
        self.forget();
    }

    fn forget(&mut self) {
        self.scan = None;
        self.scans.clear();
        self.held = None;
        self.repeat_at = None;
        self.tab = None;
        self.shift = false;
        self.ctrl = false;
        self.alt = false;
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
        let mut events: Vec<(bool, Vec<u8>)> = Vec::new();
        let before = self.devs.len();
        self.devs.retain_mut(|d| {
            loop {
                match d.file.read(&mut chunk) {
                    Ok(n @ 1..) => d.buf.extend_from_slice(&chunk[..n]),
                    Err(e) if e.raw_os_error() == Some(libc::ENODEV) => return false,
                    _ => break,
                }
            }
            let whole = d.buf.len() / EVENT_SIZE * EVENT_SIZE;
            events.push((d.builtin, d.buf.drain(..whole).collect()));
            true
        });
        if self.devs.len() < before {
            self.forget();
        }
        let mut keys = Vec::new();
        for (builtin, bytes) in &events {
            for ev in bytes.as_chunks::<EVENT_SIZE>().0 {
                let kind = u16::from_le_bytes([ev[16], ev[17]]);
                let code = u16::from_le_bytes([ev[18], ev[19]]);
                let value = i32::from_le_bytes([ev[20], ev[21], ev[22], ev[23]]);
                if *builtin {
                    self.note_scan(kind, code, value);
                }
                if let Some(key) = self.event(kind, code, value, now) {
                    keys.push(Press { key, repeat: false });
                }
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

    /// Matrix positions of the built-in keys pressed since the last call, modifiers and Fn
    /// included.
    pub fn take_scans(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.scans)
    }

    fn note_scan(&mut self, kind: u16, code: u16, value: i32) {
        match (kind, code, value) {
            (4, 4, v) => self.scan = u8::try_from(v).ok(),
            (1, _, 1) => self.scans.extend(self.scan.take()),
            (1, _, _) => self.scan = None,
            _ => {}
        }
    }

    fn event(&mut self, kind: u16, code: u16, value: i32, now: Instant) -> Option<Key> {
        if kind != 1 {
            return None;
        }
        if code == TAB {
            let short = value == 0 && self.tab.is_some();
            if value != 2 {
                self.tab = (value == 1).then_some(now);
            }
            return short.then_some(Key::Tab);
        }
        match code {
            42 | 54 => self.shift = value != 0,
            29 | 97 => self.ctrl = value != 0,
            56 | 100 => self.alt = value != 0,
            _ => {}
        }
        if matches!(code, 42 | 54 | 29 | 97 | 56 | 100) {
            return None;
        }
        if value == 0 && self.held.is_some_and(|(c, _, _)| c == code) {
            self.held = None;
            self.repeat_at = None;
        }
        if value != 1 {
            return None;
        }
        let k = map_key(code, self.shift).map(|k| match k {
            Key::Char(c) if self.ctrl => Key::Ctrl(c.to_ascii_lowercase()),
            Key::Char(c) if self.alt => Key::Alt(c),
            k => k,
        });
        self.held = k.map(|k| (code, k, now));
        self.repeat_at = (k.is_some() && repeats(code)).then(|| now + REPEAT_DELAY);
        k
    }
}

impl AsRawFd for Keyboard {
    fn as_raw_fd(&self) -> RawFd {
        self.epoll.as_raw_fd()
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
        103 if shift => Key::PageUp,
        108 if shift => Key::PageDown,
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
    fn keyboards_are_told_apart_by_their_letter_keys() {
        assert!(has_letters("fff 0 0 fffffffffffffffe"));
        assert!(!has_letters("0 0 0 0"), "headphone jack");
        assert!(!has_letters("1 0"));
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
        assert!(kb.read(t0 + LOCK_HOLD * 6).is_empty(), "a short press does not lock");
        kb.event(1, TAB, 1, t0);
        assert_eq!(kb.event(1, TAB, 0, t0 + LOCK_HOLD / 2), Some(Key::Tab), "a short press is Tab");
        kb.event(1, TAB, 1, t0);
        kb.read(t0 + LOCK_HOLD);
        assert_eq!(kb.event(1, TAB, 0, t0 + LOCK_HOLD * 2), None, "no Tab after locking");
    }

    #[test]
    fn built_in_presses_report_their_matrix_position() {
        let mut kb = Keyboard::from_file(File::open("/dev/null").unwrap());
        for (kind, code, value) in [(4, 4, 0x42), (1, 389, 1), (4, 4, 0x42), (1, 389, 0), (4, 4, 0x23), (1, 103, 1), (1, 30, 1)] {
            kb.note_scan(kind, code, value);
        }
        assert_eq!(kb.take_scans(), [0x42, 0x23], "Fn, then F as Up; a press without a scan adds nothing");
        assert!(kb.take_scans().is_empty());
    }

    #[test]
    fn modifiers() {
        let mut kb = Keyboard::from_file(File::open("/dev/null").unwrap());
        let t0 = Instant::now();
        kb.event(1, 29, 1, t0);
        assert_eq!(kb.event(1, 46, 1, t0), Some(Key::Ctrl('c')));
        kb.event(1, 29, 0, t0);
        kb.event(1, 56, 1, t0);
        assert_eq!(kb.event(1, 48, 1, t0), Some(Key::Alt('b')));
        kb.event(1, 56, 0, t0);
        kb.event(1, 42, 1, t0);
        assert_eq!(kb.event(1, 103, 1, t0), Some(Key::PageUp));
        kb.event(1, 42, 0, t0);
        assert_eq!(kb.event(1, 46, 1, t0), Some(Key::Char('c')));
    }
}
