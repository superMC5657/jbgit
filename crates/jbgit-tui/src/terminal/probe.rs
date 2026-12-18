//! Startup SGR-pixel negotiation before the normal event stream takes ownership.
use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use std::io;

#[cfg(unix)]
pub(super) fn run() -> io::Result<(bool, Vec<Event>)> {
    use std::io::Write;
    use std::time::{Duration, Instant};

    // SAFETY: STDIN_FILENO is always a valid file descriptor constant for isatty.
    if unsafe { libc::isatty(libc::STDIN_FILENO) } != 1 {
        return Ok((false, Vec::new()));
    }
    // Leave typeahead entirely to Crossterm if the user is already typing.
    let mut pfd = libc::pollfd {
        fd: libc::STDIN_FILENO,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: pfd is a single writable descriptor.
    if unsafe { libc::poll(&mut pfd, 1, 0) } != 0 {
        return Ok((false, Vec::new()));
    }
    {
        let mut out = io::stdout().lock();
        if out
            .write_all(b"\x1b[?1016$p\x1b[c")
            .and_then(|()| out.flush())
            .is_err()
        {
            return Ok((false, Vec::new()));
        }
    }
    let deadline = Instant::now() + Duration::from_millis(50);
    let mut decoder = Decoder::default();
    while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
        let Some(byte) = read_byte(&mut pfd, rem)? else {
            break;
        };
        if decoder.push(byte) {
            break;
        }
    }
    // The probe timeout ends negotiation, not the input frame in flight.
    // Never give Crossterm the tail of a paste without its opening marker.
    // Bound both the idle wait and total extra time for a malformed stream.
    let frame_deadline = Instant::now() + Duration::from_secs(2);
    decoder.finish(|| {
        let Some(remaining) = frame_deadline.checked_duration_since(Instant::now()) else {
            return Ok(None);
        };
        read_byte(&mut pfd, remaining.min(Duration::from_millis(250)))
    })
}

#[cfg(unix)]
fn read_byte(pfd: &mut libc::pollfd, timeout: std::time::Duration) -> io::Result<Option<u8>> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let ms = deadline
            .saturating_duration_since(std::time::Instant::now())
            .as_millis()
            .max(1);
        // SAFETY: pfd points to a single writable descriptor.
        let ready = unsafe { libc::poll(pfd, 1, ms as libc::c_int) };
        if ready == 0 {
            return Ok(None);
        }
        if ready > 0 {
            let mut byte = 0u8;
            // SAFETY: byte is writable for exactly one byte.
            match unsafe { libc::read(pfd.fd, (&raw mut byte).cast(), 1) } {
                1 => return Ok(Some(byte)),
                0 => return Ok(None),
                _ => {}
            }
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
        if std::time::Instant::now() >= deadline {
            return Ok(None);
        }
    }
}

fn is_da1(seq: &[u8]) -> bool {
    seq.starts_with(b"\x1b[?")
        && seq.ends_with(b"c")
        && seq[3..seq.len() - 1]
            .iter()
            .all(|b| b.is_ascii_digit() || *b == b';')
}

#[derive(Default)]
struct Decoder {
    pending: Vec<u8>,
    events: Vec<Event>,
    supported: bool,
}

const PASTE: &[u8] = b"\x1b[200~";
const END: &[u8] = b"\x1b[201~";

impl Decoder {
    /// Returns true only for the DA1 terminator outside bracketed paste.
    fn push(&mut self, byte: u8) -> bool {
        if byte == 0x1b && !self.pending.starts_with(PASTE) {
            if self.pending == b"\x1b" {
                self.events.push(Event::Key(KeyCode::Esc.into()));
            }
            self.pending.clear();
        }
        self.pending.push(byte);
        let seq = &self.pending;
        if seq.starts_with(PASTE) {
            if !seq.ends_with(END) {
                return false;
            }
            let text = &seq[PASTE.len()..seq.len() - END.len()];
            self.events
                .push(Event::Paste(String::from_utf8_lossy(text).into_owned()));
        } else if seq.starts_with(b"\x1b[") || seq.starts_with(b"\x1bO") {
            if seq.len() == 2 || !(b'@'..=b'~').contains(&byte) {
                return false;
            }
            if is_da1(seq) {
                self.pending.clear();
                return true;
            }
            // DECRPM states 1 (set) and 2 (reset) are switchable.
            if matches!(seq.as_slice(), b"\x1b[?1016;1$y" | b"\x1b[?1016;2$y") {
                self.supported = true;
            } else if let Ok(code) = std::str::from_utf8(&seq[2..])
                && let Some(key) = navigation_key(code)
            {
                self.events.push(Event::Key(key));
            }
        } else {
            let alt = seq[0] == 0x1b;
            let bytes = &seq[usize::from(alt)..];
            let c = match std::str::from_utf8(bytes) {
                Ok("") => return false,
                Ok(text) => text.chars().next().unwrap(),
                Err(error) if error.error_len().is_none() => return false,
                Err(_) => {
                    self.pending.clear();
                    return false;
                }
            };
            let mut key: KeyEvent = match c {
                '\r' => KeyCode::Enter.into(),
                '\t' => KeyCode::Tab.into(),
                '\x7f' => KeyCode::Backspace.into(),
                '\0' => KeyEvent::new(KeyCode::Char(' '), KeyModifiers::CONTROL),
                '\x01'..='\x1a' => {
                    KeyEvent::new(KeyCode::Char((c as u8 + 96) as char), KeyModifiers::CONTROL)
                }
                c if c.is_uppercase() => KeyEvent::new(KeyCode::Char(c), KeyModifiers::SHIFT),
                c => KeyCode::Char(c).into(),
            };
            if alt {
                key.modifiers |= KeyModifiers::ALT;
            }
            self.events.push(Event::Key(key));
        }
        self.pending.clear();
        false
    }

