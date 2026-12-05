//! Settings, kept as `key: value` lines in settings.txt.

use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Grid,
    Carousel,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: usize,
    pub layout: Layout,
    pub brightness: u8,
    /// Idle seconds before the screen dims (it goes off 10 s later); 0 is never.
    pub screen_off: u32,
    /// Home entry ids in the user's order.
    pub order: Vec<String>,
    pub bridge: bool,
    /// Reserved for Settings > Sound (phase B).
    pub key_clicks: bool,
    /// Seconds after the screen goes off before Wi-Fi turns off; 0 is never.
    pub wifi_idle: u32,
}

pub const BRIGHTNESS_STEP: u8 = 10;
pub const SCREEN_OFF: [u32; 6] = [15, 30, 60, 120, 300, 0];
pub const WIFI_IDLE: [u32; 5] = [300, 900, 1800, 3600, 0];

impl Default for Settings {
    fn default() -> Self {
        Settings {
            theme: pupin_gfx::theme::by_name("Console").unwrap_or(0),
            layout: Layout::Grid,
            brightness: 60,
            screen_off: 60,
            order: Vec::new(),
            bridge: false,
            key_clicks: false,
            wifi_idle: 1800,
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
                "theme" => s.theme = pupin_gfx::theme::by_name(v).unwrap_or(s.theme),
                "home" => {
                    s.layout = match v {
                        "carousel" => Layout::Carousel,
                        "grid" => Layout::Grid,
                        _ => s.layout,
                    }
                }
                "brightness" => s.brightness = v.parse::<u8>().map(clamp_brightness).unwrap_or(s.brightness),
                "screen_off" => s.screen_off = v.parse().unwrap_or(s.screen_off),
                "order" => s.order = v.split(',').map(str::trim).filter(|i| valid_entry(i)).map(String::from).collect(),
                "bridge" => s.bridge = on(v),
                "key_clicks" => s.key_clicks = on(v),
                "wifi_idle" => s.wifi_idle = v.parse().unwrap_or(s.wifi_idle),
                _ => {}
            }
        }
        s
    }

    pub fn write(&self) -> String {
        let on = |b: bool| if b { "on" } else { "off" };
        format!(
            "theme: {}\nhome: {}\nbrightness: {}\nscreen_off: {}\norder: {}\nbridge: {}\nkey_clicks: {}\nwifi_idle: {}\n",
            pupin_gfx::THEMES[self.theme].name,
            if self.layout == Layout::Grid { "grid" } else { "carousel" },
            self.brightness,
            self.screen_off,
            self.order.join(","),
            on(self.bridge),
            on(self.key_clicks),
            self.wifi_idle,
        )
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
    fn first_boot_is_console_and_grid() {
        let s = Settings::default();
        assert_eq!(pupin_gfx::THEMES[s.theme].name, "Console");
        assert_eq!(s.layout, Layout::Grid);
        assert!(!s.key_clicks);
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let s = Settings {
            theme: 0,
            layout: Layout::Carousel,
            brightness: 30,
            screen_off: 300,
            order: vec![":settings".into(), "rftool".into(), ":terminal".into()],
            bridge: true,
            key_clicks: true,
            wifi_idle: 600,
        };
        assert_eq!(Settings::parse(&s.write()), s);
        let dir = std::env::temp_dir().join(format!("pupinui-settings-{}", std::process::id()));
        let path = dir.join("settings.txt");
        s.save(&path).unwrap();
        assert_eq!(Settings::load(&path), s);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn bad_and_unknown_lines_keep_defaults() {
        let s = Settings::parse("theme: Neon\nbrightness: 7\nhome: sideways\njunk\nfuture: 1\nbrightness: 255\n");
        assert_eq!(s.theme, Settings::default().theme);
        assert_eq!(s.layout, Layout::Grid);
        assert_eq!(s.brightness, 100);
        assert_eq!(Settings::parse("order: :settings, ok-app, ../x, a b, ,:terminal\n").order, [":settings", "ok-app", ":terminal"]);
        assert_eq!(clamp_brightness(7), 10);
        assert_eq!(clamp_brightness(57), 50);
    }
}
