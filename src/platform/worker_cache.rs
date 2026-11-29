//! A single cache-maintenance ticket with an explicit UI acknowledgement.
//!
//! The transfer owner emits Ready only after its earlier transfer events. The
//! UI then supplies fresh source pins while holding a short source-change
//! guard. Waiting uses a condition variable; cancellation/shutdown wakes it.

use crate::cache::{CacheClearReport, DiskCache};
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const ACK_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PROTECTED_PATHS: usize = 64;

pub enum CacheClearAck {
    Proceed(Vec<PathBuf>),
    Busy,
}

#[derive(Debug)]
pub enum CacheClearOutcome {
    Finished(CacheClearReport),
    Busy,
    Cancelled,
    Failed(String),
}

struct Handshake {
    awaiting_ack: bool,
    ack: Option<CacheClearAck>,
}

struct Operation {
    id: u64,
    handshake: Mutex<Handshake>,
    wake: Condvar,
    cancelled: AtomicBool,
}

struct State {
    next_id: u64,
    active: Option<Arc<Operation>>,
    shutdown: bool,
}

struct Registry {
    state: Mutex<State>,
    ack_timeout: Duration,
}

pub(super) struct CacheMaintenance {
    registry: Arc<Registry>,
}

pub(super) struct CacheClearTicket {
    registry: Arc<Registry>,
    operation: Arc<Operation>,
}

impl CacheMaintenance {
    pub fn new() -> Self {
        Self::with_timeout(ACK_TIMEOUT)
    }

    fn with_timeout(ack_timeout: Duration) -> Self {
        Self {
            registry: Arc::new(Registry {
                state: Mutex::new(State {
                    next_id: 1,
                    active: None,
                    shutdown: false,
                }),
                ack_timeout,
            }),
        }
    }

    /// No pins are accepted here: the playing file may change before Ready.
    /// A pending/running request owns the only slot until its ticket drops.
    pub fn request(&self) -> Option<CacheClearTicket> {
        let mut state = self
            .registry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if state.shutdown || state.active.is_some() {
            return None;
        }
        let id = state.next_id;
        state.next_id = id.checked_add(1)?;
        let operation = Arc::new(Operation {
            id,
            handshake: Mutex::new(Handshake {
                awaiting_ack: false,
                ack: None,
            }),
            wake: Condvar::new(),
            cancelled: AtomicBool::new(false),
        });
        state.active = Some(Arc::clone(&operation));
        Some(CacheClearTicket {
            registry: Arc::clone(&self.registry),
            operation,
        })
    }

    fn operation(&self, id: u64) -> Option<Arc<Operation>> {
        self.registry
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .active
            .as_ref()
            .filter(|operation| operation.id == id)
            .cloned()
    }

    pub fn acknowledge(&self, id: u64, ack: CacheClearAck) -> bool {
        if matches!(&ack, CacheClearAck::Proceed(paths) if paths.len() > MAX_PROTECTED_PATHS) {
            return false;
        }
        let Some(operation) = self.operation(id) else {
            return false;
        };
        let mut handshake = operation
            .handshake
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !handshake.awaiting_ack
            || handshake.ack.is_some()
            || operation.cancelled.load(Ordering::Acquire)
        {
            return false;
        }
        handshake.ack = Some(ack);
        operation.wake.notify_all();
        true
    }

    pub fn cancel(&self, id: u64) -> bool {
        let Some(operation) = self.operation(id) else {
            return false;
        };
        cancel_operation(&operation);
        true
    }

    pub fn shutdown(&self) {
        let operation = {
            let mut state = self
                .registry
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            state.shutdown = true;
            state.active.clone()
        };
        if let Some(operation) = operation {
            cancel_operation(&operation);
        }
    }
}

fn cancel_operation(operation: &Operation) {
    // Holding the condition's mutex closes the lost-wakeup gap between the
    // worker checking cancellation and atomically entering Condvar::wait.
    let _handshake = operation
        .handshake
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    operation.cancelled.store(true, Ordering::Release);
    operation.wake.notify_all();
}

impl CacheClearTicket {
    pub fn id(&self) -> u64 {
        self.operation.id
    }