    fn finish(
        mut self,
        mut next: impl FnMut() -> io::Result<Option<u8>>,
    ) -> io::Result<(bool, Vec<Event>)> {
        while !self.pending.is_empty() {
            if let Some(byte) = next()? {
                self.push(byte);
                continue;
            }
            if self.pending.starts_with(PASTE) {
                // Continuing in key mode would run pasted text as commands.
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unterminated bracketed paste during terminal setup",
                ));
            }
            if self.pending == b"\x1b" {
                self.events.push(Event::Key(KeyCode::Esc.into()));
            }
            break;
        }
        Ok((self.supported, self.events))
    }
}

#[cfg(test)]
pub(super) fn decode(bytes: &[u8]) -> (bool, Vec<Event>) {
    let mut decoder = Decoder::default();
    for &byte in bytes {
        decoder.push(byte);
    }
    (decoder.supported, decoder.events)
}

fn navigation_key(seq: &str) -> Option<KeyEvent> {
    let (code, mods) = if let Some((base, suffix)) = seq.split_once(';') {
        let (number, key) = suffix.split_at_checked(suffix.len().checked_sub(1)?)?;
        let bits = number.parse::<u8>().ok()?.checked_sub(1)?;
        let mut mods = KeyModifiers::NONE;
        if bits & 1 != 0 {
            mods |= KeyModifiers::SHIFT;
        }
        if bits & 2 != 0 {
            mods |= KeyModifiers::ALT;
        }
        if bits & 4 != 0 {
            mods |= KeyModifiers::CONTROL;
        }
        (if key == "~" { base } else { key }, mods)
    } else {
        (seq, KeyModifiers::NONE)
    };
    Some(KeyEvent::new(
        match code.strip_suffix('~').unwrap_or(code) {
            "A" => KeyCode::Up,
            "B" => KeyCode::Down,
            "C" => KeyCode::Right,
            "D" => KeyCode::Left,
            "H" | "1" | "7" => KeyCode::Home,
            "F" | "4" | "8" => KeyCode::End,
            "2" => KeyCode::Insert,
            "3" => KeyCode::Delete,
            "5" => KeyCode::PageUp,
            "6" => KeyCode::PageDown,
            "11" | "P" => KeyCode::F(1),
            "12" | "Q" => KeyCode::F(2),
            "13" | "R" => KeyCode::F(3),
            "14" | "S" => KeyCode::F(4),
            "15" => KeyCode::F(5),
            "17" => KeyCode::F(6),
            "18" => KeyCode::F(7),
            "19" => KeyCode::F(8),
            "20" => KeyCode::F(9),
            "21" => KeyCode::F(10),
            "23" => KeyCode::F(11),
            "24" => KeyCode::F(12),
            "Z" => return Some(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            _ => return None,
        },
        mods,
    ))
}

#[test]
fn probe_deadline_completes_only_the_pending_input_frame() {
    for (start, tail, event) in [
        (
            b"\x1b[200~abc".as_slice(),
            b"q\x1b[201~".as_slice(),
            Event::Paste("abcq".into()),
        ),
        (b"\xe4\xb8", b"\xad", Event::Key(KeyCode::Char('中').into())),
        (
            b"\x1b[1;",
            b"5C",
            Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL)),
        ),
    ] {
        let mut decoder = Decoder::default();
        for &byte in start {
            decoder.push(byte);
        }
        let mut remaining = tail.iter().copied().chain(std::iter::once(b'j'));
        let (_, events) = decoder.finish(|| Ok(remaining.next())).unwrap();
        assert_eq!(events, [event]);
        assert_eq!(remaining.next(), Some(b'j'));
    }
}

#[test]
fn unterminated_paste_cannot_turn_into_shortcuts() {
    let mut decoder = Decoder::default();
    for &byte in b"\x1b[200~q" {
        decoder.push(byte);
    }
    assert_eq!(
        decoder.finish(|| Ok(None)).unwrap_err().kind(),
        io::ErrorKind::UnexpectedEof
    );
}
