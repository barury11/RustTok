//! Two bounded, cancellable I/O queues, with one shared native cookie session.
//!
//! Control requests never cancel a playing transfer. Only selecting another
//! post, stopping playback or shutdown cancels the separate transfer queue.

use super::worker_cache::{CacheClearAck, CacheClearOutcome, CacheClearTicket, CacheMaintenance};
use super::worker_captions::{self, CaptionRequest};
use crate::{
    cache::{DEFAULT_CACHE_BYTES, DiskCache, MAX_MEDIA_BYTES},
    captions::{CaptionTimeline, MAX_CAPTION_BYTES},
    media::byte_stream::{ProgressiveWriter, SourceHandle, StartupKind},
    network::{HttpClient, RequestPolicy, check_cancelled, cookies::CookieSession},
    renderer::photos::{BgraFrame, MAX_PHOTO_BYTES, PhotoDecoder},
    tiktok::{
        ImportError, MediaSource, Video, VideoQuality,
        client::{BrowseRequest, BrowseResult, PostMetadata},
    },
};
use std::{
    cell::Cell,
    collections::VecDeque,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use url::Url;
use windows::Win32::{
    Foundation::{HWND, LPARAM, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

pub const WORKER_MESSAGE: u32 = WM_APP + 2;
const MAX_FRESH_POSTS: usize = 64;
const FRESH_POST_AGE: Duration = Duration::from_secs(5 * 60);
const MAX_SOURCE_ATTEMPTS: usize = 6;
const MAX_PHOTO_AUDIO_BYTES: u64 = 16 * 1024 * 1024;
static SPOOL_SEQUENCE: AtomicU64 = AtomicU64::new(1);

enum Task {
    Import(Vec<String>),
    Browse(BrowseRequest),
    Photo { video: Video, index: usize },
    Captions(Box<CaptionRequest>),
}
enum TransferTask {
    Video {
        video: Video,
        protected: Vec<PathBuf>,
        streaming: bool,
        quality: VideoQuality,
    },
    PhotoAudio {
        video: Video,
        music_url: String,
        protected: Vec<PathBuf>,
    },
    ClearCache(CacheClearTicket),
}
struct Job<T> {
    generation: u64,
    task: T,
    cancel: Arc<AtomicBool>,
}
struct Queue<T> {
    pending: Option<Job<T>>,
    maintenance: Option<Job<T>>,
    stop: bool,
}
struct Shared<T> {
    queue: Mutex<Queue<T>>,
    ready: Condvar,
}

impl<T> Shared<T> {
    fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                pending: None,
                maintenance: None,
                stop: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn next(&self) -> Option<Job<T>> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while queue.pending.is_none() && queue.maintenance.is_none() && !queue.stop {
            queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        if queue.stop {
            None
        } else {
            queue.maintenance.take().or_else(|| queue.pending.take())
        }
    }

    fn submit(&self, job: Job<T>) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).pending = Some(job);
        self.ready.notify_one();
    }

    fn submit_maintenance(&self, job: Job<T>) -> bool {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.stop || queue.maintenance.is_some() {
            return false;
        }
        queue.maintenance = Some(job);
        drop(queue);
        self.ready.notify_one();
        true
    }

    fn clear(&self) {
        self.queue.lock().unwrap_or_else(|e| e.into_inner()).pending = None;
    }

    fn clear_maintenance(&self) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .maintenance = None;
    }

    fn stop(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.stop = true;
        queue.pending = None;
        queue.maintenance = None;
        drop(queue);
        self.ready.notify_one();
    }
}

pub enum WorkerEvent {
    Imported {
        generation: u64,
        result: Result<Vec<Video>, String>,
    },
    Browsed {
        generation: u64,
        request: BrowseRequest,
        result: Result<BrowseResult, String>,
    },
    Prepared {
        generation: u64,
        result: Result<PreparedVideo, String>,
    },
    StreamStarted {
        generation: u64,
        video: Video,
        requested_source: String,
        source: SourceHandle,
        metadata: Option<PostMetadata>,
    },
    StreamFinished {
        generation: u64,
        result: Result<(), String>,
    },
    PhotoReady {
        generation: u64,
        index: usize,
        result: Result<PreparedPhoto, String>,
    },
    PhotoAudioReady {
        generation: u64,
        requested_post: String,
        result: Result<PathBuf, String>,
    },
    CacheClearReady {
        request_id: u64,
    },
    CacheCleared {
        request_id: u64,
        outcome: CacheClearOutcome,
    },
    CaptionsReady {
        request_id: u64,
        video_key: String,
        result: Result<CaptionTimeline, String>,
    },
}

pub struct PreparedVideo {
    pub video: Video,
    pub requested_source: String,
    pub path: PathBuf,
    pub metadata: Option<PostMetadata>,
}

pub struct PreparedPhoto {
    pub video: Video,
    pub requested_source: String,
    pub index: usize,
    pub metadata: PostMetadata,
    pub frame: BgraFrame,
}

#[derive(Clone)]
struct EventSink {
    sender: Sender<WorkerEvent>,
    target: isize,
}

impl EventSink {
    fn send(&self, cancel: &AtomicBool, event: WorkerEvent) -> bool {
        if cancel.load(Ordering::Acquire) || self.sender.send(event).is_err() {
            return false;
        }
        // SAFETY: Only an integer notification is posted. IoWorker joins both
        // owned threads before the application destroys its target window.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.target as *mut _)),
                WORKER_MESSAGE,
                WPARAM(0),
                LPARAM(0),
            )
        };
        true
    }
}

fn http_client<'a>(
    slot: &'a mut Option<HttpClient>,
    cookies: &CookieSession,
) -> Result<&'a HttpClient, ImportError> {
    if slot.is_none() {
        *slot = Some(HttpClient::with_session(cookies.clone())?);
    }
    slot.as_ref()
        .ok_or_else(|| ImportError::Network("Nie można utworzyć sesji HTTPS.".into()))
}

struct FreshPost {
    original_url: String,
    id: String,
    metadata: PostMetadata,
    received_at: Instant,
}

/// Both queues share these bounded metadata and their native cookie session.
/// No network call is made while holding this cache's outer mutex.
#[derive(Default)]
struct FreshPosts {
    entries: VecDeque<FreshPost>,
}

impl FreshPosts {
    fn prune(&mut self, now: Instant) {
        self.entries.retain(|entry| {
            now.checked_duration_since(entry.received_at)
                .is_some_and(|age| age < FRESH_POST_AGE)
        });
    }

    fn remember_page(&mut self, page: &BrowseResult, now: Instant) {
        self.prune(now);
        // Keep the beginning of a large result, since it will be selected and
        // prefetched first. A large page must not evict its own first post.
        for video in page.videos.iter().take(MAX_FRESH_POSTS).rev() {
            if let Some(metadata) = page.metadata.get(&video.id) {
                self.remember(video, metadata, now);
            }
        }
    }

    fn remember(&mut self, video: &Video, metadata: &PostMetadata, now: Instant) {
        self.prune(now);
        // Public profile embeds omit duration and publish a single address
        // without codec metadata. Resolve their full video page first so the
        // provider can select an H.264 source compatible with Windows.
        let Some(original_url) = video.original_url.as_deref() else {
            return;
        };
        let valid_source = match &video.source {
            MediaSource::Https(source) => {
                video.duration.is_some() && metadata.media_candidates.contains(source)
            }
            MediaSource::Photos(source) => source == original_url && metadata.photo.is_some(),
            MediaSource::Local(_) => false,
        };
        if crate::tiktok::validate_tiktok_url(original_url).is_err() || !valid_source {
            return;
        }
        self.entries
            .retain(|entry| entry.original_url != original_url);
        self.entries.push_front(FreshPost {
            original_url: original_url.into(),
            id: video.id.clone(),
            metadata: metadata.clone(),
            received_at: now,
        });
        self.entries.truncate(MAX_FRESH_POSTS);
    }

    fn lookup(&mut self, video: &Video, now: Instant) -> Option<PostMetadata> {
        self.prune(now);
        let original_url = video.original_url.as_deref()?;
        self.entries
            .iter()
            .find(|entry| {
                entry.original_url == original_url
                    && entry.id == video.id
                    && match &video.source {
                        MediaSource::Https(source) => {
                            entry.metadata.media_candidates.contains(source)
                        }
                        MediaSource::Photos(source) => {
                            source == original_url && entry.metadata.photo.is_some()
                        }
                        MediaSource::Local(_) => false,
                    }
            })
            .map(|entry| entry.metadata.clone())
    }

    fn remove(&mut self, video: &Video) {
        if let Some(original_url) = &video.original_url {
            self.entries
                .retain(|entry| &entry.original_url != original_url);
        }
    }
}

