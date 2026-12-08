//! Battery charge over time, as the bars the Battery page draws.

use std::time::{SystemTime, UNIX_EPOCH};

pub const HOUR: u64 = 3600;
pub const DAY: u64 = 24 * HOUR;
const KEEP: u64 = 7 * DAY;
const SAMPLE_GAP: u64 = 5 * 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sample {
    pub at: u64,
    pub pct: u8,
    pub charging: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bar {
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

    pub fn next(self) -> Span {
        match self {
            Span::Day => Span::Week,
            Span::Week => Span::Day,
        }
    }

    pub fn other(self) -> &'static str {
        match self {
            Span::Day => "7 days",
            Span::Week => "24 hours",
        }
    }
}

#[derive(Default)]
pub struct History {
    samples: Vec<Sample>,
}

impl History {
    pub fn record(&mut self, at: u64, pct: u8, charging: bool) {
        let sample = Sample { at, pct: pct.min(100), charging };
        if let Some(last) = self.samples.last_mut().filter(|s| sample.at >= s.at && sample.at - s.at < SAMPLE_GAP) {
            *last = sample;
            return;
        }
        if self.samples.last().is_some_and(|s| sample.at < s.at) {
            return;
        }
        self.samples.push(sample);
        let cut = at.saturating_sub(KEEP);
        let drop = self.samples.iter().position(|s| s.at >= cut).unwrap_or(self.samples.len());
        self.samples.drain(..drop);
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
                for s in self.samples.iter().filter(|s| s.at > from && s.at <= to) {
                    sum += u32::from(s.pct);
                    count += 1;
                    last = Some(*s);
                }
                (count > 0).then(|| Bar { pct: (sum / count).min(100) as u8, charging: last.is_some_and(|s: Sample| s.charging) })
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
    fn a_slot_averages_its_samples_and_uses_the_last_charging_flag() {
        let now = 1_700_000_000;
        let mut h = History::default();
        h.record(now - 2 * HOUR + 10, 20, false);
        h.record(now - 2 * HOUR + 20 * 60, 40, false);
        h.record(now - HOUR - 10, 60, false);
        h.record(now, 80, true);
        let day = h.bars(now, Span::Day);
        assert_eq!(day.len(), 24);
        assert_eq!(day[22], Some(Bar { pct: 40, charging: false }));
        assert_eq!(day[23], Some(Bar { pct: 80, charging: true }));
        assert_eq!(day[0], None);
        let week = h.bars(now, Span::Week);
        assert_eq!(week.len(), 7);
        assert_eq!(week[6], Some(Bar { pct: 50, charging: true }));
        assert_eq!(week[5], None);
    }

    #[test]
    fn samples_stay_inside_seven_days_and_recent_ones_replace_each_other() {
        let now = 1_700_000_000;
        let mut h = History::default();
        h.record(now - 8 * DAY, 70, false);
        h.record(now, 60, false);
        assert_eq!(h.bars(now, Span::Week)[6], Some(Bar { pct: 60, charging: false }));
        h.record(now + 60, 50, true);
        assert_eq!(h.bars(now + 60, Span::Week)[6], Some(Bar { pct: 50, charging: true }));
    }

    #[test]
    fn the_demo_covers_a_week_and_ends_on_the_current_reading() {
        let now = 1_700_000_000;
        let h = demo(now);
        let week = h.bars(now, Span::Week);
        assert!(week.iter().all(Option::is_some), "{week:?}");
        let day = h.bars(now, Span::Day);
        assert!(day.iter().all(Option::is_some), "{day:?}");
        assert_eq!(day[23], Some(Bar { pct: 66, charging: false }));
    }
}
