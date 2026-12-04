//! Settings → Updates through pupinOS's `updates` helper. The helper runs apt in its own unit,
//! so the page only starts work and reads its state.

use crate::adb::Helper;
use std::io;

pub const HELPER: &str = "/usr/lib/pupinos/updates";

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Installing,
    Checked,
    Installed,
    Failed,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub state: State,
    pub count: usize,
    pub reboot: bool,
    pub ui: bool,
    pub last: String,
}

impl Status {
    pub fn parse(text: &str) -> Status {
        let mut s = Status::default();
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            match k {
                "state" => {
                    s.state = match v {
                        "checking" => State::Checking,
                        "installing" => State::Installing,
                        "checked" => State::Checked,
                        "installed" => State::Installed,
                        "failed" => State::Failed,
                        _ => State::Idle,
                    }
                }
                "count" => s.count = v.trim().parse().unwrap_or(0),
                "reboot" => s.reboot = v == "yes",
                "ui" => s.ui = v == "yes",
                "last" => s.last = v.chars().filter(|c| !c.is_control()).collect(),
                _ => {}
            }
        }
        s
    }

    pub fn busy(&self) -> bool {
        matches!(self.state, State::Checking | State::Installing)
    }
}

pub trait Updates {
    /// Starts refreshing the package lists, or installing every update.
    fn start(&self, install: bool) -> io::Result<()>;
    fn status(&self) -> io::Result<Status>;
}

/// `$PUPINUI_UPDATES_HELPER` as it is, else the pupinOS helper through `sudo -n`.
pub fn find() -> Option<Helper> {
    Helper::find_at("PUPINUI_UPDATES_HELPER", HELPER)
}

impl Updates for Helper {
    fn start(&self, install: bool) -> io::Result<()> {
        self.run(&[if install { "install" } else { "check" }], None).map(drop)
    }
    fn status(&self) -> io::Result<Status> {
        self.run(&["status"], None).map(|t| Status::parse(&t))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_lines_parse() {
        let s = Status::parse("state=installing\ncount=3\nreboot=yes\nui=no\nlast=Unpacking pupinui (0.2.0-1) ...\n");
        assert_eq!(s.state, State::Installing);
        assert_eq!((s.count, s.reboot, s.ui), (3, true, false));
        assert_eq!(s.last, "Unpacking pupinui (0.2.0-1) ...");
        assert!(s.busy());
        let s = Status::parse("state=what\ncount=x\nlast=a\x1b[1mb\n");
        assert_eq!((s.state, s.count, s.last.as_str()), (State::Idle, 0, "a[1mb"));
    }
}
