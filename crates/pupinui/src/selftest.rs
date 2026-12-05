//! The hardware self-test's checks and its result file (Settings → About → Self-test).

use crate::cmd::Tool;
use crate::jobs::{Wake, Worker};
use crate::probes::{Bt, Wifi};
use pupin_engine::api::power::Battery;
use pupin_gfx::Key;
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Pass,
    Fail,
    Skipped,
}

impl Outcome {
    pub fn word(self) -> &'static str {
        match self {
            Outcome::Pass => "pass",
            Outcome::Fail => "fail",
            Outcome::Skipped => "skipped",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Check {
    pub outcome: Outcome,
    pub detail: String,
}

pub fn pass(detail: impl Into<String>) -> Check {
    Check { outcome: Outcome::Pass, detail: detail.into() }
}

pub fn fail(detail: impl Into<String>) -> Check {
    Check { outcome: Outcome::Fail, detail: detail.into() }
}

pub fn skipped(detail: impl Into<String>) -> Check {
    Check { outcome: Outcome::Skipped, detail: detail.into() }
}

/// Each step's id in the result file and its name on screen.
pub const STEPS: [(&str, &str); 7] = [("screen", "Screen"), ("keys", "Keys"), ("battery", "Battery"), ("sound", "Sound"), ("ir", "IR"), ("radios", "Wi-Fi/BT"), ("cap", "Cap")];
pub const SCREEN: usize = 0;
pub const KEYS: usize = 1;
pub const BATTERY: usize = 2;
pub const SOUND: usize = 3;
pub const IR: usize = 4;
pub const RADIOS: usize = 5;
pub const CAP: usize = 6;

/// A key of the built-in keyboard: matrix position (MSC_SCAN, row << 4 | column), label,
/// and what it types without Shift, Fn or Sym.
pub type KeyCap = (u8, &'static str, Option<Key>);

const fn ch(scan: u8, label: &'static str, c: char) -> KeyCap {
    (scan, label, Some(Key::Char(c)))
}

/// The tca8418c matrix from the device tree, in its row order.
pub const KEYBOARD: [&[KeyCap]; 4] = [
    &[
        (0x40, "Esc", Some(Key::Esc)),
        ch(0x44, "1", '1'),
        ch(0x00, "2", '2'),
        ch(0x01, "3", '3'),
        ch(0x02, "4", '4'),
        ch(0x03, "5", '5'),
        ch(0x04, "6", '6'),
        ch(0x05, "7", '7'),
        ch(0x06, "8", '8'),
        ch(0x07, "9", '9'),
        ch(0x08, "0", '0'),
        (0x09, "Del", Some(Key::Back)),
    ],
    &[
        (0x49, "Tab", Some(Key::Tab)),
        (0x43, "Sym", None),
        ch(0x10, "q", 'q'),
        ch(0x11, "w", 'w'),
        ch(0x12, "e", 'e'),
        ch(0x13, "r", 'r'),
        ch(0x14, "t", 't'),
        ch(0x15, "y", 'y'),
        ch(0x16, "u", 'u'),
        ch(0x17, "i", 'i'),
        ch(0x18, "o", 'o'),
        ch(0x19, "p", 'p'),
    ],
    &[
        (0x41, "Sft", None),
        ch(0x20, "a", 'a'),
        ch(0x21, "s", 's'),
        ch(0x22, "d", 'd'),
        ch(0x23, "f", 'f'),
        ch(0x24, "g", 'g'),
        ch(0x25, "h", 'h'),
        ch(0x26, "j", 'j'),
        ch(0x27, "k", 'k'),
        ch(0x28, "l", 'l'),
        (0x29, "Ent", Some(Key::Enter)),
    ],
    &[
        (0x42, "Fn", None),
        (0x30, "Ctl", None),
        (0x31, "Alt", None),
        ch(0x32, "z", 'z'),
        ch(0x33, "x", 'x'),
        ch(0x34, "c", 'c'),
        ch(0x35, "v", 'v'),
        ch(0x36, "b", 'b'),
        ch(0x37, "n", 'n'),
        ch(0x38, "m", 'm'),
        ch(0x39, "Spc", ' '),
    ],
];

pub fn all_keys() -> impl Iterator<Item = &'static KeyCap> {
    KEYBOARD.iter().flat_map(|r| r.iter())
}

/// Which built-in keys were pressed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyTest {
    pressed: u128,
}

impl KeyTest {
    /// A press by matrix position; false when it is not a key of the picture.
    pub fn scan(&mut self, scan: u8) -> bool {
        let known = all_keys().any(|k| k.0 == scan);
        if known {
            self.pressed |= 1 << scan;
        }
        known
    }

