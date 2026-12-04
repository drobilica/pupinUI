//! The simulator: the same App in a desktop window, with sample apps and made-up hardware.

use crate::app::{self, App, Config, FakeProbe, Light};
use crate::registry::{self, Source};
use crate::settings::{self, Settings};
use crate::status::{self, Dirs, Watcher};
use pupin_ui::sim::Window;
use pupin_ui::Canvas;
use std::cell::RefCell;
use std::rc::Rc;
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
    let probe = Rc::new(RefCell::new(FakeProbe::default()));
    let now = Instant::now();
    let mut app = App::new(Config { settings, settings_path: Some(settings_path), sources, dirs: Some(dirs.clone()), probe: Box::new(probe) }, now);
    let mut bridge = if bridge_on {
        let port = std::env::var("PUPINUI_BRIDGE_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(crate::BRIDGE_PORT);
        let s = pupin_ui::bridge::token(&cfg).and_then(|t| pupin_ui::bridge::Server::start(("127.0.0.1", port), crate::BRIDGE_MAGIC, t, || {})).map_err(|e| format!("bridge: {e}"))?;
        eprintln!("pupinui: bridge on {}", s.addr());
        Some(s)
    } else {
        None
    };
    let mut watcher = Watcher::start(&dirs, &app.app_dirs()).ok();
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
        app.tick(now);
        if app.light != lit {
            if app.light == Light::Off {
                watcher = None;
            } else if lit == Light::Off {
                watcher = Watcher::start(&dirs, &app.app_dirs()).ok();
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
        if let Some(i) = app.launch.take() {
            let a = &app.apps[i];
            let r = std::process::Command::new(&a.exec[0]).args(&a.exec[1..]).env("PUPINUI_STATUS_DIR", &dirs.status).env("PUPINUI_TOAST_DIR", &dirs.toast).env("PUPINUI_APP_ID", &a.status_id).status();
            app.app_finished(i, r, Instant::now());
        }
        if app.power.take().is_some() {
            app.power_failed(&"not in the simulator", now);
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
