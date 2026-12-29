//! The keys typed at the screen of `landfall-server config`. The terminal is
//! put in the mode where each key arrives at once, on a screen of its own, and
//! is put back as it was when the screen is left.

use std::collections::VecDeque;
use std::io::Write;

/// One thing the owner did, or did not.
pub(crate) enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    Enter,
    Esc,
    Backspace,
    Delete,
    Char(char),
    /// Text pasted whole, so that a new line in it is no Enter.
    Pasted(String),
    /// Nothing was typed for a second.
    Nothing,
    /// The terminal is gone.
    Gone,
}

/// How a terminal says that a paste starts and ends, once asked to.
const PASTE: &[u8] = b"200";
const PASTED: &[u8] = b"\x1b[201~";

/// How many milliseconds the rest of one key may take to come after its first byte, since over SSH the two can come apart.
const REST: i32 = 50;

/// The terminal, for as long as the screen has it.
pub(crate) struct Keys {
    before: libc::termios,
    typed: VecDeque<u8>,
}

impl Keys {
    /// Takes the terminal.
    pub fn take() -> Result<Self, String> {
        let refused = || {
            format!(
                "Could not read keys from this terminal ({}).",
                std::io::Error::last_os_error()
            )
        };
        // SAFETY: each call only reads or writes the termios it is given, which outlives it.
        let before = unsafe {
            let mut before: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(libc::STDIN_FILENO, &mut before) != 0 {
                return Err(refused());
            }
            let mut raw = before;
            libc::cfmakeraw(&mut raw);
            // Lines still end as they do everywhere else.
            raw.c_oflag = before.c_oflag;
            if libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &raw) != 0 {
                return Err(refused());
            }
            before
        };
        // A screen of its own, no cursor, and pastes marked.
        say("\x1b[?1049h\x1b[?25l\x1b[?2004h");
        Ok(Keys {
            before,
            typed: VecDeque::new(),
        })
    }

    /// The next byte, waiting `wait` milliseconds for it: None when none came, and an error when the terminal is gone.
    fn byte(&mut self, wait: i32) -> Result<Option<u8>, ()> {
        if self.typed.is_empty() {
            let mut look = libc::pollfd {
                fd: libc::STDIN_FILENO,
                events: libc::POLLIN,
                revents: 0,
            };
            let mut some = [0u8; 1024];
            // SAFETY: `look` and `some` outlive the calls, which write only within them.
            let read = unsafe {
                // A signal, such as the one for a new window size, ends the wait early, which only draws the screen again.
                if libc::poll(&mut look, 1, wait) <= 0 {
                    return Ok(None);
                }
                libc::read(libc::STDIN_FILENO, some.as_mut_ptr().cast(), some.len())
            };
            if read <= 0 {
                return Err(());
            }
            self.typed.extend(&some[..read as usize]);
        }
        Ok(self.typed.pop_front())
    }

    pub fn next(&mut self) -> Key {
        self.read().unwrap_or(Key::Gone)
    }

    fn read(&mut self) -> Result<Key, ()> {
        loop {
            let Some(first) = self.byte(1000)? else {
                return Ok(Key::Nothing);
            };
            return Ok(match first {
                b'\r' | b'\n' => Key::Enter,
                0x7f | 0x08 => Key::Backspace,
                // Ctrl-C leaves, as Esc does.
                0x03 => Key::Esc,
                0x01 => Key::Home,
                0x05 => Key::End,
                0x1b => match self.escape()? {
                    Some(typed) => typed,
                    None => continue,
                },
                ..0x20 => continue,
                first => {
                    let more = match first {
                        0xf0.. => 3,
                        0xe0.. => 2,
                        0xc0.. => 1,
                        _ => 0,
                    };
                    let mut letter = vec![first];
                    for _ in 0..more {
                        letter.extend(self.byte(REST)?);
                    }
                    let letter = String::from_utf8(letter).ok();
                    match letter.and_then(|text| text.chars().next()) {
                        Some(letter) => Key::Char(letter),
                        None => continue,
                    }
                }
            });
        }
    }

    /// What was typed when its first byte is Esc: Esc itself when nothing follows at once, and None for what the screen has no use for.
    fn escape(&mut self) -> Result<Option<Key>, ()> {
        match self.byte(REST)? {
            None => return Ok(Some(Key::Esc)),
            Some(b'[' | b'O') => {}
            Some(_) => return Ok(None),
        }
        let mut code = vec![];
        let last = loop {
            match self.byte(REST)? {
                Some(last @ 0x40..=0x7e) => break last,
                Some(more) => code.push(more),
                None => return Ok(None),
            }
        };
        Ok(match (last, code.as_slice()) {
            (b'A', _) => Some(Key::Up),
            (b'B', _) => Some(Key::Down),
            (b'C', _) => Some(Key::Right),
            (b'D', _) => Some(Key::Left),
            (b'H', _) | (b'~', b"1" | b"7") => Some(Key::Home),
            (b'F', _) | (b'~', b"4" | b"8") => Some(Key::End),
            (b'~', b"3") => Some(Key::Delete),
            (b'~', PASTE) => Some(self.pasted()?),
            _ => None,
        })
    }

    fn pasted(&mut self) -> Result<Key, ()> {
        let mut text = vec![];
        while !text.ends_with(PASTED) {
            match self.byte(1000)? {
                Some(more) => text.push(more),
                // The end was lost on the way, so what came is all there is.
                None => break,
            }
        }
        if text.ends_with(PASTED) {
            text.truncate(text.len() - PASTED.len());
        }
        // A terminal sends each new line of a paste as Enter.
        let text = String::from_utf8_lossy(&text)
            .replace("\r\n", "\n")
            .replace('\r', "\n");
        Ok(Key::Pasted(text))
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        say("\x1b[?2004l\x1b[?25h\x1b[?1049l");
        // SAFETY: the call only reads `before`.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, &self.before);
        }
    }
}

/// Writes to the terminal. One that is gone is found at the next key.
pub(crate) fn say(text: &str) {
    let mut out = std::io::stdout();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}
