//! The device main loop: sleeps in poll() on the keyboard, signals, one timer, inotify,
//! fuel gauge uevents and the debug bridge, and wakes only when one of them has news.

use crate::app::{self, App, Config, Light, Power, RealProbe};
use crate::registry;
use crate::settings::{self, Settings};
use crate::status::{self, Dirs, Watcher};
use pupin_ui::fb::Framebuffer;
use pupin_ui::input::Keyboard;
use pupin_ui::power::Backlight;
use pupin_ui::Canvas;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

const SIGNALS: [i32; 4] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD];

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

/// Kernel uevents; the fuel gauge sends one when its reading changes, screen on or off.
fn uevent_socket() -> io::Result<OwnedFd> {
    // SAFETY: a netlink socket bound to the kernel's uevent group.
    unsafe {
        let fd = check(libc::socket(libc::AF_NETLINK, libc::SOCK_DGRAM | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC, libc::NETLINK_KOBJECT_UEVENT))?;
        let mut addr: libc::sockaddr_nl = std::mem::zeroed();
        addr.nl_family = libc::AF_NETLINK as u16;
        addr.nl_groups = 1;
        if libc::bind(fd.as_raw_fd(), (&raw const addr).cast(), size_of::<libc::sockaddr_nl>() as u32) != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(fd)
    }
}

/// Whether any waiting uevent is about a power supply.
fn power_uevents(fd: &OwnedFd) -> bool {
    let mut any = false;
    let mut buf = [0u8; 4096];
    loop {
        // SAFETY: reading one datagram into our buffer.
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            return any;
        }
        any |= buf[..n as usize].split(|&b| b == 0).any(|f| f == b"SUBSYSTEM=power_supply");
    }
}

fn poll(fds: &mut [libc::pollfd]) {
    // SAFETY: valid pollfds for the call; -1 entries are ignored by the kernel.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, -1) };
}

fn pfd(fd: Option<RawFd>) -> libc::pollfd {
    libc::pollfd { fd: fd.unwrap_or(-1), events: libc::POLLIN, revents: 0 }
}

pub fn run() -> io::Result<()> {
    let sigfd = signal_fd()?;
    let mut fb = Framebuffer::open()?;
    if let Err(e) = fb.reset_panel() {
        eprintln!("pupinui: panel reset: {e}");
    }
    let mut kb = Keyboard::open()?;
    let mut backlight = Backlight::open();
    let cfg = settings::config_dir();
    let settings_path = cfg.join("settings.txt");
    let settings = Settings::load(&settings_path);
    let dirs = Dirs::under(&status::runtime_dir());
    if let Err(e) = dirs.create() {
        eprintln!("pupinui: {}: {e}", dirs.status.display());
    }
    let bridge_on = settings.bridge || std::env::var("PUPINUI_BRIDGE").is_ok_and(|v| v == "1");
    let now = Instant::now();
    let mut app = App::new(
        Config { settings, settings_path: Some(settings_path), sources: registry::sources(), dirs: Some(dirs.clone()), probe: Box::new(RealProbe) },
        now,
    );
    let timer = Timer::new()?;
    let uevents = uevent_socket().map_err(|e| eprintln!("pupinui: uevents: {e}")).ok();
    // SAFETY: an eventfd that lives as long as the process: bridge threads may still signal it.
    let wake_fd = unsafe { libc::eventfd(0, libc::EFD_NONBLOCK | libc::EFD_CLOEXEC) };
    let mut bridge = None;
    if bridge_on && wake_fd >= 0 {
        let wake = move || {
            let one = 1u64.to_ne_bytes();
            // SAFETY: an 8-byte write to the process-long eventfd.
            unsafe { libc::write(wake_fd, one.as_ptr().cast(), 8) };
        };
        match pupin_ui::bridge::token(&cfg).and_then(|t| pupin_ui::bridge::Server::start(("0.0.0.0", crate::BRIDGE_PORT), crate::BRIDGE_MAGIC, t, wake)) {
            Ok(s) => bridge = Some(s),
            Err(e) => eprintln!("pupinui: bridge: {e}"),
        }
    }
    let start_watch = |app: &App| Watcher::start(&dirs, &app.app_dirs()).map_err(|e| eprintln!("pupinui: inotify: {e}")).ok();
    let mut watcher = start_watch(&app);
    app.refresh_all(now);
    let mut canvas = Canvas::new();
    let mut lit = app.light;
    let mut quit = false;
    while !quit {
        let now = Instant::now();
        app.tick(now);
        if app.light != lit {
            if app.light == Light::Off {
                watcher = None;
            } else if lit == Light::Off {
                watcher = start_watch(&app);
                app.refresh_all(now);
            }
            lit = app.light;
        }
        if let Some(b) = backlight.as_mut() {
            b.set(app.backlight());
        }
        if app.light != Light::Off && app.needs_draw() {
            app.draw(&mut canvas);
            fb.present(&canvas)?;
        }
        if std::mem::take(&mut app.shot) {
            let r = app::save_screenshot(&canvas);
            app.shot_saved(r, now);
            continue;
        }
        if let Some(b) = &bridge {
            b.publish(&canvas, || app.text_dump(&canvas));
        }
        if let Some(i) = app.launch.take() {
            drop(watcher.take());
            let (outcome, stop) = launch(&app.apps[i], &dirs, &mut kb, &sigfd);
            if let Err(e) = kb.grab(true) {
                eprintln!("pupinui: keyboard grab: {e}");
            }
            if let Err(e) = fb.reset_panel() {
                eprintln!("pupinui: panel reset: {e}");
            }
            fb.invalidate();
            if let Some(b) = backlight.as_mut() {
                b.forget();
            }
            if let Some(b) = bridge.as_mut() {
                b.keys_discard();
            }
            watcher = start_watch(&app);
            app.app_finished(i, outcome, Instant::now());
            quit = stop;
            continue;
        }
        if let Some(p) = app.power.take() {
            if let Err(e) = power(p) {
                app.power_failed(&e, now);
            }
            continue;
        }
        timer.arm(earliest(app.next_deadline(now), kb.repeat_at()), now);
        let mut fds = [
            pfd(Some(kb.as_raw_fd())),
            pfd(Some(sigfd.as_raw_fd())),
            pfd(Some(timer.0.as_raw_fd())),
            pfd(watcher.as_ref().map(|w| w.as_raw_fd())),
            pfd(uevents.as_ref().map(|u| u.as_raw_fd())),
            pfd((wake_fd >= 0).then_some(wake_fd)),
        ];
        poll(&mut fds);
        let now = Instant::now();
        let ready = |i: usize| fds[i].revents != 0;
        if ready(1) {
            quit = signals(&sigfd).iter().any(|s| *s != libc::SIGCHLD);
        }
        if ready(2) {
            drain(timer.0.as_raw_fd());
        }
        if ready(0) || kb.repeat_at().is_some_and(|t| t <= now) {
            for k in kb.read(now) {
                app.key(k, now);
            }
        }
        if ready(3)
            && let Some(w) = &watcher
        {
            for c in w.changes() {
                app.on_change(c, now);
            }
        }
        if ready(4) && uevents.as_ref().is_some_and(power_uevents) {
            app.battery_check(now);
        }
        if ready(5) {
            drain(wake_fd);
            if let Some(b) = bridge.as_mut() {
                for k in b.keys() {
                    app.key(k, now);
                }
            }
        }
    }
    app.save_settings();
    drop(bridge);
    canvas.px.fill(0);
    let _ = fb.present(&canvas);
    if let Some(b) = &backlight {
        b.restore();
    }
    Ok(())
}

