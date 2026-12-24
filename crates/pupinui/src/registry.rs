//! Installed apps, from freedesktop-style .desktop files.

use std::path::{Path, PathBuf};

pub const NATIVE_DIR: &str = "/usr/share/pupinui/apps";
pub const APPLAUNCH_DIR: &str = "/usr/share/APPLaunch/applications";
const APPLAUNCH_BASE: &str = "/usr/share/APPLaunch";
const FILE_MAX: u64 = 64 * 1024;
const NAME_MAX: usize = 64;
const COMMENT_MAX: usize = 128;

/// An app id: the .desktop file name without the extension, also a status file name and a
/// word in settings.txt's order line.
pub fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && !id.starts_with('.') && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Where .desktop files are read from, first one wins on a clashing id.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub dir: PathBuf,
    /// What a relative `Icon=` path, and the app's working directory, are relative to.
    pub base: PathBuf,
}

impl Source {
    pub fn native(dir: impl Into<PathBuf>) -> Source {
        let dir = dir.into();
        Source { base: dir.clone(), dir }
    }
}

/// `$PUPINUI_APP_DIRS` (colon-separated) or the system folders.
pub fn sources() -> Vec<Source> {
    if let Some(dirs) = std::env::var_os("PUPINUI_APP_DIRS") {
        return std::env::split_paths(&dirs).map(Source::native).collect();
    }
    vec![Source::native(NATIVE_DIR), Source { dir: APPLAUNCH_DIR.into(), base: APPLAUNCH_BASE.into() }]
}

#[derive(Clone, Debug, PartialEq)]
pub struct App {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub exec: Vec<String>,
    pub icon: Option<PathBuf>,
    pub status_id: String,
    pub cwd: PathBuf,
    /// `X-Pupin-Text=true`: the app answers screen text asks (pupin-gfx's `ScreenText`).
    pub text: bool,
}

/// Every app in `sources`, in install order (oldest .desktop file first).
pub fn scan(sources: &[Source]) -> Vec<App> {
    let mut apps: Vec<(std::time::SystemTime, App)> = Vec::new();
    for src in sources {
        let Ok(rd) = std::fs::read_dir(&src.dir) else { continue };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "desktop")).collect();
        files.sort();
        for path in files {
            let Some(id) = path.file_stem().and_then(|s| s.to_str()).filter(|s| valid_id(s)).map(str::to_string) else { continue };
            if apps.iter().any(|(_, a)| a.id == id) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            if !meta.is_file() || meta.len() > FILE_MAX {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let installed = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            if let Some(app) = parse(&id, &text, &src.base) {
                apps.push((installed, app));
            }
        }
    }
    apps.sort_by(|(ta, a), (tb, b)| ta.cmp(tb).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    apps.into_iter().map(|(_, a)| a).collect()
}

/// One .desktop file; None when it is not a launchable, visible application.
pub fn parse(id: &str, text: &str, base: &Path) -> Option<App> {
    let mut in_entry = false;
    let mut get = std::collections::HashMap::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            get.entry(k.trim().to_string()).or_insert_with(|| v.trim().to_string());
        }
    }
    let val = |k: &str| get.get(k).map(String::as_str).filter(|v| !v.is_empty());
    let yes = |k: &str| val(k).is_some_and(|v| v.eq_ignore_ascii_case("true"));
    if !in_entry && get.is_empty() {
        return None;
    }
    if val("Type").is_some_and(|t| t != "Application") || yes("Hidden") || yes("NoDisplay") || yes("Terminal") {
        return None;
    }
    let exec = split_exec(val("Exec")?);
    if exec.is_empty() {
        return None;
    }
    let icon = val("X-Pupin-Icon").or(val("Icon")).filter(|i| i.ends_with(".png")).map(|i| base.join(i));
    Some(App {
        id: id.to_string(),
        name: val("Name").unwrap_or(id).chars().take(NAME_MAX).collect(),
        comment: val("Comment").unwrap_or("").chars().take(COMMENT_MAX).collect(),
        exec,
        icon,
        status_id: val("X-Pupin-Status").filter(|s| valid_id(s)).unwrap_or(id).to_string(),
        cwd: base.to_path_buf(),
        text: val("X-Pupin-Text") == Some("true"),
    })
}

