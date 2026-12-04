//! What the system is doing: Wi-Fi (nl80211), Bluetooth (HCI), battery, memory, disk.
//! Each call is a few syscalls; nothing here runs on its own.

use pupin_ui::sysfs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

#[derive(Clone, Debug, PartialEq)]
pub enum Wifi {
    None,
    Off,
    On,
    Connected(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Bt {
    None,
    Off,
    On,
    Connected(usize),
}

fn rfkill_blocked(kind: &str) -> bool {
    sysfs::class("rfkill").iter().any(|r| {
        sysfs::text(r.join("type")).as_deref() == Some(kind) && ["soft", "hard"].iter().any(|f| sysfs::text(r.join(f)).as_deref() == Some("1"))
    })
}

pub fn wifi() -> Wifi {
    let Some(dev) = sysfs::class("net").into_iter().find(|d| d.join("wireless").is_dir() || d.join("phy80211").exists()) else {
        return Wifi::None;
    };
    if rfkill_blocked("wlan") {
        return Wifi::Off;
    }
    let up = sysfs::read::<u32>(dev.join("flags")).is_some_and(|f| f & 1 != 0) || sysfs::text(dev.join("operstate")).is_some_and(|s| s != "down");
    if !up {
        return Wifi::Off;
    }
    match sysfs::read::<u32>(dev.join("ifindex")).and_then(|i| ssid(i).ok().flatten()) {
        Some(s) => Wifi::Connected(s),
        None => Wifi::On,
    }
}

const NETLINK_GENERIC: i32 = 16;
const GENL_ID_CTRL: u16 = 0x10;
const CTRL_CMD_GETFAMILY: u8 = 3;
const CTRL_ATTR_FAMILY_ID: u16 = 1;
const CTRL_ATTR_FAMILY_NAME: u16 = 2;
const NL80211_CMD_GET_INTERFACE: u8 = 5;
const NL80211_ATTR_IFINDEX: u16 = 3;
const NL80211_ATTR_SSID: u16 = 52;
const NLMSG_ERROR: u16 = 2;

/// Each reply message's attributes as (type, payload).
pub type Attrs = Vec<Vec<(u16, Vec<u8>)>>;

fn genl_socket() -> io::Result<OwnedFd> {
    // SAFETY: a fresh netlink socket; ownership moves into the OwnedFd.
    let fd = unsafe { libc::socket(libc::AF_NETLINK, libc::SOCK_RAW | libc::SOCK_CLOEXEC, NETLINK_GENERIC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let tv = libc::timeval { tv_sec: 0, tv_usec: 300_000 };
    // SAFETY: setting a timeval option on our socket.
    unsafe {
        libc::setsockopt(fd.as_raw_fd(), libc::SOL_SOCKET, libc::SO_RCVTIMEO, (&raw const tv).cast(), size_of::<libc::timeval>() as u32);
    }
    Ok(fd)
}

fn attr(kind: u16, payload: &[u8]) -> Vec<u8> {
    let mut a = Vec::new();
    a.extend(((4 + payload.len()) as u16).to_ne_bytes());
    a.extend(kind.to_ne_bytes());
    a.extend(payload);
    a.resize(a.len().next_multiple_of(4), 0);
    a
}

/// Attributes of each netlink message in `buf` of type `family`; an error reply fails.
pub fn parse_genl(buf: &[u8], family: u16) -> io::Result<Attrs> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 16 <= buf.len() {
        let len = u32::from_ne_bytes(buf[i..i + 4].try_into().unwrap_or_default()) as usize;
        let kind = u16::from_ne_bytes([buf[i + 4], buf[i + 5]]);
        if len < 16 || i + len > buf.len() {
            break;
        }
        let msg = &buf[i..i + len];
        if kind == NLMSG_ERROR {
            let err = i32::from_ne_bytes(msg.get(16..20).and_then(|b| b.try_into().ok()).unwrap_or_default());
            if err != 0 {
                return Err(io::Error::from_raw_os_error(-err));
            }
        } else if kind == family && len >= 20 {
            let mut attrs = Vec::new();
            let mut j = 20;
            while j + 4 <= len {
                let alen = u16::from_ne_bytes([msg[j], msg[j + 1]]) as usize;
                let atype = u16::from_ne_bytes([msg[j + 2], msg[j + 3]]) & 0x3fff;
                if alen < 4 || j + alen > len {
                    break;
                }
                attrs.push((atype, msg[j + 4..j + alen].to_vec()));
                j += alen.next_multiple_of(4);
            }
            out.push(attrs);
        }
        i += len.next_multiple_of(4);
    }
    Ok(out)
}

fn genl(sock: &OwnedFd, family: u16, cmd: u8, attrs: &[u8]) -> io::Result<Attrs> {
    let mut msg = Vec::new();
    msg.extend(((20 + attrs.len()) as u32).to_ne_bytes());
    msg.extend(family.to_ne_bytes());
    msg.extend((libc::NLM_F_REQUEST as u16).to_ne_bytes());
    msg.extend(1u32.to_ne_bytes());
    msg.extend(0u32.to_ne_bytes());
    msg.extend([cmd, 1, 0, 0]);
    msg.extend(attrs);
    // SAFETY: sending our buffer on our socket; the kernel is the default destination.
    if unsafe { libc::send(sock.as_raw_fd(), msg.as_ptr().cast(), msg.len(), 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut buf = vec![0u8; 16384];
    // SAFETY: receiving into our buffer.
    let n = unsafe { libc::recv(sock.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    parse_genl(&buf[..n as usize], family)
}

/// The network `ifindex` is connected to, from nl80211's GET_INTERFACE.
pub fn ssid(ifindex: u32) -> io::Result<Option<String>> {
    let sock = genl_socket()?;
    let reply = genl(&sock, GENL_ID_CTRL, CTRL_CMD_GETFAMILY, &attr(CTRL_ATTR_FAMILY_NAME, b"nl80211\0"))?;
    let family = reply
        .iter()
        .flatten()
        .find(|(t, v)| *t == CTRL_ATTR_FAMILY_ID && v.len() >= 2)
        .map(|(_, v)| u16::from_ne_bytes([v[0], v[1]]))
        .ok_or_else(|| io::Error::other("no nl80211"))?;
    let reply = genl(&sock, family, NL80211_CMD_GET_INTERFACE, &attr(NL80211_ATTR_IFINDEX, &ifindex.to_ne_bytes()))?;
    Ok(reply.iter().flatten().find(|(t, _)| *t == NL80211_ATTR_SSID).map(|(_, v)| String::from_utf8_lossy(v).into_owned()).filter(|s| !s.is_empty()))
}

const BTPROTO_HCI: i32 = 1;
const HCIGETDEVINFO: libc::c_ulong = 0x8004_48d3;
const HCIGETCONNLIST: libc::c_ulong = 0x8004_48d4;

pub fn bt() -> Bt {
    if !std::path::Path::new("/sys/class/bluetooth/hci0").exists() {
        return Bt::None;
    }
    if rfkill_blocked("bluetooth") {
        return Bt::Off;
    }
    // SAFETY: a raw HCI socket, owned by the OwnedFd below.
    let fd = unsafe { libc::socket(libc::AF_BLUETOOTH, libc::SOCK_RAW | libc::SOCK_CLOEXEC, BTPROTO_HCI) };
    if fd < 0 {
        return Bt::On;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let mut info = [0u8; 128];
    // SAFETY: HCIGETDEVINFO fills a struct hci_dev_info (92 bytes) for dev_id 0 (first two bytes).
    if unsafe { libc::ioctl(fd.as_raw_fd(), HCIGETDEVINFO as _, info.as_mut_ptr()) } < 0 {
        return Bt::On;
    }
    let flags = u32::from_ne_bytes([info[16], info[17], info[18], info[19]]);
    if flags & 1 == 0 {
        return Bt::Off;
    }
    let mut req = [0u8; 4 + 8 * 16];
    req[2..4].copy_from_slice(&8u16.to_ne_bytes());
    // SAFETY: HCIGETCONNLIST with room for 8 struct hci_conn_info after the header.
    if unsafe { libc::ioctl(fd.as_raw_fd(), HCIGETCONNLIST as _, req.as_mut_ptr()) } < 0 {
        return Bt::On;
    }
    match u16::from_ne_bytes([req[2], req[3]]) {
        0 => Bt::On,
        n => Bt::Connected(n as usize),
    }
}

pub fn battery() -> Option<pupin_ui::power::Battery> {
    pupin_ui::power::battery()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct About {
    pub model: String,
    pub kernel: String,
    pub mem_free: String,
    pub disk_free: String,
    pub uptime: String,
}

pub fn size(bytes: u64) -> String {
    match bytes {
        b if b >= 10 << 30 => format!("{} GB", b >> 30),
        b if b >= 1 << 30 => format!("{:.1} GB", b as f64 / (1u64 << 30) as f64),
        b => format!("{} MB", b >> 20),
    }
}

pub fn duration(secs: u64) -> String {
    match secs {
        s if s >= 86400 => format!("{}d {}h", s / 86400, s % 86400 / 3600),
        s if s >= 3600 => format!("{}h {}m", s / 3600, s % 3600 / 60),
        s => format!("{}m", s / 60),
    }
}

pub fn about() -> About {
    let meminfo = std::fs::read_to_string("/proc/meminfo").unwrap_or_default();
    let kb = |key: &str| meminfo.lines().find(|l| l.starts_with(key)).and_then(|l| l.split_whitespace().nth(1)?.parse::<u64>().ok());
    let mem = match (kb("MemAvailable:"), kb("MemTotal:")) {
        (Some(a), Some(t)) => format!("{} of {}", size(a << 10), size(t << 10)),
        _ => "?".into(),
    };
    // SAFETY: statvfs fills a zeroed struct for a NUL-terminated path.
    let disk = unsafe {
        let mut s: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c"/".as_ptr(), &mut s) == 0 {
            let f = s.f_frsize as u64;
            format!("{} of {}", size(s.f_bavail as u64 * f), size(s.f_blocks as u64 * f))
        } else {
            "?".into()
        }
    };
    let up = sysfs::text("/proc/uptime").and_then(|t| t.split('.').next()?.parse().ok()).map(duration).unwrap_or_default();
    About {
        model: sysfs::text("/proc/device-tree/model").map(|m| m.trim_end_matches('\0').to_string()).unwrap_or_else(|| "PC".into()),
        kernel: sysfs::text("/proc/sys/kernel/osrelease").unwrap_or_default(),
        mem_free: mem,
        disk_free: disk,
        uptime: up,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netlink_replies_parse_into_attributes() {
        let attrs = [attr(NL80211_ATTR_IFINDEX, &3u32.to_ne_bytes()), attr(NL80211_ATTR_SSID, b"home-ap")].concat();
        let mut msg = Vec::new();
        msg.extend(((20 + attrs.len()) as u32).to_ne_bytes());
        msg.extend(0x22u16.to_ne_bytes());
        msg.extend([0u8; 10]);
        msg.extend([7, 1, 0, 0]);
        msg.extend(&attrs);
        let got = parse_genl(&msg, 0x22).unwrap();
        assert_eq!(got[0][1], (NL80211_ATTR_SSID, b"home-ap".to_vec()));
        let mut err = Vec::new();
        err.extend(36u32.to_ne_bytes());
        err.extend(NLMSG_ERROR.to_ne_bytes());
        err.extend([0u8; 10]);
        err.extend((-19i32).to_ne_bytes());
        err.extend([0u8; 16]);
        assert_eq!(parse_genl(&err, 0x22).unwrap_err().raw_os_error(), Some(19));
    }

    #[test]
    fn sizes_and_durations_read_short() {
        assert_eq!(size(259 << 20), "259 MB");
        assert_eq!(size(3 << 30), "3.0 GB");
        assert_eq!(size(29 << 30), "29 GB");
        assert_eq!(duration(4000), "1h 6m");
        assert_eq!(duration(90000), "1d 1h");
    }
}
