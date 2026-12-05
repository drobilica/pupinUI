//! pupinUI as a client of the power engine: the battery, its alarms, power off and reboot.
//! A lost link is retried at once, then every few seconds; the battery reads as unknown
//! meanwhile.

use crate::app::Power;
use prost::Message;
use pupin_engine::api::power::{self as api, Event, Get, Happened, Op, PowerOff, Reboot, State};
use pupin_engine::{CallError, Client, EngineEvent};
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const CALL_WAIT: Duration = Duration::from_secs(1);
const RETRY_AFTER: Duration = Duration::from_secs(5);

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
    socket: PathBuf,
    client: Option<Client>,
    retry_at: Option<Instant>,
}

impl PowerLink {
    /// Connects at once; the first news is the current state.
    pub fn open(now: Instant) -> (PowerLink, Vec<PowerNews>) {
        PowerLink::open_at(pupin_engine::socket_path(api::NAME), now)
    }

    fn open_at(socket: PathBuf, now: Instant) -> (PowerLink, Vec<PowerNews>) {
        let mut link = PowerLink { socket, client: None, retry_at: None };
        let news = link.reconnect(now);
        (link, news)
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.client.as_ref().map(|c| c.as_raw_fd())
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    /// Events that arrived, or the state after a reconnect fell due.
    pub fn poll(&mut self, now: Instant) -> Vec<PowerNews> {
        let Some(client) = self.client.as_mut() else {
            return if self.retry_at.is_some_and(|t| now >= t) { self.reconnect(now) } else { Vec::new() };
        };
        match client.events_now() {
            Ok(events) => from_events(&events),
            Err(e) => self.lost(&e, now),
        }
    }

    /// Asks for a power off or reboot; a failure comes back as [`PowerNews::ShutdownFailed`].
    pub fn request(&mut self, power: Power, now: Instant) -> Vec<PowerNews> {
        let mut news = if self.client.is_none() { self.reconnect(now) } else { Vec::new() };
        let Some(client) = self.client.as_mut() else {
            news.push(PowerNews::ShutdownFailed("the power engine is not running".into()));
            return news;
        };
        let op = match power {
            Power::Off => Op::PowerOff(PowerOff {}),
            Power::Reboot => Op::Reboot(Reboot {}),
        };
        match client.call(api::NAME, api::call(op), true, CALL_WAIT) {
            Ok(_) => news.extend(client.events_now().map(|e| from_events(&e)).unwrap_or_default()),
            Err(e @ CallError::Refused(..)) => news.push(PowerNews::ShutdownFailed(e.to_string())),
            Err(e) => {
                news.extend(self.lost(&e, now));
                news.push(PowerNews::ShutdownFailed(e.to_string()));
            }
        }
        news
    }

    /// Events from before the reply to Get are older than it, so only failures among them
    /// still matter.
    fn reconnect(&mut self, now: Instant) -> Vec<PowerNews> {
        let connected = Client::at(&self.socket).map_err(CallError::from).and_then(|mut c| {
            c.watch(api::NAME, CALL_WAIT)?;
            let reply = c.call(api::NAME, api::call(Op::Get(Get {})), false, CALL_WAIT)?;
            let state = State::decode(reply.as_slice()).map_err(|e| CallError::Protocol(e.to_string()))?;
            let earlier = c.events_now()?;
            Ok((c, state, earlier))
        });
        match connected {
            Ok((c, state, earlier)) => {
                self.client = Some(c);
                self.retry_at = None;
                let mut news = vec![PowerNews::Reconnected(state)];
                news.extend(from_events(&earlier).into_iter().filter(|n| matches!(n, PowerNews::ShutdownFailed(_))));
                news
            }
            Err(_) => {
                self.retry_at = Some(now + RETRY_AFTER);
                vec![PowerNews::Unreachable]
            }
        }
    }

    /// Retries at once: the engine was most likely restarted by an upgrade.
    fn lost(&mut self, e: &CallError, now: Instant) -> Vec<PowerNews> {
        eprintln!("pupinui: power engine: {e}");
        self.client = None;
        self.reconnect(now)
    }
}

fn from_events(events: &[EngineEvent]) -> Vec<PowerNews> {
    events
        .iter()
        .filter_map(|e| match Event::decode(e.data.as_slice()).ok()?.happened? {
            Happened::State(s) => Some(PowerNews::State(s)),
            Happened::ShutdownFailed(why) => Some(PowerNews::ShutdownFailed(why)),
        })
        .collect()
}

#[cfg(test)]
mod tests;
