//! Portable source models and strict parsing of public TikTok page data.
//!
//! This is deliberately not an undocumented API client. If a public page does
//! not disclose a playable URL, import fails without trying to defeat a login,
//! CAPTCHA, region restriction, or access check.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fmt, fs,
    io::Read,
    net::IpAddr,
    path::{Path, PathBuf},
};
use url::{Host, Url};

pub mod display_api;

pub const MAX_DOCUMENT_BYTES: usize = 8 * 1024 * 1024;
pub const MAX_PLAYLIST_ITEMS: usize = 10_000;
pub const MAX_URL_BYTES: usize = 16 * 1024;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum MediaSource {
    Local(PathBuf),
    Https(String),
}

impl MediaSource {
    pub fn as_player_source(&self) -> String {
        match self {
            Self::Local(path) => Url::from_file_path(path)
                .map(|url| url.into())
                .unwrap_or_else(|()| path.to_string_lossy().into_owned()),
            Self::Https(url) => url.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Video {
    pub id: String,
    pub author: String,
    pub caption: String,
    pub source: MediaSource,
    #[serde(default)]
    pub original_url: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Playlist {
    pub version: u32,
    pub videos: Vec<Video>,
}

#[derive(Debug)]
pub enum ImportError {
    InvalidInput(String),
    Unavailable(String),
    TooLarge,
    Cancelled,
    Network(String),
    Io(std::io::Error),
    Json(serde_json::Error),
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(message) | Self::Unavailable(message) | Self::Network(message) => {
                f.write_str(message)
            }
            Self::TooLarge => f.write_str("This source exceeds the configured size limit."),
            Self::Cancelled => f.write_str("Import cancelled."),
            Self::Io(error) => write!(f, "Could not read or save the file: {error}"),
            Self::Json(error) => write!(f, "Invalid JSON document: {error}"),
        }
    }
}

impl std::error::Error for ImportError {}
impl From<std::io::Error> for ImportError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<serde_json::Error> for ImportError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

/// HTTPS URLs never carry credentials, fragments, control characters or local IPs.
pub fn validate_media_url(value: &str) -> Result<Url, ImportError> {
    if value.len() > MAX_URL_BYTES || value.chars().any(char::is_control) {
        return Err(ImportError::InvalidInput(
            "The URL is too long or contains control characters.".into(),
        ));
    }
    let url = Url::parse(value)
        .map_err(|_| ImportError::InvalidInput("Enter a complete HTTPS URL.".into()))?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(ImportError::InvalidInput(
            "Only HTTPS URLs without credentials or fragments are supported.".into(),
        ));
    }
    let public = match url.host() {
        Some(Host::Domain(host)) => {
            host.contains('.')
                && host != "localhost"
                && !host.ends_with(".localhost")
                && !host.ends_with(".local")
                && !host.ends_with(".internal")
                && !host.ends_with('.')
        }
        Some(Host::Ipv4(ip)) => public_ip(IpAddr::V4(ip)),
        Some(Host::Ipv6(ip)) => public_ip(IpAddr::V6(ip)),
        None => false,
    };
    if !public {
        return Err(ImportError::InvalidInput(
            "Remote sources must use a public HTTPS host.".into(),
        ));
    }
    Ok(url)
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
                && ip.octets()[0] != 0
                && ip.octets()[0] < 240
                && !(ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
        }
        IpAddr::V6(ip) => {
            if let Some(mapped) = ip.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(mapped));
            }
            !ip.is_loopback()
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && (ip.segments()[0] & 0xfe00) != 0xfc00
                && (ip.segments()[0] & 0xffc0) != 0xfe80
        }
    }
}

pub fn is_tiktok_host(host: &str) -> bool {
    matches!(
        host,
        "tiktok.com" | "www.tiktok.com" | "m.tiktok.com" | "vm.tiktok.com" | "vt.tiktok.com"
    )
}

pub fn validate_tiktok_url(value: &str) -> Result<Url, ImportError> {
    let url = validate_media_url(value)?;
    if !url.host_str().is_some_and(is_tiktok_host) || url.port_or_known_default() != Some(443) {
        return Err(ImportError::InvalidInput(
            "Use a video link on tiktok.com, vm.tiktok.com or vt.tiktok.com.".into(),
        ));
    }
    Ok(url)
}