fn earliest(a: Option<Instant>, b: Option<Instant>) -> Option<Instant> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// Runs `app` with the keyboard released and waits for it; true when pupinUI was asked to stop
/// meanwhile (the app got SIGTERM first).
fn launch(app: &registry::App, dirs: &Dirs, kb: &mut Keyboard, sigfd: &OwnedFd) -> (io::Result<ExitStatus>, bool) {
    if let Err(e) = kb.grab(false) {
        eprintln!("pupinui: keyboard release: {e}");
    }
    let cwd = if app.cwd.is_dir() { app.cwd.clone() } else { std::env::var_os("HOME").map(Into::into).unwrap_or_else(|| "/".into()) };
    let spawned = Command::new(&app.exec[0])
        .args(&app.exec[1..])
        .current_dir(cwd)
        .env("PUPINUI_STATUS_DIR", &dirs.status)
        .env("PUPINUI_TOAST_DIR", &dirs.toast)
        .env("PUPINUI_APP_ID", &app.status_id)
        .process_group(0)
        .spawn();
    let mut child = match spawned {
        Ok(c) => c,
        Err(e) => {
            kb.discard();
            return (Err(e), false);
        }
    };
    let pid = child.id() as i32;
    let mut stop = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s),
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        let mut fds = [pfd(Some(sigfd.as_raw_fd()))];
        poll(&mut fds);
        if signals(sigfd).iter().any(|s| *s != libc::SIGCHLD) {
            stop = true;
            // SAFETY: signalling the app's own process group.
            unsafe { libc::kill(-pid, libc::SIGTERM) };
        }
    };
    kb.discard();
    (status, stop)
}

fn power(p: Power) -> io::Result<()> {
    let verb = if p == Power::Off { "poweroff" } else { "reboot" };
    let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
    if ok(Command::new("systemctl").arg(verb)) || ok(Command::new("sudo").args(["-n", "systemctl", verb])) {
        return Ok(());
    }
    Err(io::Error::other(format!("systemctl {verb} failed")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn started_apps_do_not_inherit_blocked_signals() {
        std::thread::spawn(|| {
            // SAFETY: blocking SIGUSR2 in this test thread only.
            unsafe {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGUSR2);
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            }
            let out = Command::new("sh").args(["-c", "grep SigBlk /proc/self/status"]).process_group(0).output().unwrap();
            let line = String::from_utf8_lossy(&out.stdout);
            let mask = u64::from_str_radix(line.split_whitespace().nth(1).unwrap(), 16).unwrap();
            assert_eq!(mask & (1 << (libc::SIGUSR2 - 1)), 0, "{line}");
        })
        .join()
        .unwrap();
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
