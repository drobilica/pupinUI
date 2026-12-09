use super::{PowerLink, PowerNews, SAMPLE_EVERY};
use crate::app::Power;
use prost::Message;
use pupin_engine::api::power::{self as api, Happened, Op, Shutdown, State};
use pupin_engine::{Engine, Host, Outcome, Refusal};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A power engine that refuses reboots and powers off on paper.
#[derive(Default)]
struct FakePower {
    state: State,
}

impl Engine for FakePower {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], _: Instant) -> Result<Outcome, Refusal> {
        match api::decode(call) {
            Some(Op::Get(_)) => Ok(Outcome::reply(self.state.encode_to_vec())),
            Some(Op::PowerOff(_)) => {
                self.state.shutdown = Shutdown::PowerOff as i32;
                Ok(Outcome::reply(self.state.encode_to_vec()).with_event(api::event(Happened::State(self.state.clone()))))
            }
            _ => Err(Refusal::bad_request("no reboots here")),
        }
    }
}

fn socket(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pupinui-power-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("power.sock")
}

fn serve(path: &PathBuf) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        let mut host = Host::new();
        host.exit_when_idle(Duration::from_millis(50));
        host.serve(listener, Box::new(FakePower::default())).unwrap();
        host.run().unwrap();
    })
}

fn wait_for_news(link: &mut PowerLink) -> Vec<PowerNews> {
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let news = link.poll(Instant::now());
        if !news.is_empty() {
            return news;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Vec::new()
}

#[test]
fn requests_and_their_failures_come_back_as_news() {
    let path = socket("request");
    let host = serve(&path);
    let (mut link, news) = PowerLink::open_at(path.clone(), Instant::now());
    assert!(matches!(&news[..], [PowerNews::Reconnected(s)] if s.shutdown == Shutdown::None as i32));
    let news = link.request(Power::Off, Instant::now());
    assert!(matches!(&news[..], [PowerNews::State(s)] if s.shutdown == Shutdown::PowerOff as i32), "{news:?}");
    let news = link.request(Power::Reboot, Instant::now());
    assert!(matches!(&news[..], [PowerNews::ShutdownFailed(why)] if why.contains("no reboots")), "{news:?}");
    drop(link);
    host.join().unwrap();
}

#[test]
fn a_missing_engine_is_retried_and_a_request_reconnects_first() {
    let path = socket("restart");
    let (mut link, news) = PowerLink::open_at(path.clone(), Instant::now());
    assert_eq!(news, [PowerNews::Unreachable]);
    assert!(link.deadline().is_some() && link.fd().is_none());
    let host = serve(&path);
    let news = link.request(Power::Off, Instant::now());
    assert!(matches!(&news[..], [PowerNews::Reconnected(_), PowerNews::State(_)]), "{news:?}");
    assert!(link.deadline().is_some() && link.fd().is_some());
    assert!(wait_for_news(&mut link).is_empty(), "the request's own event was not left behind");
    drop(link);
    host.join().unwrap();
}

#[test]
fn a_quiet_engine_is_sampled_at_the_history_deadline() {
    let path = socket("sample");
    let host = serve(&path);
    let now = Instant::now();
    let (mut link, _) = PowerLink::open_at(path, now);
    assert_eq!(link.deadline(), Some(now + SAMPLE_EVERY));
    assert!(link.poll(now).is_empty());
    assert_eq!(link.poll(now + SAMPLE_EVERY), [PowerNews::State(State::default())]);
    assert_eq!(link.deadline(), Some(now + SAMPLE_EVERY * 2));
    drop(link);
    host.join().unwrap();
}
