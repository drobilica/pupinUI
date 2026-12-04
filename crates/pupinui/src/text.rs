//! Every string the user reads, in one place (English only).

pub const PRODUCT: &str = "pupinUI";
pub const SETTINGS: &str = "Settings";
pub const TERMINAL: &str = "Terminal";
pub const COMING: &str = "coming";
pub const COMING_BODY: &str = "Coming in a later version.";

pub const KEYS: &str = "Keys";
pub const OPEN: &str = "Open";
pub const MOVE: &str = "Move";
pub const DONE: &str = "Done";
pub const CANCEL: &str = "Cancel";
pub const CHANGE: &str = "Change";

pub const DISPLAY: &str = "Display";
pub const BATTERY: &str = "Battery";
pub const POWER: &str = "Power";
pub const ABOUT: &str = "About";
pub const WIFI: &str = "Wi-Fi";
pub const BLUETOOTH: &str = "Bluetooth";
pub const SOUND: &str = "Sound";
pub const UPDATES: &str = "Updates";

pub const THEME: &str = "Theme";
pub const HOME_LAYOUT: &str = "Home layout";
pub const BRIGHTNESS: &str = "Brightness";
pub const SCREEN_OFF: &str = "Screen off";
pub const GRID: &str = "Grid";
pub const CAROUSEL: &str = "Carousel";
pub const NEVER: &str = "never";
pub const NOTE_THEME: &str = "Applies at once.";
pub const NOTE_LAYOUT: &str = "Tiles in pages, or one at a time.";
pub const NOTE_BRIGHTNESS: &str = "Lower saves battery. Fn+U/I.";
pub const NOTE_SCREEN_OFF: &str = "Dims first, off 10 s later.";

pub const POWER_OFF: &str = "Power off";
pub const REBOOT: &str = "Reboot";
pub const POWERING_OFF: &str = "Powering off…";
pub const REBOOTING: &str = "Rebooting…";

pub const LEVEL: &str = "Level";
pub const STATE: &str = "State";
pub const VOLTAGE: &str = "Voltage";
pub const CURRENT: &str = "Current";
pub const TEMPERATURE: &str = "Temperature";
pub const CYCLES: &str = "Cycles";
pub const NO_BATTERY: &str = "No battery found.";

pub const VERSION: &str = "Version";
pub const DEVICE: &str = "Device";
pub const KERNEL: &str = "Kernel";
pub const DATE: &str = "Date";
pub const MEMORY: &str = "Free RAM";
pub const DISK: &str = "Free disk";
pub const UPTIME: &str = "Uptime";

pub const WIFI_NONE: &str = "no Wi-Fi";
pub const WIFI_OFF: &str = "off";
pub const WIFI_ON: &str = "not connected";
pub const BT_NONE: &str = "none";
pub const BT_OFF: &str = "off";
pub const BT_ON: &str = "on";
pub const OFFLINE: &str = "offline";

pub const LOW_BATTERY_TITLE: &str = "Battery empty";
pub const LOW_BATTERY_BODY: &str = "Plug in the charger to stay on.";
pub const VOLUME_COMING: &str = "Volume: coming";

pub const HELP_MOVE: &str = "move";
pub const HELP_OPEN: &str = "open";
pub const HELP_TYPE: &str = "a-z jump by name";
pub const HELP_POWER: &str = "ESC power menu";
pub const HELP_BACK: &str = "back";
pub const HELP_CHANGE: &str = "change value";
pub const HELP_KEYS: &str = "this list";
pub const HELP_BRIGHT: &str = "brightness";
pub const HELP_SHOT: &str = "screenshot";
pub const HELP_REORDER: &str = "rearrange";

pub fn status_coming(name: &str) -> String {
    format!("{name}: {COMING}")
}

pub fn battery_low(pct: u8) -> String {
    format!("Battery low: {pct}%")
}

pub fn power_off_in(secs: u64) -> String {
    format!("Power off in {secs} s")
}

pub fn brightness(pct: u8) -> String {
    format!("Brightness {pct}%")
}

pub fn shot_saved(name: &str) -> String {
    format!("Saved {name}")
}

pub fn shot_failed(e: &dyn std::fmt::Display) -> String {
    format!("Screenshot failed: {e}")
}

pub fn could_not_start(name: &str, e: &dyn std::fmt::Display) -> String {
    format!("{name}: could not start ({e})")
}

pub fn crashed(name: &str, signal: i32) -> String {
    format!("{name} crashed (signal {signal})")
}

pub fn exited(name: &str, code: i32) -> String {
    format!("{name} exited with {code}")
}

pub const POWER_NO_ANSWER: &str = "nothing happened";

pub fn power_failed(e: &dyn std::fmt::Display) -> String {
    format!("Power: {e}")
}

pub fn wifi_connected(ssid: &str) -> String {
    format!("Connected to {ssid}")
}

pub fn bt_connected(n: usize) -> String {
    format!("{n} connected")
}
