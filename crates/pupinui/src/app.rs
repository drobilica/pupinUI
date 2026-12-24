//! pupinUI's screens and state, independent of the panel: keys and time go in, a frame and
//! requests (launch an app, power off, take a screenshot) come out.

use crate::adb::{self, Adb};
use crate::home::{self, Tile};
use crate::probes::{About, Bt, Wifi};
use crate::registry::{self, Source};
use crate::settings::{self, Layout, Settings};
use crate::status::{self, Change, Dirs};
use crate::updates::{self, Updates};
use crate::history;
use crate::jobs::{Wake, Worker};
use crate::{clock, text};
use pupin_gfx::font::fonts;
use pupin_gfx::gfx::{Canvas, Rgb, W};
use pupin_gfx::image::Image;
use crate::display_link::{DisplayNews, DisplaySettings};
use crate::power_link::PowerNews;
use crate::bt_link::BtNews;
use crate::sound_link::SoundNews;
use pupin_engine::api::sound::{self as sound_api, Op as SoundOp};
use crate::wifi_link::WifiNews;
use pupin_engine::api::bluetooth::{self as bt_api, Job as BtJob, Op as BtOp, PromptKind};
use pupin_engine::api::wifi::{self as wifi_api, Job as WifiJob, Op as WifiOp};
use pupin_engine::api::display::{self as display_api, Op as DisplayOp, SetBrightness, SetScreenOff, SetTheme};
use pupin_engine::api::power::{Battery, Shutdown, State as PowerState};
use pupin_gfx::theme::{THEMES, Theme};
use pupin_gfx::ui::{self, BACK, CELL_H, IN_H, IN_W, IN_X, IN_Y, PAD, Row, Soft, Status, Tone, danger, soft};
use pupin_gfx::Key;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

mod selftest;
mod terminal;

