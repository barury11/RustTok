//! A bounded disk cache for compressed media, with transactional publication.
//!
//! Call this only from the single network worker. A cache file becomes visible
//! only after a complete successful transfer and `sync_all`. Partial downloads
//! are owned by an RAII guard and disappear on cancellation or failure.

use crate::tiktok::{ImportError, read_bounded, stable_hash, validate_media_url};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime},
};

pub const DEFAULT_CACHE_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_MEDIA_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_CACHE_CLEAR_ENTRIES: usize = 4096;
const MAX_CACHE_AGE: Duration = Duration::from_secs(24 * 60 * 60);
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Aggregates contain no source addresses or paths. Bytes count removed media
/// files, not physical free space or sidecars. Cancellation/limits and cleanup
/// errors remain explicit even when an earlier entry was successfully removed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CacheClearReport {
    pub removed_media_files: u64,
    pub removed_media_bytes: u64,
    pub protected_files: u64,
    pub cleanup_errors: u64,
    pub visited_entries: usize,
    pub limit_reached: bool,
    pub cancelled: bool,
}

impl CacheClearReport {
    pub fn complete(&self) -> bool {
        !self.cancelled && !self.limit_reached && self.cleanup_errors == 0
    }
}

#[derive(Serialize, Deserialize)]
struct EntryMetadata {
    version: u32,
    source_url: String,
    bytes: u64,
    extension: String,
}

pub struct DiskCache {
    root: PathBuf,
    quota_bytes: u64,
}

struct PartialFile(PathBuf);
impl Drop for PartialFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