/// Refresh exactly the requested post, preserving the user's saved identity.
fn refresh_post(
    client: &HttpClient,
    fresh: &Mutex<FreshPosts>,
    video: &mut Video,
    referrer: &Url,
    cancel: &AtomicBool,
) -> Result<Option<PostMetadata>, ImportError> {
    let mut page = crate::network::browse(
        client,
        &BrowseRequest::Video(referrer.as_str().into()),
        cancel,
    )?;
    let mut refreshed = page
        .videos
        .into_iter()
        .find(|item| item.id == video.id)
        .ok_or_else(|| {
            ImportError::Unavailable("TikTok zwrócił inny lub niedostępny post.".into())
        })?;
    let metadata = page.metadata.remove(&refreshed.id);
    refreshed.original_url = video.original_url.clone();
    if matches!(refreshed.source, MediaSource::Photos(_)) {
        refreshed.source = MediaSource::Photos(referrer.as_str().into());
    }
    if let Some(metadata) = &metadata {
        fresh.lock().unwrap_or_else(|e| e.into_inner()).remember(
            &refreshed,
            metadata,
            Instant::now(),
        );
    }
    *video = refreshed;
    Ok(metadata)
}

struct DownloadFailure {
    error: ImportError,
    refreshable: bool,
    try_next: bool,
}

fn stops_media_attempts(error: &ImportError) -> bool {
    matches!(
        error,
        ImportError::Cancelled
            | ImportError::RateLimited { .. }
            | ImportError::AccessDenied { .. }
            | ImportError::VerificationRequired
            | ImportError::UnexpectedMedia(_)
    )
}

impl DownloadFailure {
    fn candidate(error: ImportError) -> Self {
        let try_next = !stops_media_attempts(&error);
        let refreshable = matches!(
            &error,
            ImportError::Network(_) | ImportError::Unavailable(_)
        );
        Self {
            error,
            refreshable,
            try_next,
        }
    }
}

impl From<ImportError> for DownloadFailure {
    fn from(error: ImportError) -> Self {
        Self {
            error,
            refreshable: false,
            try_next: false,
        }
    }
}

/// Shared by actual video and image transfers. A refusal cannot be overwritten
/// by a later successful CDN candidate or turned into a metadata refresh.
fn try_media_candidates<I: IntoIterator, T>(
    candidates: I,
    mut attempt: impl FnMut(I::Item) -> Result<T, DownloadFailure>,
) -> Result<T, DownloadFailure> {
    let mut last_error = None;
    for candidate in candidates {
        match attempt(candidate) {
            Ok(value) => return Ok(value),
            Err(failure) if !failure.try_next || stops_media_attempts(&failure.error) => {
                return Err(failure);
            }
            Err(failure) => last_error = Some(failure),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        ImportError::Unavailable("Brak dostępnego pliku multimedialnego.".into()).into()
    }))
}

/// Refresh at most once, and only after a recoverable failure of media whose
/// metadata was reused from memory. Neither branch repeats an access refusal.
fn with_one_metadata_refresh<T>(
    first: Result<T, DownloadFailure>,
    from_fresh_page: bool,
    refresh: impl FnOnce() -> Result<T, ImportError>,
) -> Result<T, ImportError> {
    match first {
        Ok(value) => Ok(value),
        Err(failure)
            if from_fresh_page && failure.refreshable && !stops_media_attempts(&failure.error) =>
        {
            refresh()
        }
        Err(failure) => Err(failure.error),
    }
}

fn media_candidates(
    video: &Video,
    metadata: Option<&PostMetadata>,
    quality: &VideoQuality,
) -> Result<Vec<String>, ImportError> {
    if let Some(variant) = quality.selected_variant(
        &video.id,
        metadata.map_or(&[], |metadata| &metadata.media_variants),
    )? {
        // Mirrors are interchangeable only within this exact published
        // encoding. Do not append the previous source or Auto fallbacks.
        return Ok(variant
            .urls
            .iter()
            .take(MAX_SOURCE_ATTEMPTS)
            .cloned()
            .collect());
    }
    let mut candidates = metadata
        .map(|metadata| metadata.media_candidates.clone())
        .unwrap_or_default();
    if let MediaSource::Https(source) = &video.source
        && !candidates.contains(source)
    {
        candidates.insert(0, source.clone());
    }
    candidates.truncate(MAX_SOURCE_ATTEMPTS);
    Ok(candidates)
}

fn cached_requested_source(
    cache: &mut DiskCache,
    source: &str,
    quality: &VideoQuality,
) -> Option<PathBuf> {
    // Before metadata selection, the previous source cannot establish that it
    // is the user's newly chosen encoding. Exact-quality lookup occurs only
    // inside TransferContext::candidates, after filtering its published group.
    (*quality == VideoQuality::Auto)
        .then(|| cache.lookup(source))
        .flatten()
}

/// The path is owned by either SourceHandle or this file guard, never both.
struct CompleteSpool {
    file: Option<File>,
    path: PathBuf,
}
impl Drop for CompleteSpool {
    fn drop(&mut self) {
        self.file.take();
        let _ = fs::remove_file(&self.path);
    }
}

enum BodyStorage {
    Progressive {
        source: SourceHandle,
        writer: Option<ProgressiveWriter>,
    },
    Complete(CompleteSpool),
}

struct StartNotice<'a> {
    sink: &'a EventSink,
    generation: u64,
    video: &'a Video,
    requested_source: &'a str,
    metadata: Option<&'a PostMetadata>,
    cancel: &'a AtomicBool,
    started: &'a Cell<bool>,
    enabled: bool,
}

struct DownloadBody<'a> {
    storage: BodyStorage,
    notice: StartNotice<'a>,
}

impl<'a> DownloadBody<'a> {
    fn new(
        root: &Path,
        total: Option<u64>,
        cancel: Arc<AtomicBool>,
        notice: StartNotice<'a>,
    ) -> Result<Self, ImportError> {
        for _ in 0..32 {
            let number = SPOOL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = root.join(format!(
                "rusttok-stream-{}-{number}.media.part",
                std::process::id()
            ));
            let storage = match total {
                Some(total) => match SourceHandle::create(&path, total, Arc::clone(&cancel)) {
                    Ok((source, writer)) => BodyStorage::Progressive {
                        source,
                        writer: Some(writer),
                    },
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                },
                None => match OpenOptions::new().write(true).create_new(true).open(&path) {
                    Ok(file) => BodyStorage::Complete(CompleteSpool {
                        file: Some(file),
                        path,
                    }),
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error.into()),
                },
            };
            return Ok(Self { storage, notice });
        }
        Err(ImportError::Unavailable(
            "Nie można utworzyć pliku strumienia.".into(),
        ))
    }

    fn path(&self) -> &Path {
        match &self.storage {
            BodyStorage::Progressive { source, .. } => source.path(),
            BodyStorage::Complete(spool) => &spool.path,
        }
    }

    fn finish(&mut self) -> Result<(), ImportError> {
        match &mut self.storage {
            BodyStorage::Progressive { writer, .. } => {
                writer
                    .take()
                    .ok_or_else(|| ImportError::Unavailable("Strumień już zamknięty.".into()))?
                    .finish()?;
            }
            BodyStorage::Complete(spool) => {
                if let Some(mut file) = spool.file.take() {
                    file.flush()?;
                }
            }
        }
        Ok(())
    }
}

impl Write for DownloadBody<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let count = match &mut self.storage {
            BodyStorage::Progressive { writer, .. } => writer
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "Stream completed"))?
                .write(bytes)?,
            BodyStorage::Complete(spool) => spool
                .file
                .as_mut()
                .ok_or_else(|| io::Error::new(io::ErrorKind::BrokenPipe, "Download completed"))?
                .write(bytes)?,
        };
        if self.notice.enabled
            && !self.notice.started.get()
            && let BodyStorage::Progressive { source, .. } = &self.storage
        {
            let progress = source.snapshot();
            if progress.startup == StartupKind::FastStart
                && progress.downloaded_bytes < progress.total_bytes
            {
                let accepted = self.notice.sink.send(
                    self.notice.cancel,
                    WorkerEvent::StreamStarted {
                        generation: self.notice.generation,
                        video: self.notice.video.clone(),
                        requested_source: self.notice.requested_source.into(),
                        source: source.clone(),
                        metadata: self.notice.metadata.cloned(),
                    },
                );
                if !accepted {
                    source.close();
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "Stream cancelled",
                    ));
                }
                self.notice.started.set(true);
            }
        }
        Ok(count)
    }

    fn flush(&mut self) -> io::Result<()> {
        match &mut self.storage {
            BodyStorage::Progressive { writer, .. } => writer.as_mut().map_or(Ok(()), Write::flush),
            BodyStorage::Complete(spool) => spool.file.as_mut().map_or(Ok(()), Write::flush),
        }
    }
}

enum TransferOutcome {
    Streamed,
    Cached { source: String, path: PathBuf },
}

struct TransferContext<'a> {
    client: &'a HttpClient,
    cache: &'a mut DiskCache,
    protected: &'a [PathBuf],
    cancel: &'a Arc<AtomicBool>,
    sink: &'a EventSink,
    generation: u64,
    requested_source: &'a str,
    started: &'a Cell<bool>,
    streaming: bool,
    quality: &'a VideoQuality,
}

