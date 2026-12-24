//! Status lines and toasts that apps publish as small files, watched with inotify.
//!
//! `<runtime>/status/<id>`: the first line is the app's tile line, kept until it changes.
//! `<runtime>/toast/<id>`: the first line is shown once in the status bar, then the file is
//! removed. `<runtime>` is `$XDG_RUNTIME_DIR/pupinui`; apps started by pupinUI also get
//! `PUPINUI_STATUS_DIR` and `PUPINUI_TOAST_DIR`.

use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};

pub const LINE_MAX: usize = 40;

/// `$PUPINUI_RUNTIME`, else `$XDG_RUNTIME_DIR/pupinui`, else `/tmp/pupinui-<uid>`.
pub fn runtime_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PUPINUI_RUNTIME") {
        return d.into();
    }
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("pupinui");
    }
    // SAFETY: getuid cannot fail.
    PathBuf::from(format!("/tmp/pupinui-{}", unsafe { libc::getuid() }))
}

#[derive(Clone, Debug)]
pub struct Dirs {
    pub status: PathBuf,
    pub toast: PathBuf,
}

impl Dirs {
    pub fn under(root: &Path) -> Dirs {
        Dirs { status: root.join("status"), toast: root.join("toast") }
    }

    /// Makes the folders, refusing any that is not a real folder of this user with mode 700:
    /// the fallback root lives in /tmp, where someone else could have put it first.
    pub fn create(&self) -> std::io::Result<()> {
        use std::os::unix::fs::DirBuilderExt;
        let make = |d: &Path| match std::fs::DirBuilder::new().recursive(true).mode(0o700).create(d) {
            Ok(()) => private_dir(d),
            Err(e) => Err(e),
        };
        if let Some(root) = self.status.parent() {
            make(root)?;
        }
        make(&self.status)?;
        make(&self.toast)
    }
}

fn private_dir(d: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    let m = std::fs::symlink_metadata(d)?;
    // SAFETY: getuid cannot fail.
    let me = unsafe { libc::getuid() };
    if !m.file_type().is_dir() || m.uid() != me || m.mode() & 0o077 != 0 {
        return Err(std::io::Error::other(format!("{} is not a mode 700 folder of this user", d.display())));
    }
    Ok(())
}

/// The first line of a status or toast file: printable, at most [`LINE_MAX`] characters.
pub fn read_line(path: &Path) -> Option<String> {
    read_status(path).0
}

pub type Notice = (String, String);

pub fn read_status(path: &Path) -> (Option<String>, Option<Notice>) {
    read_file(path).map_or((None, None), |text| parse_status(&text))
}

pub fn legacy_scan_detail() -> Option<String> {
    use prost::Message;
    use pupin_engine::api::subghz as radio;
    let mut client = pupin_engine::Client::connect(radio::NAME).ok()?;
    let get = radio::call(radio::Op::Get(radio::Get {}));
    let bytes = client.call(radio::NAME, get, false, std::time::Duration::from_millis(150)).ok()?;
    let state = radio::Reply::decode(bytes.as_slice()).ok()?.state?;
    (state.job() == radio::Job::Scanning).then(|| scan_count(&state.heard))
}

fn scan_count(heard: &[pupin_engine::api::subghz::Heard]) -> String {
    let unique: std::collections::HashSet<_> = heard.iter().filter(|h| h.proto != "RAW")
        .map(|h| if h.remote.is_empty() { (h.proto.as_str(), h.key.as_str()) } else { ("", h.remote.as_str()) })
        .collect();
    let n = unique.len();
    let noun = if n == 1 { "remote" } else { "remotes" };
    let prefix = if heard.len() >= pupin_engine::api::subghz::HEARD_MAX { "At least " } else { "" };
    format!("{prefix}{n} {noun} found")
}

fn read_file(path: &Path) -> Option<String> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC).open(path).ok()?;
    if !f.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    f.take(512).read_to_end(&mut buf).ok()?;
    Some(String::from_utf8_lossy(&buf).into_owned())
}

fn parse_status(text: &str) -> (Option<String>, Option<Notice>) {
    let clean = |line: &str| line.chars().filter(|c| !c.is_control()).take(LINE_MAX).collect::<String>().trim().to_string();
    let mut lines = text.lines();
    let tile = lines.next().map(clean).filter(|s| !s.is_empty());
    let notice = lines.next().and_then(|s| s.strip_prefix("lock:")).map(clean)
        .filter(|s| !s.is_empty()).map(|title| (title, clean(lines.next().unwrap_or(""))));
    (tile, notice)
}

/// A file name an app may publish under: no path tricks, no temporary files.
pub fn valid_id(name: &str) -> bool {
    crate::registry::valid_id(name) && !name.ends_with(".tmp")
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Status(String),
    Toast(String),
    Apps,
}

/// inotify on the status, toast and app folders. Dropped while the screen is off or an app
/// runs, so nothing wakes pupinUI then; [`Watcher::start`] again and re-read everything.
pub struct Watcher {
    fd: OwnedFd,
    watches: Vec<(i32, Kind)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Status,
    Toast,
    Apps,
}

