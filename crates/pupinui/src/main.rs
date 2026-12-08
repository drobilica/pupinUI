//! pupinUI, the pupinOS home screen. GPL-3.0-or-later.

mod adb;
mod bt_link;
mod app;
mod clock;
mod cmd;
mod ctl;
#[cfg(target_os = "linux")]
mod control;
#[cfg(target_os = "linux")]
mod device;
mod display_link;
mod history;
mod home;
mod jobs;
mod megalink;
#[cfg(target_os = "linux")]
mod pairing;
mod power_link;
mod probes;
mod registry;
mod selftest;
mod settings;
#[cfg(feature = "sim")]
mod sim;
mod sound_link;
mod ssh;
mod status;
mod term;
mod text;
mod updates;
mod wifi_link;

pub const BRIDGE_PORT: u16 = 7879;
pub const BRIDGE_MAGIC: &str = "pupinui";

const USAGE: &str = "usage: pupinui [device | sim | ctl <host> <steps...> | version]";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let result: Result<(), String> = match args.get(1).map(String::as_str) {
        Some("ctl") => ctl::run(&args[2..]).map_err(|e| e.to_string()),
        Some("version") => {
            println!("pupinui {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        #[cfg(target_os = "linux")]
        Some("device") => device::run().map_err(|e| e.to_string()),
        #[cfg(all(target_os = "linux", not(feature = "sim")))]
        None => device::run().map_err(|e| e.to_string()),
        #[cfg(feature = "sim")]
        None | Some("sim") => sim::run(),
        _ => Err(USAGE.into()),
    };
    if let Err(e) = result {
        eprintln!("pupinui: {e}");
        std::process::exit(1);
    }
}
