use std::io::{self, Stdout, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crossterm::event::{
    DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
    KeyboardEnhancementFlags, PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use crossterm::execute;
use crossterm::terminal::{
    EnterAlternateScreen, LeaveAlternateScreen, disable_raw_mode, enable_raw_mode,
    supports_keyboard_enhancement,
};
use ratatui::Terminal;
use ratatui::backend::CrosstermBackend;

mod native;
mod pointer;

use crate::graph::renderer::CellPixelSize;

static SGR_PIXELS: AtomicBool = AtomicBool::new(false);
static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

pub struct TerminalGuard {
    terminal: TuiTerminal,
    pub(crate) pointer: pointer::Input,
}

impl TerminalGuard {
    pub fn pointer_deadline(&self) -> Option<std::time::Instant> {
        self.pointer.deadline()
    }

    pub(crate) fn configure_pointer(&mut self) {
        let cell = crossterm::terminal::window_size()
            .ok()
            .and_then(|w| CellPixelSize::from_window(w.columns, w.rows, w.width, w.height));
        let keep_sgr = self.pointer.update_cell(cell);
        if !keep_sgr && SGR_PIXELS.swap(false, Ordering::SeqCst) {
            let mut out = io::stdout().lock();
            let _ = out
                .write_all(b"\x1b[?1016l\x1b[?1006h")
                .and_then(|()| out.flush());
        }
    }

    fn init_pointer(&mut self) {
        let cell = crossterm::terminal::window_size()
            .ok()
            .and_then(|w| CellPixelSize::from_window(w.columns, w.rows, w.width, w.height));
        let sgr_probed = pointer::Mode::should_probe_sgr(cell) && probe_sgr_pixels();
        let mode = pointer::Mode::detect(cell, sgr_probed);
        let pixels = matches!(mode, pointer::Mode::Sgr(_));
        if pixels {
            let mut out = io::stdout().lock();
            if out
                .write_all(b"\x1b[?1016h")
                .and_then(|()| out.flush())
                .is_ok()
            {
                SGR_PIXELS.store(true, Ordering::SeqCst);
                self.pointer = pointer::Input::new(mode, cell);
                return;
            }
            self.pointer = pointer::Input::new(pointer::Mode::Cells, cell);
            return;
        }
        self.pointer = pointer::Input::new(mode, cell);
    }

    pub fn enter() -> io::Result<Self> {
        install_panic_hook();

        enable_raw_mode()?;
        TERMINAL_ACTIVE.store(true, Ordering::SeqCst);

        let mut stdout = io::stdout();
        execute!(
            stdout,
            EnterAlternateScreen,
            EnableMouseCapture,
            EnableBracketedPaste
        )?;

        if matches!(supports_keyboard_enhancement(), Ok(true)) {
            let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                | KeyboardEnhancementFlags::REPORT_EVENT_TYPES;
            if execute!(stdout, PushKeyboardEnhancementFlags(flags)).is_ok() {
                KEYBOARD_ENHANCED.store(true, Ordering::SeqCst);
            }
        }

        let backend = CrosstermBackend::new(stdout);
        let mut terminal = Terminal::new(backend)?;
        terminal.clear()?;

        let mut guard = Self {
            terminal,
            pointer: pointer::Input::new(pointer::Mode::Cells, None),
        };
        guard.init_pointer();
        Ok(guard)
    }

    pub fn terminal_mut(&mut self) -> &mut TuiTerminal {
        &mut self.terminal
    }
}

impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore_terminal();
        let _ = self.terminal.show_cursor();
    }
}

pub fn restore_terminal() {
    if !TERMINAL_ACTIVE.swap(false, Ordering::SeqCst) {
        return;
    }

    let mut stdout = io::stdout();
    if SGR_PIXELS.swap(false, Ordering::SeqCst) {
        let _ = stdout.write_all(b"\x1b[?1016l");
    }
    if KEYBOARD_ENHANCED.swap(false, Ordering::SeqCst) {
        let _ = execute!(stdout, PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        stdout,
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen
    );
    let _ = disable_raw_mode();
}

fn install_panic_hook() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        default_hook(info);
    }));
}

/// Writes `text` to the system clipboard via the OSC 52 terminal escape.
pub fn copy_to_clipboard(text: &str) {
    let mut out = io::stdout();
    const ESC: char = 27u8 as char;
    const BEL: char = 7u8 as char;
    let _ = write!(out, "{ESC}]52;c;{}{BEL}", base64_encode(text.as_bytes()));
    let _ = out.flush();
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut b64 = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= chunk.len() {
                b64.push(TABLE[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                b64.push('=');
            }
        }
    }
    b64
}

#[cfg(unix)]
fn probe_sgr_pixels() -> bool {
    use std::time::{Duration, Instant};

    // SAFETY: STDIN_FILENO is always a valid file descriptor constant for isatty.
    if unsafe { libc::isatty(libc::STDIN_FILENO) } != 1 {
        return false;
    }
    {
        let mut out = io::stdout().lock();
        if out
            .write_all(b"\x1b[?1016$p\x1b[c")
            .and_then(|()| out.flush())
            .is_err()
        {
            return false;
        }
    }
    let deadline = Instant::now() + Duration::from_millis(50);
    let mut buf = Vec::with_capacity(64);
    let mut chunk = [0u8; 64];
    while buf.len() < 256 {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        let timeout_ms = rem.as_millis().clamp(1, 50) as libc::c_int;
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: `pfd` points to a valid single `pollfd` struct.
        let ready = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        if ready <= 0 || (pfd.revents & libc::POLLIN) == 0 {
            break;
        }
        // SAFETY: `chunk` is a valid mutable byte buffer of `chunk.len()` bytes.
        let n = unsafe { libc::read(libc::STDIN_FILENO, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n <= 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n as usize]);
        if has_da1_reply(&buf) {
            break;
        }
    }
    pointer::parse_decrqm_1016(&buf)
}

#[cfg(unix)]
fn has_da1_reply(buf: &[u8]) -> bool {
    let mut i = 0;
    while i + 3 <= buf.len() {
        if buf[i] == 0x1b && buf[i + 1] == b'[' && buf[i + 2] == b'?' {
            let mut j = i + 3;
            while j < buf.len() && (buf[j].is_ascii_digit() || buf[j] == b';') {
                j += 1;
            }
            if j < buf.len() && buf[j] == b'c' {
                return true;
            }
        }
        i += 1;
    }
    false
}

#[cfg(not(unix))]
fn probe_sgr_pixels() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_osc52_payload_matches_reference() {
        assert_eq!(base64_encode(b"abc"), "YWJj");
        assert_eq!(base64_encode(b"ab"), "YWI=");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(
            base64_encode(b"0123456789abcdef"),
            "MDEyMzQ1Njc4OWFiY2RlZg=="
        );
    }
}
