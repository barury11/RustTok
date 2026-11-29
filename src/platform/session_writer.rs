//! One bounded, event-driven writer for local preferences and viewing history.
//!
//! DPAPI and disk flushes never run in the render loop. There is at most one
//! active snapshot and one pending snapshot; a newer pending state supersedes
//! an older one. Only this writer owns session.dpapi during its lifetime.

use super::storage;
use crate::app::Session;
use std::{
    io,
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const SESSION_SAVE_MESSAGE: u32 = WM_APP + 6;

#[derive(Clone, Debug)]
pub struct SaveCompletion {
    pub generation: u64,
    pub result: Result<(), String>,
}

#[derive(Default)]
struct Pending {
    generation: u64,
    snapshot: Option<(u64, Session)>,
    closing: bool,
    notice: Option<SaveCompletion>,
    notification_pending: bool,
    last_result: Option<SaveCompletion>,
}

#[derive(Default)]
struct Shared {
    pending: Mutex<Pending>,
    changed: Condvar,
}

impl Shared {
    fn complete(&self, completion: SaveCompletion, notify: impl FnOnce() -> bool) {
        let should_notify = {
            let mut pending = self
                .pending
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            // Coalesce window notifications as well as snapshots. Keep the
            // completion even if the OS queue temporarily rejects a message.
            let should_notify = !pending.notification_pending;
            pending.notification_pending = true;
            pending.notice = Some(completion.clone());
            pending.last_result = Some(completion);
            should_notify
        };
        if should_notify && !notify() {
            self.pending
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .notification_pending = false;
        }
    }

    fn take_completion(&self) -> Option<SaveCompletion> {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending.notification_pending = false;
        pending.notice.take()
    }
}

pub struct SessionWriter {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
}

impl SessionWriter {
    pub fn new(root: PathBuf, hwnd: HWND) -> io::Result<Self> {
        Self::start(hwnd, move |session| storage::save(&root, session))
    }

    fn start(
        hwnd: HWND,
        mut save: impl FnMut(&Session) -> Result<(), String> + Send + 'static,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let worker = Arc::clone(&shared);
        // The window remains alive until this owner joins its worker. Only an
        // integer notification is posted; no pointer crosses the message queue.
        let window = hwnd.0 as isize;
        let thread = thread::Builder::new()
            .name("rusttok-session".into())
            .stack_size(512 * 1024)
            .spawn(move || {
                loop {
                    let work = {
                        let mut pending = worker
                            .pending
                            .lock()
                            .unwrap_or_else(|error| error.into_inner());
                        while pending.snapshot.is_none() && !pending.closing {
                            pending = worker
                                .changed
                                .wait(pending)
                                .unwrap_or_else(|error| error.into_inner());
                        }
                        match pending.snapshot.take() {
                            Some(work) => work,
                            None => break,
                        }
                    };
                    let completion = SaveCompletion {
                        generation: work.0,
                        result: save(&work.1),
                    };
                    drop(work);
                    worker.complete(completion, || {
                        if window == 0 {
                            return true;
                        }
                        // SAFETY: The owner keeps its HWND alive until Drop or
                        // finish has joined this thread. No borrowed data is sent.
                        unsafe {
                            PostMessageW(
                                Some(HWND(window as *mut _)),
                                SESSION_SAVE_MESSAGE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                            .is_ok()
                        }
                    });
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Queue an owned snapshot without doing encryption or disk I/O here.
    pub fn queue(&self, session: &Session) -> Result<u64, String> {
        self.enqueue(session.clone(), false)
    }

    fn enqueue(&self, session: Session, close: bool) -> Result<u64, String> {
        let mut pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if pending.closing {
            return Err("Zapis ustawień został już zamknięty.".into());
        }
        let generation = pending
            .generation
            .checked_add(1)
            .ok_or_else(|| "Przekroczono licznik zapisów ustawień.".to_string())?;
        pending.generation = generation;
        pending.snapshot = Some((generation, session));
        pending.closing = close;
        drop(pending);
        self.shared.changed.notify_one();
        Ok(generation)
    }

    pub fn take_completion(&self) -> Option<SaveCompletion> {
        self.shared.take_completion()
    }

    /// Drain a final snapshot before releasing ownership of session.dpapi.
    /// Calling storage::save concurrently would violate the single writer rule.
    pub fn finish(&mut self, final_session: Session) -> Result<(), String> {
        let generation = self.enqueue(final_session, true)?;
        self.join()?;
        let pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        match &pending.last_result {
            Some(completion) if completion.generation == generation => completion.result.clone(),
            _ => Err("Nie potwierdzono końcowego zapisu ustawień.".into()),
        }
    }

    fn join(&mut self) -> Result<(), String> {
        if let Some(thread) = self.thread.take() {
            thread
                .join()
                .map_err(|_| "Wątek zapisu ustawień zakończył się nieoczekiwanie.".to_string())?;
        }
        Ok(())
    }
}

impl Drop for SessionWriter {
    fn drop(&mut self) {
        // An early application error still drains the last queued snapshot.
        // The normal exit path uses finish and can surface its storage error.
        let mut pending = self
            .shared
            .pending
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        pending.closing = true;
        drop(pending);
        self.shared.changed.notify_one();
        let _ = self.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::mpsc, time::Duration};

    #[test]
    fn pending_snapshots_coalesce_and_final_state_wins() {
        let (started_tx, started_rx) = mpsc::sync_channel(1);
        let (release_tx, release_rx) = mpsc::sync_channel(1);
        let observed = Arc::new(Mutex::new(Vec::new()));
        let values = Arc::clone(&observed);
        let mut writer = SessionWriter::start(HWND::default(), move |session| {
            if values.lock().unwrap().is_empty() {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            values.lock().unwrap().push(session.volume);
            Ok(())
        })
        .unwrap();
        let mut session = Session {
            volume: 0.1,
            ..Session::default()
        };
        writer.queue(&session).unwrap();
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        session.volume = 0.2;
        writer.queue(&session).unwrap();
        session.volume = 0.3;
        writer.queue(&session).unwrap();
        // Hold the first actual write while replacing every pending version.
        session.volume = 0.4;
        let generation = writer.enqueue(session, true).unwrap();
        release_tx.send(()).unwrap();
        writer.join().unwrap();
        assert_eq!(*observed.lock().unwrap(), [0.1, 0.4]);
        let completion = writer.take_completion().unwrap();
        assert_eq!(completion.generation, generation);
        assert!(completion.result.is_ok());
        assert!(writer.take_completion().is_none());
        assert!(writer.queue(&Session::default()).is_err());
    }

    #[test]
    fn final_storage_failure_is_reported_without_false_success() {
        let mut writer = SessionWriter::start(HWND::default(), |_| {
            Err("Symulowany błąd zapisu dysku".into())
        })
        .unwrap();
        let result = writer.finish(Session::default());
        assert_eq!(result, Err("Symulowany błąd zapisu dysku".into()));
        assert!(writer.take_completion().unwrap().result.is_err());
    }

    #[test]
    fn failed_notification_does_not_suppress_future_completion() {
        let shared = Shared::default();
        let notices = std::cell::Cell::new(0);
        for (generation, sent) in [(1, false), (2, true), (3, true)] {
            shared.complete(
                SaveCompletion {
                    generation,
                    result: Ok(()),
                },
                || {
                    notices.set(notices.get() + 1);
                    sent
                },
            );
        }
        assert_eq!(notices.get(), 2, "retry notification, never retry storage");
        assert_eq!(shared.take_completion().unwrap().generation, 3);
        shared.complete(
            SaveCompletion {
                generation: 4,
                result: Ok(()),
            },
            || {
                notices.set(notices.get() + 1);
                true
            },
        );
        assert_eq!(notices.get(), 3);
        assert_eq!(shared.take_completion().unwrap().generation, 4);
    }
}