impl DiskCache {
    pub fn new(root: PathBuf, quota_bytes: u64) -> Result<Self, ImportError> {
        if quota_bytes == 0 {
            return Err(ImportError::InvalidInput(
                "The cache budget must be greater than zero.".into(),
            ));
        }
        fs::create_dir_all(&root)?;
        let root = fs::canonicalize(root)?;
        let mut cache = Self { root, quota_bytes };
        cache.clean_stale_partials()?;
        cache.prune_to(quota_bytes, &[])?;
        Ok(cache)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn quota_bytes(&self) -> u64 {
        self.quota_bytes
    }

    /// Reserve the maximum bounded progressive spool before creating it.
    /// Its `rusttok-*.media.part` filename keeps its live bytes in this cache's
    /// accounting. Pinned entries cannot be evicted to satisfy a reservation.
    #[cfg(windows)]
    pub fn reserve_stream(&mut self, protected: &[PathBuf]) -> Result<(), ImportError> {
        self.prune_to(
            self.quota_bytes - self.quota_bytes.min(MAX_MEDIA_BYTES),
            protected,
        )
    }

    pub fn lookup(&self, url: &str) -> Option<PathBuf> {
        let normalized = validate_media_url(url).ok()?;
        let base = self.entry_base(normalized.as_str());
        let metadata_path = base.with_extension("json");
        let metadata: EntryMetadata =
            serde_json::from_slice(&read_bounded(&metadata_path, 64 * 1024).ok()?).ok()?;
        if metadata.version != 2
            || metadata.source_url != normalized.as_str()
            || metadata.bytes == 0
            || !supported_extension(&metadata.extension)
        {
            return None;
        }
        // Metadata cannot supply a path or an arbitrary suffix. This check
        // precedes the path construction, keeping lookups inside the cache.
        let path = base.with_extension(&metadata.extension);
        let file_meta = fs::symlink_metadata(&path).ok()?;
        if !file_meta.file_type().is_file()
            || file_meta.len() != metadata.bytes
            || file_meta.len() > self.quota_bytes
        {
            return None;
        }
        if file_meta.modified().ok()?.elapsed().unwrap_or_default() > MAX_CACHE_AGE {
            return None;
        }
        // Updating the file timestamp supplies LRU ordering without a global
        // index rewrite on each hit. A locked file is still a usable hit.
        if let Ok(file) = OpenOptions::new().write(true).open(&path) {
            let _ = file.set_modified(SystemTime::now());
        }
        Some(path)
    }

    #[cfg(windows)]
    pub fn ensure(
        &mut self,
        url: &str,
        cancel: &std::sync::atomic::AtomicBool,
        protected: &[PathBuf],
    ) -> Result<PathBuf, ImportError> {
        crate::network::check_cancelled(cancel)?;
        if let Some(path) = self.lookup(url) {
            return Ok(path);
        }
        let parsed = validate_media_url(url)?;
        let client = crate::network::HttpClient::new()?;
        self.store_with(parsed.as_str(), protected, |file, limit| {
            client.download(&parsed, file, limit, cancel)
        })
    }

    /// Reserve a bounded slot, stream into a private file, then publish it.
    /// The supplied transport must obey `limit` while writing, as WinHTTP does.
    pub fn store_with<F>(
        &mut self,
        url: &str,
        protected: &[PathBuf],
        transfer: F,
    ) -> Result<PathBuf, ImportError>
    where
        F: FnOnce(&mut File, u64) -> Result<u64, ImportError>,
    {
        self.store_bounded_with(url, protected, MAX_MEDIA_BYTES, transfer)
    }

    /// Use the media-specific bound when reserving disk space. A short photo
    /// soundtrack should not evict a video's full 128 MiB reservation.
    pub fn store_bounded_with<F>(
        &mut self,
        url: &str,
        protected: &[PathBuf],
        max_bytes: u64,
        transfer: F,
    ) -> Result<PathBuf, ImportError>
    where
        F: FnOnce(&mut File, u64) -> Result<u64, ImportError>,
    {
        if max_bytes == 0 {
            return Err(ImportError::InvalidInput(
                "The media size limit must be greater than zero.".into(),
            ));
        }
        let normalized = validate_media_url(url)?;
        let base = self.entry_base(normalized.as_str());
        let metadata_path = base.with_extension("json");
        // Preserve pinned media even if the same key later changes container
        // or an unlikely filename hash collision occurs.
        if protected.iter().any(|path| {
            path.parent() == Some(self.root.as_path()) && path.file_stem() == base.file_name()
        }) {
            return Err(ImportError::Unavailable(
                "This cache entry is currently in use.".into(),
            ));
        }
        let limit = self.quota_bytes.min(MAX_MEDIA_BYTES).min(max_bytes);
        self.prune_to(self.quota_bytes - limit, protected)?;
        let partial = self.temporary_file("media")?;
        let mut file = OpenOptions::new().write(true).open(&partial.0)?;
        let bytes = transfer(&mut file, limit)?;
        if bytes == 0 || bytes > limit || file.metadata()?.len() != bytes {
            return Err(ImportError::Unavailable(
                "The transfer did not produce a complete, nonempty media file.".into(),
            ));
        }
        file.sync_all()?;
        drop(file);
        // Media Foundation selects local byte-stream handlers by suffix/MIME;
        // a custom `.media` suffix loses that information after downloading.
        let extension = container_extension(&partial.0, &normalized)?;
        let destination = base.with_extension(extension);
        let metadata_partial = self.temporary_file("json")?;
        let metadata = EntryMetadata {
            version: 2,
            source_url: normalized.into(),
            bytes,
            extension: extension.into(),
        };
        {
            let mut file = OpenOptions::new().write(true).open(&metadata_partial.0)?;
            serde_json::to_writer(&mut file, &metadata)?;
            file.flush()?;
            file.sync_all()?;
        }
        // A Windows player may hold a file open. Never forcibly remove or
        // truncate it; an ordinary sharing violation returns an error instead.
        remove_if_exists(&destination)?;
        remove_if_exists(&metadata_path)?;
        fs::rename(&partial.0, &destination)?;
        if let Err(error) = fs::rename(&metadata_partial.0, &metadata_path) {
            let _ = fs::remove_file(&destination);
            return Err(error.into());
        }
        Ok(destination)
    }

    pub fn clear(&mut self, protected: &[PathBuf]) -> Result<(), ImportError> {
        for (path, _, _) in self.entries()? {
            if protected.contains(&path) {
                continue;
            }
            self.remove_entry(&path)?;
        }
        Ok(())
    }

    /// Run only on the cache owner after the UI has acknowledged its current
    /// source pins and temporarily stopped changing sources. Never use the pin
    /// snapshot taken when a maintenance request was originally queued.
    ///
    /// This does not traverse directories or touch partials, cookies, sessions,
    /// user imports, or files outside the owned cache filename namespace.
    pub fn clear_unused(
        &mut self,
        protected: &[PathBuf],
        should_cancel: impl FnMut() -> bool,
    ) -> Result<CacheClearReport, ImportError> {
        self.clear_unused_with_limit(protected, should_cancel, MAX_CACHE_CLEAR_ENTRIES)
    }

    fn clear_unused_with_limit(
        &mut self,
        protected: &[PathBuf],
        mut should_cancel: impl FnMut() -> bool,
        entry_limit: usize,
    ) -> Result<CacheClearReport, ImportError> {
        let mut report = CacheClearReport::default();
        if should_cancel() {
            report.cancelled = true;
            return Ok(report);
        }
        for entry in fs::read_dir(&self.root)? {
            if should_cancel() {
                report.cancelled = true;
                break;
            }
            if report.visited_entries == entry_limit {
                report.limit_reached = true;
                break;
            }
            report.visited_entries += 1;
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    report.cleanup_errors += 1;
                    continue;
                }
            };
            let path = entry.path();
            if !is_cache_filename(&path) {
                continue;
            }
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => {
                    report.cleanup_errors += 1;
                    continue;
                }
            };
            if !metadata.file_type().is_file() {
                continue;
            }
            if protected.contains(&path) {
                report.protected_files += 1;
                continue;
            }
            match fs::remove_file(&path) {
                Ok(()) => {
                    report.removed_media_files += 1;
                    report.removed_media_bytes =
                        report.removed_media_bytes.saturating_add(metadata.len());
                    if self.remove_owned_sidecar(&path).is_err() {
                        report.cleanup_errors += 1;
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => report.cleanup_errors += 1,
            }
        }
        Ok(report)
    }

