//! Wi-Fi through NetworkManager's `nmcli`.

use crate::cmd::Tool;
use crate::jobs::{Wake, Worker};
use std::io;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(15);
const CONNECT_WAIT: &str = "40";
const CONNECT_LIMIT: Duration = Duration::from_secs(50);
/// After turning Wi-Fi on, the device takes a few seconds before it lists networks.
const RADIO_TRIES: usize = 5;
const RADIO_STEP: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    pub ssid: String,
    pub signal: u8,
    pub secure: bool,
    pub wep: bool,
    /// 802.1X: needs more than a password.
    pub enterprise: bool,
    pub active: bool,
    /// The saved connection's UUID.
    pub saved: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub radio: bool,
    /// The device is up, past "unavailable".
    pub ready: bool,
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
    /// Every saved Wi-Fi connection's uuid, in range or not.
    fn saved(&self) -> io::Result<Vec<String>>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Read,
    Scan,
    Radio(bool),
    Connect(Network, Option<String>),
    Forget(Network),
    ForgetAll,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Read,
    Radio(bool),
    Connected(String),
    Forgot(String),
    ForgotAll,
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
            Act::ForgetAll => (Done::ForgotAll, b.saved().and_then(|all| all.iter().try_for_each(|u| b.forget(u)))),
        };
        let mut state = b.read(matches!(act, Act::Scan | Act::Radio(true)));
        if act == Act::Radio(true) && result.is_ok() {
            for _ in 0..RADIO_TRIES {
                if state.as_ref().is_ok_and(|s| s.ready && !s.networks.is_empty()) {
                    break;
                }
                std::thread::sleep(RADIO_STEP);
                state = b.read(true);
            }
        }
        let state = state.map_err(|e| e.to_string());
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

/// `IN-USE,SSID,SIGNAL,SECURITY` lines, given saved connections as (SSID, UUID); hidden
/// networks are left out, and each name is listed once, with its strongest signal.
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
            saved: saved.iter().find(|(s, _)| *s == ssid).map(|(_, u)| u.clone()),
            ssid,
            signal: signal.trim().parse().unwrap_or(0),
            secure: !matches!(security.trim(), "" | "--"),
            wep: security.contains("WEP"),
            enterprise: security.contains("802.1X"),
            active: used.trim() == "*",
        };
        match v.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) => {
                o.active |= n.active;
                o.signal = o.signal.max(n.signal);
                o.secure |= n.secure;
                o.wep |= n.wep;
                o.enterprise |= n.enterprise;
            }
            None => v.push(n),
        }
    }
    v.sort_by_key(|n| (!n.active, n.saved.is_none(), std::cmp::Reverse(n.signal)));
    v
}

/// WPA takes 8 to 63 characters or 64 hex digits; WEP 5 or 13 characters, or 10 or 26 hex digits.
pub fn password_ok(pw: &str, wep: bool) -> bool {
    let n = pw.chars().count();
    let hex = pw.chars().all(|c| c.is_ascii_hexdigit());
    if wep { matches!(n, 5 | 13) || (hex && matches!(n, 10 | 26)) } else { (8..=63).contains(&n) || (hex && n == 64) }
}

/// The UUIDs of saved Wi-Fi connections, from `NAME,UUID,TYPE` lines.
pub fn parse_saved(text: &str) -> Vec<String> {
    text.lines()
        .filter_map(|l| match terse(l).as_slice() {
            [_, uuid, kind] if kind == "802-11-wireless" => Some(uuid.clone()),
            _ => None,
        })
        .collect()
}

