//! Keys as the UI sees them, with the names the debug bridge uses.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Enter,
    Esc,
    Back,
    Help,
    BrightnessUp,
    BrightnessDown,
    VolumeUp,
    VolumeDown,
    Mute,
    Screenshot,
    Lock,
    Char(char),
}

impl Key {
    pub fn name(self) -> String {
        match self {
            Key::Up => "up".into(),
            Key::Down => "down".into(),
            Key::Left => "left".into(),
            Key::Right => "right".into(),
            Key::Enter => "enter".into(),
            Key::Esc => "esc".into(),
            Key::Back => "back".into(),
            Key::Help => "help".into(),
            Key::BrightnessUp => "brightness-up".into(),
            Key::BrightnessDown => "brightness-down".into(),
            Key::VolumeUp => "volume-up".into(),
            Key::VolumeDown => "volume-down".into(),
            Key::Mute => "mute".into(),
            Key::Screenshot => "screenshot".into(),
            Key::Lock => "lock".into(),
            Key::Char(c) => format!("char:{c}"),
        }
    }

    /// A name from [`Key::name`], or a bare single character.
    pub fn parse(s: &str) -> Option<Key> {
        let s = s.trim();
        Some(match s {
            "up" => Key::Up,
            "down" => Key::Down,
            "left" => Key::Left,
            "right" => Key::Right,
            "enter" => Key::Enter,
            "esc" => Key::Esc,
            "back" => Key::Back,
            "help" => Key::Help,
            "brightness-up" => Key::BrightnessUp,
            "brightness-down" => Key::BrightnessDown,
            "volume-up" => Key::VolumeUp,
            "volume-down" => Key::VolumeDown,
            "mute" => Key::Mute,
            "screenshot" => Key::Screenshot,
            "lock" => Key::Lock,
            other => {
                let ch = other.strip_prefix("char:").unwrap_or(other);
                let mut it = ch.chars();
                let c = it.next()?;
                if it.next().is_some() {
                    return None;
                }
                Key::Char(c)
            }
        })
    }

    /// F X Z C as arrows outside text entry: the keys Fn turns into arrows.
    pub fn letter_arrows(self) -> Key {
        match self {
            Key::Char('f') => Key::Up,
            Key::Char('x') => Key::Down,
            Key::Char('z') => Key::Left,
            Key::Char('c') => Key::Right,
            other => other,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for k in [Key::Up, Key::Down, Key::Left, Key::Right, Key::Enter, Key::Esc, Key::Back, Key::Help, Key::BrightnessUp, Key::Screenshot, Key::Mute, Key::Char('x'), Key::Char('7')] {
            assert_eq!(Key::parse(&k.name()), Some(k));
        }
        assert_eq!(Key::parse("q"), Some(Key::Char('q')));
        assert_eq!(Key::parse("nope"), None);
    }
}