    /// A key as typed, for keyboards that report no positions (simulator, debug bridge).
    pub fn key(&mut self, k: Key) {
        if let Some(c) = all_keys().find(|c| c.2 == Some(k)) {
            self.pressed |= 1 << c.0;
        }
    }

    pub fn lit(&self, scan: u8) -> bool {
        self.pressed & (1 << scan) != 0
    }

    pub fn count(&self) -> usize {
        all_keys().filter(|k| self.lit(k.0)).count()
    }

    pub fn total() -> usize {
        all_keys().count()
    }

    pub fn done(&self) -> bool {
        self.count() == Self::total()
    }

    pub fn result(&self) -> Check {
        let n = self.count();
        if self.done() {
            return pass(format!("all {n} keys"));
        }
        let missing: Vec<&str> = all_keys().filter(|k| !self.lit(k.0)).map(|k| k.1).collect();
        fail(format!("{n} of {} keys; not pressed: {}", Self::total(), missing.join(" ")))
    }
}

/// The fuel gauge reads something a working gauge could: a level, a known state, and a
/// voltage and temperature in range when it reports them.
pub fn battery(b: Option<&Battery>) -> Check {
    let Some(b) = b else { return fail("no fuel gauge") };
    let mut parts = vec![format!("{}%", b.pct)];
    let mut bad = Vec::new();
    if let Some(mv) = b.voltage_mv {
        parts.push(format!("{}.{:02} V", mv / 1000, mv % 1000 / 10));
        if !(2800..=4500).contains(&mv) {
            bad.push("voltage");
        }
    }
    if let Some(t) = b.temp_c10 {
        parts.push(format!("{:.1} C", t as f32 / 10.0));
        if !(-200..=700).contains(&t) {
            bad.push("temperature");
        }
    }
    if !["Charging", "Discharging", "Full", "Not charging"].contains(&b.status.as_str()) {
        bad.push("state");
    }
    parts.push(if b.status.is_empty() { "no state".into() } else { b.status.clone() });
    let detail = parts.join(", ");
    if bad.is_empty() { pass(detail) } else { fail(format!("odd {}: {detail}", bad.join(", "))) }
}

pub fn radios(wifi: &Wifi, bt: &Bt) -> Check {
    let w = match wifi {
        Wifi::None => "none",
        Wifi::Off => "off",
        Wifi::On => "on",
        Wifi::Connected(_) => "connected",
    };
    let b = match bt {
        Bt::None => "none".to_string(),
        Bt::Off => "off".into(),
        Bt::On => "on".into(),
        Bt::Connected(n) => format!("{n} connected"),
    };
    let detail = format!("Wi-Fi {w}, Bluetooth {b}");
    if *wifi == Wifi::None || *bt == Bt::None { fail(detail) } else { pass(detail) }
}

/// I2C buses and whether this user may open them.
pub fn i2c_buses() -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = pupin_gfx::sysfs::entries("/dev")
        .into_iter()
        .filter(|p| pupin_gfx::sysfs::file_name(p).starts_with("i2c-"))
        .map(|p| {
            let c = std::ffi::CString::new(p.as_os_str().as_encoded_bytes()).unwrap_or_default();
            // SAFETY: access() reads a NUL-terminated path.
            let ok = unsafe { libc::access(c.as_ptr(), libc::R_OK | libc::W_OK) } == 0;
            (p.display().to_string(), ok)
        })
        .collect();
    v.sort();
    v
}

/// The Cap's I2C address is not known, so it is not looked for; this says what was there.
pub fn cap(buses: &[(String, bool)]) -> Check {
    match buses.iter().find(|b| b.1) {
        Some((p, _)) => skipped(format!("not detected: no known Cap address to look for on {p}")),
        None if buses.is_empty() => skipped("not detected: no I2C bus"),
        None => skipped(format!("not detected: no access to {}", buses.iter().map(|b| b.0.as_str()).collect::<Vec<_>>().join(" "))),
    }
}

const TONE_RATE: u32 = 48_000;
const TONE_HZ: f32 = 880.0;
const TONE_MS: u32 = 600;

