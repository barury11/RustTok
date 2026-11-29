//! Published caption descriptors; this module constructs no service endpoint.
//!
//! The two field layouts are present in yt-dlp's primary TikTok extractor:
//! <https://github.com/yt-dlp/yt-dlp/blob/master/yt_dlp/extractor/tiktok.py>
//! (`_get_subtitles`). Web: video.subtitleInfos; feed: video.cla_info.caption_infos.
//! The fixture values in this module are synthetic. They establish parsing and
//! identity rules, not the present availability of any TikTok subtitle URL.

use super::{ImportError, is_tiktok_media_host, validate_media_url};
use crate::captions::CaptionFormat;
use serde_json::Value;
use std::fmt;
use url::Url;

pub const MAX_CAPTION_TRACKS: usize = 32;
const MAX_LANGUAGE_BYTES: usize = 64;

#[derive(Clone, PartialEq, Eq)]
pub struct CaptionTrack {
    pub post_id: String,
    /// Published language identifier, or `und` when the server omits it.
    pub language: String,
    pub format: CaptionFormat,
    /// Exact published HTTPS URL. Signed parameters must not be reconstructed
    /// or removed. The transport must revalidate every redirect as well.
    pub url: String,
}

impl fmt::Debug for CaptionTrack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptionTrack")
            .field("post_id", &self.post_id)
            .field("language", &self.language)
            .field("format", &self.format)
            .field("url", &"<published HTTPS caption URL>")
            .finish()
    }
}

pub fn validate_caption_url(value: &str) -> Result<Url, ImportError> {
    let url = validate_media_url(value)?;
    if url.port_or_known_default() != Some(443) || !url.host_str().is_some_and(is_tiktok_media_host)
    {
        return Err(ImportError::InvalidInput(
            "Adres napisów musi używać HTTPS na obsługiwanej domenie mediów TikToka.".into(),
        ));
    }
    Ok(url)
}

/// Read only descriptors attached to this exact post. Invalid or unsupported
/// optional tracks do not make an otherwise playable post fail. Creator JSON
/// is a different format and is intentionally not advertised as WebVTT/SRT.
pub fn published_tracks(item: &Value, expected_post_id: &str) -> Vec<CaptionTrack> {
    if expected_post_id.is_empty()
        || expected_post_id.len() > 256
        || !expected_post_id.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Vec::new();
    }
    let mut saw_id = false;
    for key in ["id", "aweme_id"] {
        if let Some(value) = item.get(key) {
            if value.as_str() != Some(expected_post_id) {
                return Vec::new();
            }
            saw_id = true;
        }
    }
    if !saw_id {
        return Vec::new();
    }
    let mut result = Vec::new();
    for (path, url_key, language_key) in [
        ("/video/subtitleInfos", "Url", "LanguageCodeName"),
        ("/video/cla_info/caption_infos", "url", "lang"),
    ] {
        let Some(entries) = item.pointer(path).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries.iter().take(MAX_CAPTION_TRACKS) {
            if result.len() == MAX_CAPTION_TRACKS {
                return result;
            }
            let Some(track) = track(entry, expected_post_id, url_key, language_key) else {
                continue;
            };
            if !result.contains(&track) {
                result.push(track);
            }
        }
    }
    result
}

