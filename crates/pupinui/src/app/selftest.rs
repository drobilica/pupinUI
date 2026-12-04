//! The self-test screens: colours, the key picture, questions, and the summary.

use super::{App, Screen, DOUBLE_ESC};
use crate::selftest::{self as st, Ask, Check, KeyTest, Outcome, Reply};
use crate::{clock, text};
use pupin_ui::font::fonts;
use pupin_ui::gfx::{Canvas, Rgb, W};
use pupin_ui::theme::Theme;
use pupin_ui::ui::{self, BACK, CELL_H, FOOT_Y, IN_W, IN_X, IN_Y, Row, Soft, Tone, danger, soft};
use pupin_ui::Key;
use std::time::Instant;

const NO_KEY: Key = Key::Char('\u{15}');
const AGAIN_KEY: Key = Key::Char('\u{16}');
const SKIP_KEY: Key = Key::Char('\u{17}');
const COLOURS: [Rgb; 4] = [Rgb(255, 0, 0), Rgb(0, 255, 0), Rgb(0, 0, 255), Rgb(255, 255, 255)];
const KEY_W: i32 = 26;
const KEY_H: i32 = 26;
const ROW_PITCH: i32 = 30;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Phase {
    Intro,
    Colour(usize),
    ScreenAsk,
    Keys,
    Sound,
    IrAsk,
    Ir,
    Done(usize),
}

pub(super) struct Run {
    pub(super) phase: Phase,
    pub(super) results: Vec<Option<Check>>,
    pub(super) keys: KeyTest,
    playing: bool,
    pub(super) play_err: Option<String>,
}

impl App {
    pub(super) fn st_open(&mut self) {
        self.st_run = self.st_run.wrapping_add(1);
        self.st = Some(Run { phase: Phase::Intro, results: vec![None; st::STEPS.len()], keys: KeyTest::default(), playing: false, play_err: None });
        self.help = false;
        self.stack.push(Screen::SelfTest);
    }

    fn st_phase(&self) -> Option<Phase> {
        self.st.as_ref().map(|r| r.phase)
    }

    fn set_phase(&mut self, p: Phase) {
        if let Some(r) = &mut self.st {
            r.phase = p;
        }
        self.dirty = true;
    }

    fn set_result(&mut self, step: usize, c: Check) {
        if let Some(r) = &mut self.st {
            r.results[step] = Some(c);
        }
    }

    /// The key picture is up: every key belongs to it.
    pub(super) fn st_keys_up(&self) -> bool {
        self.top() == Screen::SelfTest && self.st_phase() == Some(Phase::Keys)
    }

    /// A built-in key's matrix position, from the keyboard.
    pub fn scan(&mut self, scan: u8, now: Instant) {
        if self.light != super::Light::On || !self.st_keys_up() || self.prompt().is_some() {
            return;
        }
        self.last_activity = now;
        if let Some(r) = &mut self.st
            && r.keys.scan(scan)
        {
            self.dirty = true;
            self.st_keys_check(now);
        }
    }

    pub(super) fn st_key_press(&mut self, k: Key, now: Instant) {
        self.dirty = true;
        if k == Key::Esc && self.last_esc.is_some_and(|t| now.duration_since(t) <= DOUBLE_ESC) {
            self.last_esc = None;
            let c = self.st.as_ref().map(|r| r.keys.result()).unwrap_or_else(|| st::fail(""));
            return self.st_keys_done(c, now);
        }
        self.last_esc = (k == Key::Esc).then_some(now);
        if let Some(r) = self.st.as_mut().filter(|_| !self.key_positions) {
            r.keys.key(k);
        }
        self.st_keys_check(now);
    }

    fn st_keys_check(&mut self, now: Instant) {
        if let Some(c) = self.st.as_ref().filter(|r| r.keys.done()).map(|r| r.keys.result()) {
            self.st_keys_done(c, now);
        }
    }

    fn st_keys_done(&mut self, c: Check, now: Instant) {
        self.last_esc = None;
        self.set_result(st::KEYS, c);
        self.set_result(st::BATTERY, st::battery(self.probe.battery().as_ref()));
        self.st_sound(now);
    }

    fn st_sound(&mut self, now: Instant) {
        if !self.st_player {
            let why = if self.st_jobs.is_some() { text::ST_NO_PLAYER } else { text::ST_NO_HW };
            self.set_result(st::SOUND, st::skipped(why));
            return self.set_phase(Phase::IrAsk);
        }
        self.sound_send(crate::sound::Act::Read, false, now);
        self.set_phase(Phase::Sound);
        self.st_play();
    }

    fn st_play(&mut self) {
        let Some(r) = &mut self.st else { return };
        if r.playing {
            return;
        }
        if let Some(w) = &mut self.st_jobs {
            r.playing = true;
            r.play_err = None;
            w.send(Ask::Tone(self.st_run));
        }
        self.dirty = true;
    }

