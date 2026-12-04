//! pupinUI's screens and state, independent of the panel: keys and time go in, a frame and
//! requests (launch an app, power off, take a screenshot) come out.

use crate::home::{self, Tile};
use crate::probes::{About, Bt, Wifi};
use crate::registry::{self, Source};
use crate::settings::{self, Layout, Settings};
use crate::status::{self, Change, Dirs};
use crate::{clock, text};
use pupin_ui::font::fonts;
use pupin_ui::gfx::{Canvas, W};
use pupin_ui::image::Image;
use pupin_ui::power::Battery;
use pupin_ui::theme::{THEMES, Theme};
use pupin_ui::ui::{self, BACK, CELL_H, IN_H, IN_W, IN_X, IN_Y, PAD, Row, Soft, Status, Tone, danger, soft};
use pupin_ui::Key;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

pub const DIM_PCT: u8 = 20;
pub const OFF_AFTER_DIM: Duration = Duration::from_secs(10);
pub const TOAST: Duration = Duration::from_secs(2);
pub const TOAST_ERROR: Duration = Duration::from_secs(4);
pub const LOW_PCT: u8 = 15;
pub const CRITICAL_PCT: u8 = 3;
pub const COUNTDOWN: Duration = Duration::from_secs(10);
const MOVE_KEY: Key = Key::Char('\u{10}');
const ICON: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Light {
    On,
    Dim,
    Off,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Power {
    Off,
    Reboot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Page {
    Display,
    Battery,
    Power,
    About,
    Coming(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Home,
    Settings { sel: usize },
    Page { page: Page, sel: usize },
    Countdown { until: Instant },
    Stopping(Power),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Settings,
    Terminal,
    App(usize),
}

struct Entry {
    id: String,
    name: String,
    target: Target,
}

const BUILTIN_SETTINGS: &str = ":settings";
const BUILTIN_TERMINAL: &str = ":terminal";

/// The machine's state, read by the host: real sysfs and netlink on the device, made up in
/// the simulator and tests.
pub trait Probe {
    fn battery(&self) -> Option<Battery>;
    fn wifi(&self) -> Wifi;
    fn bt(&self) -> Bt;
    fn about(&self) -> About;
}

pub struct RealProbe;

impl Probe for RealProbe {
    fn battery(&self) -> Option<Battery> {
        crate::probes::battery()
    }
    fn wifi(&self) -> Wifi {
        crate::probes::wifi()
    }
    fn bt(&self) -> Bt {
        crate::probes::bt()
    }
    fn about(&self) -> About {
        crate::probes::about()
    }
}

/// Fixed answers for the simulator and tests.
#[derive(Clone)]
pub struct FakeProbe {
    pub battery: Option<Battery>,
    pub wifi: Wifi,
    pub bt: Bt,
}

impl Default for FakeProbe {
    fn default() -> Self {
        FakeProbe {
            battery: Some(Battery { pct: 66, status: "Discharging".into(), voltage_mv: Some(3850), current_ma: Some(-210), temp_c10: Some(312), cycles: Some(6) }),
            wifi: Wifi::Connected("home-ap".into()),
            bt: Bt::Connected(1),
        }
    }
}

impl Probe for std::rc::Rc<RefCell<FakeProbe>> {
    fn battery(&self) -> Option<Battery> {
        self.borrow().battery.clone()
    }
    fn wifi(&self) -> Wifi {
        self.borrow().wifi.clone()
    }
    fn bt(&self) -> Bt {
        self.borrow().bt.clone()
    }
    fn about(&self) -> About {
        About { model: "Simulator".into(), kernel: "6.18.39".into(), mem_free: "259 MB of 446 MB".into(), disk_free: "21 GB of 29 GB".into(), uptime: "1h 6m".into() }
    }
}

pub struct App {
    pub settings: Settings,
    settings_path: Option<PathBuf>,
    settings_dirty: bool,
    sources: Vec<Source>,
    pub apps: Vec<registry::App>,
    entries: Vec<Entry>,
    sel: usize,
    stack: Vec<Screen>,
    help: bool,
    prefix: String,
    moving: Option<Vec<String>>,
    lines: HashMap<String, String>,
    dirs: Option<Dirs>,
    toast: Option<(String, bool, Instant)>,
    pub light: Light,
    last_activity: Instant,
    light_since: Instant,
    minute_at: Instant,
    clock: String,
    probe: Box<dyn Probe>,
    battery: Option<Battery>,
    wifi: Wifi,
    bt: Bt,
    about: About,
    low_warned: bool,
    icons: RefCell<HashMap<PathBuf, Option<Image>>>,
    builtin_icons: [Image; 2],
    dirty: bool,
    /// The app to start now (an index into `apps`).
    pub launch: Option<usize>,
    pub power: Option<Power>,
    /// Save the frame just drawn as a screenshot.
    pub shot: bool,
}

pub struct Config {
    pub settings: Settings,
    pub settings_path: Option<PathBuf>,
    pub sources: Vec<Source>,
    pub dirs: Option<Dirs>,
    pub probe: Box<dyn Probe>,
}

fn builtin(png: &[u8]) -> Image {
    Image::decode(png).map(|i| i.fit(ICON)).unwrap_or(Image { w: 0, h: 0, rgba: Vec::new() })
}

impl App {
    pub fn new(cfg: Config, now: Instant) -> App {
        let mut app = App {
            settings: cfg.settings,
            settings_path: cfg.settings_path,
            settings_dirty: false,
            sources: cfg.sources,
            apps: Vec::new(),
            entries: Vec::new(),
            sel: 0,
            stack: vec![Screen::Home],
            help: false,
            prefix: String::new(),
            moving: None,
            lines: HashMap::new(),
            dirs: cfg.dirs,
            toast: None,
            light: Light::On,
            last_activity: now,
            light_since: now,
            minute_at: now,
            clock: String::new(),
            probe: cfg.probe,
            battery: None,
            wifi: Wifi::None,
            bt: Bt::None,
            about: About::default(),
            low_warned: false,
            icons: RefCell::new(HashMap::new()),
            builtin_icons: [builtin(include_bytes!("../assets/icons/settings.png")), builtin(include_bytes!("../assets/icons/terminal.png"))],
            dirty: true,
            launch: None,
            power: None,
            shot: false,
        };
        app.refresh_all(now);
        app
    }

    pub fn theme(&self) -> &'static Theme {
        &THEMES[self.settings.theme.min(THEMES.len() - 1)]
    }

    /// The backlight level the screen should have now.
    pub fn backlight(&self) -> u8 {
        match self.light {
            Light::On => self.settings.brightness,
            Light::Dim => self.settings.brightness.min(DIM_PCT),
            Light::Off => 0,
        }
    }

    pub fn app_dirs(&self) -> Vec<PathBuf> {
        self.sources.iter().map(|s| s.dir.clone()).collect()
    }

    /// Everything read again: apps, status lines, the machine. After start, an app, or wake.
    pub fn refresh_all(&mut self, now: Instant) {
        self.rescan();
        self.lines.clear();
        if let Some(d) = &self.dirs {
            for e in std::fs::read_dir(&d.status).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if status::valid_id(&name)
                    && let Some(l) = status::read_line(&e.path())
                {
                    self.lines.insert(name, l);
                }
            }
            for e in std::fs::read_dir(&d.toast).into_iter().flatten().flatten() {
                let _ = std::fs::remove_file(e.path());
            }
        }
        self.about = self.probe.about();
        self.minute(now);
        self.dirty = true;
    }

    fn rescan(&mut self) {
        self.apps = registry::scan(&self.sources);
        let installed: Vec<String> = [BUILTIN_SETTINGS, BUILTIN_TERMINAL].iter().map(|s| s.to_string()).chain(self.apps.iter().map(|a| a.id.clone())).collect();
        let order = home::arrange(&self.settings.order, &installed);
        if self.moving.is_none() && order != self.settings.order {
            self.settings.order = order.clone();
            self.settings_dirty = true;
            self.save_settings();
        }
        self.set_entries(&order);
    }

    fn set_entries(&mut self, order: &[String]) {
        let keep = self.entries.get(self.sel).map(|e| e.id.clone());
        self.entries = order
            .iter()
            .filter_map(|id| {
                let (name, target) = match id.as_str() {
                    BUILTIN_SETTINGS => (text::SETTINGS.to_string(), Target::Settings),
                    BUILTIN_TERMINAL => (text::TERMINAL.to_string(), Target::Terminal),
                    _ => {
                        let i = self.apps.iter().position(|a| a.id == *id)?;
                        (self.apps[i].name.clone(), Target::App(i))
                    }
                };
                Some(Entry { id: id.clone(), name, target })
            })
            .collect();
        self.sel = keep.and_then(|k| self.entries.iter().position(|e| e.id == k)).unwrap_or(0).min(self.entries.len().saturating_sub(1));
        self.dirty = true;
    }

    fn minute(&mut self, now: Instant) {
        let t = clock::now();
        self.clock = clock::hhmm(&t);
        self.minute_at = now + Duration::from_secs(clock::to_next_minute(&t));
        self.wifi = self.probe.wifi();
        self.bt = self.probe.bt();
        self.battery_check(now);
        self.dirty = true;
    }

    /// The fuel gauge changed (a uevent) or a minute passed: re-read it and warn when low.
    pub fn battery_check(&mut self, now: Instant) {
        let b = self.probe.battery();
        if b != self.battery {
            self.dirty = true;
        }
        self.battery = b;
        let Some(b) = self.battery.clone() else { return };
        ui::set_battery(b.pct, b.charging());
        if b.charging() || b.pct > LOW_PCT {
            self.low_warned = false;
        } else if !self.low_warned && self.light != Light::Off {
            self.low_warned = true;
            self.toast(text::battery_low(b.pct), true, now);
        }
        let counting = self.stack.iter().any(|s| matches!(s, Screen::Countdown { .. }));
        if b.pct <= CRITICAL_PCT && !b.charging() && !counting && self.power.is_none() {
            self.help = false;
            self.stack.push(Screen::Countdown { until: now + COUNTDOWN });
            self.set_light(Light::On, now);
            self.last_activity = now;
        }
    }

    pub fn toast(&mut self, msg: impl Into<String>, error: bool, now: Instant) {
        self.toast = Some((msg.into(), error, now + if error { TOAST_ERROR } else { TOAST }));
        self.dirty = true;
    }

    fn set_light(&mut self, l: Light, now: Instant) {
        if self.light != l {
            self.light = l;
            self.light_since = now;
            self.dirty = true;
        }
    }

    /// A change the inotify watcher saw.
    pub fn on_change(&mut self, change: Change, now: Instant) {
        match change {
            Change::Apps => self.rescan(),
            Change::Status(id) => {
                let line = self.dirs.as_ref().and_then(|d| status::read_line(&d.status.join(&id)));
                let old = match line {
                    Some(l) => self.lines.insert(id.clone(), l),
                    None => self.lines.remove(&id),
                };
                if old.as_ref() != self.lines.get(&id) {
                    self.dirty = true;
                }
            }
            Change::Toast(id) => {
                let Some(path) = self.dirs.as_ref().map(|d| d.toast.join(&id)) else { return };
                let msg = status::read_line(&path);
                let _ = std::fs::remove_file(&path);
                if let Some(msg) = msg.filter(|_| self.light != Light::Off) {
                    let name = self.apps.iter().find(|a| a.status_id == id || a.id == id).map_or(id.clone(), |a| a.name.clone());
                    self.toast(format!("{name}: {msg}"), false, now);
                }
            }
        }
    }

    /// When [`tick`](Self::tick) has something to do next; None while the screen is off.
    pub fn next_deadline(&self, now: Instant) -> Option<Instant> {
        let mut d: Vec<Instant> = Vec::new();
        if let Some((_, _, until)) = &self.toast {
            d.push(*until);
        }
        if let Some(Screen::Countdown { until }) = self.stack.last() {
            let left = until.saturating_duration_since(now);
            let frac = Duration::from_nanos((left.as_nanos() % 1_000_000_000) as u64);
            d.push(now + if frac.is_zero() { left.min(Duration::from_secs(1)) } else { frac });
        }
        match self.light {
            Light::On => {
                if self.settings.screen_off > 0 && !self.counting() {
                    d.push(self.last_activity + Duration::from_secs(u64::from(self.settings.screen_off)));
                }
                d.push(self.minute_at);
            }
            Light::Dim => {
                d.push(self.light_since + OFF_AFTER_DIM);
                d.push(self.minute_at);
            }
            Light::Off => {}
        }
        d.into_iter().min()
    }

    fn counting(&self) -> bool {
        matches!(self.stack.last(), Some(Screen::Countdown { .. }))
    }

    /// Whatever fell due by `now`: toasts ending, dimming, the clock, the countdown.
    pub fn tick(&mut self, now: Instant) {
        if self.toast.as_ref().is_some_and(|(_, _, until)| now >= *until) {
            self.toast = None;
            self.dirty = true;
        }
        if let Some(&Screen::Countdown { until }) = self.stack.last() {
            self.dirty = true;
            if self.battery.as_ref().is_some_and(|b| b.charging()) {
                self.stack.pop();
            } else if now >= until {
                self.request_power(Power::Off);
            }
        }
        match self.light {
            Light::On if self.settings.screen_off > 0 && !self.counting() && now >= self.last_activity + Duration::from_secs(u64::from(self.settings.screen_off)) => {
                self.set_light(Light::Dim, now);
                self.save_settings();
            }
            Light::Dim if now >= self.light_since + OFF_AFTER_DIM => {
                self.set_light(Light::Off, now);
                self.toast = None;
            }
            _ => {}
        }
        if self.light != Light::Off && now >= self.minute_at {
            self.minute(now);
        }
    }

    fn request_power(&mut self, p: Power) {
        self.save_settings();
        self.help = false;
        self.stack.push(Screen::Stopping(p));
        self.power = Some(p);
        self.dirty = true;
    }

    /// The power command failed: back to where we were.
    pub fn power_failed(&mut self, e: &dyn std::fmt::Display, now: Instant) {
        if matches!(self.stack.last(), Some(Screen::Stopping(_))) {
            self.stack.pop();
        }
        if self.counting() {
            self.stack.pop();
        }
        self.toast(text::power_failed(e), true, now);
    }

    /// How a started app ended, for its toast.
    pub fn app_finished(&mut self, i: usize, outcome: Result<std::process::ExitStatus, std::io::Error>, now: Instant) {
        use std::os::unix::process::ExitStatusExt;
        let name = self.apps.get(i).map_or(String::new(), |a| a.name.clone());
        self.last_activity = now;
        self.set_light(Light::On, now);
        self.refresh_all(now);
        match outcome {
            Err(e) => self.toast(text::could_not_start(&name, &e), true, now),
            Ok(s) => match (s.code(), s.signal()) {
                (Some(0), _) => {}
                (_, Some(sig)) if sig != libc::SIGTERM && sig != libc::SIGINT && sig != libc::SIGHUP => self.toast(text::crashed(&name, sig), true, now),
                (Some(code), _) => self.toast(text::exited(&name, code), true, now),
                _ => {}
            },
        }
    }

    pub fn shot_saved(&mut self, r: std::io::Result<String>, now: Instant) {
        match r {
            Ok(name) => self.toast(text::shot_saved(&name), false, now),
            Err(e) => self.toast(text::shot_failed(&e), true, now),
        }
    }

    pub fn save_settings(&mut self) {
        if !self.settings_dirty {
            return;
        }
        self.settings_dirty = false;
        if let Some(p) = &self.settings_path
            && let Err(e) = self.settings.save(p)
        {
            eprintln!("pupinui: saving {}: {e}", p.display());
        }
    }

    pub fn needs_draw(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn key(&mut self, k: Key, now: Instant) {
        self.last_activity = now;
        if self.light != Light::On {
            self.set_light(Light::On, now);
            return;
        }
        self.dirty = true;
        match k {
            Key::BrightnessUp | Key::BrightnessDown => {
                let step = settings::BRIGHTNESS_STEP;
                let b = self.settings.brightness;
                let b = if k == Key::BrightnessUp { b.saturating_add(step) } else { b.saturating_sub(step) };
                self.settings.brightness = settings::clamp_brightness(b);
                self.settings_dirty = true;
                self.toast(text::brightness(self.settings.brightness), false, now);
                return;
            }
            Key::VolumeUp | Key::VolumeDown | Key::Mute => {
                self.toast(text::VOLUME_COMING, false, now);
                return;
            }
            Key::Screenshot => {
                self.shot = true;
                return;
            }
            _ => {}
        }
        if self.help {
            self.help = false;
            return;
        }
        if k == Key::Help {
            self.help = !matches!(self.stack.last(), Some(Screen::Countdown { .. } | Screen::Stopping(_)));
            return;
        }
        if let Key::Char(d @ '4'..='8') = k {
            let softs = self.softkeys();
            if !softs.is_empty() {
                if let Some(sk) = ui::soft_for(&softs, d) {
                    self.dispatch(sk);
                }
                return;
            }
        }
        self.dispatch(k);
    }

    fn top(&self) -> Screen {
        *self.stack.last().unwrap_or(&Screen::Home)
    }

    fn set_top(&mut self, s: Screen) {
        if let Some(t) = self.stack.last_mut() {
            *t = s;
        }
    }

    fn pop(&mut self) {
        if self.stack.len() > 1 {
            self.stack.pop();
        }
        self.save_settings();
    }

    fn nav(&self, k: Key) -> usize {
        match self.settings.layout {
            Layout::Grid => home::grid_key(self.sel, self.entries.len(), k),
            Layout::Carousel => home::carousel_key(self.sel, self.entries.len(), k),
        }
    }

    fn dispatch(&mut self, k: Key) {
        match self.top() {
            Screen::Home => self.home_key(k),
            Screen::Settings { sel } => {
                let k = k.letter_arrows();
                match k {
                    Key::Up | Key::Down => self.set_top(Screen::Settings { sel: cycle(sel, CATEGORIES.len(), k == Key::Down) }),
                    Key::Enter | Key::Right => self.stack.push(Screen::Page { page: CATEGORIES[sel.min(CATEGORIES.len() - 1)].1, sel: 0 }),
                    Key::Esc | Key::Left => self.pop(),
                    _ => {}
                }
            }
            Screen::Page { page, sel } => self.page_key(page, sel, k.letter_arrows()),
            Screen::Countdown { .. } | Screen::Stopping(_) => {}
        }
    }

    fn home_key(&mut self, k: Key) {
        let n = self.entries.len();
        if let Some(saved) = self.moving.clone() {
            match k {
                Key::Up | Key::Down | Key::Left | Key::Right => {
                    let to = self.nav(k);
                    let mut order: Vec<String> = self.entries.iter().map(|e| e.id.clone()).collect();
                    home::move_entry(&mut order, self.sel, to);
                    self.set_entries(&order);
                    self.sel = to;
                }
                Key::Enter | MOVE_KEY => {
                    self.moving = None;
                    self.settings.order = self.entries.iter().map(|e| e.id.clone()).collect();
                    self.settings_dirty = true;
                    self.save_settings();
                }
                Key::Esc => {
                    self.moving = None;
                    self.set_entries(&saved);
                }
                _ => {}
            }
            return;
        }
        match k {
            Key::Up | Key::Down | Key::Left | Key::Right => {
                self.prefix.clear();
                self.sel = self.nav(k);
            }
            Key::Enter => {
                self.prefix.clear();
                if let Some(e) = self.entries.get(self.sel) {
                    match e.target {
                        Target::Settings => self.stack.push(Screen::Settings { sel: 0 }),
                        Target::Terminal => self.stack.push(Screen::Page { page: Page::Coming(text::TERMINAL), sel: 0 }),
                        Target::App(i) => {
                            self.save_settings();
                            self.launch = Some(i);
                        }
                    }
                }
            }
            MOVE_KEY if n > 1 => {
                self.prefix.clear();
                self.moving = Some(self.entries.iter().map(|e| e.id.clone()).collect());
            }
            Key::Esc if !self.prefix.is_empty() => self.prefix.clear(),
            Key::Esc => self.stack.push(Screen::Page { page: Page::Power, sel: 0 }),
            Key::Back => {
                self.prefix.pop();
                self.jump();
            }
            Key::Char(c) if c.is_alphanumeric() || (c == ' ' && !self.prefix.is_empty()) => {
                let mut p = self.prefix.clone();
                p.push(c);
                let names: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
                if let Some(i) = home::jump(&names, &p) {
                    self.prefix = p;
                    self.sel = i;
                }
            }
            _ => {}
        }
    }

    fn jump(&mut self) {
        let names: Vec<&str> = self.entries.iter().map(|e| e.name.as_str()).collect();
        if let Some(i) = home::jump(&names, &self.prefix) {
            self.sel = i;
        }
    }

    fn page_key(&mut self, page: Page, sel: usize, k: Key) {
        let rows = match page {
            Page::Display => DISPLAY_OPTS.len(),
            Page::Power => 2,
            _ => 0,
        };
        match k {
            Key::Esc => return self.pop(),
            Key::Left if rows == 0 || page == Page::Power => return self.pop(),
            Key::Enter if rows == 0 => return self.pop(),
            Key::Up | Key::Down if rows > 0 => return self.set_top(Screen::Page { page, sel: cycle(sel, rows, k == Key::Down) }),
            _ => {}
        }
        match page {
            Page::Display if matches!(k, Key::Left | Key::Right | Key::Enter) => {
                let fwd = k != Key::Left;
                let s = &mut self.settings;
                match sel {
                    0 => s.theme = cycle(s.theme, THEMES.len(), fwd),
                    1 => s.layout = if s.layout == Layout::Grid { Layout::Carousel } else { Layout::Grid },
                    2 => {
                        let b = if fwd { s.brightness.saturating_add(settings::BRIGHTNESS_STEP) } else { s.brightness.saturating_sub(settings::BRIGHTNESS_STEP) };
                        s.brightness = settings::clamp_brightness(b);
                    }
                    _ => {
                        let i = settings::SCREEN_OFF.iter().position(|v| *v == s.screen_off).unwrap_or(2);
                        s.screen_off = settings::SCREEN_OFF[cycle(i, settings::SCREEN_OFF.len(), fwd)];
                    }
                }
                self.settings_dirty = true;
            }
            Page::Power if matches!(k, Key::Enter | Key::Right) => {
                self.request_power(if sel == 0 { Power::Off } else { Power::Reboot });
            }
            _ => {}
        }
    }

    pub fn softkeys(&self) -> Vec<Soft> {
        if self.help {
            return vec![soft("Close", Key::Esc)];
        }
        match self.top() {
            Screen::Home if self.moving.is_some() => vec![soft(text::CANCEL, Key::Esc), soft(text::DONE, Key::Enter)],
            Screen::Home => vec![soft(text::KEYS, Key::Help), soft(text::MOVE, MOVE_KEY), soft(text::OPEN, Key::Enter)],
            Screen::Settings { .. } => vec![BACK, soft(text::OPEN, Key::Enter)],
            Screen::Page { page: Page::Display, .. } => vec![BACK, soft(text::CHANGE, Key::Right)],
            Screen::Page { page: Page::Power, sel } => vec![BACK, danger(if sel == 0 { text::POWER_OFF } else { text::REBOOT }, Key::Enter)],
            Screen::Page { .. } => vec![BACK],
            Screen::Countdown { .. } | Screen::Stopping(_) => vec![],
        }
    }

    fn help_keys(&self) -> Vec<(&'static str, &'static str)> {
        let mut keys = match self.top() {
            Screen::Home => vec![("←↑↓→", text::HELP_MOVE), ("ENT 7-8", text::HELP_OPEN), ("a-z", text::HELP_TYPE), ("6", text::HELP_REORDER), ("ESC", text::HELP_POWER)],
            Screen::Page { page: Page::Display, .. } => vec![("↑↓", text::HELP_MOVE), ("← → 7-8", text::HELP_CHANGE), ("ESC 4-5", text::HELP_BACK)],
            _ => vec![("↑↓", text::HELP_MOVE), ("ENT", text::HELP_OPEN), ("ESC 4-5", text::HELP_BACK)],
        };
        keys.extend([("Fn+U Fn+I", text::HELP_BRIGHT), ("Fn+J", text::HELP_SHOT), ("Fn+H", text::HELP_KEYS)]);
        keys
    }

    fn status(&self) -> Status<'_> {
        Status { clock: Some(&self.clock), wifi: matches!(self.wifi, Wifi::Connected(_)), bt: matches!(self.bt, Bt::Connected(_)), page: None }
    }

    fn bar(&self, c: &mut Canvas, crumbs: &[&str]) {
        ui::status_bar(c, self.theme(), crumbs, &self.status());
    }

    pub fn draw(&self, c: &mut Canvas) {
        let th = self.theme();
        if self.help {
            ui::help_screen(c, th, &self.help_keys());
        } else {
            match self.top() {
                Screen::Home => self.draw_home(c, th),
                Screen::Settings { sel } => self.draw_settings(c, th, sel),
                Screen::Page { page, sel } => self.draw_page(c, th, page, sel),
                Screen::Countdown { until } => self.draw_countdown(c, th, until),
                Screen::Stopping(p) => {
                    self.bar(c, &[text::POWER]);
                    ui::center_line(c, IN_Y + IN_H / 2 - CELL_H / 2, if p == Power::Off { text::POWERING_OFF } else { text::REBOOTING }, th.text);
                }
            }
            let softs = self.softkeys();
            if !softs.is_empty() {
                ui::softkey_bar(c, th, &softs);
            }
        }
        if let Some((msg, error, _)) = &self.toast {
            ui::toast(c, th, msg, *error);
        }
    }

    fn settings_line(&self) -> String {
        let net = match &self.wifi {
            Wifi::Connected(s) => s.clone(),
            _ => text::OFFLINE.into(),
        };
        match &self.battery {
            Some(b) => format!("{}% {net}", b.pct),
            None => net,
        }
    }

    fn icon(&self, path: &std::path::Path) -> Option<Image> {
        self.icons.borrow_mut().entry(path.to_path_buf()).or_insert_with(|| Image::load(path).ok().map(|i| i.fit(ICON))).clone()
    }

    fn draw_home(&self, c: &mut Canvas, th: &Theme) {
        let carousel = self.settings.layout == Layout::Carousel;
        let lines: Vec<(String, bool)> = self
            .entries
            .iter()
            .map(|e| match e.target {
                Target::Settings => (self.settings_line(), true),
                Target::Terminal => (text::COMING.to_string(), false),
                Target::App(i) => {
                    let a = &self.apps[i];
                    match self.lines.get(&a.status_id) {
                        Some(l) => (l.clone(), true),
                        None => (a.comment.clone(), false),
                    }
                }
            })
            .collect();
        let icons: Vec<Option<Image>> = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let near = carousel && (i == self.sel);
                match e.target {
                    _ if !near => None,
                    Target::Settings => Some(self.builtin_icons[0].clone()),
                    Target::Terminal => Some(self.builtin_icons[1].clone()),
                    Target::App(a) => self.apps[a].icon.as_ref().and_then(|p| self.icon(p)),
                }
            })
            .collect();
        let tiles: Vec<Tile> = self
            .entries
            .iter()
            .zip(&lines)
            .zip(&icons)
            .map(|((e, (line, live)), icon)| Tile {
                name: &e.name,
                line,
                line_live: *live,
                badge: None,
                icon: icon.as_ref().filter(|i| i.w > 0),
                tint: matches!(e.target, Target::Settings | Target::Terminal),
            })
            .collect();
        let n = self.entries.len();
        let page = if carousel { (self.sel, n) } else { (self.sel / home::PER_PAGE, home::pages(n)) };
        let typed = format!("{}_", self.prefix);
        let crumbs: Vec<&str> = if self.moving.is_some() {
            vec![text::PRODUCT, text::MOVE]
        } else if !self.prefix.is_empty() {
            vec![text::PRODUCT, &typed]
        } else {
            vec![text::PRODUCT]
        };
        ui::status_bar(c, th, &crumbs, &Status { page: Some(page), ..self.status() });
        let f = &fonts().s;
        c.fill(PAD, 0, f.width(text::PRODUCT), CELL_H, th.bar);
        f.draw(c, PAD, 0, text::PRODUCT, th.accent);
        if carousel {
            home::draw_carousel(c, th, &tiles, self.sel, self.moving.is_some());
        } else {
            home::draw_grid(c, th, &tiles, self.sel, self.moving.is_some());
        }
    }

    fn category_detail(&self, page: Page) -> (String, Tone) {
        match page {
            Page::Display => (self.theme().name.into(), Tone::Dim),
            Page::Battery => (self.battery.as_ref().map(|b| format!("{}%", b.pct)).unwrap_or_default(), Tone::Live),
            Page::Power => (String::new(), Tone::Dim),
            Page::About => (concat!("v", env!("CARGO_PKG_VERSION")).into(), Tone::Dim),
            Page::Coming(_) => (text::COMING.into(), Tone::Dim),
        }
    }

    fn draw_settings(&self, c: &mut Canvas, th: &Theme, sel: usize) {
        self.bar(c, &[text::SETTINGS]);
        let details: Vec<(String, Tone)> = CATEGORIES.iter().map(|(_, p)| self.category_detail(*p)).collect();
        let rows: Vec<Row> = CATEGORIES.iter().zip(&details).map(|((name, _), (d, t))| Row { label: name, right: d, right_tone: *t }).collect();
        ui::page_list(c, th, &rows, sel);
    }

    fn display_value(&self, i: usize) -> String {
        let s = &self.settings;
        match i {
            0 => self.theme().name.into(),
            1 => (if s.layout == Layout::Grid { text::GRID } else { text::CAROUSEL }).into(),
            2 => format!("{}%", s.brightness),
            _ => match s.screen_off {
                0 => text::NEVER.into(),
                v if v % 60 == 0 => format!("{} min", v / 60),
                v => format!("{v} s"),
            },
        }
    }

    fn draw_page(&self, c: &mut Canvas, th: &Theme, page: Page, sel: usize) {
        let f = &fonts().s;
        let name = CATEGORIES.iter().find(|(_, p)| *p == page).map_or(text::TERMINAL, |(n, _)| n);
        let crumbs: Vec<&str> = if page == Page::Coming(text::TERMINAL) { vec![text::TERMINAL] } else { vec![text::SETTINGS, name] };
        self.bar(c, &crumbs);
        match page {
            Page::Display => {
                let values: Vec<String> = (0..DISPLAY_OPTS.len()).map(|i| format!("← {} →", self.display_value(i))).collect();
                let rows: Vec<Row> = DISPLAY_OPTS.iter().zip(&values).map(|((l, _), v)| Row { label: l, right: v, right_tone: Tone::Live }).collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, (IN_H / CELL_H - 2) as usize, &rows, sel);
                f.draw(c, IN_X, IN_Y + IN_H - CELL_H, DISPLAY_OPTS[sel.min(DISPLAY_OPTS.len() - 1)].1, th.dim);
            }
            Page::Power => {
                let rows = [Row { label: text::POWER_OFF, right: "", right_tone: Tone::Dim }, Row { label: text::REBOOT, right: "", right_tone: Tone::Dim }];
                ui::list(c, th, IN_X, IN_Y, IN_W, 2, &rows, sel);
            }
            Page::Battery => match &self.battery {
                None => ui::message(c, th, IN_Y, text::NO_BATTERY, &[]),
                Some(b) => {
                    let mut rows = vec![(text::LEVEL, format!("{}%", b.pct)), (text::STATE, b.status.clone())];
                    if let Some(v) = b.voltage_mv {
                        rows.push((text::VOLTAGE, format!("{}.{:02} V", v / 1000, v % 1000 / 10)));
                    }
                    if let Some(i) = b.current_ma {
                        rows.push((text::CURRENT, format!("{i} mA")));
                    }
                    if let Some(t) = b.temp_c10 {
                        rows.push((text::TEMPERATURE, format!("{}.{} °C", t / 10, (t % 10).abs())));
                    }
                    if let Some(n) = b.cycles {
                        rows.push((text::CYCLES, n.to_string()));
                    }
                    let rows: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
                    ui::fields(c, th, IN_Y, 14 * ui::CELL_W, &rows);
                }
            },
            Page::About => {
                let a = &self.about;
                let date = clock::date(&clock::now(), &clock::time_locale());
                let rows = [
                    (text::VERSION, concat!("pupinUI ", env!("CARGO_PKG_VERSION"))),
                    (text::DEVICE, a.model.as_str()),
                    (text::KERNEL, a.kernel.as_str()),
                    (text::DATE, date.as_str()),
                    (text::MEMORY, a.mem_free.as_str()),
                    (text::DISK, a.disk_free.as_str()),
                    (text::UPTIME, a.uptime.as_str()),
                ];
                let rows: Vec<(&str, String)> = rows.iter().map(|(k, v)| (*k, ui::fit_chars(v, 28))).collect();
                let rows: Vec<(&str, &str)> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
                ui::fields(c, th, IN_Y, 11 * ui::CELL_W, &rows);
            }
            Page::Coming(what) => {
                let now = match what {
                    text::WIFI => Some(match &self.wifi {
                        Wifi::Connected(s) => text::wifi_connected(s),
                        Wifi::On => text::WIFI_ON.into(),
                        Wifi::Off => text::WIFI_OFF.into(),
                        Wifi::None => text::WIFI_NONE.into(),
                    }),
                    text::BLUETOOTH => Some(match &self.bt {
                        Bt::Connected(n) => text::bt_connected(*n),
                        Bt::On => text::BT_ON.into(),
                        Bt::Off => text::BT_OFF.into(),
                        Bt::None => text::BT_NONE.into(),
                    }),
                    _ => None,
                };
                let title = text::status_coming(what);
                let body: Vec<&str> = now.as_deref().into_iter().chain([text::COMING_BODY]).collect();
                ui::message(c, th, IN_Y, &title, &body);
            }
        }
    }

    fn draw_countdown(&self, c: &mut Canvas, th: &Theme, until: Instant) {
        self.bar(c, &[text::POWER]);
        let left = until.saturating_duration_since(Instant::now()).as_secs_f32().ceil() as u64;
        ui::center_line(c, IN_Y + 4, text::LOW_BATTERY_TITLE, th.tx);
        let big = &fonts().l;
        let n = left.to_string();
        big.draw(c, (W - big.width(&n)) / 2, IN_Y + 28, &n, th.hero);
        ui::center_line(c, IN_Y + 70, &text::power_off_in(left), th.text);
        ui::center_line(c, IN_Y + 70 + CELL_H, text::LOW_BATTERY_BODY, th.dim);
    }

    /// The screen as text for the debug bridge.
    pub fn text_dump(&self, c: &Canvas) -> String {
        c.text_dump(self.theme().sel_bg)
    }
}