/// The command that starts `app` in its own process group, stdin from /dev/null, with the
/// status and toast folders in its environment.
pub fn command(app: &App, dirs: Option<&crate::status::Dirs>) -> std::process::Command {
    use std::os::unix::process::CommandExt;
    let cwd = if app.cwd.is_dir() { app.cwd.clone() } else { std::env::var_os("HOME").map(Into::into).unwrap_or_else(|| "/".into()) };
    let mut c = std::process::Command::new(&app.exec[0]);
    c.args(&app.exec[1..]).current_dir(cwd).stdin(std::process::Stdio::null()).env("PUPINUI_APP_ID", &app.status_id).process_group(0);
    if let Some(d) = dirs {
        c.env("PUPINUI_STATUS_DIR", &d.status).env("PUPINUI_TOAST_DIR", &d.toast);
    }
    reset_signals(&mut c);
    c
}

/// The child gets `fd` (one end of a screen text pair), named in `$PUPINUI_TEXT_FD` with our
/// pid, so only that child takes it.
pub fn hand_text_fd(c: &mut std::process::Command, fd: std::os::fd::RawFd) {
    c.env(pupin_gfx::screen_text::ENV, pupin_gfx::screen_text::env_value(fd));
    inherit_fd(c, fd);
}

pub fn inherit_fd(c: &mut std::process::Command, fd: std::os::fd::RawFd) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only fcntl, async-signal-safe, between fork and exec.
    unsafe {
        c.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 || libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

/// Signals pupinUI blocks or ignores go back to normal in the child: not every libc's spawn
/// does that.
pub fn reset_signals(c: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::pthread_sigmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            for sig in [libc::SIGPIPE, libc::SIGTERM, libc::SIGINT, libc::SIGHUP, libc::SIGCHLD] {
                libc::signal(sig, libc::SIG_DFL);
            }
            Ok(())
        });
    }
}

