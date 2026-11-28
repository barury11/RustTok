//! One bounded, cancellable I/O worker; it never touches the UI or media engine.

use crate::{
    cache::{DEFAULT_CACHE_BYTES, DiskCache},
    tiktok::Video,
};
use std::{
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
    },
    thread::{self, JoinHandle},
};
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const WORKER_MESSAGE: u32 = WM_APP + 2;

enum Task {
    Import(Vec<String>),
    Prefetch {
        url: String,
        protected: Vec<PathBuf>,
    },
}
struct Job {
    generation: u64,
    task: Task,
    cancel: Arc<AtomicBool>,
}
#[derive(Default)]
struct Queue {
    pending: Option<Job>,
    stop: bool,
}
struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
}

pub enum WorkerEvent {
    Imported {
        generation: u64,
        result: Result<Vec<Video>, String>,
    },
    Cached {
        generation: u64,
        url: String,
        result: Result<PathBuf, String>,
    },
}

pub struct IoWorker {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    active_cancel: Arc<AtomicBool>,
    pub events: Receiver<WorkerEvent>,
    generation: u64,
}

impl IoWorker {
    pub fn new(hwnd: HWND, cache_root: PathBuf) -> std::io::Result<Self> {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue::default()),
            ready: Condvar::new(),
        });
        let thread_shared = Arc::clone(&shared);
        let (sender, events) = mpsc::channel();
        let target = hwnd.0 as isize;
        let thread = thread::Builder::new()
            .name("rusttok-io".into())
            .spawn(move || {
                let mut cache = DiskCache::new(cache_root, DEFAULT_CACHE_BYTES).ok();
                loop {
                    let job = {
                        let mut queue = thread_shared
                            .queue
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        while queue.pending.is_none() && !queue.stop {
                            queue = thread_shared
                                .ready
                                .wait(queue)
                                .unwrap_or_else(|e| e.into_inner());
                        }
                        if queue.stop {
                            break;
                        }
                        queue.pending.take().expect("queue predicate checked")
                    };
                    let result = match job.task {
                        Task::Import(inputs) => {
                            let result = (|| {
                                let mut videos = Vec::new();
                                for input in inputs {
                                    if job.cancel.load(Ordering::Acquire) {
                                        return Err("Anulowano import.".into());
                                    }
                                    let found = crate::network::resolve_input(&input, &job.cancel)
                                        .map_err(|e| e.to_string())?;
                                    videos.extend(found);
                                    if videos.len() > crate::app::MAX_SESSION_ITEMS {
                                        return Err("Lista przekracza limit 10 000 filmów.".into());
                                    }
                                }
                                Ok(videos)
                            })();
                            WorkerEvent::Imported {
                                generation: job.generation,
                                result,
                            }
                        }
                        Task::Prefetch { url, protected } => {
                            let result = cache
                                .as_mut()
                                .ok_or_else(|| "Cache dyskowy jest niedostępny.".to_string())
                                .and_then(|cache| {
                                    cache
                                        .ensure(&url, &job.cancel, &protected)
                                        .map_err(|e| e.to_string())
                                });
                            WorkerEvent::Cached {
                                generation: job.generation,
                                url,
                                result,
                            }
                        }
                    };
                    if !job.cancel.load(Ordering::Acquire) && sender.send(result).is_ok() {
                        // SAFETY: Only integer data is posted. Drop joins this worker
                        // before the application destroys the target window.
                        let _ = unsafe {
                            PostMessageW(
                                Some(HWND(target as *mut _)),
                                WORKER_MESSAGE,
                                WPARAM(0),
                                LPARAM(0),
                            )
                        };
                    }
                }
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
            active_cancel: Arc::new(AtomicBool::new(false)),
            events,
            generation: 0,
        })
    }

    fn submit(&mut self, task: Task) -> u64 {
        self.active_cancel.store(true, Ordering::Release);
        self.active_cancel = Arc::new(AtomicBool::new(false));
        self.generation = self.generation.wrapping_add(1);
        let job = Job {
            generation: self.generation,
            task,
            cancel: Arc::clone(&self.active_cancel),
        };
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending = Some(job);
        self.shared.ready.notify_one();
        self.generation
    }

    pub fn import(&mut self, inputs: Vec<String>) -> u64 {
        self.submit(Task::Import(inputs))
    }
    pub fn prefetch(&mut self, url: String, protected: Vec<PathBuf>) -> u64 {
        self.submit(Task::Prefetch { url, protected })
    }
    pub fn cancel(&mut self) {
        self.active_cancel.store(true, Ordering::Release);
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending = None;
    }
}

impl Drop for IoWorker {
    fn drop(&mut self) {
        self.cancel();
        self.shared
            .queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop = true;
        self.shared.ready.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