const CATEGORIES: [(&str, Page); 8] = [
    (text::DISPLAY, Page::Display),
    (text::BATTERY, Page::Battery),
    (text::POWER, Page::Power),
    (text::ABOUT, Page::About),
    (text::WIFI, Page::Coming(text::WIFI)),
    (text::BLUETOOTH, Page::Coming(text::BLUETOOTH)),
    (text::SOUND, Page::Coming(text::SOUND)),
    (text::UPDATES, Page::Coming(text::UPDATES)),
];

const DISPLAY_OPTS: [(&str, &str); 4] = [
    (text::THEME, text::NOTE_THEME),
    (text::HOME_LAYOUT, text::NOTE_LAYOUT),
    (text::BRIGHTNESS, text::NOTE_BRIGHTNESS),
    (text::SCREEN_OFF, text::NOTE_SCREEN_OFF),
];

fn cycle(i: usize, n: usize, forward: bool) -> usize {
    match n {
        0 => 0,
        _ if forward => (i.min(n - 1) + 1) % n,
        _ => (i.min(n - 1) + n - 1) % n,
    }
}

/// Saves `c` as `~/Pictures/pupinui/pupinui-<date>-<time>.png`; returns the file name.
pub fn save_screenshot(c: &Canvas) -> std::io::Result<String> {
    let home = std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("no HOME"))?;
    let dir = PathBuf::from(home).join("Pictures/pupinui");
    std::fs::create_dir_all(&dir)?;
    let t = clock::now();
    let name = format!("pupinui-{}{:02}{:02}-{:02}{:02}{:02}.png", t.year, t.month, t.day, t.hour, t.min, t.sec);
    pupin_ui::image::save_png(c, &dir.join(&name))?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::rc::Rc;

    struct T {
        app: App,
        probe: Rc<RefCell<FakeProbe>>,
        root: PathBuf,
        t0: Instant,
    }

    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn setup(tag: &str, apps: &[&str]) -> T {
        let root = std::env::temp_dir().join(format!("pupinui-app-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let appdir = root.join("apps");
        std::fs::create_dir_all(&appdir).unwrap();
        for (i, name) in apps.iter().enumerate() {
            let id = name.to_lowercase().replace(' ', "-");
            let p = appdir.join(format!("{id}.desktop"));
            std::fs::write(&p, format!("[Desktop Entry]\nName={name}\nComment=about {name}\nExec=true\n")).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1000 + i as u64)).unwrap();
        }
        let dirs = Dirs::under(&root.join("run"));
        dirs.create().unwrap();
        let probe = Rc::new(RefCell::new(FakeProbe::default()));
        let t0 = Instant::now();
        let cfg = Config {
            settings: Settings::default(),
            settings_path: Some(root.join("settings.txt")),
            sources: vec![Source::native(&appdir)],
            dirs: Some(dirs),
            probe: Box::new(probe.clone()),
        };
        T { app: App::new(cfg, t0), probe, root, t0 }
    }

    fn names(app: &App) -> Vec<&str> {
        app.entries.iter().map(|e| e.name.as_str()).collect()
    }

    fn screen_text(app: &App) -> String {
        let mut c = Canvas::new();
        app.draw(&mut c);
        app.text_dump(&c)
    }

    #[test]
    fn home_starts_with_settings_and_terminal_then_apps_in_install_order() {
        let t = setup("order", &["Zeta", "Alpha", "Mid"]);
        assert_eq!(names(&t.app), ["Settings", "Terminal", "Zeta", "Alpha", "Mid"]);
        let saved = std::fs::read_to_string(t.root.join("settings.txt")).unwrap();
        assert!(saved.contains("order: :settings,:terminal,zeta,alpha,mid"), "{saved}");
        assert!(saved.contains("theme: Console") && saved.contains("home: grid"));
    }

    #[test]
    fn arrows_page_through_the_grid_and_enter_launches() {
        let mut t = setup("grid", &["A1", "A2", "A3", "A4", "A5", "A6"]);
        let now = t.t0;
        for _ in 0..2 {
            t.app.key(Key::Right, now);
        }
        assert_eq!(t.app.sel, 2);
        t.app.key(Key::Right, now);
        assert_eq!(t.app.sel, 6, "past the edge: page 2");
        let text = screen_text(&t.app);
        assert!(text.contains("A5") && !text.contains("A1"), "{text}");
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.launch.take().map(|i| t.app.apps[i].name.clone()).as_deref(), Some("A5"));
        t.app.key(Key::Left, now);
        assert_eq!(t.app.sel, 2);
    }

    #[test]
    fn carousel_shows_one_entry_and_its_neighbours() {
        let mut t = setup("carousel", &["Radio", "Notes"]);
        t.app.settings.layout = Layout::Carousel;
        t.app.key(Key::Left, t.t0);
        assert_eq!(t.app.sel, 3);
        let text = screen_text(&t.app);
        assert!(text.contains("Notes") && text.contains("Radio") && text.contains("Settin"), "{text}");
    }

    #[test]
    fn typing_jumps_and_esc_clears() {
        let mut t = setup("jump", &["Pulse", "Rec", "RF Heatmap"]);
        let now = t.t0;
        t.app.key(Key::Char('r'), now);
        assert_eq!(t.app.entries[t.app.sel].name, "Rec");
        t.app.key(Key::Char('f'), now);
        assert_eq!(t.app.entries[t.app.sel].name, "RF Heatmap", "f types, it is not an arrow on Home");
        t.app.key(Key::Char('q'), now);
        assert_eq!(t.app.prefix, "rf", "a letter that matches nothing is ignored");
        assert!(screen_text(&t.app).contains("rf_"));
        t.app.key(Key::Esc, now);
        assert!(t.app.prefix.is_empty());
        assert_eq!(t.app.top(), Screen::Home);
        t.app.key(Key::Esc, now);
        assert_eq!(t.app.top(), Screen::Page { page: Page::Power, sel: 0 }, "Esc on Home opens the power menu");
    }

    #[test]
    fn move_rearranges_and_persists_and_cancel_restores() {
        let mut t = setup("move", &["A", "B"]);
        let now = t.t0;
        t.app.key(Key::Char('6'), now);
        assert!(t.app.moving.is_some());
        t.app.key(Key::Right, now);
        t.app.key(Key::Right, now);
        t.app.key(Key::Enter, now);
        assert_eq!(names(&t.app), ["Terminal", "A", "Settings", "B"]);
        assert!(std::fs::read_to_string(t.root.join("settings.txt")).unwrap().contains("order: :terminal,a,:settings,b"));
        t.app.key(Key::Char('6'), now);
        t.app.key(Key::Left, now);
        t.app.key(Key::Esc, now);
        assert_eq!(names(&t.app), ["Terminal", "A", "Settings", "B"]);
    }

    #[test]
    fn the_screen_dims_then_goes_off_and_the_waking_key_is_swallowed() {
        let mut t = setup("light", &["A"]);
        let t0 = t.t0;
        t.app.settings.screen_off = 30;
        assert_eq!(t.app.backlight(), 60);
        t.app.tick(t0 + Duration::from_secs(29));
        assert_eq!(t.app.light, Light::On);
        assert_eq!(t.app.next_deadline(t0 + Duration::from_secs(29)).map(|d| d <= t0 + Duration::from_secs(30)), Some(true));
        t.app.tick(t0 + Duration::from_secs(30));
        assert_eq!((t.app.light, t.app.backlight()), (Light::Dim, DIM_PCT));
        t.app.tick(t0 + Duration::from_secs(40));
        assert_eq!((t.app.light, t.app.backlight()), (Light::Off, 0));
        assert_eq!(t.app.next_deadline(t0 + Duration::from_secs(40)), None, "nothing is scheduled while off");
        t.app.key(Key::Right, t0 + Duration::from_secs(100));
        assert_eq!(t.app.light, Light::On);
        assert_eq!(t.app.sel, 0, "the waking key does nothing else");
        t.app.tick(t0 + Duration::from_secs(129));
        t.app.tick(t0 + Duration::from_secs(130));
        t.app.key(Key::Enter, t0 + Duration::from_secs(131));
        assert_eq!(t.app.light, Light::On);
        assert_eq!(t.app.top(), Screen::Home, "a key while dimmed only brightens");
    }

    #[test]
    fn low_battery_warns_and_empty_counts_down_to_power_off() {
        let mut t = setup("battery", &[]);
        let t0 = t.t0;
        t.probe.borrow_mut().battery = Some(Battery { pct: 14, status: "Discharging".into(), ..Default::default() });
        t.app.battery_check(t0);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("14%")));
        t.app.tick(t0 + Duration::from_secs(60));
        t.app.toast = None;
        t.app.battery_check(t0 + Duration::from_secs(61));
        assert!(t.app.toast.is_none(), "warned once");
        t.app.light = Light::Off;
        t.probe.borrow_mut().battery = Some(Battery { pct: 3, status: "Discharging".into(), ..Default::default() });
        let t1 = t0 + Duration::from_secs(100);
        t.app.battery_check(t1);
        assert_eq!(t.app.light, Light::On, "the countdown turns the screen on");
        assert!(screen_text(&t.app).contains("Power off in"));
        t.app.key(Key::Esc, t1);
        t.app.tick(t1 + Duration::from_secs(9));
        assert_eq!(t.app.power, None);
        t.app.tick(t1 + COUNTDOWN);
        assert_eq!(t.app.power, Some(Power::Off));
    }

    #[test]
    fn plugging_in_cancels_the_countdown() {
        let mut t = setup("charge", &[]);
        t.probe.borrow_mut().battery = Some(Battery { pct: 2, status: "Discharging".into(), ..Default::default() });
        t.app.battery_check(t.t0);
        assert!(t.app.counting());
        t.probe.borrow_mut().battery = Some(Battery { pct: 2, status: "Charging".into(), ..Default::default() });
        t.app.battery_check(t.t0);
        t.app.tick(t.t0 + Duration::from_secs(1));
        assert!(!t.app.counting());
        assert_eq!(t.app.power, None);
    }

    #[test]
    fn status_lines_and_toasts_from_files() {
        let mut t = setup("status", &["Radio"]);
        let dirs = t.app.dirs.clone().unwrap();
        std::fs::write(dirs.status.join("radio"), "FM 101.1\n").unwrap();
        t.app.on_change(Change::Status("radio".into()), t.t0);
        assert!(screen_text(&t.app).contains("FM 101.1"));
        std::fs::remove_file(dirs.status.join("radio")).unwrap();
        t.app.on_change(Change::Status("radio".into()), t.t0);
        assert!(screen_text(&t.app).contains("about Radio"), "the comment comes back");
        std::fs::write(dirs.toast.join("radio"), "Recording saved").unwrap();
        t.app.on_change(Change::Toast("radio".into()), t.t0);
        assert!(screen_text(&t.app).contains("Radio: Recording saved"));
        assert!(!dirs.toast.join("radio").exists(), "a toast is shown once");
        t.app.light = Light::Off;
        std::fs::write(dirs.toast.join("radio"), "late").unwrap();
        t.app.toast = None;
        t.app.on_change(Change::Toast("radio".into()), t.t0);
        assert!(t.app.toast.is_none(), "nothing shows on a dark screen");
    }

    #[test]
    fn display_settings_change_with_arrows_and_save_on_leaving() {
        let mut t = setup("display", &[]);
        let now = t.t0;
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.top(), Screen::Settings { sel: 0 });
        t.app.key(Key::Enter, now);
        t.app.key(Key::Right, now);
        assert_eq!(t.app.theme().name, "Instrument");
        t.app.key(Key::Down, now);
        t.app.key(Key::Char('8'), now);
        assert_eq!(t.app.settings.layout, Layout::Carousel, "softkey 8 changes the value");
        t.app.key(Key::Char('4'), now);
        let saved = std::fs::read_to_string(t.root.join("settings.txt")).unwrap();
        assert!(saved.contains("theme: Instrument") && saved.contains("home: carousel"), "{saved}");
        t.app.key(Key::BrightnessDown, now);
        assert_eq!(t.app.settings.brightness, 50);
    }

    #[test]
    fn every_screen_draws_inside_the_panel_without_overlaps() {
        let mut t = setup("layout", &["Pulse", "RF Heatmap", "Keyboard Guide", "A", "B", "C"]);
        let now = t.t0;
        let walks: &[&[Key]] = &[
            &[],
            &[Key::Help],
            &[Key::Enter],
            &[Key::Enter, Key::Enter],
            &[Key::Enter, Key::Down, Key::Enter],
            &[Key::Enter, Key::Down, Key::Down, Key::Enter],
            &[Key::Enter, Key::Down, Key::Down, Key::Down, Key::Enter],
            &[Key::Enter, Key::Up, Key::Enter],
            &[Key::Right, Key::Enter],
            &[Key::Esc],
            &[Key::Char('6'), Key::Right],
        ];
        for (theme, th) in THEMES.iter().enumerate() {
            for layout in [Layout::Grid, Layout::Carousel] {
                for walk in walks {
                    t.app.stack = vec![Screen::Home];
                    t.app.help = false;
                    t.app.moving = None;
                    t.app.sel = 0;
                    t.app.settings.theme = theme;
                    t.app.settings.layout = layout;
                    for k in *walk {
                        t.app.key(*k, now);
                    }
                    let mut c = Canvas::new();
                    t.app.draw(&mut c);
                    let problems = c.layout_problems();
                    assert!(problems.is_empty(), "{walk:?} {layout:?} {}: {problems:?}\n{}", th.name, t.app.text_dump(&c));
                }
            }
        }
    }
}
