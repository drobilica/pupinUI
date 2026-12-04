//! Backlight and the battery fuel gauge, from sysfs.

use crate::sysfs;
use std::fs;
use std::path::PathBuf;

pub struct Backlight {
    dir: PathBuf,
    max: u32,
    original: Option<String>,
    applied: Option<u8>,
}

impl Backlight {
    pub fn open() -> Option<Backlight> {
        let dir = sysfs::class("backlight").into_iter().next()?;
        let max = sysfs::read(dir.join("max_brightness"))?;
        let original = sysfs::text(dir.join("brightness"));
        Some(Backlight { dir, max, original, applied: None })
    }

    /// Percent of full; 0 turns the backlight off. Writes only on a change.
    pub fn set(&mut self, pct: u8) {
        if self.applied == Some(pct) {
            return;
        }
        let level = if pct == 0 { 0 } else { (u32::from(pct.min(100)) * self.max / 100).max(1) };
        if fs::write(self.dir.join("brightness"), level.to_string()).is_ok() {
            self.applied = Some(pct);
        }
    }

    /// Another program may have changed it: the next `set` writes again.
    pub fn forget(&mut self) {
        self.applied = None;
    }

    /// The level found at `open`, unless that was 0.
    pub fn restore(&self) {
        if let Some(v) = self.original.as_ref().filter(|v| v.parse::<u32>().is_ok_and(|v| v > 0)) {
            let _ = fs::write(self.dir.join("brightness"), v);
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Battery {
    pub pct: u8,
    pub status: String,
    pub voltage_mv: Option<u32>,
    pub current_ma: Option<i32>,
    pub temp_c10: Option<i32>,
    pub cycles: Option<u32>,
    /// Some power supply reports `online` (a charger or USB is plugged in).
    pub supply_online: bool,
}

impl Battery {
    pub fn charging(&self) -> bool {
        matches!(self.status.as_str(), "Charging" | "Full")
    }

    /// Plugged in, whether or not the battery is taking charge right now.
    pub fn external_power(&self) -> bool {
        self.supply_online || matches!(self.status.as_str(), "Charging" | "Full" | "Not charging")
    }
}

/// The first power supply with a capacity (the bq27220 on the CardputerZero).
pub fn battery() -> Option<Battery> {
    let supplies = sysfs::class("power_supply");
    let supply_online = supplies.iter().any(|s| sysfs::read::<u32>(s.join("online")) == Some(1));
    supplies.iter().find_map(|s| {
        let pct: u8 = sysfs::read(s.join("capacity"))?;
        Some(Battery {
            pct: pct.min(100),
            status: sysfs::text(s.join("status")).unwrap_or_default(),
            voltage_mv: sysfs::read::<u32>(s.join("voltage_now")).map(|uv| uv / 1000),
            current_ma: sysfs::read::<i32>(s.join("current_now")).map(|ua| ua / 1000),
            temp_c10: sysfs::read(s.join("temp")),
            cycles: sysfs::read(s.join("cycle_count")),
            supply_online,
        })
    })
}
