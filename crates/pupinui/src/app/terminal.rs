//! The Terminal screen: keys go to the shell, except Fn-layer keys and Fn+H.

use super::{App, Screen, DOUBLE_ESC};
use crate::term::Read;
use crate::text;
use pupin_gfx::gfx::{Canvas, H, W};
use pupin_gfx::theme::Theme;
use pupin_gfx::ui::{self, CONTENT_Y, soft};
use pupin_gfx::Key;
use std::os::fd::RawFd;
use std::time::Instant;

impl App {
    pub(super) fn term_open(&mut self, now: Instant) {
        match self.term.start() {
            Ok(()) => {
                self.help = false;
                self.stack.push(Screen::Terminal);
            }
            Err(e) => self.toast(text::could_not_start(text::TERMINAL, &e), true, now),
        }
    }

    /// The shell's side of the terminal, to poll; it is read even while the screen is off.
    pub fn term_fd(&self) -> Option<RawFd> {
        self.term.fd()
    }

    pub fn term_read(&mut self) {
        match self.term.read() {
            Read::Nothing => {}
            Read::Changed => self.dirty |= self.top() == Screen::Terminal,
            Read::Ended => self.term_ended(),
        }
    }

    /// After SIGCHLD: the shell may have exited.
    pub fn term_reap(&mut self) {
        if self.term.reap() {
            self.term_ended();
        }
    }

    fn term_ended(&mut self) {
        if self.top() == Screen::Terminal {
            self.help = false;
        }
        self.stack.retain(|s| *s != Screen::Terminal);
        self.dirty = true;
    }

    fn term_softs() -> [ui::Soft; 2] {
        [soft(text::TERM_HOME, Key::Enter), soft(text::TERM_CLOSE, Key::Esc)]
    }

    pub(super) fn term_key(&mut self, k: Key, now: Instant) {
        if self.help {
            self.help = false;
            let k = match k {
                Key::Char(d @ '4'..='8') => ui::soft_for(&Self::term_softs(), d).unwrap_or(k),
                k => k,
            };
            if k == Key::Enter {
                self.pop();
            }
            return;
        }
        match k {
            Key::Help => self.help = true,
            Key::Esc if self.term.idle() && self.last_esc.is_some_and(|t| now.duration_since(t) <= DOUBLE_ESC) => {
                self.last_esc = None;
                self.term.stop();
                self.pop();
            }
            k => {
                self.last_esc = (k == Key::Esc && self.term.idle()).then_some(now);
                self.term.key(k);
            }
        }
    }

    pub(super) fn draw_terminal(&self, c: &mut Canvas, th: &Theme) {
        if self.help {
            let mut keys = vec![
                ("ESC ESC", text::HELP_TERM_CLOSE),
                ("ENT here", text::HELP_TERM_HOME),
                ("Sh+↑↓", text::HELP_TERM_SCROLL),
                ("Tab", text::HELP_TERM_TAB),
                ("Ctrl Alt", text::HELP_TERM_CTRL),
            ];
            keys.extend(self.help_keys().into_iter().filter(|(k, _)| k.starts_with("Fn+")));
            ui::help_screen(c, th, &keys);
            ui::softkey_bar(c, th, &Self::term_softs());
            return;
        }
        let back = format!("↑{}", self.term.back);
        let crumbs: &[&str] = if self.term.back > 0 { &[text::TERMINAL, &back] } else { &[text::TERMINAL] };
        self.bar(c, crumbs);
        c.fill(0, CONTENT_Y, W, H - CONTENT_Y, th.bg);
        self.term.draw(c, th, 0, CONTENT_Y);
    }

    pub(super) fn term_line(&self) -> (String, bool) {
        if self.term.running() { (text::TERM_RUNNING.into(), true) } else { (text::TERM_IDLE.into(), false) }
    }
}
