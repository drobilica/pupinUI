//! Settings, kept as `key: value` lines in settings.txt.

use pupin_engine::api::display::{Op, SetBrightness, SetScreenOff, SetTheme, State};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Grid,
    Carousel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub layout: Layout,
    /// Home entry ids in the user's order.
    pub order: Vec<String>,
    pub bridge: bool,
    /// Reserved for Settings > Sound (phase B).
    pub key_clicks: bool,
    /// Wi-Fi's idle-off time from before the Wi-Fi engine kept it; written back until the engine
    /// has it.
    pub old_wifi_idle: Option<u32>,
    pub old_display: OldDisplay,
}

/// Theme, brightness and screen-off from before the display engine kept them; written back
/// until the engine has them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OldDisplay {
    pub theme: Option<String>,
    pub brightness: Option<u8>,
    pub screen_off: Option<u32>,
}

impl OldDisplay {
    pub fn is_empty(&self) -> bool {
        *self == OldDisplay::default()
    }

    pub fn ops(&self) -> Vec<Op> {
        let theme = self.theme.clone().map(|name| Op::SetTheme(SetTheme { name }));
        let brightness = self.brightness.map(|b| Op::SetBrightness(SetBrightness { pct: b.into() }));
        let screen_off = self.screen_off.map(|seconds| Op::SetScreenOff(SetScreenOff { seconds }));
        [theme, brightness, screen_off].into_iter().flatten().collect()
    }

    /// Drops what the engine has already.
    pub fn forget_held(&mut self, s: &State) {
        self.theme = self.theme.take().filter(|t| !t.eq_ignore_ascii_case(&s.theme));
        self.brightness = self.brightness.filter(|b| u32::from(*b) != s.brightness);
        self.screen_off = self.screen_off.filter(|v| *v != s.screen_off_s);
    }

    /// The user's newer choice wins.
    pub fn forget_set(&mut self, op: &Op) {
        match op {
            Op::SetTheme(_) => self.theme = None,
            Op::SetBrightness(_) => self.brightness = None,
            Op::SetScreenOff(_) => self.screen_off = None,
            Op::Get(_) | Op::SetLight(_) => {}
        }
    }
}

pub const BRIGHTNESS_STEP: u8 = 10;
pub const SCREEN_OFF: [u32; 6] = [15, 30, 60, 120, 300, 0];
pub const WIFI_IDLE: [u32; 5] = [300, 900, 1800, 3600, 0];

impl Default for Settings {
    fn default() -> Self {
        Settings {
            layout: Layout::Grid,
            order: Vec::new(),
            bridge: false,
            key_clicks: false,
            old_wifi_idle: None,
            old_display: OldDisplay::default(),
        }
    }
}

impl Settings {
    pub fn parse(text: &str) -> Settings {
        let mut s = Settings::default();
        let on = |v: &str| matches!(v, "on" | "true" | "yes" | "1");
        for line in text.lines() {
            let Some((k, v)) = line.split_once(':') else { continue };
            let v = v.trim();
            match k.trim() {
                "theme" => s.old_display.theme = pupin_gfx::theme::by_name(v).map(|i| pupin_gfx::THEMES[i].name.into()),
                "home" => {
                    s.layout = match v {
                        "carousel" => Layout::Carousel,
                        "grid" => Layout::Grid,
                        _ => s.layout,
                    }
                }
                "brightness" => s.old_display.brightness = v.parse().ok().map(clamp_brightness),
                "screen_off" => s.old_display.screen_off = v.parse().ok(),
                "order" => s.order = v.split(',').map(str::trim).filter(|i| valid_entry(i)).map(String::from).collect(),
                "bridge" => s.bridge = on(v),
                "key_clicks" => s.key_clicks = on(v),
                "wifi_idle" => s.old_wifi_idle = v.parse().ok(),
                _ => {}
            }
        }
        s
    }

