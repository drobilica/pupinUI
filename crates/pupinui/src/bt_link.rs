//! pupinUI as a client of the Bluetooth engine: devices, pairing with its code prompts,
//! connecting, forgetting and the radio.

use pupin_engine::{EngineLink, LinkNews};
use prost::Message;
use pupin_engine::api::bluetooth::{self as api, Done, Event, Get, Happened, Op, State};
use std::os::fd::RawFd;
use std::time::Instant;

#[derive(Debug, PartialEq)]
pub enum BtNews {
    State(State),
    /// A job finished, asked for here or by anyone else.
    Done(Done),
    /// The engine refused a call, e.g. busy or nothing to answer.
    Failed(String),
    Unreachable,
}

pub struct BtLink(EngineLink);

impl BtLink {
    /// Connects at once; the first news is the state the engine has.
    pub fn open(now: Instant) -> (BtLink, Vec<BtNews>) {
        let (link, news) = EngineLink::open(api::NAME, pupin_engine::socket_path(api::NAME), api::call(Op::Get(Get {})), now);
        (BtLink(link), from_link(news))
    }

    pub fn fd(&self) -> Option<RawFd> {
        self.0.fd()
    }

    pub fn retry_at(&self) -> Option<Instant> {
        self.0.retry_at()
    }

    pub fn poll(&mut self, now: Instant) -> Vec<BtNews> {
        from_link(self.0.poll(now))
    }

    pub fn call(&mut self, op: Op, now: Instant) -> Vec<BtNews> {
        let call = api::call(op);
        let control = api::needs_control(&call);
        from_link(self.0.call(call, control, now))
    }
}

fn from_link(news: Vec<LinkNews>) -> Vec<BtNews> {
    news.into_iter()
        .filter_map(|n| match n {
            LinkNews::Connected(reply) => State::decode(reply.as_slice()).ok().map(BtNews::State),
            LinkNews::Event(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::State(s) => Some(BtNews::State(s)),
                Happened::Done(d) => Some(BtNews::Done(d)),
                Happened::Tracker(_) | Happened::Signal(_) => None,
            },
            LinkNews::BeforeReply(data) => match Event::decode(data.as_slice()).ok()?.happened? {
                Happened::Done(d) => Some(BtNews::Done(d)),
                Happened::Tracker(_) | Happened::Signal(_) => None,
                Happened::State(_) => None,
            },
            LinkNews::Reply(data) => Some(match State::decode(data.as_slice()) {
                Ok(state) => BtNews::State(state),
                Err(why) => BtNews::Failed(why.to_string()),
            }),
            LinkNews::Failed(why) => Some(BtNews::Failed(why)),
            LinkNews::Reconnecting => None,
            LinkNews::Unreachable => Some(BtNews::Unreachable),
        })
        .collect()
}

/// A Bluetooth engine in memory, for the simulator and tests. Each device in range pairs with
/// a different prompt; a pairing waits for its answer as the engine's does.
#[cfg(any(test, feature = "sim"))]
pub struct FakeBt {
    pub radio: bool,
    /// Everything in range; unpaired ones are listed after a scan.
    pub devices: Vec<api::Device>,
    pub scanned: bool,
    pub calls: Vec<String>,
    /// The pairing waiting for an answer.
    pub pairing: Option<String>,
    prompt: Option<api::Prompt>,
}

#[cfg(any(test, feature = "sim"))]
impl Default for FakeBt {
    fn default() -> Self {
        let dev = |address: &str, name: &str, paired| api::Device { address: address.into(), name: name.into(), paired, ..api::Device::default() };
        FakeBt {
            radio: true,
            devices: vec![
                dev(FakeBt::BUDS, "Earbuds Pro", true),
                dev(FakeBt::KEYBOARD, "Travel Keyboard", false),
                dev(FakeBt::SPEAKER, "Kitchen Speaker", false),
                dev(FakeBt::REMOTE, "TV Remote", false),
                dev("7F:B9:1B:9C:02:6B", "", false),
            ],
            scanned: false,
            calls: Vec::new(),
            pairing: None,
            prompt: None,
        }
    }
}

#[cfg(any(test, feature = "sim"))]
impl FakeBt {
    pub const BUDS: &str = "F4:93:9F:5D:E0:45";
    /// Shows a code to type on it.
    pub const KEYBOARD: &str = "C8:2A:DD:10:77:3E";
    /// Asks whether the codes match.
    pub const SPEAKER: &str = "5C:F3:70:11:22:33";
    /// Asks for its passkey to be typed here.
    pub const REMOTE: &str = "A4:C1:38:44:55:66";