fn is_tiktok_media_host(host: &str) -> bool {
    [
        "tiktok.com",
        "tiktokcdn.com",
        "tiktokcdn-us.com",
        "tiktokv.com",
        "muscdn.com",
        "ibytedtos.com",
        "byteoversea.com",
    ]
    .iter()
    .any(|domain| {
        host == *domain
            || host
                .strip_suffix(domain)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

pub fn is_video_path(path: &Path) -> bool {
    path.extension()
        .and_then(|s| s.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "mp4" | "m4v" | "mov" | "wmv" | "avi" | "mkv" | "webm"
            )
        })
}

pub fn import_local(path: &Path) -> Result<Vec<Video>, ImportError> {
    let canonical = fs::canonicalize(path)?;
    if !canonical.is_file() {
        return Err(ImportError::InvalidInput(
            "Choose a video file or a JSON playlist.".into(),
        ));
    }
    if canonical
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        let data = read_bounded(&canonical, MAX_DOCUMENT_BYTES)?;
        return parse_playlist(&data, canonical.parent());
    }
    if !is_video_path(&canonical) {
        return Err(ImportError::InvalidInput(
            "Unsupported file extension. Use MP4, M4V, MOV, WMV, AVI, MKV or WebM.".into(),
        ));
    }
    let name = canonical
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(vec![Video {
        id: format!(
            "local-{:016x}",
            stable_hash(canonical.to_string_lossy().as_bytes())
        ),
        author: "Local file".into(),
        caption: name,
        source: MediaSource::Local(canonical),
        original_url: None,
        duration: None,
    }])
}

pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, ImportError> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > limit as u64 {
        return Err(ImportError::TooLarge);
    }
    let mut data = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(ImportError::TooLarge);
    }
    Ok(data)
}

/// A remote playlist passes `None`; it cannot reference any local filesystem path.
pub fn parse_playlist(data: &[u8], local_base: Option<&Path>) -> Result<Vec<Video>, ImportError> {
    if data.len() > MAX_DOCUMENT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let mut playlist: Playlist = serde_json::from_slice(data)?;
    if playlist.version != 1 {
        return Err(ImportError::InvalidInput(
            "Unsupported playlist version; expected version 1.".into(),
        ));
    }
    if playlist.videos.is_empty() || playlist.videos.len() > MAX_PLAYLIST_ITEMS {
        return Err(ImportError::InvalidInput(format!(
            "A playlist must contain 1–{MAX_PLAYLIST_ITEMS} videos."
        )));
    }
    let mut seen = std::collections::HashSet::new();
    for video in &mut playlist.videos {
        if video.id.is_empty()
            || video.id.len() > 256
            || video.id.chars().any(char::is_control)
            || !seen.insert(video.id.clone())
        {
            return Err(ImportError::InvalidInput(
                "Playlist IDs must be nonempty, unique and at most 256 bytes.".into(),
            ));
        }
        if video.author.len() > 1024
            || video.caption.len() > 32 * 1024
            || video.author.contains('\0')
            || video.caption.contains('\0')
            || video.duration.is_some_and(|d| !d.is_finite() || d < 0.0)
        {
            return Err(ImportError::InvalidInput(
                "Invalid playlist metadata.".into(),
            ));
        }
        if let Some(original) = &video.original_url {
            validate_media_url(original)?;
        }
        match &mut video.source {
            MediaSource::Https(value) => *value = validate_media_url(value)?.into(),
            MediaSource::Local(path) => {
                let base = local_base.ok_or_else(|| {
                    ImportError::InvalidInput(
                        "Remote playlists cannot reference local files.".into(),
                    )
                })?;
                let resolved = if path.is_absolute() {
                    path.clone()
                } else {
                    base.join(&*path)
                };
                let resolved = fs::canonicalize(resolved)?;
                if !resolved.is_file() || !is_video_path(&resolved) {
                    return Err(ImportError::InvalidInput(
                        "A playlist source is not a supported video file.".into(),
                    ));
                }
                *path = resolved;
            }
        }
    }
    Ok(playlist.videos)
}

