//! pupinUI as a client of the Wi-Fi engine: networks in range, connecting, forgetting, the
//! radio and its idle-off time.

use pupin_engine::{EngineLink, LinkNews};
use prost::Message;
use pupin_engine::api::wifi::{self as api, Done, Event, Get, Happened, Op, State};
use std::os::fd::RawFd;
use std::time::Instant;

#[derive(Debug, PartialEq)]
pub enum WifiNews {
    State(State),
    /// A job finished, asked for here or by anyone else.
    Done(Done),
    /// The engine refused a call, e.g. busy or a password it cannot take.
    Failed(String),
    Unreachable,
}

pub struct WifiLink(EngineLink);

impl WifiLink {
    /// Connects at once; the first news is the state the engine has.
    pub fn open(now: Instant) -> (WifiLink, Vec<WifiNews>) {
        let (link, news) = EngineLink::open(api::NAME, pupin_engine::socket_path(api::NAME), api::call(Op::Get(Get {})), now);
        (WifiLink(link), from_link(news))
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.0.fd()
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.0.retry_at()
    }

    pub fn poll(&mut self, now: Instant) -> Vec<WifiNews> {
        from_link(self.0.poll(now))
    }

    pub fn call(&mut self, op: Op, now: Instant) -> Vec<WifiNews> {
        let control = api::needs_control(&api::call(op.clone()));
        from_link(self.0.call(api::call(op), control, now))
    }
}

fn from_link(news: Vec<LinkNews>) -> Vec<WifiNews> {
    news.into_iter()
        .filter_map(|n| match n {
            LinkNews::Connected(reply) => State::decode(reply.as_slice()).ok().map(WifiNews::State),
            LinkNews::Event(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::State(s) => Some(WifiNews::State(s)),
                Happened::Done(d) => Some(WifiNews::Done(d)),
            },
            LinkNews::BeforeReply(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::Done(d) => Some(WifiNews::Done(d)),
                Happened::State(_) => None,
            },
            LinkNews::Reply(data) => Some(match State::decode(data.as_slice()) {
                Ok(state) => WifiNews::State(state),
                Err(why) => WifiNews::Failed(why.to_string()),
            }),
            LinkNews::Failed(why) => Some(WifiNews::Failed(why)),
            LinkNews::Reconnecting => None,
            LinkNews::Unreachable => Some(WifiNews::Unreachable),
        })
        .collect()
}

/// A Wi-Fi engine in memory that answers every call at once, for the simulator and tests.
/// "wrongpass" is a wrong password; others are right.
#[cfg(any(test, feature = "sim"))]
pub struct FakeWifi {
    pub radio: bool,
    /// Everything in range, shown while the radio is on.
    pub networks: Vec<api::Network>,
    pub idle_off_s: u32,
    pub connects: Vec<(String, Option<String>)>,
    pub forgot: Vec<String>,
    pub scans: usize,
    /// Reads fail with this, as when NetworkManager is down.
    pub fail_read: Option<String>,
}

#[cfg(any(test, feature = "sim"))]
impl Default for FakeWifi {
    fn default() -> Self {
        let net = |ssid: &str, signal, secure, active, saved| api::Network { ssid: ssid.into(), signal, secure, active, saved, ..api::Network::default() };
        FakeWifi {
            radio: true,
            networks: vec![net("home-ap", 70, true, true, true), net("Office", 55, true, false, true), net("Neighbour", 82, true, false, false), net("Cafe: Free", 40, false, false, false)],
            idle_off_s: 1800,
            connects: Vec::new(),
            forgot: Vec::new(),
            scans: 0,
            fail_read: None,
        }
    }
}

#[cfg(any(test, feature = "sim"))]
impl FakeWifi {
    pub fn state(&self) -> State {
        let networks = if self.radio { self.networks.clone() } else { Vec::new() };
        let connected = networks.iter().find(|n| n.active).map(|n| n.ssid.clone()).unwrap_or_default();
        let ip = if connected.is_empty() { String::new() } else { "192.168.1.23".into() };
        State { present: true, radio: self.radio, ready: self.radio, device: "wlan0".into(), connected, ip, idle_off_s: self.idle_off_s, networks, ..State::default() }
    }

    pub fn call(&mut self, op: Op) -> Vec<WifiNews> {
        use api::Job;
        let (job, ssid, result) = match op {
            Op::Get(_) | Op::Refresh(_) => (Job::Reading, String::new(), Ok(())),
            Op::Scan(_) => {
                self.scans += 1;
                (Job::Scanning, String::new(), Ok(()))
            }
            Op::SetRadio(r) => {
                self.radio = r.on;
                (if r.on { Job::TurningOn } else { Job::TurningOff }, String::new(), Ok(()))
            }
            Op::Connect(c) => {
                self.connects.push((c.ssid.clone(), c.password.clone()));
                let result = match self.networks.iter().position(|n| n.ssid == c.ssid) {
                    Some(_) if c.password.as_deref() == Some("wrongpass") => Err("Secrets were required, but not provided.".to_string()),
                    Some(i) => {
                        self.networks.iter_mut().for_each(|n| n.active = false);
                        self.networks[i].active = true;
                        self.networks[i].saved = true;
                        Ok(())
                    }
                    None => Err(format!("No network with SSID '{}' found.", c.ssid)),
                };
                (Job::Connecting, c.ssid, result)
            }
            Op::Forget(f) => {
                self.forgot.push(f.ssid.clone());
                for n in self.networks.iter_mut().filter(|n| n.ssid == f.ssid) {
                    n.saved = false;
                    n.active = false;
                }
                (Job::Forgetting, f.ssid, Ok(()))
            }
            Op::SetIdleOff(s) => {
                self.idle_off_s = s.seconds;
                return vec![WifiNews::State(self.state())];
            }
            Op::Reset(_) => {
                self.forgot.push("all".into());
                self.networks.iter_mut().for_each(|n| (n.saved, n.active) = (false, false));
                self.idle_off_s = 1800;
                (Job::Resetting, String::new(), Ok(()))
            }
        };
        if let Some(e) = &self.fail_read {
            return vec![WifiNews::Done(Done { job: job as i32, ssid, error: e.clone() })];
        }
        vec![WifiNews::State(self.state()), WifiNews::Done(Done { job: job as i32, ssid, error: result.err().unwrap_or_default() })]
    }
}
