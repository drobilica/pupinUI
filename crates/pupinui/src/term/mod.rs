//! The Terminal: the user's login shell on a pseudo-terminal, 40x9 under the status bar.

mod keys;
mod pty;
pub mod vt;

use pty::Pty;
use pupin_gfx::font::fonts;
use pupin_gfx::gfx::{Canvas, Rgb};
use pupin_gfx::theme::Theme;
use pupin_gfx::ui::{CELL_H, CELL_W};
use pupin_gfx::Key;
use std::ffi::{CStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use vt::{Attr, Color, Vt};

pub const COLS: usize = 40;
pub const ROWS: usize = 9;
pub const TERM: &str = "linux";
/// Read at most this much per wakeup, so keys and redraws keep up with a flood of output.
const READ_MAX: usize = 64 * 1024;

pub struct Term {
    pub vt: Vt,
    pty: Option<Pty>,
    /// Lines scrolled back into the history; 0 is the live screen.
    pub back: usize,
    command: Option<Vec<OsString>>,
}

pub enum Read {
    Nothing,
    Changed,
    Ended,
}

impl Default for Term {
    fn default() -> Self {
        Term::new(None)
    }
}

impl Term {
    /// `command` replaces the login shell, for tests.
    pub fn new(command: Option<Vec<OsString>>) -> Term {
        Term { vt: Vt::new(COLS, ROWS), pty: None, back: 0, command }
    }

    pub fn idle(&self) -> bool {
        self.pty.as_ref().is_none_or(|p| p.idle())
    }

    pub fn stop(&mut self) {
        self.pty = None;
    }

    pub fn running(&self) -> bool {
        self.pty.is_some()
    }

    /// Starts a shell unless one is running.
    pub fn start(&mut self) -> io::Result<()> {
        if self.pty.is_some() {
            return Ok(());
        }
        self.vt = Vt::new(COLS, ROWS);
        self.back = 0;
        let cmd = match &self.command {
            Some(argv) => {
                let mut c = Command::new(&argv[0]);
                c.args(&argv[1..]);
                c
            }
            None => login_shell(),
        };
        self.pty = Some(Pty::spawn(cmd, COLS as u16, ROWS as u16)?);
        Ok(())
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.pty.as_ref().map(|p| p.as_raw_fd())
    }

    /// Takes what the shell wrote; never blocks.
    pub fn read(&mut self) -> Read {
        let Some(pty) = self.pty.as_mut() else { return Read::Nothing };
        let mut buf = [0u8; 8192];
        let (mut total, mut ended) = (0, false);
        while total < READ_MAX {
            match pty.read(&mut buf) {
                Ok(0) => {
                    ended = true;
                    break;
                }
                Ok(n) => {
                    total += n;
                    let before = self.vt.scrollback.len();
                    self.vt.feed(&buf[..n]);
                    if self.back > 0 {
                        self.back = (self.back + self.vt.scrollback.len()).saturating_sub(before).min(self.vt.scrollback.len());
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        if !self.vt.reply.is_empty() {
            let reply = std::mem::take(&mut self.vt.reply);
            pty.write(&reply);
        }
        if ended {
            self.pty = None;
            Read::Ended
        } else if total > 0 {
            Read::Changed
        } else {
            Read::Nothing
        }
    }

    /// True when the shell has exited; it is reaped then.
    pub fn reap(&mut self) -> bool {
        if self.pty.as_mut().is_some_and(|p| p.try_wait().is_some()) {
            self.pty = None;
            return true;
        }
        false
    }

    pub fn key(&mut self, k: Key) {
        match k {
            Key::PageUp | Key::PageDown => {
                let max = if self.vt.alt_screen() { 0 } else { self.vt.scrollback.len() };
                let step = ROWS - 1;
                self.back = if k == Key::PageUp { (self.back + step).min(max) } else { self.back.saturating_sub(step) };
            }
            k => {
                if let (Some(bytes), Some(p)) = (keys::encode(k, self.vt.app_cursor), self.pty.as_mut()) {
                    self.back = 0;
                    p.write(&bytes);
                }
            }
        }
    }

    /// The grid with its top left corner at (`x0`, `y0`).
    pub fn draw(&self, c: &mut Canvas, th: &Theme, x0: i32, y0: i32) {
        let f = &fonts().s;
        let pal = palette(th);
        let back = if self.vt.alt_screen() { 0 } else { self.back };
        let cursor = if back == 0 { self.vt.cursor() } else { None };
        for r in 0..ROWS {
            let y = y0 + r as i32 * CELL_H;
            let line = self.vt.line(back, r);
            let mut run = String::new();
            let mut run_at = (0, th.text);
            for (i, cell) in line.iter().enumerate() {
                let (mut fg, mut bg) = colors(cell.attr, th, &pal);
                if cursor == Some((i, r)) {
                    (fg, bg) = (th.bg, th.accent);
                }
                let x = x0 + i as i32 * CELL_W;
                if bg != th.bg {
                    c.fill_px(x, y, CELL_W, CELL_H, bg);
                }
                if cell.attr.underline {
                    c.fill_px(x, y + CELL_H - 2, CELL_W, 1, fg);
                }
                if fg != run_at.1 && !run.is_empty() {
                    f.draw(c, run_at.0, y, &run, run_at.1);
                    run.clear();
                }
                if run.is_empty() {
                    run_at = (x, fg);
                }
                run.push(if cell.ch == '\0' { ' ' } else { cell.ch });
            }
            if !run.trim().is_empty() {
                f.draw(c, run_at.0, y, &run, run_at.1);
            }
        }
    }
}

fn colors(a: Attr, th: &Theme, pal: &[Rgb; 16]) -> (Rgb, Rgb) {
    let fg = match a.fg {
        Color::Index(i) if a.bold && i < 8 => pal[usize::from(i) + 8],
        Color::Index(i) => pal[usize::from(i) & 15],
        Color::Default if a.bold => th.hero,
        Color::Default => th.text,
    };
    let bg = match a.bg {
        Color::Index(i) => pal[usize::from(i) & 15],
        Color::Default => th.bg,
    };
    if a.reverse { (bg, fg) } else { (fg, bg) }
}

/// The 16 colours, drawn from the theme: real hues on Instrument, shades of green on Console.
fn palette(th: &Theme) -> [Rgb; 16] {
    let h = Rgb::hex;
    if th.name == "Console" {
        [th.rule, th.tx, th.accent, th.hero, th.dim, th.dim, th.live, th.text, th.dim, th.tx, th.accent, th.hero, th.text, th.text, th.accent, th.hero]
    } else {
        [h(0x1E242B), th.tx, h(0x7BD88F), th.accent, h(0x5C9DFF), h(0xD38AEA), th.live, h(0xC8D0D6), th.dim, h(0xFF8A80), h(0xA6F0B4), h(0xFFC861), h(0x8AB8FF), h(0xE7B3F5), h(0x7FE3F2), h(0xFFFFFF)]
    }
}

fn passwd() -> (Option<PathBuf>, Option<PathBuf>) {
    // SAFETY: getpwuid returns a pointer into static storage or null; it is copied out at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if pw.is_null() {
            return (None, None);
        }
        let s = |p: *const libc::c_char| (!p.is_null()).then(|| PathBuf::from(CStr::from_ptr(p).to_string_lossy().into_owned()));
        (s((*pw).pw_shell), s((*pw).pw_dir))
    }
}

fn shell_path(env: Option<OsString>, pw: Option<PathBuf>) -> PathBuf {
    let ok = |p: &Path| p.is_absolute() && p.is_file();
    [env.map(PathBuf::from), pw, Some("/bin/bash".into())].into_iter().flatten().find(|p| ok(p)).unwrap_or_else(|| "/bin/sh".into())
}

fn login_shell() -> Command {
    let (pw_shell, pw_home) = passwd();
    let shell = shell_path(std::env::var_os("SHELL").filter(|s| !s.is_empty()), pw_shell);
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty()).map(PathBuf::from).or(pw_home).filter(|h| h.is_dir()).unwrap_or_else(|| "/".into());
    let name = shell.file_name().map_or("sh".into(), |n| n.to_string_lossy().into_owned());
    let mut c = Command::new(&shell);
    c.arg0(format!("-{name}"));
    c.current_dir(&home).env("HOME", &home).env("SHELL", &shell).env("TERM", TERM).env("COLUMNS", COLS.to_string()).env("LINES", ROWS.to_string());
    c.env("PROMPT_COMMAND", r#"PS1='\W\[\e[31m\]\$\[\e[0m\] '"#);
    if std::env::var_os("LANG").is_none() && std::env::var_os("LC_ALL").is_none() {
        c.env("LANG", "C.UTF-8");
    }
    crate::registry::reset_signals(&mut c);
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_for(t: &mut Term, what: &str) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if let Read::Ended = t.read() {
                return (0..ROWS).any(|r| t.vt.text(r).contains(what));
            }
            if (0..ROWS).any(|r| t.vt.text(r).contains(what)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_session_runs_reads_keys_and_ends() {
        let mut t = Term::new(Some(["/bin/sh", "-c", "printf 'ready\\n'; read x; echo \"got $x\""].map(OsString::from).to_vec()));
        t.start().unwrap();
        assert!(t.running());
        assert!(wait_for(&mut t, "ready"));
        for k in [Key::Char('h'), Key::Char('i'), Key::Enter] {
            t.key(k);
        }
        assert!(wait_for(&mut t, "got hi"));
        let until = Instant::now() + Duration::from_secs(5);
        while t.running() && Instant::now() < until {
            if !matches!(t.read(), Read::Ended) {
                t.reap();
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!t.running());
    }

    #[test]
    fn page_keys_scroll_the_history() {
        let mut t = Term::new(None);
        t.vt.feed(&b"line\r\n".repeat(30));
        t.key(Key::PageUp);
        assert_eq!(t.back, ROWS - 1);
        t.key(Key::PageUp);
        t.key(Key::PageUp);
        t.key(Key::PageUp);
        assert_eq!(t.back, 22, "no further than the history");
        t.key(Key::PageDown);
        assert_eq!(t.back, 22 - (ROWS - 1));
    }

    #[test]
    fn the_shell_falls_back_to_bash_then_sh() {
        assert_eq!(shell_path(Some("/bin/sh".into()), None), PathBuf::from("/bin/sh"));
        let fallback = shell_path(Some("relative".into()), Some("/nonexistent/zsh".into()));
        assert!(fallback == Path::new("/bin/bash") || fallback == Path::new("/bin/sh"));
    }

    #[test]
    fn draws_cells_and_the_cursor() {
        let th = &pupin_gfx::theme::THEMES[0];
        let mut t = Term::new(None);
        t.vt.feed(b"hi \x1b[41m \x1b[m");
        let mut c = Canvas::new();
        c.clear(th.bg);
        t.draw(&mut c, th, 0, 17);
        assert!(c.text_dump(th.sel_bg).lines().nth(1).unwrap().starts_with("hi"));
        let px = |x: i32, y: i32| c.px[(y * pupin_gfx::gfx::W + x) as usize];
        assert_eq!(px(3 * 8 + 1, 18), palette(th)[1].to565(), "red background");
        assert_eq!(px(4 * 8 + 1, 18), th.accent.to565(), "the cursor");
    }
}
