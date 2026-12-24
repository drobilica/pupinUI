//! The device main loop: sleeps in poll() on the keyboard, signals, one timer, inotify,
//! input uevents, the power engine, adbd's framework socket, the debug bridge and the
//! Terminal's shell, and wakes only when one of them has news.

use crate::adb;
use crate::app::{self, App, Config, Light, RealProbe};
use crate::control::Control;
use crate::display_link::DisplayLink;
use crate::power_link::PowerLink;
use crate::bt_link::BtLink;
use crate::sound_link::SoundLink;
use crate::wifi_link::WifiLink;
use crate::registry;
use crate::settings::{self, Settings};
use crate::status::{self, Dirs, Watcher};
use pupin_gfx::fb::Framebuffer;
use megalink_proto::{Body, Done, Envelope, Failure, FailureCode, State, Text};
use pupin_gfx::input::{Keyboard, Source};
use pupin_gfx::gfx::{H, Rgb, W};
use pupin_gfx::image::Image;
use pupin_gfx::{Canvas, Key};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::ExitStatus;
use std::time::{Duration, Instant};

const SIGNALS: [i32; 4] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD];
/// An app asked to stop gets this long before SIGKILL.
const KILL_AFTER: Duration = Duration::from_secs(3);
const KEYBOARD_WAIT: Duration = Duration::from_secs(5);
const SCREEN_WAIT: Duration = Duration::from_secs(15);
/// How long the app in front gets to answer a screen text ask.
const TEXT_WAIT: Duration = Duration::from_secs(1);

fn check(r: i32) -> io::Result<OwnedFd> {
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `r` is a descriptor the kernel just handed us.
    Ok(unsafe { OwnedFd::from_raw_fd(r) })
}

/// Blocks the signals in every thread started later and returns a signalfd for them.
fn signal_fd() -> io::Result<OwnedFd> {
    // SAFETY: plain sigset manipulation and a new signalfd.
    unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in SIGNALS {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        check(libc::signalfd(-1, &set, libc::SFD_NONBLOCK | libc::SFD_CLOEXEC))
    }
}

/// Signal numbers waiting on the signalfd.
fn signals(fd: &OwnedFd) -> Vec<i32> {
    let mut out = Vec::new();
    let mut info = [0u8; 128];
    // SAFETY: reading whole signalfd_siginfo records into our buffer.
    while unsafe { libc::read(fd.as_raw_fd(), info.as_mut_ptr().cast(), info.len()) } == 128 {
        out.push(u32::from_ne_bytes([info[0], info[1], info[2], info[3]]) as i32);
    }
    out
}

struct Timer(OwnedFd);

impl Timer {
    fn new() -> io::Result<Timer> {
        // SAFETY: a new monotonic timerfd.
        check(unsafe { libc::timerfd_create(libc::CLOCK_MONOTONIC, libc::TFD_NONBLOCK | libc::TFD_CLOEXEC) }).map(Timer)
    }

    /// Fires once at `at`, or never with None.
    fn arm(&self, at: Option<Instant>, now: Instant) {
        let d = at.map(|a| a.saturating_duration_since(now).max(Duration::from_micros(100)));
        let spec = libc::itimerspec {
            it_interval: libc::timespec { tv_sec: 0, tv_nsec: 0 },
            it_value: match d {
                Some(d) => libc::timespec { tv_sec: d.as_secs() as _, tv_nsec: d.subsec_nanos() as _ },
                None => libc::timespec { tv_sec: 0, tv_nsec: 0 },
            },
        };
        // SAFETY: a relative one-shot setting on our timerfd.
        unsafe { libc::timerfd_settime(self.0.as_raw_fd(), 0, &spec, std::ptr::null_mut()) };
    }
}

fn drain(fd: RawFd) {
    let mut buf = [0u8; 8192];
    // SAFETY: reading into our buffer from a non-blocking descriptor we own.
    while unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
}

/// Kernel and udev uevents; udev's come once a new input node has its group.
fn uevent_socket() -> io::Result<OwnedFd> {
    // SAFETY: a netlink socket bound to the kernel's uevent group.
    unsafe {
        let fd = check(libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_KOBJECT_UEVENT))?;
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = 1 | 2;
        if libc::bind(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_nl>() as u32) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

/// Whether any waiting uevent is about an input device. Every uevent wakes the loop (a socket
/// filter cannot find SUBSYSTEM= at its varying offset), but the others are dropped here.
fn input_uevents(fd: &OwnedFd) -> bool {
    let mut input = false;
    let mut buf = [0u8; 4096];
    loop {
        // SAFETY: reading one datagram into our buffer.
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            return input;
        }
        input |= buf[..n as usize].split(|&b| b == 0).any(|f| f == b"SUBSYSTEM=input");
    }
}

