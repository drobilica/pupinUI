//! Bluetooth through BlueZ's `bluetoothctl`, one command per call.

use crate::cmd::Tool;
use crate::jobs::{Wake, Worker};
use std::io;
use std::time::Duration;

const WAIT: Duration = Duration::from_secs(10);
const SCAN_SECS: &str = "10";
const PAIR_SECS: &str = "30";
const CONNECT_SECS: &str = "15";
/// The tool's own `--timeout` and a margin.
const LONG_WAIT: Duration = Duration::from_secs(40);

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Device {
    pub mac: String,
    pub name: String,
    pub paired: bool,
    pub connected: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub powered: bool,
    /// Paired devices.
    pub devices: Vec<Device>,
}

pub trait Backend: Send {
    fn read(&self) -> io::Result<State>;
    /// Looks for devices for a while; those not paired.
    fn scan(&self) -> io::Result<Vec<Device>>;
    fn set_power(&self, on: bool) -> io::Result<()>;
    /// Pairs, trusts and connects; `passkey` gets a code to type on the device.
    fn pair(&self, mac: &str, passkey: &dyn Fn(String)) -> io::Result<()>;
    fn connect(&self, mac: &str) -> io::Result<()>;
    fn disconnect(&self, mac: &str) -> io::Result<()>;
    fn remove(&self, mac: &str) -> io::Result<()>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Read,
    Scan,
    Power(bool),
    Pair(Device),
    Connect(Device),
    Disconnect(Device),
    Forget(Device),
    ForgetAll,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Done {
    Read,
    Scan(Vec<Device>),
    Power,
    Connected(Device),
    Disconnected(String),
    Forgot(String),
    ForgotAll,
}

#[derive(Debug)]
pub enum Reply {
    Passkey(String),
    Done { done: Done, result: Result<(), String>, state: Result<State, String> },
}

pub fn worker(b: Box<dyn Backend>, wake: Wake) -> Worker<Act, Reply> {
    Worker::start(wake, move |act: Act, post: &dyn Fn(Reply)| {
        let (done, result) = match act {
            Act::Read => (Done::Read, Ok(())),
            Act::Scan => match b.scan() {
                Ok(v) => (Done::Scan(v), Ok(())),
                Err(e) => (Done::Scan(Vec::new()), Err(e)),
            },
            Act::Power(on) => (Done::Power, b.set_power(on)),
            Act::Pair(d) => {
                let r = b.pair(&d.mac, &|code| post(Reply::Passkey(code)));
                (Done::Connected(d), r)
            }
            Act::Connect(d) => {
                let r = b.connect(&d.mac);
                (Done::Connected(d), r)
            }
            Act::Disconnect(d) => (Done::Disconnected(d.name), b.disconnect(&d.mac)),
            Act::Forget(d) => (Done::Forgot(d.name), b.remove(&d.mac)),
            Act::ForgetAll => (Done::ForgotAll, b.read().and_then(|s| s.devices.iter().try_for_each(|d| b.remove(&d.mac)))),
        };
        post(Reply::Done { done, result: result.map_err(|e| e.to_string()), state: b.read().map_err(|e| e.to_string()) });
    })
}

fn valid_mac(s: &str) -> bool {
    s.len() == 17 && s.split(':').all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `Device <MAC> <name>` lines, also with a `[NEW]` prefix; devices without a name are left out.
pub fn parse_devices(text: &str) -> Vec<Device> {
    let mut v: Vec<Device> = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let line = line.strip_prefix("[NEW]").unwrap_or(line).trim();
        let Some(rest) = line.strip_prefix("Device ") else { continue };
        let (mac, name) = rest.split_once(' ').unwrap_or((rest, ""));
        let name = name.trim();
        if !valid_mac(mac) || name.is_empty() || name.replace('-', ":").eq_ignore_ascii_case(mac) || v.iter().any(|d| d.mac == mac) {
            continue;
        }
        v.push(Device { mac: mac.to_ascii_uppercase(), name: name.chars().filter(|c| !c.is_control()).collect(), ..Device::default() });
    }
    v
}

/// A `key: value` line from `bluetoothctl show` or `info`.
pub fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':').map(str::trim))
}