    pub fn state(&self) -> State {
        let listed = |d: &&api::Device| self.radio && (d.paired || self.scanned);
        let (job, job_address) = match &self.pairing {
            Some(a) => (api::Job::Pairing, a.clone()),
            None => (api::Job::None, String::new()),
        };
        State {
            present: true,
            radio: self.radio,
            address: "B8:27:EB:00:00:01".into(),
            name: "cardputer".into(),
            job: job as i32,
            job_address,
            prompt: self.prompt.clone(),
            devices: self.devices.iter().filter(listed).cloned().collect(),
            ..State::default()
        }
    }

    fn device(&mut self, address: &str) -> Option<&mut api::Device> {
        self.devices.iter_mut().find(|d| d.address == address)
    }

    fn done(&self, job: api::Job, address: &str, error: &str) -> Vec<BtNews> {
        vec![BtNews::State(self.state()), BtNews::Done(Done { job: job as i32, address: address.into(), error: error.into(), ..Done::default() })]
    }

    /// The pairing ends as the other device would end it.
    pub fn finish_pairing(&mut self, error: &str) -> Vec<BtNews> {
        let Some(address) = self.pairing.take() else { return Vec::new() };
        self.prompt = None;
        if error.is_empty()
            && let Some(d) = self.device(&address)
        {
            (d.paired, d.trusted, d.connected) = (true, true, true);
        }
        self.done(api::Job::Pairing, &address, error)
    }

    pub fn call(&mut self, op: Op) -> Vec<BtNews> {
        use api::{Job, PromptKind};
        match op {
            Op::Get(_) => vec![BtNews::State(self.state())],
            Op::Scan(_) => {
                self.calls.push("scan".into());
                self.scanned = true;
                self.done(Job::Scanning, "", "")
            }
            Op::StopScan(_) => vec![BtNews::State(self.state())],
            Op::Watch(_) => self.done(Job::Watching, "", ""),
            Op::TrackerSound(t) => self.done(Job::TrackerSound, &t.address, "unsupported"),
            Op::SetRadio(r) => {
                self.radio = r.on;
                self.devices.iter_mut().for_each(|d| d.connected &= r.on);
                self.done(if r.on { Job::TurningOn } else { Job::TurningOff }, "", "")
            }
            Op::Pair(p) => {
                self.calls.push(format!("pair {}", p.address));
                let (kind, code) = match p.address.as_str() {
                    FakeBt::KEYBOARD => (PromptKind::Show, "482913"),
                    FakeBt::SPEAKER => (PromptKind::Confirm, "731904"),
                    _ => (PromptKind::EnterPasskey, ""),
                };
                let name = self.device(&p.address).map(|d| d.name.clone()).unwrap_or_default();
                self.prompt = Some(api::Prompt { address: p.address.clone(), name, kind: kind as i32, code: code.into() });
                self.pairing = Some(p.address);
                vec![BtNews::State(self.state())]
            }
            Op::Answer(a) => {
                self.calls.push(format!("answer {} {}", a.accept, a.code));
                match (a.accept, self.prompt.as_ref().map(|p| p.kind())) {
                    (false, _) => self.finish_pairing("refused"),
                    (true, Some(PromptKind::EnterPasskey)) if a.code != "123456" => self.finish_pairing("wrong code"),
                    _ => self.finish_pairing(""),
                }
            }
            Op::Connect(c) => {
                self.calls.push(format!("connect {}", c.address));
                if let Some(d) = self.device(&c.address) {
                    d.connected = true;
                }
                self.done(Job::Connecting, &c.address, "")
            }
            Op::Disconnect(d) => {
                self.calls.push(format!("disconnect {}", d.address));
                if let Some(d) = self.device(&d.address) {
                    d.connected = false;
                }
                self.done(Job::Disconnecting, &d.address, "")
            }
            Op::Forget(f) => {
                self.calls.push(format!("forget {}", f.address));
                if let Some(d) = self.device(&f.address) {
                    (d.paired, d.connected) = (false, false);
                }
                self.done(Job::Forgetting, &f.address, "")
            }
            Op::Reset(_) => {
                self.calls.push("reset".into());
                self.devices.iter_mut().for_each(|d| (d.paired, d.connected) = (false, false));
                self.done(Job::Resetting, "", "")
            }
        }
    }
}
