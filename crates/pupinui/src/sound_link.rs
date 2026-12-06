//! pupinUI as a client of the sound engine: the default output's volume and mute.

use pupin_engine::{EngineLink, LinkNews};
use prost::Message;
use pupin_engine::api::sound::{self as api, Done, Event, Get, Happened, Op, State};
use std::os::fd::RawFd;
use std::time::Instant;

#[derive(Debug, PartialEq)]
pub enum SoundNews {
    State(State),
    /// A change or read this or another client asked for finished.
    Done(Done),
    /// The engine refused a call, e.g. busy.
    Failed(String),
    Unreachable,
}

pub struct SoundLink(EngineLink);

impl SoundLink {
    /// Connects at once; the first news is the state the engine has.
    pub fn open(now: Instant) -> (SoundLink, Vec<SoundNews>) {
        let (link, news) = EngineLink::open(api::NAME, pupin_engine::socket_path(api::NAME), api::call(Op::Get(Get {})), now);
        (SoundLink(link), from_link(news))
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.0.fd()
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.0.retry_at()
    }

    pub fn poll(&mut self, now: Instant) -> Vec<SoundNews> {
        from_link(self.0.poll(now))
    }

    pub fn call(&mut self, op: Op, now: Instant) -> Vec<SoundNews> {
        let call = api::call(op);
        let control = api::needs_control(&call);
        from_link(self.0.call(call, control, now))
    }
}

fn from_link(news: Vec<LinkNews>) -> Vec<SoundNews> {
    news.into_iter()
        .filter_map(|n| match n {
            LinkNews::Connected(reply) => State::decode(reply.as_slice()).ok().map(SoundNews::State),
            LinkNews::Event(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::State(s) => Some(SoundNews::State(s)),
                Happened::Done(d) => Some(SoundNews::Done(d)),
            },
            LinkNews::BeforeReply(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::Done(d) => Some(SoundNews::Done(d)),
                Happened::State(_) => None,
            },
            LinkNews::Reply(data) => Some(match State::decode(data.as_slice()) {
                Ok(state) => SoundNews::State(state),
                Err(why) => SoundNews::Failed(why.to_string()),
            }),
            LinkNews::Failed(why) => Some(SoundNews::Failed(why)),
            LinkNews::Reconnecting => None,
            LinkNews::Unreachable => Some(SoundNews::Unreachable),
        })
        .collect()
}

/// A sound engine in memory that answers every call at once, for the simulator and tests.
#[cfg(any(test, feature = "sim"))]
pub struct FakeSound {
    pub state: State,
    pub calls: Vec<String>,
}

#[cfg(any(test, feature = "sim"))]
impl Default for FakeSound {
    fn default() -> Self {
        FakeSound { state: State { available: true, volume: 60, output: "Built-in Audio Speaker".into(), ..State::default() }, calls: Vec::new() }
    }
}

#[cfg(any(test, feature = "sim"))]
impl FakeSound {
    pub fn call(&mut self, op: Op) -> Vec<SoundNews> {
        use api::Mute;
        let s = &mut self.state;
        match op {
            Op::Get(_) => {}
            Op::SetVolume(v) => {
                self.calls.push(format!("volume {}", v.pct));
                s.volume = v.pct;
            }
            Op::Step(st) => {
                self.calls.push(format!("step {}", st.up));
                s.volume = if st.up { (s.volume + 5).min(100) } else { s.volume.saturating_sub(5) };
            }
            Op::SetMute(m) => {
                self.calls.push(format!("mute {:?}", m.mode()));
                s.muted = match m.mode() {
                    Mute::Off => false,
                    Mute::On => true,
                    Mute::Toggle => !s.muted,
                };
            }
        }
        vec![SoundNews::State(self.state.clone()), SoundNews::Done(Done { error: String::new() })]
    }
}
