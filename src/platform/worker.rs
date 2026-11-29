//! One bounded, cancellable I/O worker; it never touches the UI or media engine.

use crate::{
    cache::{DEFAULT_CACHE_BYTES, DiskCache},
    network::{HttpClient, check_cancelled},
    tiktok::{
        ImportError, MediaSource, Video,
        client::{BrowseRequest, BrowseResult, PostMetadata},
    },
};
use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver},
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

enum Task {
    Import(Vec<String>),
    Browse(BrowseRequest),
    Prepare {
        video: Video,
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
    Browsed {
        generation: u64,
        request: BrowseRequest,
        result: Result<BrowseResult, String>,
    },
    Prepared {
        generation: u64,
        result: Result<PreparedVideo, String>,
    },
}

pub struct PreparedVideo {
    pub video: Video,
    pub requested_source: String,
    pub path: PathBuf,
    pub metadata: Option<PostMetadata>,
}

fn http_client(slot: &mut Option<HttpClient>) -> Result<&HttpClient, ImportError> {
    if slot.is_none() {
        *slot = Some(HttpClient::new()?);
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

/// This cache and the HTTP cookie session belong to the same worker thread.
/// Nothing is persisted: a restored session must establish its own HTTP context.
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
        if video.duration.is_none() {
            return;
        }
        let Some(original_url) = video.original_url.as_deref() else {
            return;
        };
        let MediaSource::Https(source) = &video.source else {
            return;
        };
        if crate::tiktok::validate_tiktok_url(original_url).is_err()
            || !metadata.media_candidates.contains(source)
        {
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
        let MediaSource::Https(source) = &video.source else {
            return None;
        };
        self.entries
            .iter()
            .find(|entry| {
                entry.original_url == original_url
                    && entry.id == video.id
                    && entry.metadata.media_candidates.contains(source)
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
    fresh: &mut FreshPosts,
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
            ImportError::Unavailable("TikTok zwrócił inny lub niedostępny film.".into())
        })?;
    let metadata = page.metadata.remove(&refreshed.id);
    // A redirect or renamed creator must not invalidate saved/result keys.
    refreshed.original_url = video.original_url.clone();
    if let Some(metadata) = &metadata {
        fresh.remember(&refreshed, metadata, Instant::now());
    }
    *video = refreshed;
    Ok(metadata)
}

struct DownloadFailure {
    error: ImportError,
    refreshable: bool,
}

impl From<ImportError> for DownloadFailure {
    fn from(error: ImportError) -> Self {
        Self {
            error,
            refreshable: false,
        }
    }
}

fn download_candidates(
    client: &HttpClient,
    cache: &mut DiskCache,
    video: &Video,
    metadata: Option<&PostMetadata>,
    referrer: Option<&Url>,
    protected: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<(String, PathBuf), DownloadFailure> {
    let mut candidates = metadata
        .map(|metadata| metadata.media_candidates.clone())
        .unwrap_or_default();
    if let MediaSource::Https(source) = &video.source
        && !candidates.contains(source)
    {
        candidates.insert(0, source.clone());
    }
    let mut last_error = None;
    // Keep the provider's H.264 bitrate ordering and published CDN alternatives.
    for source in candidates.into_iter().take(MAX_SOURCE_ATTEMPTS) {
        check_cancelled(cancel)?;
        let parsed = crate::tiktok::validate_media_url(&source)?;
        let mut refreshable = false;
        let result = if let Some(path) = cache.lookup(&source) {
            Ok(path)
        } else {
            cache.store_with(&source, protected, |file, limit| {
                let result = client.download_with_referrer(&parsed, referrer, file, limit, cancel);
                // Only a network/server failure may warrant new page data.
                // Disk, quota, format, cancellation and size errors do not.
                refreshable = matches!(
                    &result,
                    Err(ImportError::Network(_) | ImportError::Unavailable(_))
                );
                result
            })
        };
        match result {
            Ok(path) => return Ok((source, path)),
            Err(ImportError::Cancelled) => return Err(ImportError::Cancelled.into()),
            Err(error) => last_error = Some(DownloadFailure { error, refreshable }),
        }
    }
    Err(last_error.unwrap_or_else(|| {
        ImportError::Unavailable("Brak dostępnego strumienia wideo.".into()).into()
    }))
}

fn prepare_video(
    client: &HttpClient,
    cache: &mut DiskCache,
    fresh: &mut FreshPosts,
    mut video: Video,
    protected: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<PreparedVideo, ImportError> {
    check_cancelled(cancel)?;
    let requested_source = match &video.source {
        MediaSource::Https(url) => url.clone(),
        MediaSource::Local(_) => {
            return Err(ImportError::InvalidInput(
                "Plik lokalny nie wymaga pobrania.".into(),
            ));
        }
    };
    if let Some(path) = cache.lookup(&requested_source) {
        return Ok(PreparedVideo {
            video,
            requested_source,
            path,
            metadata: None,
        });
    }
    let referrer = video
        .original_url
        .as_deref()
        .and_then(|url| crate::tiktok::validate_tiktok_url(url).ok());
    let mut metadata = fresh.lookup(&video, Instant::now());
    let from_fresh_page = metadata.is_some();
    if let Some(referrer) = &referrer
        && !from_fresh_page
    {
        // Saved/expired posts still bootstrap this process's own session and
        // renew signed media URLs before contacting the CDN.
        metadata = refresh_post(client, fresh, &mut video, referrer, cancel)?;
    }
    let first = download_candidates(
        client,
        cache,
        &video,
        metadata.as_ref(),
        referrer.as_ref(),
        protected,
        cancel,
    );
    let (source, path) = match (first, referrer.as_ref()) {
        (Ok(prepared), _) => prepared,
        (Err(failure), Some(referrer)) if from_fresh_page && failure.refreshable => {
            // Published URLs may expire before the conservative five-minute
            // TTL. At most one page refresh is allowed; retry never recurses.
            check_cancelled(cancel)?;
            fresh.remove(&video);
            metadata = refresh_post(client, fresh, &mut video, referrer, cancel)?;
            download_candidates(
                client,
                cache,
                &video,
                metadata.as_ref(),
                Some(referrer),
                protected,
                cancel,
            )
            .map_err(|failure| failure.error)?
        }
        (Err(failure), _) => return Err(failure.error),
    };
    video.source = MediaSource::Https(source);
    Ok(PreparedVideo {
        video,
        requested_source,
        path,
        metadata,
    })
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
                let mut http = None;
                let mut fresh = FreshPosts::default();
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
                                    let found = if input.contains("://") {
                                        let client =
                                            http_client(&mut http).map_err(|e| e.to_string())?;
                                        crate::network::resolve_input_with_client(
                                            &input,
                                            client,
                                            &job.cancel,
                                        )
                                    } else {
                                        crate::tiktok::import_local(std::path::Path::new(
                                            input.trim().trim_matches('"'),
                                        ))
                                    }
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
                        Task::Browse(request) => {
                            let result = http_client(&mut http)
                                .and_then(|client| {
                                    crate::network::browse(client, &request, &job.cancel)
                                })
                                .map_err(|e| e.to_string());
                            if !job.cancel.load(Ordering::Acquire)
                                && let Ok(page) = &result
                            {
                                fresh.remember_page(page, Instant::now());
                            }
                            WorkerEvent::Browsed {
                                generation: job.generation,
                                request,
                                result,
                            }
                        }
                        Task::Prepare { video, protected } => {
                            let result = (|| {
                                let client = http_client(&mut http)?;
                                let cache = cache.as_mut().ok_or_else(|| {
                                    ImportError::Unavailable(
                                        "Cache dyskowy jest niedostępny.".into(),
                                    )
                                })?;
                                prepare_video(
                                    client,
                                    cache,
                                    &mut fresh,
                                    video,
                                    &protected,
                                    &job.cancel,
                                )
                            })()
                            .map_err(|e: ImportError| e.to_string());
                            WorkerEvent::Prepared {
                                generation: job.generation,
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
    pub fn browse(&mut self, request: BrowseRequest) -> u64 {
        self.submit(Task::Browse(request))
    }
    pub fn prepare(&mut self, video: Video, protected: Vec<PathBuf>) -> u64 {
        self.submit(Task::Prepare { video, protected })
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

#[cfg(test)]
mod tests {
    use super::*;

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