fn track(entry: &Value, post_id: &str, url_key: &str, language_key: &str) -> Option<CaptionTrack> {
    let format = match entry.get("Format").and_then(Value::as_str)? {
        "webvtt" => CaptionFormat::WebVtt,
        "srt" => CaptionFormat::Srt,
        _ => return None,
    };
    let url = entry.get(url_key).and_then(Value::as_str)?;
    validate_caption_url(url).ok()?;
    let language = match entry.get(language_key) {
        None | Some(Value::Null) => "und",
        Some(Value::String(value)) if value.is_empty() => "und",
        Some(Value::String(value))
            if value.len() <= MAX_LANGUAGE_BYTES
                && value
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')) =>
        {
            value
        }
        _ => return None,
    };
    Some(CaptionTrack {
        post_id: post_id.into(),
        language: language.into(),
        format,
        url: url.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const POST_ID: &str = "7047596209028074758";
    const SYNTHETIC_URL: &str =
        "https://v16-webapp.tiktokcdn.com/caption/test.vtt?signature=SYNTHETIC%2Fvalue&expires=1";

    fn web_entry() -> Value {
        json!({"Url":SYNTHETIC_URL,"LanguageCodeName":"en-US","Format":"webvtt"})
    }

    #[test]
    fn published_web_descriptor_preserves_url_and_binds_exact_post() {
        let item = json!({"id":POST_ID,"video":{"subtitleInfos":[web_entry()]}});
        let tracks = published_tracks(&item, POST_ID);
        assert_eq!(tracks.len(), 1);
        assert_eq!(tracks[0].post_id, POST_ID);
        assert_eq!(tracks[0].language, "en-US");
        assert_eq!(tracks[0].format, CaptionFormat::WebVtt);
        assert_eq!(tracks[0].url, SYNTHETIC_URL);
        assert!(!format!("{:?}", tracks[0]).contains("signature="));
        assert!(published_tracks(&item, "123").is_empty());
    }

    #[test]
    fn feed_layout_and_srt_are_supported_without_inventing_language() {
        let item = json!({"aweme_id":POST_ID,"video":{"cla_info":{"caption_infos":[
            {"url":"https://v16.tiktokcdn-us.com/test.srt","lang":"pl","Format":"srt"},
            {"url":SYNTHETIC_URL,"Format":"webvtt"}
        ]}}});
        let tracks = published_tracks(&item, POST_ID);
        assert_eq!(tracks.len(), 2);
        assert_eq!(tracks[0].format, CaptionFormat::Srt);
        assert_eq!(tracks[0].language, "pl");
        assert_eq!(tracks[1].language, "und");
    }

    #[test]
    fn unsupported_json_unknown_aliases_and_missing_format_are_not_offered() {
        let item = json!({"id":POST_ID,"video":{
            "subtitleInfos":[
                {"Url":SYNTHETIC_URL,"Format":"creator_caption"},
                {"Url":SYNTHETIC_URL},
                {"url":SYNTHETIC_URL,"Format":"webvtt"}
            ],
            "captionInfos":[web_entry()]
        },"desc":"This description is not a timed caption."});
        assert!(published_tracks(&item, POST_ID).is_empty());
    }

    #[test]
    fn descriptor_requires_matching_unambiguous_item_identity() {
        for item in [
            json!({"video":{"subtitleInfos":[web_entry()]}}),
            json!({"id":POST_ID,"aweme_id":"456","video":{"subtitleInfos":[web_entry()]}}),
            json!({"id":123,"video":{"subtitleInfos":[web_entry()]}}),
        ] {
            assert!(published_tracks(&item, POST_ID).is_empty());
        }
    }

    #[test]
    fn caption_policy_rejects_untrusted_targets_without_widening_media_hosts() {
        for url in [
            "http://v16.tiktokcdn.com/test.vtt",
            "https://tiktokcdn.com.evil.example/test.vtt",
            "https://eviltiktokcdn.com/test.vtt",
            "https://example.com/test.vtt",
            "https://v16.tiktokcdn.com:444/test.vtt",
            "https://user@v16.tiktokcdn.com/test.vtt",
            "https://127.0.0.1/test.vtt",
            "https://v16.tiktokcdn.com/test.vtt#fragment",
        ] {
            assert!(validate_caption_url(url).is_err(), "{url}");
        }
        assert!(validate_caption_url(SYNTHETIC_URL).is_ok());
    }

    #[test]
    fn bad_optional_track_does_not_hide_valid_sibling() {
        let item = json!({"id":POST_ID,"video":{"subtitleInfos":[
            {"Url":"https://example.invalid/no.vtt","Format":"webvtt"},
            {"Url":SYNTHETIC_URL,"LanguageCodeName":"en\nInjected","Format":"webvtt"},
            web_entry(), web_entry()
        ]}});
        assert_eq!(published_tracks(&item, POST_ID).len(), 1);
    }

    #[test]
    fn track_arrays_have_a_fixed_scan_and_result_budget() {
        let entries: Vec<_> = (0..100)
            .map(|index| {
                json!({
                    "Url":format!("https://v16.tiktokcdn.com/{index}.vtt"),
                    "LanguageCodeName":"en", "Format":"webvtt"
                })
            })
            .collect();
        let item = json!({"id":POST_ID,"video":{"subtitleInfos":entries}});
        assert_eq!(published_tracks(&item, POST_ID).len(), MAX_CAPTION_TRACKS);
    }
}
