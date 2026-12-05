//! What the system is doing: Bluetooth (HCI), memory, disk. Wi-Fi comes from its engine.
//! Each call is a few syscalls; nothing here runs on its own.

use pupin_gfx::sysfs;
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
    fn sizes_and_durations_read_short() {
        assert_eq!(size(259 << 20), "259 MB");
        assert_eq!(size(3 << 30), "3.0 GB");
        assert_eq!(size(29 << 30), "29 GB");
        assert_eq!(duration(4000), "1h 6m");
        assert_eq!(duration(90000), "1d 1h");
    }
}