/// The latest code the agent shows while pairing: one to type on a keyboard, or one to compare.
pub fn passkey(text: &str) -> Option<String> {
    ["Passkey: ", "passkey ", "PIN code: "]
        .iter()
        .flat_map(|p| text.match_indices(p).map(move |(i, _)| (i, i + p.len())))
        .filter(|&(i, _)| !text[..i].ends_with("Enter "))
        .filter_map(|(i, at)| {
            let code: String = text[at..].chars().take_while(char::is_ascii_alphanumeric).collect();
            (!code.is_empty()).then_some((i, code))
        })
        .max_by_key(|(i, _)| *i)
        .map(|(_, code)| code)
}

/// bluetoothctl often prints a failure and still exits 0.
fn checked(r: io::Result<String>) -> io::Result<String> {
    let out = r?;
    match out.lines().map(str::trim).find(|l| l.starts_with("Failed") || l.ends_with("not available") || l.contains("org.bluez.Error")) {
        Some(l) => Err(io::Error::other(l.to_string())),
        None => Ok(out),
    }
}

/// `bluetoothctl` from PATH, or `$PUPINUI_BLUETOOTHCTL` as it is.
pub fn find() -> Option<Bluetoothctl> {
    Tool::find("PUPINUI_BLUETOOTHCTL", "bluetoothctl").map(Bluetoothctl)
}

pub struct Bluetoothctl(pub Tool);

impl Bluetoothctl {
    fn run(&self, args: &[&str]) -> io::Result<String> {
        checked(self.0.run(args, WAIT))
    }

    fn paired(&self) -> io::Result<Vec<Device>> {
        self.run(&["devices", "Paired"]).or_else(|_| self.run(&["paired-devices"])).map(|t| parse_devices(&t))
    }
}

