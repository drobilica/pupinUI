//! A child process on a pseudo-terminal, in its own session.

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub struct Pty {
    master: File,
    child: Child,
}

impl Pty {
    pub fn spawn(mut cmd: Command, cols: u16, rows: u16) -> io::Result<Pty> {
        let (mut m, mut s) = (-1, -1);
        let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        // SAFETY: openpty writes two new descriptors into m and s.
        if unsafe { libc::openpty(&mut m, &mut s, std::ptr::null_mut(), std::ptr::null(), &ws) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both descriptors were just opened and belong to nobody else.
        let (master, slave) = unsafe { (OwnedFd::from_raw_fd(m), OwnedFd::from_raw_fd(s)) };
        // SAFETY: flag changes on descriptors we own.
        unsafe {
            libc::fcntl(master.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            libc::fcntl(slave.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
            let fl = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(master.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
            let mut t: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(slave.as_raw_fd(), &mut t) == 0 {
                t.c_iflag |= libc::IUTF8;
                libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &t);
            }
        }
        cmd.stdin(Stdio::from(slave.try_clone()?)).stdout(Stdio::from(slave.try_clone()?)).stderr(Stdio::from(slave));
        // SAFETY: only async-signal-safe calls between fork and exec.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 || libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = cmd.spawn()?;
        Ok(Pty { master: File::from(master), child })
    }

    /// Ok(0) once the child side is closed.
    pub fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.master.read(buf) {
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Ok(0),
            r => r,
        }
    }

    /// What does not fit while the program is not reading is dropped.
    pub fn write(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            match self.master.write(bytes) {
                Ok(n) if n > 0 => bytes = &bytes[n..],
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => return,
            }
        }
    }

    /// Whether the shell itself is in the foreground, not a program it started.
    pub fn idle(&self) -> bool {
        // SAFETY: querying our own open master descriptor.
        let fg = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        fg == self.child.id() as i32
    }

    pub fn try_wait(&mut self) -> Option<ExitStatus> {
        self.child.try_wait().ok().flatten()
    }

    fn signal(&self, sig: i32) {
        // SAFETY: signalling the session we started; its leader's pid is its group id.
        unsafe { libc::kill(-(self.child.id() as i32), sig) };
    }
}

impl AsRawFd for Pty {
    fn as_raw_fd(&self) -> RawFd {
        self.master.as_raw_fd()
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        if self.try_wait().is_some() {
            return;
        }
        self.signal(libc::SIGHUP);
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            if self.try_wait().is_some() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.signal(libc::SIGKILL);
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_all(p: &mut Pty) -> Vec<u8> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            match p.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&buf[..n]),
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        out
    }

    #[test]
    fn runs_a_program_on_a_terminal_of_the_given_size() {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "stty size; test -t 0 && echo tty"]);
        let mut p = Pty::spawn(c, 40, 9).unwrap();
        let out = String::from_utf8_lossy(&read_all(&mut p)).to_string();
        assert!(out.contains("9 40"), "{out:?}");
        assert!(out.contains("tty"), "{out:?}");
    }

    #[test]
    fn input_reaches_the_program() {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "read x; echo got:$x"]);
        let mut p = Pty::spawn(c, 40, 9).unwrap();
        p.write(b"hi\r");
        let out = String::from_utf8_lossy(&read_all(&mut p)).to_string();
        assert!(out.contains("got:hi"), "{out:?}");
        let until = Instant::now() + Duration::from_secs(5);
        while p.try_wait().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(p.try_wait().is_some_and(|s| s.success()));
    }
}
