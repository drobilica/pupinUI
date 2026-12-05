//! The device main loop: sleeps in poll() on the keyboard, signals, one timer, inotify,
//! fuel gauge uevents, adbd's framework socket, the debug bridge and the Terminal's shell,
//! and wakes only when one of them has news.

use crate::adb;
use crate::app::{self, App, Config, Light, Power, RealProbe};
use crate::control::Control;
use crate::registry;
use crate::settings::{self, Settings};
use crate::status::{self, Dirs, Watcher};
use pupin_ui::fb::Framebuffer;
use megalink_proto::{Body, Done, Envelope, Failure, FailureCode, State, Text};
use pupin_ui::input::{Keyboard, Source};
use pupin_ui::power::Backlight;
use pupin_ui::{Canvas, Key};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const SIGNALS: [i32; 4] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD];
/// An app asked to stop gets this long before SIGKILL.
const KILL_AFTER: Duration = Duration::from_secs(3);
/// While an app runs, the fuel gauge is read at least this often besides its uevents.
const BATTERY_POLL: Duration = Duration::from_secs(60);
const POWER_WAIT: Duration = Duration::from_secs(10);
/// `kernel-trial reboot` first copies a kernel and its overlays to the boot partition.
const TRIAL_WAIT: Duration = Duration::from_secs(90);
const KEYBOARD_WAIT: Duration = Duration::from_secs(5);
const KERNEL_TRIAL: &str = "/usr/lib/pupinos/kernel-trial";
const SCREEN_WAIT: Duration = Duration::from_secs(15);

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

/// Kernel uevents (the fuel gauge sends one when its reading changes) and udev's, which come
/// once a new input node has its group.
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