/// A single value from `nmcli -t -g`, escaped or not.
pub fn value(text: &str) -> String {
    text.lines().next().map(|l| terse(l).join(":")).unwrap_or_default()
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

impl Nmcli {
    fn run(&self, args: &[&str], wait: Duration) -> io::Result<String> {
        self.0.run(args, wait)
    }

    fn change(&self, args: &[&str], wait: Duration) -> io::Result<()> {
        self.0.run(args, wait).map(drop)
    }

    fn device(&self) -> io::Result<(String, String)> {
        parse_device(&self.run(&["-t", "-f", "DEVICE,TYPE,STATE", "device"], WAIT)?).ok_or_else(|| io::Error::other(crate::text::NO_WIFI_DEVICE))
    }
}

impl Backend for Nmcli {
    fn saved(&self) -> io::Result<Vec<String>> {
        Ok(parse_saved(&self.run(&["-t", "-f", "NAME,UUID,TYPE", "connection", "show"], WAIT)?))
    }

    fn read(&self, scan: bool) -> io::Result<State> {
        let radio = self.run(&["radio", "wifi"], WAIT)?.trim() == "enabled";
        let (device, dev_state) = self.device()?;
        let mut s = State { radio, ready: dev_state != "unavailable", device, ..State::default() };
        if !radio {
            return Ok(s);
        }
        let saved: Vec<(String, String)> = parse_saved(&self.run(&["-t", "-f", "NAME,UUID,TYPE", "connection", "show"], WAIT)?)
            .into_iter()
            .filter_map(|u| Some((value(&self.run(&["-t", "-g", "802-11-wireless.ssid", "connection", "show", "uuid", &u], WAIT).ok()?), u)))
            .collect();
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
        match (&net.saved, password) {
            (Some(uuid), None) => self.change(&["-w", CONNECT_WAIT, "connection", "up", "uuid", uuid, "ifname", &dev], CONNECT_LIMIT),
            (_, None) => self.change(&["-w", CONNECT_WAIT, "device", "wifi", "connect", &net.ssid, "ifname", &dev], CONNECT_LIMIT),
            (_, Some(pw)) => self.0.feed(&["--ask", "-w", CONNECT_WAIT, "device", "wifi", "connect", &net.ssid, "ifname", &dev], CONNECT_LIMIT, format!("{pw}\n").as_bytes()).map(drop),
        }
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
        assert_eq!(parse_saved("preconfigured:1111:802-11-wireless\nWired connection 1:2222:802-3-ethernet\nCafe\\: x:3333:802-11-wireless\n"), ["1111", "3333"]);
        assert_eq!(value("Cafe\\: Free\n"), "Cafe: Free");
        assert_eq!(value("a:b\n"), "a:b");
        let saved = [("home-ap".to_string(), "1111".to_string()), ("Cafe: Free".to_string(), "3333".to_string())];
        let list = " :Neighbour:80:WPA2\n:Cafe\\: Free:40:\n*:home-ap:65:WPA2 WPA3\n :home-ap:70:WPA2\n :::WPA2\n:Open:20:--\n";
        let n = parse_networks(list, &saved);
        let names: Vec<&str> = n.iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(names, ["home-ap", "Cafe: Free", "Neighbour", "Open"]);
        assert!(n[0].active && n[0].signal == 70 && n[0].saved.as_deref() == Some("1111"));
        assert!(!n[1].secure && n[2].secure && !n[3].secure);
        let n = parse_networks(":Corp:60:WPA2 802.1X\n:Old:50:WEP\n", &[]);
        assert!(n[0].enterprise && !n[0].wep && n[1].wep && !n[1].enterprise);
        assert!(password_ok("12345678", false) && !password_ok("1234567", false) && !password_ok(&"x".repeat(64), false));
        assert!(password_ok(&"ab".repeat(32), false) && !password_ok(&"ab".repeat(33), false));
        assert!(password_ok("abcde", true) && password_ok("0123456789", true) && !password_ok("abcdef", true));
        assert_eq!(parse_device("eth0:ethernet:connected\nwlan0:wifi:disconnected\n"), Some(("wlan0".into(), "disconnected".into())));
        assert_eq!(parse_device("eth0:ethernet:connected\n"), None);
    }

    #[test]
    fn the_fake_nmcli_connects_and_forgets() {
        let dir = std::env::temp_dir().join(format!("pupinui-fake-nmcli-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nm = Nmcli(Tool::fake("fake-nmcli", "PUPINUI_FAKE_NMCLI", &dir));
        let s = nm.read(false).unwrap();
        assert!(s.radio && s.ip.as_deref() == Some("192.168.1.23"));
        assert!(s.active().is_some_and(|n| n.ssid == "home-ap" && n.saved.as_deref() == Some("7d3c1c52-0001")), "saved under another name: {s:?}");
        let cafe = s.networks.iter().find(|n| n.ssid == "Cafe: Free").unwrap().clone();
        nm.connect(&cafe, None).unwrap();
        let s = nm.read(true).unwrap();
        assert_eq!(s.active().map(|n| n.ssid.as_str()), Some("Cafe: Free"));
        let office = s.networks.iter().find(|n| n.ssid == "Office").unwrap().clone();
        assert!(nm.connect(&office, Some("wrongpass")).is_err());
        nm.connect(&office, Some("right-one")).unwrap();
        assert_eq!(nm.read(false).unwrap().active().map(|n| n.ssid.as_str()), Some("Office"));
        nm.connect(&cafe, None).unwrap();
        let s = nm.read(false).unwrap();
        let saved = s.active().unwrap().saved.clone().unwrap();
        nm.forget(&saved).unwrap();
        let s = nm.read(false).unwrap();
        assert!(s.active().is_none() && s.ip.is_none());
        nm.set_radio(false).unwrap();
        assert!(!nm.read(false).unwrap().radio);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
