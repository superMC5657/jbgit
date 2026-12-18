//! Local pointer sampling is scoped to an active left-button scrollbar drag.
//! Never synthesize a press or use the desktop position for hit testing.

#[cfg(windows)]
mod platform {
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON},
        },
    };

    pub(super) fn pressed_y() -> Option<f64> {
        let mut point = POINT::default();
        // SAFETY: GetSystemMetrics and GetAsyncKeyState take integer constants;
        // GetCursorPos writes to a valid, local POINT. Only the high bit of
        // GetAsyncKeyState represents the current physical button state, so
        // respect SM_SWAPBUTTON for left-handed mouse configurations.
        unsafe {
            let primary = if GetSystemMetrics(SM_SWAPBUTTON) != 0 {
                VK_RBUTTON
            } else {
                VK_LBUTTON
            };
            (GetAsyncKeyState(i32::from(primary)) < 0 && GetCursorPos(&mut point) != 0)
                .then_some(f64::from(point.y))
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use core_graphics::{
        event::CGEvent,
        event_source::{CGEventSource, CGEventSourceStateID},
    };

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }

    pub(super) fn pressed_y() -> Option<f64> {
        let session = CGEventSourceStateID::CombinedSessionState;
        // SAFETY: CoreGraphics takes a session ID and the left button (0).
        if !unsafe { CGEventSourceButtonState(session as i32, 0) } {
            return None;
        }
        let source = CGEventSource::new(session).ok()?;
        Some(CGEvent::new(source).ok()?.location().y)
    }
}

#[cfg(any(windows, target_os = "macos"))]
pub(super) struct Pointer {
    #[cfg(test)]
    forced_released: bool,
}

#[cfg(any(windows, target_os = "macos"))]
impl Pointer {
    pub(super) fn start() -> Option<Self> {
        platform::pressed_y().map(|_| Self {
            #[cfg(test)]
            forced_released: false,
        })
    }

    pub(super) fn sample(&self) -> Option<f64> {
        #[cfg(test)]
        if self.forced_released {
            return None;
        }
        platform::pressed_y()
    }

    #[cfg(test)]
    pub(super) fn released() -> Self {
        Self {
            forced_released: true,
        }
    }
}

#[cfg(target_os = "linux")]
const STARTING: i32 = i32::MIN;
#[cfg(target_os = "linux")]
const STOPPED: i32 = i32::MAX;

#[cfg(target_os = "linux")]
pub(super) struct Pointer(std::sync::Arc<std::sync::atomic::AtomicI32>);

#[cfg(target_os = "linux")]
impl Pointer {
    // The X server may stall. Neither connection setup nor a round trip belongs
    // in the UI loop. Retain only the newest sample, never a queue of positions.
    pub(super) fn start() -> Option<Self> {
        use std::sync::{
            Arc,
            atomic::{AtomicI32, Ordering},
        };
        use x11rb::{
            connection::Connection,
            protocol::xproto::{ConnectionExt, KeyButMask},
        };
        let display = std::env::var("DISPLAY").ok()?;
        if !(display.starts_with(':') || display.starts_with("unix:")) {
            return None;
        }
        let y = Arc::new(AtomicI32::new(STARTING));
        let weak = Arc::downgrade(&y);
        std::thread::Builder::new()
            .name("scroll-x11".into())
            .spawn(move || {
                let run = || -> Option<()> {
                    let (conn, screen) = x11rb::connect(Some(&display)).ok()?;
                    let root = conn.setup().roots.get(screen)?.root;
                    while weak.strong_count() > 0 {
                        let reply = conn.query_pointer(root).ok()?.reply().ok()?;
                        if !reply.same_screen || !reply.mask.contains(KeyButMask::BUTTON1) {
                            break;
                        }
                        weak.upgrade()?
                            .store(i32::from(reply.root_y), Ordering::Relaxed);
                        std::thread::sleep(std::time::Duration::from_millis(8));
                    }
                    Some(())
                };
                let _ = run();
                if let Some(y) = weak.upgrade() {
                    y.store(STOPPED, Ordering::Relaxed);
                }
            })
            .ok()?;
        Some(Self(y))
    }

    pub(super) fn sample(&self) -> Option<f64> {
        match self.0.load(std::sync::atomic::Ordering::Relaxed) {
            STARTING | STOPPED => None,
            y => Some(f64::from(y)),
        }
    }

    pub(super) fn starting(&self) -> bool {
        self.0.load(std::sync::atomic::Ordering::Relaxed) == STARTING
    }

    #[cfg(test)]
    pub(super) fn released() -> Self {
        Self(std::sync::Arc::new(std::sync::atomic::AtomicI32::new(
            STOPPED,
        )))
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub(super) struct Pointer;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
impl Pointer {
    pub(super) fn start() -> Option<Self> {
        None
    }
    pub(super) fn sample(&self) -> Option<f64> {
        None
    }

    #[cfg(test)]
    pub(super) fn released() -> Self {
        Self
    }
}