    fn entry_base(&self, url: &str) -> PathBuf {
        let key = format!("{:016x}", stable_hash(url.as_bytes()));
        self.root.join(key)
    }

    fn temporary_file(&self, extension: &str) -> Result<PartialFile, ImportError> {
        for _ in 0..32 {
            let number = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = self.root.join(format!(
                "rusttok-{}-{number}.{extension}.part",
                std::process::id()
            ));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(_) => return Ok(PartialFile(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error.into()),
            }
        }
        Err(ImportError::Unavailable(
            "Could not allocate a temporary cache file.".into(),
        ))
    }

    fn entries(&self) -> Result<Vec<(PathBuf, u64, SystemTime)>, ImportError> {
        let mut entries = Vec::new();
        for item in fs::read_dir(&self.root)? {
            let item = item?;
            let path = item.path();
            if !is_cache_filename(&path) {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_file() {
                entries.push((
                    path,
                    metadata.len(),
                    metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                ));
            }
        }
        Ok(entries)
    }

    fn prune_to(&mut self, target: u64, protected: &[PathBuf]) -> Result<(), ImportError> {
        let mut entries = self.entries()?;
        // A previous crash can leave a partial file. Count its bytes until the
        // stale-partial cleanup removes it; never silently exceed the quota.
        let mut total: u64 = self.partial_bytes()?.saturating_add(
            entries
                .iter()
                .fold(0u64, |total, (_, bytes, _)| total.saturating_add(*bytes)),
        );
        entries.sort_by_key(|(_, _, modified)| *modified);
        for (path, bytes, _) in entries {
            if total <= target {
                break;
            }
            if protected.contains(&path) {
                continue;
            }
            // Locked files remain counted against the budget.
            if self.remove_entry(&path).is_ok() {
                total = total.saturating_sub(bytes);
            }
        }
        if total > target {
            return Err(ImportError::Unavailable(
                "The cache budget is occupied by videos still in use. Prefetch was skipped.".into(),
            ));
        }
        Ok(())
    }

    fn partial_bytes(&self) -> Result<u64, ImportError> {
        let mut bytes = 0u64;
        for item in fs::read_dir(&self.root)? {
            let item = item?;
            let name = item.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("rusttok-") || !name.ends_with(".media.part") {
                continue;
            }
            let metadata = fs::symlink_metadata(item.path())?;
            if metadata.file_type().is_file() {
                bytes = bytes.saturating_add(metadata.len());
            }
        }
        Ok(bytes)
    }

    fn remove_entry(&self, path: &Path) -> Result<(), ImportError> {
        fs::remove_file(path)?;
        self.remove_owned_sidecar(path)
    }

    fn remove_owned_sidecar(&self, path: &Path) -> Result<(), ImportError> {
        let sidecar = path.with_extension("json");
        // Old container versions can share a key. Evicting an orphan must not
        // delete the sidecar belonging to a newer (possibly pinned) container.
        let metadata: Option<EntryMetadata> = read_bounded(&sidecar, 64 * 1024)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        if metadata.as_ref().is_some_and(|metadata| {
            path.extension()
                .is_some_and(|extension| extension == metadata.extension.as_str())
        }) || (metadata.is_none()
            && path
                .extension()
                .is_some_and(|extension| extension == "media"))
        {
            remove_if_exists(&sidecar)?;
        }
        Ok(())
    }

    fn clean_stale_partials(&self) -> Result<(), ImportError> {
        for item in fs::read_dir(&self.root)? {
            let item = item?;
            let path = item.path();
            let name = item.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("rusttok-") || !name.ends_with(".part") {
                continue;
            }
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.file_type().is_file()
                && metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.elapsed().ok())
                    .is_some_and(|age| age > MAX_CACHE_AGE)
            {
                let _ = fs::remove_file(path);
            }
        }
        Ok(())
    }
}