impl Backend for Bluetoothctl {
    fn read(&self) -> io::Result<State> {
        let show = self.run(&["show"])?;
        if !show.contains("Controller ") {
            return Err(io::Error::other(crate::text::NO_ADAPTER));
        }
        let mut s = State { powered: field(&show, "Powered") == Some("yes"), devices: self.paired()? };
        for d in s.devices.iter_mut() {
            d.paired = true;
            if let Ok(info) = self.run(&["info", &d.mac]) {
                d.connected = field(&info, "Connected") == Some("yes");
            }
        }
        Ok(s)
    }
    fn scan(&self) -> io::Result<Vec<Device>> {
        let _ = self.0.run(&["--timeout", SCAN_SECS, "scan", "on"], LONG_WAIT);
        let paired = self.paired()?;
        Ok(parse_devices(&self.run(&["devices"])?).into_iter().filter(|d| !paired.iter().any(|p| p.mac == d.mac)).collect())
    }
    fn set_power(&self, on: bool) -> io::Result<()> {
        self.run(&["power", if on { "on" } else { "off" }]).map(drop)
    }
    fn pair(&self, mac: &str, post: &dyn Fn(String)) -> io::Result<()> {
        if self.run(&["info", mac]).is_err() {
            let _ = self.0.run(&["--timeout", "5", "scan", "on"], LONG_WAIT);
        }
        let (mut shown, mut answered, mut typed_here) = (None, [0; 3], false);
        let mut answer = |out: &str| {
            let code = passkey(out);
            if code.is_some() && code != shown {
                shown = code.clone();
                post(code.unwrap_or_default());
            }
            let asked = ["(yes/no)", "Enter PIN code", "Enter passkey"].map(|p| out.matches(p).count());
            let i = (0..3).find(|&i| asked[i] > answered[i])?;
            answered[i] = asked[i];
            typed_here |= i == 2;
            Some(["yes\n", "0000\n", "000000\n"][i].to_string())
        };
        let paired = checked(self.0.talk(&["--agent", "KeyboardDisplay", "--timeout", PAIR_SECS, "pair", mac], LONG_WAIT, &mut answer));
        if paired.is_err() && typed_here {
            return Err(io::Error::other(crate::text::BT_CODE_HERE));
        }
        paired?;
        self.run(&["trust", mac])?;
        self.connect(mac)
    }
    fn connect(&self, mac: &str) -> io::Result<()> {
        checked(self.0.run(&["--timeout", CONNECT_SECS, "connect", mac], LONG_WAIT)).map(drop)
    }
    fn disconnect(&self, mac: &str) -> io::Result<()> {
        self.run(&["disconnect", mac]).map(drop)
    }
    fn remove(&self, mac: &str) -> io::Result<()> {
        self.run(&["remove", mac]).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_fields_and_passkeys_parse() {
        let text = "[NEW] Device F4:93:9F:5D:E0:45 Wireless Controller\nDevice 11:22:33:44:55:66 11-22-33-44-55-66\nDevice nonsense here\nDevice AA:BB:CC:DD:EE:FF Keys\nDevice F4:93:9F:5D:E0:45 Wireless Controller\n";
        let d = parse_devices(text);
        assert_eq!(d.iter().map(|d| (d.mac.as_str(), d.name.as_str())).collect::<Vec<_>>(), [("F4:93:9F:5D:E0:45", "Wireless Controller"), ("AA:BB:CC:DD:EE:FF", "Keys")]);
        let info = "Device AA:BB:CC:DD:EE:FF (public)\n\tName: Keys\n\tPaired: yes\n\tConnected: no\n";
        assert_eq!(field(info, "Connected"), Some("no"));
        assert_eq!(field(info, "Name"), Some("Keys"));
        assert_eq!(passkey("Attempting to pair\n[agent] Passkey: 048213\n"), Some("048213".into()));
        assert_eq!(passkey("[agent] PIN code: 1234\n"), Some("1234".into()));
        assert_eq!(passkey("Pairing successful\n"), None);
        assert_eq!(passkey("[agent] Confirm passkey 123456 (yes/no): "), Some("123456".into()));
        assert_eq!(passkey("[agent] Passkey: 111111\n[agent] Confirm passkey 222222 (yes/no): "), Some("222222".into()));
        assert_eq!(passkey("[agent] Enter PIN code: 0000\n"), None);
        assert_eq!(passkey("[agent] Enter passkey (number in 0-999999): "), None);
        assert!(checked(Ok("Attempting to connect\nFailed to connect: org.bluez.Error.Failed\n".into())).is_err());
        assert!(checked(Ok("Device AA:BB:CC:DD:EE:FF not available\n".into())).is_err());
        assert!(checked(Ok("Changing power on succeeded\n".into())).is_ok());
    }

    #[test]
    fn the_fake_bluetoothctl_pairs_with_a_passkey() {
        let dir = std::env::temp_dir().join(format!("pupinui-fake-btctl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bt = Bluetoothctl(Tool::fake("fake-bluetoothctl", "PUPINUI_FAKE_BLUETOOTHCTL", &dir));
        let s = bt.read().unwrap();
        assert!(s.powered && s.devices.len() == 1 && s.devices[0].connected, "{s:?}");
        let found = bt.scan().unwrap();
        let kb = found.iter().find(|d| d.name == "Travel Keyboard").expect("found").clone();
        assert!(!found.iter().any(|d| d.paired || d.mac == s.devices[0].mac));
        let codes = std::sync::Mutex::new(Vec::new());
        bt.pair(&kb.mac, &|c| codes.lock().unwrap().push(c)).unwrap();
        assert_eq!(*codes.lock().unwrap(), ["482913"]);
        let speaker = found.iter().find(|d| d.name == "Kitchen Speaker").unwrap();
        bt.pair(&speaker.mac, &|c| codes.lock().unwrap().push(c)).unwrap();
        assert_eq!(codes.lock().unwrap().last().map(String::as_str), Some("731904"), "shown, then confirmed");
        let remote = found.iter().find(|d| d.name == "TV Remote").unwrap();
        let e = bt.pair(&remote.mac, &|_| {}).unwrap_err();
        assert_eq!(e.to_string(), crate::text::BT_CODE_HERE);
        let s = bt.read().unwrap();
        assert!(s.devices.iter().any(|d| d.mac == kb.mac && d.connected));
        bt.disconnect(&kb.mac).unwrap();
        bt.remove(&kb.mac).unwrap();
        bt.set_power(false).unwrap();
        let s = bt.read().unwrap();
        assert!(!s.powered && !s.devices.iter().any(|d| d.mac == kb.mac));
        assert!(bt.connect(&s.devices[0].mac).is_err(), "powered off");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
