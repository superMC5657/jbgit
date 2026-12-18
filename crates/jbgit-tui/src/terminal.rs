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
#[cfg(any(unix, test))]
mod probe;

use crate::graph::renderer::CellPixelSize;

static SGR_PIXELS: AtomicBool = AtomicBool::new(false);
static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);
static TERMINAL_ACTIVE: AtomicBool = AtomicBool::new(false);

pub type TuiTerminal = Terminal<CrosstermBackend<Stdout>>;

pub struct TerminalGuard {
    terminal: TuiTerminal,
    startup_events: Vec<crossterm::event::Event>,
    pub(crate) pointer: pointer::Input,
}

impl TerminalGuard {
    pub fn take_startup_events(&mut self) -> Vec<crossterm::event::Event> {
        std::mem::take(&mut self.startup_events)
    }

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

    fn init_pointer(&mut self, sgr_probed: bool) {
        let cell = crossterm::terminal::window_size()
            .ok()
            .and_then(|w| CellPixelSize::from_window(w.columns, w.rows, w.width, w.height));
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
        execute!(stdout, EnterAlternateScreen, EnableBracketedPaste)?;
        // Probe before enabling mouse and extended keyboard reports. Never
        // compete with the running EventStream on return from an editor.
        #[cfg(unix)]
        let (sgr_probed, startup_events) = {
            static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            if let Some(&supported) = SUPPORTED.get() {
                (supported, Vec::new())
            } else {
                let cell = crossterm::terminal::window_size()
                    .ok()
                    .and_then(|w| CellPixelSize::from_window(w.columns, w.rows, w.width, w.height));
                let result = if pointer::Mode::should_probe_sgr(cell) {
                    probe::run().inspect_err(|_| restore_terminal())?
                } else {
                    (false, Vec::new())
                };
                let _ = SUPPORTED.set(result.0);
                result
            }
        };
        #[cfg(not(unix))]
        let (sgr_probed, startup_events) = (false, Vec::new());
        execute!(stdout, EnableMouseCapture)?;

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
            startup_events,
            pointer: pointer::Input::new(pointer::Mode::Cells, None),
        };
        guard.init_pointer(sgr_probed);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sgr_probe_replays_user_keys_in_order_and_ignores_terminal_replies() {
        use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
        let (supported, events) = probe::decode("j\x1b[?1016;2$y中\x1b[B\x1b[?62;4;c\r".as_bytes());
        assert!(supported);
        assert_eq!(
            events,
            [
                Event::Key(KeyCode::Char('j').into()),
                Event::Key(KeyCode::Char('中').into()),
                Event::Key(KeyCode::Down.into()),
                Event::Key(KeyCode::Enter.into()),
            ]
        );
        let (supported, events) = probe::decode(b"\x03\x1b[?1016;0$y\x1b[?62;c");
        assert!(!supported);
        assert_eq!(
            events,
            [Event::Key(KeyEvent::new(
                KeyCode::Char('c'),
                KeyModifiers::CONTROL
            ))]
        );
        let (supported, events) = probe::decode(b"\x1b[200~q\x1b[?1016;1$y\x1b[201~");
        assert!(!supported);
        assert_eq!(events, [Event::Paste("q\x1b[?1016;1$y".into())]);
        let (_, keys) = probe::decode(b"\x1bx\x1b[1;5C\x1bOP");
        assert_eq!(
            keys,
            [
                Event::Key(KeyEvent::new(KeyCode::Char('x'), KeyModifiers::ALT)),
                Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::CONTROL)),
                Event::Key(KeyCode::F(1).into()),
            ]
        );
        for (reply, expected) in [
            ("\x1b[?1016;1$y", true),
            ("\x1b[?1016;4$y", false),
            ("\x1b[?62;c", false),
        ] {
            assert_eq!(probe::decode(reply.as_bytes()), (expected, vec![]));
        }
        let (supported, events) = probe::decode(b"q");
        assert!(!supported);
        assert_eq!(events, [Event::Key(KeyCode::Char('q').into())]);
    }

    #[test]
    fn probe_keeps_function_keys_and_never_dispatches_truncated_frames() {
        use crossterm::event::{Event, KeyCode};
        assert_eq!(
            probe::decode(b"\x1b[15~\x1b[19~\x1b[24~").1,
            [5, 8, 12].map(|n| Event::Key(KeyCode::F(n).into()))
        );
        for incomplete in [b"\x1b[?1016;2$".as_slice(), b"\x1b[200~abc", b"\xe4\xb8"] {
            assert!(probe::decode(incomplete).1.is_empty());
        }
    }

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
