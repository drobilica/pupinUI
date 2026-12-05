//! What the system is doing: memory, disk, uptime. Wi-Fi and Bluetooth come from their engines.
//! Each call is a few syscalls; nothing here runs on its own.

use pupin_gfx::sysfs;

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