pub const OFF_AFTER_DIM: Duration = Duration::from_secs(10);
/// Volume changes sent ahead of the engine's answer; a held key waits beyond this, well below
/// the engine's own queue limit.
const SOUND_AHEAD: usize = 4;
/// Settings pages that are clients of an engine need this package.
const ENGINES_PACKAGE: &str = "pupinos-system";
/// Device names kept for toasts before the list starts over.
const MAX_NAMES: usize = 256;
/// The Wi-Fi engine's idle-off time until it has said otherwise.
const DEFAULT_WIFI_IDLE: u32 = 1800;
pub const TOAST: Duration = Duration::from_secs(2);
pub const DOUBLE_ESC: Duration = Duration::from_millis(400);
pub const TOAST_ERROR: Duration = Duration::from_secs(4);
pub const COUNTDOWN: Duration = Duration::from_secs(10);
/// How often the Updates page reads the helper's state while apt runs.
const UPD_POLL: Duration = Duration::from_secs(1);
/// Still running this long after asking for power off: it did not happen. The power engine
/// itself gives up sooner; this is for an engine that went away.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(150);
const MOVE_KEY: Key = Key::Char('\u{10}');
const ONCE_KEY: Key = Key::Char('\u{11}');
const ALWAYS_KEY: Key = Key::Char('\u{12}');
const SCAN_KEY: Key = Key::Char('\u{13}');
const FORGET_KEY: Key = Key::Char('\u{14}');
const PROMPT_CHOICES: usize = 3;
const PROMPT_DENY: usize = 2;
const ICON: usize = 64;
const UNLOCK_TAPS: u8 = 3;
const UNLOCK_TAPS_WITHIN: Duration = Duration::from_millis(1500);
const POWER_ROWS: [&str; 3] = [text::LOCK, text::POWER_OFF, text::REBOOT];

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
    Developer,
    Computers,
    DisableUsb,
    Revoke(usize),
    Updates,
    Sound,
    Wifi,
    WifiPassword,
    WifiForget,
    Bluetooth,
    BtForget,
    Ports,
    Reset,
    Coming(&'static str),
    /// The tool behind the page is not installed.
    Missing(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum UpdAction {
    Check,
    Install,
    Reboot,
    Restart,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Screen {
    Home,
    Settings { sel: usize },
    Page { page: Page, sel: usize },
    Countdown { until: Instant },
    Stopping { power: Power, since: Instant },
    Locked,
    Terminal,
    SelfTest,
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
    fn about(&self) -> About;
}

pub struct RealProbe;

impl Probe for RealProbe {
    fn about(&self) -> About {
        crate::probes::about()
    }
}

/// Fixed answers for the simulator and tests.
#[derive(Clone)]
#[cfg(any(test, feature = "sim"))]
pub struct FakeProbe;

#[cfg(any(test, feature = "sim"))]
impl Probe for FakeProbe {
    fn about(&self) -> About {
        About { model: "Simulator".into(), kernel: "6.18.39".into(), mem_free: "259 MB of 446 MB".into(), disk_free: "21 GB of 29 GB".into(), uptime: "1h 6m".into() }
    }
}

/// What the power engine says about a typical battery, for the simulator and tests.
#[cfg(any(test, feature = "sim"))]
pub fn sample_power() -> PowerState {
    let battery = Battery { pct: 66, status: "Discharging".into(), voltage_mv: Some(3850), current_ma: Some(-210), temp_c10: Some(312), cycles: Some(6), supply_online: false };
    PowerState { battery: Some(battery), ..Default::default() }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatteryView { Overview, Week, Detail, Health }

pub struct App {
    pub settings: Settings,
    pub display: DisplaySettings,
    /// The display engine's last word, shown again when a change fails.
    display_engine: Option<display_api::State>,
    old_display_sent: bool,
    settings_path: Option<PathBuf>,
    settings_dirty: bool,
    sources: Vec<Source>,
    pub apps: Vec<registry::App>,
    entries: Vec<Entry>,
    sel: usize,
    stack: Vec<Screen>,
    help: bool,
    taps: Option<(Key, u8, Instant)>,
    last_esc: Option<Instant>,
    leds: Option<PathBuf>,
    prefix: String,
    moving: Option<Vec<String>>,
    lines: HashMap<String, String>,
    notices: std::collections::BTreeMap<String, status::Notice>,
    legacy_scan: bool,
    quiet_refresh: bool,
    drew_prompt: bool,
    dirs: Option<Dirs>,
    toast: Option<(String, bool, Instant)>,
    pub light: Light,
    last_activity: Instant,
    light_since: Instant,
    minute_at: Instant,
    clock: String,
    probe: Box<dyn Probe>,
    power_state: Option<PowerState>,
    battery_history: history::History,
    battery_view: BatteryView,
    battery_day: usize,
    wifi: Wifi,
    bt: Bt,
    about: About,
    low_warned: bool,
    /// The empty-battery power off was already asked for; cleared once no longer empty.
    empty_latched: bool,
    in_app: bool,
    adb: Option<Box<dyn Adb>>,
    megalink: Option<Box<dyn crate::megalink::Megalink>>,
    megalink_on: bool,
    ssh: Option<Box<dyn crate::ssh::Ssh>>,
    ssh_on: Option<bool>,
    updates: Option<Box<dyn Updates>>,
    upd: updates::Status,
    upd_poll: Option<Instant>,
    /// The sound engine's state; none before it answered.
    snd: Option<sound_api::State>,
    sound_unreachable: bool,
    /// Calls for the sound engine; the main loop sends them.
    pub sound_calls: Vec<SoundOp>,
    /// A volume key was pressed: the level shows in a toast once the changes settle.
    volume_toast: bool,
    /// Changes sent since the engine last settled; a held key waits beyond a few.
    sound_in_flight: usize,
    /// The Wi-Fi engine's state; none before it answered.
    wlan: Option<wifi_api::State>,
    wlan_err: Option<String>,
    wlan_unreachable: bool,
    /// Calls for the Wi-Fi engine; the main loop sends them.
    pub wifi_calls: Vec<WifiOp>,
    old_wifi_idle_sent: bool,
    /// The network the password or forget page is about.
    wlan_target: Option<wifi_api::Network>,
    password: String,
    /// The Bluetooth engine's state; none before it answered.
    blue: Option<bt_api::State>,
    blue_unreachable: bool,
    /// Names of devices seen, for toasts about ones that have left the list.
    blue_names: HashMap<String, String>,
    /// Calls for the Bluetooth engine; the main loop sends them.
    pub bt_calls: Vec<BtOp>,
    /// The device the forget page is about.
    blue_target: Option<bt_api::Device>,
    /// The code typed for a device being paired that asks for one.
    bt_code: String,
    /// The home screen should end, so that systemd starts the newly installed version.
    pub restart: bool,
    adb_status: adb::Status,
    initial_adb: Option<std::sync::mpsc::Receiver<std::io::Result<adb::Status>>>,
    computers: Vec<adb::Computer>,
    prompts: VecDeque<adb::Prompt>,
    prompt_sel: usize,
    /// Answers for adbd, in the order its prompts came.
    pub adb_replies: Vec<adb::Reply>,
    icons: RefCell<HashMap<PathBuf, Option<Image>>>,
    builtin_icons: [Image; 2],
    term: crate::term::Term,
    dirty: bool,
    /// The id of the app to start now.
    pub launch: Option<String>,
    /// megaLink mirror mode: dimmed, awake, DBG badge, the device's own keys ignored.
    pub mirror: bool,
    pub power: Option<Power>,
    /// Calls for the display engine; the main loop sends them.
    pub display_calls: Vec<DisplayOp>,
    /// Save the frame just drawn as a screenshot.
    pub shot: bool,
    st: Option<selftest::Run>,
    st_jobs: Option<Worker<crate::selftest::Ask, crate::selftest::Reply>>,
    key_positions: bool,
    st_run: u32,
    st_player: bool,
    st_file: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DevRow {
    Usb,
    Approved,
    Megalink,
    WirelessLink,
    Ssh,
}

pub struct Config {
    pub settings: Settings,
    pub settings_path: Option<PathBuf>,
    pub sources: Vec<Source>,
    pub dirs: Option<Dirs>,
    pub probe: Box<dyn Probe>,
    /// USB debugging, offered only with a helper.
    pub adb: Option<Box<dyn Adb>>,
    /// The megaLink switch, offered only with a helper.
    pub megalink: Option<Box<dyn crate::megalink::Megalink>>,
    pub ssh: Option<Box<dyn crate::ssh::Ssh>>,
    /// Settings → Updates, offered only with a helper.
    pub updates: Option<Box<dyn Updates>>,
    /// The LED class folder holding the 5 V output switches.
    pub leds: Option<PathBuf>,
    /// The self-test's sound and IR, and where its results go.
    pub selftest: Option<Box<dyn crate::selftest::Hw>>,
    pub selftest_file: Option<PathBuf>,
    /// The built-in keyboard reports matrix positions; typed keys then light nothing in the self-test.
    pub key_positions: bool,
    /// Wakes the main loop when a background command finishes.
    pub wake: Wake,
}

fn builtin(png: &[u8]) -> Image {
    Image::decode(png).map(|i| i.fit(ICON)).unwrap_or(Image { w: 0, h: 0, rgba: Vec::new() })
}

impl App {
    /// Seven days of made-up history for the simulator.
    #[cfg(feature = "sim")]
    pub fn seed_history(&mut self, now: u64) {
        self.battery_history = history::demo(now);
    }

    #[cfg(target_os = "linux")]
    pub fn load_battery_history(&mut self, state_dir: PathBuf) {
        self.battery_history = history::History::open(state_dir.join("battery-history.txt"));
    }

    #[cfg(target_os = "linux")]
    pub fn save_battery_history(&mut self) {
        self.battery_history.flush();
    }

    pub fn new(cfg: Config, now: Instant) -> App {
        let mut app = App {
            settings: cfg.settings,
            display: DisplaySettings::default(),
            display_engine: None,
            old_display_sent: false,
            settings_path: cfg.settings_path,
            settings_dirty: false,
            sources: cfg.sources,
            apps: Vec::new(),
            entries: Vec::new(),
            sel: 0,
            stack: vec![Screen::Home],
            help: false,
            taps: None,
            last_esc: None,
            leds: cfg.leds,
            prefix: String::new(),
            moving: None,
            lines: HashMap::new(),
            notices: Default::default(),
            legacy_scan: false,
            quiet_refresh: true,
            drew_prompt: false,
            dirs: cfg.dirs,
            toast: None,
            light: Light::On,
            mirror: false,
            last_activity: now,
            light_since: now,
            minute_at: now,
            clock: String::new(),
            probe: cfg.probe,
            power_state: None,
            battery_history: history::History::default(),
            battery_view: BatteryView::Overview,
            battery_day: 6,
            wifi: Wifi::None,
            bt: Bt::None,
            about: About::default(),
            low_warned: false,
            empty_latched: false,
            in_app: false,
            adb: cfg.adb,
            megalink: cfg.megalink,
            megalink_on: false,
            ssh: cfg.ssh,
            ssh_on: None,
            updates: cfg.updates,
            upd: updates::Status::default(),
            upd_poll: None,
            snd: None,
            sound_unreachable: false,
            sound_calls: Vec::new(),
            volume_toast: false,
            sound_in_flight: 0,
            wlan: None,
            wlan_err: None,
            wlan_unreachable: false,
            wifi_calls: Vec::new(),
            old_wifi_idle_sent: false,
            wlan_target: None,
            password: String::new(),
            blue: None,
            blue_unreachable: false,
            blue_names: HashMap::new(),
            bt_code: String::new(),
            bt_calls: Vec::new(),
            blue_target: None,
            restart: false,
            adb_status: adb::Status::default(),
            initial_adb: None,
            computers: Vec::new(),
            prompts: VecDeque::new(),
            prompt_sel: PROMPT_DENY,
            adb_replies: Vec::new(),
            icons: RefCell::new(HashMap::new()),
            term: Default::default(),
            builtin_icons: [builtin(include_bytes!("../assets/icons/settings.png")), builtin(include_bytes!("../assets/icons/terminal.png"))],
            dirty: true,
            launch: None,
            power: None,
            display_calls: Vec::new(),
            shot: false,
            st: None,
            st_player: cfg.selftest.as_ref().is_some_and(|h| h.can_play()),
            st_jobs: cfg.selftest.map(|h| crate::selftest::worker(h, cfg.wake.clone())),
            st_file: cfg.selftest_file,
            key_positions: cfg.key_positions,
            st_run: 0,
        };
        app.refresh_all(now);
        app
    }

    pub fn probe_usb_debugging(&mut self, helper: adb::Helper, wake: Wake) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.initial_adb = Some(rx);
        std::thread::spawn(move || {
            if tx.send(Adb::status(&helper)).is_ok() {
                wake();
            }
        });
    }

    pub fn start_usb_debugging(&mut self) {
        self.adb_refresh(false);
    }

    fn upd_refresh(&mut self, now: Instant) {
        let Some(u) = &self.updates else { return };
        match u.status() {
            Ok(s) => {
                if s != self.upd {
                    self.upd = s;
                    self.dirty = true;
                }
            }
            Err(e) => eprintln!("pupinui: updates status: {e}"),
        }
        self.upd_poll = self.upd.busy().then(|| now + UPD_POLL);
        if let Screen::Page { page: Page::Updates, sel } = self.top() {
            let last = self.upd_actions().len().saturating_sub(1);
            if sel > last {
                self.set_top(Screen::Page { page: Page::Updates, sel: last });
            }
        }
    }

    /// The sound engine's state when it has an output.
    fn snd_available(&self) -> Option<&sound_api::State> {
        self.snd.as_ref().filter(|s| s.available)
    }

    /// `toast`: a volume key asked, so the change ends with a toast.
    fn sound_send(&mut self, op: SoundOp, toast: bool, now: Instant) {
        if self.sound_unreachable {
            if toast {
                self.toast(text::VOLUME_NA, false, now);
            }
            return;
        }
        if !matches!(op, SoundOp::Get(_)) {
            if self.sound_in_flight >= SOUND_AHEAD {
                return;
            }
            self.sound_in_flight += 1;
        }
        self.volume_toast |= toast;
        self.sound_calls.push(op);
    }

    /// News from the sound engine: its state, and changes finishing, asked for here or elsewhere.
    pub fn sound_news(&mut self, news: SoundNews, now: Instant) {
        match news {
            SoundNews::State(s) => {
                let settled = !s.busy;
                if settled {
                    self.sound_in_flight = 0;
                }
                self.snd = Some(s);
                self.sound_unreachable = false;
                if settled
                    && std::mem::take(&mut self.volume_toast)
                    && let Some(s) = self.snd_available()
                {
                    self.toast(text::volume(s.volume, s.muted), false, now);
                }
            }
            SoundNews::Done(d) if !d.error.is_empty() => {
                self.volume_toast = false;
                self.toast(text::sound_failed(&d.error), true, now);
            }
            SoundNews::Done(_) => {}
            SoundNews::Failed(why) => {
                self.volume_toast = false;
                self.sound_in_flight = 0;
                self.toast(text::sound_failed(&why), true, now);
            }
            SoundNews::Unreachable => {
                self.snd = None;
                self.sound_unreachable = true;
                self.volume_toast = false;
                self.sound_in_flight = 0;
            }
        }
        self.dirty = true;
    }

    fn wifi_send(&mut self, op: WifiOp) {
        self.wifi_calls.push(op);
        self.dirty = true;
    }

    /// The Wi-Fi engine's state when it has a device.
    fn wlan_present(&self) -> Option<&wifi_api::State> {
        self.wlan.as_ref().filter(|s| s.present)
    }

    fn wlan_rows(&self) -> usize {
        match self.wlan_present() {
            Some(s) if s.radio => 1 + s.networks.len(),
            Some(_) => 1,
            None => 0,
        }
    }

    /// The network on row `sel` of the Wi-Fi page; row 0 is the on/off switch.
    fn wlan_net(&self, sel: usize) -> Option<&wifi_api::Network> {
        let s = self.wlan_present().filter(|s| s.radio)?;
        s.networks.get(sel.checked_sub(1)?)
    }

    /// What the Wi-Fi engine is doing, while it works.
    fn wlan_doing(&self) -> Option<String> {
        let s = self.wlan.as_ref()?;
        Some(match s.job() {
            WifiJob::Scanning => text::SCANNING.into(),
            WifiJob::TurningOn => text::TURNING_ON.into(),
            WifiJob::TurningOff => text::TURNING_OFF.into(),
            WifiJob::Connecting => text::connecting(&s.job_ssid),
            _ => return None,
        })
    }

    /// News from the Wi-Fi engine: its state, and jobs finishing, asked for here or elsewhere.
    pub fn wifi_news(&mut self, news: WifiNews, now: Instant) {
        match news {
            WifiNews::State(s) => self.wlan_state(s),
            WifiNews::Done(d) if !d.error.is_empty() && self.wlan_present().is_none() => self.wlan_err = Some(d.error),
            WifiNews::Done(d) if !d.error.is_empty() => self.toast(text::wifi_failed(&d.error), true, now),
            WifiNews::Done(d) if d.job() == WifiJob::Connecting => self.toast(text::wifi_connected(&d.ssid), false, now),
            WifiNews::Done(d) if d.job() == WifiJob::Forgetting => self.toast(text::forgot(&d.ssid), false, now),
            WifiNews::Done(_) => {}
            WifiNews::Failed(why) => {
                self.old_wifi_idle_sent = false;
                self.toast(text::wifi_failed(&why), true, now);
            }
            WifiNews::Unreachable => {
                self.wlan = None;
                self.wlan_unreachable = true;
                self.old_wifi_idle_sent = false;
                self.wifi = Wifi::None;
            }
        }
        self.dirty = true;
    }

    fn wlan_state(&mut self, s: wifi_api::State) {
        let page = self.page_sel(Page::Wifi);
        let picked = page.and_then(|sel| self.wlan_net(sel)).map(|n| n.ssid.clone());
        let reading = !s.present && s.job() != WifiJob::None;
        if !reading {
            self.wifi = match &s {
                s if !s.present => Wifi::None,
                s if !s.radio => Wifi::Off,
                s if s.connected.is_empty() => Wifi::On,
                s => Wifi::Connected(s.connected.clone()),
            };
        }
        if s.present {
            self.wlan_err = None;
        }
        self.hand_over_old_wifi_idle(&s);
        self.wlan = Some(s);
        self.wlan_unreachable = false;
        if let Some(sel) = page {
            let found = picked.and_then(|p| self.wlan.as_ref()?.networks.iter().position(|n| n.ssid == p)).map(|i| i + 1);
            let sel = found.unwrap_or(sel).min(self.wlan_rows().saturating_sub(1));
            self.set_page_sel(Page::Wifi, sel);
        }
    }

    /// An idle-off time kept by an older pupinUI goes to the engine; it leaves settings.txt
    /// once the engine has it.
    fn hand_over_old_wifi_idle(&mut self, s: &wifi_api::State) {
        let Some(old) = self.settings.old_wifi_idle else { return };
        if s.idle_off_s == old {
            self.settings.old_wifi_idle = None;
            self.settings_dirty = true;
            self.save_settings();
        } else if !self.old_wifi_idle_sent {
            self.old_wifi_idle_sent = true;
            self.wifi_send(WifiOp::SetIdleOff(wifi_api::SetIdleOff { seconds: old }));
        }
    }

    /// The selection on `page`, wherever it is in the stack.
    fn page_sel(&self, page: Page) -> Option<usize> {
        self.stack.iter().rev().find_map(|s| match *s {
            Screen::Page { page: p, sel } if p == page => Some(sel),
            _ => None,
        })
    }

    fn set_page_sel(&mut self, page: Page, sel: usize) {
        if let Some(s) = self.stack.iter_mut().rev().find(|s| matches!(s, Screen::Page { page: p, .. } if *p == page)) {
            *s = Screen::Page { page, sel };
        }
    }

    fn wlan_pick(&mut self, sel: usize, now: Instant) {
        let Some(n) = self.wlan_net(sel).cloned() else { return };
        if n.active {
            self.toast(text::wifi_connected(&n.ssid), false, now);
        } else if n.enterprise && !n.saved {
            self.toast(text::ENTERPRISE_NA, true, now);
        } else if n.saved || !n.secure {
            self.wifi_send(WifiOp::Connect(wifi_api::Connect { ssid: n.ssid, password: None }));
        } else {
            self.wlan_target = Some(n);
            self.password.clear();
            self.stack.push(Screen::Page { page: Page::WifiPassword, sel: 0 });
        }
    }

    /// Typing on the password page: every character key types, digits too.
    fn password_key(&mut self, k: Key, now: Instant) {
        match k {
            Key::Esc => {
                self.password.clear();
                self.wlan_target = None;
                self.pop();
            }
            Key::Back => _ = self.password.pop(),
            Key::Enter if !wifi_api::password_ok(&self.password, self.wlan_target.as_ref().is_some_and(|n| n.wep)) => {
                let wep = self.wlan_target.as_ref().is_some_and(|n| n.wep);
                self.toast(if wep { text::PASSWORD_WEP } else { text::PASSWORD_WPA }, true, now);
            }
            Key::Enter => {
                let pw = std::mem::take(&mut self.password);
                self.pop();
                if let Some(n) = self.wlan_target.take() {
                    self.wifi_send(WifiOp::Connect(wifi_api::Connect { ssid: n.ssid, password: Some(pw) }));
                }
            }
            Key::Char(c) if !c.is_control() && self.password.chars().count() < 64 => self.password.push(c),
            _ => {}
        }
    }

    fn bt_send(&mut self, op: BtOp) {
        self.bt_calls.push(op);
        self.dirty = true;
    }

    /// The Bluetooth engine's state when it has an adapter.
    fn blue_present(&self) -> Option<&bt_api::State> {
        self.blue.as_ref().filter(|s| s.present)
    }

    /// The Bluetooth page's list: paired devices first, then named ones nearby.
    fn blue_list(&self) -> Vec<&bt_api::Device> {
        match self.blue_present() {
            Some(s) if s.radio => s.devices.iter().filter(|d| d.paired || !d.name.is_empty()).collect(),
            _ => Vec::new(),
        }
    }

    fn blue_rows(&self) -> usize {
        if self.blue_present().is_some() { 1 + self.blue_list().len() } else { 0 }
    }

    fn blue_dev(&self, sel: usize) -> Option<&bt_api::Device> {
        self.blue_list().get(sel.checked_sub(1)?).copied()
    }

    fn blue_name(&self, address: &str) -> String {
        self.blue_names.get(address).cloned().unwrap_or_else(|| address.to_string())
    }

    /// What the Bluetooth engine is doing, while it works.
    fn blue_doing(&self) -> Option<String> {
        let s = self.blue.as_ref()?;
        Some(match s.job() {
            BtJob::TurningOn => text::TURNING_ON.into(),
            BtJob::TurningOff => text::TURNING_OFF.into(),
            BtJob::Pairing | BtJob::Connecting => text::connecting(&self.blue_name(&s.job_address)),
            _ if s.scanning => text::SCANNING.into(),
            _ => return None,
        })
    }

    fn blue_prompt(&self) -> Option<&bt_api::Prompt> {
        self.blue.as_ref()?.prompt.as_ref()
    }

    fn bluetooth_prompt_visible(&self) -> bool {
        !self.in_app && self.prompt().is_none() && self.blue_present().is_some()
            && matches!(self.top(), Screen::Page { page: Page::Bluetooth, .. }) && self.blue_prompt().is_some()
    }

    /// News from the Bluetooth engine: its state, and jobs finishing, asked for here or elsewhere.
    pub fn bt_news(&mut self, news: BtNews, now: Instant) {
        match news {
            BtNews::State(s) => {
                let new_prompt = s.prompt.is_some() && s.prompt.as_ref() != self.blue_prompt();
                self.blue_state(s);
                if new_prompt && matches!(self.top(), Screen::Page { page: Page::Bluetooth, .. }) {
                    self.help = false;
                    if self.bluetooth_prompt_visible() {
                        self.wake(now);
                    }
                }
            }
            BtNews::Done(d) if !d.error.is_empty() => self.toast(text::bt_failed(&d.error), true, now),
            BtNews::Done(d) => match d.job() {
                BtJob::Pairing | BtJob::Connecting => self.toast(text::wifi_connected(&self.blue_name(&d.address)), false, now),
                BtJob::Disconnecting => self.toast(text::disconnected(&self.blue_name(&d.address)), false, now),
                BtJob::Forgetting => self.toast(text::forgot(&self.blue_name(&d.address)), false, now),
                _ => {}
            },
            BtNews::Failed(why) => self.toast(text::bt_failed(&why), true, now),
            BtNews::Unreachable => {
                self.blue = None;
                self.blue_unreachable = true;
                self.bt = Bt::None;
            }
        }
        self.dirty = true;
    }

    fn blue_state(&mut self, s: bt_api::State) {
        let page = self.page_sel(Page::Bluetooth);
        let picked = page.and_then(|sel| self.blue_dev(sel)).map(|d| d.address.clone());
        let reading = !s.present && s.job() != BtJob::None;
        if !reading {
            let connected = s.devices.iter().filter(|d| d.connected).count();
            self.bt = match &s {
                s if !s.present => Bt::None,
                s if !s.radio => Bt::Off,
                _ if connected > 0 => Bt::Connected(connected),
                _ => Bt::On,
            };
        }
        if self.blue_names.len() > MAX_NAMES {
            self.blue_names.clear();
        }
        for d in s.devices.iter().filter(|d| !d.name.is_empty()) {
            self.blue_names.insert(d.address.clone(), d.name.clone());
        }
        if s.prompt != self.blue.as_ref().and_then(|b| b.prompt.clone()) {
            self.bt_code.clear();
        }
        self.blue = Some(s);
        self.blue_unreachable = false;
        if let Some(sel) = page {
            let found = picked.and_then(|a| self.blue_list().iter().position(|d| d.address == a)).map(|i| i + 1);
            let sel = found.unwrap_or(sel).min(self.blue_rows().saturating_sub(1));
            self.set_page_sel(Page::Bluetooth, sel);
        }
    }

    fn blue_pick(&mut self, sel: usize) {
        let Some(d) = self.blue_dev(sel).cloned() else { return };
        let address = d.address;
        self.bt_send(match (d.paired, d.connected) {
            (false, _) => BtOp::Pair(bt_api::Pair { address, confirm: false, code: None }),
            (true, false) => BtOp::Connect(bt_api::Connect { address }),
            (true, true) => BtOp::Disconnect(bt_api::Disconnect { address }),
        });
    }

    fn bt_answer(&mut self, accept: bool, code: String) {
        self.bt_send(BtOp::Answer(bt_api::Answer { accept, code }));
    }

    /// A device being paired wants its code typed here; the Bluetooth page takes it.
    fn bt_typing(&self) -> bool {
        self.blue_prompt().is_some_and(|p| matches!(p.kind(), PromptKind::EnterPin | PromptKind::EnterPasskey))
    }

    /// Typing the code: every character key types, digits too; Esc refuses.
    fn bt_code_key(&mut self, k: Key) {
        match k {
            Key::Esc => self.bt_answer(false, String::new()),
            Key::Back => _ = self.bt_code.pop(),
            Key::Enter if !self.bt_code.is_empty() => {
                let code = std::mem::take(&mut self.bt_code);
                self.bt_answer(true, code);
            }
            Key::Char(c) if !c.is_control() && self.bt_code.chars().count() < 16 => self.bt_code.push(c),
            _ => {}
        }
    }

    /// Answers from background commands.
    fn take_jobs(&mut self, now: Instant) {
        if let Some(result) = self.initial_adb.as_ref().and_then(|rx| rx.try_recv().ok()) {
            self.initial_adb = None;
            match result {
                Ok(status) => self.adb_status = status,
                Err(e) => eprintln!("pupinui: adb status: {e}"),
            }
        }
        for r in self.st_jobs.as_mut().map(Worker::take).unwrap_or_default() {
            self.st_reply(r, now);
        }
    }

    #[cfg(test)]
    fn jobs_busy(&self) -> bool {
        self.st_jobs.as_ref().is_some_and(Worker::busy)
    }

    fn upd_page_open(&self) -> bool {
        matches!(self.top(), Screen::Page { page: Page::Updates, .. })
    }

    fn upd_actions(&self) -> Vec<(&'static str, String, UpdAction)> {
        use updates::State;
        let u = &self.upd;
        let check = match u.state {
            State::Checking => text::CHECKING.into(),
            State::Failed => text::UPDATE_FAILED.into(),
            State::Checked | State::Installed | State::Installing if u.count == 0 => text::UP_TO_DATE.into(),
            State::Checked | State::Installed | State::Installing => text::updates_count(u.count),
            State::Idle => text::NOT_CHECKED.into(),
        };
        let mut v = vec![(text::CHECK_UPDATES, check, UpdAction::Check)];
        if u.state == State::Installing {
            v.push((text::INSTALL_UPDATES, text::INSTALLING.into(), UpdAction::Install));
        } else if u.count > 0 && !u.busy() {
            v.push((text::INSTALL_UPDATES, text::updates_count(u.count), UpdAction::Install));
        }
        if !u.busy() && u.reboot {
            v.push((text::REBOOT_TO_FINISH, String::new(), UpdAction::Reboot));
        } else if !u.busy() && u.ui {
            v.push((text::RESTART_HOME, String::new(), UpdAction::Restart));
        }
        v
    }

    fn upd_act(&mut self, a: UpdAction, now: Instant) {
        match a {
            UpdAction::Check | UpdAction::Install => {
                let Some(u) = &self.updates else { return };
                if self.upd.busy() {
                    return;
                }
                if let Err(e) = u.start(a == UpdAction::Install) {
                    self.toast(format!("{}: {e}", text::UPDATES), true, now);
                }
                self.upd_refresh(now);
            }
            UpdAction::Reboot => self.request_power(Power::Reboot, now),
            UpdAction::Restart => {
                self.save_settings();
                self.restart = true;
            }
        }
    }

    /// USB debugging is offered and adbd is running: keep its framework socket connected.
    pub fn adb_on(&self) -> bool {
        self.adb.is_some() && self.adb_status.on()
    }

    fn adb_refresh(&mut self, list: bool) {
        self.initial_adb = None;
        let Some(a) = &self.adb else { return };
        match a.status() {
            Ok(s) => self.adb_status = s,
            Err(e) => eprintln!("pupinui: adb status: {e}"),
        }
        if list {
            match a.list() {
                Ok(l) => self.computers = l,
                Err(e) => eprintln!("pupinui: adb list: {e}"),
            }
        }
        self.dirty = true;
    }

    fn adb_page_open(&self) -> bool {
        matches!(self.top(), Screen::Page { page: Page::Developer | Page::DisableUsb | Page::Computers | Page::Revoke(_), .. })
    }

    /// News from adbd's framework socket. A computer asking to connect wakes the screen and
    /// is asked about over whatever is showing; while an app runs or the battery counts down,
    /// it waits (the computer shows "unauthorized" meanwhile).
    pub fn adb_event(&mut self, ev: adb::Event, now: Instant) {
        use adb::{Event, Msg};
        match ev {
            Event::Lost => {
                if !self.prompts.is_empty() {
                    self.prompts.clear();
                    self.dirty = true;
                }
                return;
            }
            Event::Msg(Msg::Prompt(key)) => {
                let Some(p) = adb::Prompt::new(&key) else {
                    self.adb_replies.push(adb::Reply::Deny);
                    return;
                };
                if !self.prompts.iter().any(|q| q.key == p.key) {
                    if self.prompts.is_empty() {
                        self.prompt_sel = PROMPT_DENY;
                    }
                    self.prompts.push_back(p);
                }
                if !self.in_app {
                    self.last_activity = now;
                    self.set_light(Light::On, now);
                }
                self.dirty = true;
            }
            Event::Msg(Msg::Disconnected(key)) => {
                if self.prompts.front().is_some_and(|p| p.key == key) {
                    self.prompt_sel = PROMPT_DENY;
                }
                self.prompts.retain(|p| p.key != key);
                self.dirty = true;
            }
            Event::Msg(Msg::Connected(_)) => {}
        }
        if self.adb_page_open() {
            self.adb_refresh(true);
        }
    }

    fn prompt(&self) -> Option<&adb::Prompt> {
        if self.in_app || self.counting() || self.stopping() || self.top() == Screen::Locked {
            return None;
        }
        self.prompts.front()
    }

    fn prompt_key(&mut self, k: Key, now: Instant) {
        match k.letter_arrows() {
            k @ (Key::Up | Key::Down) => self.prompt_sel = cycle(self.prompt_sel, PROMPT_CHOICES, k == Key::Down),
            Key::Enter => self.answer(self.prompt_sel, now),
            ONCE_KEY => self.answer(0, now),
            ALWAYS_KEY => self.answer(1, now),
            Key::Esc => self.answer(PROMPT_DENY, now),
            _ => {}
        }
    }

    /// 0 allows once, 1 always (the key is saved first), anything else denies.
    fn answer(&mut self, choice: usize, now: Instant) {
        let Some(p) = self.prompts.front().cloned() else { return };
        let label = if p.label.is_empty() { text::UNKNOWN_COMPUTER } else { p.label.as_str() };
        match choice {
            0 => self.adb_replies.push(adb::Reply::Allow),
            1 => {
                if let Some(a) = &self.adb
                    && let Err(e) = a.allow(&p.key)
                {
                    return self.toast(text::adb_failed(&e), true, now);
                }
                self.adb_replies.push(adb::Reply::Allow);
                self.toast(text::allowed(label), false, now);
            }
            _ => self.adb_replies.push(adb::Reply::Deny),
        }
        self.prompts.pop_front();
        self.prompt_sel = PROMPT_DENY;
        self.dirty = true;
        if self.adb_page_open() {
            self.adb_refresh(true);
        }
    }

    /// The Developer page's rows: USB debugging and its computers, then megaLink.
    fn dev_rows(&self) -> Vec<DevRow> {
        let mut v = Vec::new();
        if self.adb.is_some() {
            v.extend([DevRow::Usb, DevRow::Approved]);
        }
        if self.megalink.is_some() {
            v.push(DevRow::Megalink);
            #[cfg(target_os = "linux")]
            if pupin_gfx::screen_privacy::available() {
                v.push(DevRow::WirelessLink);
            }
        }
        if self.ssh.is_some() { v.push(DevRow::Ssh); }
        v
    }

    fn dev_row(&self, sel: usize) -> Option<DevRow> {
        self.dev_rows().get(sel).copied()
    }

    #[cfg(target_os = "linux")]
    pub fn provisioning_selected(&self) -> bool {
        matches!(self.top(), Screen::Page { page: Page::Developer, sel } if self.dev_row(sel) == Some(DevRow::WirelessLink))
    }

    #[cfg(target_os = "linux")]
    pub fn wireless_ip(&self) -> Option<&str> {
        self.wlan.as_ref().map(|state| state.ip.as_str()).filter(|ip| !ip.is_empty())
    }

    #[cfg(target_os = "linux")]
    pub fn invalidate(&mut self) {
        self.dirty = true;
    }

    fn megalink_refresh(&mut self) {
        if let Some(m) = &self.megalink {
            match m.on() {
                Ok(on) => self.megalink_on = on,
                Err(e) => eprintln!("pupinui: megalink status: {e}"),
            }
        }
        self.dirty = true;
    }

    fn ssh_refresh(&mut self) {
        self.ssh_on = self.ssh.as_ref().and_then(|s| s.on().ok());
        self.dirty = true;
    }

    fn ssh_toggle(&mut self, now: Instant) {
        self.ssh_refresh();
        if let (Some(ssh), Some(on)) = (&self.ssh, self.ssh_on) {
            if let Err(e) = ssh.set(!on) {
                self.toast(format!("SSH: {e}"), true, now);
            }
        } else {
            self.toast("SSH status unavailable", true, now);
        }
        self.ssh_refresh();
    }

    fn megalink_toggle(&mut self, now: Instant) {
        if let Some(m) = &self.megalink
            && let Err(e) = m.set(!self.megalink_on)
        {
            self.toast(text::megalink_failed(&e), true, now);
        }
        self.megalink_refresh();
    }

    fn set_usb_debugging(&mut self, on: bool, now: Instant) {
        if let Some(a) = &self.adb
            && let Err(e) = a.set_enabled(on)
        {
            self.toast(text::adb_failed(&e), true, now);
        }
        self.adb_refresh(true);
    }

    fn revoke(&mut self, i: usize, now: Instant) {
        let Some(c) = self.computers.get(i).cloned() else { return };
        let label = if c.label.is_empty() { c.fingerprint.clone() } else { c.label.clone() };
        if let Some(a) = &self.adb {
            match a.revoke(&c.fingerprint) {
                Ok(()) => self.toast(text::revoked(&label), false, now),
                Err(e) => self.toast(text::adb_failed(&e), true, now),
            }
        }
        self.adb_refresh(true);
    }

    fn adb_status_text(&self) -> String {
        let s = &self.adb_status;
        if !s.on() {
            return text::OFF.into();
        }
        match s.usb.as_str() {
            "configured" => text::ADB_CONNECTED.into(),
            "" | "not attached" => text::ADB_WAITING.into(),
            other => text::adb_usb(other),
        }
    }

    fn categories(&self) -> Vec<(&'static str, Page)> {
        let mut v = CATEGORIES.to_vec();
        if self.updates.is_some()
            && let Some(c) = v.iter_mut().find(|c| c.1 == Page::Coming(text::UPDATES))
        {
            c.1 = Page::Updates;
        }
        for c in v.iter_mut() {
            if c.1 == Page::Wifi && self.wlan_unreachable {
                c.1 = Page::Missing(text::WIFI);
            }
            if c.1 == Page::Bluetooth && self.blue_unreachable {
                c.1 = Page::Missing(text::BLUETOOTH);
            }
            if c.1 == Page::Ports && (0..PORTS.len()).any(|i| self.port_on(i).is_none()) {
                c.1 = Page::Missing(text::PORTS);
            }
        }
        if self.adb.is_some() || self.megalink.is_some() || self.ssh.is_some() {
            v.insert(4, (text::DEVELOPER, Page::Developer));
        }
        v
    }

    pub fn theme(&self) -> &'static Theme {
        &THEMES[self.display.theme.min(THEMES.len() - 1)]
    }

    /// The light to ask the display engine for; mirror mode keeps the screen dim.
    pub fn engine_light(&self) -> display_api::Light {
        match self.light {
            Light::On if !self.mirror => display_api::Light::On,
            Light::On | Light::Dim => display_api::Light::Dim,
            Light::Off => display_api::Light::Off,
        }
    }

    pub fn app_dirs(&self) -> Vec<PathBuf> {
        self.sources.iter().map(|s| s.dir.clone()).collect()
    }

    /// Everything read again: apps, status lines, the machine. After start, an app, or wake.
    pub fn refresh_all(&mut self, now: Instant) {
        self.rescan();
        self.lines.clear();
        self.notices.clear();
        self.legacy_scan = false;
        if let Some(d) = &self.dirs {
            for e in std::fs::read_dir(&d.status).into_iter().flatten().flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if status::valid_id(&name) {
                    let (tile, notice) = status::read_status(&e.path());
                    let notice = Self::activity(&name, tile.as_deref(), notice, &mut self.legacy_scan);
                    if let Some(l) = tile { self.lines.insert(name.clone(), l); }
                    if let Some(n) = notice { self.notices.insert(name, n); }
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
        self.quiet_refresh = true;
        self.clock = clock::hhmm(&t);
        self.minute_at = now + Duration::from_secs(clock::to_next_minute(&t));
        self.battery_alarms(now);
        self.dirty = true;
    }

    pub fn battery(&self) -> Option<&Battery> {
        self.power_state.as_ref().and_then(|s| s.battery.as_ref())
    }

    /// The user's change: shown at once and queued for the display engine.
    fn set_display(&mut self, op: DisplayOp) {
        if !self.settings.old_display.is_empty() {
            self.settings.old_display.forget_set(&op);
            self.settings_dirty = true;
        }
        self.queue_display(op);
    }

    fn queue_display(&mut self, op: DisplayOp) {
        self.display.apply(&op);
        self.display_calls.push(op);
        self.dirty = true;
    }

    /// News from the display engine: its settings, and the light when someone else set it.
    pub fn display_news(&mut self, news: DisplayNews, now: Instant) {
        match news {
            DisplayNews::Settled(s) => self.engine_display(s),
            DisplayNews::Changed(s) => {
                let light = s.light();
                self.engine_display(s);
                self.follow_light(light, now);
            }
            DisplayNews::Failed(why) => {
                if let Some(s) = &self.display_engine {
                    self.display.adopt(s);
                }
                self.old_display_sent = false;
                self.toast(why, true, now);
            }
            DisplayNews::Unreachable => self.old_display_sent = false,
        }
        self.dirty = true;
    }

    fn engine_display(&mut self, s: display_api::State) {
        self.display.adopt(&s);
        self.hand_over_old_display_settings(&s);
        self.display_engine = Some(s);
    }

    /// Settings kept by an older pupinUI go to the engine; they leave settings.txt once the
    /// engine has them.
    fn hand_over_old_display_settings(&mut self, s: &display_api::State) {
        if self.settings.old_display.is_empty() {
            return;
        }
        self.settings.old_display.forget_held(s);
        if self.settings.old_display.is_empty() {
            self.settings_dirty = true;
            self.save_settings();
        } else if !self.old_display_sent {
            self.old_display_sent = true;
            for op in self.settings.old_display.ops() {
                self.queue_display(op);
            }
        }
    }

    /// Someone else set the light, e.g. `megalink display light off`; a remote "on" counts as
    /// activity.
    fn follow_light(&mut self, light: display_api::Light, now: Instant) {
        if light == self.engine_light() {
            return;
        }
        match light {
            display_api::Light::On => {
                self.last_activity = now;
                self.set_light(Light::On, now);
            }
            display_api::Light::Dim => self.set_light(Light::Dim, now),
            display_api::Light::Off => self.set_light(Light::Off, now),
        }
    }

    /// News from the power engine: the battery, its alarms, a shutdown starting or failing.
    pub fn power_news(&mut self, news: PowerNews, now: Instant) {
        match news {
            PowerNews::Reconnected(state) => {
                if self.stopping() && state.shutdown == Shutdown::None as i32 {
                    self.power_failed(&text::POWER_NO_ANSWER, now);
                }
                self.set_power_state(Some(state), now);
            }
            PowerNews::State(state) => self.set_power_state(Some(state), now),
            PowerNews::Unreachable => self.set_power_state(None, now),
            PowerNews::ShutdownFailed(why) => self.power_failed(&why, now),
        }
    }

    fn set_power_state(&mut self, state: Option<PowerState>, now: Instant) {
        if state != self.power_state {
            self.dirty = true;
        }
        self.power_state = state;
        let battery = self.battery();
        let reading = battery.map(|b| (b.pct.min(100) as u8, b.charging()));
        ui::set_battery(reading.map(|(pct, _)| pct), reading.is_some_and(|(_, charging)| charging));
        if let Some((pct, charging)) = reading {
            self.battery_history.record(history::unix_now(), pct, charging);
            self.dirty |= matches!(self.top(), Screen::Page { page: Page::Battery, .. });
        }
        self.show_shutdown(now);
        self.battery_alarms(now);
    }

    /// A power off or reboot that someone else asked the engine for shows here too.
    fn show_shutdown(&mut self, now: Instant) {
        let power = match self.power_state.as_ref().map(|s| Shutdown::try_from(s.shutdown)) {
            Some(Ok(Shutdown::PowerOff)) => Power::Off,
            Some(Ok(Shutdown::Reboot)) => Power::Reboot,
            _ => return,
        };
        if !self.stopping() {
            self.help = false;
            self.stack.push(Screen::Stopping { power, since: now });
            self.set_light(Light::On, now);
        }
    }

    /// Warns when low and counts down to power off when empty, as the engine judges it. With
    /// the engine out of reach nothing changes.
    fn battery_alarms(&mut self, now: Instant) {
        let Some((low, empty)) = self.power_state.as_ref().map(|s| (s.low, s.empty)) else { return };
        if !low {
            self.low_warned = false;
        } else if !self.low_warned && self.light == Light::On && !self.in_app && !self.stack.contains(&Screen::Locked) {
            self.low_warned = true;
            let pct = self.battery().map_or(0, |b| b.pct);
            self.toast(text::battery_low(pct), true, now);
        }
        if !empty {
            self.empty_latched = false;
            return self.cancel_countdown();
        }
        if self.counting() || self.empty_latched || self.power.is_some() || self.stopping() {
            return;
        }
        self.help = false;
        self.stack.push(Screen::Countdown { until: now + COUNTDOWN });
        self.set_light(Light::On, now);
        self.last_activity = now;
    }

    fn cancel_countdown(&mut self) {
        if self.counting() {
            self.quiet_refresh = true;
            self.stack.retain(|s| !matches!(s, Screen::Countdown { .. }));
            self.dirty = true;
        }
    }

    /// A power off or reboot is under way.
    pub fn stopping(&self) -> bool {
        self.stack.iter().any(|s| matches!(s, Screen::Stopping { .. }))
    }

    /// Turns megaLink mirror mode on or off. True when it changed.
    pub fn set_mirror(&mut self, on: bool, now: Instant) -> bool {
        if self.mirror == on {
            return false;
        }
        self.mirror = on;
        ui::set_debug(on);
        self.last_activity = now;
        self.set_light(Light::On, now);
        self.dirty = true;
        true
    }

    pub fn locked(&self) -> bool {
        self.top() == Screen::Locked
    }

    /// Why a remote app start must wait: lock screen, empty-battery countdown or power off.
    pub fn launch_blocked(&self) -> Option<&'static str> {
        if self.locked() {
            Some("the device is locked")
        } else if self.counting() {
            Some("the battery is empty")
        } else if self.stack.iter().any(|s| matches!(s, Screen::Stopping { .. })) {
            Some("the device is powering off")
        } else {
            None
        }
    }

    /// Screen on and the idle timer restarted, as a key press would.
    pub fn wake(&mut self, now: Instant) {
        self.last_activity = now;
        self.set_light(Light::On, now);
    }

    /// An app has the screen now: warnings wait until it is back.
    pub fn app_started(&mut self) {
        self.in_app = true;
    }

    pub fn toast(&mut self, msg: impl Into<String>, error: bool, now: Instant) {
        self.toast = Some((msg.into(), error, now + if error { TOAST_ERROR } else { TOAST }));
        self.dirty = true;
    }

    fn set_light(&mut self, l: Light, now: Instant) {
        if self.light != l {
            self.quiet_refresh |= l == Light::On;
            self.light = l;
            if l == Light::On && !self.counting() && !self.stopping() { self.battery_alarms(now); }
            self.light_since = now;
            self.dirty = true;
        }
    }

    fn reset(&mut self, now: Instant) {
        let bridge = self.settings.bridge;
        self.settings = Settings { bridge, ..Settings::default() };
        self.settings_dirty = true;
        for op in DisplaySettings::default().ops() {
            self.set_display(op);
        }
        self.save_settings();
        self.rescan();
        self.sel = 0;
        self.wifi_send(WifiOp::Reset(wifi_api::Reset {}));
        self.bt_send(BtOp::Reset(bt_api::Reset {}));
        self.pop();
        self.toast(text::RESET_DONE, false, now);
    }

    fn port_path(&self, i: usize) -> Option<PathBuf> {
        Some(self.leds.as_ref()?.join(PORTS[i].1).join("brightness"))
    }

    fn port_on(&self, i: usize) -> Option<bool> {
        pupin_gfx::sysfs::read::<u32>(self.port_path(i)?).map(|v| v > 0)
    }

    fn port_toggle(&mut self, i: usize, now: Instant) {
        let Some(on) = self.port_on(i) else { return };
        let Some(p) = self.port_path(i) else { return };
        if let Err(e) = std::fs::write(&p, if on { "0" } else { "1" }) {
            self.toast(format!("{}: {e}", PORTS[i].0), true, now);
        }
        self.dirty = true;
    }

    fn activity(id: &str, tile: Option<&str>, notice: Option<status::Notice>, legacy: &mut bool) -> Option<status::Notice> {
        if id == "subghz" {
            *legacy = notice.is_none() && tile == Some("RX · Scanning");
            if *legacy {
                return Some(("Scan & save · Scanning".into(), "Sub-GHz".into()));
            }
        }
        notice
    }

    /// A change the inotify watcher saw.
    pub fn on_change(&mut self, change: Change, now: Instant) {
        match change {
            Change::Apps => self.rescan(),
            Change::Status(id) => {
                let (line, notice) = self.dirs.as_ref().map(|d| status::read_status(&d.status.join(&id))).unwrap_or_default();
                let notice = Self::activity(&id, line.as_deref(), notice, &mut self.legacy_scan);
                let changed = self.notices.contains_key(&id) != notice.is_some();
                match notice {
                    Some(n) => self.notices.insert(id.clone(), n),
                    None => self.notices.remove(&id),
                };
                if changed && self.locked() && self.light == Light::On {
                    self.quiet_refresh = true;
                    self.dirty = true;
                }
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
                if let Some(msg) = msg.filter(|_| self.light == Light::On && !self.locked()) {
                    let name = self.apps.iter().find(|a| a.status_id == id || a.id == id).map_or(id.clone(), |a| a.name.clone());
                    self.toast(format!("{name}: {msg}"), false, now);
                }
            }
        }
    }

    pub fn idle_deadline(&self) -> Option<Instant> {
        match self.light {
            Light::On if !self.mirror && self.display.screen_off > 0 && !self.counting() && !self.bluetooth_prompt_visible() && self.top() != Screen::SelfTest =>
                Some(self.last_activity + Duration::from_secs(u64::from(self.display.screen_off))),
            Light::Dim => Some(self.light_since + OFF_AFTER_DIM),
            _ => None,
        }
    }

    pub fn idle_tick(&mut self, now: Instant) {
        if self.idle_deadline().is_some_and(|t| now >= t) {
            if self.light == Light::On {
                self.set_light(Light::Dim, now);
                self.save_settings();
            } else {
                self.set_light(Light::Off, now);
                self.toast = None;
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
        if let Some(Screen::Stopping { since, .. }) = self.stack.last() {
            d.push(*since + STOP_TIMEOUT);
        }
        if self.light != Light::Off && self.upd_page_open() && self.upd.busy() {
            d.push(self.upd_poll.unwrap_or(now));
        }
        d.extend(self.idle_deadline());
        if self.light != Light::Off { d.push(self.minute_at); }
        d.into_iter().min()
    }

    /// The empty-battery countdown is on.
    pub fn counting(&self) -> bool {
        self.stack.iter().any(|s| matches!(s, Screen::Countdown { .. }))
    }

    /// Whatever fell due by `now`: toasts ending, dimming, the clock, the countdown.
    pub fn tick(&mut self, now: Instant) {
        self.take_jobs(now);
        if self.toast.as_ref().is_some_and(|(_, _, until)| now >= *until) {
            self.toast = None;
            self.dirty = true;
        }
        if let Some(&Screen::Countdown { until }) = self.stack.last() {
            self.dirty = true;
            if now >= until {
                self.empty_latched = true;
                self.request_power(Power::Off, now);
            }
        }
        if let Some(&Screen::Stopping { since, .. }) = self.stack.last()
            && now >= since + STOP_TIMEOUT
        {
            self.power_failed(&text::POWER_NO_ANSWER, now);
        }
        self.idle_tick(now);
        if self.light != Light::Off && now >= self.minute_at {
            self.minute(now);
        }
        if self.light != Light::Off && self.upd_page_open() && self.upd.busy() && self.upd_poll.is_none_or(|t| now >= t) {
            self.upd_refresh(now);
        }
    }

    fn request_power(&mut self, p: Power, now: Instant) {
        self.save_settings();
        self.help = false;
        self.stack.push(Screen::Stopping { power: p, since: now });
        self.power = Some(p);
        self.dirty = true;
    }

    /// The power command failed or nothing happened: back to where we were, and the screen
    /// goes off as usual. An empty battery does not count down again until it has charged.
    pub fn power_failed(&mut self, e: &dyn std::fmt::Display, now: Instant) {
        self.stack.retain(|s| !matches!(s, Screen::Stopping { .. } | Screen::Countdown { .. }));
        if self.stack.is_empty() {
            self.stack.push(Screen::Home);
        }
        self.toast(text::power_failed(e), true, now);
    }

    /// How the app with `id` ended, for its toast.
    pub fn app_finished(&mut self, id: &str, outcome: Result<std::process::ExitStatus, std::io::Error>, now: Instant) {
        use std::os::unix::process::ExitStatusExt;
        let name = self.apps.iter().find(|a| a.id == id).map_or(id.to_string(), |a| a.name.clone());
        self.in_app = false;
        self.last_activity = now;
        self.set_light(Light::On, now);
        self.refresh_all(now);
        if let Some(Screen::Countdown { until }) = self.stack.last_mut() {
            *until = now + COUNTDOWN;
        }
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
            self.settings_dirty = true;
        }
    }

    pub fn needs_draw(&mut self) -> bool {
        let dirty = std::mem::take(&mut self.dirty);
        let refresh = std::mem::take(&mut self.quiet_refresh);
        if refresh && self.legacy_scan && self.locked() && self.light != Light::Off
            && let Some((_, detail)) = self.notices.get_mut("subghz")
        {
            *detail = status::legacy_scan_detail().unwrap_or_else(|| "Sub-GHz".into());
        }
        let prompt = self.prompt().is_some();
        let previous = std::mem::replace(&mut self.drew_prompt, prompt);
        dirty && (refresh || (self.light == Light::On && !self.locked()) || prompt || previous || self.counting() || self.stopping())
    }

    /// A key press. While the screen is dim or off it only wakes the screen.
    pub fn key(&mut self, k: Key, now: Instant) {
        self.last_activity = now;
        if self.light != Light::On {
            self.set_light(Light::On, now);
            return;
        }
        self.handle(k, now);
    }

    /// A held key repeating: acts like the key but does not keep the screen awake, and does
    /// nothing while it is dim or off.
    pub fn key_repeat(&mut self, k: Key, now: Instant) {
        if matches!(self.top(), Screen::Page { page: Page::Developer | Page::DisableUsb, .. })
            && matches!(k, Key::Left | Key::Right | Key::Enter | Key::Char(_))
        {
            return;
        }
        if self.bluetooth_prompt_visible()
            && !matches!(k, Key::BrightnessUp | Key::BrightnessDown | Key::VolumeUp | Key::VolumeDown)
            && !(self.bt_typing() && matches!(k, Key::Char(_) | Key::Back))
        {
            return;
        }
        if self.light == Light::On && !matches!(self.top(), Screen::Locked | Screen::SelfTest) {
            self.handle(k, now);
        }
    }

    fn handle(&mut self, k: Key, now: Instant) {
        self.dirty = true;
        if self.st_keys_up() && self.prompt().is_none() {
            return self.st_key(k, now);
        }
        match k {
            Key::BrightnessUp | Key::BrightnessDown => {
                let step = settings::BRIGHTNESS_STEP;
                let b = self.display.brightness;
                let b = settings::clamp_brightness(if k == Key::BrightnessUp { b.saturating_add(step) } else { b.saturating_sub(step) });
                self.set_display(DisplayOp::SetBrightness(SetBrightness { pct: b.into() }));
                self.toast(text::brightness(b), false, now);
                return;
            }
            Key::VolumeUp | Key::VolumeDown | Key::Mute => {
                let op = if k == Key::Mute { mute_toggle() } else { SoundOp::Step(sound_api::Step { up: k == Key::VolumeUp }) };
                self.sound_send(op, true, now);
                return;
            }
            Key::Screenshot => {
                self.shot = true;
                return;
            }
            Key::Lock if self.counting() || self.stopping() => return,
            Key::Lock => {
                if self.top() == Screen::Locked {
                    self.pop();
                    self.battery_alarms(now);
                } else {
                    self.lock();
                }
                return;
            }
            _ => {}
        }
        if self.top() == Screen::Locked {
            self.tap_to_unlock(k, now);
            return;
        }
        if self.prompt().is_some() {
            self.help = false;
            let k = match k {
                Key::Char(d @ '4'..='8') => ui::soft_for(&self.softkeys(), d).unwrap_or(k),
                k => k,
            };
            return self.prompt_key(k, now);
        }
        if self.top() == Screen::Terminal {
            return self.term_key(k);
        }
        if self.bluetooth_prompt_visible() && k == Key::Help {
            return;
        }
        if self.help {
            self.help = false;
            return;
        }
        if k == Key::Help {
            self.help = !matches!(self.stack.last(), Some(Screen::Countdown { .. } | Screen::Stopping { .. }));
            return;
        }
        if let Key::Char(d @ '4'..='8') = k {
            let softs = self.softkeys();
            if !softs.is_empty() {
                if let Some(sk) = ui::soft_for(&softs, d) {
                    self.dispatch(sk, now);
                }
                return;
            }
        }
        self.dispatch(k, now);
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

    fn dispatch(&mut self, k: Key, now: Instant) {
        match self.top() {
            Screen::Home => self.home_key(k, now),
            Screen::Settings { sel } => {
                let k = k.letter_arrows();
                let cats = self.categories();
                match k {
                    Key::Up | Key::Down => self.set_top(Screen::Settings { sel: cycle(sel, cats.len(), k == Key::Down) }),
                    Key::Enter | Key::Right => {
                        let page = cats[sel.min(cats.len() - 1)].1;
                        self.stack.push(Screen::Page { page, sel: 0 });
                        if page == Page::Developer {
                            self.adb_refresh(true);
                            self.megalink_refresh();
                            self.ssh_refresh();
                        }
                        if page == Page::Updates {
                            self.upd_refresh(now);
                        }
                        if page == Page::Sound {
                            self.sound_send(SoundOp::Get(sound_api::Get {}), false, now);
                        }
                        if page == Page::Wifi {
                            self.wifi_send(WifiOp::Refresh(wifi_api::Refresh {}));
                        }
                    }
                    Key::Esc | Key::Left => self.pop(),
                    _ => {}
                }
            }
            Screen::Page { page: Page::WifiPassword, .. } => self.password_key(k, now),
            Screen::Page { page: Page::Bluetooth, .. } if self.bt_typing() => self.bt_code_key(k),
            Screen::Page { page, sel } => self.page_key(page, sel, k.letter_arrows(), now),
            Screen::SelfTest => self.st_key(k.letter_arrows(), now),
            Screen::Countdown { .. } | Screen::Stopping { .. } | Screen::Locked | Screen::Terminal => {}
        }
    }

    fn home_key(&mut self, k: Key, now: Instant) {
        let n = self.entries.len();
        let k = if self.prefix.is_empty() { k.letter_arrows() } else { k };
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
                        Target::Settings => {
                            self.megalink_refresh();
                            self.upd_refresh(now);
                            self.stack.push(Screen::Settings { sel: 0 });
                        }
                        Target::Terminal => self.term_open(now),
                        Target::App(i) => {
                            self.save_settings();
                            self.launch = Some(self.apps[i].id.clone());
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

    fn page_key(&mut self, page: Page, sel: usize, k: Key, now: Instant) {
        if page == Page::About && matches!(k, Key::Enter | Key::Right) {
            return self.st_open();
        }
        if page == Page::Bluetooth && self.blue_prompt().is_some_and(|p| p.kind() == PromptKind::Show) {
            if k == Key::Esc { self.pop(); }
            return;
        }
        if page == Page::Bluetooth && self.blue_prompt().is_some_and(|p| p.kind() == PromptKind::Confirm) {
            match k {
                Key::Enter | Key::Right => self.bt_answer(true, String::new()),
                Key::Esc | Key::Left => self.bt_answer(false, String::new()),
                _ => {}
            }
            return;
        }
        if page == Page::WifiForget || page == Page::BtForget {
            match k {
                Key::Enter | Key::Right => {
                    if let Some(n) = self.wlan_target.take().filter(|_| page == Page::WifiForget) {
                        self.wifi_send(WifiOp::Forget(wifi_api::Forget { ssid: n.ssid }));
                    }
                    if let Some(d) = self.blue_target.take().filter(|_| page == Page::BtForget) {
                        self.bt_send(BtOp::Forget(bt_api::Forget { address: d.address }));
                    }
                    self.pop();
                }
                Key::Esc | Key::Left => self.pop(),
                _ => {}
            }
            return;
        }
        if page == Page::Reset {
            match k {
                Key::Enter | Key::Right => self.reset(now),
                Key::Esc | Key::Left => self.pop(),
                _ => {}
            }
            return;
        }
        if page == Page::DisableUsb {
            match k {
                Key::Char('d') => {
                    self.set_usb_debugging(false, now);
                    self.pop();
                }
                Key::Esc | Key::Left => self.pop(),
                _ => {}
            }
            return;
        }
        if let Page::Revoke(i) = page {
            match k {
                Key::Enter | Key::Right => {
                    self.revoke(i, now);
                    self.pop();
                }
                Key::Esc | Key::Left => self.pop(),
                _ => {}
            }
            return;
        }
        let rows = match page {
            Page::Display => DISPLAY_OPTS.len(),
            Page::Power => POWER_ROWS.len(),
            Page::Developer => self.dev_rows().len(),
            Page::Ports => PORTS.len(),
            Page::Computers => self.computers.len(),
            Page::Updates => self.upd_actions().len(),
            Page::Sound if self.snd_available().is_some() => 2,
            Page::Wifi => self.wlan_rows(),
            Page::Bluetooth => self.blue_rows(),
            _ => 0,
        };
        if page == Page::Battery {
            match (self.battery_view, k) {
                (BatteryView::Overview, Key::Right) => { self.battery_view = BatteryView::Week; self.battery_day = 6; }
                (BatteryView::Overview, Key::Enter) => self.battery_view = BatteryView::Health,
                (BatteryView::Overview, Key::Esc | Key::Left) => self.pop(),
                (BatteryView::Week | BatteryView::Detail, Key::Left) => self.battery_day = self.battery_day.saturating_sub(1),
                (BatteryView::Week | BatteryView::Detail, Key::Right) => self.battery_day = (self.battery_day + 1).min(6),
                (BatteryView::Week, Key::Enter) => self.battery_view = BatteryView::Detail,
                (BatteryView::Week | BatteryView::Health, Key::Esc) => self.battery_view = BatteryView::Overview,
                (BatteryView::Detail, Key::Esc) => self.battery_view = BatteryView::Week,
                _ => {}
            }
            return;
        }
        match k {
            Key::Esc => return self.pop(),
            _ if rows == 0 && matches!(page, Page::Sound | Page::Wifi | Page::Bluetooth) => return,
            Key::Left if rows == 0 || page == Page::Power || page == Page::Computers => return self.pop(),
            Key::Enter if rows == 0 => return self.pop(),
            Key::Up | Key::Down if rows > 0 => return self.set_top(Screen::Page { page, sel: cycle(sel, rows, k == Key::Down) }),
            _ => {}
        }
        match page {
            Page::Display if matches!(k, Key::Left | Key::Right | Key::Enter) => {
                let fwd = k != Key::Left;
                let (d, s) = (&self.display, &mut self.settings);
                let op = match sel {
                    0 => DisplayOp::SetTheme(SetTheme { name: THEMES[cycle(d.theme, THEMES.len(), fwd)].name.into() }),
                    1 => {
                        s.layout = if s.layout == Layout::Grid { Layout::Carousel } else { Layout::Grid };
                        self.settings_dirty = true;
                        return;
                    }
                    2 => {
                        let b = if fwd { d.brightness.saturating_add(settings::BRIGHTNESS_STEP) } else { d.brightness.saturating_sub(settings::BRIGHTNESS_STEP) };
                        DisplayOp::SetBrightness(SetBrightness { pct: settings::clamp_brightness(b).into() })
                    }
                    3 => {
                        let i = settings::SCREEN_OFF.iter().position(|v| *v == d.screen_off).unwrap_or(2);
                        DisplayOp::SetScreenOff(SetScreenOff { seconds: settings::SCREEN_OFF[cycle(i, settings::SCREEN_OFF.len(), fwd)] })
                    }
                    _ => {
                        let now_s = self.wlan.as_ref().map_or(DEFAULT_WIFI_IDLE, |w| w.idle_off_s);
                        let i = settings::WIFI_IDLE.iter().position(|v| *v == now_s).unwrap_or(2);
                        let seconds = settings::WIFI_IDLE[cycle(i, settings::WIFI_IDLE.len(), fwd)];
                        if s.old_wifi_idle.take().is_some() {
                            self.settings_dirty = true;
                        }
                        if let Some(w) = self.wlan.as_mut() {
                            w.idle_off_s = seconds;
                        }
                        return self.wifi_send(WifiOp::SetIdleOff(wifi_api::SetIdleOff { seconds }));
                    }
                };
                self.set_display(op);
            }
            Page::Sound if matches!(k, Key::Left | Key::Right | Key::Enter) => {
                let op = if sel == 0 { SoundOp::Step(sound_api::Step { up: k != Key::Left }) } else { mute_toggle() };
                self.sound_send(op, false, now);
            }
            Page::Wifi if k == SCAN_KEY => self.wifi_send(WifiOp::Scan(wifi_api::Scan {})),
            Page::Wifi if sel == 0 && matches!(k, Key::Left | Key::Right | Key::Enter) => {
                if let Some(on) = self.wlan_present().map(|s| !s.radio) {
                    self.wifi_send(WifiOp::SetRadio(wifi_api::SetRadio { on }));
                }
            }
            Page::Wifi if matches!(k, Key::Enter | Key::Right) => self.wlan_pick(sel, now),
            Page::Wifi if k == FORGET_KEY => {
                if let Some(n) = self.wlan_net(sel).filter(|n| n.saved).cloned() {
                    self.wlan_target = Some(n);
                    self.stack.push(Screen::Page { page: Page::WifiForget, sel: 0 });
                }
            }
            Page::Bluetooth if k == SCAN_KEY => self.bt_send(BtOp::Scan(bt_api::Scan { seconds: 0 })),
            Page::Bluetooth if sel == 0 && matches!(k, Key::Left | Key::Right | Key::Enter) => {
                if let Some(on) = self.blue_present().map(|s| !s.radio) {
                    self.bt_send(BtOp::SetRadio(bt_api::SetRadio { on }));
                }
            }
            Page::Bluetooth if matches!(k, Key::Enter | Key::Right) => self.blue_pick(sel),
            Page::Bluetooth if k == FORGET_KEY => {
                if let Some(d) = self.blue_dev(sel).filter(|d| d.paired).cloned() {
                    self.blue_target = Some(d);
                    self.stack.push(Screen::Page { page: Page::BtForget, sel: 0 });
                }
            }
            Page::Ports if matches!(k, Key::Left | Key::Right | Key::Enter) => self.port_toggle(sel.min(PORTS.len() - 1), now),
            Page::Developer if self.dev_row(sel) == Some(DevRow::Usb) && matches!(k, Key::Left | Key::Right | Key::Enter) => {
                if self.adb_on() {
                    self.stack.push(Screen::Page { page: Page::DisableUsb, sel: 0 });
                } else {
                    self.set_usb_debugging(true, now);
                }
            }
            Page::Developer if self.dev_row(sel) == Some(DevRow::Ssh) && matches!(k, Key::Left | Key::Right | Key::Enter) => self.ssh_toggle(now),
            Page::Developer if self.dev_row(sel) == Some(DevRow::Megalink) && matches!(k, Key::Left | Key::Right | Key::Enter) => self.megalink_toggle(now),
            Page::Developer if self.dev_row(sel) == Some(DevRow::Approved) && matches!(k, Key::Enter | Key::Right) => {
                self.stack.push(Screen::Page { page: Page::Computers, sel: 0 });
                self.adb_refresh(true);
            }
            Page::Computers if matches!(k, Key::Enter | Key::Right) => self.stack.push(Screen::Page { page: Page::Revoke(sel.min(rows - 1)), sel: 0 }),
            Page::Power if sel == 0 && matches!(k, Key::Enter | Key::Right) => {
                self.pop();
                self.lock();
            }
            Page::Power if matches!(k, Key::Enter | Key::Right) => {
                self.request_power(if sel == 1 { Power::Off } else { Power::Reboot }, now);
            }
            Page::Updates if matches!(k, Key::Enter | Key::Right) => {
                if let Some(&(_, _, a)) = self.upd_actions().get(sel) {
                    self.upd_act(a, now);
                }
            }
            _ => {}
        }
    }

    pub fn softkeys(&self) -> Vec<Soft> {
        if self.prompt().is_some() {
            return vec![soft(text::DENY, Key::Esc), soft(text::ONCE, ONCE_KEY), soft(text::ALWAYS, ALWAYS_KEY)];
        }
        if self.help {
            return vec![soft("Close", Key::Esc)];
        }
        match self.top() {
            Screen::Home if self.moving.is_some() => vec![soft(text::CANCEL, Key::Esc), soft(text::DONE, Key::Enter)],
            Screen::Home => vec![soft(text::KEYS, Key::Help), soft(text::MOVE, MOVE_KEY), soft(text::OPEN, Key::Enter)],
            Screen::Settings { .. } => vec![BACK, soft(text::OPEN, Key::Enter)],
            Screen::Page { page: Page::Battery, .. } => match self.battery_view {
                BatteryView::Overview => vec![BACK, soft("Health", Key::Enter), soft("7 days", Key::Right)],
                BatteryView::Week => vec![BACK, soft("View day", Key::Enter)],
                BatteryView::Detail | BatteryView::Health => vec![BACK],
            },
            Screen::Page { page: Page::Display, .. } => vec![BACK, soft(text::CHANGE, Key::Right)],
            Screen::Page { page: Page::Sound, .. } if self.snd_available().is_some() => vec![BACK, soft(text::CHANGE, Key::Right)],
            Screen::Page { page: Page::Wifi, sel } => match (sel, self.wlan_present()) {
                (_, None) => vec![BACK],
                (0, Some(s)) if s.radio => vec![BACK, soft(text::SCAN, SCAN_KEY), soft(text::CHANGE, Key::Right)],
                (0, Some(_)) => vec![BACK, soft(text::CHANGE, Key::Right)],
                _ => match self.wlan_net(sel) {
                    Some(n) if n.active => vec![BACK, danger(text::FORGET, FORGET_KEY), soft(text::SCAN, SCAN_KEY)],
                    Some(n) if n.saved => vec![BACK, danger(text::FORGET, FORGET_KEY), soft(text::CONNECT, Key::Enter)],
                    Some(n) if n.enterprise => vec![BACK, soft(text::SCAN, SCAN_KEY)],
                    Some(_) => vec![BACK, soft(text::SCAN, SCAN_KEY), soft(text::CONNECT, Key::Enter)],
                    None => vec![BACK],
                },
            },
            Screen::Page { page: Page::WifiPassword, .. } => vec![],
            Screen::Page { page: Page::Bluetooth, .. } if self.bt_typing() => vec![],
            Screen::Page { page: Page::Bluetooth, .. } if self.blue_prompt().is_some_and(|p| p.kind() == PromptKind::Show) => vec![BACK],
            Screen::Page { page: Page::Bluetooth, .. } if self.blue_prompt().is_some_and(|p| p.kind() == PromptKind::Confirm) => vec![soft(text::NO, Key::Esc), soft(text::YES, Key::Enter)],
            Screen::Page { page: Page::Bluetooth, sel } => match (sel, self.blue_present()) {
                (_, None) => vec![BACK],
                (0, Some(s)) if s.radio => vec![BACK, soft(text::SCAN, SCAN_KEY), soft(text::CHANGE, Key::Right)],
                (0, Some(_)) => vec![BACK, soft(text::CHANGE, Key::Right)],
                _ => match self.blue_dev(sel) {
                    Some(d) if d.connected => vec![BACK, danger(text::FORGET, FORGET_KEY), soft(text::DISCONNECT, Key::Enter)],
                    Some(d) if d.paired => vec![BACK, danger(text::FORGET, FORGET_KEY), soft(text::CONNECT, Key::Enter)],
                    Some(_) => vec![BACK, soft(text::SCAN, SCAN_KEY), soft(text::PAIR, Key::Enter)],
                    None => vec![BACK],
                },
            },
            Screen::Page { page: Page::BtForget, .. } => vec![BACK, danger(text::FORGET, Key::Enter)],
            Screen::Page { page: Page::WifiForget, .. } => vec![BACK, danger(text::FORGET, Key::Enter)],
            Screen::Page { page: Page::Reset, .. } => vec![BACK, danger(text::RESET, Key::Enter)],
            Screen::Page { page: Page::Power, sel: 0 } => vec![BACK, soft(text::LOCK, Key::Enter)],
            Screen::Page { page: Page::Power, sel } => vec![BACK, danger(POWER_ROWS[sel.min(POWER_ROWS.len() - 1)], Key::Enter)],
            Screen::Page { page: Page::Ports, .. } => vec![BACK, soft(text::CHANGE, Key::Right)],
            Screen::Page { page: Page::About, .. } => vec![BACK, soft(text::SELF_TEST, Key::Enter)],
            Screen::SelfTest => self.st_softkeys(),
            Screen::Page { page: Page::Developer, sel } => vec![BACK, soft(if matches!(self.dev_row(sel), Some(DevRow::Approved | DevRow::WirelessLink)) { text::OPEN } else { text::CHANGE }, Key::Enter)],
            Screen::Page { page: Page::Updates, sel } => match self.upd_actions().get(sel).map(|a| a.2) {
                Some(UpdAction::Check) => vec![BACK, soft(text::CHECK, Key::Enter)],
                Some(UpdAction::Install) => vec![BACK, soft(text::INSTALL, Key::Enter)],
                Some(UpdAction::Reboot) => vec![BACK, danger(text::REBOOT, Key::Enter)],
                Some(UpdAction::Restart) => vec![BACK, soft(text::RESTART, Key::Enter)],
                None => vec![BACK],
            },
            Screen::Page { page: Page::Computers, .. } if !self.computers.is_empty() => vec![BACK, danger(text::REVOKE, Key::Enter)],
            Screen::Page { page: Page::DisableUsb, .. } => vec![BACK],
            Screen::Page { page: Page::Revoke(_), .. } => vec![BACK, danger(text::REVOKE, Key::Enter)],
            Screen::Page { .. } => vec![BACK],
            Screen::Countdown { .. } | Screen::Stopping { .. } | Screen::Locked | Screen::Terminal => vec![],
        }
    }

    fn help_keys(&self) -> Vec<(&'static str, &'static str)> {
        let mut keys = match self.top() {
            Screen::Home => vec![("←↑↓→", text::HELP_MOVE), ("ENT 7-8", text::HELP_OPEN), ("a-z", text::HELP_TYPE), ("6", text::HELP_REORDER), ("ESC", text::HELP_POWER)],
            Screen::Page { page: Page::Battery, .. } => vec![("← →", "history / select day"), ("ENT", "view day / health"), ("ESC 4-5", text::HELP_BACK)],
            Screen::Page { page: Page::Display | Page::Sound, .. } => vec![("↑↓", text::HELP_MOVE), ("← → 7-8", text::HELP_CHANGE), ("ESC 4-5", text::HELP_BACK)],
            Screen::Page { page: Page::Wifi, .. } => vec![("↑↓", text::HELP_MOVE), ("← →", text::HELP_ON_OFF), ("ENT 7-8", text::HELP_CONNECT), ("6", text::HELP_SCAN_FORGET), ("ESC 4-5", text::HELP_BACK)],
            Screen::Page { page: Page::Bluetooth, .. } => vec![("↑↓", text::HELP_MOVE), ("← →", text::HELP_ON_OFF), ("ENT 7-8", text::HELP_BT_CONNECT), ("6", text::HELP_SCAN_FORGET), ("ESC 4-5", text::HELP_BACK)],
            Screen::Page { page: Page::WifiPassword, .. } => vec![("a-z 0-9", text::HELP_TYPE_PW), ("BACK", text::HELP_DELETE), ("ENT", text::HELP_CONNECT), ("ESC", text::HELP_CANCEL)],
            _ => vec![("↑↓", text::HELP_MOVE), ("ENT", text::HELP_OPEN), ("ESC 4-5", text::HELP_BACK)],
        };
        keys.push(("Fn+U Fn+I", text::HELP_BRIGHT));
        keys.push(("Fn+S/D Fn+A", text::HELP_VOLUME));
        keys.push(("Fn+J", text::HELP_SHOT));
        keys
    }

    fn status_clock(&self) -> std::borrow::Cow<'_, str> {
        if self.lines.get("subghz").is_some_and(|s| s.starts_with("RX ")) {
            format!("RX  {}", self.clock).into()
        } else {
            self.clock.as_str().into()
        }
    }

    fn status<'a>(&self, clock: &'a str) -> Status<'a> {
        Status { clock: Some(clock), wifi: matches!(self.wifi, Wifi::Connected(_)), bt: matches!(self.bt, Bt::Connected(_)), page: None }
    }

    fn bar(&self, c: &mut Canvas, crumbs: &[&str]) {
        ui::status_bar(c, self.theme(), crumbs, &self.status(&self.status_clock()));
    }

    pub fn draw(&self, c: &mut Canvas) {
        let th = self.theme();
        if let Some(p) = self.prompt() {
            self.draw_prompt(c, th, p);
        } else if self.top() == Screen::Terminal {
            self.draw_terminal(c, th);
        } else if self.help {
            ui::help_screen(c, th, &self.help_keys());
        } else {
            match self.top() {
                Screen::Home => self.draw_home(c, th),
                Screen::Settings { sel } => self.draw_settings(c, th, sel),
                Screen::Page { page, sel } => self.draw_page(c, th, page, sel),
                Screen::Countdown { until } => self.draw_countdown(c, th, until),
                Screen::Locked => self.draw_locked(c, th),
                Screen::Terminal => {}
                Screen::SelfTest => self.draw_selftest(c, th),
                Screen::Stopping { power: p, .. } => {
                    self.bar(c, &[text::POWER]);
                    ui::center_line(c, IN_Y + IN_H / 2 - CELL_H / 2, if p == Power::Off { text::POWERING_OFF } else { text::REBOOTING }, th.text);
                }
            }
            let softs = self.softkeys();
            if !softs.is_empty() {
                ui::softkey_bar(c, th, &softs);
            }
        }
        if !self.locked() && let Some((msg, error, _)) = &self.toast {
            ui::toast(c, th, msg, *error);
        }
    }

    fn settings_line(&self) -> String {
        let net = match &self.wifi {
            Wifi::Connected(s) => s.clone(),
            _ => text::OFFLINE.into(),
        };
        match self.battery() {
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
                Target::Terminal => self.term_line(),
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
                tint: matches!(e.target, Target::Settings | Target::Terminal) || icon.as_ref().is_some_and(home::one_colour),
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
        ui::status_bar(c, th, &crumbs, &Status { page: Some(page), ..self.status(&self.status_clock()) });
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
            Page::Battery => (self.battery().map(|b| format!("{}%", b.pct)).unwrap_or_default(), Tone::Live),
            Page::Power => (String::new(), Tone::Dim),
            Page::About => (concat!("v", env!("CARGO_PKG_VERSION")).into(), Tone::Dim),
            Page::Ports => match (0..PORTS.len()).filter(|&i| self.port_on(i) == Some(true)).count() {
                0 => (text::OFF.into(), Tone::Dim),
                _ => (text::ON.into(), Tone::Live),
            },
            Page::Developer if self.adb_on() || self.megalink_on || self.ssh_on == Some(true) => (text::ON.into(), Tone::Live),
            Page::Developer => (text::OFF.into(), Tone::Dim),
            Page::Coming(_) => (text::COMING.into(), Tone::Dim),
            Page::Missing(_) => (text::NOT_AVAILABLE.into(), Tone::Dim),
            Page::Wifi => match &self.wifi {
                Wifi::Connected(s) => (s.clone(), Tone::Live),
                Wifi::On => (text::WIFI_ON.into(), Tone::Dim),
                Wifi::Off => (text::OFF.into(), Tone::Dim),
                Wifi::None => (String::new(), Tone::Dim),
            },
            Page::Bluetooth => match &self.bt {
                Bt::Connected(n) => (text::bt_connected(*n), Tone::Live),
                Bt::On => (text::ON.into(), Tone::Dim),
                Bt::Off => (text::OFF.into(), Tone::Dim),
                Bt::None => (String::new(), Tone::Dim),
            },
            Page::WifiPassword | Page::WifiForget | Page::BtForget | Page::Reset => (String::new(), Tone::Dim),
            Page::Sound => match self.snd_available() {
                Some(s) if s.muted => (text::MUTED.into(), Tone::Live),
                Some(s) => (format!("{}%", s.volume), Tone::Live),
                None => (String::new(), Tone::Dim),
            },
            Page::Updates if self.upd.busy() => ("…".into(), Tone::Live),
            Page::Updates if self.upd.reboot => (text::REBOOT.into(), Tone::Live),
            Page::Updates if self.upd.ui => (text::RESTART.into(), Tone::Live),
            Page::Updates if self.upd.count > 0 => (text::updates_new(self.upd.count), Tone::Live),
            Page::Updates => (String::new(), Tone::Dim),
            Page::DisableUsb | Page::Computers | Page::Revoke(_) => (String::new(), Tone::Dim),
        }
    }

    fn draw_settings(&self, c: &mut Canvas, th: &Theme, sel: usize) {
        self.bar(c, &[text::SETTINGS]);
        let cats = self.categories();
        let details: Vec<(String, Tone)> = cats.iter().map(|(_, p)| self.category_detail(*p)).collect();
        let rows: Vec<Row> = cats.iter().zip(&details).map(|((name, _), (d, t))| Row { label: name, right: d, right_tone: *t }).collect();
        ui::page_list(c, th, &rows, sel);
    }

    fn display_value(&self, i: usize) -> String {
        let s = &self.settings;
        match i {
            0 => self.theme().name.into(),
            1 => (if s.layout == Layout::Grid { text::GRID } else { text::CAROUSEL }).into(),
            2 => format!("{}%", self.display.brightness),
            3 => duration_text(self.display.screen_off),
            _ => self.wlan.as_ref().map_or(String::new(), |w| duration_text(w.idle_off_s)),
        }
    }

    fn draw_page(&self, c: &mut Canvas, th: &Theme, page: Page, sel: usize) {
        let f = &fonts().s;
        let name = self.categories().iter().find(|(_, p)| *p == page).map_or(text::TERMINAL, |(n, _)| n);
        let crumbs: Vec<&str> = match page {
            Page::DisableUsb => vec![text::SETTINGS, text::DEVELOPER],
            Page::Computers | Page::Revoke(_) => vec![text::SETTINGS, text::DEVELOPER, text::COMPUTERS],
            Page::WifiPassword | Page::WifiForget => vec![text::SETTINGS, text::WIFI],
            Page::BtForget => vec![text::SETTINGS, text::BLUETOOTH],
            _ => vec![text::SETTINGS, name],
        };
        self.bar(c, &crumbs);
        match page {
            Page::Display => {
                let values: Vec<String> = (0..DISPLAY_OPTS.len()).map(|i| format!("← {} →", self.display_value(i))).collect();
                let rows: Vec<Row> = DISPLAY_OPTS.iter().zip(&values).map(|((l, _), v)| Row { label: l, right: v, right_tone: Tone::Live }).collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, (IN_H / CELL_H - 2) as usize, &rows, sel);
                f.draw(c, IN_X, IN_Y + IN_H - CELL_H, DISPLAY_OPTS[sel.min(DISPLAY_OPTS.len() - 1)].1, th.dim);
            }
            Page::Power => {
                let rows: Vec<Row> = POWER_ROWS.iter().map(|l| Row { label: l, right: "", right_tone: Tone::Dim }).collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
            }
            Page::Battery => self.draw_battery(c, th),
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
            Page::Ports => {
                let values: Vec<String> = (0..PORTS.len()).map(|i| format!("← {} →", if self.port_on(i) == Some(true) { text::ON } else { text::OFF })).collect();
                let rows: Vec<Row> = PORTS.iter().zip(&values).map(|((l, _), v)| Row { label: l, right: v, right_tone: Tone::Live }).collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
                f.draw(c, IN_X, IN_Y + IN_H - CELL_H, text::NOTE_PORTS, th.dim);
            }
            Page::Developer => {
                let on = self.adb_on();
                let onoff = |on: bool| format!("← {} →", if on { text::ON } else { text::OFF });
                let (usb, ml) = (onoff(on), onoff(self.megalink_on));
                let ssh = self.ssh_on.map_or_else(|| "Unknown".into(), onoff);
                let count = self.computers.len().to_string();
                let dev = self.dev_rows();
                let rows: Vec<Row> = dev
                    .iter()
                    .map(|r| match r {
                        DevRow::Usb => Row { label: text::USB_DEBUGGING, right: &usb, right_tone: Tone::Live },
                        DevRow::Approved => Row { label: text::APPROVED, right: &count, right_tone: Tone::Dim },
                        DevRow::Megalink => Row { label: text::MEGALINK, right: &ml, right_tone: Tone::Live },
                        DevRow::Ssh => Row { label: "SSH server", right: &ssh, right_tone: Tone::Live },
                        DevRow::WirelessLink => Row { label: "megaLink Wi-Fi", right: "", right_tone: Tone::Dim },
                    })
                    .collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
                let y = IN_Y + rows.len() as i32 * CELL_H;
                let line = |c: &mut Canvas, i: i32, s: &str| f.draw(c, IN_X, y + (1 + i) * CELL_H, s, th.dim);
                if dev.get(sel) == Some(&DevRow::Megalink) {
                    ui::fields(c, th, y, 8 * ui::CELL_W, &[(text::STATUS, if self.megalink_on { text::ON } else { text::OFF })]);
                    for (i, s) in text::MEGALINK_NOTE.iter().enumerate() {
                        line(c, i as i32, s);
                    }
                } else if dev.get(sel) == Some(&DevRow::Ssh) {
                    line(c, 0, "Start or stop SSH for this boot.");
                    line(c, 1, "Existing login credentials apply.");
                } else if dev.get(sel) == Some(&DevRow::WirelessLink) {
                    line(c, 0, "Pair and manage devices here");
                    line(c, 1, "using the built-in keyboard.");
                } else {
                    ui::fields(c, th, y, 8 * ui::CELL_W, &[(text::STATUS, &self.adb_status_text())]);
                    let guide: Vec<&str> = if on { text::ADB_GUIDE_DONE.to_vec() } else { text::ADB_GUIDE.iter().copied().chain([text::ADB_NOTE]).collect() };
                    for (i, s) in guide.iter().take(ui::LIST_ROWS.saturating_sub(rows.len() + 1)).enumerate() {
                        line(c, i as i32, s);
                    }
                }
            }
            Page::Updates => {
                let acts = self.upd_actions();
                let rows: Vec<Row> = acts.iter().map(|(l, r, _)| Row { label: l, right: r, right_tone: Tone::Live }).collect();
                ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
                let mut y = IN_Y + (rows.len() as i32 + 1) * CELL_H;
                if self.upd.busy() || self.upd.state == updates::State::Failed {
                    f.draw(c, IN_X, y, &ui::fit_chars(&self.upd.last, 38), th.dim);
                    y += CELL_H;
                }
                if self.upd.reboot {
                    for (i, line) in text::UPDATES_KERNEL_NOTE.iter().enumerate() {
                        f.draw(c, IN_X, y + i as i32 * CELL_H, line, th.dim);
                    }
                }
            }
            Page::Computers if self.computers.is_empty() => ui::message(c, th, IN_Y, text::NO_COMPUTERS, &text::NO_COMPUTERS_BODY),
            Page::Computers => {
                let rows: Vec<Row> = self
                    .computers
                    .iter()
                    .map(|k| Row { label: if k.label.is_empty() { text::UNKNOWN_COMPUTER } else { &k.label }, right: &k.fingerprint, right_tone: Tone::Dim })
                    .collect();
                ui::page_list(c, th, &rows, sel);
            }
            Page::DisableUsb => ui::message(c, th, IN_Y, "Turn off USB debugging?", &[
                "This disconnects USB sessions.", "", "D   Turn off", "Esc Keep on",
            ]),
            Page::Revoke(i) => {
                if let Some(k) = self.computers.get(i) {
                    let title = ui::fit_chars(&text::revoke_title(if k.label.is_empty() { text::UNKNOWN_COMPUTER } else { &k.label }), 38);
                    let key = format!("{} {}", text::KEY_LABEL, k.fingerprint);
                    ui::message(c, th, IN_Y, &title, &[&key, "", text::REVOKE_BODY[0], text::REVOKE_BODY[1]]);
                }
            }
            Page::Sound => match self.snd_available() {
                None => {
                    let why = match &self.snd {
                        Some(s) if !s.busy => Some(s.problem.as_str()),
                        None if self.sound_unreachable => Some(text::SOUND_ENGINE_NA),
                        _ => None,
                    };
                    self.draw_loading(c, th, text::NO_SOUND, why)
                }
                Some(s) => {
                    let vol = format!("← {}% →", s.volume);
                    let mute = format!("← {} →", if s.muted { text::ON } else { text::OFF });
                    let rows = [Row { label: text::VOLUME, right: &vol, right_tone: Tone::Live }, Row { label: text::MUTE, right: &mute, right_tone: Tone::Live }];
                    ui::list(c, th, IN_X, IN_Y, IN_W, rows.len(), &rows, sel);
                    let out = ui::fit_chars(&s.output, 30);
                    ui::fields(c, th, IN_Y + 3 * CELL_H, 8 * ui::CELL_W, &[(text::OUTPUT, &out)]);
                    f.draw(c, IN_X, IN_Y + IN_H - CELL_H, text::NOTE_SOUND, th.dim);
                }
            },
            Page::Wifi => self.draw_wifi(c, th, sel),
            Page::Bluetooth => self.draw_bluetooth(c, th, sel),
            Page::BtForget => {
                let name = self.blue_target.as_ref().map_or("", |d| d.name.as_str());
                ui::message(c, th, IN_Y, &ui::fit_chars(&text::forget_title(name), 38), &text::BT_FORGET_BODY);
            }
            Page::WifiPassword => {
                let ssid = self.wlan_target.as_ref().map_or("", |n| n.ssid.as_str());
                f.draw(c, IN_X, IN_Y, &ui::fit_chars(&text::password_for(ssid), 38), th.text);
                let typed: Vec<char> = self.password.chars().collect();
                let shown: String = typed[typed.len().saturating_sub(36)..].iter().chain(['_'].iter()).collect();
                let s = ui::select_box(c, th, IN_X, IN_Y + 2 * CELL_H, IN_W, CELL_H, true, false);
                f.draw(c, IN_X + 4, IN_Y + 2 * CELL_H, &shown, s.fg);
                let rule = if self.wlan_target.as_ref().is_some_and(|n| n.wep) { text::PASSWORD_WEP } else { text::PASSWORD_WPA };
                for (i, line) in [text::PASSWORD_HINT, rule].iter().enumerate() {
                    f.draw(c, IN_X, IN_Y + (4 + i as i32) * CELL_H, line, th.dim);
                }
            }
            Page::Reset => ui::message(c, th, IN_Y, text::RESET_TITLE, &text::RESET_BODY),
            Page::WifiForget => {
                let ssid = self.wlan_target.as_ref().map_or("", |n| n.ssid.as_str());
                ui::message(c, th, IN_Y, &ui::fit_chars(&text::forget_title(ssid), 38), &text::FORGET_BODY);
            }
            Page::Coming(what) | Page::Missing(what) => {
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
                let (title, why) = match page {
                    Page::Missing(_) => (text::not_available(what), text::tool_missing(ENGINES_PACKAGE)),
                    _ => (text::status_coming(what), text::COMING_BODY.into()),
                };
                let body: Vec<&str> = now.as_deref().into_iter().chain([why.as_str()]).collect();
                ui::message(c, th, IN_Y, &title, &body);
            }
        }
    }

    fn draw_battery(&self, c: &mut Canvas, th: &Theme) {
        const X: i32 = 30;
        const RIGHT: i32 = W - 4;
        const BASE: i32 = 96;
        const GAP: i32 = 2;
        const STATS: i32 = 118;
        let f = &fonts().s;
        let Some(b) = self.battery() else {
            ui::message(c, th, IN_Y, text::NO_BATTERY, &[]);
            return;
        };
        if self.battery_view == BatteryView::Health {
            let mut rows = vec![("Level", format!("{}%", b.pct)), ("State", b.status.clone())];
            if let Some(v) = b.voltage_mv { rows.push(("Voltage", format!("{}.{:02} V", v / 1000, v % 1000 / 10))); }
            if let Some(i) = b.current_ma { rows.push(("Current", format!("{i} mA"))); }
            if let Some(t) = b.temp_c10 { rows.push(("Temperature", format!("{}.{} °C", t / 10, (t % 10).abs()))); }
            if let Some(n) = b.cycles { rows.push(("Charge cycles", n.to_string())); }
            let rows: Vec<_> = rows.iter().map(|(k, v)| (*k, v.as_str())).collect();
            ui::fields(c, th, IN_Y, 14 * ui::CELL_W, &rows);
            return;
        }
        let now = history::unix_now();
        let weekly = self.battery_view == BatteryView::Week;
        let detailed = self.battery_view == BatteryView::Detail;
        let ago = 6 - self.battery_day;
        let end = if detailed { now.saturating_sub(ago as u64 * history::DAY) } else { now };
        let bars = self.battery_history.bars(end, if weekly { history::Span::Week } else { history::Span::Day });
        let top = if weekly || detailed { 40 } else { 20 };
        if weekly {
            f.draw(c, X, 18, "Daily range / avg (%)", th.text);
        } else if detailed {
            let label = if ago == 0 { "Last 24 hours".into() } else { format!("24h ending {ago}d ago") };
            let left = if self.battery_day > 0 { "← " } else { "  " };
            let right = if self.battery_day < 6 { " →" } else { "" };
            f.draw(c, X, 18, &format!("{left}{label}{right}"), th.text);
        }
        for (y, label) in [top, (top + BASE) / 2, BASE].into_iter().zip(["100", "50", "0"]) {
            c.hline(X, y, RIGHT - X, th.rule);
            f.draw(c, 4, (y - f.ch / 2).max(16), label, th.dim);
        }
        let n = bars.len() as i32;
        let bw = (RIGHT - X - GAP * (n - 1)) / n;
        let height = BASE - top;
        let at_y = |pct: u8| BASE - i32::from(pct) * height / 100;
        for (i, bar) in bars.iter().enumerate() {
            let Some(bar) = bar else { continue };
            let x = X + i as i32 * (bw + GAP);
            if weekly {
                let col = if i == self.battery_day { th.hero } else { th.live };
                c.fill(x + bw / 4, at_y(bar.max), bw / 2, (at_y(bar.min) - at_y(bar.max)).max(1), col);
                c.fill(x + 2, at_y(bar.pct), bw - 4, 2, th.text);
            } else {
                let col = if bar.pct <= 15 { th.tx } else if bar.charging { th.hero } else { th.live };
                c.fill(x, at_y(bar.pct), bw, (BASE - at_y(bar.pct)).max(1), col);
            }
        }
        if bars.iter().all(Option::is_none) {
            f.draw(c, X + 8, top + 16, text::NO_HISTORY, th.dim);
        }
        if weekly {
            for (i, label) in ["-6d", "-5d", "-4d", "-3d", "-2d", "-1d", "now"].into_iter().enumerate() {
                let center = X + i as i32 * (bw + GAP) + bw / 2;
                let selected = i == self.battery_day;
                if selected { c.fill(center - 16, BASE + 2, 32, 16, th.hero); }
                f.draw(c, center - f.width(label) / 2, BASE + 2, label, if selected { th.bg } else { th.dim });
            }
        } else {
            let start_label = if detailed && ago > 0 { format!("{}d ago", ago + 1) } else { history::Span::Day.ago().into() };
            f.draw(c, X, BASE + 2, &start_label, th.dim);
            let label = if detailed && ago > 0 { format!("{ago}d ago") } else { "now".into() };
            f.draw(c, RIGHT - f.width(&label), BASE + 2, &label, th.dim);
        }
        c.hline(4, 114, W - 8, th.rule);
        if weekly || detailed {
            let summary = if weekly { bars[self.battery_day] } else { self.battery_history.bars(end, history::Span::Week)[6] };
            if let Some(bar) = summary {
                f.draw(c, 4, STATS, &format!("Low {}%  High {}%", bar.min, bar.max), th.text);
                f.draw(c, 4, STATS + CELL_H, &format!("Average {}%", bar.pct), th.dim);
            } else {
                f.draw(c, 4, STATS, text::NO_HISTORY, th.dim);
            }
            return;
        }
        let pct = b.pct.min(100);
        let big = format!("{pct}%");
        let l = &fonts().l;
        l.draw(c, 4, STATS, &big, if pct <= 15 { th.tx } else { th.hero });
        let x = 4 + l.width(&big) + 10;
        let room = ((W - 4 - x) / ui::CELL_W) as usize;
        f.draw(c, x, STATS, &ui::fit_chars(&b.status, room), th.text);
        if let Some(minutes) = self.battery_history.estimate_minutes(now, pct as u8, b.charging()) {
            let suffix = if b.charging() { "to full" } else { "left" };
            f.draw(c, x, STATS + CELL_H, &ui::fit_chars(&format!("~{}h {:02}m {suffix}", minutes / 60, minutes % 60), room), th.dim);
        } else {
            let unavailable = b.current_ma.map_or_else(|| "No estimate yet".into(), |i| format!("No estimate · {i} mA"));
            f.draw(c, x, STATS + CELL_H, &ui::fit_chars(&unavailable, room), th.dim);
        }
    }

    /// An on/off switch on row 0, a status line, then a list whose rows count from 1.
    #[allow(clippy::too_many_arguments)]
    fn draw_switch_list(&self, c: &mut Canvas, th: &Theme, sel: usize, name: &str, on: bool, status: (&str, Rgb), rows: &[Row], empty: &str) {
        let f = &fonts().s;
        let toggle = format!("← {} →", if on { text::ON } else { text::OFF });
        let top = [Row { label: name, right: &toggle, right_tone: Tone::Live }];
        ui::list_window(c, th, IN_X, IN_Y, IN_W, 1, &top, if sel == 0 { 0 } else { usize::MAX }, 1, 0);
        f.draw(c, IN_X, IN_Y + CELL_H, &ui::fit_chars(status.0, 38), status.1);
        if !on {
            return;
        }
        if rows.is_empty() {
            f.draw(c, IN_X, IN_Y + 2 * CELL_H, empty, th.dim);
            return;
        }
        let visible = ui::LIST_ROWS - 2;
        let scroll = ui::list_scroll(visible, sel.saturating_sub(1));
        let at = if sel == 0 { usize::MAX } else { sel - 1 - scroll };
        ui::list_window(c, th, IN_X, IN_Y + 2 * CELL_H, IN_W, visible, &rows[scroll.min(rows.len())..], at, rows.len(), scroll);
    }

    /// "Reading…" until the first answer; after a failure, what went wrong.
    fn draw_loading(&self, c: &mut Canvas, th: &Theme, title: &str, err: Option<&str>) {
        match err {
            Some(e) => ui::message(c, th, IN_Y, title, &[&ui::fit_chars(e, 38)]),
            None => _ = fonts().s.draw(c, IN_X, IN_Y, text::READING, th.dim),
        }
    }

    fn draw_wifi(&self, c: &mut Canvas, th: &Theme, sel: usize) {
        let Some(s) = self.wlan_present() else {
            let reading = self.wlan.as_ref().is_none_or(|s| s.job() != WifiJob::None);
            let err = self.wlan_err.as_deref().or((!reading).then_some(text::NO_WIFI_DEVICE));
            return self.draw_loading(c, th, text::NO_WIFI, err);
        };
        let active = s.networks.iter().find(|n| n.active);
        let (line, col) = match (self.wlan_doing(), active) {
            (Some(d), _) => (d, th.live),
            _ if !s.radio => (text::WIFI_IS_OFF.into(), th.dim),
            (None, Some(n)) => (text::wifi_status(&n.ssid, n.signal.min(100) as u8, (!s.ip.is_empty()).then_some(s.ip.as_str())), th.live),
            (None, None) => (text::NOT_CONNECTED.into(), th.dim),
        };
        let rights: Vec<String> = s
            .networks
            .iter()
            .map(|n| match n {
                n if n.active => text::CONNECTED.into(),
                n if n.saved => format!("Saved {}%", n.signal),
                n if !n.secure => format!("Open {}%", n.signal),
                n if n.enterprise => format!("{} {}%", text::ENTERPRISE, n.signal),
                n => format!("{}%", n.signal),
            })
            .collect();
        let rows: Vec<Row> = s.networks.iter().zip(&rights).map(|(n, r)| Row { label: &n.ssid, right: r, right_tone: if n.active { Tone::Live } else { Tone::Dim } }).collect();
        self.draw_switch_list(c, th, sel, text::WIFI, s.radio, (&line, col), &rows, text::NO_NETWORKS);
    }

    fn draw_bluetooth(&self, c: &mut Canvas, th: &Theme, sel: usize) {
        let Some(s) = self.blue_present() else {
            let reading = self.blue.as_ref().is_none_or(|s| s.job() != BtJob::None);
            return self.draw_loading(c, th, text::NO_BLUETOOTH, (!reading).then_some(text::NO_ADAPTER));
        };
        if let Some(p) = &s.prompt {
            let peer = if p.name.is_empty() { self.blue_name(&p.address) } else { p.name.clone() };
            match p.kind() {
                PromptKind::Show => ui::dialog(c, th, text::BT_PAIRING, &[&peer, &text::type_passkey(&p.code), text::BT_OTHER_DEVICE], &[], false),
                PromptKind::Confirm => ui::dialog(c, th, text::BT_PAIRING, &[&peer, &text::bt_confirm(&p.code), text::BT_MATCH], &[], false),
                PromptKind::EnterPin | PromptKind::EnterPasskey => {
                    let shown: String = self.bt_code.chars().chain(['_']).collect();
                    ui::dialog(c, th, text::BT_PAIRING, &[&text::bt_code_for(&peer), &shown, text::BT_CODE_HINT], &[], false);
                }
            }
            return;
        }
        let connected = s.devices.iter().filter(|d| d.connected).count();
        let paired = s.devices.iter().filter(|d| d.paired).count();
        let (line, col) = match self.blue_doing() {
            Some(d) => (d, th.live),
            _ if !s.radio => (text::BT_IS_OFF.into(), th.dim),
            _ => (text::bt_status(paired, connected), if connected > 0 { th.live } else { th.dim }),
        };
        let list = self.blue_list();
        let rows: Vec<Row> = list
            .iter()
            .map(|d| match d {
                d if d.connected => Row { label: &d.name, right: text::CONNECTED, right_tone: Tone::Live },
                d if d.paired => Row { label: &d.name, right: text::PAIRED, right_tone: Tone::Dim },
                d => Row { label: &d.name, right: text::NEW, right_tone: Tone::Dim },
            })
            .collect();
        self.draw_switch_list(c, th, sel, text::BLUETOOTH, s.radio, (&line, col), &rows, text::NO_DEVICES);

    }

    fn draw_prompt(&self, c: &mut Canvas, th: &Theme, p: &adb::Prompt) {
        let f = &fonts().s;
        self.bar(c, &[text::USB_DEBUGGING]);
        f.draw(c, IN_X, IN_Y, &text::prompt_title(self.prompts.len()), th.accent);
        let label = if p.label.is_empty() { text::UNKNOWN_COMPUTER } else { &p.label };
        f.draw(c, IN_X, IN_Y + CELL_H, &ui::fit_chars(label, 38), th.text);
        ui::fields(c, th, IN_Y + 2 * CELL_H, 4 * ui::CELL_W, &[(text::KEY_LABEL, &p.fingerprint)]);
        let rows = [text::ALLOW_ONCE, text::ALWAYS_ALLOW, text::DENY].map(|label| Row { label, right: "", right_tone: Tone::Dim });
        ui::list(c, th, IN_X, IN_Y + 3 * CELL_H + CELL_H / 2, IN_W, rows.len(), &rows, self.prompt_sel);
        ui::softkey_bar(c, th, &self.softkeys());
    }

    fn draw_locked(&self, c: &mut Canvas, th: &Theme) {
        c.clear(th.bg);
        let big = &fonts().l;
        let mut source = Canvas::new();
        source.clear(th.bg);
        big.draw(&mut source, 0, 0, &self.clock, th.hero);
        let width = big.width(&self.clock);
        let left = W / 2 - width;
        let top = if self.notices.is_empty() { 20 } else { 0 };
        c.note_text(left, top, width * 2, big.ch * 2, &self.clock);
        for y in 0..big.ch {
            for x in 0..width {
                if source.px[(y * W + x) as usize] == th.hero.to565() {
                    c.fill(left + x * 2, top + y * 2, 2, 2, th.hero);
                }
            }
        }
        let local = clock::now();
        let mut date = clock::date(&local, &clock::time_locale());
        if let Some(b) = self.battery() {
            date.push_str(&format!("  ·  {}%", b.pct));
        }
        ui::center_line(c, top + 65, &ui::fit_chars(&date, 39), th.text);
        if !self.notices.is_empty() {
            let active = Rgb(72, 235, 126);
            c.round_fill(8, 87, W - 16, 53, 8, th.panel);
            c.round_fill(15, 97, 4, 33, 2, active);
            let f = &fonts().s;
            let index = ((local.hour * 60 + local.min) as usize) % self.notices.len();
            if let Some((title, detail)) = self.notices.values().nth(index) {
                let page = if self.notices.len() > 1 { format!("{}/{}", index + 1, self.notices.len()) } else { String::new() };
                f.draw(c, 28, 95, &ui::fit_chars(title, 34usize.saturating_sub(page.len())), active);
                f.draw(c, W - 16 - f.width(&page), 95, &page, th.dim);
                f.draw(c, 28, 115, &ui::fit_chars(detail, 34), active);
            }
        }
        ui::center_line(c, 146, text::UNLOCK_HINT, th.dim);
    }

    fn tap_to_unlock(&mut self, k: Key, now: Instant) {
        let n = match self.taps {
            Some((key, n, since)) if key == k && now.duration_since(since) <= UNLOCK_TAPS_WITHIN => n + 1,
            _ => 1,
        };
        if n >= UNLOCK_TAPS {
            self.taps = None;
            self.pop();
            self.battery_alarms(now);
        } else {
            let since = if n == 1 { now } else { self.taps.map_or(now, |t| t.2) };
            self.taps = Some((k, n, since));
        }
    }

    pub fn lock(&mut self) {
        self.taps = None;
        self.help = false;
        self.toast = None;
        self.quiet_refresh = true;
        self.dirty = true;
        self.stack.push(Screen::Locked);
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

const CATEGORIES: [(&str, Page); 10] = [
    (text::DISPLAY, Page::Display),
    (text::BATTERY, Page::Battery),
    (text::POWER, Page::Power),
    (text::ABOUT, Page::About),
    (text::WIFI, Page::Wifi),
    (text::BLUETOOTH, Page::Bluetooth),
    (text::SOUND, Page::Sound),
    (text::PORTS, Page::Ports),
    (text::UPDATES, Page::Coming(text::UPDATES)),
    (text::RESET, Page::Reset),
];

const DISPLAY_OPTS: [(&str, &str); 5] = [
    (text::THEME, text::NOTE_THEME),
    (text::HOME_LAYOUT, text::NOTE_LAYOUT),
    (text::BRIGHTNESS, text::NOTE_BRIGHTNESS),
    (text::SCREEN_OFF, text::NOTE_SCREEN_OFF),
    (text::WIFI_IDLE, text::NOTE_WIFI_IDLE),
];
const PORTS: [(&str, &str); 2] = [(text::EXT_5V, "ext_5v_out"), (text::GROVE_5V, "grove_5v_out")];

fn duration_text(secs: u32) -> String {
    match secs {
        0 => text::NEVER.into(),
        v if v % 60 == 0 => format!("{} min", v / 60),
        v => format!("{v} s"),
    }
}

fn mute_toggle() -> SoundOp {
    SoundOp::SetMute(sound_api::SetMute { mode: sound_api::Mute::Toggle as i32 })
}

fn cycle(i: usize, n: usize, forward: bool) -> usize {
    match n {
        0 => 0,
        _ if forward => (i.min(n - 1) + 1) % n,
        _ => (i.min(n - 1) + n - 1) % n,
    }
}

/// Saves `c` as `~/Pictures/pupinui/pupinui-<date>-<time>[-n].png`; returns the file name.
pub fn save_screenshot(c: &Canvas) -> std::io::Result<String> {
    let home = std::env::var_os("HOME").ok_or_else(|| std::io::Error::other("no HOME"))?;
    let dir = PathBuf::from(home).join("Pictures/pupinui");
    std::fs::create_dir_all(&dir)?;
    let t = clock::now();
    let stem = format!("pupinui-{}{:02}{:02}-{:02}{:02}{:02}", t.year, t.month, t.day, t.hour, t.min, t.sec);
    let name = (1..)
        .map(|n| if n == 1 { format!("{stem}.png") } else { format!("{stem}-{n}.png") })
        .find(|n| std::fs::symlink_metadata(dir.join(n)).is_err())
        .unwrap_or_default();
    pupin_gfx::image::save_png(c, &dir.join(&name))?;
    Ok(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bt_link::FakeBt;
    use crate::sound_link::FakeSound;
    use crate::wifi_link::FakeWifi;
    use std::rc::Rc;

    struct T {
        app: App,
        /// Answer the app's Wi-Fi and Bluetooth calls in `settle`.
        wifi: Option<Rc<RefCell<FakeWifi>>>,
        bt: Option<Rc<RefCell<FakeBt>>>,
        sound: Option<Rc<RefCell<FakeSound>>>,
        root: PathBuf,
        t0: Instant,
    }

    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn setup(tag: &str, apps: &[&str]) -> T {
        setup_with(tag, apps, None)
    }

    fn setup_with(tag: &str, apps: &[&str], adb: Option<Box<dyn Adb>>) -> T {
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
        let t0 = Instant::now();
        let cfg = Config {
            settings: Settings::default(),
            settings_path: Some(root.join("settings.txt")),
            sources: vec![Source::native(&appdir)],
            dirs: Some(dirs),
            probe: Box::new(FakeProbe),
            adb,
            megalink: None,
            ssh: None,
            updates: None,
            leds: None,
            selftest: None,
            selftest_file: Some(root.join("state/selftest.txt")),
            key_positions: false,
            wake: crate::jobs::no_wake(),
        };
        let mut app = App::new(cfg, t0);
        app.start_usb_debugging();
        app.power_news(PowerNews::State(sample_power()), t0);
        T { app, wifi: None, bt: None, sound: None, root, t0 }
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
        assert!(saved.contains("home: grid") && !saved.contains("theme"), "the display engine keeps the theme");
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
        assert_eq!(t.app.launch.take().as_deref(), Some("a5"));
        t.app.key(Key::Left, now);
        assert_eq!(t.app.sel, 2);
    }

    #[test]
    fn fzxc_are_arrows_on_home_until_typing_starts() {
        let mut t = setup("fzxc", &["Car", "Fox", "Zed", "Xen"]);
        let now = t.t0;
        let right = t.app.nav(Key::Right);
        assert_ne!(right, t.app.sel);
        t.app.key(Key::Char('c'), now);
        assert_eq!(t.app.sel, right, "c is Right");
        assert!(t.app.prefix.is_empty());
        let down = t.app.nav(Key::Down);
        assert_ne!(down, t.app.sel);
        t.app.key(Key::Char('x'), now);
        assert_eq!(t.app.sel, down, "x is Down");
        let up = t.app.nav(Key::Up);
        t.app.key(Key::Char('f'), now);
        assert_eq!(t.app.sel, up, "f is Up");
        let left = t.app.nav(Key::Left);
        t.app.key(Key::Char('z'), now);
        assert_eq!(t.app.sel, left, "z is Left");
        t.app.key(Key::Char('F'), now);
        assert_eq!(t.app.entries[t.app.sel].name, "Fox", "Shift+F starts a jump");
        t.app.key(Key::Esc, now);
        t.app.key(Key::Char('m'), now);
        assert!(t.app.prefix.is_empty(), "a letter that matches nothing does not start typing");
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
        assert_eq!(t.app.entries[t.app.sel].name, "RF Heatmap", "f types once a name is being typed");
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
        t.app.display.screen_off = 30;
        assert_eq!(t.app.engine_light(), display_api::Light::On);
        t.app.tick(t0 + Duration::from_secs(29));
        assert_eq!(t.app.light, Light::On);
        assert_eq!(t.app.next_deadline(t0 + Duration::from_secs(29)).map(|d| d <= t0 + Duration::from_secs(30)), Some(true));
        t.app.tick(t0 + Duration::from_secs(30));
        assert_eq!((t.app.light, t.app.engine_light()), (Light::Dim, display_api::Light::Dim));
        t.app.tick(t0 + Duration::from_secs(40));
        assert_eq!((t.app.light, t.app.engine_light()), (Light::Off, display_api::Light::Off));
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

    fn power(t: &mut T, pct: u32, low: bool, empty: bool, at: Instant) {
        let battery = Battery { pct, status: "Discharging".into(), ..Default::default() };
        t.app.power_news(PowerNews::State(PowerState { battery: Some(battery), low, empty, shutdown: Shutdown::None as i32 }), at);
    }

    fn low_toast(t: &T) -> bool {
        t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains('%'))
    }

    #[test]
    fn the_battery_page_explains_an_unavailable_runtime_estimate() {
        let mut t = setup("battery-no-estimate", &[]);
        t.app.key(Key::Enter, t.t0);
        t.app.key(Key::Down, t.t0);
        t.app.key(Key::Enter, t.t0);
        let mut c = Canvas::new();
        t.app.draw(&mut c);
        let text = t.app.text_dump(&c);
        assert!(text.contains("No estimate"), "{text}");
        assert!(text.contains("-210 mA"), "{text}");
        assert!(!text.contains("Estimating"), "{text}");
        assert!(c.layout_problems().is_empty(), "{:?}", c.layout_problems());
    }

    #[test]
    fn the_battery_page_charts_a_day_and_switches_to_a_week() {
        let mut t = setup("battery-chart", &[]);
        let t0 = t.t0;
        t.app.battery_history = history::demo(history::unix_now());
        t.app.key(Key::Enter, t0);
        t.app.key(Key::Down, t0);
        t.app.key(Key::Enter, t0);
        let mut c = Canvas::new();
        t.app.draw(&mut c);
        let text = t.app.text_dump(&c);
        assert!(text.contains("24h ago"), "{text}");
        assert!(text.contains("now"), "{text}");
        assert!(text.contains("66%"), "{text}");
        assert!(text.contains("Discharging"), "{text}");
        assert!(text.contains("~3h 40m left"), "{text}");
        assert!(c.layout_problems().is_empty(), "{:?}", c.layout_problems());
        t.app.key(Key::Right, t0);
        t.app.draw(&mut c);
        let text = t.app.text_dump(&c);
        assert!(text.contains("Daily range / avg (%)"), "{text}");
        assert!(text.contains("-6d"), "{text}");
        assert!(text.contains("now"), "{text}");
        assert!(text.contains("View day"), "{text}");
        t.app.key(Key::Left, t0);
        t.app.key(Key::Enter, t0);
        t.app.draw(&mut c);
        assert!(t.app.text_dump(&c).contains("24h ending 1d ago"));
        assert!(c.layout_problems().is_empty(), "{:?}", c.layout_problems());
        t.app.key(Key::Left, t0);
        t.app.draw(&mut c);
        assert!(t.app.text_dump(&c).contains("24h ending 2d ago"));
        t.app.key(Key::Right, t0);
        t.app.draw(&mut c);
        assert!(t.app.text_dump(&c).contains("24h ending 1d ago"));
        for _ in 0..8 { t.app.key(Key::Left, t0); }
        assert_eq!(t.app.battery_day, 0);
        for _ in 0..8 { t.app.key(Key::Right, t0); }
        assert_eq!(t.app.battery_day, 6);
        t.app.key(Key::Left, t0);
        t.app.key(Key::Esc, t0);
        assert_eq!(t.app.battery_day, 5);
        t.app.key(Key::Esc, t0);
        t.app.key(Key::Enter, t0);
        t.app.draw(&mut c);
        assert!(t.app.text_dump(&c).contains("Charge cycles"));
        assert!(c.layout_problems().is_empty(), "{:?}", c.layout_problems());
    }

    #[test]
    fn the_low_warning_shows_once_per_low_spell() {
        let mut t = setup("low", &[]);
        let t0 = t.t0;
        power(&mut t, 14, true, false, t0);
        assert!(low_toast(&t));
        t.app.toast = None;
        power(&mut t, 13, true, false, t0);
        assert!(!low_toast(&t), "no second warning");
        power(&mut t, 19, false, false, t0);
        power(&mut t, 15, true, false, t0);
        assert!(low_toast(&t), "a new low spell warns again");
    }

    #[test]
    fn the_low_warning_waits_for_the_screen() {
        let mut t = setup("lowoff", &[]);
        let t0 = t.t0;
        t.app.light = Light::Off;
        power(&mut t, 14, true, false, t0);
        assert!(!low_toast(&t));
        t.app.key(Key::Right, t0);
        assert!(low_toast(&t), "shown on wake");
    }

    #[test]
    fn cancelled_countdown_restores_lock_and_warning_waits_for_unlock() {
        let mut t = setup("locked-power", &[]);
        let now = t.t0;
        t.app.key(Key::Lock, now);
        t.app.needs_draw();
        power(&mut t, 2, true, true, now);
        assert!(t.app.counting() && t.app.needs_draw());
        power(&mut t, 8, true, false, now);
        assert!(t.app.locked() && t.app.needs_draw());
        assert!(!low_toast(&t));
        t.app.key(Key::Lock, now);
        assert!(low_toast(&t));
    }

    #[test]
    fn empty_counts_down_then_powers_off() {
        let mut t = setup("empty", &[]);
        let t0 = t.t0;
        t.app.light = Light::Off;
        power(&mut t, 3, true, true, t0);
        assert!(t.app.counting());
        assert_eq!(t.app.light, Light::On, "the countdown turns the screen on");
        assert!(screen_text(&t.app).contains("Power off in"));
        t.app.key(Key::Esc, t0);
        t.app.tick(t0 + Duration::from_secs(9));
        assert_eq!(t.app.power, None);
        t.app.tick(t0 + COUNTDOWN);
        assert_eq!(t.app.power, Some(Power::Off));
    }

    #[test]
    fn the_countdown_stops_once_no_longer_empty() {
        let mut t = setup("charge", &[]);
        let t0 = t.t0;
        power(&mut t, 2, true, true, t0);
        assert!(t.app.counting());
        power(&mut t, 2, false, false, t0 + Duration::from_secs(1));
        assert!(!t.app.counting());
        t.app.tick(t0 + COUNTDOWN);
        assert_eq!(t.app.power, None);
    }

    #[test]
    fn a_failed_power_off_does_not_loop_or_keep_the_screen_on() {
        let mut t = setup("failed", &[]);
        let t0 = t.t0;
        power(&mut t, 3, true, true, t0);
        let t1 = t0 + COUNTDOWN;
        t.app.tick(t1);
        assert_eq!(t.app.power.take(), Some(Power::Off));
        t.app.power_news(PowerNews::ShutdownFailed("denied".into()), t1);
        assert_eq!(t.app.top(), Screen::Home);
        for s in [60, 120, 180] {
            power(&mut t, 3, true, true, t1 + Duration::from_secs(s));
            t.app.tick(t1 + Duration::from_secs(s));
        }
        assert!(!t.app.counting(), "no second countdown while still empty");
        assert_eq!(t.app.light, Light::Off, "the screen goes off as usual");
        power(&mut t, 7, true, false, t1 + Duration::from_secs(200));
        power(&mut t, 3, true, true, t1 + Duration::from_secs(300));
        assert!(t.app.counting(), "empty again after it was not re-arms it");
    }

    #[test]
    fn a_shutdown_asked_for_elsewhere_shows_here() {
        let mut t = setup("remote", &[]);
        let t0 = t.t0;
        let state = PowerState { battery: None, low: false, empty: false, shutdown: Shutdown::Reboot as i32 };
        t.app.power_news(PowerNews::State(state), t0);
        assert_eq!(t.app.top(), Screen::Stopping { power: Power::Reboot, since: t0 });
        assert_eq!(t.app.power, None, "the engine is already on it");
        t.app.power_news(PowerNews::ShutdownFailed("no".into()), t0);
        assert_eq!(t.app.top(), Screen::Home);
    }

    #[test]
    fn lock_ignores_keys_until_tab_is_held_again() {
        let mut t = setup("lock", &["Radio"]);
        let t0 = t.t0;
        t.app.key(Key::Esc, t0);
        t.app.key(Key::Enter, t0);
        assert_eq!(t.app.top(), Screen::Locked, "Lock is first in the power menu");
        assert!(screen_text(&t.app).contains(text::UNLOCK_HINT));
        for k in [Key::Enter, Key::Esc, Key::Char('r'), Key::Down, Key::Help, Key::Enter, Key::Enter] {
            t.app.key(k, t0);
        }
        for _ in 0..5 {
            t.app.key_repeat(Key::Enter, t0);
        }
        assert_eq!(t.app.top(), Screen::Locked);
        t.app.key(Key::Lock, t0);
        assert_eq!(t.app.top(), Screen::Home);
        t.app.key(Key::Enter, t0);
        t.app.key(Key::Lock, t0);
        assert_eq!(t.app.top(), Screen::Locked, "holding Tab locks from anywhere");
        t.app.key(Key::Lock, t0);
        assert!(matches!(t.app.top(), Screen::Settings { .. }), "and unlocks back to where it was");
    }

    #[test]
    fn three_presses_at_once_unlock_and_go_no_further() {
        let mut t = setup("taps2", &[]);
        let t0 = t.t0;
        t.app.key(Key::Lock, t0);
        for _ in 0..3 {
            t.app.key(Key::Enter, t0);
        }
        assert_eq!(t.app.stack, vec![Screen::Home]);
    }

    #[test]
    fn three_quick_presses_of_one_key_unlock() {
        let mut t = setup("taps", &[]);
        let t0 = t.t0;
        t.app.key(Key::Lock, t0);
        t.app.key(Key::Char('a'), t0);
        t.app.key(Key::Char('a'), t0 + Duration::from_millis(400));
        t.app.key(Key::Char('a'), t0 + UNLOCK_TAPS_WITHIN + Duration::from_millis(1));
        assert_eq!(t.app.top(), Screen::Locked, "too slow");
        let t1 = t0 + Duration::from_secs(5);
        for i in 0..3 {
            t.app.key(Key::Enter, t1 + Duration::from_millis(300 * i));
        }
        assert_eq!(t.app.top(), Screen::Home);
    }

    #[test]
    fn lock_does_not_cover_the_low_battery_countdown() {
        let mut t = setup("lockcount", &[]);
        let t0 = t.t0;
        t.app.key(Key::Lock, t0);
        power(&mut t, 2, true, true, t0);
        assert!(t.app.counting());
        t.app.key(Key::Lock, t0 + Duration::from_secs(1));
        assert!(t.app.counting(), "Tab neither hides nor stalls the countdown");
        assert!(matches!(t.app.top(), Screen::Countdown { .. }));
    }

    #[test]
    fn a_power_off_that_never_happens_returns_home() {
        let mut t = setup("stuck", &[]);
        let t0 = t.t0;
        t.app.key(Key::Esc, t0);
        t.app.key(Key::Down, t0);
        t.app.key(Key::Enter, t0);
        assert_eq!(t.app.power.take(), Some(Power::Off));
        assert_eq!(t.app.next_deadline(t0).map(|d| d <= t0 + STOP_TIMEOUT), Some(true));
        t.app.tick(t0 + STOP_TIMEOUT);
        assert!(!t.app.stopping());
        assert!(t.app.toast.as_ref().is_some_and(|(m, _, _)| m.contains(text::POWER_NO_ANSWER)));
    }

    #[test]
    fn held_key_repeats_do_not_keep_the_screen_awake() {
        let mut t = setup("repeat", &["A", "B", "C", "D", "E"]);
        let t0 = t.t0;
        t.app.display.screen_off = 30;
        t.app.key(Key::Right, t0);
        t.app.key_repeat(Key::Right, t0 + Duration::from_secs(29));
        assert_eq!(t.app.sel, 2);
        t.app.tick(t0 + Duration::from_secs(30));
        assert_eq!(t.app.light, Light::Dim);
        t.app.key_repeat(Key::Right, t0 + Duration::from_secs(31));
        assert_eq!((t.app.light, t.app.sel), (Light::Dim, 2), "a repeat neither wakes nor moves");
    }

    #[test]
    fn the_app_to_launch_is_found_by_id_after_a_rescan() {
        let mut t = setup("relaunch", &["Bravo", "Charlie"]);
        t.app.key(Key::Right, t.t0);
        t.app.key(Key::Right, t.t0);
        t.app.key(Key::Enter, t.t0);
        let early = t.root.join("apps/alpha.desktop");
        std::fs::write(&early, "[Desktop Entry]\nName=Alpha\nExec=true\n").unwrap();
        std::fs::File::options().write(true).open(&early).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_secs(10)).unwrap();
        t.app.on_change(Change::Apps, t.t0);
        assert_eq!(t.app.apps[0].name, "Alpha", "the new app sorts first");
        let id = t.app.launch.take().unwrap();
        assert_eq!(t.app.apps.iter().find(|a| a.id == id).map(|a| a.name.as_str()), Some("Bravo"));
    }

    #[test]
    fn a_failed_settings_save_is_retried() {
        let mut t = setup("dirty", &[]);
        std::fs::write(t.root.join("blocker"), "").unwrap();
        t.app.settings_path = Some(t.root.join("blocker/settings.txt"));
        t.app.settings.bridge = true;
        t.app.settings_dirty = true;
        t.app.save_settings();
        assert!(t.app.settings_dirty, "still to be saved");
        t.app.settings_path = Some(t.root.join("settings.txt"));
        t.app.save_settings();
        assert!(!t.app.settings_dirty);
        assert!(std::fs::read_to_string(t.root.join("settings.txt")).unwrap().contains("bridge: on"));
    }

    #[test]
    fn older_radio_advertises_only_its_public_scan_tile() {
        let mut t = setup("legacy-notice", &[]);
        let file = t.app.dirs.as_ref().unwrap().status.join("subghz");
        std::fs::write(&file, "RX · Scanning").unwrap();
        t.app.refresh_all(t.t0);
        t.app.lock();
        assert!(t.app.legacy_scan);
        assert!(screen_text(&t.app).contains("Scan & save · Scanning"));
        std::fs::write(&file, "RX · Scanning\nlock:Native\n3 remotes found").unwrap();
        t.app.on_change(Change::Status("subghz".into()), t.t0);
        assert!(!t.app.legacy_scan);
        assert!(screen_text(&t.app).contains("3 remotes found"));
        std::fs::remove_file(&file).unwrap();
        t.app.on_change(Change::Status("subghz".into()), t.t0);
        assert!(t.app.notices.is_empty());
    }

    #[test]
    fn lock_panel_only_shows_public_notices_and_refreshes_on_the_minute() {
        let mut t = setup("lock-notices", &["Radio"]);
        let a = &mut t.app;
        a.display.screen_off = 0;
        let file = a.dirs.as_ref().unwrap().status.join("radio");
        let update = |a: &mut App, contents: &str| {
            std::fs::write(&file, contents).unwrap();
            a.on_change(Change::Status("radio".into()), t.t0);
        };
        update(a, "private tile\nprivate detail");
        a.key(Key::Lock, t.t0);
        assert!(a.needs_draw());
        assert!(!screen_text(a).contains("private"));
        update(a, "RX\nlock:Scan & save · Scanning\n1 remote found");
        assert!(a.needs_draw());
        assert!(screen_text(a).contains("1 remote found"));
        update(a, "RX\nlock:Scan & save · Scanning\n2 remotes found");
        a.dirty = true;
        assert!(!a.needs_draw());
        a.tick(a.minute_at);
        assert!(a.needs_draw());
        assert!(screen_text(a).contains("2 remotes found"));
        update(a, "");
        assert!(a.needs_draw());
        assert!(!screen_text(a).contains("Scanning"));
        a.set_light(Light::Dim, t.t0);
        update(a, "tile\nlock:Recorder\nIn progress");
        assert!(!a.needs_draw());
        a.key(Key::Enter, t.t0);
        assert!(a.needs_draw());
        assert!(screen_text(a).contains("Recorder"));
        assert!(a.locked());
    }

    #[test]
    fn status_lines_and_toasts_from_files() {
        let mut t = setup("status", &["Radio"]);
        t.app.lines.insert("subghz".into(), "RX · Scanning".into());
        assert!(screen_text(&t.app).contains("RX  "));
        t.app.lines.remove("subghz");
        assert!(!t.app.status_clock().starts_with("RX"));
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
    fn display_settings_change_with_arrows_and_go_to_their_owners() {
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
        assert!(saved.contains("home: carousel"), "{saved}");
        t.app.key(Key::BrightnessDown, now);
        assert_eq!(t.app.display.brightness, 50);
        let theme = DisplayOp::SetTheme(SetTheme { name: "Instrument".into() });
        assert_eq!(t.app.display_calls, [theme, DisplayOp::SetBrightness(SetBrightness { pct: 50 })], "theme and brightness go to the display engine");
    }

    fn display_state(theme: &str, light: display_api::Light) -> display_api::State {
        display_api::State { brightness: 40, screen_off_s: 30, theme: theme.into(), light: light as i32, themes: Vec::new() }
    }

    #[test]
    fn the_display_engine_sets_the_theme_and_others_set_the_light() {
        let mut t = setup("display-news", &[]);
        let t0 = t.t0;
        t.app.display_news(DisplayNews::Settled(display_state("Instrument", display_api::Light::On)), t0);
        assert_eq!((t.app.theme().name, t.app.display.brightness, t.app.display.screen_off), ("Instrument", 40, 30));
        t.app.display_news(DisplayNews::Changed(display_state("Instrument", display_api::Light::Off)), t0);
        assert_eq!(t.app.light, Light::Off, "a remote screen-off");
        let t1 = t0 + Duration::from_secs(100);
        t.app.display_news(DisplayNews::Changed(display_state("Console", display_api::Light::On)), t1);
        assert_eq!((t.app.light, t.app.theme().name), (Light::On, "Console"), "a remote wake");
        t.app.tick(t1 + Duration::from_secs(29));
        assert_eq!(t.app.light, Light::On, "the wake counts as activity");
        t.app.display_news(DisplayNews::Settled(display_state("Console", display_api::Light::Off)), t1);
        assert_eq!(t.app.light, Light::On, "only others' changes move the light");
        assert!(t.app.display_calls.is_empty());
    }

    #[test]
    fn old_display_settings_leave_the_file_once_the_engine_has_them() {
        let mut t = setup("display-old", &[]);
        t.app.settings = Settings::parse("theme: Instrument\nhome: carousel\nbrightness: 30\n");
        let saved = || std::fs::read_to_string(t.root.join("settings.txt")).unwrap_or_default();
        let state = display_state("Console", display_api::Light::On);
        t.app.display_news(DisplayNews::Settled(state.clone()), t.t0);
        let theme = DisplayOp::SetTheme(SetTheme { name: "Instrument".into() });
        assert_eq!(t.app.display_calls, [theme.clone(), DisplayOp::SetBrightness(SetBrightness { pct: 30 })]);
        assert_eq!((t.app.theme().name, t.app.display.brightness), ("Instrument", 30));
        t.app.display_calls.clear();
        t.app.display_news(DisplayNews::Failed("lost".into()), t.t0);
        assert_eq!(t.app.theme().name, "Console", "back to what the engine has");
        t.app.display_news(DisplayNews::Settled(state.clone()), t.t0);
        assert_eq!(t.app.display_calls.len(), 2, "sent again after a failure");
        t.app.display_calls.clear();
        let has_theme = display_api::State { theme: "Instrument".into(), ..state.clone() };
        t.app.display_news(DisplayNews::Settled(has_theme.clone()), t.t0);
        assert!(t.app.display_calls.is_empty() && !saved().contains("home: carousel"), "not saved before the engine has all of it");
        t.app.display_news(DisplayNews::Settled(display_api::State { brightness: 30, ..has_theme }), t.t0);
        assert!(saved().contains("home: carousel") && !saved().contains("theme") && !saved().contains("brightness"), "{}", saved());
        t.app.display_news(DisplayNews::Settled(state), t.t0);
        assert!(t.app.display_calls.is_empty(), "handed over once");
    }

    #[test]
    fn a_new_choice_beats_an_old_display_setting() {
        let mut t = setup("display-newer", &[]);
        t.app.settings = Settings::parse("brightness: 30\n");
        t.app.key(Key::BrightnessDown, t.t0);
        t.app.display_calls.clear();
        t.app.display_news(DisplayNews::Settled(display_state("Console", display_api::Light::On)), t.t0);
        assert!(t.app.display_calls.is_empty() && t.app.settings.old_display.is_empty());
    }

    #[test]
    fn mirror_mode_asks_for_a_dim_screen() {
        let mut t = setup("display-mirror", &[]);
        t.app.set_mirror(true, t.t0);
        assert_eq!((t.app.light, t.app.engine_light()), (Light::On, display_api::Light::Dim));
    }

    #[derive(Default)]
    struct AdbState {
        on: bool,
        usb: String,
        computers: Vec<adb::Computer>,
        allowed: Vec<String>,
        fail: bool,
    }

    #[derive(Clone, Default)]
    struct FakeAdb(Rc<RefCell<AdbState>>);

    impl Adb for FakeAdb {
        fn status(&self) -> std::io::Result<adb::Status> {
            let s = self.0.borrow();
            Ok(adb::Status { adbd: (if s.on { "active" } else { "inactive" }).into(), usb: s.usb.clone() })
        }
        fn list(&self) -> std::io::Result<Vec<adb::Computer>> {
            Ok(self.0.borrow().computers.clone())
        }
        fn set_enabled(&self, on: bool) -> std::io::Result<()> {
            if self.0.borrow().fail {
                return Err(std::io::Error::other("sudo: a password is required"));
            }
            self.0.borrow_mut().on = on;
            Ok(())
        }
        fn allow(&self, key: &str) -> std::io::Result<()> {
            if self.0.borrow().fail {
                return Err(std::io::Error::other("disk full"));
            }
            let p = adb::Prompt::new(key).unwrap();
            let mut s = self.0.borrow_mut();
            s.allowed.push(key.into());
            s.computers.push(adb::Computer { fingerprint: p.fingerprint, label: p.label });
            Ok(())
        }
        fn revoke(&self, fp: &str) -> std::io::Result<()> {
            self.0.borrow_mut().computers.retain(|c| c.fingerprint != fp);
            Ok(())
        }
    }

    const KEY2: &str = "aGVsbG8gd29ybGQ= bob@desk";

    #[derive(Clone, Default)]
    struct FakeUpdates(Rc<RefCell<(updates::Status, Vec<bool>)>>);

    impl Updates for FakeUpdates {
        fn start(&self, install: bool) -> std::io::Result<()> {
            let mut s = self.0.borrow_mut();
            s.1.push(install);
            s.0.state = if install { updates::State::Installing } else { updates::State::Checking };
            s.0.last = "Get:1 https://drobilica.com/apt".into();
            Ok(())
        }
        fn status(&self) -> std::io::Result<updates::Status> {
            Ok(self.0.borrow().0.clone())
        }
    }

    fn open_updates(t: &mut T, now: Instant) {
        t.app.key(Key::Enter, now);
        let cats = t.app.categories();
        let i = cats.iter().position(|c| c.1 == Page::Updates).expect("Updates offered");
        for _ in 0..i {
            t.app.key(Key::Down, now);
        }
        t.app.key(Key::Enter, now);
        assert!(t.app.upd_page_open());
    }

    #[test]
    fn updates_check_install_then_reboot() {
        let mut t = setup("updates", &["A"]);
        let fake = FakeUpdates::default();
        t.app.updates = Some(Box::new(fake.clone()));
        let now = t.t0;
        open_updates(&mut t, now);
        assert!(screen_text(&t.app).contains("Not checked"));
        t.app.key(Key::Enter, now);
        assert_eq!(fake.0.borrow().1, [false]);
        assert!(screen_text(&t.app).contains("Checking"));
        let poll = t.app.next_deadline(now).unwrap();
        assert!(poll <= now + UPD_POLL, "polls while apt runs");
        fake.0.borrow_mut().0 = updates::Status { state: updates::State::Checked, count: 2, ..Default::default() };
        t.app.tick(now + UPD_POLL);
        let shown = screen_text(&t.app);
        assert!(shown.contains("2 updates") && shown.contains("Install updates"), "{shown}");
        t.app.key(Key::Down, now);
        t.app.key(Key::Enter, now + UPD_POLL);
        assert_eq!(fake.0.borrow().1, [false, true]);
        fake.0.borrow_mut().0 = updates::Status { state: updates::State::Installed, reboot: true, ui: true, ..Default::default() };
        t.app.tick(now + 3 * UPD_POLL);
        let shown = screen_text(&t.app);
        assert!(shown.contains("Reboot to finish") && !shown.contains("Restart home"), "{shown}");
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.power.take(), Some(Power::Reboot));
    }

    #[test]
    fn a_new_home_screen_asks_for_a_restart_and_updates_stay_hidden_without_a_helper() {
        let mut t = setup("updates-ui", &["A"]);
        assert!(!t.app.categories().iter().any(|c| c.1 == Page::Updates));
        let fake = FakeUpdates::default();
        fake.0.borrow_mut().0 = updates::Status { state: updates::State::Installed, ui: true, ..Default::default() };
        t.app.updates = Some(Box::new(fake));
        let now = t.t0;
        open_updates(&mut t, now);
        t.app.key(Key::Down, now);
        t.app.key(Key::Enter, now);
        assert!(t.app.restart);
    }

    fn settle(t: &mut T, now: Instant) {
        let t0 = Instant::now();
        while t.app.jobs_busy() && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
            t.app.tick(now);
        }
        t.app.tick(now);
        while let Some(fake) = t.wifi.as_ref().filter(|_| !t.app.wifi_calls.is_empty()) {
            let news: Vec<WifiNews> = std::mem::take(&mut t.app.wifi_calls).into_iter().flat_map(|op| fake.borrow_mut().call(op)).collect();
            for n in news {
                t.app.wifi_news(n, now);
            }
        }
        while let Some(fake) = t.sound.as_ref().filter(|_| !t.app.sound_calls.is_empty()) {
            let news: Vec<SoundNews> = std::mem::take(&mut t.app.sound_calls).into_iter().flat_map(|op| fake.borrow_mut().call(op)).collect();
            for n in news {
                t.app.sound_news(n, now);
            }
        }
        while let Some(fake) = t.bt.as_ref().filter(|_| !t.app.bt_calls.is_empty()) {
            let news: Vec<BtNews> = std::mem::take(&mut t.app.bt_calls).into_iter().flat_map(|op| fake.borrow_mut().call(op)).collect();
            for n in news {
                t.app.bt_news(n, now);
            }
        }
    }

    fn with_sound(tag: &str) -> (T, Rc<RefCell<FakeSound>>) {
        let mut t = setup(tag, &["A"]);
        let fake = Rc::new(RefCell::new(FakeSound::default()));
        fake.borrow_mut().state.volume = 40;
        t.sound = Some(fake.clone());
        let now = t.t0;
        t.app.sound_news(SoundNews::State(fake.borrow().state.clone()), now);
        (t, fake)
    }

    fn open_category(t: &mut T, page: Page, now: Instant) {
        t.app.stack = vec![Screen::Home];
        t.app.key(Key::Enter, now);
        let i = t.app.categories().iter().position(|c| c.1 == page).expect("offered");
        for _ in 0..i {
            t.app.key(Key::Down, now);
        }
        t.app.key(Key::Enter, now);
        settle(t, now);
    }

    #[test]
    fn volume_keys_work_anywhere_and_toast_the_level() {
        let (mut t, fake) = with_sound("volkeys");
        let now = t.t0;
        t.app.key(Key::VolumeUp, now);
        assert_eq!(t.app.top(), Screen::Home);
        settle(&mut t, now);
        assert_eq!(fake.borrow().state.volume, 45);
        assert!(screen_text(&t.app).contains("Volume 45%"), "{}", screen_text(&t.app));
        t.app.key(Key::Enter, now);
        t.app.key(Key::Mute, now);
        settle(&mut t, now);
        assert!(screen_text(&t.app).contains("Volume 45% (muted)"));
        assert!(screen_text(&t.app).contains("Muted"), "the Settings list shows it");
        t.app.key(Key::VolumeDown, now);
        t.app.sound_calls.clear();
        t.app.sound_news(SoundNews::Done(sound_api::Done { error: "no PipeWire".into() }), now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("no PipeWire")));
        t.app.toast = None;
        t.app.sound_news(SoundNews::State(sound_api::State { volume: 70, ..fake.borrow().state.clone() }), now);
        assert_eq!(t.app.snd.as_ref().map(|s| s.volume), Some(70));
        assert!(t.app.toast.is_none(), "a change made elsewhere shows without a toast");
    }

    #[test]
    fn the_sound_page_changes_volume_and_mute() {
        let (mut t, fake) = with_sound("soundpage");
        let now = t.t0;
        open_category(&mut t, Page::Sound, now);
        let text = screen_text(&t.app);
        assert!(text.contains("40%") && text.contains("Built-in Audio Speaker"), "{text}");
        t.app.key(Key::Left, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().state.volume, 35);
        assert!(t.app.toast.is_none(), "the page shows the level itself");
        t.app.key(Key::Down, now);
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert!(fake.borrow().state.muted);
        assert!(screen_text(&t.app).contains("← On →"));
    }

    #[test]
    fn without_the_sound_engine_sound_says_not_available() {
        let mut t = setup("nosound", &["A"]);
        let now = t.t0;
        t.app.sound_news(SoundNews::Unreachable, now);
        t.app.key(Key::VolumeUp, now);
        assert!(screen_text(&t.app).contains("Volume: not available"));
        open_category(&mut t, Page::Sound, now);
        let text = screen_text(&t.app);
        assert!(text.contains(text::NO_SOUND) && text.contains(text::SOUND_ENGINE_NA), "{text}");
        t.app.sound_news(SoundNews::State(sound_api::State { problem: "no sound output".into(), ..Default::default() }), now);
        assert!(screen_text(&t.app).contains("no sound output"));
    }

    #[test]
    fn a_held_volume_key_waits_for_the_engine_and_no_engine_means_no_calls() {
        let (mut t, _) = with_sound("volhold");
        let now = t.t0;
        for _ in 0..10 {
            t.app.key_repeat(Key::VolumeUp, now);
        }
        assert_eq!(t.app.sound_calls.len(), SOUND_AHEAD, "the rest wait until the engine settles");
        settle(&mut t, now);
        t.app.key_repeat(Key::VolumeUp, now);
        assert_eq!(t.app.sound_calls.len(), 1, "settled: the next step goes");
        t.app.sound_calls.clear();
        t.app.sound_news(SoundNews::Unreachable, now);
        t.app.toast = None;
        open_category(&mut t, Page::Sound, now);
        assert!(t.app.sound_calls.is_empty() && t.app.toast.is_none(), "nothing to send, nothing to toast");
    }

    #[test]
    fn help_lines_fit_the_screen() {
        let (mut t, _) = with_sound("helpfit");
        let pages = [Page::Display, Page::Sound, Page::Wifi, Page::WifiPassword, Page::WifiForget, Page::Bluetooth, Page::BtForget, Page::Power, Page::Updates, Page::Developer, Page::Ports, Page::Reset, Page::Coming(text::TERMINAL)];
        let screens: Vec<Screen> = [Screen::Home, Screen::Settings { sel: 0 }].into_iter().chain(pages.iter().map(|&page| Screen::Page { page, sel: 0 })).collect();
        for s in screens {
            t.app.stack = vec![Screen::Home, s];
            let keys = t.app.help_keys();
            assert!(keys.len() <= ui::LIST_ROWS, "{s:?}: {} lines", keys.len());
            let key_w = keys.iter().map(|(k, _)| k.chars().count()).max().unwrap_or(0) + 1;
            for (k, label) in &keys {
                assert!(key_w + label.chars().count() <= 40, "{s:?}: {k} {label}");
            }
        }
    }

    #[test]
    fn sound_screens_fit_the_panel() {
        let (mut t, fake) = with_sound("soundlayout");
        fake.borrow_mut().state.output = "A very long output device name that goes on and on".into();
        t.app.sound_send(SoundOp::Get(sound_api::Get {}), false, t.t0);
        let now = t.t0;
        settle(&mut t, now);
        for theme in 0..THEMES.len() {
            t.app.display.theme = theme;
            for sel in 0..2 {
                t.app.stack = vec![Screen::Home, Screen::Settings { sel: 0 }, Screen::Page { page: Page::Sound, sel }];
                let mut c = Canvas::new();
                t.app.draw(&mut c);
                assert!(c.layout_problems().is_empty(), "{:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
            }
        }
    }

    fn net(ssid: &str, signal: u32, secure: bool, active: bool, saved: bool) -> wifi_api::Network {
        wifi_api::Network { ssid: ssid.into(), signal, secure, active, saved, ..Default::default() }
    }

    fn with_wifi(tag: &str) -> (T, Rc<RefCell<FakeWifi>>) {
        let mut t = setup(tag, &["A"]);
        let fake = Rc::new(RefCell::new(FakeWifi::default()));
        t.wifi = Some(fake.clone());
        let now = t.t0;
        t.app.wifi_news(WifiNews::State(fake.borrow().state()), now);
        open_category(&mut t, Page::Wifi, now);
        settle(&mut t, now);
        (t, fake)
    }

    fn select_network(t: &mut T, ssid: &str, now: Instant) {
        let i = t.app.wlan.as_ref().unwrap().networks.iter().position(|n| n.ssid == ssid).unwrap();
        t.app.set_top(Screen::Page { page: Page::Wifi, sel: i + 1 });
        let _ = now;
    }

    fn connect(ssid: &str, password: Option<&str>) -> (String, Option<String>) {
        (ssid.to_string(), password.map(str::to_string))
    }

    #[test]
    fn wifi_lists_networks_and_connects_with_a_typed_password() {
        let (mut t, fake) = with_wifi("wifi");
        let now = t.t0;
        let text = screen_text(&t.app);
        assert!(text.contains("home-ap  70%  192.168.1.23") && text.contains("Saved 55%") && text.contains("Open 40%"), "{text}");
        select_network(&mut t, "Neighbour", now);
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.top(), Screen::Page { page: Page::WifiPassword, sel: 0 });
        for c in "fxzc4567".chars() {
            t.app.key(Key::Char(c), now);
        }
        t.app.key(Key::Back, now);
        t.app.key(Key::Enter, now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("8 to 63")), "too short");
        t.app.key(Key::Char('X'), now);
        t.app.key(Key::Char('!'), now);
        assert!(screen_text(&t.app).contains("fxzc456X!_"), "{}", screen_text(&t.app));
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().connects, [connect("Neighbour", Some("fxzc456X!"))]);
        assert!(t.app.password.is_empty());
        assert!(screen_text(&t.app).contains("Connected to Neighbour"));
        assert_eq!(t.app.wlan_net(match t.app.top() { Screen::Page { sel, .. } => sel, _ => 0 }).map(|n| n.ssid.as_str()), Some("Neighbour"), "the selection follows the network");
    }

    #[test]
    fn saved_and_open_networks_connect_without_a_password_and_saved_ones_can_be_forgotten() {
        let (mut t, fake) = with_wifi("wifisaved");
        let now = t.t0;
        select_network(&mut t, "Office", now);
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.wifi_calls, [WifiOp::Connect(wifi_api::Connect { ssid: "Office".into(), password: None })]);
        settle(&mut t, now);
        select_network(&mut t, "Cafe: Free", now);
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().connects, [connect("Office", None), connect("Cafe: Free", None)]);
        select_network(&mut t, "home-ap", now);
        t.app.key(Key::Char('6'), now);
        assert!(screen_text(&t.app).contains("Forget home-ap?"));
        assert!(fake.borrow().forgot.is_empty(), "nothing before the confirmation");
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().forgot, ["home-ap"]);
        assert!(screen_text(&t.app).contains("Forgot home-ap"));
        select_network(&mut t, "Neighbour", now);
        t.app.key(Key::Char('6'), now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().scans, 1, "6 scans on a network that is not saved");
    }

    #[test]
    fn the_engine_at_work_shows_on_the_page() {
        let (mut t, fake) = with_wifi("wifijob");
        let now = t.t0;
        let busy = wifi_api::State { job: WifiJob::Connecting as i32, job_ssid: "Office".into(), ..fake.borrow().state() };
        t.app.wifi_news(WifiNews::State(busy), now);
        assert!(screen_text(&t.app).contains("Connecting to Office"));
        t.app.wifi_news(WifiNews::Done(wifi_api::Done { job: WifiJob::Connecting as i32, ssid: "Office".into(), error: String::new() }), now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| !e && m.contains("Office")), "a connect made elsewhere shows too");
    }

    #[test]
    fn the_selection_follows_its_network_under_the_password_page() {
        let (mut t, fake) = with_wifi("wifisel");
        let now = t.t0;
        select_network(&mut t, "Neighbour", now);
        t.app.key(Key::Enter, now);
        fake.borrow_mut().networks.insert(0, net("New AP", 90, true, false, false));
        t.app.wifi_send(WifiOp::Refresh(wifi_api::Refresh {}));
        settle(&mut t, now);
        t.app.key(Key::Esc, now);
        let Screen::Page { page: Page::Wifi, sel } = t.app.top() else { panic!() };
        assert_eq!(t.app.wlan_net(sel).map(|n| n.ssid.as_str()), Some("Neighbour"));
    }

    #[test]
    fn a_loading_page_stays_and_a_failed_read_keeps_the_list() {
        let (mut t, fake) = with_wifi("wifiload");
        let now = t.t0;
        let wlan = t.app.wlan.take();
        let text = screen_text(&t.app);
        assert!(text.contains("Reading") && !text.contains("No Wi-Fi"), "{text}");
        for k in [Key::Enter, Key::Left] {
            t.app.key(k, now);
            assert_eq!(t.app.top(), Screen::Page { page: Page::Wifi, sel: 0 }, "{k:?}");
        }
        t.app.wlan = wlan;
        fake.borrow_mut().fail_read = Some("Error: NetworkManager is not running.".into());
        select_network(&mut t, "Office", now);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        let text = screen_text(&t.app);
        assert!(text.contains("Office") && text.contains("! Wi-Fi: Error: NetworkManager"), "{text}");
    }

    #[test]
    fn without_a_device_the_page_says_so() {
        let (mut t, _) = with_wifi("wifidev");
        t.app.wifi_news(WifiNews::State(wifi_api::State::default()), t.t0);
        assert!(screen_text(&t.app).contains(text::NO_WIFI_DEVICE));
        assert_eq!(t.app.wlan_rows(), 0);
    }

    #[test]
    fn the_first_read_shows_as_reading_and_a_failed_one_says_why() {
        let (mut t, _) = with_wifi("wifistart");
        let now = t.t0;
        t.app.wifi_news(WifiNews::State(wifi_api::State { job: WifiJob::Reading as i32, ..Default::default() }), now);
        let text = screen_text(&t.app);
        assert!(text.contains("Reading") && !text.contains(text::NO_WIFI_DEVICE), "{text}");
        assert_eq!(t.app.wifi, Wifi::Connected("home-ap".into()), "the status bar keeps what it knew");
        t.app.wifi_news(WifiNews::State(wifi_api::State::default()), now);
        t.app.wifi_news(WifiNews::Done(wifi_api::Done { job: WifiJob::Reading as i32, ssid: String::new(), error: "Error: NetworkManager is not running.".into() }), now);
        assert!(screen_text(&t.app).contains("NetworkManager is not running"));
    }

    #[test]
    fn enterprise_networks_are_not_offered_and_wep_takes_short_keys() {
        let (mut t, fake) = with_wifi("wifient");
        let now = t.t0;
        fake.borrow_mut().networks.extend([wifi_api::Network { enterprise: true, ..net("Corp", 60, true, false, false) }, wifi_api::Network { wep: true, ..net("Old", 50, true, false, false) }]);
        t.app.wifi_send(WifiOp::Refresh(wifi_api::Refresh {}));
        settle(&mut t, now);
        select_network(&mut t, "Corp", now);
        assert!(screen_text(&t.app).contains("802.1X 60%"));
        t.app.key(Key::Enter, now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("802.1X")));
        assert_eq!(t.app.top(), Screen::Page { page: Page::Wifi, sel: 5 });
        select_network(&mut t, "Old", now);
        t.app.key(Key::Enter, now);
        assert!(screen_text(&t.app).contains("5 or 13 characters"));
        for c in "abcde".chars() {
            t.app.key(Key::Char(c), now);
        }
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().connects, [connect("Old", Some("abcde"))]);
    }

    #[test]
    fn wifi_turns_off_and_a_wrong_password_says_so() {
        let (mut t, fake) = with_wifi("wifioff");
        let now = t.t0;
        select_network(&mut t, "Neighbour", now);
        t.app.key(Key::Enter, now);
        for c in "wrongpass".chars() {
            t.app.key(Key::Char(c), now);
        }
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("Secrets")));
        t.app.set_top(Screen::Page { page: Page::Wifi, sel: 0 });
        t.app.key(Key::Left, now);
        settle(&mut t, now);
        assert!(!fake.borrow().radio);
        let text = screen_text(&t.app);
        assert!(text.contains("Wi-Fi is off.") && !text.contains("Office"), "{text}");
        assert_eq!(t.app.top(), Screen::Page { page: Page::Wifi, sel: 0 });
        t.app.key(Key::Right, now);
        settle(&mut t, now);
        assert!(fake.borrow().radio && screen_text(&t.app).contains("Office"));
    }

    #[test]
    fn idle_off_is_set_on_the_engine_and_an_old_one_handed_over_once() {
        let (mut t, fake) = with_wifi("wifiidle");
        let now = t.t0;
        t.app.settings = Settings::parse("home: grid\nwifi_idle: 300\n");
        t.app.wifi_news(WifiNews::State(fake.borrow().state()), now);
        assert_eq!(t.app.wifi_calls, [WifiOp::SetIdleOff(wifi_api::SetIdleOff { seconds: 300 })]);
        settle(&mut t, now);
        assert_eq!(fake.borrow().idle_off_s, 300);
        let saved = std::fs::read_to_string(t.root.join("settings.txt")).unwrap();
        assert!(!saved.contains("wifi_idle"), "{saved}");
        t.app.wifi_news(WifiNews::State(fake.borrow().state()), now);
        assert!(t.app.wifi_calls.is_empty(), "handed over once");
        open_category(&mut t, Page::Display, now);
        t.app.set_top(Screen::Page { page: Page::Display, sel: 4 });
        assert!(screen_text(&t.app).contains("5 min"));
        t.app.key(Key::Right, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().idle_off_s, 900);
    }

    #[test]
    fn reset_restores_defaults_and_forgets_networks_and_pairings() {
        let (mut t, wifi) = with_wifi("reset");
        let bt = Rc::new(RefCell::new(FakeBt::default()));
        t.bt = Some(bt.clone());
        let now = t.t0;
        t.app.display.theme = 1;
        t.app.settings.bridge = true;
        t.app.settings.order = vec!["a".into(), ":terminal".into(), ":settings".into()];
        open_category(&mut t, Page::Reset, now);
        assert!(screen_text(&t.app).contains(text::RESET_TITLE));
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!((t.app.display.theme, t.app.settings.bridge), (DisplaySettings::default().theme, true), "USB/bridge developer state kept");
        assert_eq!(t.app.display_calls, DisplaySettings::default().ops(), "the display engine is reset too");
        assert_eq!(names(&t.app), ["Settings", "Terminal", "A"]);
        assert_eq!(wifi.borrow().forgot, ["all"], "the Wi-Fi engine forgets every network");
        assert!(bt.borrow().calls.contains(&"reset".to_string()), "the Bluetooth engine forgets every pairing");
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| !e && m == text::RESET_DONE));
    }

    #[test]
    fn ports_switch_the_5v_outputs() {
        let mut t = setup("ports", &["A"]);
        let now = t.t0;
        assert!(t.app.categories().contains(&(text::PORTS, Page::Missing(text::PORTS))));
        let leds = t.root.join("leds");
        for n in ["ext_5v_out", "grove_5v_out"] {
            std::fs::create_dir_all(leds.join(n)).unwrap();
            std::fs::write(leds.join(n).join("brightness"), "0\n").unwrap();
        }
        t.app.leds = Some(leds.clone());
        open_category(&mut t, Page::Ports, now);
        t.app.key(Key::Down, now);
        t.app.key(Key::Right, now);
        assert_eq!(std::fs::read_to_string(leds.join("grove_5v_out/brightness")).unwrap(), "1");
        assert_eq!(std::fs::read_to_string(leds.join("ext_5v_out/brightness")).unwrap(), "0\n");
        assert!(screen_text(&t.app).contains("Grove 5V"));
        assert_eq!(t.app.category_detail(Page::Ports).0, text::ON);
        t.app.key(Key::Enter, now);
        assert_eq!(std::fs::read_to_string(leds.join("grove_5v_out/brightness")).unwrap(), "0");
    }

    #[test]
    fn without_the_wifi_engine_wifi_says_not_available() {
        let mut t = setup("nowifi", &["A"]);
        let now = t.t0;
        t.app.wifi_news(WifiNews::Unreachable, now);
        open_category(&mut t, Page::Missing(text::WIFI), now);
        let text = screen_text(&t.app);
        assert!(text.contains("pupinos-system is not installed"), "{text}");
    }

    #[test]
    fn wifi_screens_fit_the_panel() {
        let (mut t, fake) = with_wifi("wifilayout");
        let now = t.t0;
        {
            let mut s = fake.borrow_mut();
            s.networks.push(net("A network with a very long name indeed, really", 99, false, false, true));
            for i in 0..8 {
                s.networks.push(net(&format!("net{i}"), 30, true, false, false));
            }
        }
        t.app.wifi_send(WifiOp::Refresh(wifi_api::Refresh {}));
        settle(&mut t, now);
        t.app.wlan_target = t.app.wlan.as_ref().unwrap().networks.last().cloned();
        t.app.password = "a-very-long-password-that-does-not-fit-on-one-line-at-all".into();
        let rows = t.app.wlan_rows();
        let mut screens: Vec<Screen> = (0..rows).map(|sel| Screen::Page { page: Page::Wifi, sel }).collect();
        screens.extend([Screen::Page { page: Page::WifiPassword, sel: 0 }, Screen::Page { page: Page::WifiForget, sel: 0 }]);
        for theme in 0..THEMES.len() {
            t.app.display.theme = theme;
            for s in &screens {
                t.app.stack = vec![Screen::Home, Screen::Settings { sel: 4 }, *s];
                let mut c = Canvas::new();
                t.app.draw(&mut c);
                assert!(c.layout_problems().is_empty(), "{s:?}: {:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
            }
        }
        t.app.wlan = None;
        t.app.wlan_err = Some("Error: NetworkManager is not running.".into());
        t.app.stack = vec![Screen::Home, Screen::Settings { sel: 4 }, Screen::Page { page: Page::Wifi, sel: 0 }];
        assert!(screen_text(&t.app).contains("NetworkManager is not running"));
    }

    const BUDS: &str = FakeBt::BUDS;
    const KEYS: &str = FakeBt::KEYBOARD;

    fn with_bt(tag: &str) -> (T, Rc<RefCell<FakeBt>>) {
        let mut t = setup(tag, &["A"]);
        let fake = Rc::new(RefCell::new(FakeBt::default()));
        t.bt = Some(fake.clone());
        let now = t.t0;
        t.app.bt_news(BtNews::State(fake.borrow().state()), now);
        open_category(&mut t, Page::Bluetooth, now);
        (t, fake)
    }

    fn select_dev(t: &mut T, address: &str) {
        let i = t.app.blue_list().iter().position(|d| d.address == address).unwrap();
        t.app.set_top(Screen::Page { page: Page::Bluetooth, sel: i + 1 });
    }

    fn feed_bt(t: &mut T, news: Vec<BtNews>) {
        for n in news {
            t.app.bt_news(n, t.t0);
        }
    }

    #[test]
    fn bluetooth_scans_pairs_with_a_shown_code_and_connects() {
        let (mut t, fake) = with_bt("bt");
        let now = t.t0;
        let text = screen_text(&t.app);
        assert!(text.contains("Earbuds Pro") && text.contains("Paired") && text.contains("1 paired, 0 connected"), "{text}");
        t.app.key(Key::Char('6'), now);
        settle(&mut t, now);
        let text = screen_text(&t.app);
        assert!(text.contains("Travel Keyboard") && text.contains("New"), "{text}");
        assert_eq!(text.matches("Earbuds Pro").count(), 1, "a paired device is listed once");
        assert!(!t.app.blue_list().iter().any(|d| d.name.is_empty()), "devices without a name stay off the list");
        select_dev(&mut t, KEYS);
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert!(screen_text(&t.app).contains("Code 482913: on a keyboard"), "{}", screen_text(&t.app));
        let done = fake.borrow_mut().finish_pairing("");
        feed_bt(&mut t, done);
        assert!(screen_text(&t.app).contains("Connected to Travel Keyboard"));
        assert!(t.app.blue_list().iter().any(|d| d.address == KEYS && d.paired && d.connected));
        assert_eq!(t.app.blue_dev(match t.app.top() { Screen::Page { sel, .. } => sel, _ => 0 }).map(|d| d.address.as_str()), Some(KEYS));
        select_dev(&mut t, BUDS);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        select_dev(&mut t, KEYS);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().calls, ["scan".to_string(), format!("pair {KEYS}"), format!("connect {BUDS}"), format!("disconnect {KEYS}")]);
        assert!(screen_text(&t.app).contains("Disconnected Travel Keyboard"));
        assert_eq!(t.app.bt, Bt::Connected(1), "the status follows the engine");
    }

    #[test]
    fn a_matching_code_is_confirmed_with_yes_or_refused_with_esc() {
        let (mut t, fake) = with_bt("btconfirm");
        let now = t.t0;
        t.app.key(Key::Char('6'), now);
        settle(&mut t, now);
        select_dev(&mut t, FakeBt::SPEAKER);
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert!(screen_text(&t.app).contains("Same code 731904 on both? Yes/No"), "{}", screen_text(&t.app));
        t.app.key(Key::Esc, now);
        settle(&mut t, now);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("refused")));
        assert_eq!(t.app.top(), Screen::Page { page: Page::Bluetooth, sel: 3 }, "Esc answered; the page stays");
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert!(screen_text(&t.app).contains("Connected to Kitchen Speaker"));
        assert_eq!(fake.borrow().calls[3..], ["answer true ".to_string(), format!("pair {}", FakeBt::SPEAKER), "answer true ".to_string()][1..]);
    }

    #[test]
    fn bluetooth_prompt_wakes_and_holds_the_screen() {
        let (mut t, fake) = with_bt("btpromptwake");
        let now = t.t0;
        t.app.display.screen_off = 15;
        t.app.light = Light::Off;
        let mut state = fake.borrow().state();
        state.prompt = Some(bt_api::Prompt {
            address: FakeBt::SPEAKER.into(), name: "Kitchen Speaker".into(),
            kind: PromptKind::Confirm as i32, code: "731904".into(),
        });
        t.app.bt_news(BtNews::State(state.clone()), now);
        assert_eq!(t.app.light, Light::On);
        t.app.key_repeat(Key::Enter, now);
        t.app.key(Key::Help, now);
        assert!(t.app.bt_calls.is_empty(), "a held key must not approve the new prompt");
        assert!(screen_text(&t.app).contains("Bluetooth pairing"));
        if let Some(path) = std::env::var_os("PUPINUI_PAIRING_PREVIEW") {
            let mut canvas = Canvas::new();
            t.app.draw(&mut canvas);
            pupin_gfx::image::save_png(&canvas, std::path::Path::new(&path)).unwrap();
        }
        t.app.tick(now + Duration::from_secs(60));
        assert_eq!(t.app.light, Light::On, "a pending prompt prevents dimming");
        t.app.in_app = true;
        assert!(!t.app.bluetooth_prompt_visible(), "another app owns the screen");
        t.app.in_app = false;
        state.prompt = None;
        t.app.bt_news(BtNews::State(state), now + Duration::from_secs(61));
        t.app.tick(now + Duration::from_secs(61));
        assert_eq!(t.app.light, Light::Dim, "normal idle policy resumes");
    }

    #[test]
    fn a_passkey_is_typed_on_its_own_page() {
        let (mut t, fake) = with_bt("btcode");
        let now = t.t0;
        t.app.key(Key::Char('6'), now);
        settle(&mut t, now);
        select_dev(&mut t, FakeBt::REMOTE);
        t.app.key(Key::Char('8'), now);
        settle(&mut t, now);
        assert!(matches!(t.app.top(), Screen::Page { page: Page::Bluetooth, .. }), "typing is part of the page");
        assert!(screen_text(&t.app).contains("Code shown on TV Remote:"));
        for c in "1234567".chars() {
            t.app.key(Key::Char(c), now);
        }
        t.app.key(Key::Back, now);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert!(fake.borrow().calls.contains(&"answer true 123456".to_string()));
        assert!(matches!(t.app.top(), Screen::Page { page: Page::Bluetooth, .. }));
        assert!(screen_text(&t.app).contains("Connected to TV Remote"));
    }

    #[test]
    fn bluetooth_forgets_after_a_confirmation_and_turns_off() {
        let (mut t, fake) = with_bt("btforget");
        let now = t.t0;
        select_dev(&mut t, BUDS);
        t.app.key(Key::Char('6'), now);
        assert!(screen_text(&t.app).contains("Forget Earbuds Pro?"));
        t.app.key(Key::Esc, now);
        assert!(fake.borrow().calls.is_empty());
        t.app.key(Key::Char('6'), now);
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!(fake.borrow().calls, [format!("forget {BUDS}")]);
        assert!(screen_text(&t.app).contains("Forgot Earbuds Pro"));
        t.app.set_top(Screen::Page { page: Page::Bluetooth, sel: 0 });
        t.app.key(Key::Right, now);
        settle(&mut t, now);
        assert!(!fake.borrow().radio);
        assert!(screen_text(&t.app).contains("Bluetooth is off."));
        assert_eq!(t.app.bt, Bt::Off);
    }

    #[test]
    fn without_the_bluetooth_engine_bluetooth_says_not_available() {
        let mut t = setup("nobt", &["A"]);
        let now = t.t0;
        t.app.bt_news(BtNews::Unreachable, now);
        open_category(&mut t, Page::Missing(text::BLUETOOTH), now);
        assert!(screen_text(&t.app).contains("pupinos-system is not installed"));
    }

    #[test]
    fn bluetooth_screens_fit_the_panel() {
        let (mut t, fake) = with_bt("btlayout");
        let now = t.t0;
        {
            let mut s = fake.borrow_mut();
            s.devices.push(pupin_engine::api::bluetooth::Device { address: "00:11:22:33:44:55".into(), name: "A headset with a name far too long for the panel".into(), paired: true, connected: true, ..Default::default() });
            for i in 0..8 {
                s.devices.push(pupin_engine::api::bluetooth::Device { address: format!("00:11:22:33:44:{i:02}"), name: format!("Speaker {i}"), ..Default::default() });
            }
        }
        t.app.bt_send(BtOp::Scan(bt_api::Scan { seconds: 0 }));
        settle(&mut t, now);
        t.app.blue_target = t.app.blue_list().last().map(|d| (*d).clone());
        let mut screens: Vec<Screen> = (0..t.app.blue_rows()).map(|sel| Screen::Page { page: Page::Bluetooth, sel }).collect();
        screens.push(Screen::Page { page: Page::BtForget, sel: 0 });
        let base = t.app.blue.clone().unwrap();
        let prompts = [None, Some((PromptKind::Show, "482913")), Some((PromptKind::Confirm, "731904")), Some((PromptKind::EnterPasskey, ""))];
        for theme in 0..THEMES.len() {
            t.app.display.theme = theme;
            for p in prompts {
                let prompt = p.map(|(kind, code)| bt_api::Prompt { address: "00:11:22:33:44:55".into(), name: String::new(), kind: kind as i32, code: code.into() });
                t.app.blue = Some(bt_api::State { prompt, ..base.clone() });
                t.app.bt_code = "1234567890123456".into();
                for s in &screens {
                    t.app.stack = vec![Screen::Home, Screen::Settings { sel: 5 }, *s];
                    let mut c = Canvas::new();
                    t.app.draw(&mut c);
                    assert!(c.layout_problems().is_empty(), "{s:?}: {:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
                }
            }
        }
    }

    fn with_adb(tag: &str, on: bool) -> (T, FakeAdb) {
        let fake = FakeAdb::default();
        fake.0.borrow_mut().on = on;
        fake.0.borrow_mut().usb = "not attached".into();
        (setup_with(tag, &["A"], Some(Box::new(fake.clone()))), fake)
    }

    #[test]
    fn explicit_adb_refresh_supersedes_boot_probe() {
        let (mut t, _) = with_adb("adb-boot", false);
        let (tx, rx) = std::sync::mpsc::channel();
        t.app.initial_adb = Some(rx);
        tx.send(Ok(adb::Status::parse("adbd=active"))).unwrap();
        t.app.adb_refresh(false);
        t.app.tick(t.t0);
        assert!(!t.app.adb_on());
    }

    fn pk(key: &str) -> adb::Event {
        adb::Event::Msg(adb::Msg::Prompt(key.into()))
    }

    #[test]
    fn a_computer_asking_wakes_the_screen_and_enter_denies_by_default() {
        let (mut t, _) = with_adb("prompt", true);
        let t0 = t.t0;
        t.app.light = Light::Off;
        t.app.key(Key::Enter, t0);
        t.app.key(Key::Enter, t0);
        assert!(t.app.adb_on());
        t.app.adb_event(pk(adb::tests::KEY), t0);
        assert_eq!(t.app.light, Light::On, "the prompt wakes the screen");
        let text = screen_text(&t.app);
        assert!(text.contains("Allow USB debugging?") && text.contains("alice@laptop") && text.contains(">Deny"), "{text}");
        t.app.key(Key::Enter, t0);
        assert_eq!(t.app.adb_replies, [adb::Reply::Deny]);
        assert!(t.app.prompt().is_none());
        assert_eq!(t.app.top(), Screen::Settings { sel: 0 }, "back where it was");
    }

    #[test]
    fn always_allow_saves_the_key_and_once_does_not() {
        let (mut t, fake) = with_adb("always", true);
        let t0 = t.t0;
        t.app.adb_event(pk(adb::tests::KEY), t0);
        t.app.adb_event(pk(KEY2), t0);
        t.app.adb_event(pk(KEY2), t0);
        assert!(screen_text(&t.app).contains("(1/2)"));
        t.app.key(Key::Char('8'), t0);
        assert_eq!(fake.0.borrow().allowed, [adb::tests::KEY]);
        assert!(screen_text(&t.app).contains("bob@desk"));
        t.app.key(Key::Char('6'), t0);
        assert_eq!(t.app.adb_replies, [adb::Reply::Allow, adb::Reply::Allow]);
        assert_eq!(fake.0.borrow().allowed.len(), 1, "once is not saved");
        assert!(t.app.prompts.is_empty());
    }

    #[test]
    fn a_failed_save_keeps_the_prompt_and_bad_or_gone_keys_are_handled() {
        let (mut t, fake) = with_adb("failsave", true);
        let t0 = t.t0;
        fake.0.borrow_mut().fail = true;
        t.app.adb_event(pk(adb::tests::KEY), t0);
        t.app.key(Key::Char('7'), t0);
        assert!(t.app.adb_replies.is_empty() && t.app.prompt().is_some());
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("disk full")));
        t.app.adb_event(adb::Event::Msg(adb::Msg::Disconnected(adb::tests::KEY.into())), t0);
        assert!(t.app.prompt().is_none(), "the computer left");
        t.app.adb_event(pk("%%% me@pc"), t0);
        assert_eq!(t.app.adb_replies, [adb::Reply::Deny], "a malformed key is refused at once");
        t.app.adb_event(pk(KEY2), t0);
        t.app.adb_event(adb::Event::Lost, t0);
        assert!(t.app.prompts.is_empty(), "adbd asks again after reconnecting");
    }

    #[test]
    fn prompts_wait_for_a_running_app_and_the_battery_countdown() {
        let (mut t, _) = with_adb("queue", true);
        let t0 = t.t0;
        t.app.app_started();
        t.app.light = Light::Dim;
        t.app.adb_event(pk(adb::tests::KEY), t0);
        assert_eq!(t.app.light, Light::Dim, "no wake while an app has the screen");
        assert!(t.app.prompt().is_none());
        t.app.app_finished("a", Ok(std::os::unix::process::ExitStatusExt::from_raw(0)), t0);
        assert!(screen_text(&t.app).contains("Allow USB debugging?"));
        power(&mut t, 2, true, true, t0);
        assert!(screen_text(&t.app).contains("Power off in"), "the countdown comes first");
        t.app.key(Key::Esc, t0 + Duration::from_secs(1));
        assert!(t.app.adb_replies.is_empty());
    }

    #[test]
    fn the_developer_page_toggles_lists_and_revokes() {
        let (mut t, fake) = with_adb("developer", false);
        let t0 = t.t0;
        t.app.key(Key::Enter, t0);
        assert!(screen_text(&t.app).contains("Developer"));
        for _ in 0..4 {
            t.app.key(Key::Down, t0);
        }
        t.app.key(Key::Enter, t0);
        let text = screen_text(&t.app);
        assert!(text.contains("USB debugging") && text.contains("Off") && text.contains("Slide LEFT"), "{text}");
        fake.0.borrow_mut().usb = "configured".into();
        t.app.key(Key::Enter, t0);
        assert!(fake.0.borrow().on && t.app.adb_on());
        assert!(screen_text(&t.app).contains("Connected"));
        t.app.key_repeat(Key::Right, t0);
        assert!(screen_text(&t.app).contains("Connected"));
        assert!(fake.0.borrow().on && t.app.adb_on());
        t.app.key(Key::Enter, t0);
        t.app.key(Key::Enter, t0);
        assert!(fake.0.borrow().on && t.app.adb_on());
        t.app.key(Key::Esc, t0);
        fake.0.borrow_mut().fail = true;
        t.app.key(Key::Right, t0);
        t.app.key(Key::Char('d'), t0);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("password")));
        assert!(t.app.adb_on(), "still on after a failed change");
        fake.0.borrow_mut().fail = false;
        fake.0.borrow_mut().computers = vec![adb::Computer { fingerprint: "0123456789abcdef".into(), label: "alice@laptop".into() }];
        t.app.key(Key::Down, t0);
        t.app.key(Key::Enter, t0);
        assert!(screen_text(&t.app).contains("alice@laptop"));
        t.app.key(Key::Enter, t0);
        assert!(screen_text(&t.app).contains("Revoke alice@laptop?"));
        assert!(fake.0.borrow().computers.len() == 1, "nothing happens before the confirmation");
        t.app.key(Key::Char('8'), t0);
        assert!(fake.0.borrow().computers.is_empty());
        assert!(screen_text(&t.app).contains("No approved computers"));
    }

    #[derive(Clone, Default)]
    struct FakeMegalink(Rc<RefCell<(bool, bool)>>);

    impl crate::megalink::Megalink for FakeMegalink {
        fn on(&self) -> std::io::Result<bool> {
            Ok(self.0.borrow().0)
        }
        fn set(&self, on: bool) -> std::io::Result<()> {
            if self.0.borrow().1 {
                return Err(std::io::Error::other("sudo: a password is required"));
            }
            self.0.borrow_mut().0 = on;
            Ok(())
        }
    }

    #[test]
    fn megalink_switches_on_and_off_from_the_developer_page() {
        let (mut t, _) = with_adb("megalink", false);
        let ml = FakeMegalink::default();
        t.app.megalink = Some(Box::new(ml.clone()));
        let t0 = t.t0;
        t.app.stack = vec![Screen::Home, Screen::Settings { sel: 4 }];
        t.app.key(Key::Enter, t0);
        for _ in 0..2 {
            t.app.key(Key::Down, t0);
        }
        let text = screen_text(&t.app);
        assert!(text.contains(">megaLink") && text.contains("megalink tools"), "{text}");
        t.app.key(Key::Enter, t0);
        assert!(ml.0.borrow().0 && t.app.megalink_on, "on");
        assert!(screen_text(&t.app).contains("Status  On"), "{}", screen_text(&t.app));
        ml.0.borrow_mut().1 = true;
        t.app.key(Key::Right, t0);
        assert!(t.app.toast.as_ref().is_some_and(|(m, e, _)| *e && m.contains("megaLink")));
        assert!(t.app.megalink_on, "still on after a failed change");
        ml.0.borrow_mut().1 = false;
        t.app.key(Key::Left, t0);
        assert!(!ml.0.borrow().0 && !t.app.megalink_on, "off");
        assert!(!t.app.adb_on(), "USB debugging untouched");
    }

    #[test]
    fn ssh_server_can_be_started_and_stopped_from_developer() {
        let mut t = setup("ssh-toggle", &[]);
        t.app.ssh = Some(Box::new(crate::ssh::FakeSsh::default()));
        t.app.key(Key::Enter, t.t0);
        for _ in 0..4 { t.app.key(Key::Down, t.t0); }
        t.app.key(Key::Enter, t.t0);
        assert_eq!(t.app.ssh_on, Some(false));
        let mut c = Canvas::new();
        t.app.draw(&mut c);
        assert!(t.app.text_dump(&c).contains("SSH server"));
        assert!(c.layout_problems().is_empty(), "{:?}", c.layout_problems());
        t.app.key(Key::Enter, t.t0);
        assert_eq!(t.app.ssh_on, Some(true));
        t.app.key(Key::Enter, t.t0);
        assert_eq!(t.app.ssh_on, Some(false));
    }

    #[test]
    fn megalink_alone_still_offers_the_developer_page() {
        let mut t = setup_with("megalink-only", &["A"], None);
        t.app.megalink = Some(Box::new(FakeMegalink::default()));
        assert!(t.app.categories().iter().any(|c| c.1 == Page::Developer));
        t.app.stack = vec![Screen::Home, Screen::Settings { sel: 4 }, Screen::Page { page: Page::Developer, sel: 0 }];
        let text = screen_text(&t.app);
        assert!(text.contains(">megaLink") && !text.contains("Approved computers"), "{text}");
    }

    #[test]
    fn usb_debugging_screens_fit_the_panel() {
        let (mut t, fake) = with_adb("adblayout", true);
        t.app.megalink = Some(Box::new(FakeMegalink::default()));
        fake.0.borrow_mut().computers = vec![adb::Computer { fingerprint: "0123456789abcdef".into(), label: "a-very-long-user-name@a-very-long-host-name.example".into() }];
        let screens = [
            Screen::Page { page: Page::Developer, sel: 0 },
            Screen::Page { page: Page::Developer, sel: 1 },
            Screen::Page { page: Page::Developer, sel: 2 },
            Screen::Page { page: Page::Computers, sel: 0 },
            Screen::Page { page: Page::Revoke(0), sel: 0 },
        ];
        for theme in 0..THEMES.len() {
            t.app.display.theme = theme;
            for on in [false, true] {
                fake.0.borrow_mut().on = on;
                t.app.adb_refresh(true);
                for s in screens {
                    t.app.stack = vec![Screen::Home, Screen::Settings { sel: 4 }, s];
                    let mut c = Canvas::new();
                    t.app.draw(&mut c);
                    assert!(c.layout_problems().is_empty(), "{s:?}: {:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
                }
            }
            t.app.stack = vec![Screen::Home];
            t.app.prompts = [adb::tests::KEY, KEY2].iter().filter_map(|k| adb::Prompt::new(k)).collect();
            let mut c = Canvas::new();
            t.app.draw(&mut c);
            assert!(c.layout_problems().is_empty(), "{:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
            t.app.prompts.clear();
        }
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
                    t.app.display.theme = theme;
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

    use crate::selftest::{self as st, Outcome};
    use selftest::Phase;

    struct FakeHw(std::sync::Arc<std::sync::Mutex<usize>>, st::Check);

    impl st::Hw for FakeHw {
        fn can_play(&self) -> bool {
            true
        }
        fn tone(&self) -> std::io::Result<()> {
            *self.0.lock().unwrap() += 1;
            Ok(())
        }
        fn ir(&self) -> st::Check {
            self.1.clone()
        }
    }

    fn with_selftest(tag: &str) -> (T, std::sync::Arc<std::sync::Mutex<usize>>) {
        let mut t = setup(tag, &["A"]);
        let tones = std::sync::Arc::new(std::sync::Mutex::new(0));
        t.app.st_jobs = Some(st::worker(Box::new(FakeHw(tones.clone(), st::fail("sent, received nothing"))), crate::jobs::no_wake()));
        t.app.st_player = true;
        (t, tones)
    }

    fn phase(t: &T) -> Option<Phase> {
        t.app.st.as_ref().map(|r| r.phase)
    }

    fn start_selftest(t: &mut T, now: Instant) {
        open_category(t, Page::About, now);
        assert!(screen_text(&t.app).contains(text::SELF_TEST));
        t.app.key(Key::Enter, now);
        assert_eq!(phase(t), Some(Phase::Intro));
        t.app.key(Key::Enter, now);
    }

    fn result_lines(t: &T) -> Vec<String> {
        std::fs::read_to_string(t.root.join("state/selftest.txt")).unwrap().lines().map(str::to_string).collect()
    }

    #[test]
    fn a_reply_from_an_earlier_self_test_run_is_ignored() {
        let (mut t, _) = with_selftest("strun");
        let now = t.t0;
        start_selftest(&mut t, now);
        t.app.st.as_mut().unwrap().phase = Phase::Ir;
        let run = t.app.st_run;
        t.app.st_reply(st::Reply::Ir(run - 1, st::pass("old")), now);
        assert_eq!(phase(&t), Some(Phase::Ir));
        t.app.st_reply(st::Reply::Ir(run, st::pass("new")), now);
        assert!(matches!(phase(&t), Some(Phase::Done(_))));
    }

    #[test]
    fn with_key_positions_only_positions_light_the_picture() {
        let (mut t, _) = with_selftest("stpos");
        t.app.key_positions = true;
        let now = t.t0;
        start_selftest(&mut t, now);
        t.app.st.as_mut().unwrap().phase = Phase::Keys;
        t.app.key(Key::Char('q'), now);
        assert!(screen_text(&t.app).contains("Keys 0/46"), "{}", screen_text(&t.app));
        t.app.scan(0x42, now);
        assert!(screen_text(&t.app).contains("Keys 1/46"), "{}", screen_text(&t.app));
        t.app.scan(0x49, now);
        t.app.key(Key::Tab, now);
        assert!(screen_text(&t.app).contains("Keys 2/46"), "Tab: {}", screen_text(&t.app));
        t.app.display.screen_off = 15;
        t.app.tick(now + Duration::from_secs(600));
        assert_eq!(t.app.light, Light::On, "the screen stays on while the self-test is open");
        t.app.scan(0x10, now + Duration::from_secs(600));
        assert!(screen_text(&t.app).contains("Keys 3/46"));
    }

    #[test]
    fn the_self_test_walks_every_step_and_saves_its_results() {
        let (mut t, tones) = with_selftest("selftest");
        let now = t.t0;
        t.app.wifi_news(WifiNews::State(FakeWifi::default().state()), now);
        let mut bt = FakeBt::default();
        bt.devices[0].connected = true;
        t.app.bt_news(BtNews::State(bt.state()), now);
        assert!(t.app.st.is_none() && *tones.lock().unwrap() == 0, "nothing runs until it is started");
        start_selftest(&mut t, now);
        t.app.key_repeat(Key::Enter, now);
        assert_eq!(phase(&t), Some(Phase::Colour(0)), "a held key does not step through");
        for i in 0..4 {
            assert_eq!(phase(&t), Some(Phase::Colour(i)));
            t.app.key(Key::Char('8'), now);
        }
        assert_eq!(phase(&t), Some(Phase::ScreenAsk));
        t.app.key(Key::Enter, now);
        assert_eq!(phase(&t), Some(Phase::Keys));
        let brightness = t.app.display.brightness;
        for k in [Key::BrightnessUp, Key::Lock, Key::Help, Key::Char('q'), Key::Char('7')] {
            t.app.key(k, now);
        }
        t.app.key_repeat(Key::Char('w'), now);
        t.app.scan(0x42, now);
        t.app.scan(0x7f, now);
        assert_eq!(t.app.display.brightness, brightness, "every key belongs to the picture");
        assert_eq!(t.app.top(), Screen::SelfTest);
        assert!(!t.app.help);
        assert!(screen_text(&t.app).contains("Keys 3/46"), "{}", screen_text(&t.app));
        t.app.key(Key::Esc, now);
        t.app.key(Key::Esc, now + Duration::from_millis(100));
        assert_eq!(phase(&t), Some(Phase::Sound));
        t.app.key(Key::Enter, now);
        assert_eq!(phase(&t), Some(Phase::Sound), "no answer before the tone has played");
        settle(&mut t, now);
        assert_eq!(*tones.lock().unwrap(), 1);
        t.app.key(Key::Char('6'), now);
        settle(&mut t, now);
        assert_eq!(*tones.lock().unwrap(), 2, "Again plays it again");
        t.app.key(Key::Enter, now);
        assert_eq!(phase(&t), Some(Phase::IrAsk));
        t.app.key(Key::Enter, now);
        settle(&mut t, now);
        assert_eq!(phase(&t), Some(Phase::Done(0)));
        let lines = result_lines(&t);
        assert_eq!(lines.len(), 8, "{lines:?}");
        assert!(lines[0].starts_with("time 20"), "{lines:?}");
        assert_eq!(lines[1], "screen pass red, green, blue and white even");
        assert!(lines[2].starts_with("keys fail 4 of 46 keys; not pressed: 1 2 3 4 5 6 8 9 0 Del Tab Sym w"), "{}", lines[2]);
        assert_eq!(lines[3], "battery pass 66%, 3.85 V, 31.2 C, Discharging");
        assert_eq!(lines[4], "sound pass heard");
        assert_eq!(lines[5], "ir fail sent, received nothing");
        assert_eq!(lines[6], "radios pass Wi-Fi connected, Bluetooth 1 connected");
        assert!(lines[7].starts_with("cap skipped not detected"), "{}", lines[7]);
        let summary = screen_text(&t.app);
        assert!(summary.contains("Keys") && summary.contains("fail") && summary.contains("skipped"), "{summary}");
        t.app.key(Key::Down, now);
        assert!(screen_text(&t.app).contains("4 of 46 keys"), "the selected step's detail");
        t.app.key(Key::Esc, now);
        assert!(t.app.st.is_none());
        assert_eq!(t.app.top(), Screen::Page { page: Page::About, sel: 0 });
    }

    #[test]
    fn all_keys_pass_and_the_last_press_goes_no_further() {
        let (mut t, _) = with_selftest("selftestkeys");
        let now = t.t0;
        start_selftest(&mut t, now);
        t.app.st.as_mut().unwrap().phase = Phase::Keys;
        let last = st::all_keys().last().unwrap();
        for k in st::all_keys().filter(|k| k.0 != last.0) {
            t.app.scan(k.0, now);
        }
        assert_eq!(phase(&t), Some(Phase::Keys));
        t.app.key(Key::Char(' '), now);
        t.app.scan(last.0, now);
        assert_eq!(phase(&t), Some(Phase::Sound));
        assert_eq!(t.app.st.as_ref().unwrap().results[st::KEYS], Some(st::pass("all 46 keys")));
        t.app.scan(0x40, now);
        assert_eq!(phase(&t), Some(Phase::Sound), "positions count only on the key picture");
    }

    #[test]
    fn esc_stops_the_self_test_and_the_rest_is_skipped() {
        let (mut t, _) = with_selftest("selftestesc");
        let now = t.t0;
        start_selftest(&mut t, now);
        t.app.key(Key::Esc, now);
        assert_eq!(phase(&t), Some(Phase::ScreenAsk), "Esc on a colour goes to the question");
        t.app.key(Key::Char('4'), now);
        assert_eq!(phase(&t), Some(Phase::Keys));
        t.app.key(Key::Esc, now);
        t.app.key(Key::Esc, now + Duration::from_secs(1));
        assert_eq!(phase(&t), Some(Phase::Keys), "two slow Escs are two key presses");
        t.app.key(Key::Esc, now + Duration::from_millis(1200));
        settle(&mut t, now);
        t.app.key(Key::Esc, now);
        assert_eq!(phase(&t), Some(Phase::Done(0)));
        let lines = result_lines(&t);
        assert_eq!(lines[1], "screen fail a colour did not fill evenly");
        assert!(lines[2].starts_with("keys fail 1 of 46"), "{}", lines[2]);
        assert_eq!(&lines[4..], ["sound skipped stopped", "ir skipped stopped", "radios skipped stopped", "cap skipped stopped"]);
    }

    #[test]
    fn without_a_player_or_ir_those_steps_are_skipped() {
        let mut t = setup("selftestnohw", &["A"]);
        let now = t.t0;
        t.app.power_news(PowerNews::Unreachable, now);
        t.app.wifi = Wifi::None;
        start_selftest(&mut t, now);
        t.app.key(Key::Esc, now);
        t.app.key(Key::Enter, now);
        t.app.key(Key::Esc, now);
        t.app.key(Key::Esc, now);
        assert_eq!(phase(&t), Some(Phase::IrAsk));
        t.app.key(Key::Enter, now);
        assert_eq!(phase(&t), Some(Phase::Done(0)));
        let r = &t.app.st.as_ref().unwrap().results;
        assert_eq!(r[st::SOUND], Some(st::skipped(text::ST_NO_HW)));
        assert_eq!(r[st::IR], Some(st::skipped(text::ST_NO_HW)));
        assert_eq!(r[st::BATTERY].as_ref().map(|c| c.outcome), Some(Outcome::Fail));
        assert_eq!(r[st::RADIOS].as_ref().map(|c| c.outcome), Some(Outcome::Fail));
    }

    #[test]
    fn self_test_screens_fit_the_panel() {
        let (mut t, _) = with_selftest("selftestlayout");
        let now = t.t0;
        start_selftest(&mut t, now);
        let long = "a very long detail that goes on well past the edge of the panel and further";
        let phases = [Phase::Intro, Phase::ScreenAsk, Phase::Keys, Phase::Sound, Phase::IrAsk, Phase::Ir, Phase::Done(0), Phase::Done(6)];
        for theme in 0..THEMES.len() {
            t.app.display.theme = theme;
            for p in phases {
                let run = t.app.st.as_mut().unwrap();
                run.phase = p;
                run.play_err = Some(long.into());
                run.results = vec![Some(st::fail(long)); st::STEPS.len()];
                for k in st::all_keys().step_by(3) {
                    run.keys.scan(k.0);
                }
                let mut c = Canvas::new();
                t.app.draw(&mut c);
                assert!(c.layout_problems().is_empty(), "{p:?}: {:?}\n{}", c.layout_problems(), t.app.text_dump(&c));
            }
        }
    }

    fn term_wait(t: &mut T, done: impl Fn(&App) -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done(&t.app) && Instant::now() < until {
            t.app.term_read();
            t.app.term_reap();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(done(&t.app), "{}", screen_text(&t.app));
    }

    #[test]
    fn the_terminal_keeps_its_shell_when_leaving() {
        let mut t = setup("term", &["A"]);
        let now = t.t0;
        let script = "stty -echo; echo ready; while read l; do echo \"got $l\"; [ \"$l\" = q ] && exit; done";
        t.app.term = crate::term::Term::new(Some(["/bin/sh", "-c", script].map(std::ffi::OsString::from).to_vec()));
        t.app.sel = names(&t.app).iter().position(|n| *n == text::TERMINAL).unwrap();
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.top(), Screen::Terminal);
        term_wait(&mut t, |a| screen_text(a).contains("ready"));
        for k in [Key::Char('f'), Key::Char('5'), Key::Char('x'), Key::Back, Key::Enter] {
            t.app.key(k, now);
        }
        term_wait(&mut t, |a| screen_text(a).contains("got f5"));
        assert_eq!(t.app.top(), Screen::Terminal, "digits go to the shell");
        t.app.key(Key::Help, now);
        assert!(screen_text(&t.app).contains(text::HELP_TERM_HOME));
        t.app.key(Key::Enter, now);
        assert_eq!(t.app.top(), Screen::Home);
        assert!(t.app.term.running());
        t.app.key(Key::Enter, now);
        assert!(screen_text(&t.app).contains("got f5"), "the same shell");
        let s = Duration::from_secs(1);
        t.app.key(Key::Esc, now + s);
        assert_eq!(t.app.top(), Screen::Home, "one Esc at the prompt goes Home");
        assert!(!t.app.term.running(), "and closes the shell");
        t.app.key(Key::Enter, now + s * 4);
        assert_eq!(t.app.top(), Screen::Terminal);
        term_wait(&mut t, |a| screen_text(a).contains("ready"));
        assert!(!screen_text(&t.app).contains("got f5"), "a fresh screen");
        for k in [Key::Char('q'), Key::Enter] {
            t.app.key(k, now);
        }
        term_wait(&mut t, |a| !a.term.running());
        assert_eq!(t.app.top(), Screen::Home);
    }
}