pub fn parse_public_page(html: &str, canonical: &Url) -> Result<Video, ImportError> {
    validate_tiktok_url(canonical.as_str())?;
    if html.len() > MAX_DOCUMENT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let expected = video_id_from_url(canonical);
    if let Some(json) = script_payload(html, "__UNIVERSAL_DATA_FOR_REHYDRATION__") {
        let data: Value = serde_json::from_str(json)?;
        if let Some(detail) = data.pointer("/__DEFAULT_SCOPE__/webapp.video-detail") {
            if detail
                .get("statusCode")
                .and_then(Value::as_i64)
                .is_some_and(|status| status != 0)
            {
                return Err(ImportError::Unavailable("TikTok reports that this video is unavailable. Open it in your browser to check access.".into()));
            }
            if let Some(item) = detail.pointer("/itemInfo/itemStruct") {
                return video_from_item(item, canonical, expected.as_deref());
            }
        }
    }
    for script in ["SIGI_STATE", "sigi-persisted-data"] {
        if let Some(json) = script_payload(html, script) {
            let data: Value = serde_json::from_str(json)?;
            if let Some(items) = data.get("ItemModule").and_then(Value::as_object) {
                let item = expected.as_ref().and_then(|id| items.get(id)).or_else(|| {
                    if expected.is_none() && items.len() == 1 {
                        items.values().next()
                    } else {
                        None
                    }
                });
                if let Some(item) = item {
                    return video_from_item(item, canonical, expected.as_deref());
                }
            }
        }
    }
    Err(ImportError::Unavailable("TikTok did not expose playable public video data. The page may require login, a CAPTCHA, or use an unsupported format. Open the original link in your browser.".into()))
}

fn video_id_from_url(url: &Url) -> Option<String> {
    let segments: Vec<_> = url.path_segments()?.collect();
    segments.windows(2).find_map(|pair| {
        (pair[0] == "video" && !pair[1].is_empty() && pair[1].bytes().all(|b| b.is_ascii_digit()))
            .then(|| pair[1].to_owned())
    })
}

fn video_from_item(
    item: &Value,
    canonical: &Url,
    expected: Option<&str>,
) -> Result<Video, ImportError> {
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty() && id.len() <= 256 && id.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| {
            ImportError::Unavailable("TikTok returned incomplete video metadata.".into())
        })?;
    if expected.is_some_and(|expected| expected != id) {
        return Err(ImportError::Unavailable(
            "TikTok returned a different video than the requested link.".into(),
        ));
    }
    let video = item
        .get("video")
        .ok_or_else(|| ImportError::Unavailable("This post is not a playable video.".into()))?;
    // Prefer the published H.264 play address; do not synthesize signed URLs.
    let direct = video
        .get("playAddr")
        .and_then(Value::as_str)
        .or_else(|| video.pointer("/playAddr/UrlList/0").and_then(Value::as_str))
        .or_else(|| video.get("downloadAddr").and_then(Value::as_str))
        .ok_or_else(|| {
            ImportError::Unavailable(
                "TikTok did not publish a direct video URL for this post.".into(),
            )
        })?;
    let media = validate_media_url(direct)?;
    if !media.host_str().is_some_and(is_tiktok_media_host) {
        return Err(ImportError::Unavailable(
            "The video URL is not on a recognized TikTok media host.".into(),
        ));
    }
    let author = item
        .pointer("/author/uniqueId")
        .and_then(Value::as_str)
        .or_else(|| item.get("author").and_then(Value::as_str))
        .unwrap_or("TikTok");
    let caption = item.get("desc").and_then(Value::as_str).unwrap_or("");
    if author.len() > 1024
        || caption.len() > 32 * 1024
        || author.contains('\0')
        || caption.contains('\0')
    {
        return Err(ImportError::Unavailable(
            "TikTok returned oversized or malformed text metadata.".into(),
        ));
    }
    let mut original = canonical.clone();
    original.set_query(None);
    let duration = video
        .get("duration")
        .and_then(Value::as_f64)
        .filter(|d| d.is_finite() && *d >= 0.0);
    Ok(Video {
        id: id.into(),
        author: author.into(),
        caption: caption.into(),
        source: MediaSource::Https(media.into()),
        original_url: Some(original.into()),
        duration,
    })
}

