//! Battery charge over time, as the bars the Battery page draws.

use std::fmt::Write as _;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const HOUR: u64 = 3600;
pub const DAY: u64 = 24 * HOUR;
const KEEP: u64 = 7 * DAY;
pub const SAMPLE_GAP: u64 = 10 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub at: u64,
    pub pct: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
    pub min: u8,
    pub max: u8,
    pub pct: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Span {
    #[default]
    Day,
    Week,
}

impl Span {
    pub fn slots(self) -> usize {
        match self {
            Span::Day => 24,
            Span::Week => 7,
        }
    }

    pub fn seconds(self) -> u64 {
        match self {
            Span::Day => HOUR,
            Span::Week => DAY,
        }
    }

    pub fn ago(self) -> &'static str {
        match self {
            Span::Day => "24h ago",
            Span::Week => "7d ago",
        }
    }


}

#[derive(Default)]
pub struct History {
    samples: Vec<Sample>,
    path: Option<PathBuf>,
    dirty: bool,
}

impl History {
    pub fn open(path: PathBuf) -> Self {
        let mut history = Self::default();
        match std::fs::read_to_string(&path) {
            Ok(data) => {
                let oldest = unix_now().saturating_sub(KEEP);
                for line in data.lines() {
                    let fields: Vec<_> = line.split_ascii_whitespace().collect();
                    let [at, pct, charging] = fields.as_slice() else { continue };
                    let (Ok(at), Ok(pct), Ok(charging)) = (at.parse::<u64>(), pct.parse::<u8>(), charging.parse::<bool>()) else { continue };
                    if at >= oldest && pct <= 100 {
                        history.record(at, pct, charging);
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => eprintln!("pupinui: read battery history: {e}"),
        }
        history.path = Some(path);
        history.dirty = false;
        history
    }

    pub fn record(&mut self, at: u64, pct: u8, charging: bool) {
        let sample = Sample { at, pct: pct.min(100), charging };
        let bucket = at / SAMPLE_GAP;
        let index = self.samples.partition_point(|s| s.at / SAMPLE_GAP < bucket);
        if let Some(slot) = self.samples.get_mut(index).filter(|s| s.at / SAMPLE_GAP == bucket) {
            if at >= slot.at {
                self.dirty |= *slot != sample;
                *slot = sample;
            }
            return;
        }
        let cut = at.saturating_sub(KEEP);
        self.samples.insert(index, sample);
        self.samples.drain(..self.samples.partition_point(|s| s.at < cut));
        self.dirty = true;
        self.flush();
    }

    pub fn flush(&mut self) {
        let Some(path) = self.path.as_deref().filter(|_| self.dirty) else { return };
        match self.write(path) {
            Ok(()) => self.dirty = false,
            Err(e) => eprintln!("pupinui: write battery history: {e}"),
        }
    }

    fn write(&self, path: &Path) -> io::Result<()> {
        let mut data = String::new();
        for Sample { at, pct, charging } in &self.samples {
            let _ = writeln!(data, "{at} {pct} {charging}");
        }
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, data)?;
        std::fs::rename(temporary, path)
    }

    pub fn estimate_minutes(&self, now: u64, pct: u8, charging: bool) -> Option<u64> {
        let mut recent = self.samples.iter().rev().filter(|s| s.at <= now);
        let last = recent.next()?;
        if now - last.at > SAMPLE_GAP || last.charging != charging {
            return None;
        }
        let mut first = last;
        for sample in recent {
            if now - sample.at > 3 * HOUR || sample.charging != charging || first.at - sample.at > HOUR {
                break;
            }
            first = sample;
        }
        let elapsed = last.at - first.at;
        if elapsed < HOUR { return None; }
        let delta = if charging { last.pct.checked_sub(first.pct)? } else { first.pct.checked_sub(last.pct)? };
        if delta < 3 { return None; }
        let remaining = if charging { 100 - pct.min(100) } else { pct };
        Some((u64::from(remaining) * elapsed / u64::from(delta) / 60).min(24 * 60))
    }

    pub fn bars(&self, now: u64, span: Span) -> Vec<Option<Bar>> {
        let step = span.seconds();
        (0..span.slots())
            .map(|i| {
                let to = now.saturating_sub((span.slots() - 1 - i) as u64 * step);
                let from = to.saturating_sub(step);
                let mut sum = 0u32;
                let mut count = 0u32;
                let mut last = None;
                let mut min = 100;
                let mut max = 0;
                for s in self.samples.iter().filter(|s| s.at > from && s.at <= to) {
                    min = min.min(s.pct);
                    max = max.max(s.pct);
                    sum += u32::from(s.pct);
                    count += 1;
                    last = Some(*s);
                }
                (count > 0).then(|| Bar { min, max, pct: (sum / count).min(100) as u8, charging: last.is_some_and(|s: Sample| s.charging) })
            })
            .collect()
    }
}

pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Seven days of samples for the simulator, with an evening charge in each day.
#[cfg(any(test, feature = "sim"))]
pub fn demo(now: u64) -> History {
    const PCT: [u8; 24] = [82, 78, 74, 70, 66, 62, 58, 54, 50, 46, 42, 36, 30, 24, 12, 18, 30, 48, 68, 86, 96, 100, 84, 66];
    const CHARGING: [bool; 24] = [
        false, false, false, false, false, false, false, false, false, false, false, false, false, false, true, true, true, true, true, true, true, true, false, false,
    ];
    const SHIFT: [usize; 7] = [3, 8, 14, 5, 19, 11, 0];
    const DROP: [u8; 7] = [34, 26, 18, 30, 10, 22, 0];
    let mut h = History::default();
    for k in (0..7 * 24).rev() {
        let day = 6 - k / 24;
        let hour = 23 - k % 24;
        let i = (hour + SHIFT[day]) % 24;
        let at = now.saturating_sub(k as u64 * HOUR);
        h.record(at, PCT[i].saturating_sub(DROP[day]).max(8), CHARGING[i]);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_survive_reopening_and_keep_the_latest_reading_in_each_slot() {
        let path = std::env::temp_dir().join(format!("pupinui-history-{}.txt", std::process::id()));
        let start = unix_now() / SAMPLE_GAP * SAMPLE_GAP - HOUR;
        std::fs::write(&path, "bad line\n").unwrap();
        let mut h = History::open(path.clone());
        h.record(start, 80, false);
        h.record(start + SAMPLE_GAP, 75, false);
        h.record(start + SAMPLE_GAP + 1, 74, true);
        h.flush();
        let mut h = History::open(path.clone());
        h.record(start - SAMPLE_GAP, 83, false);
        assert_eq!(h.bars(start - SAMPLE_GAP, Span::Day)[23].unwrap().pct, 83);
        let h = History::open(path.clone());
        std::fs::remove_file(path).unwrap();
        assert_eq!(h.samples, [
            Sample { at: start - SAMPLE_GAP, pct: 83, charging: false },
            Sample { at: start, pct: 80, charging: false },
            Sample { at: start + SAMPLE_GAP + 1, pct: 74, charging: true },
        ]);
    }

    #[test]
    fn a_slot_averages_its_samples_and_uses_the_last_charging_flag() {
        let now = 1_700_000_000;
        let mut h = History::default();
        h.record(now - 2 * HOUR + 10, 20, false);
        h.record(now - 2 * HOUR + 20 * 60, 40, false);
        h.record(now - HOUR - 10, 60, false);
        h.record(now, 80, true);
        let day = h.bars(now, Span::Day);
        assert_eq!(day.len(), 24);
        assert_eq!(day[22], Some(Bar { min: 20, max: 60, pct: 40, charging: false }));
        assert_eq!(day[23], Some(Bar { min: 80, max: 80, pct: 80, charging: true }));
        assert_eq!(day[0], None);
        let week = h.bars(now, Span::Week);
        assert_eq!(week.len(), 7);
        assert_eq!(week[6], Some(Bar { min: 20, max: 80, pct: 50, charging: true }));
        assert_eq!(week[5], None);
    }

    #[test]
    fn samples_stay_inside_seven_days_and_recent_ones_replace_each_other() {
        let now = 1_700_000_000;
        let mut h = History::default();
        h.record(now - 8 * DAY, 70, false);
        h.record(now, 60, false);
        assert_eq!(h.bars(now, Span::Week)[6], Some(Bar { min: 60, max: 60, pct: 60, charging: false }));
        h.record(now + 60, 50, true);
        assert_eq!(h.bars(now + 60, Span::Week)[6], Some(Bar { min: 50, max: 50, pct: 50, charging: true }));
    }

    #[test]
    fn frequent_readings_keep_a_full_day_of_samples() {
        let start = 1_700_000_100;
        let mut h = History::default();
        for minute in 0..=24 * 60 {
            h.record(start + minute * 60, 60, false);
        }
        assert_eq!(h.samples.len(), 145);
        assert!(h.bars(start + DAY, Span::Day).iter().all(Option::is_some));
    }

    #[test]
    fn estimates_use_only_the_current_charging_spell() {
        let now = 1_700_000_000;
        let h = demo(now);
        assert_eq!(h.estimate_minutes(now, 66, false), Some(220));
        assert_eq!(h.estimate_minutes(now, 66, true), None);
        assert_eq!(h.estimate_minutes(now + HOUR, 66, false), None);
    }

    #[test]
    fn the_demo_covers_a_week_and_ends_on_the_current_reading() {
        let now = 1_700_000_000;
        let h = demo(now);
        let week = h.bars(now, Span::Week);
        assert!(week.iter().all(Option::is_some), "{week:?}");
        let day = h.bars(now, Span::Day);
        assert!(day.iter().all(Option::is_some), "{day:?}");
        assert_eq!(day[23], Some(Bar { min: 66, max: 66, pct: 66, charging: false }));
    }
}
