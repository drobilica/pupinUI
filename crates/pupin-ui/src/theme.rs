//! Themes are data: one layout, different colours and focus styles.

use crate::gfx::Rgb;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Outline,
    Fill,
}

pub struct Theme {
    pub name: &'static str,
    pub bg: Rgb,
    pub bar: Rgb,
    pub panel: Rgb,
    pub rule: Rgb,
    pub text: Rgb,
    pub dim: Rgb,
    pub accent: Rgb,
    pub live: Rgb,
    pub low: Rgb,
    pub hero: Rgb,
    pub tx: Rgb,
    pub focus: Focus,
    pub radius: i32,
    pub sel_bg: Rgb,
    pub sel_fg: Rgb,
    pub sel_dim: Rgb,
    pub sel_live: Rgb,
    pub key_chip: Option<(Rgb, Rgb)>,
    pub soft_outline: Option<Rgb>,
    pub on_badge: Rgb,
    pub ramp: [Rgb; 5],
}

const fn c(v: u32) -> Rgb {
    Rgb::hex(v)
}

pub const THEMES: [Theme; 2] = [
    Theme {
        name: "Instrument",
        bg: c(0x0B0E11),
        bar: c(0x12161B),
        panel: c(0x141920),
        rule: c(0x2A323B),
        text: c(0xE8ECEF),
        dim: c(0x9AA4AE),
        accent: c(0xF5A524),
        live: c(0x3CC8E0),
        low: c(0x2C6E7A),
        hero: c(0xF5A524),
        tx: c(0xFF6B5E),
        focus: Focus::Outline,
        radius: 3,
        sel_bg: c(0x1E242B),
        sel_fg: c(0xE8ECEF),
        sel_dim: c(0x9AA4AE),
        sel_live: c(0x3CC8E0),
        key_chip: None,
        soft_outline: None,
        on_badge: c(0x0B0E11),
        ramp: [c(0x0B0E11), c(0x123B4A), c(0x1A6273), c(0x3CC8E0), c(0xF5A524)],
    },
    Theme {
        name: "Console",
        bg: c(0x080B07),
        bar: c(0x0D120B),
        panel: c(0x0D120B),
        rule: c(0x26331F),
        text: c(0xC9DDB4),
        dim: c(0x7C9468),
        accent: c(0xB5E13A),
        live: c(0xB5E13A),
        low: c(0x34452A),
        hero: c(0xF4F9E8),
        tx: c(0xFF6B5E),
        focus: Focus::Fill,
        radius: 0,
        sel_bg: c(0xB5E13A),
        sel_fg: c(0x0B1206),
        sel_dim: c(0x2E3D1A),
        sel_live: c(0x0B1206),
        key_chip: Some((c(0x26331F), c(0xC9DDB4))),
        soft_outline: Some(c(0xB5E13A)),
        on_badge: c(0x0B1206),
        ramp: [c(0x080B07), c(0x1A2614), c(0x34502A), c(0x7FA34A), c(0xDDF59A)],
    },
];

/// The theme called `name` (case ignored), if there is one.
pub fn by_name(name: &str) -> Option<usize> {
    THEMES.iter().position(|t| t.name.eq_ignore_ascii_case(name.trim()))
}
