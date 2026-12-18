//! Local pointer sampling is scoped to an active left-button scrollbar drag.
//! Never synthesize a press or use the desktop position for hit testing.

#[cfg(windows)]
mod platform {
    use super::Sample;
    use windows_sys::Win32::{
        Foundation::POINT,
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON},
            WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SM_SWAPBUTTON},
        },
    };

    pub(super) fn sample() -> Sample {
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
            if GetAsyncKeyState(i32::from(primary)) >= 0 {
                Sample::Released
            } else if GetCursorPos(&mut point) == 0 {
                Sample::Unavailable
            } else {
                Sample::Pressed(f64::from(point.y))
            }
        }
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::Sample;
    use core_graphics::{
        event::CGEvent,
        event_source::{CGEventSource, CGEventSourceStateID},
    };

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    }

    pub(super) fn sample() -> Sample {
        let session = CGEventSourceStateID::CombinedSessionState;
        // SAFETY: CoreGraphics takes a session ID and the left button (0).
        if !unsafe { CGEventSourceButtonState(session as i32, 0) } {
            return Sample::Released;
        }
        match CGEventSource::new(session).and_then(CGEvent::new) {
            Ok(event) => Sample::Pressed(event.location().y),
            Err(_) => Sample::Unavailable,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Sample {
    #[cfg(any(target_os = "linux", test))]
    Starting,
    Pressed(f64),
    Released,
    Unavailable,
}

#[derive(Default)]
pub(super) struct Sampler {
    #[cfg(target_os = "linux")]
    worker: Option<x11::Worker>,
}

pub(super) enum Pointer {
    #[cfg(not(target_os = "linux"))]
    Local,
    #[cfg(target_os = "linux")]
    X11(x11::Latest),
    #[cfg(test)]
    Simulated(Sample),
}

impl Pointer {
    pub(super) fn sample(&self) -> Sample {
        match self {
            #[cfg(any(windows, target_os = "macos"))]
            Self::Local => platform::sample(),
            #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
            Self::Local => Sample::Unavailable,
            #[cfg(target_os = "linux")]
            Self::X11(latest) => latest.sample(),
            #[cfg(test)]
            Self::Simulated(value) => *value,
        }
    }
}

impl Sampler {
    #[cfg(not(target_os = "linux"))]
    pub(super) fn start(&mut self) -> Option<Pointer> {
        let pointer = Pointer::Local;
        matches!(pointer.sample(), Sample::Pressed(_)).then_some(pointer)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn start(&mut self) -> Option<Pointer> {
        if self.worker.is_none() {
            self.worker = x11::spawn();
        }
        let worker = self.worker.as_ref()?;
        let latest = x11::Latest::default();
        // A slow X server must not block the UI or queue stale drags indefinitely.
        if let Err(error) = worker.try_send(std::sync::Arc::downgrade(&latest.0)) {
            if matches!(error, std::sync::mpsc::TrySendError::Disconnected(_)) {
                self.worker = None;
            }
            return None;
        }
        Some(Pointer::X11(latest))
    }
}

#[cfg(any(target_os = "linux", test))]
mod x11 {
    use super::Sample;
    use std::sync::{Arc, Mutex, Weak, mpsc};
    #[cfg(target_os = "linux")]
    use x11rb::{
        connection::Connection,
        protocol::xproto::{ConnectionExt, KeyButMask},
        rust_connection::RustConnection,
    };

    use std::time::{Duration, Instant};

    // A live X connection can stall without returning an error. Give the
    // worker several sampling periods before handing control back to cells.
    const MAX_SAMPLE_AGE: Duration = Duration::from_millis(100);
    type Slot = Mutex<(Instant, Sample)>;
    pub(in crate::terminal) struct Latest(pub(super) Arc<Slot>);
    pub(super) type Worker = mpsc::SyncSender<Weak<Slot>>;

    impl Default for Latest {
        fn default() -> Self {
            Self(Arc::new(Mutex::new((Instant::now(), Sample::Starting))))
        }
    }

    impl Latest {
        pub(super) fn sample(&self) -> Sample {
            let (at, sample) = *self.0.lock().unwrap_or_else(|e| e.into_inner());
            if sample != Sample::Released && at.elapsed() >= MAX_SAMPLE_AGE {
                Sample::Unavailable
            } else {
                sample
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn spawn() -> Option<Worker> {
        let display = std::env::var("DISPLAY").ok()?;
        if !(display.starts_with(':') || display.starts_with("unix:")) {
            return None;
        }
        let mut connection = None;
        spawn_worker(move || {
            let sample = query(&display, &mut connection).unwrap_or(Sample::Unavailable);
            if sample == Sample::Unavailable {
                connection = None;
            }
            sample
        })
    }

    fn spawn_worker(mut sample_pointer: impl FnMut() -> Sample + Send + 'static) -> Option<Worker> {
        let (tx, rx) = mpsc::sync_channel::<Weak<Slot>>(1);
        std::thread::Builder::new()
            .name("scroll-x11".into())
            .spawn(move || {
                // One connection per terminal. Sleep on recv between drags. Each
                // drag owns its own sample so a late reply cannot affect the next.
                while let Ok(latest) = rx.recv() {
                    while latest.strong_count() > 0 {
                        let at = Instant::now();
                        let sample = sample_pointer();
                        let Some(slot) = latest.upgrade() else { break };
                        *slot.lock().unwrap_or_else(|e| e.into_inner()) = (at, sample);
                        drop(slot);
                        if !matches!(sample, Sample::Pressed(_)) {
                            break;
                        }
                        std::thread::sleep(super::super::pointer::SAMPLE_PERIOD);
                    }
                }
            })
            .ok()?;
        Some(tx)
    }

    #[test]
    fn stalled_x11_samples_expire_without_faking_a_button_release() {
        let latest = Latest::default();
        let stale = Instant::now() - MAX_SAMPLE_AGE;
        for sample in [Sample::Starting, Sample::Pressed(90.)] {
            *latest.0.lock().unwrap() = (stale, sample);
            assert_eq!(latest.sample(), Sample::Unavailable);
        }
        *latest.0.lock().unwrap() = (stale, Sample::Released);
        assert_eq!(latest.sample(), Sample::Released);
    }

    #[test]
    fn worker_reuses_a_thread_and_discards_late_replies_between_drags() {
        let (requests, pending) = mpsc::channel();
        let (replies, responses) = mpsc::channel();
        let worker = spawn_worker(move || {
            requests.send(std::thread::current().id()).unwrap();
            responses.recv().unwrap()
        })
        .unwrap();
        let timeout = Duration::from_secs(2);
        let first = Latest::default();
        worker.send(Arc::downgrade(&first.0)).unwrap();
        let id = pending.recv_timeout(timeout).unwrap();
        drop(first);
        let second = Latest::default();
        worker.send(Arc::downgrade(&second.0)).unwrap();
        replies.send(Sample::Pressed(123.)).unwrap();
        assert_eq!(pending.recv_timeout(timeout).unwrap(), id);
        assert_eq!(second.0.lock().unwrap().1, Sample::Starting);
        replies.send(Sample::Released).unwrap();
        drop(worker);
        // The channel disconnects when the worker exits after delivering the reply.
        assert_eq!(
            pending.recv_timeout(timeout),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
        assert_eq!(second.sample(), Sample::Released);
    }

    #[cfg(target_os = "linux")]
    fn query(display: &str, connection: &mut Option<(RustConnection, usize)>) -> Option<Sample> {
        if connection.is_none() {
            *connection = x11rb::connect(Some(display)).ok();
        }
        let (conn, screen) = connection.as_ref()?;
        let root = conn.setup().roots.get(*screen)?.root;
        let reply = conn.query_pointer(root).ok()?.reply().ok()?;
        if !reply.same_screen {
            return None;
        }
        Some(if reply.mask.contains(KeyButMask::BUTTON1) {
            Sample::Pressed(f64::from(reply.root_y))
        } else {
            Sample::Released
        })
    }
}