impl TransferContext<'_> {
    fn candidates(
        &mut self,
        video: &Video,
        metadata: Option<&PostMetadata>,
        referrer: Option<&Url>,
    ) -> Result<TransferOutcome, DownloadFailure> {
        try_media_candidates(
            media_candidates(video, metadata, self.quality)?,
            |address| {
                check_cancelled(self.cancel)?;
                let url = crate::tiktok::validate_media_url(&address)?;
                if let Some(path) = self.cache.lookup(&address) {
                    return Ok(TransferOutcome::Cached {
                        source: address,
                        path,
                    });
                }
                self.cache.reserve_stream(self.protected)?;
                let mut candidate = video.clone();
                candidate.source = MediaSource::Https(address.clone());
                let notice = StartNotice {
                    sink: self.sink,
                    generation: self.generation,
                    video: &candidate,
                    requested_source: self.requested_source,
                    metadata,
                    cancel: self.cancel,
                    started: self.started,
                    enabled: self.streaming,
                };
                let root = self.cache.root().to_path_buf();
                let limit = MAX_MEDIA_BYTES.min(self.cache.quota_bytes());
                let transfer =
                    self.client
                        .download_started(&url, referrer, limit, self.cancel, |length| {
                            DownloadBody::new(&root, length, Arc::clone(self.cancel), notice)
                        });
                let result = transfer.and_then(|(mut body, bytes)| {
                    body.finish()?;
                    if self.started.get() {
                        return Ok(TransferOutcome::Streamed);
                    }
                    // Unknown lengths, non-faststart MP4 and other containers use
                    // the exact complete-file cache path. No early playback claim.
                    let path = self
                        .cache
                        .store_with(&address, self.protected, |file, limit| {
                            check_cancelled(self.cancel)?;
                            if bytes == 0 || bytes > limit {
                                return Err(ImportError::TooLarge);
                            }
                            let mut input = File::open(body.path())?.take(limit);
                            let mut copied = 0u64;
                            let mut buffer = [0u8; 64 * 1024];
                            loop {
                                check_cancelled(self.cancel)?;
                                let count = input.read(&mut buffer)?;
                                if count == 0 {
                                    break;
                                }
                                file.write_all(&buffer[..count])?;
                                copied += count as u64;
                            }
                            Ok(copied)
                        })?;
                    Ok(TransferOutcome::Cached {
                        source: address.clone(),
                        path,
                    })
                });
                match result {
                    Ok(outcome) => Ok(outcome),
                    Err(error) if self.started.get() => Err(error.into()),
                    Err(error) => Err(DownloadFailure::candidate(error)),
                }
            },
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn prepare_video(
    client: &HttpClient,
    cache: &mut DiskCache,
    fresh: &Mutex<FreshPosts>,
    mut video: Video,
    protected: &[PathBuf],
    cancel: &Arc<AtomicBool>,
    sink: &EventSink,
    generation: u64,
    started: &Cell<bool>,
    streaming: bool,
    quality: &VideoQuality,
) -> Result<Option<PreparedVideo>, ImportError> {
    check_cancelled(cancel)?;
    let requested_source = match &video.source {
        MediaSource::Https(url) => url.clone(),
        MediaSource::Local(_) | MediaSource::Photos(_) => {
            return Err(ImportError::InvalidInput(
                "To źródło nie jest filmem HTTPS.".into(),
            ));
        }
    };
    if let Some(path) = cached_requested_source(cache, &requested_source, quality) {
        return Ok(Some(PreparedVideo {
            video,
            requested_source,
            path,
            metadata: None,
        }));
    }
    let referrer = video
        .original_url
        .as_deref()
        .and_then(|url| crate::tiktok::validate_tiktok_url(url).ok());
    let mut metadata = fresh
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lookup(&video, Instant::now());
    let from_fresh_page = metadata.is_some();
    if let Some(referrer) = &referrer
        && !from_fresh_page
    {
        metadata = refresh_post(client, fresh, &mut video, referrer, cancel)?;
    }
    let mut context = TransferContext {
        client,
        cache,
        protected,
        cancel,
        sink,
        generation,
        requested_source: &requested_source,
        started,
        streaming,
        quality,
    };
    let first = context.candidates(&video, metadata.as_ref(), referrer.as_ref());
    let outcome = with_one_metadata_refresh(
        first,
        from_fresh_page && referrer.is_some() && !started.get(),
        || {
            let referrer = referrer.as_ref().ok_or_else(|| {
                ImportError::InvalidInput("Brak strony źródłowej tego filmu.".into())
            })?;
            check_cancelled(cancel)?;
            fresh
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&video);
            metadata = refresh_post(client, fresh, &mut video, referrer, cancel)?;
            context
                .candidates(&video, metadata.as_ref(), Some(referrer))
                .map_err(|failure| failure.error)
        },
    )?;
    match outcome {
        TransferOutcome::Streamed => Ok(None),
        TransferOutcome::Cached { source, path } => {
            video.source = MediaSource::Https(source);
            Ok(Some(PreparedVideo {
                video,
                requested_source,
                path,
                metadata,
            }))
        }
    }
}

fn download_photo(
    client: &HttpClient,
    decoder: &PhotoDecoder,
    metadata: &PostMetadata,
    index: usize,
    referrer: &Url,
    cancel: &AtomicBool,
) -> Result<BgraFrame, DownloadFailure> {
    let image = metadata
        .photo
        .as_ref()
        .and_then(|post| post.images.get(index))
        .ok_or_else(|| ImportError::InvalidInput("Nie ma zdjęcia o tym numerze.".into()))?;
    try_media_candidates(&image.urls, |address| {
        check_cancelled(cancel)?;
        let url = crate::tiktok::validate_media_url(address)?;
        let result = client.get_bytes_with_referrer(
            &url,
            RequestPolicy::PublicHttps,
            Some(referrer),
            MAX_PHOTO_BYTES,
            cancel,
        );
        match result {
            Ok((bytes, _)) => {
                check_cancelled(cancel)?;
                match decoder.decode(&bytes) {
                    Ok(frame) => {
                        check_cancelled(cancel)?;
                        Ok(frame)
                    }
                    Err(error) => Err(DownloadFailure {
                        error: ImportError::Unavailable(format!(
                            "Nie można zdekodować zdjęcia: {error}"
                        )),
                        refreshable: false,
                        try_next: true,
                    }),
                }
            }
            Err(error) => Err(DownloadFailure::candidate(error)),
        }
    })
}

fn prepare_photo(
    client: &HttpClient,
    decoder: &PhotoDecoder,
    fresh: &Mutex<FreshPosts>,
    mut video: Video,
    index: usize,
    cancel: &AtomicBool,
) -> Result<PreparedPhoto, ImportError> {
    let MediaSource::Photos(requested_source) = &video.source else {
        return Err(ImportError::InvalidInput(
            "To źródło nie jest postem ze zdjęciami.".into(),
        ));
    };
    let requested_source = requested_source.clone();
    let referrer = crate::tiktok::validate_tiktok_url(&requested_source)?;
    let mut metadata = fresh
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .lookup(&video, Instant::now());
    let from_fresh_page = metadata.is_some();
    if !from_fresh_page {
        metadata = refresh_post(client, fresh, &mut video, &referrer, cancel)?;
    }
    let mut metadata = metadata
        .ok_or_else(|| ImportError::Unavailable("Brak danych postu ze zdjęciami.".into()))?;
    let first = download_photo(client, decoder, &metadata, index, &referrer, cancel);
    let frame = with_one_metadata_refresh(first, from_fresh_page, || {
        check_cancelled(cancel)?;
        fresh
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&video);
        metadata = refresh_post(client, fresh, &mut video, &referrer, cancel)?
            .ok_or_else(|| ImportError::Unavailable("Brak odświeżonych danych zdjęć.".into()))?;
        download_photo(client, decoder, &metadata, index, &referrer, cancel)
            .map_err(|failure| failure.error)
    })?;
    Ok(PreparedPhoto {
        video,
        requested_source,
        index,
        metadata,
        frame,
    })
}