    /// The caller owns DiskCache and sends both Ready and the final outcome
    /// independently of the playing transfer's cancellation token. An absent
    /// cache, lost event receiver, timeout, Busy or cancellation never retries.
    pub fn execute(
        self,
        cache: Option<&mut DiskCache>,
        notify_ready: impl FnOnce(u64) -> bool,
    ) -> CacheClearOutcome {
        if self.operation.cancelled.load(Ordering::Acquire) {
            return CacheClearOutcome::Cancelled;
        }
        let Some(cache) = cache else {
            return CacheClearOutcome::Failed("Cache dyskowy jest niedostępny.".into());
        };
        {
            let mut handshake = self
                .operation
                .handshake
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if self.operation.cancelled.load(Ordering::Acquire) {
                return CacheClearOutcome::Cancelled;
            }
            handshake.awaiting_ack = true;
        }
        if !notify_ready(self.id()) {
            return CacheClearOutcome::Cancelled;
        }
        match self.wait_for_ack() {
            Some(CacheClearAck::Proceed(protected)) => {
                match cache.clear_unused(&protected, || {
                    self.operation.cancelled.load(Ordering::Acquire)
                }) {
                    Ok(report) => CacheClearOutcome::Finished(report),
                    Err(error) => CacheClearOutcome::Failed(error.to_string()),
                }
            }
            Some(CacheClearAck::Busy) => CacheClearOutcome::Busy,
            None => CacheClearOutcome::Cancelled,
        }
    }

    fn wait_for_ack(&self) -> Option<CacheClearAck> {
        let deadline = Instant::now() + self.registry.ack_timeout;
        let mut handshake = self
            .operation
            .handshake
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        loop {
            // User cancellation wins over an acknowledgement queued at the
            // same boundary. No cache entry is touched before this check.
            if self.operation.cancelled.load(Ordering::Acquire) {
                handshake.awaiting_ack = false;
                return None;
            }
            if let Some(ack) = handshake.ack.take() {
                handshake.awaiting_ack = false;
                return Some(ack);
            }
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                handshake.awaiting_ack = false;
                return Some(CacheClearAck::Busy);
            };
            let (next, _) = self
                .operation
                .wake
                .wait_timeout(handshake, remaining)
                .unwrap_or_else(|e| e.into_inner());
            handshake = next;
        }
    }
}

impl Drop for CacheClearTicket {
    fn drop(&mut self) {
        {
            let mut state = self
                .registry
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state
                .active
                .as_ref()
                .is_some_and(|operation| Arc::ptr_eq(operation, &self.operation))
            {
                state.active = None;
            }
        }
        cancel_operation(&self.operation);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        io::Write,
        sync::{atomic::AtomicU64, mpsc},
        thread,
    };

