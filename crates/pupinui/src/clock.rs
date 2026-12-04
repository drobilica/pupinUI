//! Local time (24 h) and dates in the locale's order.

pub struct Local {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub min: u32,
    pub sec: u32,
}

pub fn now() -> Local {
    // SAFETY: time() and localtime_r() fill a zeroed tm we own.
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        Local { year: tm.tm_year + 1900, month: (tm.tm_mon + 1) as u32, day: tm.tm_mday as u32, hour: tm.tm_hour as u32, min: tm.tm_min as u32, sec: tm.tm_sec as u32 }
    }
}

pub fn hhmm(t: &Local) -> String {
    format!("{:02}:{:02}", t.hour, t.min)
}

/// Seconds until the clock shows the next minute.
pub fn to_next_minute(t: &Local) -> u64 {
    60 - u64::from(t.sec.min(59))
}

/// The locale for dates: LC_ALL, then LC_TIME, then LANG.
pub fn time_locale() -> String {
    ["LC_ALL", "LC_TIME", "LANG"].iter().find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty())).unwrap_or_default()
}

/// A date written the way `locale` (e.g. "de_DE.UTF-8") writes it; ISO 8601 when unknown.
pub fn date(t: &Local, locale: &str) -> String {
    let lang = locale.split(['.', '@']).next().unwrap_or("");
    let (y, m, d) = (t.year, t.month, t.day);
    let short = lang.split('_').next().unwrap_or("");
    match (lang, short) {
        ("en_US" | "en_PH", _) => format!("{m:02}/{d:02}/{y}"),
        ("en_CA" | "en_DK" | "fr_CA" | "sv_SE", _) => format!("{y}-{m:02}-{d:02}"),
        (_, "en" | "fr" | "es" | "it" | "pt" | "el" | "ca" | "ga") => format!("{d:02}/{m:02}/{y}"),
        (_, "de" | "sr" | "hr" | "bs" | "sl" | "mk" | "cs" | "sk" | "pl" | "ru" | "uk" | "be" | "ro" | "tr" | "fi" | "nb" | "nn" | "da" | "et" | "lv" | "is") => format!("{d:02}.{m:02}.{y}"),
        (_, "nl") => format!("{d:02}-{m:02}-{y}"),
        (_, "hu") => format!("{y}. {m:02}. {d:02}."),
        (_, "ja" | "zh") => format!("{y}/{m:02}/{d:02}"),
        (_, "ko") => format!("{y}. {m:02}. {d:02}."),
        (_, "lt") => format!("{y}-{m:02}-{d:02}"),
        _ => format!("{y}-{m:02}-{d:02}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t() -> Local {
        Local { year: 2026, month: 12, day: 4, hour: 7, min: 5, sec: 30 }
    }

    #[test]
    fn dates_follow_the_locale_and_the_clock_is_24h() {
        assert_eq!(date(&t(), "en_US.UTF-8"), "12/04/2026");
        assert_eq!(date(&t(), "en_GB.UTF-8"), "04/12/2026");
        assert_eq!(date(&t(), "de_DE.UTF-8"), "04.12.2026");
        assert_eq!(date(&t(), "sr_RS@latin"), "04.12.2026");
        assert_eq!(date(&t(), "C.UTF-8"), "2026-12-04");
        assert_eq!(date(&t(), ""), "2026-12-04");
        assert_eq!(hhmm(&Local { hour: 17, ..t() }), "17:05");
        assert_eq!(to_next_minute(&t()), 30);
    }
}
