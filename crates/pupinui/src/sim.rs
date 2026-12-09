//! The simulator: the same App in a desktop window, with sample apps and made-up hardware.

use crate::adb;
use crate::app::{self, App, Config, FakeProbe, Light};
use crate::power_link::PowerNews;
use crate::bt_link::BtNews;
use crate::sound_link::SoundNews;
use crate::wifi_link::WifiNews;
use crate::registry::{self, Source};
use crate::settings::{self, Settings};
use crate::status::{self, Dirs, Watcher};
use pupin_gfx::sim::Window;
use pupin_gfx::Canvas;
use std::time::Instant;

pub fn samples_dir() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/apps")
}

pub fn run() -> Result<(), String> {
    let mut win = Window::open("pupinUI sim", 3)?;
    let sources = if std::env::var_os("PUPINUI_APP_DIRS").is_some() { registry::sources() } else { vec![Source::native(samples_dir())] };
    let cfg = settings::config_dir();
    let settings_path = cfg.join("settings.txt");
    let settings = Settings::load(&settings_path);
    let bridge_on = settings.bridge || std::env::var("PUPINUI_BRIDGE").is_ok_and(|v| v == "1");
    let dirs = Dirs::under(&status::runtime_dir());
    dirs.create().map_err(|e| e.to_string())?;
    let now = Instant::now();
    let helper = adb::Helper::find().unwrap_or_else(|| adb::Helper::at(samples_dir().with_file_name("fake-adb")));
    let updates = crate::updates::find().unwrap_or_else(|| adb::Helper::at(samples_dir().with_file_name("fake-updates")));
    let socket = std::env::var_os("PUPINUI_ADB_SOCKET").map_or_else(|| status::runtime_dir().join("adbd"), Into::into);
    let mut link = adb::Link::new(socket);
    let config = Config { settings, settings_path: Some(settings_path), sources, dirs: Some(dirs.clone()), probe: Box::new(FakeProbe), adb: Some(Box::new(helper)), updates: Some(Box::new(updates)),
        megalink: Some(Box::new(crate::megalink::find().unwrap_or_else(|| adb::Helper::at(samples_dir().with_file_name("fake-megalink"))))),
        ssh: Some(Box::new(crate::ssh::FakeSsh::default())),
        leds: Some(fake_leds()),
        selftest: Some(Box::new(crate::selftest::find())),
        selftest_file: crate::selftest::results_path(),
        key_positions: false,
        wake: crate::jobs::no_wake(),
    };
    let mut app = App::new(config, now);
    app.start_usb_debugging();
    app.seed_history(crate::history::unix_now());
    app.power_news(PowerNews::State(app::sample_power()), now);
    let mut wifi = crate::wifi_link::FakeWifi::default();
    app.wifi_news(WifiNews::State(wifi.state()), now);
    let mut bt = crate::bt_link::FakeBt::default();
    app.bt_news(BtNews::State(bt.state()), now);
    let mut sound = crate::sound_link::FakeSound::default();
    app.sound_news(SoundNews::State(sound.state.clone()), now);
    let mut bridge = if bridge_on {
        let port = std::env::var("PUPINUI_BRIDGE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(crate::BRIDGE_PORT);
        let s = pupin_gfx::bridge::token(&cfg).and_then(|t| pupin_gfx::bridge::Server::start(("127.0.0.1", port), crate::BRIDGE_MAGIC, t, || {})).map_err(|e| format!("bridge: {e}"))?;
        eprintln!("pupinui: bridge on {}", s.addr());
        Some(s)
    } else {
        None
    };
    let mut watcher = Watcher::start(Some(&dirs), &app.app_dirs()).ok();
    let mut canvas = Canvas::new();
    let mut lit = app.light;
    while win.is_open() {
        let now = Instant::now();
        for k in win.keys() {
            app.key(k, now);
        }
        if let Some(b) = bridge.as_mut() {
            for k in b.keys() {
                app.key(k, now);
            }
        }
        if let Some(w) = &watcher {
            for c in w.changes() {
                app.on_change(c, now);
            }
        }
        app.term_read();
        app.term_reap();
        app.tick(now);
        if app.restart {
            return Ok(());
        }
        link.want(app.adb_on(), now);
        for ev in link.poll(now) {
            app.adb_event(ev, now);
        }
        for r in app.adb_replies.drain(..) {
            link.send(r);
        }
        if app.light != lit {
            if app.light == Light::Off {
                watcher = None;
            } else if lit == Light::Off {
                watcher = Watcher::start(Some(&dirs), &app.app_dirs()).ok();
                app.refresh_all(now);
            }
            lit = app.light;
            win.set_title(&format!("pupinUI sim · screen {lit:?}"));
        }
        if app.needs_draw() {
            app.draw(&mut canvas);
        }
        if std::mem::take(&mut app.shot) {
            let r = app::save_screenshot(&canvas);
            app.shot_saved(r, now);
        }
        if let Some(id) = app.launch.take()
            && let Some(a) = app.apps.iter().find(|a| a.id == id).cloned()
        {
            app.app_started();
            let r = registry::command(&a, Some(&dirs)).status();
            app.app_finished(&id, r, Instant::now());
        }
        if app.power.take().is_some() {
            app.power_failed(&"not in the simulator", now);
        }
        app.display_calls.clear();
        for op in std::mem::take(&mut app.wifi_calls) {
            for n in wifi.call(op) {
                app.wifi_news(n, now);
            }
        }
        for op in std::mem::take(&mut app.bt_calls) {
            for n in bt.call(op) {
                app.bt_news(n, now);
            }
        }
        for op in std::mem::take(&mut app.sound_calls) {
            for n in sound.call(op) {
                app.sound_news(n, now);
            }
        }
        if bt.pairing.is_some() && bt.state().prompt.is_some_and(|p| p.kind() == pupin_engine::api::bluetooth::PromptKind::Show) {
            for n in bt.finish_pairing("") {
                app.bt_news(n, now);
            }
        }
        if let Some(b) = &bridge {
            b.publish(&canvas, || app.text_dump(&canvas));
        }
        let shade = match app.light {
            Light::On => 100,
            Light::Dim => 45,
            Light::Off => 0,
        };
        win.show(&canvas, shade);
    }
    app.save_settings();
    Ok(())
}

fn fake_leds() -> std::path::PathBuf {
    let dir = status::runtime_dir().join("fake-leds");
    for name in ["ext_5v_out", "grove_5v_out"] {
        let d = dir.join(name);
        let _ = std::fs::create_dir_all(&d);
        if !d.join("brightness").exists() {
            let _ = std::fs::write(d.join("brightness"), "0\n");
        }
    }
    dir
}