    static DIRECTORY_SEQUENCE: AtomicU64 = AtomicU64::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = DIRECTORY_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "rusttok-cache-handshake-test-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn media(cache: &mut DiskCache, name: &str) -> PathBuf {
        cache
            .store_bounded_with(
                &format!("https://example.com/{name}.mp4"),
                &[],
                256,
                |file, _| {
                    file.write_all(&[7; 100])?;
                    Ok(100)
                },
            )
            .unwrap()
    }

    #[test]
    fn fresh_ack_pins_preserve_the_file_prepared_after_the_request() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let previously_playing = media(&mut cache, "old");
        let manager = CacheMaintenance::new();
        let ticket = manager.request().unwrap();
        let id = ticket.id();
        assert!(manager.request().is_none(), "only one ticket may be active");
        assert!(
            !manager.acknowledge(id, CacheClearAck::Proceed(vec![previously_playing.clone()])),
            "a pin snapshot before Ready must not be accepted"
        );
        // The transfer owner finishes this file before emitting Ready. The
        // queued Prepared event can then establish it as the current source.
        let newly_prepared = media(&mut cache, "newly-prepared");
        let outcome = ticket.execute(Some(&mut cache), |ready_id| {
            assert_eq!(ready_id, id);
            assert!(!manager.acknowledge(id + 1, CacheClearAck::Busy));
            assert!(manager.acknowledge(id, CacheClearAck::Proceed(vec![newly_prepared.clone()])));
            assert!(!manager.acknowledge(id, CacheClearAck::Busy));
            true
        });
        let CacheClearOutcome::Finished(report) = outcome else {
            panic!("expected a completed cache operation");
        };
        assert!(report.complete());
        assert_eq!(report.removed_media_files, 1);
        assert_eq!(report.protected_files, 1);
        assert!(!previously_playing.exists());
        assert!(newly_prepared.is_file());
        assert!(newly_prepared.with_extension("json").is_file());

        let next = manager.request().unwrap();
        assert_ne!(next.id(), id);
        assert!(!manager.acknowledge(id, CacheClearAck::Proceed(Vec::new())));
    }

    #[test]
    fn busy_lost_receiver_and_cancelled_ack_never_delete_entries() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let path = media(&mut cache, "retained");
        let manager = CacheMaintenance::new();
        let outcome = manager.request().unwrap().execute(Some(&mut cache), |id| {
            assert!(manager.acknowledge(id, CacheClearAck::Busy));
            true
        });
        assert!(matches!(outcome, CacheClearOutcome::Busy));
        assert!(path.is_file());

        let ticket = manager.request().unwrap();
        assert!(manager.cancel(ticket.id()));
        let outcome = ticket.execute(Some(&mut cache), |_| {
            panic!("an already cancelled request must not emit Ready")
        });
        assert!(matches!(outcome, CacheClearOutcome::Cancelled));
        let outcome = manager
            .request()
            .unwrap()
            .execute(Some(&mut cache), |_| false);
        assert!(matches!(outcome, CacheClearOutcome::Cancelled));

        let outcome = manager.request().unwrap().execute(Some(&mut cache), |id| {
            assert!(manager.acknowledge(id, CacheClearAck::Proceed(Vec::new())));
            assert!(manager.cancel(id));
            true
        });
        assert!(matches!(outcome, CacheClearOutcome::Cancelled));
        assert!(path.is_file() && path.with_extension("json").is_file());
    }

    #[test]
    fn acknowledgement_timeout_is_busy_without_a_retry_or_deletion() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let path = media(&mut cache, "retained");
        let manager = CacheMaintenance::with_timeout(Duration::from_millis(10));
        let mut notices = 0;
        let outcome = manager.request().unwrap().execute(Some(&mut cache), |_| {
            notices += 1;
            true
        });
        assert!(matches!(outcome, CacheClearOutcome::Busy));
        assert_eq!(notices, 1);
        assert!(path.is_file());
    }

    #[test]
    fn cancel_and_shutdown_wake_the_owner_before_any_acknowledgement() {
        for shutdown in [false, true] {
            let temp = TestDir::new();
            let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
            let path = media(&mut cache, "retained");
            let manager = CacheMaintenance::new();
            let ticket = manager.request().unwrap();
            let id = ticket.id();
            let (ready_sender, ready_receiver) = mpsc::sync_channel(0);
            let (finished_sender, finished_receiver) = mpsc::channel();
            let worker = thread::spawn(move || {
                let result = ticket.execute(Some(&mut cache), |id| ready_sender.send(id).is_ok());
                finished_sender.send(result).unwrap();
            });
            assert_eq!(
                ready_receiver.recv_timeout(Duration::from_secs(2)).unwrap(),
                id
            );
            if shutdown {
                manager.shutdown();
            } else {
                assert!(manager.cancel(id));
            }
            assert!(matches!(
                finished_receiver.recv_timeout(Duration::from_secs(2)),
                Ok(CacheClearOutcome::Cancelled)
            ));
            worker.join().unwrap();
            assert!(path.is_file());
            assert_eq!(manager.request().is_none(), shutdown);
        }
    }

    #[test]
    fn unavailable_cache_and_directory_errors_release_the_single_slot() {
        let manager = CacheMaintenance::new();
        assert!(matches!(
            manager.request().unwrap().execute(None, |_| {
                panic!("unavailable cache must fail before Ready")
            }),
            CacheClearOutcome::Failed(_)
        ));

        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        fs::remove_dir(&temp.0).unwrap();
        let outcome = manager.request().unwrap().execute(Some(&mut cache), |id| {
            assert!(manager.acknowledge(id, CacheClearAck::Proceed(Vec::new())));
            true
        });
        assert!(matches!(outcome, CacheClearOutcome::Failed(_)));
        assert!(manager.request().is_some());
    }
}