fn is_cache_filename(path: &Path) -> bool {
    // `.media` exists only to evict files from the pre-release cache format.
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| supported_extension(extension) || extension == "media")
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| {
                stem.len() == 16 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

fn supported_extension(extension: &str) -> bool {
    matches!(
        extension,
        "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm" | "mp3" | "m4a" | "aac" | "wav"
    )
}

fn container_extension(path: &Path, source: &url::Url) -> Result<&'static str, ImportError> {
    // This selects a registered container handler; Media Foundation still owns
    // all actual demuxing/codec validation. Never implement a codec here.
    let mut header = [0u8; 4096];
    let mut file = File::open(path)?;
    let mut length = 0;
    while length < header.len() {
        let read = file.read(&mut header[length..])?;
        if read == 0 {
            break;
        }
        length += read;
    }
    let header = &header[..length];
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        return Ok("mp4");
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"AVI " {
        return Ok("avi");
    }
    if header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WAVE" {
        return Ok("wav");
    }
    if header.starts_with(b"ID3")
        || (header.len() >= 4
            && header[0] == 0xff
            && header[1] & 0xe0 == 0xe0
            && header[1] & 0x06 != 0)
    {
        return Ok("mp3");
    }
    if header.len() >= 7 && header[0] == 0xff && header[1] & 0xf6 == 0xf0 {
        return Ok("aac");
    }
    if header.starts_with(&[
        0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0x00, 0xaa, 0x00, 0x62, 0xce,
        0x6c,
    ]) {
        return Ok("wmv");
    }
    if header.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        // EBML DocType element (ID 0x4282, one-byte finite size). Use the
        // declared container when present, without parsing media tracks.
        if header.windows(7).any(|bytes| bytes == b"\x42\x82\x84webm") {
            return Ok("webm");
        }
        if header
            .windows(11)
            .any(|bytes| bytes == b"\x42\x82\x88matroska")
        {
            return Ok("mkv");
        }
    }
    let suffix = Path::new(source.path())
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match suffix.as_deref() {
        Some("mp4") => Ok("mp4"), Some("m4v") => Ok("m4v"), Some("mov") => Ok("mov"),
        Some("wmv") => Ok("wmv"), Some("avi") => Ok("avi"), Some("mkv") => Ok("mkv"), Some("webm") => Ok("webm"),
        Some("mp3") => Ok("mp3"), Some("m4a") => Ok("m4a"), Some("aac") => Ok("aac"), Some("wav") => Ok("wav"),
        _ => Err(ImportError::Unavailable("Prefetch was skipped because the media container could not be identified. Direct playback remains available.".into())),
    }
}

