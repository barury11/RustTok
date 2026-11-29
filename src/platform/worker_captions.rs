//! Explicit subtitle requests on the existing control worker.
//!
//! Published addresses must belong to the exact selected post and its current
//! parsed metadata. Neither local failures nor remote refusals refresh media,
//! change playback, or try another address.

use crate::{
    captions::{CaptionFormat, CaptionTimeline, MAX_CAPTION_BYTES},
    network::check_cancelled,
    tiktok::{
        ImportError, MediaSource, PostMetadata, Video,
        captions::{CaptionTrack, validate_caption_url},
        validate_tiktok_url,
    },
};
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use url::Url;

// Only one request is queued. Keeping the public owned payload explicit avoids
// another allocation or a second, less strongly bound remote-request model.
#[allow(clippy::large_enum_variant)]
pub enum CaptionRequest {
    Local {
        video_key: String,
        path: PathBuf,
    },
    Published {
        video: Video,
        metadata: PostMetadata,
        track: CaptionTrack,
    },
}

impl CaptionRequest {
    pub fn video_key(&self) -> String {
        match self {
            Self::Local { video_key, .. } => video_key.clone(),
            Self::Published { video, .. } => crate::app::video_key(video),
        }
    }
}

/// The injected fetch is invoked at most once, and only after post/URL checks.
/// The production closure uses the worker's existing shared-cookie HttpClient.
pub(super) fn load(
    request: &CaptionRequest,
    cancel: &AtomicBool,
    mut fetch: impl FnMut(&Url, &Url) -> Result<Vec<u8>, ImportError>,
) -> Result<CaptionTimeline, ImportError> {
    check_cancelled(cancel)?;
    let (bytes, format) = match request {
        CaptionRequest::Local { video_key, path } => {
            if video_key.is_empty() {
                return Err(invalid("Brak powiązania napisów z odtwarzanym materiałem."));
            }
            let format = local_format(path)?;
            (read_local(path, cancel)?, format)
        }
        CaptionRequest::Published {
            video,
            metadata,
            track,
        } => {
            let (address, referrer) = published_target(video, metadata, track)?;
            check_cancelled(cancel)?;
            (fetch(&address, &referrer)?, track.format)
        }
    };
    check_cancelled(cancel)?;
    if bytes.len() > MAX_CAPTION_BYTES {
        return Err(ImportError::TooLarge);
    }
    crate::captions::parse(&bytes, format)
        .map_err(|error| ImportError::Unavailable(format!("Nie można odczytać napisów: {error}")))
}

fn local_format(path: &Path) -> Result<CaptionFormat, ImportError> {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("vtt") => Ok(CaptionFormat::WebVtt),
        Some("srt") => Ok(CaptionFormat::Srt),
        _ => Err(invalid(
            "Wybierz plik napisów .vtt lub .srt w kodowaniu UTF-8.",
        )),
    }
}

fn read_local(path: &Path, cancel: &AtomicBool) -> Result<Vec<u8>, ImportError> {
    check_cancelled(cancel)?;
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(invalid("Wybierz zwykły plik napisów."));
    }
    if metadata.len() > MAX_CAPTION_BYTES as u64 {
        return Err(ImportError::TooLarge);
    }
    // The extra byte detects a file growing after metadata was read. Reads are
    // bounded even when the user explicitly selects an unusual file provider.
    let mut source = file.take(MAX_CAPTION_BYTES as u64 + 1);
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    let mut buffer = [0_u8; 8192];
    loop {
        check_cancelled(cancel)?;
        let read = source.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        if bytes.len() + read > MAX_CAPTION_BYTES {
            return Err(ImportError::TooLarge);
        }
        bytes.extend_from_slice(&buffer[..read]);
    }
    check_cancelled(cancel)?;
    Ok(bytes)
}

fn published_target(
    video: &Video,
    metadata: &PostMetadata,
    track: &CaptionTrack,
) -> Result<(Url, Url), ImportError> {
    if track.post_id != video.id
        || !metadata.caption_tracks.contains(track)
        || matches!(video.source, MediaSource::Local(_))
    {
        return Err(invalid("Ścieżka napisów nie należy do wybranego posta."));
    }
    let original = video
        .original_url
        .as_deref()
        .ok_or_else(|| invalid("Brak oryginalnego adresu posta dla napisów."))?;
    let referrer = validate_tiktok_url(original)?;
    let segments: Vec<_> = referrer
        .path_segments()
        .ok_or_else(|| invalid("Nieprawidłowy adres posta dla napisów."))?
        .collect();
    let [handle, kind, post_id] = segments.as_slice() else {
        return Err(invalid("Nieprawidłowy adres posta dla napisów."));
    };
    if !handle.starts_with('@')
        || handle.len() < 2
        || !matches!(*kind, "video" | "photo")
        || *post_id != video.id
        || post_id.is_empty()
        || post_id.len() > 32
        || !post_id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(invalid("Adres napisów wskazuje inny post."));
    }
    Ok((validate_caption_url(&track.url)?, referrer))
}