    fn st_sound_answer(&mut self, heard: bool) {
        let err = self.st.as_ref().and_then(|r| r.play_err.clone());
        let mut detail = vec![(if heard { "heard" } else { "not heard" }).to_string()];
        if let Some(s) = &self.snd {
            detail.push(text::st_volume(s.pct, s.muted));
        }
        detail.extend(err.map(|e| text::st_play_failed(&e)));
        let detail = detail.join(", ");
        self.set_result(st::SOUND, if heard { st::pass(detail) } else { st::fail(detail) });
        self.set_phase(Phase::IrAsk);
    }

    fn st_ir(&mut self, now: Instant) {
        match &mut self.st_jobs {
            Some(w) => {
                w.send(Ask::Ir(self.st_run));
                self.set_phase(Phase::Ir);
            }
            None => {
                self.set_result(st::IR, st::skipped(text::ST_NO_HW));
                self.st_finish(now);
            }
        }
    }

    pub(super) fn st_reply(&mut self, r: Reply, now: Instant) {
        self.dirty = true;
        match r {
            Reply::Tone(run, _) | Reply::Ir(run, _) if run != self.st_run => {}
            Reply::Tone(_, res) => {
                if let Some(run) = &mut self.st {
                    run.playing = false;
                    run.play_err = res.err();
                }
            }
            Reply::Ir(_, c) if self.st_phase() == Some(Phase::Ir) => {
                self.set_result(st::IR, c);
                self.st_finish(now);
            }
            Reply::Ir(..) => {}
        }
    }

    /// The checks that need no one, then the summary, saved.
    fn st_finish(&mut self, now: Instant) {
        self.wifi = self.probe.wifi();
        self.bt = self.probe.bt();
        self.set_result(st::RADIOS, st::radios(&self.wifi, &self.bt));
        self.set_result(st::CAP, st::cap(&st::i2c_buses()));
        self.st_save(now);
    }

    fn st_stop(&mut self, now: Instant) {
        if let Some(r) = &mut self.st {
            for res in r.results.iter_mut().filter(|r| r.is_none()) {
                *res = Some(st::skipped(text::ST_STOPPED));
            }
        }
        self.st_save(now);
    }

    fn st_save(&mut self, now: Instant) {
        self.set_phase(Phase::Done(0));
        let Some(r) = &self.st else { return };
        let t = clock::now();
        let time = format!("{}-{:02}-{:02} {:02}:{:02}:{:02}", t.year, t.month, t.day, t.hour, t.min, t.sec);
        let report = st::report(&time, &r.results);
        let Some(path) = self.st_file.clone() else { return };
        match st::save(&path, &report) {
            Ok(()) => self.toast(text::st_saved(&path), false, now),
            Err(e) => {
                eprintln!("pupinui: saving {}: {e}", path.display());
                self.toast(text::st_save_failed(&e), true, now);
            }
        }
    }

    fn st_close(&mut self) {
        self.st = None;
        self.pop();
    }

    pub(super) fn st_key(&mut self, k: Key, now: Instant) {
        let Some(phase) = self.st_phase() else { return self.pop() };
        match (phase, k) {
            (Phase::Intro, Key::Enter) => self.set_phase(Phase::Colour(0)),
            (Phase::Intro, Key::Esc | Key::Left) => self.st_close(),
            (Phase::Colour(_), Key::Esc) => self.set_phase(Phase::ScreenAsk),
            (Phase::Colour(i), _) if i + 1 < COLOURS.len() => self.set_phase(Phase::Colour(i + 1)),
            (Phase::Colour(_), _) => self.set_phase(Phase::ScreenAsk),
            (Phase::ScreenAsk, Key::Enter) => {
                self.set_result(st::SCREEN, st::pass("red, green, blue and white even"));
                self.set_phase(Phase::Keys);
            }
            (Phase::ScreenAsk, NO_KEY) => {
                self.set_result(st::SCREEN, st::fail("a colour did not fill evenly"));
                self.set_phase(Phase::Keys);
            }
            (Phase::ScreenAsk, AGAIN_KEY) => self.set_phase(Phase::Colour(0)),
            (Phase::Keys, k) => self.st_key_press(k, now),
            (Phase::Sound, Key::Enter | NO_KEY) if self.st.as_ref().is_some_and(|r| r.playing) => {}
            (Phase::Sound, Key::Enter) => self.st_sound_answer(true),
            (Phase::Sound, NO_KEY) => self.st_sound_answer(false),
            (Phase::Sound, AGAIN_KEY) => self.st_play(),
            (Phase::IrAsk, Key::Enter) => self.st_ir(now),
            (Phase::IrAsk, SKIP_KEY) => {
                self.set_result(st::IR, st::skipped(text::ST_SKIPPED));
                self.st_finish(now);
            }
            (Phase::ScreenAsk | Phase::Sound | Phase::IrAsk | Phase::Ir, Key::Esc) => self.st_stop(now),
            (Phase::Done(sel), Key::Up | Key::Down) => self.set_phase(Phase::Done(super::cycle(sel, st::STEPS.len(), k == Key::Down))),
            (Phase::Done(_), Key::Esc | Key::Left | Key::Enter) => self.st_close(),
            _ => {}
        }
    }