/// A short 880 Hz tone as a 16-bit mono WAV, faded in and out.
pub fn tone_wav() -> Vec<u8> {
    let n = TONE_RATE * TONE_MS / 1000;
    let fade = (TONE_RATE / 100) as f32;
    let mut data = Vec::with_capacity(n as usize * 2);
    for i in 0..n {
        let env = (i as f32 / fade).min((n - i) as f32 / fade).min(1.0);
        let s = (std::f32::consts::TAU * TONE_HZ * i as f32 / TONE_RATE as f32).sin() * env * 12_000.0;
        data.extend((s as i16).to_le_bytes());
    }
    let mut w = Vec::with_capacity(44 + data.len());
    w.extend(b"RIFF");
    w.extend((36 + data.len() as u32).to_le_bytes());
    w.extend(b"WAVEfmt ");
    w.extend(16u32.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(1u16.to_le_bytes());
    w.extend(TONE_RATE.to_le_bytes());
    w.extend((TONE_RATE * 2).to_le_bytes());
    w.extend(2u16.to_le_bytes());
    w.extend(16u16.to_le_bytes());
    w.extend(b"data");
    w.extend((data.len() as u32).to_le_bytes());
    w.extend(data);
    w
}

const LIRC_PULSE: u32 = 0x0100_0000;
const IR_CODE: &str = "nec:0x10ff";

/// Whether raw LIRC mode2 samples hold an NEC frame's 9 ms leader pulse, and how many
/// pulses came in.
pub fn ir_heard(samples: &[u32]) -> (bool, usize) {
    let pulses: Vec<u32> = samples.iter().filter(|s| *s & 0xff00_0000 == LIRC_PULSE).map(|s| s & 0x00ff_ffff).collect();
    (pulses.iter().any(|d| (7000..=11000).contains(d)), pulses.len())
}

pub fn ir_result(heard: bool, pulses: usize) -> Check {
    match (heard, pulses) {
        (true, _) => pass("sent an NEC code and received it"),
        (false, 0) => fail("sent an NEC code, received nothing"),
        (false, 1) => fail("sent an NEC code, received only a stray pulse"),
        (false, n) => fail(format!("sent an NEC code, received only {n} stray pulses")),
    }
}

/// The hardware the test drives through commands; made up in tests.
pub trait Hw: Send {
    fn can_play(&self) -> bool;
    /// Plays the tone and returns once it ended; nothing stays open.
    fn tone(&self) -> io::Result<()>;
    fn ir(&self) -> Check;
}

pub struct Real {
    play: Option<Tool>,
    irctl: Option<Tool>,
}

pub fn find() -> Real {
    Real { play: Tool::find("PUPINUI_PW_PLAY", "pw-play"), irctl: Tool::find("PUPINUI_IR_CTL", "ir-ctl") }
}

const LIRC_GET_FEATURES: libc::c_ulong = 0x8004_6900;
const LIRC_SET_REC_MODE: libc::c_ulong = 0x4004_6912;
const LIRC_CAN_SEND_PULSE: u32 = 0x2;
const LIRC_CAN_REC_MODE2: u32 = 0x4_0000;
const LIRC_MODE_MODE2: u32 = 0x4;
const PLAY_WAIT: Duration = Duration::from_secs(5);
const IR_WAIT: Duration = Duration::from_secs(3);
/// The receiver is read until it has been quiet this long after sending.
const IR_QUIET: Duration = Duration::from_millis(300);

fn lirc_features(f: &File) -> u32 {
    let mut v: u32 = 0;
    // SAFETY: LIRC_GET_FEATURES writes one u32 on an open lirc descriptor.
    if unsafe { libc::ioctl(f.as_raw_fd(), LIRC_GET_FEATURES as _, &mut v) } != 0 {
        return 0;
    }
    v
}

fn open_lirc(p: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC).open(p)
}

/// The first /dev/lirc* that can send and the first that receives raw pulses.
fn lirc_pair() -> (Option<PathBuf>, Option<(PathBuf, File)>) {
    let mut devs: Vec<PathBuf> = pupin_gfx::sysfs::entries("/dev").into_iter().filter(|p| pupin_gfx::sysfs::file_name(p).starts_with("lirc")).collect();
    devs.sort();
    let (mut tx, mut rx) = (None, None);
    for p in devs {
        let Ok(f) = open_lirc(&p) else { continue };
        let feat = lirc_features(&f);
        if tx.is_none() && feat & LIRC_CAN_SEND_PULSE != 0 {
            tx = Some(p.clone());
        }
        if rx.is_none() && feat & LIRC_CAN_REC_MODE2 != 0 {
            rx = Some((p, f));
        }
    }
    (tx, rx)
}

