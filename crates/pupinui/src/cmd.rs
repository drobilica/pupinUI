//! System tools (wpctl, nmcli, bluetoothctl), each call with a time limit. Only worker threads
//! call these, never the UI loop.

use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Sees all output so far after every read; what it returns is written to stdin.
pub type Answer<'a> = &'a mut dyn FnMut(&str) -> Option<String>;

#[derive(Clone, Debug)]
pub struct Tool {
    argv: Vec<OsString>,
}

fn executable(p: &Path) -> bool {
    p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

impl Tool {
    /// `$<env>` as it is, else `name` from PATH.
    pub fn find(env: &str, name: &str) -> Option<Tool> {
        if let Some(t) = Tool::from_env(env) {
            return Some(t);
        }
        let path = std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into());
        std::env::split_paths(&path).map(|d| d.join(name)).find(|p| executable(p)).map(Tool::at)
    }

    pub fn from_env(env: &str) -> Option<Tool> {
        std::env::var_os(env).filter(|p| !p.is_empty()).map(Tool::at)
    }

    pub fn at(path: impl Into<OsString>) -> Tool {
        Tool { argv: vec![path.into()] }
    }

    /// A sample script with its state kept under `dir`, through `env`.
    #[cfg(test)]
    pub fn fake(script: &str, var: &str, dir: &Path) -> Tool {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("samples").join(script);
        Tool { argv: vec!["env".into(), format!("{var}={}", dir.display()).into(), path.into()] }
    }

    pub fn run(&self, args: &[&str], wait: Duration) -> io::Result<String> {
        self.exec(args, wait, None, None)
    }

    /// Runs the tool with `input` on its stdin, which then ends.
    pub fn feed(&self, args: &[&str], wait: Duration, input: &str) -> io::Result<String> {
        self.exec(args, wait, Some(input), None)
    }

    pub fn talk(&self, args: &[&str], wait: Duration, answer: Answer) -> io::Result<String> {
        self.exec(args, wait, None, Some(answer))
    }

    /// Output comes back without terminal escapes; a failure carries the tool's first error line.
    fn exec(&self, args: &[&str], wait: Duration, input: Option<&str>, mut answer: Option<Answer>) -> io::Result<String> {
        let mut c = Command::new(&self.argv[0]);
        c.args(&self.argv[1..]).args(args).env("LC_ALL", "C").stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        c.stdin(if answer.is_some() || input.is_some() { Stdio::piped() } else { Stdio::null() });
        crate::registry::reset_signals(&mut c);
        let mut child = c.spawn()?;
        let pid = child.id() as i32;
        let (stop, stopped) = mpsc::channel::<()>();
        let late = Arc::new(AtomicBool::new(false));
        let flag = late.clone();
        let deadline = Instant::now() + wait;
        let timer = std::thread::spawn(move || {
            if stopped.recv_timeout(wait) == Err(mpsc::RecvTimeoutError::Timeout) {
                flag.store(true, Ordering::SeqCst);
                // SAFETY: killing the process group we started; it is reaped only after this thread ends.
                unsafe { libc::kill(-pid, libc::SIGKILL) };
            }
        });
        let mut err = child.stderr.take();
        let errs = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(e) = err.as_mut() {
                let _ = e.read_to_string(&mut s);
            }
            s
        });
        let mut stdin = child.stdin.take();
        if let (Some(text), Some(s)) = (input, stdin.as_mut()) {
            let _ = s.write_all(text.as_bytes());
        }
        if answer.is_none() {
            stdin = None;
        }
        let mut raw = Vec::new();
        if let Some(mut out) = child.stdout.take() {
            let mut buf = [0u8; 4096];
            while let Ok(n) = out.read(&mut buf) {
                if n == 0 {
                    break;
                }
                raw.extend_from_slice(&buf[..n]);
                if let (Some(f), Some(input)) = (answer.as_mut(), stdin.as_mut())
                    && let Some(reply) = f(&plain(&String::from_utf8_lossy(&raw)))
                {
                    let _ = input.write_all(reply.as_bytes());
                }
            }
        }
        drop(stdin);
        drop(stop);
        let _ = timer.join();
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break Ok(s),
                Ok(None) if Instant::now() >= deadline => {
                    late.store(true, Ordering::SeqCst);
                    // SAFETY: the group's leader is not reaped yet.
                    unsafe { libc::kill(-pid, libc::SIGKILL) };
                    break child.wait();
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => break Err(e),
            }
        };
        let err = errs.join().unwrap_or_default();
        let out = plain(&String::from_utf8_lossy(&raw));
        if late.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::TimedOut, crate::text::NO_ANSWER));
        }
        let status = status?;
        if !status.success() {
            let first = |s: &str| s.lines().map(str::trim).find(|l| !l.is_empty()).map(str::to_string);
            let line = first(&plain(&err)).or_else(|| out.lines().rev().map(str::trim).find(|l| !l.is_empty()).map(str::to_string)).unwrap_or_else(|| status.to_string());
            return Err(io::Error::other(line));
        }
        Ok(out)
    }
}

/// `s` without terminal escapes, carriage returns and other control characters.
pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '\x1b' => {
                if it.peek() == Some(&'[') {
                    it.next();
                    for c in it.by_ref() {
                        if ('@'..='~').contains(&c) {
                            break;
                        }
                    }
                }
            }
            '\n' | '\t' => out.push(c),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_errors_and_timeouts() {
        let sh = Tool::at("sh");
        assert_eq!(sh.run(&["-c", "printf '\\033[0;92mNEW\\033[0m x\\r\\n'"], Duration::from_secs(5)).unwrap(), "NEW x\n");
        let e = sh.run(&["-c", "echo out; echo 'Error: denied' >&2; exit 4"], Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.to_string(), "Error: denied");
        let e = sh.run(&["-c", "echo 'Failed to pair'; exit 1"], Duration::from_secs(5)).unwrap_err();
        assert_eq!(e.to_string(), "Failed to pair");
        let t0 = std::time::Instant::now();
        let e = sh.run(&["-c", "sleep 5 & sleep 5"], Duration::from_millis(200)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(3), "the whole group is killed");
        let t0 = std::time::Instant::now();
        let e = sh.run(&["-c", "exec >&- 2>&-; sleep 5"], Duration::from_millis(200)).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::TimedOut);
        assert!(t0.elapsed() < Duration::from_secs(3), "also after it closed its output");
    }

    #[test]
    fn answers_a_prompt_on_stdin() {
        let sh = Tool::at("sh");
        let mut asked = 0;
        let mut f = |out: &str| {
            (out.contains("(yes/no)") && asked == 0).then(|| {
                asked += 1;
                "yes\n".to_string()
            })
        };
        let out = sh.talk(&["-c", "printf 'Confirm (yes/no): '; read a; echo \"got $a\""], Duration::from_secs(5), &mut f).unwrap();
        assert_eq!(sh.feed(&["-c", "read a; echo \"got $a\""], Duration::from_secs(5), "secret\n").unwrap(), "got secret\n");
        assert!(out.ends_with("got yes\n"), "{out}");
    }
}
