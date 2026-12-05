//! `pupinui ctl`: drive a running pupinUI through its debug bridge.

use pupin_gfx::bridge::Client;
use pupin_gfx::Key;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

pub const USAGE: &str = "usage: pupinui ctl <host[:port] | user@host[:port]> [--token T] <steps...>
steps:
  <key>            up down left right enter esc back help, brightness-up, screenshot, ...
                   or one character (4-8 press softkeys)
  wait:<ms>        sleep
  text             print the screen as 40x10 text ('>' marks the selection)
  shot:<file.png>  save a screenshot
The bridge listens on 127.0.0.1 only. With user@host, ctl reaches it through an SSH tunnel
and reads the token over SSH from ~/.config/pupinui/bridge-token; a bare host is connected
to directly (the simulator, or a tunnel of your own) with the local token. ctl returns once
the keys sent have been handled.";

struct Tunnel(Child);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// `ssh -L` from a free local port to the bridge on `target`, and a client through it.
fn through_ssh(target: &str, port: u16, token: &str) -> std::io::Result<(Tunnel, Client)> {
    let local = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let forward = format!("127.0.0.1:{local}:127.0.0.1:{port}");
    let ssh = Command::new("ssh")
        .args(["-N", "-o", "BatchMode=yes", "-o", "ExitOnForwardFailure=yes", "-o", "ConnectTimeout=5", "-L", &forward, target])
        .stdin(Stdio::null())
        .spawn()?;
    let mut tunnel = Tunnel(ssh);
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        match Client::connect(("127.0.0.1", local), crate::BRIDGE_MAGIC, token) {
            Ok(c) => return Ok((tunnel, c)),
            Err(e) if Instant::now() >= until || tunnel.0.try_wait()?.is_some() => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(150)),
        }
    }
}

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
        None if target.contains('@') => ssh_token(target.split(':').next().unwrap_or(target))?,
        None => std::fs::read_to_string(crate::settings::config_dir().join("bridge-token"))?.trim().to_string(),
    };
    let (host, port) = match target.rsplit_once(':') {
        Some((h, p)) => (h, p.parse().map_err(|_| std::io::Error::other(USAGE))?),
        None => (target.as_str(), crate::BRIDGE_PORT),
    };
    let (_tunnel, mut c) = if host.contains('@') {
        let (t, c) = through_ssh(host, port, &token)?;
        (Some(t), c)
    } else {
        (None, Client::connect((host, port), crate::BRIDGE_MAGIC, &token)?)
    };
    for step in steps {
        let (verb, arg) = step.split_once(':').unwrap_or((step, ""));
        match verb {
            "wait" => std::thread::sleep(Duration::from_millis(arg.parse().unwrap_or(0))),
            "text" => println!("{}\n{}", c.text()?, "-".repeat(40)),
            "shot" => {
                pupin_gfx::image::save_png(&c.shot()?, std::path::Path::new(arg))?;
                println!("saved {arg}");
            }
            _ => c.key(Key::parse(step).ok_or_else(|| std::io::Error::other(format!("unknown step {step:?}\n{USAGE}")))?)?,
        }
    }
    c.text()?;
    Ok(())
}
