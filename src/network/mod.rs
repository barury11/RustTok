//! Imports run on the application's bounded worker, never on the UI thread.

use crate::tiktok::{self, ImportError, Video};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

pub mod cookies;

#[cfg(any(windows, test))]
mod audio;

#[cfg(windows)]
pub mod account;

#[cfg(windows)]
mod winhttp;
#[cfg(windows)]
pub use winhttp::{HttpClient, RequestPolicy};

pub fn check_cancelled(cancel: &AtomicBool) -> Result<(), ImportError> {
    if cancel.load(Ordering::Relaxed) {
        Err(ImportError::Cancelled)
    } else {
        Ok(())
    }
}

pub fn resolve_input(input: &str, cancel: &AtomicBool) -> Result<Vec<Video>, ImportError> {
    #[cfg(windows)]
    {
        resolve_input_with_client(input, &HttpClient::new()?, cancel)
    }
    #[cfg(not(windows))]
    resolve_local_input(input, cancel)
}

#[cfg(not(windows))]
fn resolve_local_input(input: &str, cancel: &AtomicBool) -> Result<Vec<Video>, ImportError> {
    check_cancelled(cancel)?;
    let input = input.trim().trim_matches('"');
    if input.is_empty() {
        return Err(ImportError::InvalidInput(
            "Choose a file or paste an HTTPS video URL.".into(),
        ));
    }
    if !input.contains("://") {
        return tiktok::import_local(Path::new(input));
    }
    let url = tiktok::validate_media_url(input)?;
    let _ = url;
    Err(ImportError::Unavailable(
        "Network importing is available in the Windows app.".into(),
    ))
}

/// All imports in one application instance share this worker-owned HTTP session.
/// It contains only cookies issued to RustTok, never another browser's session.
#[cfg(windows)]
pub fn resolve_input_with_client(
    input: &str,
    client: &HttpClient,
    cancel: &AtomicBool,
) -> Result<Vec<Video>, ImportError> {
    check_cancelled(cancel)?;
    let input = input.trim().trim_matches('"');
    if input.is_empty() {
        return Err(ImportError::InvalidInput(
            "Wybierz plik lub wklej adres HTTPS.".into(),
        ));
    }
    if !input.contains("://") {
        return tiktok::import_local(Path::new(input));
    }
    let url = tiktok::validate_media_url(input)?;
    use crate::tiktok::{MAX_DOCUMENT_BYTES, MediaSource};
    if url.host_str().is_some_and(tiktok::is_tiktok_host) {
        return browse(client, &tiktok::BrowseRequest::Video(url.into()), cancel)
            .map(|result| result.videos);
    }
    if url.path().to_ascii_lowercase().ends_with(".json") {
        let (body, _) =
            client.get_bytes(&url, RequestPolicy::PublicHttps, MAX_DOCUMENT_BYTES, cancel)?;
        return tiktok::parse_playlist(&body, None);
    }
    // Verify that an arbitrary pasted webpage is actually media. A GET is
    // used because signed CDNs often reject HEAD; its body is not downloaded.
    client.probe_media(&url, cancel)?;
    let name = url
        .path_segments()
        .and_then(|mut segments| segments.next_back())
        .filter(|name| !name.is_empty())
        .unwrap_or("HTTPS video")
        .to_owned();
    Ok(vec![Video {
        id: format!(
            "https-{:016x}",
            tiktok::stable_hash(url.as_str().as_bytes())
        ),
        author: url.host_str().unwrap_or("HTTPS source").into(),
        caption: name,
        source: MediaSource::Https(url.into()),
        original_url: None,
        duration: None,
    }])
}

#[cfg(windows)]
pub fn browse(
    client: &HttpClient,
    request: &crate::tiktok::client::BrowseRequest,
    cancel: &AtomicBool,
) -> Result<crate::tiktok::client::BrowseResult, ImportError> {
    let url = request.url()?;
    let (bytes, canonical) = client.get_bytes(
        &url,
        RequestPolicy::TikTokPage,
        tiktok::MAX_DOCUMENT_BYTES,
        cancel,
    )?;
    check_cancelled(cancel)?;
    let parsed = crate::tiktok::client::parse_response(&bytes, &canonical, request);
    // Some published photo links return an empty SSR shell, while TikTok's
    // ordinary /video/ route returns that same photo post's inert JSON. This
    // fallback is restricted to a successful HTTP response with missing data;
    // a transport error, authorization denial or rate limit never reaches it.
    if matches!(&parsed, Err(ImportError::MissingPostData))
        && matches!(request, tiktok::BrowseRequest::Video(_))
        && let Some(alternative) = photo_video_route(&canonical)
    {
        let (bytes, final_url) = client.get_bytes(
            &alternative,
            RequestPolicy::TikTokPage,
            tiktok::MAX_DOCUMENT_BYTES,
            cancel,
        )?;
        check_cancelled(cancel)?;
        return crate::tiktok::client::parse_response(&bytes, &final_url, request);
    }
    parsed
}

#[cfg(any(windows, test))]
fn photo_video_route(canonical: &url::Url) -> Option<url::Url> {
    tiktok::validate_tiktok_url(canonical.as_str()).ok()?;
    let segments: Vec<_> = canonical.path_segments()?.collect();
    let [handle, "photo", id] = segments.as_slice() else {
        return None;
    };
    if !handle.starts_with('@')
        || handle.len() < 2
        || id.is_empty()
        || id.len() > 32
        || !id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    let mut alternative = canonical.clone();
    alternative.set_path(&format!("/{handle}/video/{id}"));
    Some(alternative)
}

#[cfg(test)]
mod route_tests {
    use super::photo_video_route;
    use url::Url;

    #[test]
    fn photo_fallback_changes_only_the_same_public_post_route() {
        let original = Url::parse("https://www.tiktok.com/@example/photo/123456?lang=pl").unwrap();
        assert_eq!(
            photo_video_route(&original).unwrap().as_str(),
            "https://www.tiktok.com/@example/video/123456?lang=pl"
        );
        for input in [
            "https://example.com/@example/photo/123456",
            "https://www.tiktok.com/@example/video/123456",
            "https://www.tiktok.com/@example/photo/123456/extra",
            "https://www.tiktok.com/@example/photo/not-an-id",
            "https://www.tiktok.com/photo/123456",
        ] {
            assert!(photo_video_route(&Url::parse(input).unwrap()).is_none());
        }
    }
}
