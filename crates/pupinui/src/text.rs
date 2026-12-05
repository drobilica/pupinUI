//! Every string the user reads, in one place (English only).

pub const PRODUCT: &str = "pupinUI";
pub const SETTINGS: &str = "Settings";
pub const TERMINAL: &str = "Terminal";
pub const TERM_RUNNING: &str = "running";
pub const TERM_IDLE: &str = "login shell";
pub const TERM_HOME: &str = "Home";
pub const TERM_CLOSE: &str = "Close";
pub const HELP_TERM_HOME: &str = "Home; the shell keeps on";
pub const HELP_TERM_SCROLL: &str = "scroll back";
pub const HELP_TERM_TAB: &str = "Tab; hold to lock";
pub const HELP_TERM_CTRL: &str = "Ctrl, Alt + key";
pub const HELP_TERM_CLOSE: &str = "close the shell";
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
pub const WIFI_IDLE: &str = "Wi-Fi off";
pub const NOTE_WIFI_IDLE: &str = "After the screen is off this long.";
pub const PORTS: &str = "Ports";
pub const RESET: &str = "Reset";
pub const RESET_TITLE: &str = "Reset settings?";
pub const RESET_BODY: [&str; 3] = ["Home order, theme and screen go back", "to defaults. Saved Wi-Fi networks and", "Bluetooth pairings are forgotten."];
pub const RESET_DONE: &str = "Settings reset";
pub const EXT_5V: &str = "Ext 5V";
pub const GROVE_5V: &str = "Grove 5V";
pub const NOTE_PORTS: &str = "Power out for add-ons; off at boot.";

pub const POWER_OFF: &str = "Power off";
pub const REBOOT: &str = "Reboot";
pub const LOCK: &str = "Lock";
pub const UNLOCK_HINT: &str = "Press a key 3 times or hold TAB";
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

pub const HELP_MOVE: &str = "move";
pub const HELP_OPEN: &str = "open";
pub const HELP_TYPE: &str = "jump; F Z X C with Shift";
pub const HELP_POWER: &str = "lock, power menu";
pub const HELP_BACK: &str = "back";
pub const HELP_CHANGE: &str = "change value";
pub const HELP_VOLUME: &str = "volume, mute";
pub const HELP_BRIGHT: &str = "brightness";
pub const HELP_SHOT: &str = "screenshot";
pub const HELP_REORDER: &str = "rearrange";

pub fn status_coming(name: &str) -> String {
    format!("{name}: {COMING}")
}

