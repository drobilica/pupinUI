//! USB debugging. The pupinOS helper turns adbd on and off and keeps the approved keys; adbd's
//! framework socket asks whether a new computer may connect ("PK<key>", answered "OK" or "NO")
//! and tells when one connects ("CK<key>") or leaves ("DC<key>").

use std::ffi::OsString;
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The pupinOS helper; images before 2026-12-05 call it `adb`.
const HELPERS: [&str; 2] = ["/usr/lib/pupinos/usb-debugging", "/usr/lib/pupinos/adb"];
pub const SOCKET: &str = "/dev/socket/adbd";
const HELPER_WAIT: Duration = Duration::from_secs(15);
const PACKET_MAX: usize = 4096;
const RETRY_FIRST: Duration = Duration::from_secs(1);
const RETRY_LAST: Duration = Duration::from_secs(32);
/// A connection that lasted this long resets the reconnect backoff.
const STABLE: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub adbd: String,
    pub usb: String,
}

impl Status {
    /// `adbd=<state>` and `usb=<state>` lines.
    pub fn parse(text: &str) -> Status {
        let mut s = Status::default();
        for line in text.lines() {
            match line.split_once('=') {
                Some(("adbd", v)) => s.adbd = v.trim().into(),
                Some(("usb", v)) => s.usb = v.trim().into(),
                _ => {}
            }
        }
        s
    }

    pub fn on(&self) -> bool {
        matches!(self.adbd.as_str(), "active" | "activating" | "reloading")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Computer {
    pub fingerprint: String,
    pub label: String,
}

fn printable(s: &str) -> String {
    s.trim().chars().filter(|c| !c.is_control()).collect()
}

/// `FINGERPRINT<TAB>label` lines; anything else is skipped.
pub fn parse_list(text: &str) -> Vec<Computer> {
    text.lines()
        .filter_map(|l| {
            let (fp, label) = l.split_once('\t').unwrap_or((l, ""));
            let fp = fp.trim();
            (!fp.is_empty() && fp.len() <= 64 && fp.bytes().all(|b| b.is_ascii_hexdigit())).then(|| Computer { fingerprint: fp.to_ascii_lowercase(), label: printable(label) })
        })
        .collect()
}

/// The helper's commands; the simulator and tests stand in their own.
pub trait Adb {
    fn status(&self) -> io::Result<Status>;
    fn list(&self) -> io::Result<Vec<Computer>>;
    fn set_enabled(&self, on: bool) -> io::Result<()>;
    /// Approves a key line for good.
    fn allow(&self, key: &str) -> io::Result<()>;
    fn revoke(&self, fingerprint: &str) -> io::Result<()>;
}

#[derive(Clone)]
pub struct Helper {
    argv: Vec<OsString>,
}

impl Helper {
    /// `$PUPINUI_ADB_HELPER` run as it is, else the pupinOS helper through `sudo -n`; None
    /// when there is neither, and USB debugging is not offered.
    pub fn find() -> Option<Helper> {
        Helper::find_at("PUPINUI_ADB_HELPER", &HELPERS)
    }

    /// `$<env>` run as it is, else the first of `paths` that exists, through `sudo -n`.
    pub fn find_at(env: &str, paths: &[&str]) -> Option<Helper> {
        if let Some(p) = std::env::var_os(env).filter(|p| !p.is_empty()) {
            return Some(Helper { argv: vec![p] });
        }
        let path = paths.iter().find(|p| Path::new(p).exists())?;
        Some(Helper { argv: vec!["sudo".into(), "-n".into(), path.into()] })
    }

    #[cfg(any(test, feature = "sim"))]
    pub fn at(path: impl Into<OsString>) -> Helper {
        Helper { argv: vec![path.into()] }
    }

    pub(crate) fn run(&self, args: &[&str], input: Option<&str>) -> io::Result<String> {
        let mut c = Command::new(&self.argv[0]);
        c.args(&self.argv[1..]).args(args).stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::piped());
        crate::registry::reset_signals(&mut c);
        let mut child = c.spawn()?;
        if let (Some(text), Some(mut stdin)) = (input, child.stdin.take()) {
            stdin.write_all(text.as_bytes())?;
            stdin.write_all(b"\n")?;
        }
        let pid = child.id() as i32;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(child.wait_with_output());
        });
        let out = match rx.recv_timeout(HELPER_WAIT) {
            Ok(r) => r?,
            Err(_) => {
                // SAFETY: killing the helper we started and that has not been reaped.
                unsafe { libc::kill(pid, libc::SIGKILL) };
                return Err(io::Error::other(crate::text::ADB_NO_ANSWER));
            }
        };
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            let line = err.lines().map(str::trim).find(|l| !l.is_empty()).map_or_else(|| out.status.to_string(), str::to_string);
            return Err(io::Error::other(line));
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }
}

