use super::{DisplayLink, DisplayNews};
use prost::Message;
use pupin_engine::api::display::{self as api, Light, Op, SetTheme, State};
use pupin_engine::{Client, Engine, Host, Outcome, Refusal};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// A display engine that keeps the theme and the light, and counts the lights it was asked for.
#[derive(Default)]
struct FakeDisplay {
    state: State,
}

impl Engine for FakeDisplay {
    fn name(&self) -> &'static str {
        api::NAME
    }

    fn needs_control(&self, call: &[u8]) -> bool {
        api::needs_control(call)
    }

    fn handle(&mut self, call: &[u8], _: Instant) -> Result<Outcome, Refusal> {
        match api::decode(call) {
            Some(Op::Get(_)) => return Ok(Outcome::reply(self.state.encode_to_vec())),
            Some(Op::SetTheme(t)) => self.state.theme = t.name,
            Some(Op::SetLight(l)) => {
                self.state.light = l.light;
                self.state.brightness += 1;
            }
            _ => return Err(Refusal::bad_request("not here")),
        }
        Ok(Outcome::reply(self.state.encode_to_vec()).with_event(self.state.encode_to_vec()))
    }
}

fn socket(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pupinui-display-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir.join("display.sock")
}

fn serve(path: &PathBuf) -> JoinHandle<()> {
    let listener = UnixListener::bind(path).unwrap();
    std::thread::spawn(move || {
        let mut host = Host::new();
        host.set_device_uid(u32::MAX);
        host.set_control_idle(Duration::ZERO);
        host.exit_when_idle(Duration::from_millis(50));
        host.serve(listener, Box::new(FakeDisplay::default())).unwrap();
        host.run().unwrap();
    })
}

fn wait_for_news(link: &mut DisplayLink) -> Vec<DisplayNews> {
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

/// The brightness counts the lights the fake engine was asked for.
fn lights_asked(news: &[DisplayNews]) -> Option<u32> {
    match news {
        [DisplayNews::Settled(s)] => Some(s.brightness),
        _ => None,
    }
}

#[test]
fn the_light_is_sent_once_and_again_after_forget() {
    let path = socket("light");
    let host = serve(&path);
    let now = Instant::now();
    let (mut link, news) = DisplayLink::open_at(path.clone(), now);
    assert!(matches!(&news[..], [DisplayNews::Settled(_)]), "{news:?}");
    assert_eq!(lights_asked(&link.show(Light::Off, now)), Some(1));
    assert!(link.show(Light::Off, now).is_empty(), "the engine has it already");
    link.forget();
    assert_eq!(lights_asked(&link.show(Light::Off, now)), Some(2));
    drop(link);
    host.join().unwrap();
}

#[test]
fn changes_by_others_arrive_as_news() {
    let path = socket("others");
    let host = serve(&path);
    let (mut link, _) = DisplayLink::open_at(path.clone(), Instant::now());
    let mut other = Client::at(&path).unwrap();
    other.call(api::NAME, api::call(Op::SetTheme(SetTheme { name: "Instrument".into() })), true, Duration::from_secs(1)).unwrap();
    let news = wait_for_news(&mut link);
    assert!(matches!(&news[..], [DisplayNews::Changed(s)] if s.theme == "Instrument"), "{news:?}");
    drop((link, other));
    host.join().unwrap();
}

#[test]
fn without_an_engine_the_light_waits() {
    let (mut link, news) = DisplayLink::open_at(socket("none"), Instant::now());
    assert_eq!(news, [DisplayNews::Unreachable]);
    assert!(link.show(Light::Dim, Instant::now()).is_empty());
    assert!(link.retry_at().is_some());
}

#[test]
fn a_light_set_by_others_shows_in_the_next_reply() {
    let path = socket("moved");
    let host = serve(&path);
    let now = Instant::now();
    let (mut link, _) = DisplayLink::open_at(path.clone(), now);
    link.show(Light::On, now);
    let mut other = Client::at(&path).unwrap();
    other.call(api::NAME, api::call(Op::SetLight(api::SetLight { light: Light::Off as i32 })), true, Duration::from_secs(1)).unwrap();
    let news = link.call(Op::SetTheme(SetTheme { name: "Instrument".into() }), Instant::now());
    assert!(matches!(news.last(), Some(DisplayNews::Changed(s)) if s.light() == Light::Off), "{news:?}");
    drop((link, other));
    host.join().unwrap();
}
