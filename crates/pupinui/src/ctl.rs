//! `pupinui ctl`: drive a running pupinUI through its debug bridge.

use pupin_ui::bridge::Client;
use pupin_ui::Key;
use std::time::Duration;

pub const USAGE: &str = "usage: pupinui ctl <host[:port] | user@host> [--token T] <steps...>
steps:
  <key>            up down left right enter esc back help, brightness-up, screenshot, ...
                   or one character (4-8 press softkeys)
  wait:<ms>        sleep
  text             print the screen as 40x10 text ('>' marks the selection)
  shot:<file.png>  save a screenshot
With user@host the token is read over SSH from ~/.config/pupinui/bridge-token; with a bare
host from the local config folder.";

fn ssh_token(target: &str) -> std::io::Result<String> {
    let out = std::process::Command::new("ssh")
        .args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=5", target, "cat \"${XDG_CONFIG_HOME:-$HOME/.config}/pupinui/bridge-token\""])
        .output()?;
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.len() < 16 {
        return Err(std::io::Error::other("no bridge token on the device (start pupinUI with PUPINUI_BRIDGE=1)"));
    }
    Ok(t)
}

pub fn run(args: &[String]) -> std::io::Result<()> {
    let target = args.first().filter(|a| !a.starts_with('-')).ok_or_else(|| std::io::Error::other(USAGE))?;
    let mut steps: Vec<&str> = args[1..].iter().map(String::as_str).collect();
    let mut token = None;
    if let Some(i) = steps.iter().position(|s| *s == "--token") {
        token = steps.get(i + 1).map(|t| t.to_string());
        steps.drain(i..(i + 2).min(steps.len()));
    }
    let token = match token {
        Some(t) => t,
        None if target.contains('@') => ssh_token(target)?,
        None => std::fs::read_to_string(crate::settings::config_dir().join("bridge-token"))?.trim().to_string(),
    };
    let host = target.rsplit('@').next().unwrap_or(target);
    let addr = if host.contains(':') { host.to_string() } else { format!("{host}:{}", crate::BRIDGE_PORT) };
    let mut c = Client::connect(addr.as_str(), crate::BRIDGE_MAGIC, &token)?;
    for step in steps {
        let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
        match verb {
            "wait" => std::thread::sleep(Duration::from_millis(arg.parse().unwrap_or(0))),
            "text" => println!("{}\n{}", c.text()?, "-".repeat(40)),
            "shot" => {
                pupin_ui::image::save_png(&c.shot()?, std::path::Path::new(arg))?;
                println!("saved {arg}");
            }
            _ => c.key(Key::parse(step).ok_or_else(|| std::io::Error::other(format!("unknown step {step:?}\n{USAGE}")))?)?,
        }
    }
    Ok(())
}
