//! A link from pupinUI to one engine: watches it, reconnects at once when it is lost, then
//! every few seconds. The typed links (power, display) are built on it.

use pupin_engine::{CallError, Client};
use std::os::fd::{AsRawFd, RawFd};
use std::path::PathBuf;
use std::time::{Duration, Instant};

const CALL_WAIT: Duration = Duration::from_secs(1);
const RETRY_AFTER: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq)]
pub enum LinkNews {
    /// A new link, with the engine's answer to the `get` call made on it.
    Connected(Vec<u8>),
    Event(Vec<u8>),
    /// An event that came in with the reply to a call of ours, so the reply is newer.
    WithReply(Vec<u8>),
    Unreachable,
}

pub struct EngineLink {
    engine: &'static str,
    socket: PathBuf,
    get: Vec<u8>,
    client: Option<Client>,
    retry_at: Option<Instant>,
}

impl EngineLink {
    /// Connects at once; `get` is the call that reads the engine's state on every connect.
    pub fn open(engine: &'static str, socket: PathBuf, get: Vec<u8>, now: Instant) -> (EngineLink, Vec<LinkNews>) {
        let mut link = EngineLink { engine, socket, get, client: None, retry_at: None };
        let news = link.reconnect(now);
        (link, news)
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.client.as_ref().map(|c| c.as_raw_fd())
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.retry_at
    }

    pub fn is_up(&self) -> bool {
        self.client.is_some()
    }

    /// Events that arrived, or the state after a reconnect fell due.
    pub fn poll(&mut self, now: Instant) -> Vec<LinkNews> {
        let Some(client) = self.client.as_mut() else {
            return if self.retry_at.is_some_and(|t| now >= t) { self.reconnect(now) } else { Vec::new() };
        };
        match client.events_now() {
            Ok(events) => events.into_iter().map(|e| LinkNews::Event(e.data)).collect(),
            Err(e) => self.lost(&e, now),
        }
    }

    /// Calls the engine, reconnecting first when needed.
    pub fn call(&mut self, data: Vec<u8>, control: bool, now: Instant) -> (Vec<LinkNews>, Result<Vec<u8>, String>) {
        let mut news = if self.client.is_none() { self.reconnect(now) } else { Vec::new() };
        let Some(client) = self.client.as_mut() else {
            return (news, Err(format!("the {} engine is not running", self.engine)));
        };
        match client.call(self.engine, data, control, CALL_WAIT) {
            Ok(reply) => {
                news.extend(client.events_now().unwrap_or_default().into_iter().map(|e| LinkNews::WithReply(e.data)));
                (news, Ok(reply))
            }
            Err(e @ CallError::Refused(..)) => (news, Err(e.to_string())),
            Err(e) => {
                news.extend(self.lost(&e, now));
                (news, Err(e.to_string()))
            }
        }
    }

    fn reconnect(&mut self, now: Instant) -> Vec<LinkNews> {
        let connected = Client::at(&self.socket).map_err(CallError::from).and_then(|mut c| {
            c.watch(self.engine, CALL_WAIT)?;
            let reply = c.call(self.engine, self.get.clone(), false, CALL_WAIT)?;
            c.events_now()?;
            Ok((c, reply))
        });
        match connected {
            Ok((c, reply)) => {
                self.client = Some(c);
                self.retry_at = None;
                vec![LinkNews::Connected(reply)]
            }
            Err(_) => {
                self.retry_at = Some(now + RETRY_AFTER);
                vec![LinkNews::Unreachable]
            }
        }
    }

    /// Retries at once: the engine was most likely restarted by an upgrade.
    fn lost(&mut self, e: &CallError, now: Instant) -> Vec<LinkNews> {
        eprintln!("pupinui: {} engine: {e}", self.engine);
        self.client = None;
        self.reconnect(now)
    }
}