pub fn battery_low(pct: u32) -> String {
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

pub const DEVELOPER: &str = "Developer";
pub const USB_DEBUGGING: &str = "USB debugging";
pub const APPROVED: &str = "Approved computers";
pub const COMPUTERS: &str = "Computers";
pub const STATUS: &str = "Status";
pub const ON: &str = "On";
pub const OFF: &str = "Off";
pub const ADB_WAITING: &str = "Waiting for cable";
pub const ADB_CONNECTED: &str = "Connected";
pub const ADB_NO_ANSWER: &str = "no answer from the helper";
pub const ADB_GUIDE: [&str; 3] = ["1 Slide LEFT switch OTG → USB", "2 USB hub & peripherals turn OFF", "3 Cable → top-right USB-C port"];
pub const ADB_GUIDE_DONE: [&str; 2] = ["Done? Turn off, slide the switch", "back: hub & peripherals return."];
pub const ADB_NOTE: &str = "With it left, Ethernet & USB are off.";
pub const MEGALINK: &str = "megaLink";
pub const MEGALINK_NOTE: [&str; 3] = ["Screen, keys and apps for the", "megalink tools on a computer,", "over USB debugging for now."];
pub const PROMPT_TITLE: &str = "Allow USB debugging?";
pub const ALLOW_ONCE: &str = "Allow once";
pub const ALWAYS_ALLOW: &str = "Always allow this computer";
pub const DENY: &str = "Deny";
pub const ONCE: &str = "Once";
pub const ALWAYS: &str = "Always";
pub const KEY_LABEL: &str = "Key";
pub const UNKNOWN_COMPUTER: &str = "Unknown computer";
pub const REVOKE: &str = "Revoke";
pub const REVOKE_BODY: [&str; 2] = ["It must be approved again", "the next time it connects."];
pub const NO_COMPUTERS: &str = "No approved computers.";
pub const NO_COMPUTERS_BODY: [&str; 2] = ["Choose Always allow when a", "computer asks to connect."];

pub fn adb_usb(state: &str) -> String {
    format!("USB {state}")
}

pub fn megalink_failed(e: &dyn std::fmt::Display) -> String {
    format!("megaLink: {e}")
}

pub fn adb_failed(e: &dyn std::fmt::Display) -> String {
    format!("USB debugging: {e}")
}

pub fn prompt_title(n: usize) -> String {
    if n > 1 { format!("{PROMPT_TITLE} (1/{n})") } else { PROMPT_TITLE.into() }
}

pub fn allowed(label: &str) -> String {
    format!("Allowed {label}")
}

pub fn revoke_title(label: &str) -> String {
    format!("Revoke {label}?")
}

pub fn revoked(label: &str) -> String {
    format!("Revoked {label}")
}

pub const CHECK_UPDATES: &str = "Check for updates";
pub const INSTALL_UPDATES: &str = "Install updates";
pub const REBOOT_TO_FINISH: &str = "Reboot to finish";
pub const RESTART_HOME: &str = "Restart home screen";
pub const CHECKING: &str = "Checking…";
pub const INSTALLING: &str = "Installing…";
pub const UP_TO_DATE: &str = "Up to date";
pub const NOT_CHECKED: &str = "Not checked";
pub const UPDATE_FAILED: &str = "Failed";
pub const CHECK: &str = "Check";
pub const INSTALL: &str = "Install";
pub const RESTART: &str = "Restart";
pub const UPDATES_KERNEL_NOTE: [&str; 3] = ["A new kernel runs once first; if the", "screen stays dark, the old kernel", "comes back by itself."];

pub fn updates_count(n: usize) -> String {
    if n == 1 { "1 update".into() } else { format!("{n} updates") }
}

pub fn updates_new(n: usize) -> String {
    format!("{n} new")
}

pub const NO_ANSWER: &str = "no answer";
pub const NOT_AVAILABLE: &str = "not available";
pub const VOLUME: &str = "Volume";
pub const MUTE: &str = "Mute";
pub const OUTPUT: &str = "Output";
pub const MUTED: &str = "Muted";
pub const NO_SOUND: &str = "No sound output.";
pub const SOUND_ENGINE_NA: &str = "the sound engine is not running";
pub const READING: &str = "Reading…";
pub const NOTE_SOUND: &str = "Fn+S/D volume, Fn+A mute.";
pub const VOLUME_NA: &str = "Volume: not available";

pub fn volume(pct: u32, muted: bool) -> String {
    if muted { format!("Volume {pct}% (muted)") } else { format!("Volume {pct}%") }
}

pub fn sound_failed(e: &dyn std::fmt::Display) -> String {
    format!("Sound: {e}")
}

pub fn not_available(name: &str) -> String {
    format!("{name}: {NOT_AVAILABLE}")
}

pub fn tool_missing(tool: &str) -> String {
    format!("{tool} is not installed.")
}

pub const NO_WIFI_DEVICE: &str = "no Wi-Fi device";
pub const NO_WIFI: &str = "No Wi-Fi.";
pub const NO_NETWORKS: &str = "No networks found.";
pub const WIFI_IS_OFF: &str = "Wi-Fi is off.";
pub const NOT_CONNECTED: &str = "Not connected.";
pub const CONNECTED: &str = "Connected";
pub const SCAN: &str = "Scan";
pub const CONNECT: &str = "Connect";
pub const FORGET: &str = "Forget";
pub const SCANNING: &str = "Scanning…";
pub const TURNING_ON: &str = "Turning on…";
pub const TURNING_OFF: &str = "Turning off…";
pub const PASSWORD_HINT: &str = "Enter connects, Esc cancels.";
pub const PASSWORD_WPA: &str = "8 to 63 characters, or 64 hex.";
pub const PASSWORD_WEP: &str = "5 or 13 characters, or 10/26 hex.";
pub const ENTERPRISE: &str = "802.1X";
pub const ENTERPRISE_NA: &str = "802.1X networks are not supported";
pub const FORGET_BODY: [&str; 2] = ["It needs its password again", "the next time."];
pub const HELP_ON_OFF: &str = "on/off (top row)";
pub const HELP_CONNECT: &str = "connect";
pub const HELP_SCAN_FORGET: &str = "scan or forget";
pub const HELP_TYPE_PW: &str = "type the password";
pub const HELP_DELETE: &str = "delete a character";
pub const HELP_CANCEL: &str = "cancel";

pub fn connecting(name: &str) -> String {
    format!("Connecting to {name}…")
}

pub fn password_for(ssid: &str) -> String {
    format!("Password for {ssid}")
}

pub fn forget_title(name: &str) -> String {
    format!("Forget {name}?")
}

pub fn forgot(name: &str) -> String {
    format!("Forgot {name}")
}

pub fn wifi_failed(e: &dyn std::fmt::Display) -> String {
    format!("Wi-Fi: {e}")
}

pub fn wifi_status(ssid: &str, signal: u8, ip: Option<&str>) -> String {
    match ip {
        Some(ip) => format!("{ssid}  {signal}%  {ip}"),
        None => format!("{ssid}  {signal}%"),
    }
}

pub const NO_ADAPTER: &str = "no Bluetooth adapter";
pub const NO_BLUETOOTH: &str = "No Bluetooth.";
pub const BT_IS_OFF: &str = "Bluetooth is off.";
pub const NO_DEVICES: &str = "No devices. Scan to find some.";
pub const PAIRED: &str = "Paired";
pub const NEW: &str = "New";
pub const PAIR: &str = "Pair";
pub const DISCONNECT: &str = "Disconnect";
pub const BT_FORGET_BODY: [&str; 2] = ["It must be paired again", "before it can connect."];
pub const HELP_BT_CONNECT: &str = "pair, connect or disconnect";

pub fn bt_status(paired: usize, connected: usize) -> String {
    format!("{paired} paired, {connected} connected")
}

pub fn type_passkey(code: &str) -> String {
    format!("Code {code}: on a keyboard, type it")
}

pub fn disconnected(name: &str) -> String {
    format!("Disconnected {name}")
}

pub fn bt_failed(e: &dyn std::fmt::Display) -> String {
    format!("Bluetooth: {e}")
}
pub const BT_CODE_HINT: &str = "Enter sends, Esc refuses.";

pub fn bt_confirm(code: &str) -> String {
    format!("Same code {code} on both? Yes/No")
}

pub fn bt_code_for(name: &str) -> String {
    format!("Code shown on {name}:")
}

pub const SELF_TEST: &str = "Self-test";
pub const START: &str = "Start";
pub const PASS: &str = "Pass";
pub const FAIL: &str = "Fail";
pub const AGAIN: &str = "Again";
pub const YES: &str = "Yes";
pub const NO: &str = "No";
pub const SKIP: &str = "Skip";
pub const ST_INTRO: &str = "Check the hardware, step by step.";
pub const ST_INTRO_BODY: [&str; 4] = ["Screen, keys, battery, sound, IR,", "Wi-Fi, Bluetooth and the Cap. Esc", "stops. Results are saved in", "~/.local/state/pupinui/selftest.txt"];
pub const ST_SCREEN_ASK: &str = "Did each colour fill the screen?";
pub const ST_SCREEN_BODY: [&str; 2] = ["Red, green, blue and white, evenly,", "with no dead or stuck pixels."];
pub const ST_KEYS_HINT: &str = "Press every key. Esc twice: give up";
pub const ST_SOUND_ASK: &str = "Did you hear a tone?";
pub const ST_PLAYING: &str = "Playing a tone on the speaker…";
pub const ST_PLAYED: &str = "A short tone played on the speaker.";
pub const ST_IR_TITLE: &str = "IR: send a code and listen for it.";
pub const ST_IR_BODY: [&str; 3] = ["Hold a hand or white card 2-5 cm", "over the IR window, then Start.", "The receiver faces another way."];
pub const ST_CHECKING: &str = "Checking IR…";
pub const ST_STOPPED: &str = "stopped";
pub const ST_SKIPPED: &str = "skipped by the user";
pub const ST_NO_PLAYER: &str = "pw-play is not installed";
pub const ST_NO_HW: &str = "not available here";

pub fn st_keys(n: usize, total: usize) -> String {
    format!("Keys {n}/{total}")
}

pub fn st_saved(path: &std::path::Path) -> String {
    format!("Saved {}", path.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())
}

pub fn st_save_failed(e: &dyn std::fmt::Display) -> String {
    format!("Self-test not saved: {e}")
}

pub fn st_play_failed(e: &str) -> String {
    format!("Could not play: {e}")
}

pub fn st_volume(pct: u32, muted: bool) -> String {
    if muted { format!("volume {pct}%, muted") } else { format!("volume {pct}%") }
}
