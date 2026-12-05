//! Settings → Developer → megaLink: switches pupinOS's megaLink service through its helper.

use crate::adb::Helper;
use std::io;

/// The pupinOS helper; older pupinos-megalink packages call it `megalink`.
const HELPERS: [&str; 2] = ["/usr/lib/pupinos/megalinkctl", "/usr/lib/pupinos/megalink"];

pub trait Megalink {
    fn on(&self) -> io::Result<bool>;
    fn set(&self, on: bool) -> io::Result<()>;
}

/// `$PUPINUI_MEGALINK_HELPER` as it is, else the pupinOS helper through `sudo -n`; None when
/// there is neither, and the switch is not offered.
pub fn find() -> Option<Helper> {
    Helper::find_at("PUPINUI_MEGALINK_HELPER", &HELPERS)
}

impl Megalink for Helper {
    fn on(&self) -> io::Result<bool> {
        Ok(self.run(&["status"], None)?.trim() == "on")
    }
    fn set(&self, on: bool) -> io::Result<()> {
        self.run(&[if on { "enable" } else { "disable" }], None).map(drop)
    }
}