    pub(super) fn st_softkeys(&self) -> Vec<Soft> {
        match self.st_phase() {
            Some(Phase::Intro) => vec![BACK, soft(text::START, Key::Enter)],
            Some(Phase::ScreenAsk) => vec![danger(text::FAIL, NO_KEY), soft(text::AGAIN, AGAIN_KEY), soft(text::PASS, Key::Enter)],
            Some(Phase::Sound) => vec![danger(text::NO, NO_KEY), soft(text::AGAIN, AGAIN_KEY), soft(text::YES, Key::Enter)],
            Some(Phase::IrAsk) => vec![soft(text::SKIP, SKIP_KEY), soft(text::START, Key::Enter)],
            Some(Phase::Done(_)) => vec![BACK],
            _ => vec![],
        }
    }

    pub(super) fn draw_selftest(&self, c: &mut Canvas, th: &Theme) {
        let Some(r) = &self.st else { return };
        let f = &fonts().s;
        if let Phase::Colour(i) = r.phase {
            return c.clear(COLOURS[i.min(COLOURS.len() - 1)]);
        }
        let step = match r.phase {
            Phase::ScreenAsk => st::STEPS[st::SCREEN].1.to_string(),
            Phase::Keys => text::st_keys(r.keys.count(), KeyTest::total()),
            Phase::Sound => st::STEPS[st::SOUND].1.to_string(),
            Phase::IrAsk | Phase::Ir => st::STEPS[st::IR].1.to_string(),
            _ => String::new(),
        };
        let crumbs: Vec<&str> = [text::SELF_TEST, step.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
        self.bar(c, &crumbs);
        match r.phase {
            Phase::Intro => ui::message(c, th, IN_Y, text::ST_INTRO, &text::ST_INTRO_BODY),
            Phase::ScreenAsk => ui::message(c, th, IN_Y, text::ST_SCREEN_ASK, &text::ST_SCREEN_BODY),
            Phase::Keys => {
                draw_keyboard(c, th, &r.keys);
                f.draw(c, IN_X, FOOT_Y, text::ST_KEYS_HINT, th.dim);
            }
            Phase::Sound => {
                let state = match (&r.play_err, r.playing) {
                    (Some(e), _) => ui::fit_chars(&text::st_play_failed(e), 38),
                    (None, true) => text::ST_PLAYING.into(),
                    (None, false) => text::ST_PLAYED.into(),
                };
                let vol = self.snd.as_ref().map(|s| text::st_volume(s.pct, s.muted)).unwrap_or_default();
                ui::message(c, th, IN_Y, text::ST_SOUND_ASK, &[&state, &vol]);
            }
            Phase::IrAsk => ui::message(c, th, IN_Y, text::ST_IR_TITLE, &text::ST_IR_BODY),
            Phase::Ir => ui::message(c, th, IN_Y, text::ST_CHECKING, &[]),
            Phase::Done(sel) => {
                let rows: Vec<Row> = st::STEPS
                    .iter()
                    .zip(&r.results)
                    .map(|((_, name), res)| {
                        let (word, tone) = match res.as_ref().map(|c| c.outcome) {
                            Some(Outcome::Pass) => (Outcome::Pass.word(), Tone::Live),
                            Some(Outcome::Fail) => (Outcome::Fail.word(), Tone::Badge(th.tx)),
                            Some(Outcome::Skipped) | None => (Outcome::Skipped.word(), Tone::Dim),
                        };
                        Row { label: name, right: word, right_tone: tone }
                    })
                    .collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
                let detail = r.results.get(sel).and_then(|c| c.as_ref()).map(|c| c.detail.as_str()).unwrap_or("");
                f.draw(c, IN_X, IN_Y + rows.len() as i32 * CELL_H, &ui::fit_chars(detail, 39), th.dim);
            }
            Phase::Colour(_) => {}
        }
    }
}

fn draw_keyboard(c: &mut Canvas, th: &Theme, keys: &KeyTest) {
    let f = &fonts().s;
    for (row, caps) in st::KEYBOARD.iter().enumerate() {
        let x0 = (W - caps.len() as i32 * KEY_W) / 2;
        let y = IN_Y + row as i32 * ROW_PITCH;
        for (i, (scan, label, _)) in caps.iter().enumerate() {
            let x = x0 + i as i32 * KEY_W;
            let lit = keys.lit(*scan);
            if lit {
                c.round_fill(x + 1, y, KEY_W - 2, KEY_H, th.radius, th.live);
            } else {
                c.round_stroke(x + 1, y, KEY_W - 2, KEY_H, th.radius, 1, th.rule);
            }
            let fg = if lit { th.bg } else { th.dim };
            f.draw(c, x + (KEY_W - f.width(label)) / 2, y + (KEY_H - CELL_H) / 2, label, fg);
        }
    }
}