fn photo_audio_referrer(video: &Video) -> Result<Url, ImportError> {
    let MediaSource::Photos(original) = &video.source else {
        return Err(ImportError::InvalidInput(
            "Dźwięk karuzeli wymaga postu ze zdjęciami.".into(),
        ));
    };
    let referrer = crate::tiktok::validate_tiktok_url(original)?;
    let segments: Vec<_> = referrer.path_segments().into_iter().flatten().collect();
    let matching_post = matches!(segments.as_slice(), [handle, "photo", id]
        if handle.starts_with('@') && handle.len() > 1 && *id == video.id
            && !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    if !matching_post
        || video
            .original_url
            .as_deref()
            .is_some_and(|url| url != original)
    {
        return Err(ImportError::InvalidInput(
            "Dźwięk nie jest powiązany z wybranym postem.".into(),
        ));
    }
    Ok(referrer)
}

fn published_music_url(metadata: Option<&PostMetadata>) -> Result<Url, ImportError> {
    let address = metadata
        .and_then(|metadata| metadata.photo.as_ref())
        .and_then(|photo| photo.music.as_ref())
        .and_then(|music| music.url.as_deref())
        .ok_or_else(|| {
            ImportError::Unavailable("TikTok nie udostępnił dźwięku tego postu.".into())
        })?;
    let url = crate::tiktok::validate_media_url(address)?;
    if url.port_or_known_default() != Some(443)
        || !url
            .host_str()
            .is_some_and(crate::tiktok::is_tiktok_media_host)
    {
        return Err(ImportError::InvalidInput(
            "Nieprawidłowy adres dźwięku TikToka.".into(),
        ));
    }
    Ok(url)
}

fn cache_photo_audio(
    client: &HttpClient,
    cache: &mut DiskCache,
    url: &Url,
    referrer: &Url,
    protected: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<PathBuf, ImportError> {
    check_cancelled(cancel)?;
    if let Some(path) = cache.lookup(url.as_str()) {
        if fs::metadata(&path)?.len() > MAX_PHOTO_AUDIO_BYTES {
            return Err(ImportError::TooLarge);
        }
        return Ok(path);
    }
    cache.store_bounded_with(
        url.as_str(),
        protected,
        MAX_PHOTO_AUDIO_BYTES,
        |file, limit| {
            client.download_audio(
                url,
                Some(referrer),
                limit.min(MAX_PHOTO_AUDIO_BYTES),
                cancel,
                file,
            )
        },
    )
}

fn prepare_photo_audio(
    client: &HttpClient,
    cache: &mut DiskCache,
    fresh: &Mutex<FreshPosts>,
    mut video: Video,
    music_url: &str,
    protected: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<PathBuf, ImportError> {
    check_cancelled(cancel)?;
    let referrer = photo_audio_referrer(&video)?;
    let mut metadata = fresh
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .lookup(&video, Instant::now());
    let from_fresh_page = metadata.is_some();
    if !from_fresh_page {
        metadata = refresh_post(client, fresh, &mut video, &referrer, cancel)?;
    }
    // The UI address is a hint from its displayed metadata, not authorization
    // to fetch an unrelated address. Use only music published for this post.
    let mut address = published_music_url(metadata.as_ref())?;
    if from_fresh_page && address != crate::tiktok::validate_media_url(music_url)? {
        return Err(ImportError::Unavailable(
            "Dane dźwięku zmieniły się. Otwórz post ponownie.".into(),
        ));
    }
    let first = cache_photo_audio(client, cache, &address, &referrer, protected, cancel)
        .map_err(DownloadFailure::candidate);
    with_one_metadata_refresh(first, from_fresh_page, || {
        // A published URL may have expired. Only one page refresh is
        // allowed; cancellation, rate limits, size and disk errors stop.
        check_cancelled(cancel)?;
        fresh
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&video);
        metadata = refresh_post(client, fresh, &mut video, &referrer, cancel)?;
        address = published_music_url(metadata.as_ref())?;
        cache_photo_audio(client, cache, &address, &referrer, protected, cancel)
    })
}

pub struct IoWorker {
    shared: Arc<Shared<Task>>,
    transfers: Arc<Shared<TransferTask>>,
    thread: Option<JoinHandle<()>>,
    transfer_thread: Option<JoinHandle<()>>,
    active_cancel: Arc<AtomicBool>,
    stream_cancel: Arc<AtomicBool>,
    caption_cancel: Arc<AtomicBool>,
    cache_maintenance: CacheMaintenance,
    pub events: Receiver<WorkerEvent>,
    generation: u64,
    caption_generation: u64,
}

impl IoWorker {
    pub fn new(hwnd: HWND, cache_root: PathBuf, cookies: CookieSession) -> io::Result<Self> {
        let shared = Arc::new(Shared::<Task>::new());
        let transfers = Arc::new(Shared::<TransferTask>::new());
        let fresh = Arc::new(Mutex::new(FreshPosts::default()));
        let (sender, events) = mpsc::channel();
        let sink = EventSink {
            sender,
            target: hwnd.0 as isize,
        };
        let transfer_queue = Arc::clone(&transfers);
        let transfer_fresh = Arc::clone(&fresh);
        let transfer_cookies = cookies.clone();
        let transfer_sink = sink.clone();
        let transfer_thread = thread::Builder::new()
            .name("rusttok-transfer".into())
            .spawn(move || {
                let mut cache = DiskCache::new(cache_root, DEFAULT_CACHE_BYTES).ok();
                let mut http = None;
                while let Some(job) = transfer_queue.next() {
                    let event = match job.task {
                        TransferTask::Video {
                            video,
                            protected,
                            streaming,
                            quality,
                        } => {
                            let started = Cell::new(false);
                            let result = (|| {
                                let client = http_client(&mut http, &transfer_cookies)?;
                                let cache = cache.as_mut().ok_or_else(|| {
                                    ImportError::Unavailable(
                                        "Cache dyskowy jest niedostępny.".into(),
                                    )
                                })?;
                                prepare_video(
                                    client,
                                    cache,
                                    &transfer_fresh,
                                    video,
                                    &protected,
                                    &job.cancel,
                                    &transfer_sink,
                                    job.generation,
                                    &started,
                                    streaming,
                                    &quality,
                                )
                            })();
                            if started.get() {
                                WorkerEvent::StreamFinished {
                                    generation: job.generation,
                                    result: result
                                        .map(|_| ())
                                        .map_err(|error: ImportError| error.to_string()),
                                }
                            } else {
                                WorkerEvent::Prepared {
                                    generation: job.generation,
                                    result: result
                                        .and_then(|value| {
                                            value.ok_or_else(|| {
                                                ImportError::Unavailable(
                                                    "Nie opublikowano źródła wideo.".into(),
                                                )
                                            })
                                        })
                                        .map_err(|error| error.to_string()),
                                }
                            }
                        }
                        TransferTask::PhotoAudio {
                            video,
                            music_url,
                            protected,
                        } => {
                            let requested_post = video.source.as_player_source();
                            let result = (|| {
                                let client = http_client(&mut http, &transfer_cookies)?;
                                let cache = cache.as_mut().ok_or_else(|| {
                                    ImportError::Unavailable(
                                        "Cache dyskowy jest niedostępny.".into(),
                                    )
                                })?;
                                prepare_photo_audio(
                                    client,
                                    cache,
                                    &transfer_fresh,
                                    video,
                                    &music_url,
                                    &protected,
                                    &job.cancel,
                                )
                            })()
                            .map_err(|error: ImportError| error.to_string());
                            WorkerEvent::PhotoAudioReady {
                                generation: job.generation,
                                requested_post,
                                result,
                            }
                        }
                        TransferTask::ClearCache(ticket) => {
                            let request_id = ticket.id();
                            let outcome = ticket.execute(cache.as_mut(), |request_id| {
                                transfer_sink
                                    .send(&job.cancel, WorkerEvent::CacheClearReady { request_id })
                            });
                            WorkerEvent::CacheCleared {
                                request_id,
                                outcome,
                            }
                        }
                    };
                    transfer_sink.send(&job.cancel, event);
                }
            })?;
        let thread_shared = Arc::clone(&shared);
        let thread = match thread::Builder::new()
            .name("rusttok-io".into())
            .spawn(move || {
                let mut http = None;
                let mut decoder: Option<PhotoDecoder> = None;
                while let Some(job) = thread_shared.next() {
                    let event = match job.task {
                        Task::Import(inputs) => {
                            let result = (|| {
                                let mut videos = Vec::new();
                                for input in inputs {
                                    check_cancelled(&job.cancel)?;
                                    let found = if input.contains("://") {
                                        let client = http_client(&mut http, &cookies)?;
                                        if crate::tiktok::validate_tiktok_url(input.trim()).is_ok()
                                        {
                                            let page = crate::network::browse(
                                                client,
                                                &BrowseRequest::Video(input),
                                                &job.cancel,
                                            )?;
                                            fresh
                                                .lock()
                                                .unwrap_or_else(|e| e.into_inner())
                                                .remember_page(&page, Instant::now());
                                            page.videos
                                        } else {
                                            crate::network::resolve_input_with_client(
                                                &input,
                                                client,
                                                &job.cancel,
                                            )?
                                        }
                                    } else {
                                        crate::tiktok::import_local(Path::new(
                                            input.trim().trim_matches('"'),
                                        ))?
                                    };
                                    videos.extend(found);
                                    if videos.len() > crate::app::MAX_SESSION_ITEMS {
                                        return Err(ImportError::TooLarge);
                                    }
                                }
                                Ok(videos)
                            })()
                            .map_err(|error: ImportError| error.to_string());
                            WorkerEvent::Imported {
                                generation: job.generation,
                                result,
                            }
                        }
                        Task::Browse(request) => {
                            let result = http_client(&mut http, &cookies)
                                .and_then(|client| {
                                    crate::network::browse(client, &request, &job.cancel)
                                })
                                .map_err(|error| error.to_string());
                            if !job.cancel.load(Ordering::Acquire)
                                && let Ok(page) = &result
                            {
                                fresh
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .remember_page(page, Instant::now());
                            }
                            WorkerEvent::Browsed {
                                generation: job.generation,
                                request,
                                result,
                            }
                        }
                        Task::Photo { video, index } => {
                            let result = (|| {
                                check_cancelled(&job.cancel)?;
                                let client = http_client(&mut http, &cookies)?;
                                if decoder.is_none() {
                                    decoder = Some(PhotoDecoder::new().map_err(|error| {
                                        ImportError::Unavailable(format!(
                                            "Dekoder zdjęć jest niedostępny: {error}"
                                        ))
                                    })?);
                                }
                                prepare_photo(
                                    client,
                                    decoder.as_ref().expect("initialized decoder"),
                                    &fresh,
                                    video,
                                    index,
                                    &job.cancel,
                                )
                            })()
                            .map_err(|error: ImportError| error.to_string());
                            WorkerEvent::PhotoReady {
                                generation: job.generation,
                                index,
                                result,
                            }
                        }
                        Task::Captions(request) => {
                            let video_key = request.video_key();
                            let result = worker_captions::load(
                                &request,
                                &job.cancel,
                                |address, referrer| {
                                    let client = http_client(&mut http, &cookies)?;
                                    client
                                        .get_bytes_with_referrer(
                                            address,
                                            RequestPolicy::TikTokCaptionCdn,
                                            Some(referrer),
                                            MAX_CAPTION_BYTES,
                                            &job.cancel,
                                        )
                                        .map(|(bytes, _)| bytes)
                                },
                            )
                            .map_err(|error| error.to_string());
                            WorkerEvent::CaptionsReady {
                                request_id: job.generation,
                                video_key,
                                result,
                            }
                        }
                    };
                    sink.send(&job.cancel, event);
                }
            }) {
            Ok(thread) => thread,
            Err(error) => {
                transfers.stop();
                let _ = transfer_thread.join();
                return Err(error);
            }
        };
        Ok(Self {
            shared,
            transfers,
            thread: Some(thread),
            transfer_thread: Some(transfer_thread),
            active_cancel: Arc::new(AtomicBool::new(false)),
            stream_cancel: Arc::new(AtomicBool::new(false)),
            caption_cancel: Arc::new(AtomicBool::new(false)),
            cache_maintenance: CacheMaintenance::new(),
            events,
            generation: 0,
            caption_generation: 0,
        })
    }

    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn submit(&mut self, task: Task) -> u64 {
        self.cancel();
        self.active_cancel = Arc::new(AtomicBool::new(false));
        let generation = self.next_generation();
        self.shared.submit(Job {
            generation,
            task,
            cancel: Arc::clone(&self.active_cancel),
        });
        generation
    }

    pub fn import(&mut self, inputs: Vec<String>) -> u64 {
        self.submit(Task::Import(inputs))
    }
    pub fn browse(&mut self, request: BrowseRequest) -> u64 {
        self.submit(Task::Browse(request))
    }
    /// A separate latest-only slot on the existing control thread. Loading a
    /// track neither replaces a browse/import job nor cancels video transfer.
    pub fn captions(&mut self, request: CaptionRequest) -> u64 {
        self.cancel_captions();
        self.caption_cancel = Arc::new(AtomicBool::new(false));
        self.caption_generation = self.caption_generation.wrapping_add(1);
        let request_id = self.caption_generation;
        // This slot was cleared above, and only Drop can stop this worker.
        // Thus a live &mut IoWorker always has exactly one free caption slot.
        let submitted = self.shared.submit_maintenance(Job {
            generation: request_id,
            task: Task::Captions(Box::new(request)),
            cancel: Arc::clone(&self.caption_cancel),
        });
        debug_assert!(submitted);
        request_id
    }
    /// The UI clears its pending choice on source change, logout or Off. A
    /// cancelled request may finish its bounded I/O, but cannot publish cues.
    pub fn cancel_captions(&mut self) {
        self.caption_cancel.store(true, Ordering::Release);
        self.shared.clear_maintenance();
    }
    pub fn photo(&mut self, video: Video, index: usize) -> u64 {
        // A slide change must not interrupt this post's soundtrack. The UI
        // cancels transfers explicitly when changing posts or stopping media.
        self.submit(Task::Photo { video, index })
    }
    pub fn photo_audio(&mut self, video: Video, music_url: String, protected: Vec<PathBuf>) -> u64 {
        self.cancel_stream();
        self.stream_cancel = Arc::new(AtomicBool::new(false));
        let generation = self.next_generation();
        self.transfers.submit(Job {
            generation,
            task: TransferTask::PhotoAudio {
                video,
                music_url,
                protected,
            },
            cancel: Arc::clone(&self.stream_cancel),
        });
        generation
    }
    pub fn prepare(&mut self, video: Video, protected: Vec<PathBuf>) -> u64 {
        self.prepare_with_quality(video, protected, VideoQuality::Auto)
    }
    pub fn prepare_cached(&mut self, video: Video, protected: Vec<PathBuf>) -> u64 {
        self.prepare_cached_with_quality(video, protected, VideoQuality::Auto)
    }
    pub fn prepare_with_quality(
        &mut self,
        video: Video,
        protected: Vec<PathBuf>,
        quality: VideoQuality,
    ) -> u64 {
        self.submit_transfer(video, protected, true, quality)
    }
    pub fn prepare_cached_with_quality(
        &mut self,
        video: Video,
        protected: Vec<PathBuf>,
        quality: VideoQuality,
    ) -> u64 {
        self.submit_transfer(video, protected, false, quality)
    }
    /// Queues maintenance independently of playback and its cancellation flag.
    /// Fresh source pins are supplied only after CacheClearReady is received.
    pub fn request_cache_clear(&self) -> Option<u64> {
        let ticket = self.cache_maintenance.request()?;
        let request_id = ticket.id();
        self.transfers
            .submit_maintenance(Job {
                generation: request_id,
                task: TransferTask::ClearCache(ticket),
                cancel: Arc::new(AtomicBool::new(false)),
            })
            .then_some(request_id)
    }
    pub fn acknowledge_cache_clear(&self, request_id: u64, ack: CacheClearAck) -> bool {
        self.cache_maintenance.acknowledge(request_id, ack)
    }
    pub fn cancel_cache_clear(&self, request_id: u64) -> bool {
        self.cache_maintenance.cancel(request_id)
    }
    fn submit_transfer(
        &mut self,
        video: Video,
        protected: Vec<PathBuf>,
        streaming: bool,
        quality: VideoQuality,
    ) -> u64 {
        self.cancel();
        self.cancel_stream();
        self.stream_cancel = Arc::new(AtomicBool::new(false));
        let generation = self.next_generation();
        self.transfers.submit(Job {
            generation,
            task: TransferTask::Video {
                video,
                protected,
                streaming,
                quality,
            },
            cancel: Arc::clone(&self.stream_cancel),
        });
        generation
    }
    pub fn cancel(&mut self) {
        self.active_cancel.store(true, Ordering::Release);
        self.shared.clear();
    }
    pub fn cancel_stream(&mut self) {
        self.stream_cancel.store(true, Ordering::Release);
        self.transfers.clear();
    }
}

impl Drop for IoWorker {
    fn drop(&mut self) {
        self.cache_maintenance.shutdown();
        self.cancel_captions();
        self.cancel();
        self.cancel_stream();
        self.shared.stop();
        self.transfers.stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(thread) = self.transfer_thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_media_stops_remaining_candidates_and_metadata_refresh() {
        let refusals: [fn() -> ImportError; 6] = [
            || ImportError::AccessDenied { status: 401 },
            || ImportError::AccessDenied { status: 403 },
            || ImportError::VerificationRequired,
            || ImportError::RateLimited {
                retry_at_unix: Some(120),
            },
            || ImportError::Cancelled,
            || ImportError::UnexpectedMedia("Synthetic non-audio payload".into()),
        ];
        for refusal in refusals {
            let attempts = Cell::new(0);
            let refreshes = Cell::new(0);
            // This is the actual production candidate loop used by video and
            // photos. A later candidate would succeed if the loop continued.
            let first = try_media_candidates(["first", "later", "last"], |_| {
                attempts.set(attempts.get() + 1);
                if attempts.get() == 1 {
                    Err(DownloadFailure::candidate(refusal()))
                } else {
                    Ok(())
                }
            });
            let result = with_one_metadata_refresh(first, true, || {
                refreshes.set(refreshes.get() + 1);
                Ok(())
            });
            assert!(result.as_ref().is_err_and(stops_media_attempts));
            assert_eq!(attempts.get(), 1);
            assert_eq!(refreshes.get(), 0);

            // Audio has one published URL and uses this same real refresh
            // orchestration directly, without a candidate loop.
            let audio: Result<(), _> =
                with_one_metadata_refresh(Err(DownloadFailure::candidate(refusal())), true, || {
                    refreshes.set(refreshes.get() + 1);
                    Ok(())
                });
            assert!(audio.as_ref().is_err_and(stops_media_attempts));
            assert_eq!(refreshes.get(), 0);
        }
    }

    #[test]
    fn recoverable_media_can_try_alternates_and_only_one_metadata_refresh() {
        let attempts = Cell::new(0);
        let refreshes = Cell::new(0);
        let run_batch = || {
            try_media_candidates([1, 2], |_| -> Result<(), DownloadFailure> {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::candidate(ImportError::Network(
                    "Synthetic interrupted connection".into(),
                )))
            })
        };
        let first = run_batch();
        let result = with_one_metadata_refresh(first, true, || {
            refreshes.set(refreshes.get() + 1);
            run_batch().map_err(|failure| failure.error)
        });
        assert!(matches!(result, Err(ImportError::Network(_))));
        assert_eq!(attempts.get(), 4);
        assert_eq!(
            refreshes.get(),
            1,
            "a failed refresh is returned, never recursively retried"
        );

        let attempts = Cell::new(0);
        let decoded = try_media_candidates([1, 2], |candidate| {
            attempts.set(attempts.get() + 1);
            if candidate == 1 {
                // A missing WIC format is not a server access refusal.
                Err(DownloadFailure {
                    error: ImportError::Unavailable("Synthetic unsupported image format".into()),
                    refreshable: false,
                    try_next: true,
                })
            } else {
                Ok(candidate)
            }
        });
        assert!(matches!(decoded, Ok(2)));
        assert_eq!(attempts.get(), 2);
    }

    #[test]
    fn a_refusal_during_refresh_stops_the_second_batch_without_another_retry() {
        let first = Err(DownloadFailure::candidate(ImportError::Network(
            "Synthetic loss".into(),
        )));
        let attempts = Cell::new(0);
        let refreshes = Cell::new(0);
        let result = with_one_metadata_refresh(first, true, || {
            refreshes.set(refreshes.get() + 1);
            try_media_candidates([1, 2, 3], |_| -> Result<(), DownloadFailure> {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::candidate(ImportError::AccessDenied {
                    status: 403,
                }))
            })
            .map_err(|failure| failure.error)
        });
        assert!(matches!(
            result,
            Err(ImportError::AccessDenied { status: 403 })
        ));
        assert_eq!(refreshes.get(), 1);
        assert_eq!(attempts.get(), 1);
    }

    fn queued_worker() -> IoWorker {
        let (_, events) = mpsc::channel();
        IoWorker {
            shared: Arc::new(Shared::new()),
            transfers: Arc::new(Shared::new()),
            thread: None,
            transfer_thread: None,
            active_cancel: Arc::new(AtomicBool::new(false)),
            stream_cancel: Arc::new(AtomicBool::new(false)),
            caption_cancel: Arc::new(AtomicBool::new(false)),
            cache_maintenance: CacheMaintenance::new(),
            events,
            generation: 0,
            caption_generation: 0,
        }
    }

    fn local_captions(name: &str) -> CaptionRequest {
        CaptionRequest::Local {
            video_key: "synthetic-video-key".into(),
            path: PathBuf::from(name),
        }
    }

    #[test]
    fn caption_slot_and_cancellation_are_independent_of_browse_and_playback() {
        let mut worker = queued_worker();
        let browse = worker.browse(BrowseRequest::Discover);
        let browse_cancel = Arc::clone(&worker.active_cancel);
        let transfer_cancel = Arc::clone(&worker.stream_cancel);
        let request_id = worker.captions(local_captions("chosen.vtt"));
        let caption_cancel = Arc::clone(&worker.caption_cancel);
        assert!(!browse_cancel.load(Ordering::Acquire));
        assert!(!transfer_cancel.load(Ordering::Acquire));
        {
            let queue = worker.shared.queue.lock().unwrap();
            assert_eq!(queue.pending.as_ref().unwrap().generation, browse);
            assert_eq!(queue.maintenance.as_ref().unwrap().generation, request_id);
        }

        // A newly opened comments view replaces only the ordinary control job.
        worker.browse(BrowseRequest::Comments {
            video_id: "12345".into(),
        });
        assert!(browse_cancel.load(Ordering::Acquire));
        assert!(!caption_cancel.load(Ordering::Acquire));
        let caption = worker.shared.next().expect("queued caption job");
        assert!(matches!(caption.task, Task::Captions(_)));
        assert_eq!(caption.generation, request_id);
        assert!(matches!(
            worker.shared.next().expect("queued comment job").task,
            Task::Browse(BrowseRequest::Comments { .. })
        ));
        worker.cancel_captions();
        assert!(caption.cancel.load(Ordering::Acquire));
        assert!(!transfer_cancel.load(Ordering::Acquire));
    }

    #[test]
    fn newer_caption_or_shutdown_cancels_the_running_old_result() {
        let mut worker = queued_worker();
        let first_id = worker.captions(local_captions("first.vtt"));
        let running = worker.shared.next().unwrap();
        let second_id = worker.captions(local_captions("second.srt"));
        assert_ne!(first_id, second_id);
        assert!(running.cancel.load(Ordering::Acquire));
        let (sender, received) = mpsc::channel();
        let sink = EventSink { sender, target: 0 };
        assert!(!sink.send(
            &running.cancel,
            WorkerEvent::CaptionsReady {
                request_id: first_id,
                video_key: "synthetic-video-key".into(),
                result: Err("cancelled synthetic result".into()),
            },
        ));
        assert!(received.try_recv().is_err());
        let second_cancel = Arc::clone(&worker.caption_cancel);
        let queue = Arc::clone(&worker.shared);
        drop(worker);
        assert!(second_cancel.load(Ordering::Acquire));
        assert!(queue.next().is_none());
    }

    fn quality_post() -> (Video, PostMetadata) {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/video/observed-h264-variants.json"
        ))
        .unwrap();
        let document = serde_json::json!({
            "__DEFAULT_SCOPE__": {
                "webapp.video-detail": {"statusCode":0,"itemInfo":{"itemStruct":fixture["post"]}}
            }
        });
        let original = "https://www.tiktok.com/@scout2015/video/6718335390845095173";
        let mut page = crate::tiktok::parse_response(
            &serde_json::to_vec(&document).unwrap(),
            &Url::parse(original).unwrap(),
            &BrowseRequest::Video(original.into()),
        )
        .unwrap();
        let video = page.videos.remove(0);
        let metadata = page.metadata.remove(&video.id).unwrap();
        (video, metadata)
    }

    #[test]
    fn explicit_quality_uses_only_its_mirrors_and_keeps_the_requested_post() {
        let (video, metadata) = quality_post();
        let selected = &metadata.media_variants[2];
        let choice = VideoQuality::Variant(selected.key.clone());
        let candidates = media_candidates(&video, Some(&metadata), &choice).unwrap();
        assert_eq!(candidates, selected.urls);
        assert!(!candidates.contains(&video.source.as_player_source()));
        let mut another_post = video.clone();
        another_post.id = "6718335390845095174".into();
        assert!(media_candidates(&another_post, Some(&metadata), &choice).is_err());

        let mut worker = queued_worker();
        let initial = worker.prepare(video.clone(), Vec::new());
        let initial_cancel = Arc::clone(&worker.stream_cancel);
        let next = worker.prepare_with_quality(video.clone(), Vec::new(), choice.clone());
        assert_ne!(initial, next);
        assert!(initial_cancel.load(Ordering::Acquire));
        {
            let queue = worker.transfers.queue.lock().unwrap();
            assert!(matches!(&queue.pending.as_ref().unwrap().task,
                TransferTask::Video { video: actual, quality, streaming: true, .. }
                    if actual.original_url == video.original_url && quality == &choice));
        }
        worker.prepare_cached_with_quality(video, Vec::new(), choice.clone());
        assert!(
            matches!(&worker.transfers.queue.lock().unwrap().pending.as_ref().unwrap().task,
            TransferTask::Video { quality, streaming: false, .. } if quality == &choice)
        );
    }

    #[test]
    fn explicit_quality_never_reuses_the_previous_quality_cache_entry() {
        let (video, metadata) = quality_post();
        let number = SPOOL_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "rusttok-quality-cache-{}-{number}",
            std::process::id()
        ));
        let mut cache = DiskCache::new(root.clone(), 1024).unwrap();
        let lower = video.source.as_player_source();
        let higher = metadata.media_variants[2].urls[0].clone();
        let mut store = |url: &str| {
            cache
                .store_bounded_with(url, &[], 128, |file, _| {
                    let bytes = b"synthetic-media-for-cache-selection";
                    file.write_all(bytes)?;
                    Ok(bytes.len() as u64)
                })
                .unwrap()
        };
        let lower_path = store(&lower);
        let higher_path = store(&higher);
        assert_ne!(lower_path, higher_path);
        assert_eq!(
            cached_requested_source(&mut cache, &lower, &VideoQuality::Auto),
            Some(lower_path.clone())
        );
        let choice = VideoQuality::Variant(metadata.media_variants[2].key.clone());
        assert!(cached_requested_source(&mut cache, &lower, &choice).is_none());
        let selected_path = media_candidates(&video, Some(&metadata), &choice)
            .unwrap()
            .iter()
            .find_map(|url| cache.lookup(url));
        assert_eq!(selected_path, Some(higher_path));
        assert_eq!(cache.lookup(&lower), Some(lower_path));
        drop(cache);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn explicit_quality_refresh_rotates_only_selected_mirrors_or_returns_missing() {
        let (video, metadata) = quality_post();
        let choice = VideoQuality::Variant(metadata.media_variants[1].key.clone());
        let attempts = Cell::new(0);
        let refreshes = Cell::new(0);
        let first = try_media_candidates(
            media_candidates(&video, Some(&metadata), &choice).unwrap(),
            |_| -> Result<String, DownloadFailure> {
                attempts.set(attempts.get() + 1);
                Err(DownloadFailure::candidate(ImportError::Network(
                    "Synthetic loss".into(),
                )))
            },
        );
        let mut refreshed = metadata.clone();
        refreshed.media_variants[1].urls =
            vec!["https://v16.tiktokcdn.com/refreshed-selected.mp4?signature=rotated".into()];
        let result = with_one_metadata_refresh(first, true, || {
            refreshes.set(refreshes.get() + 1);
            try_media_candidates(
                media_candidates(&video, Some(&refreshed), &choice)?,
                Ok::<_, DownloadFailure>,
            )
            .map_err(|failure| failure.error)
        })
        .unwrap();
        assert_eq!(
            attempts.get(),
            3,
            "only the selected quality's three mirrors"
        );
        assert_eq!(refreshes.get(), 1);
        assert_eq!(result, refreshed.media_variants[1].urls[0]);

        refreshed.media_variants.remove(1);
        let attempts_after_refresh = Cell::new(0);
        let missing = with_one_metadata_refresh(
            Err(DownloadFailure::candidate(ImportError::Network(
                "Synthetic loss".into(),
            ))),
            true,
            || {
                try_media_candidates(media_candidates(&video, Some(&refreshed), &choice)?, |_| {
                    attempts_after_refresh.set(attempts_after_refresh.get() + 1);
                    Ok(())
                })
                .map_err(|failure| failure.error)
            },
        );
        assert!(matches!(missing, Err(ImportError::Unavailable(_))));
        assert_eq!(attempts_after_refresh.get(), 0, "no silent Auto fallback");
    }

    #[test]
    fn explicit_quality_refusals_stop_before_other_mirrors_or_refresh() {
        let (video, metadata) = quality_post();
        let choice = VideoQuality::Variant(metadata.media_variants[1].key.clone());
        for error in [
            ImportError::AccessDenied { status: 401 },
            ImportError::AccessDenied { status: 403 },
            ImportError::VerificationRequired,
        ] {
            let mut refusal = Some(error);
            let attempts = Cell::new(0);
            let refreshes = Cell::new(0);
            let first = try_media_candidates(
                media_candidates(&video, Some(&metadata), &choice).unwrap(),
                |_| {
                    attempts.set(attempts.get() + 1);
                    match refusal.take() {
                        Some(error) => Err(DownloadFailure::candidate(error)),
                        None => Ok(()),
                    }
                },
            );
            let result = with_one_metadata_refresh(first, true, || {
                refreshes.set(refreshes.get() + 1);
                Ok(())
            });
            assert!(result.as_ref().is_err_and(stops_media_attempts));
            assert_eq!(attempts.get(), 1);
            assert_eq!(refreshes.get(), 0);
        }
    }

    #[test]
    fn cache_maintenance_has_its_own_slot_and_never_cancels_pending_playback() {
        let mut worker = queued_worker();
        let generation = worker.prepare(video(1), Vec::new());
        let video_cancel = Arc::clone(&worker.stream_cancel);
        let request = worker.request_cache_clear().unwrap();
        assert!(
            worker.request_cache_clear().is_none(),
            "one maintenance slot"
        );
        assert!(!video_cancel.load(Ordering::Acquire));
        worker.browse(BrowseRequest::Comments {
            video_id: "1".into(),
        });
        assert!(!video_cancel.load(Ordering::Acquire));
        let maintenance = worker.transfers.next().unwrap();
        assert!(!maintenance.cancel.load(Ordering::Acquire));
        match maintenance.task {
            TransferTask::ClearCache(ticket) => {
                assert_eq!(ticket.id(), request);
                assert!(matches!(
                    ticket.execute(None, |_| false),
                    CacheClearOutcome::Failed(_)
                ));
            }
            _ => panic!("maintenance is separate from the pending video"),
        }
        let playing = worker.transfers.next().unwrap();
        assert_eq!(playing.generation, generation);
        assert!(!playing.cancel.load(Ordering::Acquire));

        let request = worker.request_cache_clear().unwrap();
        worker.cancel_stream();
        assert!(video_cancel.load(Ordering::Acquire));
        assert!(worker.cancel_cache_clear(request));
        let maintenance = worker.transfers.next().unwrap();
        assert!(!maintenance.cancel.load(Ordering::Acquire));
        match maintenance.task {
            TransferTask::ClearCache(ticket) => {
                assert!(matches!(
                    ticket.execute(None, |_| false),
                    CacheClearOutcome::Cancelled
                ));
            }
            _ => panic!("cancel_stream preserves the maintenance slot"),
        }
    }

    #[test]
    fn comments_do_not_cancel_or_replace_the_active_transfer_queue() {
        let mut worker = queued_worker();
        let first = worker.prepare(video(1), Vec::new());
        let playing_cancel = Arc::clone(&worker.stream_cancel);
        let comments = worker.browse(BrowseRequest::Comments {
            video_id: "1".into(),
        });
        assert_ne!(first, comments);
        assert!(!playing_cancel.load(Ordering::Acquire));
        assert_eq!(
            worker
                .transfers
                .queue
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .generation,
            first
        );
        worker.cancel();
        assert!(!playing_cancel.load(Ordering::Acquire));
        let second = worker.prepare_cached(video(2), Vec::new());
        assert!(playing_cancel.load(Ordering::Acquire));
        let second_cancel = Arc::clone(&worker.stream_cancel);
        let queue = worker.transfers.queue.lock().unwrap();
        let pending = queue.pending.as_ref().unwrap();
        assert_eq!(pending.generation, second);
        assert!(matches!(
            pending.task,
            TransferTask::Video {
                streaming: false,
                ..
            }
        ));
        drop(queue);
        worker.cancel_stream();
        assert!(second_cancel.load(Ordering::Acquire));
        assert!(worker.transfers.queue.lock().unwrap().pending.is_none());
    }

    #[test]
    fn reply_requests_keep_thread_identity_without_cancelling_playback() {
        let mut worker = queued_worker();
        let playing = worker.prepare(video(1), Vec::new());
        let playing_cancel = Arc::clone(&worker.stream_cancel);
        let request = BrowseRequest::Replies {
            video_id: "6718335390845095173".into(),
            parent_id: "7625100944061334303".into(),
            cursor: "20".into(),
        };
        let replies = worker.browse(request.clone());
        assert_ne!(playing, replies);
        assert!(!playing_cancel.load(Ordering::Acquire));
        let control = worker.shared.queue.lock().unwrap();
        let pending = control.pending.as_ref().unwrap();
        assert_eq!(pending.generation, replies);
        assert!(matches!(&pending.task, Task::Browse(actual) if actual == &request));
        drop(control);
        assert_eq!(
            worker
                .transfers
                .queue
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .generation,
            playing
        );
        worker.cancel();
        assert!(!playing_cancel.load(Ordering::Acquire));
    }

    #[test]
    fn slide_and_comment_requests_preserve_soundtrack_until_post_change() {
        let mut worker = queued_worker();
        let mut post = video(1);
        post.original_url = Some("https://www.tiktok.com/@creator/photo/1".into());
        post.source = MediaSource::Photos(post.original_url.clone().unwrap());
        let first_image = worker.photo(post.clone(), 0);
        let first_image_cancel = Arc::clone(&worker.active_cancel);
        let audio = worker.photo_audio(
            post.clone(),
            "https://sf16.tiktokcdn.com/music.mp3".into(),
            Vec::new(),
        );
        assert_ne!(first_image, audio);
        assert!(!first_image_cancel.load(Ordering::Acquire));
        assert_eq!(
            worker
                .shared
                .queue
                .lock()
                .unwrap()
                .pending
                .as_ref()
                .unwrap()
                .generation,
            first_image
        );
        let audio_cancel = Arc::clone(&worker.stream_cancel);
        let second_image = worker.photo(post, 1);
        assert_ne!(audio, second_image);
        assert!(first_image_cancel.load(Ordering::Acquire));
        assert!(!audio_cancel.load(Ordering::Acquire));
        worker.browse(BrowseRequest::Comments {
            video_id: "1".into(),
        });
        assert!(!audio_cancel.load(Ordering::Acquire));
        {
            let queue = worker.transfers.queue.lock().unwrap();
            let job = queue.pending.as_ref().unwrap();
            assert_eq!(job.generation, audio);
            assert!(matches!(&job.task, TransferTask::PhotoAudio { video, .. }
                if video.id == "1"));
        }
        worker.prepare(video(2), Vec::new());
        assert!(audio_cancel.load(Ordering::Acquire));
        assert!(matches!(
            &worker.transfers.queue.lock().unwrap().pending.as_ref().unwrap().task,
            TransferTask::Video { video, .. } if video.id == "2"
        ));
    }

    #[test]
    fn soundtrack_requires_the_selected_photo_identity_and_published_media_host() {
        use crate::tiktok::photo::{PhotoMusic, PhotoPost};
        let mut post = video(1);
        assert!(photo_audio_referrer(&post).is_err());
        post.original_url = Some("https://www.tiktok.com/@creator/photo/1".into());
        post.source = MediaSource::Photos(post.original_url.clone().unwrap());
        assert!(photo_audio_referrer(&post).is_ok());
        post.id = "2".into();
        assert!(photo_audio_referrer(&post).is_err());
        post.id = "1".into();
        post.original_url = Some("https://www.tiktok.com/@creator/photo/2".into());
        assert!(photo_audio_referrer(&post).is_err());

        let mut metadata = PostMetadata {
            photo: Some(PhotoPost {
                title: "Photo post".into(),
                images: Vec::new(),
                music: Some(PhotoMusic {
                    url: Some("https://sf16.tiktokcdn.com/music.mp3".into()),
                    title: "Soundtrack".into(),
                    author: "Creator".into(),
                    duration_seconds: Some(12),
                }),
            }),
            ..PostMetadata::default()
        };
        assert!(published_music_url(Some(&metadata)).is_ok());
        metadata.photo.as_mut().unwrap().music.as_mut().unwrap().url =
            Some("https://example.com/unrelated.mp3".into());
        assert!(published_music_url(Some(&metadata)).is_err());
        metadata.photo.as_mut().unwrap().music = None;
        assert!(matches!(
            published_music_url(Some(&metadata)),
            Err(ImportError::Unavailable(_))
        ));
    }

    #[test]
    fn fresh_photo_metadata_matches_saved_post_without_duration_or_cdn_identity() {
        use crate::tiktok::photo::{PhotoImage, PhotoPost};
        let now = Instant::now();
        let mut photo = video(1);
        photo.duration = None;
        photo.original_url = Some("https://www.tiktok.com/@creator/photo/1".into());
        photo.source = MediaSource::Photos(photo.original_url.clone().unwrap());
        let metadata = PostMetadata {
            photo: Some(PhotoPost {
                title: "Photo post".into(),
                images: vec![PhotoImage {
                    urls: vec!["https://p16.tiktokcdn.com/a.jpeg".into()],
                    width: Some(100),
                    height: Some(200),
                }],
                music: None,
            }),
            ..PostMetadata::default()
        };
        let mut fresh = FreshPosts::default();
        fresh.remember(&photo, &metadata, now);
        assert_eq!(fresh.lookup(&photo, now), Some(metadata));
        let mut foreign = photo.clone();
        foreign.source = MediaSource::Photos("https://www.tiktok.com/@creator/photo/2".into());
        assert!(fresh.lookup(&foreign, now).is_none());
        assert!(fresh.lookup(&photo, now + FRESH_POST_AGE).is_none());
    }

    fn video(id: usize) -> Video {
        Video {
            id: id.to_string(),
            author: "creator".into(),
            caption: "Public clip".into(),
            source: MediaSource::Https(format!("https://v16-webapp-prime.tiktok.com/{id}.mp4")),
            original_url: Some(format!("https://www.tiktok.com/@creator/video/{id}")),
            duration: Some(10.0),
        }
    }

    fn metadata(video: &Video) -> PostMetadata {
        PostMetadata {
            media_candidates: vec![
                video.source.as_player_source(),
                format!("https://v19-webapp-prime.tiktok.com/{}.mp4", video.id),
            ],
            ..PostMetadata::default()
        }
    }

    fn page(videos: Vec<Video>) -> BrowseResult {
        BrowseResult {
            metadata: videos
                .iter()
                .map(|video| (video.id.clone(), metadata(video)))
                .collect(),
            videos,
            ..BrowseResult::default()
        }
    }

    #[test]
    fn fresh_metadata_requires_matching_post_and_published_source() {
        let now = Instant::now();
        let original = video(1);
        let mut cache = FreshPosts::default();
        cache.remember_page(&page(vec![original.clone()]), now);
        let metadata = cache.lookup(&original, now).expect("fresh post");

        let mut changed = original.clone();
        changed.id = "2".into();
        assert!(cache.lookup(&changed, now).is_none());
        changed = original.clone();
        changed.original_url = video(2).original_url;
        assert!(cache.lookup(&changed, now).is_none());
        changed = original.clone();
        changed.source = MediaSource::Https("https://example.com/unrelated.mp4".into());
        assert!(cache.lookup(&changed, now).is_none());

        // A successful CDN fallback remains part of this exact published post.
        changed.source = MediaSource::Https(metadata.media_candidates[1].clone());
        assert!(cache.lookup(&changed, now).is_some());
    }

    #[test]
    fn reading_metadata_does_not_extend_its_five_minute_lifetime() {
        // Pass monotonic instants explicitly: the test never waits or changes
        // the machine's wall clock.
        let received = Instant::now();
        let video = video(1);
        let mut cache = FreshPosts::default();
        cache.remember_page(&page(vec![video.clone()]), received);
        assert!(
            cache
                .lookup(&video, received + FRESH_POST_AGE - Duration::from_secs(1))
                .is_some()
        );
        assert!(cache.lookup(&video, received + FRESH_POST_AGE).is_none());
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn large_browse_keeps_first_posts_within_the_sixty_four_post_limit() {
        let now = Instant::now();
        let mut cache = FreshPosts::default();
        let old = video(999);
        cache.remember_page(&page(vec![old.clone()]), now);
        let response = page((1..=MAX_FRESH_POSTS + 10).map(video).collect());
        cache.remember_page(&response, now + Duration::from_secs(1));
        let now = now + Duration::from_secs(1);
        assert_eq!(cache.entries.len(), MAX_FRESH_POSTS);
        assert!(cache.lookup(&response.videos[0], now).is_some());
        assert!(
            cache
                .lookup(&response.videos[MAX_FRESH_POSTS - 1], now)
                .is_some()
        );
        assert!(
            cache
                .lookup(&response.videos[MAX_FRESH_POSTS], now)
                .is_none()
        );
        assert!(cache.lookup(&old, now).is_none());
    }

    #[test]
    fn new_response_replaces_stale_addresses_without_duplicate_entries() {
        let now = Instant::now();
        let original = video(1);
        let mut cache = FreshPosts::default();
        cache.remember_page(&page(vec![original.clone()]), now);
        let mut updated = original.clone();
        updated.source =
            MediaSource::Https("https://v16-webapp-prime.tiktok.com/1-refreshed.mp4".into());
        let mut refreshed = metadata(&updated);
        refreshed.likes = Some(42);
        cache.remember(&updated, &refreshed, now + Duration::from_secs(1));
        let now = now + Duration::from_secs(1);
        assert_eq!(cache.entries.len(), 1);
        assert!(cache.lookup(&original, now).is_none());
        assert_eq!(cache.lookup(&updated, now).unwrap().likes, Some(42));
    }

    #[test]
    fn local_or_unrelated_inputs_do_not_acquire_fresh_tiktok_context() {
        let now = Instant::now();
        let mut cache = FreshPosts::default();
        let mut local = video(1);
        local.source = MediaSource::Local(PathBuf::from("local.mp4"));
        cache.remember(&local, &metadata(&local), now);
        let mut foreign = video(2);
        foreign.original_url = Some("https://example.com/post".into());
        cache.remember(&foreign, &metadata(&foreign), now);
        let unmatched = video(3);
        cache.remember(&unmatched, &PostMetadata::default(), now);
        assert!(cache.entries.is_empty());
    }

    #[test]
    fn profile_embed_without_full_video_metadata_does_not_skip_page_resolution() {
        let now = Instant::now();
        let mut embedded = video(1);
        embedded.duration = None;
        let mut cache = FreshPosts::default();
        cache.remember_page(&page(vec![embedded.clone()]), now);
        assert!(cache.lookup(&embedded, now).is_none());
        assert!(cache.entries.is_empty());
    }
}
