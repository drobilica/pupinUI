//! The control socket megalinkd talks to: an abstract unix socket speaking megalink-proto,
//! open to root and the `megalink` system user only (checked with SO_PEERCRED).

use megalink_proto::{Envelope, Reader};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::{Duration, Instant};

pub const NAME: &[u8] = b"pupinui-control";
const MAX_CLIENTS: usize = 4;
const SEND_TIMEOUT: Duration = Duration::from_millis(200);
const READ_CAP: usize = 64 << 10;

struct Conn {
    stream: UnixStream,
    reader: Reader,
    dead: bool,
    eof: bool,
}

pub struct Control {
    listener: UnixListener,
    local_uid: Option<u32>,
    conns: Vec<Conn>,
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the size we pass on a socket we own.
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
    (r == 0).then_some(cred.uid)
}

fn megalink_uid() -> Option<u32> {
    let mut pw: libc::passwd = unsafe { std::mem::zeroed() };
    let mut buf = vec![0 as libc::c_char; 1024];
    let mut out: *mut libc::passwd = std::ptr::null_mut();
    // SAFETY: getpwnam_r writes into pw and buf, both sized as passed, and sets out on success.
    let r = unsafe { libc::getpwnam_r(c"megalink".as_ptr(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut out) };
    (r == 0 && !out.is_null()).then_some(pw.pw_uid)
}

fn allowed(uid: u32) -> bool {
    uid == 0 || Some(uid) == megalink_uid()
}

impl Control {
    pub fn bind() -> io::Result<Control> {
        let (address, local_uid) = match pupin_gfx::virtual_device::dir() {
            Some(dir) => (SocketAddr::from_pathname(dir.join("control.sock"))?, Some(unsafe { libc::getuid() })),
            None => (SocketAddr::from_abstract_name(NAME)?, None),
        };
        let listener = UnixListener::bind_addr(&address)?;
        listener.set_nonblocking(true)?;
        Ok(Control { listener, local_uid, conns: Vec::new() })
    }

    pub fn fds(&self) -> Vec<RawFd> {
        std::iter::once(self.listener.as_raw_fd()).chain(self.conns.iter().map(|c| c.stream.as_raw_fd())).collect()
    }

    /// Accepts new clients and returns every complete request, with the client it came from.
    /// Clients that hang up, send garbage or are not allowed are dropped.
    pub fn requests(&mut self) -> Vec<(usize, Envelope)> {
        self.conns.retain(|c| !c.dead && !c.eof);
        while let Ok((stream, _)) = self.listener.accept() {
            let ok = self.conns.len() < MAX_CLIENTS
                && peer_uid(&stream).is_some_and(|uid| self.local_uid.map_or_else(|| allowed(uid), |owner| uid == owner))
                && stream.set_nonblocking(true).is_ok();
            if ok {
                self.conns.push(Conn { stream, reader: Reader::new(), dead: false, eof: false });
            }
        }
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut i = 0;
        while i < self.conns.len() {
            let c = &mut self.conns[i];
            let mut alive = true;
            let mut taken = 0;
            while taken < READ_CAP {
                match c.stream.read(&mut chunk) {
                    Ok(0) => {
                        c.eof = true;
                        break;
                    }
                    Ok(n) => {
                        c.reader.push(&chunk[..n]);
                        taken += n;
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            loop {
                match c.reader.next_message() {
                    Ok(Some(env)) => out.push((i, env)),
                    Ok(None) => break,
                    Err(_) => {
                        alive = false;
                        break;
                    }
                }
            }
            if alive {
                i += 1;
            } else {
                out.retain(|(j, _)| *j != i);
                for (j, _) in out.iter_mut() {
                    if *j > i {
                        *j -= 1;
                    }
                }
                self.conns.remove(i);
            }
        }
        out
    }

    pub fn reply(&mut self, conn: usize, env: &Envelope) {
        if let Some(c) = self.conns.get_mut(conn).filter(|c| !c.dead) {
            c.dead = !send(&mut c.stream, env);
        }
    }

    pub fn broadcast(&mut self, env: &Envelope) {
        for c in self.conns.iter_mut().filter(|c| !c.dead) {
            c.dead = !send(&mut c.stream, env);
        }
    }
}

/// Whether the client still has someone at the other end.
impl Control {
    pub fn has_clients(&self) -> bool {
        self.conns.iter().any(|c| !c.dead && !c.eof)
    }
}

/// Writes one message within [`SEND_TIMEOUT`] in total; a client that reads too slowly is dropped.
fn send(s: &mut UnixStream, env: &Envelope) -> bool {
    let Ok(bytes) = env.to_wire() else { return false };
    let deadline = Instant::now() + SEND_TIMEOUT;
    let mut sent = 0;
    while sent < bytes.len() {
        match s.write(&bytes[sent..]) {
            Ok(0) => return false,
            Ok(n) => sent += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return false;
                }
                let mut p = libc::pollfd { fd: s.as_raw_fd(), events: libc::POLLOUT, revents: 0 };
                // SAFETY: one pollfd on a socket we own.
                unsafe { libc::poll(&mut p, 1, left.as_millis().max(1) as i32) };
            }
            Err(_) => return false,
        }
    }
    true
}