/// Minimal script attribute scanner; JSON stays inert and is never evaluated.
fn script_payload<'a>(html: &'a str, id: &str) -> Option<&'a str> {
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(offset) = lower[cursor..].find("<script") {
        let start = cursor + offset + 7;
        if lower
            .as_bytes()
            .get(start)
            .is_some_and(|b| !b.is_ascii_whitespace() && *b != b'>')
        {
            cursor = start;
            continue;
        }
        let end = tag_end(html, start)?;
        let close = script_close(&lower, end + 1)?;
        if attribute_value(&html[start..end], "id").is_some_and(|value| value == id) {
            return Some(&html[end + 1..close]);
        }
        cursor = close + 8;
        if cursor >= html.len() {
            break;
        }
    }
    None
}

fn script_close(lower: &str, mut cursor: usize) -> Option<usize> {
    while let Some(offset) = lower[cursor..].find("</script") {
        let start = cursor + offset;
        let after = start + 8;
        if lower
            .as_bytes()
            .get(after)
            .is_none_or(|byte| byte.is_ascii_whitespace() || *byte == b'>')
        {
            return Some(start);
        }
        cursor = after;
    }
    None
}

fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (offset, byte) in html.as_bytes()[start..].iter().copied().enumerate() {
        match (quote, byte) {
            (Some(q), b) if q == b => quote = None,
            (None, b'\'' | b'"') => quote = Some(byte),
            (None, b'>') => return Some(start + offset),
            _ => {}
        }
    }
    None
}

fn attribute_value<'a>(attributes: &'a str, wanted: &str) -> Option<&'a str> {
    let bytes = attributes.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' {
            i += 1;
        }
        let name = &attributes[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quoted = bytes.get(i).copied().filter(|b| matches!(b, b'\'' | b'"'));
        if quoted.is_some() {
            i += 1;
        }
        let value_start = i;
        while i < bytes.len()
            && match quoted {
                Some(q) => bytes[i] != q,
                None => !bytes[i].is_ascii_whitespace(),
            }
        {
            i += 1;
        }
        let value = &attributes[value_start..i];
        if quoted.is_some() && i < bytes.len() {
            i += 1;
        }
        if name.eq_ignore_ascii_case(wanted) {
            return Some(value);
        }
    }
    None
}

