//! Imports run on the application's bounded worker, never on the UI thread.

use crate::tiktok::{self, ImportError, Video};
use std::{
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};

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
        let (body, canonical) =
            client.get_bytes(&url, RequestPolicy::TikTokPage, MAX_DOCUMENT_BYTES, cancel)?;
        let html = std::str::from_utf8(&body).map_err(|_| {
            ImportError::Unavailable("TikTok returned an unsupported page encoding.".into())
        })?;
        return Ok(vec![tiktok::parse_public_page(html, &canonical)?]);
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
    crate::tiktok::client::parse_response(&bytes, &canonical, request)
}