impl Adb for Helper {
    fn status(&self) -> io::Result<Status> {
        self.run(&["status"], None).map(|t| Status::parse(&t))
    }
    fn list(&self) -> io::Result<Vec<Computer>> {
        self.run(&["list"], None).map(|t| parse_list(&t))
    }
    fn set_enabled(&self, on: bool) -> io::Result<()> {
        self.run(&[if on { "enable" } else { "disable" }], None).map(drop)
    }
    fn allow(&self, key: &str) -> io::Result<()> {
        self.run(&["allow"], Some(key)).map(drop)
    }
    fn revoke(&self, fingerprint: &str) -> io::Result<()> {
        self.run(&["revoke", fingerprint], None).map(drop)
    }
}

/// A computer asking to connect.
#[derive(Clone, Debug, PartialEq)]
pub struct Prompt {
    pub key: String,
    pub fingerprint: String,
    pub label: String,
}

impl Prompt {
    /// From an adb public key line, `<base64> user@host`; None when it is not one.
    pub fn new(key: &str) -> Option<Prompt> {
        let key = key.trim();
        if key.contains(['\n', '\r']) {
            return None;
        }
        let (blob, label) = key.split_once(char::is_whitespace).unwrap_or((key, ""));
        Some(Prompt { key: key.to_string(), fingerprint: fingerprint(blob)?, label: printable(label) })
    }
}

/// The first 16 hex digits of the SHA-256 of the decoded key, as the helper lists them.
pub fn fingerprint(base64: &str) -> Option<String> {
    let blob = base64_decode(base64).filter(|b| !b.is_empty())?;
    Some(sha256(&blob)[..8].iter().map(|b| format!("{b:02x}")).collect())
}

fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    Some(out)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend(((data.len() as u64) * 8).to_be_bytes());
    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for i in 0..64 {
            let s1 = v[4].rotate_right(6) ^ v[4].rotate_right(11) ^ v[4].rotate_right(25);
            let ch = (v[4] & v[5]) ^ (!v[4] & v[6]);
            let t1 = v[7].wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = v[0].rotate_right(2) ^ v[0].rotate_right(13) ^ v[0].rotate_right(22);
            let maj = (v[0] & v[1]) ^ (v[0] & v[2]) ^ (v[1] & v[2]);
            let t2 = s0.wrapping_add(maj);
            v = [t1.wrapping_add(t2), v[0], v[1], v[2], v[3].wrapping_add(t1), v[4], v[5], v[6]];
        }
        for (a, b) in h.iter_mut().zip(v) {
            *a = a.wrapping_add(b);
        }
    }
    let mut out = [0u8; 32];
    for (o, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = word.to_be_bytes();
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Msg {
    Prompt(String),
    Connected(String),
    Disconnected(String),
}

/// One framework packet; unknown kinds are None.
pub fn parse_packet(p: &[u8]) -> Option<Msg> {
    let (kind, rest) = (p.get(..2)?, &p[2..]);
    let key = String::from_utf8_lossy(rest).trim_matches(|c: char| c == '\0' || c.is_whitespace()).to_string();
    match kind {
        b"PK" => Some(Msg::Prompt(key)),
        b"CK" => Some(Msg::Connected(key)),
        b"DC" => Some(Msg::Disconnected(key)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reply {
    Allow,
    Deny,
}

/// A connection to adbd's framework socket.
pub struct Framework(OwnedFd);

fn check(r: i32) -> io::Result<OwnedFd> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a descriptor the kernel just returned.
    Ok(unsafe { OwnedFd::from_raw_fd(r) })
}

impl Framework {
    pub fn connect(path: &Path) -> io::Result<Framework> {
        let bytes = path.as_os_str().as_encoded_bytes();
        // SAFETY: a zeroed sockaddr_un is valid; the path is copied in within its bounds.
        let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
        if bytes.len() >= addr.sun_path.len() {
            return Err(io::Error::other("socket path too long"));
        }
        addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
        for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
            *d = *s as libc::c_char;
        }
        // SAFETY: a new socket, connected to a valid address of the stated size.
        unsafe {
            let fd = check(libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, 0))?;
            if libc::connect(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_un>() as u32) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Framework(fd))
        }
    }

    #[cfg(test)]
    pub fn from_fd(fd: OwnedFd) -> Framework {
        Framework(fd)
    }

    /// The messages waiting, and false once adbd has closed the connection.
    pub fn recv(&self) -> (Vec<Msg>, bool) {
        let mut out = Vec::new();
        let mut buf = [0u8; PACKET_MAX];
        loop {
            // SAFETY: receiving into our buffer; MSG_TRUNC reports a longer packet's real size.
            let n = unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_DONTWAIT | libc::MSG_TRUNC) };
            if n < 0 {
                match io::Error::last_os_error().kind() {
                    io::ErrorKind::WouldBlock => return (out, true),
                    io::ErrorKind::Interrupted => continue,
                    _ => return (out, false),
                }
            }
            if n == 0 {
                return (out, false);
            }
            if n as usize <= PACKET_MAX {
                out.extend(parse_packet(&buf[..n as usize]));
            }
        }
    }

    pub fn send(&self, r: Reply) -> io::Result<()> {
        let msg: &[u8] = if r == Reply::Allow { b"OK" } else { b"NO" };
        // SAFETY: sending our two bytes on our socket.
        if unsafe { libc::send(self.0.as_raw_fd(), msg.as_ptr().cast(), msg.len(), libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) } < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

/// inotify on the socket's folder, or on its parent until the folder exists.
struct SocketWatch {
    fd: OwnedFd,
    dir: PathBuf,
    dir_name: String,
    name: String,
    dir_wd: Option<i32>,
    parent_wd: Option<i32>,
}

impl SocketWatch {
    fn start(socket: &Path) -> io::Result<SocketWatch> {
        let name = |p: Option<&std::ffi::OsStr>| p.map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let dir = socket.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
        // SAFETY: a new inotify descriptor.
        let fd = check(unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) })?;
        let mut w = SocketWatch { fd, dir_name: name(dir.file_name()), name: name(socket.file_name()), dir, dir_wd: None, parent_wd: None };
        w.dir_wd = w.add(&w.dir.clone(), libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_ATTRIB);
        if w.dir_wd.is_none()
            && let Some(parent) = w.dir.parent()
        {
            w.parent_wd = w.add(parent, libc::IN_CREATE | libc::IN_MOVED_TO);
        }
        Ok(w)
    }

    fn add(&self, path: &Path, mask: u32) -> Option<i32> {
        let c = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
        // SAFETY: a valid descriptor and a NUL-terminated path.
        let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), c.as_ptr(), mask) };
        (wd >= 0).then_some(wd)
    }

    /// Whether the socket may have appeared since the last call.
    fn changed(&mut self) -> bool {
        let mut hit = false;
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: reading into our buffer from our descriptor.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                return hit;
            }
            for (wd, name) in crate::status::parse_events(&buf[..n as usize]) {
                if Some(wd) == self.dir_wd && name == self.name {
                    hit = true;
                } else if Some(wd) == self.parent_wd && name == self.dir_name && self.dir_wd.is_none() {
                    self.dir_wd = self.add(&self.dir.clone(), libc::IN_CREATE | libc::IN_MOVED_TO | libc::IN_ATTRIB);
                    if let Some(p) = self.parent_wd.take() {
                        // SAFETY: removing our own watch.
                        unsafe { libc::inotify_rm_watch(self.fd.as_raw_fd(), p) };
                    }
                    hit = true;
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Msg(Msg),
    /// The framework connection closed; adbd asks again after a reconnect.
    Lost,
}

/// Keeps a framework connection while USB debugging is on, without polling: it connects when
/// turned on, when the socket appears (inotify), and once after a lost connection (one-shot
/// backoff from 1 s to 32 s, then it waits for the socket to change).
pub struct Link {
    path: PathBuf,
    on: bool,
    conn: Option<(Framework, Instant)>,
    watch: Option<SocketWatch>,
    retry_at: Option<Instant>,
    backoff: Duration,
}

impl Link {
    pub fn new(path: impl Into<PathBuf>) -> Link {
        Link { path: path.into(), on: false, conn: None, watch: None, retry_at: None, backoff: RETRY_FIRST }
    }

    /// `$PUPINUI_ADB_SOCKET` or adbd's socket.
    pub fn socket_path() -> PathBuf {
        std::env::var_os("PUPINUI_ADB_SOCKET").filter(|p| !p.is_empty()).map_or_else(|| SOCKET.into(), Into::into)
    }

    pub fn want(&mut self, on: bool, now: Instant) {
        if on == self.on {
            return;
        }
        self.on = on;
        self.conn = None;
        self.retry_at = None;
        self.watch = None;
        if on {
            self.watch = SocketWatch::start(&self.path).map_err(|e| eprintln!("pupinui: watching {}: {e}", self.path.display())).ok();
            self.backoff = RETRY_FIRST;
            self.connect(now);
        }
    }

    #[cfg(test)]
    pub fn connected(&self) -> bool {
        self.conn.is_some()
    }

    fn connect(&mut self, now: Instant) {
        if self.conn.is_some() {
            return;
        }
        match Framework::connect(&self.path) {
            Ok(f) => {
                self.conn = Some((f, now));
                self.retry_at = None;
            }
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ECONNREFUSED)) => self.retry_at = None,
            Err(_) => self.later(now),
        }
    }

    fn later(&mut self, now: Instant) {
        self.retry_at = (self.backoff <= RETRY_LAST).then(|| now + self.backoff);
        self.backoff *= 2;
    }

    pub fn fds(&self) -> [Option<RawFd>; 2] {
        [self.conn.as_ref().map(|(f, _)| f.0.as_raw_fd()), self.watch.as_ref().map(|w| w.fd.as_raw_fd())]
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Whatever happened: call it when one of [`fds`](Self::fds) is ready or the retry is
    /// due. It never blocks, so the simulator calls it every frame.
    pub fn poll(&mut self, now: Instant) -> Vec<Event> {
        let mut out = Vec::new();
        if !self.on {
            return out;
        }
        if self.watch.as_mut().is_some_and(SocketWatch::changed) {
            self.backoff = RETRY_FIRST;
            self.connect(now);
        }
        if self.retry_at.is_some_and(|t| now >= t) {
            self.retry_at = None;
            self.connect(now);
        }
        if let Some((f, since)) = &self.conn {
            let (msgs, open) = f.recv();
            out.extend(msgs.into_iter().map(Event::Msg));
            if !open {
                if now >= *since + STABLE {
                    self.backoff = RETRY_FIRST;
                }
                self.conn = None;
                out.push(Event::Lost);
                self.later(now);
            }
        }
        out
    }

    pub fn send(&self, r: Reply) {
        if let Some((f, _)) = &self.conn
            && let Err(e) = f.send(r)
        {
            eprintln!("pupinui: adbd: {e}");
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub const KEY: &str = "QAAAAIvNwm6WoXrS3eSVFDAyzhmxVDWyKqH0GKdTesTOP5jM= alice@laptop";

    fn pair() -> (Framework, OwnedFd) {
        let mut fds = [0; 2];
        // SAFETY: a new socketpair into our array.
        assert_eq!(unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0, fds.as_mut_ptr()) }, 0);
        // SAFETY: both descriptors are fresh and ours.
        unsafe { (Framework::from_fd(OwnedFd::from_raw_fd(fds[0])), OwnedFd::from_raw_fd(fds[1])) }
    }

    fn disconnect(fd: OwnedFd) {
        // A concurrent fork can hold a copy until exec, delaying EOF after close.
        // SAFETY: fd owns a connected socket.
        assert_eq!(unsafe { libc::shutdown(fd.as_raw_fd(), libc::SHUT_RDWR) }, 0);
    }

    fn put(fd: &OwnedFd, msg: &[u8]) {
        // SAFETY: sending our bytes on our socket.
        assert_eq!(unsafe { libc::send(fd.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) }, msg.len() as isize);
    }

    fn get(fd: &OwnedFd) -> Vec<u8> {
        let mut buf = [0u8; 64];
        // SAFETY: receiving into our buffer.
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), libc::MSG_DONTWAIT) };
        buf[..n.max(0) as usize].to_vec()
    }

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pupinui-adb-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn hashes_and_fingerprints() {
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(hex(&sha256(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
        assert_eq!(base64_decode("aGVsbG8gd29ybGQ="), Some(b"hello world".to_vec()));
        assert_eq!(base64_decode("not base64!"), None);
        assert_eq!(fingerprint("aGVsbG8gd29ybGQ=").as_deref(), Some("b94d27b9934d3e08"));
        let p = Prompt::new(KEY).unwrap();
        assert_eq!((p.label.as_str(), p.fingerprint.len()), ("alice@laptop", 16));
        assert_eq!(Prompt::new("%%% x@y"), None);
        assert_eq!(Prompt::new("aGk= a\nb"), None);
    }

    #[test]
    fn packets_status_and_lists_parse() {
        assert_eq!(parse_packet(b"PKabc= me@pc\0"), Some(Msg::Prompt("abc= me@pc".into())));
        assert_eq!(parse_packet(b"DCabc="), Some(Msg::Disconnected("abc=".into())));
        assert_eq!(parse_packet(b"CKabc="), Some(Msg::Connected("abc=".into())));
        assert_eq!(parse_packet(b"WE1234"), None);
        assert_eq!(parse_packet(b"P"), None);
        let s = Status::parse("adbd=active\nusb=not attached\njunk\n");
        assert!(s.on());
        assert_eq!(s.usb, "not attached");
        assert!(!Status::parse("adbd=inactive\n").on());
        let l = parse_list("0123456789ABCDEF\tme@laptop\nbad line\nfedcba9876543210\t\n\n");
        assert_eq!(l, vec![Computer { fingerprint: "0123456789abcdef".into(), label: "me@laptop".into() }, Computer { fingerprint: "fedcba9876543210".into(), label: String::new() }]);
    }

    #[test]
    fn framework_messages_over_a_socketpair() {
        let (fw, adbd) = pair();
        assert_eq!(fw.recv(), (vec![], true));
        put(&adbd, format!("PK{KEY}").as_bytes());
        put(&adbd, b"XXunknown");
        put(&adbd, b"DCsomekey");
        put(&adbd, &[b'P'; 5000]);
        let (msgs, open) = fw.recv();
        assert!(open);
        assert_eq!(msgs, vec![Msg::Prompt(KEY.into()), Msg::Disconnected("somekey".into())], "unknown and oversized packets are skipped");
        fw.send(Reply::Allow).unwrap();
        fw.send(Reply::Deny).unwrap();
        assert_eq!(get(&adbd), b"OK");
        assert_eq!(get(&adbd), b"NO");
        put(&adbd, b"CKk");
        disconnect(adbd);
        assert_eq!(fw.recv(), (vec![Msg::Connected("k".into())], false));
    }

    fn listen(path: &Path) -> OwnedFd {
        let bytes = path.as_os_str().as_encoded_bytes();
        // SAFETY: as in Framework::connect, binding and listening instead.
        unsafe {
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
                *d = *s as libc::c_char;
            }
            let fd = check(libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC, 0)).unwrap();
            assert_eq!(libc::bind(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_un>() as u32), 0);
            assert_eq!(libc::listen(fd.as_raw_fd(), 4), 0);
            fd
        }
    }

    fn accept(l: &OwnedFd) -> OwnedFd {
        // SAFETY: accepting on our listening socket.
        check(unsafe { libc::accept4(l.as_raw_fd(), std::ptr::null_mut(), std::ptr::null_mut(), libc::SOCK_CLOEXEC) }).unwrap()
    }

    #[test]
    fn the_link_waits_for_the_socket_and_reconnects_after_adbd_restarts() {
        let root = tmp("link");
        let path = root.join("socket/adbd");
        std::fs::create_dir_all(&root).unwrap();
        let t0 = Instant::now();
        let mut link = Link::new(&path);
        link.want(true, t0);
        assert!(!link.connected() && link.retry_at().is_none(), "no socket, no folder: wait without a timer");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        link.poll(t0);
        let listener = listen(&path);
        assert!(link.poll(t0).is_empty());
        assert!(link.connected(), "inotify saw the socket appear");
        let adbd = accept(&listener);
        put(&adbd, format!("PK{KEY}").as_bytes());
        assert_eq!(link.poll(t0), vec![Event::Msg(Msg::Prompt(KEY.into()))]);
        link.send(Reply::Deny);
        assert_eq!(get(&adbd), b"NO");
        disconnect(adbd);
        assert_eq!(link.poll(t0), vec![Event::Lost]);
        assert_eq!(link.retry_at(), Some(t0 + RETRY_FIRST));
        link.poll(t0 + RETRY_FIRST);
        assert!(link.connected(), "one retry after a lost connection");
        link.want(false, t0);
        assert!(!link.connected() && link.fds() == [None, None]);
        drop(listener);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_helper_runs_with_a_time_limit_and_reports_errors() {
        let dir = tmp("helper");
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("adb");
        std::fs::write(&script, "#!/bin/sh\ncase $1 in\nstatus) echo adbd=active; echo usb=configured;;\nallow) read k; echo \"$k\" > \"$(dirname \"$0\")/got\";;\n*) echo \"no such thing\" >&2; exit 2;;\nesac\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let h = Helper::at(&script);
        assert_eq!(h.status().unwrap(), Status { adbd: "active".into(), usb: "configured".into() });
        h.allow(KEY).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("got")).unwrap().trim(), KEY);
        assert_eq!(h.revoke("x").unwrap_err().to_string(), "no such thing");
        let _ = std::fs::remove_dir_all(dir);
    }
}