/// Whether any waiting uevent is about a power supply, and whether any is about an input
/// device. Every uevent wakes the loop (a socket filter cannot find SUBSYSTEM= at its varying
/// offset), but the others are dropped here without a redraw.
fn uevents_about(fd: &OwnedFd) -> (bool, bool) {
    let (mut any, mut input) = (false, false);
    let mut buf = [0u8; 4096];
    loop {
        // SAFETY: reading one datagram into our buffer.
        let n = unsafe { libc::recv(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
        if n <= 0 {
            return (any, input);
        }
        any |= buf[..n as usize].split(|&b| b == 0).any(|f| f == b"SUBSYSTEM=power_supply");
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
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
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
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

pub fn run() -> io::Result<()> {
    let ready = status::runtime_dir().join("ready");
    let _ = std::fs::remove_file(&ready);
    let mut marked_ready = false;
    let sigfd = signal_fd()?;
    let mut fb = open_framebuffer()?;
    if let Err(e) = fb.reset_panel() {
        eprintln!("pupinui: panel reset: {e}");
    }
    let mut kb = open_keyboard()?;
    let mut backlight = Backlight::open();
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
    let bridge_on = settings.bridge || std::env::var("PUPINUI_BRIDGE").is_ok_and(|v| v == "1");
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
    let mut app = App::new(
        Config {
            settings,
            settings_path: Some(settings_path),
            sources: registry::sources(),
            dirs: dirs.clone(),
            probe: Box::new(RealProbe),
            adb: adb::Helper::find().map(|h| Box::new(h) as Box<dyn adb::Adb>),
            megalink: crate::megalink::find().map(|h| Box::new(h) as Box<dyn crate::megalink::Megalink>),
            updates: crate::updates::find().map(|h| Box::new(h) as Box<dyn crate::updates::Updates>),
            sound: crate::sound::find().map(|t| Box::new(t) as Box<dyn crate::sound::Sound>),
            wifi: crate::wifi::find().map(|t| Box::new(t) as Box<dyn crate::wifi::Backend>),
            bluetooth: crate::bluetooth::find().map(|t| Box::new(t) as Box<dyn crate::bluetooth::Backend>),
            leds: Some("/sys/class/leds".into()),
            selftest: Some(Box::new(crate::selftest::find())),
            selftest_file: crate::selftest::results_path(),
            key_positions: true,
            wake: wake.clone(),
        },
        now,
    );
    let timer = Timer::new()?;
    let uevents = uevent_socket().map_err(|e| eprintln!("pupinui: uevents: {e}")).ok();
    let mut bridge = None;
    if bridge_on && wake_fd >= 0 {
        match pupin_ui::bridge::token(&cfg).and_then(|t| pupin_ui::bridge::Server::start(("127.0.0.1", crate::BRIDGE_PORT), crate::BRIDGE_MAGIC, t, move || wake())) {
            Ok(s) => bridge = Some(s),
            Err(e) => eprintln!("pupinui: bridge: {e}"),
        }
    }
    let start_watch = |app: &App| Watcher::start(dirs.as_ref(), &app.app_dirs()).map_err(|e| eprintln!("pupinui: inotify: {e}")).ok();
    let mut watcher = start_watch(&app);
    app.refresh_all(now);
    let mut canvas = Canvas::new();
    let mut lit = app.light;
    let mut power_job: Option<PowerJob> = None;
    let mut link = adb::Link::new(adb::Link::socket_path());
    let mut control = Control::bind().map_err(|e| eprintln!("pupinui: control socket: {e}")).ok();
    let mut text_seq = 0u64;
    let mut local_esc: Option<Instant> = None;
    let mut last_state: Option<State> = None;
    let result = loop {
        let now = Instant::now();
        app.tick(now);
        if app.restart {
            break Ok(());
        }
        link.want(app.adb_on(), now);
        for r in app.adb_replies.drain(..) {
            link.send(r);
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
        if let Some(b) = backlight.as_mut() {
            b.set(app.backlight());
        }
        if app.light != Light::Off && app.needs_draw() {
            app.draw(&mut canvas);
            if let Err(e) = fb.present(&canvas) {
                break Err(e);
            }
            text_seq += 1;
            if !marked_ready {
                marked_ready = std::fs::write(&ready, b"").is_ok();
            }
        }
        if std::mem::take(&mut app.shot) {
            let r = app::save_screenshot(&canvas);
            app.shot_saved(r, now);
            continue;
        }
        if let Some(b) = &bridge {
            b.publish(&canvas, || app.text_dump(&canvas));
        }
        if let Some(id) = app.launch.take() {
            let Some(entry) = app.apps.iter().find(|a| a.id == id).cloned() else { continue };
            drop(watcher.take());
            app.app_started();
            if let Some(c) = control.as_mut() {
                c.broadcast(&state_event(&app, Some(&entry.id)));
            }
            let (outcome, stop) = launch(&entry, &mut app, dirs.as_ref(), &mut kb, &sigfd, uevents.as_ref(), &timer, &mut control, &mut backlight);
            kb.rescan();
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
            match PowerJob::start(p, false, now).or_else(|_| PowerJob::start(p, true, now)) {
                Ok(j) => power_job = Some(j),
                Err(e) => {
                    app.power_failed(&e, now);
                    continue;
                }
            }
        }
        if let Some(job) = power_job.take() {
            match job.progress(now) {
                Ok(j) => power_job = j,
                Err(e) => {
                    app.power_failed(&e, now);
                    continue;
                }
            }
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
        let next = [app.next_deadline(now), kb.repeat_at(), power_job.as_ref().map(|j| j.deadline), link.retry_at()].into_iter().flatten().min();
        timer.arm(next, now);
        let mut fds = vec![
            pfd(Some(kb.as_raw_fd())),
            pfd(Some(sigfd.as_raw_fd())),
            pfd(Some(timer.0.as_raw_fd())),
            pfd(watcher.as_ref().map(|w| w.as_raw_fd())),
            pfd(uevents.as_ref().map(|u| u.as_raw_fd())),
            pfd((wake_fd >= 0).then_some(wake_fd)),
            pfd(link.fds()[0]),
            pfd(link.fds()[1]),
            pfd(app.term_fd()),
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
                let (body, changed) = home_request(&env, &mut app, &canvas, text_seq, now);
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
                    if local_double_esc(&p, &mut local_esc, now)
                        && app.set_mirror(false, now)
                        && let Some(c) = control.as_mut()
                    {
                        c.broadcast(&state_event(&app, None));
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
        if ready(4)
            && let Some(u) = uevents.as_ref()
        {
            let (power, input) = uevents_about(u);
            if power {
                app.battery_check(now);
            }
            if input {
                kb.rescan();
            }
        }
        if ready(6) || ready(7) || link.retry_at().is_some_and(|t| t <= now) {
            for ev in link.poll(now) {
                app.adb_event(ev, now);
            }
        }
        if ready(5) {
            drain(wake_fd);
            if let Some(b) = bridge.as_mut() {
                for k in b.keys() {
                    app.key(k, now);
                }
            }
        }
    };
    app.save_settings();
    drop(bridge);
    canvas.px.fill(0);
    let _ = fb.present(&canvas);
    if let Some(b) = &backlight {
        b.restore();
    }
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

/// Runs `entry` with the keyboard released and waits for it, still watching the battery. The
/// app gets SIGTERM, then SIGKILL [`KILL_AFTER`] later, when pupinUI is asked to stop or the
/// battery is empty. True when pupinUI should stop.
#[allow(clippy::too_many_arguments)]
fn launch(entry: &registry::App, app: &mut App, dirs: Option<&Dirs>, kb: &mut Keyboard, sigfd: &OwnedFd, uevents: Option<&OwnedFd>, timer: &Timer, control: &mut Option<Control>, backlight: &mut Option<Backlight>) -> (io::Result<ExitStatus>, bool) {
    if let Err(e) = kb.grab(false) {
        eprintln!("pupinui: keyboard release: {e}");
    }
    let mut child = match registry::command(entry, dirs).spawn() {
        Ok(c) => c,
        Err(e) => {
            kb.discard();
            return (Err(e), false);
        }
    };
    let group = child.id() as i32;
    let (mut quit, mut stopping) = (false, false);
    let mut kill_at = None;
    let mut read_at = Instant::now() + BATTERY_POLL;
    let mut last_esc: Option<Instant> = None;
    let mut local_esc: Option<Instant> = None;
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
        timer.arm(earliest(kill_at, earliest(Some(read_at), app.battery_deadline())), now);
        let mut fds = vec![pfd(Some(sigfd.as_raw_fd())), pfd(Some(timer.0.as_raw_fd())), pfd(uevents.map(|u| u.as_raw_fd())), pfd(Some(kb.as_raw_fd()))];
        fds.extend(control.iter().flat_map(|c| c.fds()).map(|f| pfd(Some(f))));
        poll(&mut fds);
        let now = Instant::now();
        let mut stop = false;
        if fds[4..].iter().any(|f| f.revents != 0)
            && let Some(c) = control.as_mut()
        {
            for (i, env) in c.requests() {
                let (body, changed, quit_app) = app_request(&env, app, &entry.id, now);
                c.reply(i, &Envelope::new(env.id, body));
                stop |= quit_app;
                if changed {
                    if let Some(b) = backlight.as_mut() {
                        b.set(app.backlight());
                    }
                    c.broadcast(&state_event(app, Some(&entry.id)));
                }
            }
            if app.mirror
                && !c.has_clients()
                && app.set_mirror(false, now)
                && let Some(b) = backlight.as_mut()
            {
                b.set(app.backlight());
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
                    if local_double_esc(&p, &mut local_esc, now) && app.set_mirror(false, now) {
                        if let Some(b) = backlight.as_mut() {
                            b.set(app.backlight());
                        }
                        if let Some(c) = control.as_mut() {
                            c.broadcast(&state_event(app, Some(&entry.id)));
                        }
                    }
                    continue;
                }
                if p.repeat || p.key != Key::Esc {
                    continue;
                }
                if last_esc.is_some_and(|t| now.duration_since(t) <= crate::app::DOUBLE_ESC) {
                    stop = true;
                }
                last_esc = Some(now);
            }
        }
        let power = fds[2].revents != 0 && uevents.is_some_and(|u| uevents_about(u).0);
        if power || now >= read_at || app.battery_deadline().is_some_and(|t| now >= t) {
            read_at = now + BATTERY_POLL;
            app.battery_check(now);
            stop |= app.counting();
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

fn local_double_esc(p: &pupin_ui::input::Press, last: &mut Option<Instant>, now: Instant) -> bool {
    if p.repeat || p.key != Key::Esc {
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
        Some(Body::Wake(_)) => (Body::Done(Done {}), false, false),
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

/// `systemctl poweroff|reboot`, then the same through `sudo -n`, each given [`POWER_WAIT`].
struct PowerJob {
    power: Power,
    sudo: bool,
    child: Child,
    deadline: Instant,
}

impl PowerJob {
    /// A reboot on pupinOS goes through `kernel-trial`, which boots a newly installed kernel
    /// once with tryboot, or reboots plainly.
    fn start(power: Power, sudo: bool, now: Instant) -> io::Result<PowerJob> {
        let verb = if power == Power::Off { "poweroff" } else { "reboot" };
        let trial = power == Power::Reboot && std::path::Path::new(KERNEL_TRIAL).exists();
        let sudo = sudo || trial;
        let mut c = if sudo { Command::new("sudo") } else { Command::new("systemctl") };
        if trial {
            c.args(["-n", KERNEL_TRIAL, "reboot"]);
        } else {
            if sudo {
                c.args(["-n", "systemctl"]);
            }
            c.args(["--no-ask-password", "--no-block", verb]);
        }
        c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        registry::reset_signals(&mut c);
        Ok(PowerJob { power, sudo, child: c.spawn()?, deadline: now + if trial { TRIAL_WAIT } else { POWER_WAIT } })
    }

    /// Ok(None) once the request went through, Ok(Some) while waiting, Err when it failed.
    fn progress(mut self, now: Instant) -> io::Result<Option<PowerJob>> {
        let failure = match self.child.try_wait() {
            Ok(Some(s)) if s.success() => return Ok(None),
            Ok(Some(s)) => format!("systemctl {s}"),
            Ok(None) if now < self.deadline => return Ok(Some(self)),
            Ok(None) => {
                let _ = self.child.kill();
                let _ = self.child.wait();
                "systemctl did not answer".to_string()
            }
            Err(e) => e.to_string(),
        };
        if self.sudo {
            return Err(io::Error::other(failure));
        }
        PowerJob::start(self.power, true, now).map(Some).map_err(|_| io::Error::other(failure))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(cmd: &str, deadline: Instant) -> PowerJob {
        let child = Command::new("sh").args(["-c", cmd]).stdout(Stdio::null()).spawn().unwrap();
        PowerJob { power: Power::Off, sudo: true, child, deadline }
    }

    #[test]
    fn power_commands_succeed_fail_or_time_out() {
        let far = Instant::now() + Duration::from_secs(60);
        let mut ok = job("exit 0", far);
        ok.child.wait().unwrap();
        assert!(matches!(ok.progress(Instant::now()), Ok(None)));
        let mut bad = job("exit 1", far);
        bad.child.wait().unwrap();
        assert!(bad.progress(Instant::now()).is_err());
        let slow = job("sleep 30", far);
        let slow = slow.progress(Instant::now()).unwrap().expect("still waiting");
        let pid = slow.child.id() as i32;
        let e = slow.progress(far).err().unwrap();
        assert!(e.to_string().contains("did not answer"));
        // SAFETY: probing a pid we started and reaped.
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "a stuck command is killed");
    }

    #[test]
    fn leftovers_in_the_app_group_are_killed() {
        use std::os::unix::process::CommandExt;
        let mut leader = Command::new("sh").args(["-c", "trap '' TERM; sleep 30 & exit 0"]).process_group(0).spawn().unwrap();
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