/// An `Exec=` value as arguments: double quotes group, backslash escapes inside them, and
/// field codes (%f, %U, ...) are dropped since nothing is ever opened with a file.
pub fn split_exec(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut chars = exec.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            '%' => match chars.next() {
                Some('%') => cur.push('%'),
                Some(_) => started |= !cur.is_empty(),
                None => cur.push('%'),
            },
            c if c.is_whitespace() && !quoted => {
                if started || !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
                started = false;
            }
            c => {
                cur.push(c);
                started = true;
            }
        }
    }
    if started || !cur.is_empty() {
        args.push(cur);
    }
    args.retain(|a| !a.is_empty());
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    const RFTOOL: &str = "[Desktop Entry]\nType=Application\nName=RFtool\nComment=RF multi-tool\nExec=/usr/share/APPLaunch/bin/rftool\nIcon=share/images/rftool.pixel.png\nTerminal=false\nSysplause=true\n";

    #[test]
    fn a_text_app_gets_its_end_of_the_pair() {
        use std::os::fd::AsRawFd;
        let (_asker, theirs) = pupin_gfx::screen_text::pair().unwrap();
        let mut c = std::process::Command::new("sh");
        c.args(["-c", &format!("test -S /proc/self/fd/${{PUPINUI_TEXT_FD%,*}} && test \"${{PUPINUI_TEXT_FD#*,}}\" = {}", std::process::id())]);
        hand_text_fd(&mut c, theirs.as_raw_fd());
        assert!(c.status().unwrap().success(), "the socket is open in the child");
        let mut plain = std::process::Command::new("sh");
        plain.args(["-c", &format!("test ! -e /proc/self/fd/{}", theirs.as_raw_fd())]);
        assert!(plain.status().unwrap().success(), "other children do not get it");
    }

    #[test]
    fn an_applaunch_entry_reads_with_its_icon_beside_the_launcher() {
        let app = parse("rftool", RFTOOL, Path::new("/usr/share/APPLaunch")).unwrap();
        assert_eq!(app.name, "RFtool");
        assert_eq!(app.exec, vec!["/usr/share/APPLaunch/bin/rftool"]);
        assert_eq!(app.icon.as_deref(), Some(Path::new("/usr/share/APPLaunch/share/images/rftool.pixel.png")));
        assert_eq!(app.status_id, "rftool");
        assert_eq!(app.cwd, Path::new("/usr/share/APPLaunch"));
    }

    #[test]
    fn pupin_keys_override_and_hidden_entries_are_skipped() {
        let text = "# x\n[Desktop Entry]\nName=Clock\nName[de]=Uhr\nExec=clock --big %U\nIcon=clock\nX-Pupin-Icon=/opt/clock/icon64.png\nX-Pupin-Status=time\n[Desktop Action x]\nName=Other\n";
        let app = parse("clock", text, Path::new("/usr/share/pupinui/apps")).unwrap();
        assert_eq!(app.name, "Clock");
        assert_eq!(app.exec, vec!["clock", "--big"]);
        assert_eq!(app.icon.as_deref(), Some(Path::new("/opt/clock/icon64.png")));
        assert_eq!(app.status_id, "time");
        assert!(!app.text);
        assert!(parse("x", "[Desktop Entry]\nName=X\nExec=x\nX-Pupin-Text=true\n", Path::new("/")).unwrap().text);
        for skip in ["NoDisplay=true", "Hidden=true", "Terminal=true", "Type=Link"] {
            assert!(parse("x", &format!("[Desktop Entry]\nName=X\nExec=x\n{skip}\n"), Path::new("/")).is_none(), "{skip}");
        }
        assert!(parse("x", "[Desktop Entry]\nName=X\n", Path::new("/")).is_none(), "no Exec");
        assert_eq!(parse("x", "[Desktop Entry]\nExec=x\nIcon=x\n", Path::new("/")).unwrap().icon, None, "icon names are not paths");
    }

    #[test]
    fn started_apps_get_a_clean_signal_mask() {
        std::thread::spawn(|| {
            // SAFETY: blocking and ignoring signals in this test thread / process for the spawn.
            unsafe {
                let mut set: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut set);
                libc::sigaddset(&mut set, libc::SIGTERM);
                libc::sigaddset(&mut set, libc::SIGCHLD);
                libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
            }
            let app = parse("t", "[Desktop Entry]\nExec=grep -E \"SigBlk|SigIgn\" /proc/self/status\n", Path::new("/")).unwrap();
            let out = command(&app, None).stdout(std::process::Stdio::piped()).output().unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            for line in text.lines() {
                let mask = u64::from_str_radix(line.split_whitespace().nth(1).unwrap(), 16).unwrap();
                let bad = (1u64 << (libc::SIGTERM - 1)) | (1 << (libc::SIGCHLD - 1)) | (1 << (libc::SIGPIPE - 1));
                assert_eq!(mask & bad, 0, "{line}");
            }
            assert_eq!(text.lines().count(), 2, "{text}");
        })
        .join()
        .unwrap();
    }

    #[test]
    fn odd_ids_and_huge_files_are_skipped() {
        assert!(valid_id("rf-heatmap_2.0") && !valid_id(".hidden") && !valid_id("a,b") && !valid_id("a b") && !valid_id("") && !valid_id(&"x".repeat(65)));
        let dir = std::env::temp_dir().join(format!("pupinui-odd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let entry = |name: &str| format!("[Desktop Entry]\nName={name}\nExec=true\nX-Pupin-Status=../x\n");
        std::fs::write(dir.join("ok.desktop"), entry(&"N".repeat(100))).unwrap();
        std::fs::write(dir.join("a,b.desktop"), entry("comma")).unwrap();
        std::fs::write(dir.join("big.desktop"), entry("big") + &"#".repeat(70 * 1024)).unwrap();
        let apps = scan(&[Source::native(&dir)]);
        assert_eq!(apps.len(), 1);
        assert_eq!((apps[0].id.as_str(), apps[0].name.chars().count(), apps[0].status_id.as_str()), ("ok", 64, "ok"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn exec_lines_split_like_the_spec() {
        assert_eq!(split_exec("/usr/bin/sudo -n -- /usr/bin/app"), vec!["/usr/bin/sudo", "-n", "--", "/usr/bin/app"]);
        assert_eq!(split_exec(r#"sh -c "echo \"hi there\"" %f"#), vec!["sh", "-c", "echo \"hi there\""]);
        assert_eq!(split_exec("app 100%% %u"), vec!["app", "100%"]);
        assert_eq!(split_exec(r#"app "" x"#), vec!["app", "x"]);
        assert!(split_exec("   ").is_empty());
    }

    #[test]
    fn the_first_folder_wins_and_apps_come_in_install_order() {
        let root = std::env::temp_dir().join(format!("pupinui-reg-{}", std::process::id()));
        let (a, b) = (root.join("a"), root.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::write(a.join("rftool.desktop"), "[Desktop Entry]\nName=RFtool native\nExec=x\n").unwrap();
        std::fs::write(b.join("rftool.desktop"), RFTOOL).unwrap();
        std::fs::write(b.join("alpha.desktop"), "[Desktop Entry]\nName=Alpha\nExec=y\n").unwrap();
        std::fs::write(b.join("vim.desktop.temple"), "[Desktop Entry]\nName=Vim\nExec=vim\n").unwrap();
        let at = |p: PathBuf, secs: u64| std::fs::File::options().write(true).open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs)).unwrap();
        at(a.join("rftool.desktop"), 1000);
        at(b.join("alpha.desktop"), 2000);
        let apps = scan(&[Source::native(&a), Source::native(&b)]);
        let names: Vec<&str> = apps.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["RFtool native", "Alpha"]);
        let _ = std::fs::remove_dir_all(root);
    }
}
