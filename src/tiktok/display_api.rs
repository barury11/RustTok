//! Official Display API metadata adapter, deliberately separate from playable
//! `Video` sources. This API does not supply a personalized or direct-media feed.

use super::{ImportError, validate_media_url, validate_tiktok_url};
use serde::Deserialize;

#[derive(Clone, Debug, Deserialize)]
pub struct DisplayVideo {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub video_description: String,
    pub duration: u32,
    pub share_url: Option<String>,
    pub cover_image_url: Option<String>,
    pub embed_link: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct DisplayPage {
    pub videos: Vec<DisplayVideo>,
    pub cursor: i64,
    pub has_more: bool,
}

#[derive(Deserialize)]
struct Envelope {
    data: Option<DisplayPage>,
    error: ApiError,
}

#[derive(Deserialize)]
struct ApiError {
    code: String,
}

/// The host/endpoint are fixed; tokens are never stored in this adapter or in
/// returned metadata. OAuth registration and consent belong to the caller.
#[cfg(windows)]
pub fn list_videos(
    access_token: &str,
    cursor: Option<i64>,
    max_count: u8,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<DisplayPage, ImportError> {
    validate_access_token(access_token)?;
    if !(1..=20).contains(&max_count) || cursor.is_some_and(|cursor| cursor < 0) {
        return Err(ImportError::InvalidInput(
            "Display API count must be 1–20 and cursor must be nonnegative.".into(),
        ));
    }
    let mut body = serde_json::json!({ "max_count": max_count });
    if let Some(cursor) = cursor {
        body["cursor"] = cursor.into();
    }
    let client = crate::network::HttpClient::new()?;
    let bytes = client.post_display_list(access_token, &serde_json::to_vec(&body)?, cancel)?;
    parse_list_response(&bytes)
}

pub fn validate_access_token(token: &str) -> Result<(), ImportError> {
    if token.is_empty() || token.len() > 4096 || !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(ImportError::InvalidInput(
            "The access token must be nonempty ASCII without whitespace or control characters."
                .into(),
        ));
    }
    Ok(())
}

pub fn parse_list_response(bytes: &[u8]) -> Result<DisplayPage, ImportError> {
    if bytes.len() > 2 * 1024 * 1024 {
        return Err(ImportError::TooLarge);
    }
    let response: Envelope = serde_json::from_slice(bytes)?;
    if response.error.code != "ok" {
        // Do not echo arbitrary server messages or an accidentally reflected
        // token. Only a bounded machine-readable error code is surfaced.
        let code = response.error.code;
        if code.len() <= 64
            && code
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        {
            return Err(ImportError::Unavailable(format!(
                "TikTok Display API rejected the request ({code})."
            )));
        }
        return Err(ImportError::Unavailable(
            "TikTok Display API rejected the request.".into(),
        ));
    }
    let page = response.data.ok_or_else(|| {
        ImportError::Unavailable("The Display API response contains no metadata.".into())
    })?;
    if page.cursor < 0 || page.videos.len() > 20 {
        return Err(ImportError::Unavailable(
            "The Display API response has invalid pagination metadata.".into(),
        ));
    }
    for video in &page.videos {
        if video.id.is_empty()
            || video.id.len() > 256
            || !video.id.bytes().all(|byte| byte.is_ascii_digit())
            || video.title.len() > 32 * 1024
            || video.video_description.len() > 32 * 1024
            || video.title.contains('\0')
            || video.video_description.contains('\0')
        {
            return Err(ImportError::Unavailable(
                "The Display API returned invalid video metadata.".into(),
            ));
        }
        for url in [&video.share_url, &video.embed_link].into_iter().flatten() {
            validate_tiktok_url(url)?;
        }
        if let Some(url) = &video.cover_image_url {
            validate_media_url(url)?;
        }
    }
    Ok(page)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn official_metadata_is_not_a_playable_source() {
        let response = br#"{"data":{"videos":[{"id":"123","title":"Example","video_description":"Example caption","duration":10,"share_url":"https://www.tiktok.com/@creator/video/123","cover_image_url":"https://p16.tiktokcdn.com/cover.jpg","embed_link":"https://www.tiktok.com/player/v1/123"}],"cursor":1646883959000,"has_more":true},"error":{"code":"ok","message":"","log_id":"example"}}"#;
        let page = parse_list_response(response).unwrap();
        assert_eq!(page.videos[0].id, "123");
        assert_eq!(page.cursor, 1_646_883_959_000);
        assert!(page.has_more);
    }

    #[test]
    fn tokens_cannot_inject_http_headers() {
        for value in [
            "",
            "abc\r\nHost: attacker.example",
            "token with spaces",
            "tökén",
        ] {
            assert!(validate_access_token(value).is_err());
        }
        assert!(validate_access_token("act.synthetic_example").is_ok());
    }

    #[test]
    fn api_errors_never_echo_the_server_message() {
        let response = br#"{"error":{"code":"access_token_invalid","message":"secret_token_should_not_be_logged"}}"#;
        let message = parse_list_response(response).unwrap_err().to_string();
        assert!(message.contains("access_token_invalid"));
        assert!(!message.contains("secret_token"));
    }
}
