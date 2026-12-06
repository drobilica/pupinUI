//! Device-only Settings for pairing codes and Wi-Fi grants.

use pupin_gfx::font::fonts;
use pupin_gfx::screen_privacy::Guard;
use pupin_gfx::ui::{self, BACK, CELL_H, IN_W, IN_X, IN_Y, Row, Tone, soft};
use pupin_gfx::{Canvas, Key, Theme};
use std::io::{self, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

const SOCKET: &str = "/run/megalink/pair.sock";
const POLL: Duration = Duration::from_secs(2);

struct Peer {
    key: String,
    role: String,
    name: String,
}

struct Code {
    id: u64,
    digits: [u8; 8],
    expires: Instant,
    poll: Instant,
}

impl Drop for Code {
    fn drop(&mut self) {
        self.digits.fill(0);
    }
}

pub struct Dialog {
    helper: crate::adb::Helper,
    wifi: bool,
    peers: Vec<Peer>,
    selected: usize,
    code: Option<Code>,
    privacy: Option<Guard>,
    confirmation: Option<usize>,
    message: String,
}

impl Dialog {
    pub fn open() -> io::Result<Self> {
        let helper = crate::megalink::find()
            .ok_or_else(|| io::Error::other("megaLink helper unavailable"))?;
        let wifi = helper.run(&["wifi-status"], None)?.trim() == "on";
        let mut dialog = Self {
            helper,
            wifi,
            peers: Vec::new(),
            selected: 0,
            code: None,
            privacy: None,
            confirmation: None,
            message: String::new(),
        };
        if wifi {
            dialog.refresh();
        }
        Ok(dialog)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.code.as_ref().map(|code| code.expires.min(code.poll))
    }

    pub fn tick(&mut self, now: Instant) -> bool {
        let Some(code) = self.code.as_mut() else {
            return false;
        };
        if now < code.poll && now < code.expires {
            return false;
        }
        code.poll = now + POLL;
        let expired = now >= code.expires;
        let status = if expired {
            String::new()
        } else {
            request(&format!("pending {}", code.id)).unwrap_or_default()
        };
        if status == "pending" {
            return false;
        }
        self.cancel_code();
        self.refresh();
        self.message = if status == "exhausted" {
            "Attempt limit reached".into()
        } else if expired {
            "Pairing code expired".into()
        } else {
            "Pairing ended".into()
        };
        true
    }

    pub fn cancel_code(&mut self) {
        if let Some(code) = self.code.take() {
            let _ = request(&format!("cancel {}", code.id));
        }
    }

    pub fn take_guard(&mut self) -> Option<Guard> {
        self.privacy.take()
    }

    pub fn presented(&mut self) {
        if self.code.is_none()
            && let Some(guard) = self.privacy.take()
        {
            let _ = guard.reveal();
        }
    }

    fn refresh(&mut self) {
        match request("list") {
            Ok(reply) => {
                self.peers = reply
                    .lines()
                    .filter_map(|line| {
                        let mut parts = line.splitn(3, ' ');
                        let key = parts.next()?;
                        if key.len() != 64 || !key.bytes().all(|b| b.is_ascii_hexdigit()) {
                            return None;
                        }
                        Some(Peer {
                            key: key.into(),
                            role: parts.next()?.into(),
                            name: parts.next()?.into(),
                        })
                    })
                    .collect();
                self.selected = self.selected.min(self.count() - 1);
            }
            Err(_) => self.message = "Pairing service unavailable".into(),
        }
    }

    fn begin(&mut self, role: &str, now: Instant) -> io::Result<()> {
        self.privacy = Some(Guard::hide()?);
        let reply = request(&format!("pair {role}"))?;
        let (id, code) = reply
            .split_once(' ')
            .ok_or_else(|| io::Error::other("invalid pairing reply"))?;
        let id = id.parse().map_err(io::Error::other)?;
        let digits: [u8; 8] = code.as_bytes().try_into().map_err(io::Error::other)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return Err(io::Error::other("invalid pairing code"));
        }
        self.code = Some(Code {
            id,
            digits,
            expires: now + Duration::from_secs(120),
            poll: now + POLL,
        });
        Ok(())
    }

    fn count(&self) -> usize {
        if self.wifi { self.peers.len() + 3 } else { 1 }
    }

    pub fn key(&mut self, key: Key, now: Instant) -> bool {
        if self.code.is_some() {
            if matches!(key, Key::Esc | Key::Char('4')) {
                self.cancel_code();
                self.message = "Pairing cancelled".into();
            }
            return true;
        }
        if let Some(peer) = self.confirmation {
            match key {
                Key::Esc | Key::Char('4') => self.confirmation = None,
                Key::Enter | Key::Char('6') => {
                    self.confirmation = None;
                    if let Some(peer) = self.peers.get(peer) {
                        let result = request(&format!("revoke {}", peer.key));
                        self.message = if result.is_ok() {
                            "Access revoked"
                        } else {
                            "Could not revoke access"
                        }
                        .into();
                        self.refresh();
                    }
                }
                _ => {}
            }
            return true;
        }
        match key {
            Key::Esc | Key::Char('4') => return false,
            Key::Up | Key::Char('f') => {
                self.selected = (self.selected + self.count() - 1) % self.count()
            }
            Key::Down | Key::Char('x') => self.selected = (self.selected + 1) % self.count(),
            Key::Enter | Key::Char('6') => {
                self.message.clear();
                match self.selected {
                    0 => {
                        let op = if self.wifi {
                            "wifi-disable"
                        } else {
                            "wifi-enable"
                        };
                        match self.helper.run(&[op], None) {
                            Ok(_) => {
                                self.wifi = !self.wifi;
                                if self.wifi {
                                    self.refresh();
                                } else {
                                    self.peers.clear();
                                }
                            }
                            Err(_) => self.message = "Could not change Wi-Fi access".into(),
                        }
                    }
                    1 | 2 => {
                        let role = if self.selected == 1 {
                            "view"
                        } else {
                            "control"
                        };
                        if self.begin(role, now).is_err() {
                            self.message = "Could not start pairing".into();
                        }
                    }
                    index => self.confirmation = Some(index - 3),
                }
            }
            _ => {}
        }
        true
    }

    pub fn draw(&self, c: &mut Canvas, theme: &Theme, ip: Option<&str>) {
        c.clear(theme.bg);
        ui::chrome(c, theme, &["Settings", "megaLink Wi-Fi"], &[]);
        let f = &fonts().s;
        if let Some(code) = &self.code {
            f.draw(c, IN_X, IN_Y, "Enter this code on your PC", theme.text);
            fonts().l.draw(
                c,
                IN_X,
                IN_Y + CELL_H * 2,
                std::str::from_utf8(&code.digits).unwrap_or(""),
                theme.live,
            );
            if let Some(ip) = ip {
                let address = if ip.contains(':') {
                    format!("[{ip}]:7878")
                } else {
                    format!("{ip}:7878")
                };
                f.draw(
                    c,
                    IN_X,
                    IN_Y + CELL_H * 5,
                    &ui::fit_chars(&address, 39),
                    theme.dim,
                );
            }
            ui::softkey_bar(c, theme, &[soft("Cancel", Key::Esc)]);
            return;
        }
        if let Some(index) = self.confirmation {
            if let Some(peer) = self.peers.get(index) {
                f.draw(
                    c,
                    IN_X,
                    IN_Y + CELL_H,
                    "Revoke Wi-Fi access for",
                    theme.text,
                );
                f.draw(
                    c,
                    IN_X,
                    IN_Y + CELL_H * 2,
                    &ui::fit_chars(&peer.name, 39),
                    theme.live,
                );
            }
            ui::softkey_bar(c, theme, &[BACK, ui::danger("Revoke", Key::Enter)]);
            return;
        }
        let mut rows = vec![Row {
            label: "Wi-Fi access",
            right: if self.wifi { "On" } else { "Off" },
            right_tone: Tone::Live,
        }];
        if self.wifi {
            rows.extend([
                Row {
                    label: "Pair for viewing",
                    right: "",
                    right_tone: Tone::Dim,
                },
                Row {
                    label: "Pair for control",
                    right: "",
                    right_tone: Tone::Dim,
                },
            ]);
            rows.extend(self.peers.iter().map(|peer| Row {
                label: &peer.name,
                right: &peer.role,
                right_tone: Tone::Dim,
            }));
        }
        ui::list(
            c,
            theme,
            IN_X,
            IN_Y,
            IN_W,
            ui::LIST_ROWS - 1,
            &rows,
            self.selected,
        );
        if !self.message.is_empty() {
            f.draw(
                c,
                IN_X,
                IN_Y + CELL_H * (ui::LIST_ROWS as i32 - 1),
                &self.message,
                theme.dim,
            );
        }
        ui::softkey_bar(
            c,
            theme,
            &[
                BACK,
                soft(
                    if self.selected >= 3 { "Revoke" } else { "Open" },
                    Key::Enter,
                ),
            ],
        );
    }
}

fn request(command: &str) -> io::Result<String> {
    let mut socket = UnixStream::connect(SOCKET)?;
    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
    socket.set_write_timeout(Some(Duration::from_millis(250)))?;
    writeln!(socket, "{command}")?;
    let mut response = String::new();
    socket.take(4097).read_to_string(&mut response)?;
    let reply = response
        .strip_prefix("ok")
        .ok_or_else(|| io::Error::other("pairing request refused"))?;
    Ok(reply.trim().into())
}
