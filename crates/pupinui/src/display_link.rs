//! pupinUI as a client of the display engine: brightness, the screen-off time, the system
//! theme, and the light it asks for as the device goes idle.

use pupin_engine::{EngineLink, LinkNews};
use prost::Message;
use pupin_engine::api::display::{self as api, Get, Light, Op, SetBrightness, SetLight, SetScreenOff, SetTheme, State};
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::Instant;

#[derive(Debug, PartialEq)]
pub enum DisplayNews {
    /// The engine's state on a new link or in answer to a call of ours.
    Settled(State),
    /// Someone else changed it, e.g. `megalink display theme Instrument`.
    Changed(State),
    Failed(String),
    Unreachable,
}

/// The display settings as pupinUI shows them; the engine keeps them.
#[derive(Clone, Debug, PartialEq)]
pub struct DisplaySettings {
    pub theme: usize,
    pub brightness: u8,
    /// Idle seconds before the screen dims (it goes off 10 s later); 0 is never.
    pub screen_off: u32,
}

impl Default for DisplaySettings {
    fn default() -> Self {
        DisplaySettings { theme: pupin_gfx::theme::by_name(pupin_gfx::theme::DEFAULT).unwrap_or(0), brightness: 60, screen_off: 60 }
    }
}

impl DisplaySettings {
    pub fn adopt(&mut self, s: &State) {
        self.theme = pupin_gfx::theme::by_name(&s.theme).unwrap_or(self.theme);
        self.brightness = s.brightness.min(100) as u8;
        self.screen_off = s.screen_off_s;
    }

    /// The calls that set the engine to these settings.
    pub fn ops(&self) -> [Op; 3] {
        [
            Op::SetTheme(SetTheme { name: pupin_gfx::THEMES[self.theme].name.into() }),
            Op::SetBrightness(SetBrightness { pct: self.brightness.into() }),
            Op::SetScreenOff(SetScreenOff { seconds: self.screen_off }),
        ]
    }

    /// Takes the change a call asks for, before the engine answers.
    pub fn apply(&mut self, op: &Op) {
        match op {
            Op::SetTheme(t) => self.theme = pupin_gfx::theme::by_name(&t.name).unwrap_or(self.theme),
            Op::SetBrightness(b) => self.brightness = crate::settings::clamp_brightness(b.pct.min(100) as u8),
            Op::SetScreenOff(s) => self.screen_off = s.seconds,
            Op::Get(_) | Op::SetLight(_) => {}
        }
    }
}

pub struct DisplayLink {
    link: EngineLink,
    /// The light the engine has; unknown after a connect, so the next `show` sends it.
    light: Option<Light>,
}

impl DisplayLink {
    /// Connects at once; the first news is the current state.
    pub fn open(now: Instant) -> (DisplayLink, Vec<DisplayNews>) {
        DisplayLink::open_at(pupin_engine::socket_path(api::NAME), now)
    }

    fn open_at(socket: PathBuf, now: Instant) -> (DisplayLink, Vec<DisplayNews>) {
        let (link, news) = EngineLink::open(api::NAME, socket, api::call(Op::Get(Get {})), now);
        let mut display = DisplayLink { link, light: None };
        let news = display.read(news, false);
        (display, news)
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.link.fd()
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.link.retry_at()
    }

    pub fn poll(&mut self, now: Instant) -> Vec<DisplayNews> {
        let news = self.link.poll(now);
        self.read(news, false)
    }

    /// Asks for `light` unless the engine has it already or is unreachable.
    pub fn show(&mut self, light: Light, now: Instant) -> Vec<DisplayNews> {
        if self.light == Some(light) || !self.link.is_up() {
            return Vec::new();
        }
        let mut news = self.call(Op::SetLight(SetLight { light: light as i32 }), now);
        news.retain(|n| match n {
            DisplayNews::Failed(why) => {
                eprintln!("pupinui: display light: {why}");
                false
            }
            _ => true,
        });
        news
    }

    /// Another program may have set the backlight: the next `show` sends the light again.
    pub fn forget(&mut self) {
        self.light = None;
    }

    /// A light that differs in the reply to another call was set by someone else meanwhile.
    pub fn call(&mut self, op: Op, now: Instant) -> Vec<DisplayNews> {
        let sets_light = matches!(op, Op::SetLight(_));
        let news = self.link.call(api::call(op), true, now);
        self.read(news, sets_light)
    }

    fn read(&mut self, news: Vec<LinkNews>, sets_light: bool) -> Vec<DisplayNews> {
        news.into_iter()
            .filter_map(|n| match n {
                LinkNews::Connected(reply) => {
                    self.light = None;
                    State::decode(reply.as_slice()).ok().map(DisplayNews::Settled)
                }
                LinkNews::Event(data) => State::decode(data.as_slice()).ok().map(|s| {
                    self.light = Some(s.light());
                    DisplayNews::Changed(s)
                }),
                LinkNews::Reply(reply) => Some(match State::decode(reply.as_slice()) {
                    Ok(state) => {
                        let moved = !sets_light && self.light.is_some_and(|l| l != state.light());
                        self.light = Some(state.light());
                        if moved { DisplayNews::Changed(state) } else { DisplayNews::Settled(state) }
                    }
                    Err(why) => DisplayNews::Failed(why.to_string()),
                }),
                LinkNews::Failed(why) => Some(DisplayNews::Failed(why)),
                LinkNews::BeforeReply(_) | LinkNews::Reconnecting => None,
                LinkNews::Unreachable => {
                    self.light = None;
                    Some(DisplayNews::Unreachable)
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests;