fn read_samples(f: &mut File, out: &mut Vec<u32>) {
    let mut buf = [0u8; 4096];
    while let Ok(n @ 1..) = f.read(&mut buf) {
        out.extend(buf[..n].as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)));
    }
}

impl Hw for Real {
    fn can_play(&self) -> bool {
        self.play.is_some()
    }

    fn tone(&self) -> io::Result<()> {
        let t = self.play.as_ref().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "pw-play is not installed"))?;
        t.feed(&["-"], PLAY_WAIT, &tone_wav()).map(drop)
    }

    fn ir(&self) -> Check {
        let Some(t) = &self.irctl else { return skipped("ir-ctl is not installed") };
        let (Some(tx), Some((rx, mut f))) = lirc_pair() else { return skipped("no IR transmitter and receiver") };
        let mode = LIRC_MODE_MODE2;
        // SAFETY: LIRC_SET_REC_MODE reads one u32 from our variable.
        unsafe { libc::ioctl(f.as_raw_fd(), LIRC_SET_REC_MODE as _, &mode) };
        let mut stale = Vec::new();
        read_samples(&mut f, &mut stale);
        if let Err(e) = t.run(&["-d", &tx.display().to_string(), "-S", IR_CODE], IR_WAIT) {
            return fail(format!("ir-ctl: {e}"));
        }
        let mut got = Vec::new();
        let start = Instant::now();
        let mut quiet_since = start;
        while start.elapsed() < IR_WAIT && quiet_since.elapsed() < IR_QUIET {
            let before = got.len();
            read_samples(&mut f, &mut got);
            if got.len() > before {
                quiet_since = Instant::now();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let (heard, pulses) = ir_heard(&got);
        let mut c = ir_result(heard, pulses);
        c.detail = format!("{} ({} to {})", c.detail, tx.display(), rx.display());
        c
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Tone(u32),
    Ir(u32),
}

#[derive(Debug)]
pub enum Reply {
    Tone(u32, Result<(), String>),
    Ir(u32, Check),
}

pub fn worker(hw: Box<dyn Hw>, wake: Wake) -> Worker<Ask, Reply> {
    Worker::start(wake, move |ask: Ask, post: &dyn Fn(Reply)| {
        post(match ask {
            Ask::Tone(run) => Reply::Tone(run, hw.tone().map_err(|e| e.to_string())),
            Ask::Ir(run) => Reply::Ir(run, hw.ir()),
        })
    })
}

/// `$XDG_STATE_HOME/pupinui/selftest.txt`, else under `~/.local/state`.
pub fn results_path() -> Option<PathBuf> {
    let abs = |v: std::ffi::OsString| Some(PathBuf::from(v)).filter(|p| p.is_absolute());
    let dir = match std::env::var_os("XDG_STATE_HOME").and_then(abs) {
        Some(d) => d,
        None => std::env::var_os("HOME").and_then(abs)?.join(".local/state"),
    };
    Some(dir.join("pupinui/selftest.txt"))
}

/// A `time` line, then one line per step: id, outcome, detail.
pub fn report(time: &str, results: &[Option<Check>]) -> String {
    let mut s = format!("time {time}\n");
    for ((id, _), r) in STEPS.iter().zip(results) {
        let r = r.clone().unwrap_or_else(|| skipped("not run"));
        let detail = r.detail.replace(['\n', '\r'], " ");
        s.push_str(&format!("{id} {} {detail}\n", r.outcome.word()));
    }
    s
}

pub fn save(path: &Path, text: &str) -> io::Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let tmp = path.with_extension("txt.tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_picture_has_every_matrix_key_once() {
        let mut scans: Vec<u8> = all_keys().map(|k| k.0).collect();
        assert_eq!(scans.len(), 46);
        scans.sort();
        scans.dedup();
        assert_eq!(scans.len(), 46, "no position twice");
        assert!(scans.iter().all(|s| s >> 4 <= 4 && s & 0xf <= 9), "5 rows of 10 columns");
        for k in all_keys().filter_map(|k| k.2) {
            assert_eq!(all_keys().filter(|c| c.2 == Some(k)).count(), 1, "{k:?}");
        }
    }

    #[test]
    fn keys_pass_only_when_all_were_pressed() {
        let mut t = KeyTest::default();
        assert!(!t.scan(0x4f), "not a key");
        t.scan(0x42);
        t.key(Key::Char('q'));
        t.key(Key::Up);
        assert_eq!(t.count(), 2);
        let r = t.result();
        assert_eq!(r.outcome, Outcome::Fail);
        assert!(r.detail.starts_with("2 of 46 keys; not pressed: Esc 1 2"), "{}", r.detail);
        assert!(!r.detail.contains(" q ") && !r.detail.contains("Fn"));
        for k in all_keys() {
            t.scan(k.0);
        }
        assert!(t.done());
        assert_eq!(t.result(), pass("all 46 keys"));
    }

    fn gauge() -> Battery {
        Battery { pct: 66, status: "Discharging".into(), voltage_mv: Some(3850), current_ma: Some(-210), temp_c10: Some(312), cycles: Some(6), supply_online: false }
    }

    #[test]
    fn battery_readings_must_be_sane() {
        assert_eq!(battery(Some(&gauge())), pass("66%, 3.85 V, 31.2 C, Discharging"));
        assert_eq!(battery(None).outcome, Outcome::Fail);
        assert_eq!(battery(Some(&Battery { temp_c10: Some(-5), ..gauge() })).detail, "66%, 3.85 V, -0.5 C, Discharging");
        let r = battery(Some(&Battery { voltage_mv: Some(65535), ..gauge() }));
        assert_eq!(r.outcome, Outcome::Fail);
        assert!(r.detail.starts_with("odd voltage"), "{}", r.detail);
        assert_eq!(battery(Some(&Battery { status: String::new(), ..gauge() })).outcome, Outcome::Fail);
        assert_eq!(battery(Some(&Battery { voltage_mv: None, temp_c10: None, status: "Full".into(), ..gauge() })), pass("66%, Full"));
    }

    #[test]
    fn radios_need_both_adapters_whatever_their_state() {
        assert_eq!(radios(&Wifi::Connected("x".into()), &Bt::Off), pass("Wi-Fi connected, Bluetooth off"));
        assert_eq!(radios(&Wifi::None, &Bt::On).outcome, Outcome::Fail);
        assert_eq!(radios(&Wifi::Off, &Bt::None).outcome, Outcome::Fail);
    }

    #[test]
    fn the_cap_is_never_guessed() {
        assert_eq!(cap(&[]).outcome, Outcome::Skipped);
        assert_eq!(cap(&[("/dev/i2c-1".into(), false)]), skipped("not detected: no access to /dev/i2c-1"));
        assert!(cap(&[("/dev/i2c-1".into(), true)]).detail.contains("no known Cap address"));
    }

    #[test]
    fn an_nec_leader_counts_and_noise_does_not() {
        let noise = [LIRC_PULSE | 231, 18714, LIRC_PULSE | 240];
        assert_eq!(ir_heard(&noise), (false, 2));
        let frame = [19642, LIRC_PULSE | 9040, 4480, LIRC_PULSE | 560, 560];
        assert_eq!(ir_heard(&frame), (true, 2));
        assert_eq!(ir_result(false, 2).outcome, Outcome::Fail);
        assert_eq!(ir_result(true, 2).outcome, Outcome::Pass);
    }

    #[test]
    fn the_tone_is_a_wav() {
        let w = tone_wav();
        assert_eq!(&w[..4], b"RIFF");
        assert_eq!(&w[8..16], b"WAVEfmt ");
        assert_eq!(u32::from_le_bytes(w[4..8].try_into().unwrap()) as usize, w.len() - 8);
        assert_eq!(w.len(), 44 + 48_000 * 6 / 10 * 2);
    }

    #[test]
    fn the_result_file_has_a_time_and_a_line_per_step() {
        let mut r = vec![None; STEPS.len()];
        r[SCREEN] = Some(pass("four colours"));
        r[KEYS] = Some(fail("2 of 46\nkeys"));
        let text = report("2026-12-04 18:30:12", &r);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 1 + STEPS.len());
        assert_eq!(lines[0], "time 2026-12-04 18:30:12");
        assert_eq!(lines[1], "screen pass four colours");
        assert_eq!(lines[2], "keys fail 2 of 46 keys");
        assert_eq!(lines[7], "cap skipped not run");
        let dir = std::env::temp_dir().join(format!("pupinui-selftest-{}", std::process::id()));
        let p = dir.join("state/selftest.txt");
        save(&p, &text).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
