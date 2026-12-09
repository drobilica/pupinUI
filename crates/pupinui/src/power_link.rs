//! pupinUI as a client of the power engine: the battery, its alarms, power off and reboot.

use crate::app::Power;
use pupin_engine::{EngineLink, LinkNews};
use prost::Message;
use pupin_engine::api::power::{self as api, Event, Get, Happened, Op, PowerOff, Reboot, State};
use std::os::fd::RawFd;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const SAMPLE_EVERY: Duration = Duration::from_secs(crate::history::SAMPLE_GAP);

/// What the app learns from the engine.
#[derive(Debug, PartialEq)]
pub enum PowerNews {
    /// The state on a new link: whatever the old one was waiting for is off.
    Reconnected(State),
    State(State),
    Unreachable,
    ShutdownFailed(String),
}

pub struct PowerLink {
    link: EngineLink,
    sample_at: Instant,
}

impl PowerLink {
    /// Connects at once; the first news is the current state.
    pub fn open(now: Instant) -> (PowerLink, Vec<PowerNews>) {
        PowerLink::open_at(pupin_engine::socket_path(api::NAME), now)
    }

    fn open_at(socket: PathBuf, now: Instant) -> (PowerLink, Vec<PowerNews>) {
        let (link, news) = EngineLink::open(api::NAME, socket, api::call(Op::Get(Get {})), now);
        (PowerLink { link, sample_at: now + SAMPLE_EVERY }, from_link(news))
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.link.fd()
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.link.retry_at().or_else(|| self.fd().map(|_| self.sample_at))
    }

    pub fn poll(&mut self, now: Instant) -> Vec<PowerNews> {
        if now >= self.sample_at {
            self.sample_at = now + SAMPLE_EVERY;
            if self.fd().is_some() {
                let mut news = self.link.call(api::call(Op::Get(Get {})), false, now);
                news.retain(|n| !matches!(n, LinkNews::Failed(_)));
                return from_link(news);
            }
        }
        from_link(self.link.poll(now))
    }

    /// Asks for a power off or reboot; a failure comes back as [`PowerNews::ShutdownFailed`].
    pub fn request(&mut self, power: Power, now: Instant) -> Vec<PowerNews> {
        let op = match power {
            Power::Off => Op::PowerOff(PowerOff {}),
            Power::Reboot => Op::Reboot(Reboot {}),
        };
        from_link(self.link.call(api::call(op), true, now))
    }
}

fn from_link(news: Vec<LinkNews>) -> Vec<PowerNews> {
    news.into_iter()
        .filter_map(|n| match n {
            LinkNews::Connected(reply) => State::decode(reply.as_slice()).ok().map(PowerNews::Reconnected),
            LinkNews::Event(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::State(s) => Some(PowerNews::State(s)),
                Happened::ShutdownFailed(why) => Some(PowerNews::ShutdownFailed(why)),
            },
            LinkNews::BeforeReply(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::ShutdownFailed(why) => Some(PowerNews::ShutdownFailed(why)),
                Happened::State(_) => None,
            },
            LinkNews::Reply(data) => Some(match State::decode(data.as_slice()) {
                Ok(state) => PowerNews::State(state),
                Err(why) => PowerNews::ShutdownFailed(why.to_string()),
            }),
            LinkNews::Failed(why) => Some(PowerNews::ShutdownFailed(why)),
            LinkNews::Reconnecting => None,
            LinkNews::Unreachable => Some(PowerNews::Unreachable),
        })
        .collect()
}

#[cfg(test)]
mod tests;
