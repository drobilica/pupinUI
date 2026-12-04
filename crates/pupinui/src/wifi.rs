//! Wi-Fi through NetworkManager's `nmcli`.

use crate::cmd::Tool;
use crate::jobs::{Wake, Worker};
use std::io;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);
const CONNECT_WAIT: &str = "40";
const CONNECT_LIMIT: Duration = Duration::from_secs(50);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub ssid: String,
    pub signal: u8,
    pub secure: bool,
    pub active: bool,
    /// The saved connection's UUID.
    pub saved: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub radio: bool,
    pub device: String,
    pub ip: Option<String>,
    pub networks: Vec<Network>,
}

impl State {
    pub fn active(&self) -> Option<&Network> {
        self.networks.iter().find(|n| n.active)
    }
}

pub trait Backend: Send {
    fn read(&self, scan: bool) -> io::Result<State>;
    fn set_radio(&self, on: bool) -> io::Result<()>;
    fn connect(&self, net: &Network, password: Option<&str>) -> io::Result<()>;
    fn forget(&self, uuid: &str) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Read,
    Scan,
    Radio(bool),
    Connect(Network, Option<String>),
    Forget(Network),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Read,
    Radio(bool),
    Connected(String),
    Forgot(String),
}

#[derive(Debug)]
pub struct Reply {
    pub done: Done,
    pub result: Result<(), String>,
    pub state: Result<State, String>,
}

pub fn worker(b: Box<dyn Backend>, wake: Wake) -> Worker<Act, Reply> {
    Worker::start(wake, move |act: Act, post: &dyn Fn(Reply)| {
        let (done, result) = match &act {
            Act::Read | Act::Scan => (Done::Read, Ok(())),
            Act::Radio(on) => (Done::Radio(*on), b.set_radio(*on)),
            Act::Connect(n, pw) => (Done::Connected(n.ssid.clone()), b.connect(n, pw.as_deref())),
            Act::Forget(n) => (Done::Forgot(n.ssid.clone()), n.saved.as_deref().map_or(Ok(()), |u| b.forget(u))),
        };
        let state = b.read(matches!(act, Act::Scan | Act::Radio(true))).map_err(|e| e.to_string());
        post(Reply { done, result: result.map_err(|e| e.to_string()), state });
    })
}

/// One line of `nmcli -t` output: fields split at ':', with `\:` and `\\` unescaped.
pub fn terse(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut it = line.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => out.last_mut().unwrap().extend(it.next()),
            ':' => out.push(String::new()),
            c => out.last_mut().unwrap().push(c),
        }
    }
    out
}

/// `IN-USE,SSID,SIGNAL,SECURITY` lines; hidden networks are left out, and each name is
/// listed once, with its strongest signal.
pub fn parse_networks(list: &str, saved: &[(String, String)]) -> Vec<Network> {
    let mut v: Vec<Network> = Vec::new();
    for line in list.lines() {
        let f = terse(line);
        let [used, ssid, signal, security] = f.as_slice() else { continue };
        let ssid: String = ssid.chars().filter(|c| !c.is_control()).collect();
        if ssid.is_empty() {
            continue;
        }
        let n = Network {
            saved: saved.iter().find(|(name, _)| *name == ssid).map(|(_, u)| u.clone()),
            ssid,
            signal: signal.trim().parse().unwrap_or(0),
            secure: !matches!(security.trim(), "" | "--"),
            active: used.trim() == "*",
        };
        match v.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => {
                o.active |= n.active;
                o.signal = o.signal.max(n.signal);
                o.secure |= n.secure;
            }
            None => v.push(n),
        }
    }
    v.sort_by_key(|n| (!n.active, n.saved.is_none(), std::cmp::Reverse(n.signal)));
    v
}

/// Saved Wi-Fi connections from `NAME,UUID,TYPE` lines, as (name, uuid).
pub fn parse_saved(text: &str) -> Vec<(String, String)> {
    text.lines()
        .filter_map(|l| match terse(l).as_slice() {
            [name, uuid, kind] if kind == "802-11-wireless" => Some((name.clone(), uuid.clone())),
            _ => None,
        })
        .collect()
}

/// The first Wi-Fi device in `DEVICE,TYPE,STATE` lines, with its state.
pub fn parse_device(text: &str) -> Option<(String, String)> {
    text.lines().find_map(|l| match terse(l).as_slice() {
        [dev, kind, state] if kind == "wifi" => Some((dev.clone(), state.clone())),
        _ => None,
    })
}

/// `nmcli` from PATH, or `$PUPINUI_NMCLI` as it is.
pub fn find() -> Option<Nmcli> {
    Tool::find("PUPINUI_NMCLI", "nmcli").map(Nmcli)
}

pub struct Nmcli(pub Tool);

fn denied(e: &io::Error) -> bool {
    let s = e.to_string().to_ascii_lowercase();
    s.contains("not authorized") || s.contains("insufficient privileges") || s.contains("permission denied")
}

impl Nmcli {
    fn run(&self, args: &[&str], wait: Duration) -> io::Result<String> {
        self.0.run(args, wait)
    }