    pub fn write(&self) -> String {
        let on = |b: bool| if b { "on" } else { "off" };
        let mut text = format!(
            "home: {}\norder: {}\nbridge: {}\nkey_clicks: {}\n",
            if self.layout == Layout::Grid { "grid" } else { "carousel" },
            self.order.join(","),
            on(self.bridge),
            on(self.key_clicks),
        );
        self.old_wifi_idle.iter().for_each(|v| text += &format!("wifi_idle: {v}\n"));
        let old = &self.old_display;
        old.theme.iter().for_each(|t| text += &format!("theme: {t}\n"));
        old.brightness.iter().for_each(|b| text += &format!("brightness: {b}\n"));
        old.screen_off.iter().for_each(|v| text += &format!("screen_off: {v}\n"));
        text
    }

    pub fn load(path: &Path) -> Settings {
        std::fs::read_to_string(path).map(|t| Settings::parse(&t)).unwrap_or_default()
    }

    /// Written through a synced temporary file, so a power cut leaves the old or the new file.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        use std::io::Write;
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("tmp");
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(self.write().as_bytes())?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(tmp, path)?;
        std::fs::File::open(dir)?.sync_all()
    }
}

/// An app id or a built-in (`:settings`, `:terminal`) in the order line.
fn valid_entry(id: &str) -> bool {
    crate::registry::valid_id(id.strip_prefix(':').unwrap_or(id))
}

pub fn clamp_brightness(v: u8) -> u8 {
    v.clamp(BRIGHTNESS_STEP, 100) / BRIGHTNESS_STEP * BRIGHTNESS_STEP
}

/// `$PUPINUI_CONFIG`, else `$XDG_CONFIG_HOME/pupinui`, else `~/.config/pupinui`.
pub fn config_dir() -> PathBuf {
    if let Some(d) = std::env::var_os("PUPINUI_CONFIG") {
        return d.into();
    }
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("pupinui");
    }
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into())).join(".config/pupinui")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_boot_is_the_grid() {
        let s = Settings::default();
        assert_eq!(s.layout, Layout::Grid);
        assert!(!s.key_clicks && s.old_display.is_empty());
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let s = Settings {
            layout: Layout::Carousel,
            order: vec![":settings".into(), "rftool".into(), ":terminal".into()],
            bridge: true,
            key_clicks: true,
            old_wifi_idle: Some(600),
            old_display: OldDisplay::default(),
        };
        assert_eq!(Settings::parse(&s.write()), s);
        let dir = std::env::temp_dir().join(format!("pupinui-settings-{}", std::process::id()));
        let path = dir.join("settings.txt");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn old_display_lines_wait_for_the_engine() {
        let s = Settings::parse("theme: instrument\nbrightness: 57\nscreen_off: 300\nhome: carousel\n");
        assert_eq!(s.old_display, OldDisplay { theme: Some("Instrument".into()), brightness: Some(50), screen_off: Some(300) });
        assert_eq!(Settings::parse(&s.write()), s, "kept until handed over");
        let mut old = s.old_display.clone();
        old.forget_held(&State { theme: "INSTRUMENT".into(), brightness: 50, screen_off_s: 60, ..State::default() });
        assert_eq!(old.ops(), [Op::SetScreenOff(SetScreenOff { seconds: 300 })], "only what the engine lacks");
        old.forget_set(&Op::SetScreenOff(SetScreenOff { seconds: 15 }));
        assert!(old.is_empty());
        let handed = Settings { old_display: old, ..s };
        assert!(!handed.write().contains("theme") && !handed.write().contains("brightness") && !handed.write().contains("screen_off"));
        assert!(Settings::parse("theme: Neon\nbrightness: lots\n").old_display.is_empty());
    }

    #[test]
    fn bad_and_unknown_lines_keep_defaults() {
        let s = Settings::parse("home: sideways\njunk\nfuture: 1\n");
        assert_eq!(s, Settings::default());
        assert_eq!(Settings::parse("order: :settings, ok-app, ../x, a b, ,:terminal\n").order, [":settings", "ok-app", ":terminal"]);
        assert_eq!(clamp_brightness(7), 10);
        assert_eq!(clamp_brightness(57), 50);
    }
}