/// Used only for filesystem names, never for authentication or integrity.
pub(crate) fn stable_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical() -> Url {
        Url::parse("https://www.tiktok.com/@test/video/123").unwrap()
    }
    fn item() -> Value {
        serde_json::json!({"id":"123","desc":"Hello \"world\" 🌍", "author":{"uniqueId":"test"},"video":{"duration":7,"playAddr":"https://v16.tiktokcdn.com/video.mp4?token=abc&x=2"}})
    }

    #[test]
    fn rejects_unsafe_urls_and_host_lookalikes() {
        for url in [
            "http://example.com/a.mp4",
            "file:///C:/secret",
            "https://user:pass@example.com/a",
            "https://localhost/a",
            "https://127.0.0.1/a",
            "https://10.1.2.3/a",
            "https://[::1]/a",
            "https://[::ffff:127.0.0.1]/a",
            "https://example.com/#secret",
            "https://example.com/\nhello",
        ] {
            assert!(validate_media_url(url).is_err(), "{url}");
        }
        assert!(validate_tiktok_url("https://www.tiktok.com.evil.test/@u/video/1").is_err());
        assert!(validate_tiktok_url("https://tiktok.com@evil.test/").is_err());
        assert!(validate_tiktok_url("https://vm.tiktok.com/short/").is_ok());
    }

    #[test]
    fn parses_universal_with_real_json_escaping() {
        let json = serde_json::json!({"__DEFAULT_SCOPE__":{"webapp.video-detail":{"statusCode":0,"itemInfo":{"itemStruct":item()}}}});
        let html = format!(
            "<script data-x='>' ID = '__UNIVERSAL_DATA_FOR_REHYDRATION__' type=application/json>{json}</script>"
        );
        let parsed = parse_public_page(&html, &canonical()).unwrap();
        assert_eq!(parsed.id, "123");
        assert_eq!(parsed.author, "test");
        assert_eq!(parsed.duration, Some(7.0));
        assert_eq!(parsed.caption, item()["desc"].as_str().unwrap());
    }

    #[test]
    fn parses_sigi_and_rejects_mismatched_video() {
        let json = serde_json::json!({"ItemModule":{"123":item()}});
        let html = format!("<script id=SIGI_STATE>{json}</script>");
        assert!(parse_public_page(&html, &canonical()).is_ok());
        assert!(
            parse_public_page(
                &html,
                &Url::parse("https://www.tiktok.com/@test/video/999").unwrap()
            )
            .is_err()
        );
    }

    #[test]
    fn blocked_pages_and_non_video_posts_are_explicit_errors() {
        assert!(matches!(
            parse_public_page("<html>Login required</html>", &canonical()),
            Err(ImportError::Unavailable(_))
        ));
        let json =
            serde_json::json!({"__DEFAULT_SCOPE__":{"webapp.video-detail":{"statusCode":10216}}});
        let html = format!("<script id='__UNIVERSAL_DATA_FOR_REHYDRATION__'>{json}</script>");
        assert!(matches!(
            parse_public_page(&html, &canonical()),
            Err(ImportError::Unavailable(_))
        ));
        let mut data = item();
        data["video"]["playAddr"] = Value::String("https://evil.test/payload".into());
        assert!(video_from_item(&data, &canonical(), Some("123")).is_err());
    }

    #[test]
    fn remote_playlist_cannot_read_local_files() {
        let data = br#"{"version":1,"videos":[{"id":"x","author":"a","caption":"b","source":{"type":"local","value":"secret.mp4"}}]}"#;
        assert!(matches!(
            parse_playlist(data, None),
            Err(ImportError::InvalidInput(_))
        ));
    }

    #[test]
    fn validates_duplicate_ids_and_schema_version() {
        let video = Video {
            id: "one".into(),
            author: "a".into(),
            caption: "b".into(),
            source: MediaSource::Https("https://example.com/a.mp4".into()),
            original_url: None,
            duration: Some(0.0),
        };
        let mut playlist = Playlist {
            version: 1,
            videos: vec![video.clone()],
        };
        assert_eq!(
            parse_playlist(&serde_json::to_vec(&playlist).unwrap(), None).unwrap(),
            vec![video.clone()]
        );
        playlist.videos.push(video);
        assert!(parse_playlist(&serde_json::to_vec(&playlist).unwrap(), None).is_err());
        playlist.version = 2;
        assert!(parse_playlist(&serde_json::to_vec(&playlist).unwrap(), None).is_err());
    }

    #[test]
    fn script_scanner_ignores_fake_id_in_attribute_value() {
        let html = "<script data-value=\"id='SIGI_STATE'\">wrong</script><script id = 'SIGI_STATE'>{}</script>";
        assert_eq!(script_payload(html, "SIGI_STATE"), Some("{}"));
    }

    #[test]
    fn script_scanner_requires_a_real_closing_tag_boundary() {
        let html = r#"<script id="SIGI_STATE">{"caption":"</scriptable>"}</script>"#;
        assert_eq!(
            script_payload(html, "SIGI_STATE"),
            Some(r#"{"caption":"</scriptable>"}"#)
        );
    }

    #[test]
    fn public_metadata_is_bounded_before_layout() {
        let mut data = item();
        data["desc"] = Value::String("a".repeat(32 * 1024 + 1));
        assert!(video_from_item(&data, &canonical(), Some("123")).is_err());
        data["desc"] = Value::String("a\0b".into());
        assert!(video_from_item(&data, &canonical(), Some("123")).is_err());
    }
}