fn poll(fds: &mut [libc::pollfd]) {
    // SAFETY: valid pollfds for the call; -1 entries are ignored by the kernel.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
}

fn pfd(fd: Option<RawFd>) -> libc::pollfd {
    libc::pollfd { fd: fd.unwrap_or(-1), events: libc::POLLIN, revents: 0 }
}

/// Early at boot the panel driver may not have probed yet, or udev not given the node its group.
fn open_framebuffer() -> io::Result<Framebuffer> {
    let until = Instant::now() + SCREEN_WAIT;
    loop {
        match Framebuffer::open() {
            Ok(fb) => return Ok(fb),
            Err(e) if Instant::now() >= until => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Early at boot the keyboard may not be there yet, or the previous owner may still hold it.
fn open_keyboard() -> io::Result<Keyboard> {
    let until = Instant::now() + KEYBOARD_WAIT;
    loop {
        match Keyboard::open() {
            Ok(kb) => return Ok(kb),
            Err(e) if Instant::now() >= until => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

fn boot_time() -> String {
    std::fs::read_to_string("/proc/uptime").ok()
        .and_then(|s| s.split_whitespace().next().map(str::to_owned)).unwrap_or_default()
}

fn boot_splash(canvas: &mut Canvas, fb: &mut Framebuffer) -> io::Result<()> {
    let logo = Image::decode(&include_bytes!("../assets/boot-logo.png")[..])?;
    canvas.clear(Rgb(8, 8, 16));
    canvas.blit(&logo, (W - logo.w as i32) / 2, (H - logo.h as i32) / 2);
    fb.present(canvas)?;
    Ok(())
}

// Home can beat systemd's sockets. Connect off the input thread while the engines start.
fn boot_link<L: Send + 'static, N: Send + 'static>(
    wake: Option<&crate::jobs::Wake>, name: &str, current: &L,
    open: fn(Instant) -> (L, Vec<N>), fd: fn(&L) -> Option<RawFd>, apply: fn(&mut App, N, Instant),
) -> impl FnMut(&mut L, &mut App, Instant) + use<L, N> {
    let mut pending = wake.filter(|_| fd(current).is_none()).map(|wake| {
        let wake = wake.clone();
        let path = pupin_engine::socket_path(name);
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(3);
            while !path.exists() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
            }
            if tx.send(open(Instant::now())).is_ok() {
                wake();
            }
        });
        rx
    });
    move |current, app, now| {
        if let Some((link, news)) = pending.as_ref().and_then(|rx| rx.try_recv().ok()) {
            pending = None;
            if fd(current).is_none() && fd(&link).is_some() {
                *current = link;
                for n in news {
                    apply(app, n, now);
                }
            }
        }
    }
}

pub fn run() -> io::Result<()> {
    let virtual_device = pupin_gfx::virtual_device::dir().is_some();
    let ready = status::runtime_dir().join("ready");
    let show_splash = !virtual_device && !ready.exists();
    let _ = std::fs::remove_file(&ready);
    let mut marked_ready = false;
    let sigfd = signal_fd()?;
    let mut fb = open_framebuffer()?;
    let pre_reset = show_splash && std::fs::remove_file(status::runtime_dir().join("panel-reset")).is_ok();
    if !pre_reset && let Err(e) = fb.reset_panel() {
        eprintln!("pupinui: panel reset: {e}");
    }
    let mut canvas = Canvas::new();
    if show_splash {
        match boot_splash(&mut canvas, &mut fb) {
            Ok(()) => eprintln!("pupinui: boot logo presented at {}s", boot_time()),
            Err(e) => eprintln!("pupinui: boot logo: {e}"),
        }
    }
    let uevents = (!virtual_device).then(|| uevent_socket().map_err(|e| eprintln!("pupinui: uevents: {e}")).ok()).flatten();
    let mut kb = open_keyboard()?;
    let cfg = settings::config_dir();
    let settings_path = cfg.join("settings.txt");
    let settings = Settings::load(&settings_path);
    let dirs = Dirs::under(&status::runtime_dir());
    let dirs = match dirs.create() {
        Ok(()) => Some(dirs),
        Err(e) => {
            eprintln!("pupinui: no status files: {e}");
            None
        }
    };
    let bridge_on = !virtual_device && (settings.bridge || std::env::var("PUPINUI_BRIDGE").is_ok_and(|v| v == "1"));
    // SAFETY: an eventfd that lives as long as the process: bridge and worker threads may still signal it.
    let wake_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    let wake: crate::jobs::Wake = std::sync::Arc::new(move || {
        if wake_fd >= 0 {
            let one = 1u64.to_ne_bytes();
            // SAFETY: an 8-byte write to the process-long eventfd.
            unsafe { libc::write(wake_fd, one.as_ptr().cast(), 8) };
        }
    });
    let now = Instant::now();
    let adb = (!virtual_device).then(adb::Helper::find).flatten();
    let mut app = App::new(
        Config {
            settings,
            settings_path: Some(settings_path),
            sources: registry::sources(),
            dirs: dirs.clone(),
            probe: Box::new(RealProbe),
            adb: adb.clone().map(|h| Box::new(h) as Box<dyn adb::Adb>),
            megalink: (!virtual_device).then(|| crate::megalink::find().map(|h| Box::new(h) as Box<dyn crate::megalink::Megalink>)).flatten(),
            ssh: (!virtual_device).then(crate::ssh::find).flatten(),
            updates: (!virtual_device).then(|| crate::updates::find().map(|h| Box::new(h) as Box<dyn crate::updates::Updates>)).flatten(),
            leds: (!virtual_device).then(|| "/sys/class/leds".into()),
            selftest: (!virtual_device).then(|| Box::new(crate::selftest::find()) as _),
            selftest_file: crate::selftest::results_path(),
            key_positions: true,
            wake: wake.clone(),
        },
        now,
    );
    let lock_file = status::runtime_dir().join("locked");
    let mut saved_lock = lock_file.is_file();
    if saved_lock { app.lock(); }
    if show_splash {
        app.draw(&mut canvas);
        fb.present(&canvas)?;
        eprintln!("pupinui: first Home frame presented at {}s", boot_time());
    }
    if let Some(helper) = adb {
        if wake_fd >= 0 {
            app.probe_usb_debugging(helper, wake.clone());
        } else {
            app.start_usb_debugging();
        }
    }
    let timer = Timer::new()?;
    let mut bridge = None;
    if bridge_on && wake_fd >= 0 {
        let wake = wake.clone();
        match pupin_gfx::bridge::token(&cfg).and_then(|t| pupin_gfx::bridge::Server::start(("127.0.0.1", crate::BRIDGE_PORT), crate::BRIDGE_MAGIC, t, move || wake())) {
            Ok(s) => bridge = Some(s),
            Err(e) => eprintln!("pupinui: bridge: {e}"),
        }
    }
    let start_watch = |app: &App| Watcher::start(dirs.as_ref(), &app.app_dirs()).map_err(|e| eprintln!("pupinui: inotify: {e}")).ok();
    let mut watcher = start_watch(&app);
    app.refresh_all(now);
    if !virtual_device && let Some(dir) = std::env::var_os("STATE_DIRECTORY") {
        app.load_battery_history(dir.into());
    }
    let (mut power, news) = PowerLink::open(now);
    for n in news {
        app.power_news(n, now);
    }
    let (mut display, news) = DisplayLink::open(now);
    for n in news {
        app.display_news(n, now);
    }
    let (mut wifi, news) = WifiLink::open(now);
    for n in news {
        app.wifi_news(n, now);
    }
    let (mut bt, news) = BtLink::open(now);
    for n in news {
        app.bt_news(n, now);
    }
    let (mut sound, news) = SoundLink::open(now);
    for n in news {
        app.sound_news(n, now);
    }
    let early = (show_splash && wake_fd >= 0).then_some(&wake);
    let mut boot_power = boot_link(early, pupin_engine::api::power::NAME, &power, PowerLink::open, PowerLink::fd, App::power_news);
    let mut boot_display = boot_link(early, pupin_engine::api::display::NAME, &display, DisplayLink::open, DisplayLink::fd, App::display_news);
    let mut boot_wifi = boot_link(early, pupin_engine::api::wifi::NAME, &wifi, WifiLink::open, WifiLink::fd, App::wifi_news);
    let mut boot_bt = boot_link(early, pupin_engine::api::bluetooth::NAME, &bt, BtLink::open, BtLink::fd, App::bt_news);
    let mut boot_sound = boot_link(early, pupin_engine::api::sound::NAME, &sound, SoundLink::open, SoundLink::fd, App::sound_news);
    let mut lit = app.light;
    let mut link = (!virtual_device).then(|| adb::Link::new(adb::Link::socket_path()));
    let mut control = Control::bind().map_err(|e| eprintln!("pupinui: control socket: {e}")).ok();
    let mut pairing: Option<crate::pairing::Dialog> = None;
    let mut pairing_dirty = false;
    let mut pairing_canvas = Canvas::new();
    let mut private_frame: Option<pupin_gfx::screen_privacy::Guard> = None;
    let mut text_seq = 0u64;
    let mut local_esc: Option<Instant> = None;
    let mut last_state: Option<State> = None;
    let result = loop {
        let now = Instant::now();
        boot_power(&mut power, &mut app, now);
        boot_display(&mut display, &mut app, now);
        boot_wifi(&mut wifi, &mut app, now);
        boot_bt(&mut bt, &mut app, now);
        boot_sound(&mut sound, &mut app, now);
        app.tick(now);
        if !app.counting() && !app.stopping() && saved_lock != app.locked() {
            saved_lock = app.locked();
            if saved_lock {
                let _ = std::fs::write(&lock_file, b"");
            } else {
                let _ = std::fs::remove_file(&lock_file);
            }
        }
        if let Some(dialog) = pairing.as_mut() {
            pairing_dirty |= dialog.tick(now);
            if app.counting() || app.stopping() || app.light == Light::Off {
                dialog.cancel_code();
                private_frame = dialog.take_guard();
                pairing = None;
                app.invalidate();
            }
        }
        if app.restart {
            break Ok(());
        }
        if let Some(link) = link.as_mut() {
            link.want(app.adb_on(), now);
            for r in app.adb_replies.drain(..) {
                link.send(r);
            }
        }
        if app.light != lit {
            if app.light == Light::Off {
                watcher = None;
            } else if lit == Light::Off {
                watcher = start_watch(&app);
                app.refresh_all(now);
            }
            lit = app.light;
        }
        show_light(&mut display, &mut app, now);
        for op in std::mem::take(&mut app.display_calls) {
            for n in display.call(op, now) {
                app.display_news(n, now);
            }
        }
        for op in std::mem::take(&mut app.wifi_calls) {
            for n in wifi.call(op, now) {
                app.wifi_news(n, now);
            }
        }
        for op in std::mem::take(&mut app.bt_calls) {
            for n in bt.call(op, now) {
                app.bt_news(n, now);
            }
        }
        for op in std::mem::take(&mut app.sound_calls) {
            for n in sound.call(op, now) {
                app.sound_news(n, now);
            }
        }
        if let Some(dialog) = pairing.as_mut() {
            if pairing_dirty && app.light != Light::Off {
                dialog.draw(&mut pairing_canvas, app.theme(), app.wireless_ip());
                if let Err(e) = fb.present(&pairing_canvas) {
                    break Err(e);
                }
                dialog.presented();
                pairing_dirty = false;
            }
        } else if app.light != Light::Off && (app.needs_draw() || private_frame.is_some()) {
            app.draw(&mut canvas);
            if let Err(e) = fb.present(&canvas) {
                break Err(e);
            }
            if let Some(guard) = private_frame.take() {
                let _ = guard.reveal();
            }
            text_seq += 1;
            if !marked_ready {
                let _ = pupin_gfx::screen_privacy::clear_after_present();
                marked_ready = std::fs::write(&ready, b"").is_ok();
                if marked_ready && show_splash {
                    eprintln!("pupinui: Home ready for input at {}s", boot_time());
                }
            }
        }
        if std::mem::take(&mut app.shot) {
            let r = app::save_screenshot(&canvas);
            app.shot_saved(r, now);
            continue;
        }
        if pairing.is_none() && let Some(b) = &bridge {
            b.publish(&canvas, || app.text_dump(&canvas));
        }
        if let Some(id) = app.launch.take() {
            let Some(entry) = app.apps.iter().find(|a| a.id == id).cloned() else { continue };
            drop(watcher.take());
            app.app_started();
            if let Some(c) = control.as_mut() {
                c.broadcast(&state_event(&app, Some(&entry.id)));
            }
            let (outcome, stop) = launch(&entry, &mut app, dirs.as_ref(), &mut kb, &sigfd, &mut power, &timer, &mut control, &mut display);
            kb.rescan();
            if let Err(e) = kb.grab(true) {
                eprintln!("pupinui: keyboard grab: {e}");
            }
            if let Err(e) = fb.reset_panel() {
                eprintln!("pupinui: panel reset: {e}");
            }
            fb.invalidate();
            display.forget();
            if let Some(b) = bridge.as_mut() {
                b.keys_discard();
            }
            watcher = start_watch(&app);
            app.app_finished(&id, outcome, Instant::now());
            if let Some(c) = control.as_mut() {
                c.broadcast(&state_event(&app, None));
            }
            if stop {
                break Ok(());
            }
            continue;
        }
        if let Some(p) = app.power.take() {
            for n in power.request(p, now) {
                app.power_news(n, now);
            }
            continue;
        }
        if let Some(c) = control.as_mut() {
            if app.mirror && !c.has_clients() {
                app.set_mirror(false, now);
            }
            let st = state(&app, None);
            if last_state.as_ref() != Some(&st) {
                c.broadcast(&Envelope::new(0, Body::State(st.clone())));
                last_state = Some(st);
            }
        }
        let next = [pairing.as_ref().and_then(crate::pairing::Dialog::deadline), app.next_deadline(now), kb.repeat_at(), power.deadline(), display.retry_at(), wifi.retry_at(), bt.retry_at(), sound.retry_at(), link.as_ref().and_then(adb::Link::retry_at)].into_iter().flatten().min();
        timer.arm(next, now);
        let mut fds = vec![
            pfd(Some(kb.as_raw_fd())),
            pfd(Some(sigfd.as_raw_fd())),
            pfd(Some(timer.0.as_raw_fd())),
            pfd(watcher.as_ref().map(|w| w.as_raw_fd())),
            pfd(uevents.as_ref().map(|u| u.as_raw_fd())),
            pfd((wake_fd >= 0).then_some(wake_fd)),
            pfd(link.as_ref().and_then(|l| l.fds()[0])),
            pfd(link.as_ref().and_then(|l| l.fds()[1])),
            pfd(app.term_fd()),
            pfd(power.fd()),
            pfd(display.fd()),
            pfd(wifi.fd()),
            pfd(bt.fd()),
            pfd(sound.fd()),
        ];
        let ctl_at = fds.len();
        fds.extend(control.iter().flat_map(|c| c.fds()).map(|f| pfd(Some(f))));
        poll(&mut fds);
        let now = Instant::now();
        let ready = |i: usize| fds[i].revents != 0;
        if fds[ctl_at..].iter().any(|f| f.revents != 0)
            && let Some(c) = control.as_mut()
        {
            for (i, env) in c.requests() {
                let (body, changed) = if pairing.is_some() && !matches!(env.body, Some(Body::StatePull(_) | Body::AppsPull(_))) {
                    (failure(FailureCode::Busy, "local pairing settings are open"), false)
                } else {
                    home_request(&env, &mut app, &canvas, text_seq, now)
                };
                c.reply(i, &Envelope::new(env.id, body));
                if changed {
                    c.broadcast(&state_event(&app, None));
                }
            }
        }
        if fds[0].revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL) != 0 {
            break Err(io::Error::other("the keyboard went away"));
        }
        if ready(1) {
            if signals(&sigfd).iter().any(|s| *s != libc::SIGCHLD) {
                break Ok(());
            }
            app.term_reap();
        }
        if ready(8) {
            app.term_read();
        }
        if ready(2) {
            drain(timer.0.as_raw_fd());
        }
        if ready(0) || kb.repeat_at().is_some_and(|t| t <= now) {
            for p in kb.read(now) {
                if app.mirror && p.source != Source::Remote {
                    if double_esc(&p, &mut local_esc, now)
                        && app.set_mirror(false, now)
                        && let Some(c) = control.as_mut()
                    {
                        c.broadcast(&state_event(&app, None));
                    }
                    continue;
                }
                if let Some(dialog) = pairing.as_mut() {
                    if p.source == Source::Builtin {
                        app.wake(now);
                        if dialog.key(p.key, now) {
                            pairing_dirty = true;
                        } else {
                            fb.invalidate();
                            private_frame = dialog.take_guard();
                            pairing = None;
                            app.invalidate();
                        }
                    }
                    continue;
                }
                if p.source == Source::Builtin && !p.repeat && app.light == Light::On
                    && matches!(p.key, Key::Enter | Key::Char('6')) && app.provisioning_selected()
                {
                    app.wake(now);
                    match crate::pairing::Dialog::open() {
                        Ok(dialog) => { pairing = Some(dialog); pairing_dirty = true; }
                        Err(e) => app.toast(e.to_string(), true, now),
                    }
                    continue;
                }
                if p.repeat {
                    app.key_repeat(p.key, now);
                } else {
                    let was_on = app.light == Light::On;
                    app.key(p.key, now);
                    if !was_on {
                        kb.cancel_repeat();
                    }
                }
            }
            for s in kb.take_scans() {
                if !app.mirror {
                    app.scan(s, now);
                }
            }
        }
        if ready(3)
            && let Some(w) = &watcher
        {
            for c in w.changes() {
                app.on_change(c, now);
            }
        }
        if ready(4) && uevents.as_ref().is_some_and(input_uevents) {
            kb.rescan();
        }
        if ready(9) || power.deadline().is_some_and(|t| t <= now) {
            for n in power.poll(now) {
                app.power_news(n, now);
            }
        }
        if ready(10) || display.retry_at().is_some_and(|t| t <= now) {
            for n in display.poll(now) {
                app.display_news(n, now);
            }
        }
        if ready(11) || wifi.retry_at().is_some_and(|t| t <= now) {
            for n in wifi.poll(now) {
                app.wifi_news(n, now);
            }
        }
        if ready(12) || bt.retry_at().is_some_and(|t| t <= now) {
            for n in bt.poll(now) {
                app.bt_news(n, now);
            }
        }
        if ready(13) || sound.retry_at().is_some_and(|t| t <= now) {
            for n in sound.poll(now) {
                app.sound_news(n, now);
            }
        }
        if let Some(link) = link.as_mut()
            && (ready(6) || ready(7) || link.retry_at().is_some_and(|t| t <= now))
        {
            for ev in link.poll(now) {
                app.adb_event(ev, now);
            }
        }
        if ready(5) {
            drain(wake_fd);
            if let Some(b) = bridge.as_mut() {
                for k in b.keys() {
                    if pairing.is_none() { app.key(k, now); }
                }
            }
        }
    };
    app.save_settings();
    app.save_battery_history();
    drop(bridge);
    canvas.px.fill(0);
    if let Some(mut dialog) = pairing.take() {
        dialog.cancel_code();
        private_frame = dialog.take_guard().or(private_frame);
    }
    if fb.present(&canvas).is_ok() && let Some(guard) = private_frame {
        let _ = guard.reveal();
    }
    display.forget();
    display.show(pupin_engine::api::display::Light::On, Instant::now());
    result
}

fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn signal_group(group: i32, sig: i32) -> bool {
    // SAFETY: signalling a process group we started.
    unsafe { libc::kill(-group, sig) == 0 }
}

/// Runs `entry` with the keyboard released and waits for it, still following the power
/// engine. The app gets SIGTERM, then SIGKILL [`KILL_AFTER`] later, when pupinUI is asked to
/// stop, the battery is empty or the device shuts down. True when pupinUI should stop.
#[allow(clippy::too_many_arguments)]
fn launch(entry: &registry::App, app: &mut App, dirs: Option<&Dirs>, kb: &mut Keyboard, sigfd: &OwnedFd, power: &mut PowerLink, timer: &Timer, control: &mut Option<Control>, display: &mut DisplayLink) -> (io::Result<ExitStatus>, bool) {
    if let Err(e) = kb.grab(false) {
        eprintln!("pupinui: keyboard release: {e}");
    }
    let (mut asker, theirs) = match entry.text.then(pupin_gfx::screen_text::pair) {
        Some(Ok((asker, theirs))) => (Some(asker), Some(theirs)),
        Some(Err(e)) => {
            eprintln!("pupinui: screen text: {e}");
            (None, None)
        }
        None => (None, None),
    };
    let mut command = registry::command(entry, dirs);
    if pupin_gfx::virtual_device::dir().is_some() {
        command.env("PUPIN_THEME", app.theme().name);
    }
    if let Some(fd) = &theirs {
        registry::hand_text_fd(&mut command, fd.as_raw_fd());
    }
    let panel = std::os::unix::net::UnixDatagram::pair().ok().filter(|(s, _)| s.set_nonblocking(true).is_ok());
    if let Some((_, child)) = &panel {
        command.env("PUPINUI_PANEL_FD", child.as_raw_fd().to_string());
        registry::inherit_fd(&mut command, child.as_raw_fd());
    }
    let spawned = command.spawn();
    let panel = panel.map(|(ui, _)| ui);
    let mut managed = false;
    let mut sent = None;
    drop(theirs);
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            kb.discard();
            return (Err(e), false);
        }
    };
    let group = child.id() as i32;
    let (mut quit, mut stopping) = (false, false);
    let mut kill_at = None;
    let mut local_esc: Option<Instant> = None;
    let mut last_esc = None;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        let now = Instant::now();
        if kill_at.is_some_and(|t| now >= t) {
            signal_group(group, libc::SIGKILL);
            kill_at = None;
        }
        let mut deadline = earliest(kill_at, power.deadline());
        if managed {
            app.idle_tick(now);
            show_light(display, app, now);
            if sent != Some(app.light) && let Some(socket) = &panel {
                let message: &[u8] = if app.light == Light::On { b"on" } else { b"dim" };
                if socket.send(message).is_ok() {
                    sent = Some(app.light);
                    if let Some(c) = control.as_mut() {
                        c.broadcast(&state_event(app, Some(&entry.id)));
                    }
                } else {
                    deadline = earliest(deadline, Some(now + Duration::from_millis(100)));
                }
            }
            deadline = earliest(deadline, earliest(app.idle_deadline(), display.retry_at()));
        }
        timer.arm(deadline, now);
        let mut fds = vec![pfd(Some(sigfd.as_raw_fd())), pfd(Some(timer.0.as_raw_fd())), pfd(power.fd()), pfd(Some(kb.as_raw_fd())),
            pfd(panel.as_ref().map(AsRawFd::as_raw_fd)), pfd(if managed { display.fd() } else { None })];
        fds.extend(control.iter().flat_map(|c| c.fds()).map(|f| pfd(Some(f))));
        poll(&mut fds);
        let now = Instant::now();
        let mut stop = false;
        if managed && (fds[5].revents != 0 || display.retry_at().is_some_and(|t| now >= t)) {
            for news in display.poll(now) { app.display_news(news, now); }
        }
        if fds[4].revents != 0 && let Some(socket) = &panel {
            let mut buf = [0; 16];
            while let Ok(n) = socket.recv(&mut buf) {
                match &buf[..n] {
                    b"ready" => { managed = true; app.wake(now); }
                    b"key" if managed => app.wake(now),
                    b"lock" if managed && !app.counting() && !app.stopping() => {
                        app.lock();
                        stop = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if fds[6..].iter().any(|f| f.revents != 0)
            && let Some(c) = control.as_mut()
        {
            for (i, env) in c.requests() {
                let asked = matches!(env.body, Some(Body::TextPull(_))).then(|| asker.as_mut()?.ask(TEXT_WAIT)).flatten();
                let (body, changed, quit_app) = match asked {
                    Some((seq, text)) => (Body::Text(Text { available: true, seq, text }), false, false),
                    None => app_request(&env, app, &entry.id, now),
                };
                c.reply(i, &Envelope::new(env.id, body));
                stop |= quit_app;
                if changed {
                    show_light(display, app, now);
                    c.broadcast(&state_event(app, Some(&entry.id)));
                }
            }
            if app.mirror && !c.has_clients() && app.set_mirror(false, now) {
                show_light(display, app, now);
            }
        }
        if fds[0].revents != 0 && signals(sigfd).iter().any(|s| *s != libc::SIGCHLD) {
            quit = true;
            stop = true;
        }
        if fds[1].revents != 0 {
            drain(timer.0.as_raw_fd());
        }
        if fds[3].revents != 0 {
            for p in kb.read(now) {
                if app.mirror && p.source != Source::Remote {
                    if double_esc(&p, &mut local_esc, now) && app.set_mirror(false, now) {
                        show_light(display, app, now);
                        if let Some(c) = control.as_mut() {
                            c.broadcast(&state_event(app, Some(&entry.id)));
                        }
                    }
                    continue;
                }
                stop |= !managed && double_esc(&p, &mut last_esc, now);
            }
        }
        if fds[2].revents != 0 || power.deadline().is_some_and(|t| now >= t) {
            for n in power.poll(now) {
                app.power_news(n, now);
            }
            stop |= app.counting() || app.stopping();
        }
        if stop && !stopping {
            stopping = true;
            signal_group(group, libc::SIGTERM);
            kill_at = Some(now + KILL_AFTER);
        }
    };
    end_group(group);
    kb.discard();
    (status, quit)
}

fn show_light(display: &mut DisplayLink, app: &mut App, now: Instant) {
    for n in display.show(app.engine_light(), now) {
        app.display_news(n, now);
    }
}

fn double_esc(p: &pupin_gfx::input::Press, last: &mut Option<Instant>, now: Instant) -> bool {
    if p.key != Key::Esc {
        *last = None;
        return false;
    }
    if p.repeat {
        return false;
    }
    if last.is_some_and(|t| now.duration_since(t) <= app::DOUBLE_ESC) {
        *last = None;
        return true;
    }
    *last = Some(now);
    false
}

fn state(app: &App, foreground: Option<&str>) -> State {
    State { foreground: foreground.unwrap_or("").into(), screen_on: app.light != Light::Off, locked: app.locked(), mirror: app.mirror }
}

fn state_event(app: &App, foreground: Option<&str>) -> Envelope {
    Envelope::new(0, Body::State(state(app, foreground)))
}

fn failure(code: FailureCode, message: &str) -> Body {
    Body::Failure(Failure { code: code as i32, message: message.into() })
}

fn apps(app: &App, running: Option<&str>) -> Body {
    let apps = app.apps.iter().map(|a| megalink_proto::App { id: a.id.clone(), name: a.name.clone(), running: Some(a.id.as_str()) == running }).collect();
    Body::Apps(megalink_proto::Apps { apps })
}

/// A control request while the home screen is in front. True when the state changed.
fn home_request(env: &Envelope, app: &mut App, canvas: &Canvas, text_seq: u64, now: Instant) -> (Body, bool) {
    match &env.body {
        Some(Body::StatePull(_)) => (Body::State(state(app, None)), false),
        Some(Body::AppsPull(_)) => (apps(app, None), false),
        Some(Body::AppStart(a)) if app.apps.iter().any(|x| x.id == a.id) => match app.launch_blocked() {
            Some(why) => (failure(FailureCode::Busy, why), false),
            None => {
                app.wake(now);
                app.launch = Some(a.id.clone());
                (Body::Done(Done {}), false)
            }
        },
        Some(Body::AppStart(_)) => (failure(FailureCode::NotFound, "no such app"), false),
        Some(Body::AppStop(_)) => (Body::Done(Done {}), false),
        Some(Body::TextPull(_)) => (Body::Text(Text { available: true, seq: text_seq, text: app.text_dump(canvas) }), false),
        Some(Body::Mirror(m)) => {
            let changed = app.set_mirror(m.on, now);
            (Body::Done(Done {}), changed)
        }
        Some(Body::Wake(_)) => {
            app.wake(now);
            (Body::Done(Done {}), false)
        }
        _ => (failure(FailureCode::Unsupported, "not a home screen request"), false),
    }
}

/// A control request while `running` has the screen: (reply, state changed, stop the app).
fn app_request(env: &Envelope, app: &mut App, running: &str, now: Instant) -> (Body, bool, bool) {
    match &env.body {
        Some(Body::StatePull(_)) => (Body::State(state(app, Some(running))), false, false),
        Some(Body::AppsPull(_)) => (apps(app, Some(running)), false, false),
        Some(Body::AppStart(_)) => (failure(FailureCode::Busy, "an app is running; stop it first"), false, false),
        Some(Body::AppStop(_)) => (Body::Done(Done {}), false, true),
        Some(Body::TextPull(_)) => (Body::Text(Text { available: false, seq: 0, text: String::new() }), false, false),
        Some(Body::Mirror(m)) => {
            let changed = app.set_mirror(m.on, now);
            (Body::Done(Done {}), changed, false)
        }
        Some(Body::Wake(_)) => {
            app.wake(now);
            (Body::Done(Done {}), true, false)
        }
        _ => (failure(FailureCode::Unsupported, "not a home screen request"), false, false),
    }
}

/// What the app left behind in its process group gets SIGTERM, and SIGKILL a second later.
fn end_group(group: i32) {
    if !signal_group(group, libc::SIGTERM) {
        return;
    }
    let until = Instant::now() + Duration::from_secs(1);
    while Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
        if !signal_group(group, 0) {
            return;
        }
    }
    signal_group(group, libc::SIGKILL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn double_esc_requires_consecutive_presses() {
        let mut last = None;
        let now = Instant::now();
        let mut press = |key, repeat| double_esc(&pupin_gfx::input::Press { key, repeat, source: Source::Builtin }, &mut last, now);
        assert!(!press(Key::Esc, false));
        assert!(!press(Key::Down, false));
        assert!(!press(Key::Esc, false));
        assert!(!press(Key::Esc, true));
        assert!(press(Key::Esc, false));
    }

    #[test]
    fn leftovers_in_the_app_group_are_killed() {
        use std::os::unix::process::CommandExt;
        let mut leader = std::process::Command::new("sh").args(["-c", "trap '' TERM; sleep 30 & exit 0"]).process_group(0).spawn().unwrap();
        let group = leader.id() as i32;
        leader.wait().unwrap();
        assert!(signal_group(group, 0), "the sleep is still in the group");
        end_group(group);
        let t0 = Instant::now();
        while signal_group(group, 0) && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!signal_group(group, 0), "SIGKILL after it ignored SIGTERM");
    }

    #[test]
    fn the_timer_fires_once_and_disarms() {
        let t = Timer::new().unwrap();
        let now = Instant::now();
        t.arm(Some(now + Duration::from_millis(20)), now);
        let mut fds = [pfd(Some(t.0.as_raw_fd()))];
        poll(&mut fds);
        assert!(now.elapsed() >= Duration::from_millis(19));
        drain(t.0.as_raw_fd());
        t.arm(None, Instant::now());
        // SAFETY: a zero-timeout poll on our timerfd.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, 30) };
        assert_eq!(n, 0, "a disarmed timer stays quiet");
    }
}
