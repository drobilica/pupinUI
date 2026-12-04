//! Output volume through PipeWire's `wpctl`.

use crate::cmd::Tool;
use crate::jobs::{Wake, Worker};
use std::io;
use std::time::Duration;

const SINK: &str = "@DEFAULT_AUDIO_SINK@";
const WAIT: Duration = Duration::from_secs(5);
pub const STEP: &str = "5%";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub pct: u8,
    pub muted: bool,
    pub output: String,
}

pub trait Sound: Send {
    fn read(&self) -> io::Result<State>;
    fn step(&self, up: bool) -> io::Result<()>;
    fn toggle_mute(&self) -> io::Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Act {
    Read,
    Step(bool),
    Mute,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ask {
    pub act: Act,
    /// Show the result as a toast: the request came from a volume key.
    pub toast: bool,
}

#[derive(Debug)]
pub struct Reply {
    pub ask: Ask,
    pub state: Result<State, String>,
}

pub fn worker(s: Box<dyn Sound>, wake: Wake) -> Worker<Ask, Reply> {
    Worker::start(wake, move |ask: Ask, post: &dyn Fn(Reply)| {
        let done = match ask.act {
            Act::Read => Ok(()),
            Act::Step(up) => s.step(up),
            Act::Mute => s.toggle_mute(),
        };
        post(Reply { ask, state: done.and_then(|()| s.read()).map_err(|e| e.to_string()) });
    })
}

/// `wpctl get-volume` output: `Volume: 0.40`, with ` [MUTED]` when muted.
pub fn parse_volume(text: &str) -> Option<(u8, bool)> {
    let line = text.lines().find_map(|l| l.trim().strip_prefix("Volume:"))?;
    let v: f32 = line.split_whitespace().next()?.parse().ok()?;
    Some(((v * 100.0).round().clamp(0.0, 255.0) as u8, line.contains("[MUTED]")))
}

/// The sink's name from `wpctl inspect`: its description, else its nick or node name.
pub fn parse_output(text: &str) -> String {
    let prop = |key: &str| {
        text.lines().find_map(|l| {
            let (k, v) = l.trim().trim_start_matches('*').trim().split_once(" = ")?;
            (k == key).then(|| v.trim().trim_matches('"').to_string())
        })
    };
    prop("node.description").or_else(|| prop("node.nick")).or_else(|| prop("node.name")).unwrap_or_default()
}

/// `$PUPINUI_WPCTL` as it is, else `wpctl` from PATH.
pub fn find() -> Option<Tool> {
    Tool::find("PUPINUI_WPCTL", "wpctl")
}

impl Sound for Tool {
    fn read(&self) -> io::Result<State> {
        let (pct, muted) = parse_volume(&self.run(&["get-volume", SINK], WAIT)?).ok_or_else(|| io::Error::other(crate::text::NO_OUTPUT))?;
        let output = self.run(&["inspect", SINK], WAIT).map(|t| parse_output(&t)).unwrap_or_default();
        Ok(State { pct, muted, output })
    }
    fn step(&self, up: bool) -> io::Result<()> {
        let step = format!("{STEP}{}", if up { '+' } else { '-' });
        self.run(&["set-volume", "-l", "1.0", SINK, &step], WAIT).map(drop)
    }
    fn toggle_mute(&self) -> io::Result<()> {
        self.run(&["set-mute", SINK, "toggle"], WAIT).map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_and_output_parse() {
        assert_eq!(parse_volume("Volume: 0.40\n"), Some((40, false)));
        assert_eq!(parse_volume("Volume: 1.00 [MUTED]\n"), Some((100, true)));
        assert_eq!(parse_volume("Node '9' not found\n"), None);
        let inspect = "id 65, type PipeWire:Interface:Node\n    alsa.card = \"0\"\n  * node.description = \"Built-in Audio Digital Stereo (HDMI)\"\n  * node.name = \"alsa_output.hdmi\"\n";
        assert_eq!(parse_output(inspect), "Built-in Audio Digital Stereo (HDMI)");
        assert_eq!(parse_output("  * node.name = \"bluez_output.AA\"\n"), "bluez_output.AA");
    }

    #[test]
    fn the_fake_wpctl_keeps_its_state() {
        let dir = std::env::temp_dir().join(format!("pupinui-fake-wpctl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples/fake-wpctl");
        let t = Tool::at("env");
        let w = |args: &[&str]| {
            let mut a = vec![format!("PUPINUI_FAKE_WPCTL={}", dir.display()), script.display().to_string()];
            a.extend(args.iter().map(|s| s.to_string()));
            t.run(&a.iter().map(String::as_str).collect::<Vec<_>>(), WAIT).unwrap()
        };
        assert_eq!(parse_volume(&w(&["get-volume", SINK])), Some((60, false)));
        w(&["set-volume", "-l", "1.0", SINK, "5%+"]);
        w(&["set-mute", SINK, "toggle"]);
        assert_eq!(parse_volume(&w(&["get-volume", SINK])), Some((65, true)));
        for _ in 0..10 {
            w(&["set-volume", "-l", "1.0", SINK, "5%+"]);
        }
        assert_eq!(parse_volume(&w(&["get-volume", SINK])), Some((100, true)), "capped by -l 1.0");
        assert_eq!(parse_output(&w(&["inspect", SINK])), "Built-in Audio Speaker");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
