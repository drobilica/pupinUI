//! Keys as the bytes a program on the Linux console expects.

use pupin_gfx::Key;

pub fn encode(k: Key, app_cursor: bool) -> Option<Vec<u8>> {
    let arrow = |c: u8| if app_cursor { vec![0x1b, b'O', c] } else { vec![0x1b, b'[', c] };
    Some(match k {
        Key::Char(c) => c.to_string().into_bytes(),
        Key::Ctrl(c) => vec![ctrl(c)?],
        Key::Alt(c) => [b"\x1b".as_slice(), c.to_string().as_bytes()].concat(),
        Key::Enter => vec![b'\r'],
        Key::Back => vec![0x7f],
        Key::Tab => vec![b'\t'],
        Key::Esc => vec![0x1b],
        Key::Up => arrow(b'A'),
        Key::Down => arrow(b'B'),
        Key::Right => arrow(b'C'),
        Key::Left => arrow(b'D'),
        _ => return None,
    })
}

fn ctrl(c: char) -> Option<u8> {
    Some(match c {
        'a'..='z' => c as u8 - b'a' + 1,
        '@' | ' ' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '7' => 0x1f,
        '?' | '8' => 0x7f,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_bytes() {
        let e = |k| encode(k, false).unwrap();
        assert_eq!(e(Key::Char('a')), b"a");
        assert_eq!(e(Key::Char('č')), "č".as_bytes());
        assert_eq!(e(Key::Char('7')), b"7");
        assert_eq!(e(Key::Enter), b"\r");
        assert_eq!(e(Key::Back), b"\x7f");
        assert_eq!(e(Key::Tab), b"\t");
        assert_eq!(e(Key::Esc), b"\x1b");
        assert_eq!(e(Key::Ctrl('c')), b"\x03");
        assert_eq!(e(Key::Ctrl('d')), b"\x04");
        assert_eq!(e(Key::Ctrl('[')), b"\x1b");
        assert_eq!(e(Key::Alt('b')), b"\x1bb");
        assert_eq!(e(Key::Up), b"\x1b[A");
        assert_eq!(e(Key::Left), b"\x1b[D");
        assert_eq!(encode(Key::Down, true).unwrap(), b"\x1bOB");
        assert_eq!(encode(Key::Help, false), None);
        assert_eq!(encode(Key::PageUp, false), None);
        assert_eq!(encode(Key::Ctrl('é'), false), None);
    }
}