fn invalid(message: &str) -> ImportError {
    ImportError::InvalidInput(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        fs,
        sync::atomic::{AtomicU64, Ordering},
    };

    static FILE_SEQUENCE: AtomicU64 = AtomicU64::new(1);
    const WEBVTT: &[u8] = b"WEBVTT\n\n00:00.000 --> 00:01.000\nCaption test\n";

    fn published() -> CaptionRequest {
        let track = CaptionTrack {
            post_id: "12345".into(),
            language: "en".into(),
            format: CaptionFormat::WebVtt,
            url: "https://v16.tiktokcdn.com/caption.vtt?signature=unchanged".into(),
        };
        CaptionRequest::Published {
            video: Video {
                id: track.post_id.clone(),
                author: "creator".into(),
                caption: "Synthetic caption transport test".into(),
                source: MediaSource::Https("https://v16.tiktokcdn.com/video.mp4".into()),
                original_url: Some("https://www.tiktok.com/@creator/video/12345".into()),
                duration: Some(1.0),
            },
            metadata: PostMetadata {
                caption_tracks: vec![track.clone()],
                ..PostMetadata::default()
            },
            track,
        }
    }

    #[test]
    fn published_fetch_preserves_url_and_referrer_and_never_retries_refusal() {
        let request = published();
        let cancel = AtomicBool::new(false);
        let attempts = Cell::new(0);
        let timeline = load(&request, &cancel, |url, referrer| {
            attempts.set(attempts.get() + 1);
            assert_eq!(
                url.as_str(),
                "https://v16.tiktokcdn.com/caption.vtt?signature=unchanged"
            );
            assert_eq!(
                referrer.as_str(),
                "https://www.tiktok.com/@creator/video/12345"
            );
            Ok(WEBVTT.to_vec())
        })
        .unwrap();
        assert_eq!(attempts.get(), 1);
        assert_eq!(timeline.cue_count(), 1);
        for refusal in [
            ImportError::AccessDenied { status: 403 },
            ImportError::VerificationRequired,
            ImportError::RateLimited {
                retry_at_unix: None,
            },
        ] {
            let mut error = Some(refusal);
            attempts.set(0);
            assert!(
                load(&request, &cancel, |_, _| {
                    attempts.set(attempts.get() + 1);
                    Err(error.take().expect("one request only"))
                })
                .is_err()
            );
            assert_eq!(attempts.get(), 1);
        }
    }

    #[test]
    fn changed_post_membership_or_foreign_url_never_reaches_the_network() {
        for alteration in 0..4 {
            let mut request = published();
            let CaptionRequest::Published {
                video,
                metadata,
                track,
            } = &mut request
            else {
                unreachable!()
            };
            match alteration {
                0 => {
                    video.original_url = Some("https://www.tiktok.com/@creator/video/54321".into())
                }
                1 => video.id = "54321".into(),
                2 => track.url.push_str("&unpublished=1"),
                _ => {
                    track.url = "https://example.com/caption.vtt".into();
                    metadata.caption_tracks = vec![track.clone()];
                }
            }
            assert!(
                load(&request, &AtomicBool::new(false), |_, _| {
                    panic!("unbound caption request reached transport")
                })
                .is_err()
            );
        }
    }

    #[test]
    fn local_load_is_bounded_and_never_constructs_a_network_request() {
        let root = std::env::temp_dir().join(format!(
            "rusttok-caption-test-{}-{}",
            std::process::id(),
            FILE_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&root).unwrap();
        let path = root.join("chosen.VTT");
        fs::write(&path, WEBVTT).unwrap();
        let request = CaptionRequest::Local {
            video_key: "synthetic-local-video".into(),
            path: path.clone(),
        };
        let timeline = load(&request, &AtomicBool::new(false), |_, _| {
            panic!("local captions must not use HTTP")
        })
        .unwrap();
        assert_eq!(timeline.cue_count(), 1);
        File::create(&path)
            .unwrap()
            .set_len(MAX_CAPTION_BYTES as u64 + 1)
            .unwrap();
        assert!(matches!(
            load(&request, &AtomicBool::new(false), |_, _| unreachable!()),
            Err(ImportError::TooLarge)
        ));
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(load(&request, &AtomicBool::new(false), |_, _| unreachable!()).is_err());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn cancellation_before_and_during_fetch_cannot_publish_a_timeline() {
        let request = published();
        assert!(matches!(
            load(&request, &AtomicBool::new(true), |_, _| unreachable!()),
            Err(ImportError::Cancelled)
        ));
        let cancel = AtomicBool::new(false);
        let result = load(&request, &cancel, |_, _| {
            cancel.store(true, Ordering::Release);
            Ok(WEBVTT.to_vec())
        });
        assert!(matches!(result, Err(ImportError::Cancelled)));
    }
}