    /// Changes go through `sudo -n` when polkit refuses them.
    fn change(&self, args: &[&str], wait: Duration) -> io::Result<()> {
        match self.0.run(args, wait) {
            Err(e) if denied(&e) => self.0.sudo().run(args, wait).map(drop).map_err(|_| e),
            r => r.map(drop),
        }
    }

    fn device(&self) -> io::Result<(String, String)> {
        parse_device(&self.run(&["-t", "-f", "DEVICE,TYPE,STATE", "device"], WAIT)?).ok_or_else(|| io::Error::other(crate::text::NO_WIFI_DEVICE))
    }
}

impl Backend for Nmcli {
    fn read(&self, scan: bool) -> io::Result<State> {
        let radio = self.run(&["radio", "wifi"], WAIT)?.trim() == "enabled";
        let (device, dev_state) = self.device()?;
        let mut s = State { radio, device, ..State::default() };
        if !radio {
            return Ok(s);
        }
        let saved = parse_saved(&self.run(&["-t", "-f", "NAME,UUID,TYPE", "connection", "show"], WAIT)?);
        let list = |rescan| self.run(&["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY", "device", "wifi", "list", "ifname", &s.device, "--rescan", rescan], WAIT);
        let list = if scan { list("yes").or_else(|_| list("no"))? } else { list("auto")? };
        s.networks = parse_networks(&list, &saved);
        if dev_state == "connected" {
            let ip = self.run(&["-t", "-g", "IP4.ADDRESS", "device", "show", &s.device], WAIT).unwrap_or_default();
            s.ip = ip.split([' ', '|', '\n']).find(|a| !a.is_empty()).map(|a| a.split('/').next().unwrap_or(a).to_string());
        }
        Ok(s)
    }
    fn set_radio(&self, on: bool) -> io::Result<()> {
        self.change(&["radio", "wifi", if on { "on" } else { "off" }], WAIT)
    }
    fn connect(&self, net: &Network, password: Option<&str>) -> io::Result<()> {
        let (dev, _) = self.device()?;
        let mut args = vec!["-w", CONNECT_WAIT];
        match (&net.saved, password) {
            (Some(uuid), None) => args.extend(["connection", "up", "uuid", uuid.as_str(), "ifname", &dev]),
            _ => {
                args.extend(["device", "wifi", "connect", net.ssid.as_str(), "ifname", &dev]);
                args.extend(password.map(|p| ["password", p]).into_iter().flatten());
            }
        }
        self.change(&args, CONNECT_LIMIT)
    }
    fn forget(&self, uuid: &str) -> io::Result<()> {
        self.change(&["connection", "delete", "uuid", uuid], WAIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terse_fields_unescape() {
        assert_eq!(terse(r"*:Cafe\: Free:72:WPA2"), ["*", "Cafe: Free", "72", "WPA2"]);
        assert_eq!(terse(r"a\\b:"), ["a\\b", ""]);
    }

    #[test]
    fn networks_merge_sort_and_know_saved_ones() {
        let saved = parse_saved("home-ap:1111:802-11-wireless\nWired connection 1:2222:802-3-ethernet\nCafe\\: Free:3333:802-11-wireless\n");
        assert_eq!(saved, [("home-ap".to_string(), "1111".to_string()), ("Cafe: Free".to_string(), "3333".to_string())]);
        let list = " :Neighbour:80:WPA2\n:Cafe\\: Free:40:\n*:home-ap:65:WPA2 WPA3\n :home-ap:70:WPA2\n :::WPA2\n:Open:20:--\n";
        let n = parse_networks(list, &saved);
        let names: Vec<&str> = n.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["home-ap", "Cafe: Free", "Neighbour", "Open"]);
        assert!(n[0].active && n[0].signal == 70 && n[0].saved.as_deref() == Some("1111"));
        assert!(!n[1].secure && n[2].secure && !n[3].secure);
        assert_eq!(parse_device("eth0:ethernet:connected\nwlan0:wifi:disconnected\n"), Some(("wlan0".into(), "disconnected".into())));
        assert_eq!(parse_device("eth0:ethernet:connected\n"), None);
    }

    #[test]
    fn the_fake_nmcli_connects_and_forgets() {
        let dir = std::env::temp_dir().join(format!("pupinui-fake-nmcli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nm = Nmcli(Tool::fake("fake-nmcli", "PUPINUI_FAKE_NMCLI", &dir));
        let s = nm.read(false).unwrap();
        assert!(s.radio && s.active().is_some_and(|n| n.ssid == "home-ap") && s.ip.as_deref() == Some("192.168.1.23"));
        let cafe = s.networks.iter().find(|n| n.ssid == "Cafe: Free").unwrap().clone();
        nm.connect(&cafe, None).unwrap();
        let s = nm.read(true).unwrap();
        assert_eq!(s.active().map(|n| n.ssid.as_str()), Some("Cafe: Free"));
        let office = s.networks.iter().find(|n| n.ssid == "Office").unwrap().clone();
        assert!(nm.connect(&office, Some("wrongpass")).is_err());
        let saved = s.active().unwrap().saved.clone().unwrap();
        nm.forget(&saved).unwrap();
        let s = nm.read(false).unwrap();
        assert!(s.active().is_none() && s.ip.is_none());
        nm.set_radio(false).unwrap();
        assert!(!nm.read(false).unwrap().radio);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
