use std::io;
use std::time::Duration;

pub trait Ssh {
    fn on(&self) -> io::Result<bool>;
    fn set(&self, on: bool) -> io::Result<()>;
}

pub struct SystemSsh;

pub fn find() -> Option<Box<dyn Ssh>> {
    std::path::Path::new("/lib/systemd/system/ssh.service").exists().then(|| Box::new(SystemSsh) as Box<dyn Ssh>)
}

impl Ssh for SystemSsh {
    fn on(&self) -> io::Result<bool> {
        let state = crate::cmd::Tool::at("/usr/bin/systemctl").run(&["show", "--property=ActiveState", "--value", "ssh.service"], Duration::from_secs(2))?;
        match state.trim() {
            "active" | "activating" | "reloading" => Ok(true),
            "inactive" | "failed" | "deactivating" => Ok(false),
            _ => Err(io::Error::other("Unknown SSH state")),
        }
    }

    fn set(&self, on: bool) -> io::Result<()> {
        crate::cmd::Tool::at("/usr/bin/sudo").run(&["-n", "/usr/bin/systemctl", if on { "start" } else { "stop" }, "ssh.service"], Duration::from_secs(5)).map(drop)
    }
}

#[cfg(any(test, feature = "sim"))]
#[derive(Default)]
pub struct FakeSsh(std::cell::Cell<bool>);

#[cfg(any(test, feature = "sim"))]
impl Ssh for FakeSsh {
    fn on(&self) -> io::Result<bool> { Ok(self.0.get()) }
    fn set(&self, on: bool) -> io::Result<()> { self.0.set(on); Ok(()) }
}