impl Watcher {
    pub fn start(dirs: Option<&Dirs>, app_dirs: &[PathBuf]) -> std::io::Result<Watcher> {
        // SAFETY: inotify_init1 returns a new descriptor or -1.
        let raw = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `raw` is a fresh descriptor owned from here on.
        let mut w = Watcher { fd: unsafe { OwnedFd::from_raw_fd(raw) }, watches: Vec::new() };
        let written = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO;
        if let Some(dirs) = dirs {
            w.add(&dirs.status, written | libc::IN_DELETE | libc::IN_MOVED_FROM, Kind::Status);
            w.add(&dirs.toast, written, Kind::Toast);
        }
        for d in app_dirs {
            w.add(d, written | libc::IN_DELETE | libc::IN_MOVED_FROM | libc::IN_CREATE, Kind::Apps);
        }
        Ok(w)
    }

    fn add(&mut self, dir: &Path, mask: u32, kind: Kind) {
        let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) else { return };
        // SAFETY: a valid descriptor and a NUL-terminated path.
        let wd = unsafe { libc::inotify_add_watch(self.fd.as_raw_fd(), c.as_ptr(), mask) };
        if wd >= 0 {
            self.watches.push((wd, kind));
        }
    }

    /// What changed since the last call; app folder changes come out once.
    pub fn changes(&self) -> Vec<Change> {
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            // SAFETY: reading into our own buffer from our own descriptor.
            let n = unsafe { libc::read(self.fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            for (wd, name) in parse_events(&buf[..n as usize]) {
                let Some(&(_, kind)) = self.watches.iter().find(|(w, _)| *w == wd) else { continue };
                let change = match kind {
                    Kind::Apps => Change::Apps,
                    _ if !valid_id(&name) => continue,
                    Kind::Status => Change::Status(name),
                    Kind::Toast => Change::Toast(name),
                };
                if !out.contains(&change) {
                    out.push(change);
                }
            }
        }
        out
    }
}

impl AsRawFd for Watcher {
    fn as_raw_fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }
}

/// (watch, file name) of each `struct inotify_event` in `buf`.
pub(crate) fn parse_events(buf: &[u8]) -> Vec<(i32, String)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= buf.len() {
        let wd = i32::from_ne_bytes(buf[i..i + 4].try_into().unwrap_or_default());
        let len = u32::from_ne_bytes(buf[i + 12..i + 16].try_into().unwrap_or_default()) as usize;
        let name = buf.get(i + 16..i + 16 + len).unwrap_or_default();
        let name = String::from_utf8_lossy(name.split(|&b| b == 0).next().unwrap_or_default()).into_owned();
        out.push((wd, name));
        i += 16 + len;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pupinui-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn scan_count_groups_buttons_and_ignores_raw() {
        use pupin_engine::api::subghz::Heard;
        let button = |key: &str| Heard { proto: "Princeton".into(), remote: "one".into(), key: key.into(), ..Default::default() };
        let raw = Heard { proto: "RAW".into(), ..Default::default() };
        assert_eq!(scan_count(&[button("a"), button("b"), raw]), "1 remote found");
    }

    #[test]
    fn status_lines_are_one_short_printable_line() {
        let d = tmp("lines");
        std::fs::create_dir_all(&d).unwrap();
        let p = d.join("app");
        std::fs::write(&p, "  3 new \u{7}signals\nsecond line\n").unwrap();
        assert_eq!(read_line(&p).as_deref(), Some("3 new signals"));
        std::fs::write(&p, "x".repeat(200)).unwrap();
        assert_eq!(read_line(&p).map(|l| l.chars().count()), Some(LINE_MAX));
        std::fs::write(&p, "\n\n").unwrap();
        assert_eq!(read_line(&p), None);
        assert_eq!(read_line(&d.join("missing")), None);
        std::os::unix::fs::symlink(&p, d.join("link")).unwrap();
        assert_eq!(read_line(&d.join("link")), None, "symlinks are not followed");
        std::fs::create_dir(d.join("sub")).unwrap();
        assert_eq!(read_line(&d.join("sub")), None);
        assert!(valid_id("rftool") && !valid_id(".rftool.tmp") && !valid_id("x.tmp") && !valid_id(""));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_runtime_folder_must_be_private() {
        use std::os::unix::fs::PermissionsExt;
        let root = tmp("private");
        Dirs::under(&root).create().unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Dirs::under(&root).create().is_err());
        let _ = std::fs::remove_dir_all(&root);
        let target = tmp("private-target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(&target, &root).unwrap();
        assert!(Dirs::under(&root).create().is_err(), "a symlinked root is refused");
        let _ = std::fs::remove_file(&root);
        let _ = std::fs::remove_dir_all(target);
    }

    #[test]
    fn written_and_renamed_files_are_noticed() {
        let root = tmp("watch");
        let dirs = Dirs::under(&root);
        dirs.create().unwrap();
        let apps = root.join("apps");
        std::fs::create_dir_all(&apps).unwrap();
        let w = Watcher::start(Some(&dirs), std::slice::from_ref(&apps)).unwrap();
        assert!(w.changes().is_empty());
        std::fs::write(dirs.status.join(".app.tmp"), "ready").unwrap();
        std::fs::rename(dirs.status.join(".app.tmp"), dirs.status.join("app")).unwrap();
        std::fs::write(dirs.toast.join("app"), "hello").unwrap();
        std::fs::write(apps.join("new.desktop"), "x").unwrap();
        std::fs::write(apps.join("other.desktop"), "x").unwrap();
        let got = w.changes();
        assert_eq!(got, vec![Change::Status("app".into()), Change::Toast("app".into()), Change::Apps]);
        let _ = std::fs::remove_dir_all(root);
    }
}