fn remove_if_exists(path: &Path) -> Result<(), std::io::Error> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);
    impl TestDir {
        fn new() -> Self {
            let id = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("rusttok-cache-test-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_video(
        cache: &mut DiskCache,
        url: &str,
        bytes: usize,
        protected: &[PathBuf],
    ) -> Result<PathBuf, ImportError> {
        cache.store_with(url, protected, |file, limit| {
            assert!(bytes as u64 <= limit);
            file.write_all(&vec![42; bytes])?;
            Ok(bytes as u64)
        })
    }

    #[test]
    fn failed_and_cancelled_transfers_publish_nothing() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let url = "https://example.com/failed.mp4";
        assert!(
            cache
                .store_with(url, &[], |file, _| {
                    file.write_all(b"partial")?;
                    Err(ImportError::Cancelled)
                })
                .is_err()
        );
        assert!(cache.lookup(url).is_none());
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
    }

    #[test]
    fn completed_files_are_reused_and_truncated_files_rejected() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let url = "https://example.com/video.mp4";
        let path = write_video(&mut cache, url, 100, &[]).unwrap();
        assert_eq!(cache.lookup(url), Some(path.clone()));
        fs::write(&path, b"truncated").unwrap();
        assert!(cache.lookup(url).is_none());
    }

    #[test]
    fn smaller_audio_reservation_preserves_pinned_video_and_enforces_its_bound() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let video = write_video(&mut cache, "https://example.com/video.mp4", 600, &[]).unwrap();
        let audio_url = "https://example.com/signed-soundtrack";
        let audio = cache
            .store_bounded_with(
                audio_url,
                std::slice::from_ref(&video),
                256,
                |file, limit| {
                    assert_eq!(limit, 256);
                    file.write_all(b"ID3\x04\x00\x00\x00\x00\x00\x00")?;
                    Ok(10)
                },
            )
            .unwrap();
        assert_eq!(audio.extension().unwrap(), "mp3");
        assert_eq!(cache.lookup(audio_url), Some(audio.clone()));
        assert!(video.is_file());
        let excessive = cache.store_bounded_with(
            "https://example.com/too-large.mp3",
            &[video.clone(), audio.clone()],
            256,
            |file, _| {
                file.write_all(&[0; 257])?;
                Ok(257)
            },
        );
        assert!(excessive.is_err());
        assert!(cache.lookup("https://example.com/too-large.mp3").is_none());
        assert!(video.is_file() && audio.is_file());
        assert_eq!(cache.partial_bytes().unwrap(), 0);
    }

    #[test]
    fn audio_container_handlers_do_not_confuse_mp3_and_adts() {
        let temp = TestDir::new();
        let path = temp.0.join("sample");
        let source = url::Url::parse("https://example.com/opaque").unwrap();
        for (bytes, extension) in [
            (&b"\xff\xfb\x90\x64"[..], "mp3"),
            (&b"\xff\xf1\x50\x80\x00\x1f\xfc"[..], "aac"),
            (&b"RIFF\x00\x00\x00\x00WAVE"[..], "wav"),
        ] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(container_extension(&path, &source).unwrap(), extension);
        }
    }

    #[test]
    fn quota_preserves_pinned_files_and_skips_prefetch() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let first = write_video(&mut cache, "https://example.com/one.mp4", 600, &[]).unwrap();
        assert!(
            write_video(
                &mut cache,
                "https://example.com/two.mp4",
                600,
                std::slice::from_ref(&first)
            )
            .is_err()
        );
        assert!(first.exists());
        let second = write_video(&mut cache, "https://example.com/two.mp4", 600, &[]).unwrap();
        assert!(!first.exists());
        assert!(second.exists());
        assert!(
            cache
                .entries()
                .unwrap()
                .iter()
                .map(|(_, size, _)| size)
                .sum::<u64>()
                <= 1024
        );
    }

    #[cfg(windows)]
    #[test]
    fn progressive_reservation_counts_live_spools_and_preserves_pinned_media() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let pinned = write_video(&mut cache, "https://example.com/pinned.mp4", 600, &[]).unwrap();
        assert!(cache.reserve_stream(std::slice::from_ref(&pinned)).is_err());
        assert_eq!(fs::metadata(&pinned).unwrap().len(), 600);
        cache.reserve_stream(&[]).unwrap();
        assert!(!pinned.exists());

        let spool = temp.0.join("rusttok-stream-123-1.media.part");
        fs::write(&spool, [0u8; 100]).unwrap();
        assert!(
            cache.reserve_stream(&[]).is_err(),
            "a live stream counts against the reservation budget"
        );
        assert_eq!(fs::metadata(&spool).unwrap().len(), 100);
    }

    #[test]
    fn clear_only_removes_owned_unpinned_entries() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let path = write_video(&mut cache, "https://example.com/one.mp4", 100, &[]).unwrap();
        fs::write(temp.0.join("user-file.txt"), "leave this alone").unwrap();
        cache.clear(std::slice::from_ref(&path)).unwrap();
        assert!(path.exists());
        cache.clear(&[]).unwrap();
        assert!(!path.exists());
        assert!(temp.0.join("user-file.txt").exists());
    }

    #[test]
    fn clear_unused_preserves_active_sidecars_live_partials_and_foreign_files() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), DEFAULT_CACHE_BYTES).unwrap();
        let pinned = write_video(&mut cache, "https://example.com/playing.mp4", 123, &[]).unwrap();
        let unused = write_video(&mut cache, "https://example.com/unused.mp4", 217, &[]).unwrap();
        let untouched = [
            "rusttok-stream-123-1.media.part",
            "rusttok-123-2.media.part",
            "rusttok-123-3.json.part",
            "account.dpapi",
            "session.dpapi",
            "original-video.mp4",
            "user-file.txt",
        ];
        for name in untouched {
            fs::write(temp.0.join(name), b"keep").unwrap();
        }
        let directory = temp.0.join("0123456789abcdef.mp4");
        fs::create_dir(&directory).unwrap();
        fs::write(directory.join("original.mp4"), b"keep").unwrap();
        let report = cache
            .clear_unused(std::slice::from_ref(&pinned), || false)
            .unwrap();
        assert!(report.complete());
        assert_eq!(report.removed_media_files, 1);
        assert_eq!(report.removed_media_bytes, 217);
        assert_eq!(report.protected_files, 1);
        assert!(pinned.is_file() && pinned.with_extension("json").is_file());
        assert!(!unused.exists() && !unused.with_extension("json").exists());
        for name in untouched {
            assert_eq!(fs::read(temp.0.join(name)).unwrap(), b"keep");
        }
        assert_eq!(fs::read(directory.join("original.mp4")).unwrap(), b"keep");
    }

    #[test]
    fn clear_unused_limit_and_cancellation_stop_between_real_entries() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), DEFAULT_CACHE_BYTES).unwrap();
        for index in 0..4 {
            fs::write(temp.0.join(format!("{index:016x}.mp4")), [1; 10]).unwrap();
        }
        let report = cache.clear_unused_with_limit(&[], || false, 2).unwrap();
        assert!(!report.complete());
        assert!(report.limit_reached && !report.cancelled);
        assert_eq!(report.visited_entries, 2);
        assert_eq!(report.removed_media_files, 2);
        assert_eq!(report.removed_media_bytes, 20);
        assert_eq!(cache.entries().unwrap().len(), 2);

        let mut cancellation_checks = 0;
        let report = cache
            .clear_unused(&[], || {
                cancellation_checks += 1;
                cancellation_checks >= 3
            })
            .unwrap();
        assert!(report.cancelled && !report.complete());
        assert_eq!(report.removed_media_files, 1);
        assert_eq!(cache.entries().unwrap().len(), 1);
        let report = cache.clear_unused(&[], || true).unwrap();
        assert!(report.cancelled);
        assert_eq!(report.removed_media_files, 0);
        assert_eq!(cache.entries().unwrap().len(), 1);
    }

    #[test]
    fn clear_unused_reports_unavailable_directory_as_an_error() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), DEFAULT_CACHE_BYTES).unwrap();
        fs::remove_dir(&temp.0).unwrap();
        assert!(matches!(
            cache.clear_unused(&[], || false),
            Err(ImportError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn clear_unused_does_not_follow_media_symlinks() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.join("cache"), DEFAULT_CACHE_BYTES).unwrap();
        let original = temp.0.join("original.mp4");
        fs::write(&original, b"original").unwrap();
        let link = cache.root().join("0123456789abcdef.mp4");
        std::os::unix::fs::symlink(&original, &link).unwrap();
        let report = cache.clear_unused(&[], || false).unwrap();
        assert!(report.complete());
        assert_eq!(report.removed_media_files, 0);
        assert!(fs::symlink_metadata(link).unwrap().file_type().is_symlink());
        assert_eq!(fs::read(original).unwrap(), b"original");
    }

    #[cfg(windows)]
    #[test]
    fn clear_unused_reports_locked_files_without_counting_them_as_removed() {
        use std::os::windows::fs::OpenOptionsExt;

        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), DEFAULT_CACHE_BYTES).unwrap();
        let path = write_video(&mut cache, "https://example.com/locked.mp4", 100, &[]).unwrap();
        let locked = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let report = cache.clear_unused(&[], || false).unwrap();
        assert!(!report.complete());
        assert_eq!(report.cleanup_errors, 1);
        assert_eq!(report.removed_media_files, 0);
        assert_eq!(report.removed_media_bytes, 0);
        assert!(path.is_file() && path.with_extension("json").is_file());
        drop(locked);
        assert!(cache.clear_unused(&[], || false).unwrap().complete());
        assert!(!path.exists());
    }

    #[test]
    fn metadata_source_mismatch_never_returns_wrong_video() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let url = "https://example.com/one.mp4";
        let path = write_video(&mut cache, url, 100, &[]).unwrap();
        let metadata = EntryMetadata {
            version: 2,
            source_url: "https://example.com/another.mp4".into(),
            bytes: 100,
            extension: "mp4".into(),
        };
        fs::write(
            path.with_extension("json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert!(cache.lookup(url).is_none());
    }

    #[test]
    fn recent_crash_partial_counts_against_quota() {
        let temp = TestDir::new();
        fs::write(temp.0.join("rusttok-999999-1.media.part"), vec![1; 600]).unwrap();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        assert!(write_video(&mut cache, "https://example.com/new.mp4", 600, &[]).is_err());
    }

    #[test]
    fn mp4_magic_publishes_registered_suffix_for_extensionless_url() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let url = "https://example.com/signed-media?signature=synthetic";
        let bytes = b"\0\0\0\x18ftypisom\0\0\0\0isommp42";
        let path = cache
            .store_with(url, &[], |file, _| {
                file.write_all(bytes)?;
                Ok(bytes.len() as u64)
            })
            .unwrap();
        assert_eq!(path.extension().unwrap(), "mp4");
        assert_eq!(cache.lookup(url), Some(path));
    }

    #[test]
    fn unknown_extensionless_container_is_not_published() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        assert!(write_video(&mut cache, "https://example.com/opaque", 100, &[]).is_err());
        assert_eq!(fs::read_dir(&temp.0).unwrap().count(), 0);
    }

    #[test]
    fn hostile_metadata_extension_cannot_escape_cache() {
        let temp = TestDir::new();
        let mut cache = DiskCache::new(temp.0.clone(), 1024).unwrap();
        let url = "https://example.com/one.mp4";
        let path = write_video(&mut cache, url, 100, &[]).unwrap();
        let metadata = EntryMetadata {
            version: 2,
            source_url: url.into(),
            bytes: 100,
            extension: "../outside.mp4".into(),
        };
        fs::write(
            path.with_extension("json"),
            serde_json::to_vec(&metadata).unwrap(),
        )
        .unwrap();
        assert!(cache.lookup(url).is_none());
        assert!(path.exists());
    }

    #[test]
    fn common_container_magic_uses_only_known_extensions() {
        let temp = TestDir::new();
        let path = temp.0.join("probe");
        let url = url::Url::parse("https://example.com/opaque").unwrap();
        for (bytes, expected) in [
            (&b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm"[..], "webm"),
            (&b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska"[..], "mkv"),
            (&b"RIFF\0\0\0\0AVI "[..], "avi"),
        ] {
            fs::write(&path, bytes).unwrap();
            assert_eq!(container_extension(&path, &url).unwrap(), expected);
        }
    }
}
