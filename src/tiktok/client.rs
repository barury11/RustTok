//! Native, read-only TikTok requests and bounded parsers.
//!
//! This module performs no I/O and executes no page scripts. HTML is used only
//! as a container for the relevant inert JSON state. Missing data, a denial,
//! and a successful empty result are deliberately different outcomes.

use super::photo::{PhotoPost, parse_image_post};
use super::quality::MediaVariant;
use super::{
    ImportError, MAX_DOCUMENT_BYTES, MediaSource, Video, is_tiktok_media_host, script_payload,
    validate_media_url, validate_tiktok_url, video_id_from_url,
};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

const MAX_ITEMS: usize = 500;
const MAX_MEDIA_CANDIDATES: usize = 64;
const MAX_TEXT_BYTES: usize = 32 * 1024;
const MAX_HANDLE_BYTES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrowseRequest {
    Discover,
    Search(String),
    Profile(String),
    Comments {
        video_id: String,
    },
    MoreComments {
        video_id: String,
        cursor: String,
    },
    /// A public thread; subsequent pages use only a cursor returned for this
    /// same video and parent comment. The transport never polls automatically.
    Replies {
        video_id: String,
        parent_id: String,
        cursor: String,
    },
    Video(String),
}

impl BrowseRequest {
    /// Build an ordinary HTTPS request. No signatures, credentials or device
    /// identities are manufactured here; the transport owns its own session.
    pub fn url(&self) -> Result<Url, ImportError> {
        let mut url = Url::parse("https://www.tiktok.com/").expect("constant HTTPS URL");
        match self {
            Self::Discover => url.set_path("/foryou"),
            Self::Search(query) => {
                let query = query.trim();
                if query.is_empty() || query.len() > 1024 || query.chars().any(char::is_control) {
                    return Err(invalid(
                        "Wpisz zapytanie bez znaków sterujących (maks. 1024 bajty).",
                    ));
                }
                url.set_path("/api/search/item/full/");
                url.query_pairs_mut()
                    .append_pair("aid", "1988")
                    .append_pair("keyword", query)
                    .append_pair("count", "20")
                    .append_pair("cursor", "0");
            }
            Self::Profile(handle) => {
                let handle = normalized_handle(handle)?;
                url.set_path(&format!("/embed/@{handle}"));
            }
            Self::Comments { video_id } | Self::MoreComments { video_id, .. } => {
                validate_id(video_id)?;
                let cursor = match self {
                    Self::MoreComments { cursor, .. } => {
                        if cursor.len() > 20 || decimal_u64(cursor).is_none() {
                            return Err(invalid("Nieprawidłowy kursor komentarzy."));
                        }
                        cursor.as_str()
                    }
                    _ => "0",
                };
                url.set_path("/api/comment/list/");
                url.query_pairs_mut()
                    .append_pair("aid", "1988")
                    .append_pair("aweme_id", video_id)
                    .append_pair("count", "20")
                    .append_pair("cursor", cursor);
            }
            Self::Replies {
                video_id,
                parent_id,
                cursor,
            } => {
                validate_id(video_id)?;
                validate_id(parent_id)?;
                if video_id == "0" || parent_id == "0" || video_id == parent_id {
                    return Err(invalid(
                        "Wątek wymaga identyfikatora posta i jego komentarza.",
                    ));
                }
                if decimal_u64(cursor).is_none() {
                    return Err(invalid("Nieprawidłowy kursor odpowiedzi."));
                }
                // Public web reply route, also present in the published
                // TikTok-Api client. item_id is the VIDEO identity, not the
                // author's user_id. Only ordinary, unsigned query data.
                url.set_path("/api/comment/list/reply/");
                url.query_pairs_mut()
                    .append_pair("aid", "1988")
                    .append_pair("item_id", video_id)
                    .append_pair("comment_id", parent_id)
                    .append_pair("count", "20")
                    .append_pair("cursor", cursor);
            }
            Self::Video(input) => {
                let url = validate_tiktok_url(input.trim())?;
                let short = matches!(url.host_str(), Some("vm.tiktok.com" | "vt.tiktok.com"));
                if let Some(id) = video_id_from_url(&url) {
                    validate_id(&id)?;
                } else if !short || url.path().trim_matches('/').is_empty() {
                    return Err(invalid(
                        "Wklej odnośnik do filmu TikTok lub jego krótki link.",
                    ));
                }
                return Ok(url);
            }
        }
        Ok(url)
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BrowseResult {
    pub videos: Vec<Video>,
    pub metadata: BTreeMap<String, PostMetadata>,
    pub profile: Option<Profile>,
    pub comments: Vec<Comment>,
    /// Present only for a parsed reply page whose rows were all checked
    /// against this actual parent ID and the request's video ID.
    pub reply_parent_id: Option<String>,
    pub notice: String,
    pub cursor: Option<String>,
    pub has_more: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PostMetadata {
    pub author_handle: String,
    pub author_url: String,
    pub likes: Option<u64>,
    pub views: Option<u64>,
    pub comments: Option<u64>,
    pub saves: Option<u64>,
    /// Unmodified addresses supplied by TikTok, with H.264 choices first.
    pub media_candidates: Vec<String>,
    /// Actual H.264 encodings; each owns its own published CDN mirrors.
    pub media_variants: Vec<MediaVariant>,
    /// Bounded text tracks explicitly published for this exact post.
    pub caption_tracks: Vec<super::captions::CaptionTrack>,
    pub photo: Option<PhotoPost>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub handle: String,
    pub nickname: String,
    pub bio: String,
    pub followers: Option<u64>,
    pub following: Option<u64>,
    pub likes: Option<u64>,
    pub verified: bool,
    pub is_private: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Comment {
    pub id: String,
    pub author: String,
    pub author_handle: Option<String>,
    pub text: String,
    pub likes: Option<u64>,
    pub reply_count: Option<u64>,
    /// The thread's top-level comment; None for a top-level comment itself.
    pub parent_id: Option<String>,
    /// Optional reply-to-reply target. "0" is the server's absent sentinel.
    pub reply_to_id: Option<String>,
    /// A real preview included in comment/list. This is not the complete
    /// thread and has no invented pagination cursor. Limited to one level.
    pub embedded_replies: Vec<Comment>,
}

pub fn parse_response(
    source: &[u8],
    canonical: &Url,
    request: &BrowseRequest,
) -> Result<BrowseResult, ImportError> {
    let requested_url = request.url()?;
    validate_tiktok_url(canonical.as_str())?;
    if matches!(request, BrowseRequest::Replies { .. }) {
        validate_reply_response_url(canonical, &requested_url)?;
    }
    if source.len() > MAX_DOCUMENT_BYTES {
        return Err(ImportError::TooLarge);
    }
    let text = std::str::from_utf8(source)
        .map_err(|_| unavailable("TikTok zwrócił nieobsługiwane kodowanie odpowiedzi."))?;
    let text = text.trim_start_matches('\u{feff}').trim();
    if text.is_empty() {
        return Err(unavailable(
            "TikTok zwrócił pustą odpowiedź. Ta funkcja nie jest dostępna w bieżącej sesji.",
        ));
    }
    if text.starts_with('{') || text.starts_with('[') {
        let data: Value = serde_json::from_str(text)?;
        if data.get("__DEFAULT_SCOPE__").is_some() {
            return parse_universal(&data, canonical, request)?.ok_or_else(missing_data);
        }
        if data.get("source").is_some() && matches!(request, BrowseRequest::Profile(_)) {
            return parse_profile_embed(&data, request);
        }
        return parse_api(&data, canonical, request);
    }
    if matches!(request, BrowseRequest::Profile(_))
        && let Some(json) = script_payload(text, "__FRONTITY_CONNECT_STATE__")
    {
        let data: Value = serde_json::from_str(json)?;
        return parse_profile_embed(&data, request);
    }
    let mut ordinary_post_shell = false;
    if let Some(json) = script_payload(text, "__UNIVERSAL_DATA_FOR_REHYDRATION__") {
        let data: Value = serde_json::from_str(json)?;
        if let Some(result) = parse_universal(&data, canonical, request)? {
            return Ok(result);
        }
        if matches!(request, BrowseRequest::Video(_))
            && let Some(context) = data
                .pointer("/__DEFAULT_SCOPE__/webapp.app-context")
                .filter(|context| context.is_object())
        {
            // A normal HTML shell without video-detail has an observed public
            // /video alternative for /photo links. A denial is not that state.
            require_success_if_present(context)?;
            ordinary_post_shell = true;
        }
    }
    // Legacy video pages are supported only by their explicitly requested ID.
    // ItemModule may also contain recommendations and is never a profile/feed.
    if matches!(request, BrowseRequest::Video(_)) {
        for name in ["SIGI_STATE", "sigi-persisted-data"] {
            if let Some(json) = script_payload(text, name) {
                let data: Value = serde_json::from_str(json)?;
                require_success_if_present(&data)?;
                let expected = expected_video_id(canonical, request)?;
                let items = data
                    .get("ItemModule")
                    .and_then(Value::as_object)
                    .ok_or_else(missing_data)?;
                let item = expected.as_ref().and_then(|id| items.get(id));
                if let Some(item) = item {
                    return single_video(item, canonical, expected.as_deref());
                }
                if !ordinary_post_shell {
                    return Err(missing_data());
                }
            }
        }
    }
    if ordinary_post_shell {
        return Err(ImportError::MissingPostData);
    }
    Err(missing_data())
}

fn validate_reply_response_url(canonical: &Url, requested: &Url) -> Result<(), ImportError> {
    if canonical.origin() != requested.origin() || canonical.path() != requested.path() {
        return Err(unavailable(
            "Przekierowanie zmieniło źródło odpowiedzi wątku.",
        ));
    }
    for (key, expected) in requested.query_pairs() {
        let mut actual = canonical.query_pairs().filter(|(name, _)| *name == key);
        if actual.next().is_none_or(|(_, value)| value != expected) || actual.next().is_some() {
            return Err(unavailable(
                "Przekierowanie zmieniło identyfikator lub stronę wątku.",
            ));
        }
    }
    Ok(())
}

fn parse_universal(
    data: &Value,
    canonical: &Url,
    request: &BrowseRequest,
) -> Result<Option<BrowseResult>, ImportError> {
    require_success_if_present(data)?;
    let scopes = data
        .get("__DEFAULT_SCOPE__")
        .and_then(Value::as_object)
        .ok_or_else(missing_data)?;
    let (name, kind) = match request {
        BrowseRequest::Discover => ("webapp.foryou.video", 0),
        BrowseRequest::Profile(_) => ("webapp.user-detail", 1),
        BrowseRequest::Video(_) => ("webapp.video-detail", 2),
        // No search/comment SSR result scope was present in observed pages.
        _ => return Ok(None),
    };
    let Some(section) = scopes.get(name) else {
        return Ok(None);
    };
    require_success(section)?;
    let result = match kind {
        0 => {
            let mut result =
                parse_items(section.get("itemList").ok_or_else(missing_data)?, canonical)?;
            result.notice = "Publiczny zestaw filmów TikToka; bez personalizacji konta. Kolejna partia nie jest udostępniona w tej odpowiedzi.".into();
            result
        }
        1 => parse_profile(section, canonical, request)?,
        _ => single_video(
            section
                .pointer("/itemInfo/itemStruct")
                .ok_or_else(missing_data)?,
            canonical,
            expected_video_id(canonical, request)?.as_deref(),
        )?,
    };
    Ok(Some(result))
}

fn parse_api(
    data: &Value,
    canonical: &Url,
    request: &BrowseRequest,
) -> Result<BrowseResult, ImportError> {
    require_success(data)?;
    match request {
        BrowseRequest::Comments { video_id } | BrowseRequest::MoreComments { video_id, .. } => {
            let result = parse_comments(data, video_id, None)?;
            let previous = match request {
                BrowseRequest::MoreComments { cursor, .. } => {
                    decimal_u64(cursor).ok_or_else(missing_data)?
                }
                _ => 0,
            };
            if result.has_more == Some(true)
                && result
                    .cursor
                    .as_deref()
                    .and_then(decimal_u64)
                    .is_none_or(|cursor| cursor <= previous)
            {
                return Err(unavailable(
                    "TikTok nie udostępnił kolejnej strony komentarzy.",
                ));
            }
            Ok(result)
        }
        BrowseRequest::Replies {
            video_id,
            parent_id,
            cursor,
        } => {
            let result = parse_comments(data, video_id, Some(parent_id))?;
            let previous = decimal_u64(cursor).ok_or_else(missing_data)?;
            if result.has_more == Some(true)
                && (result.comments.is_empty()
                    || result
                        .cursor
                        .as_deref()
                        .and_then(decimal_u64)
                        .is_none_or(|next| next <= previous))
            {
                return Err(unavailable(
                    "TikTok nie udostępnił kolejnej strony tego wątku.",
                ));
            }
            Ok(result)
        }
        BrowseRequest::Video(_) => single_video(
            data.pointer("/itemInfo/itemStruct")
                .ok_or_else(missing_data)?,
            canonical,
            expected_video_id(canonical, request)?.as_deref(),
        ),
        BrowseRequest::Profile(_) => parse_profile(data, canonical, request),
        BrowseRequest::Discover | BrowseRequest::Search(_) => {
            let mut result =
                parse_items(data.get("itemList").ok_or_else(missing_data)?, canonical)?;
            parse_pagination(data, &mut result)?;
            result.notice = "Wyniki publicznej odpowiedzi TikToka.".into();
            Ok(result)
        }
    }
}

fn parse_items(items: &Value, canonical: &Url) -> Result<BrowseResult, ImportError> {
    let items = items.as_array().ok_or_else(missing_data)?;
    if items.len() > MAX_ITEMS {
        return Err(ImportError::TooLarge);
    }
    let mut result = BrowseResult::default();
    for item in items {
        let (video, metadata) = video_and_metadata(item, canonical, None)?;
        if result.metadata.insert(video.id.clone(), metadata).is_some() {
            return Err(unavailable(
                "TikTok zwrócił powtórzony identyfikator filmu.",
            ));
        }
        result.videos.push(video);
    }
    Ok(result)
}

fn single_video(
    item: &Value,
    canonical: &Url,
    expected: Option<&str>,
) -> Result<BrowseResult, ImportError> {
    let (video, metadata) = video_and_metadata(item, canonical, expected)?;
    let mut result = BrowseResult::default();
    result.metadata.insert(video.id.clone(), metadata);
    result.videos.push(video);
    Ok(result)
}

pub(super) fn video_and_metadata(
    item: &Value,
    canonical: &Url,
    expected: Option<&str>,
) -> Result<(Video, PostMetadata), ImportError> {
    let id = required_text(item, "id", 256)?;
    validate_id(id)?;
    if expected.is_some_and(|expected| expected != id) {
        return Err(unavailable(
            "TikTok zwrócił inny film niż w podanym odnośniku.",
        ));
    }
    let photo = parse_image_post(item)?;
    let author = item
        .pointer("/author/uniqueId")
        .and_then(Value::as_str)
        .or_else(|| item.get("author").and_then(Value::as_str))
        .ok_or_else(missing_data)?;
    let handle = normalized_handle(author)?;
    let caption = optional_text(item, "desc", MAX_TEXT_BYTES)?.unwrap_or("");
    let author_url = format!("https://www.tiktok.com/@{handle}");
    let original = if photo.is_some() {
        format!("{author_url}/photo/{id}")
    } else if video_id_from_url(canonical).as_deref() == Some(id) {
        let mut original = canonical.clone();
        original.set_query(None);
        original.to_string()
    } else {
        format!("{author_url}/video/{id}")
    };
    let (source, candidates, variants, duration) = if photo.is_some() {
        (
            MediaSource::Photos(original.clone()),
            Vec::new(),
            Vec::new(),
            None,
        )
    } else {
        let stream = item
            .get("video")
            .filter(|v| v.is_object())
            .ok_or_else(|| unavailable("Ten wpis nie zawiera obsługiwanego filmu wideo."))?;
        let (candidates, variants) = media_sources(stream, id)?;
        let duration = match stream.get("duration") {
            None | Some(Value::Null) => None,
            Some(value) => Some(
                value
                    .as_f64()
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .ok_or_else(|| unavailable("Nieprawidłowy czas filmu w odpowiedzi TikToka."))?,
            ),
        };
        (
            MediaSource::Https(candidates[0].clone()),
            candidates,
            variants,
            duration,
        )
    };
    let video = Video {
        id: id.into(),
        author: handle.into(),
        caption: caption.into(),
        source,
        original_url: Some(original),
        duration,
    };
    let metadata = PostMetadata {
        author_handle: handle.into(),
        author_url,
        likes: stat(item, "diggCount")?,
        views: stat(item, "playCount")?,
        comments: stat(item, "commentCount")?,
        saves: stat(item, "collectCount")?,
        media_candidates: candidates,
        media_variants: variants,
        caption_tracks: if photo.is_none() {
            super::captions::published_tracks(item, id)
        } else {
            Vec::new()
        },
        photo,
    };
    Ok((video, metadata))
}

fn media_sources(
    video: &Value,
    post_id: &str,
) -> Result<(Vec<String>, Vec<MediaVariant>), ImportError> {
    let mut output = Vec::new();
    let mut seen = BTreeSet::new();
    let mut encodings: Vec<MediaVariant> = Vec::new();
    let mut variant_url_count = 0;
    let mut ambiguous = BTreeSet::new();
    let mut quality_budget_exceeded = false;
    if let Some(value) = video.get("bitrateInfo").filter(|v| !v.is_null()) {
        let variants = value.as_array().ok_or_else(missing_data)?;
        if variants.len() > MAX_MEDIA_CANDIDATES {
            return Err(ImportError::TooLarge);
        }
        let mut h264: Vec<_> = variants
            .iter()
            .filter(|variant| {
                variant
                    .get("CodecType")
                    .and_then(Value::as_str)
                    .is_some_and(|codec| codec.eq_ignore_ascii_case("h264"))
            })
            .collect();
        // Start with the least expensive published H.264 variant. Unknown
        // bitrates keep their original relative order after known variants.
        h264.sort_by_key(|variant| {
            variant
                .get("Bitrate")
                .and_then(Value::as_u64)
                .filter(|bitrate| *bitrate != 0)
                .unwrap_or(u64::MAX)
        });
        for variant in h264 {
            if let Some(address) = variant.get("PlayAddr") {
                let mut mirrors = Vec::new();
                let mut mirror_set = BTreeSet::new();
                collect_addresses(address, &mut mirrors, &mut mirror_set)?;
                if mirrors.is_empty() {
                    continue;
                }
                // Auto already supported these exact validated addresses.
                // Optional quality descriptors must not break that playback.
                for mirror in &mirrors {
                    push_address(mirror, &mut output, &mut seen)?;
                }
                if quality_budget_exceeded {
                    continue;
                }
                let Ok(encoding) = MediaVariant::from_published(post_id, variant, mirrors) else {
                    continue;
                };
                if ambiguous.contains(&encoding.key) {
                    continue;
                }
                if let Some(index) = encodings.iter().position(|item| item.key == encoding.key) {
                    if encodings[index] != encoding {
                        // These cannot safely be advertised as different
                        // qualities, nor assumed to be the same encoding.
                        // Omit the ambiguous key; an old explicit choice then
                        // fails rather than changing its meaning on refresh.
                        let removed = encodings.remove(index);
                        variant_url_count -= removed.urls.len();
                        ambiguous.insert(encoding.key);
                    }
                    continue;
                }
                variant_url_count += encoding.urls.len();
                if variant_url_count > MAX_MEDIA_CANDIDATES {
                    encodings.clear();
                    quality_budget_exceeded = true;
                    continue;
                }
                encodings.push(encoding);
            }
        }
    }
    // These are published fallback addresses, not rewritten or re-signed URLs.
    for key in ["playAddr", "downloadAddr"] {
        if let Some(address) = video.get(key) {
            collect_addresses(address, &mut output, &mut seen)?;
        }
    }
    if let Some(address) = video.pointer("/download/url") {
        collect_addresses(address, &mut output, &mut seen)?;
    }
    if output.is_empty() {
        return Err(unavailable(
            "TikTok nie udostępnił adresu odtwarzania tego filmu.",
        ));
    }
    Ok((output, encodings))
}

fn collect_addresses(
    value: &Value,
    output: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), ImportError> {
    match value {
        Value::Null => Ok(()),
        Value::String(address) => push_address(address, output, seen),
        Value::Object(object) => {
            if let Some(value) = object.get("UrlList") {
                let addresses = value.as_array().ok_or_else(missing_data)?;
                if addresses.len() > MAX_MEDIA_CANDIDATES {
                    return Err(ImportError::TooLarge);
                }
                for address in addresses {
                    push_address(address.as_str().ok_or_else(missing_data)?, output, seen)?;
                }
                Ok(())
            } else if let Some(value) = object.get("src") {
                push_address(value.as_str().ok_or_else(missing_data)?, output, seen)
            } else {
                Err(missing_data())
            }
        }
        Value::Array(addresses) => {
            if addresses.len() > MAX_MEDIA_CANDIDATES {
                return Err(ImportError::TooLarge);
            }
            for address in addresses {
                // Published array form is [{src: URL}], not arbitrary nesting.
                let address = address
                    .as_object()
                    .and_then(|o| o.get("src"))
                    .and_then(Value::as_str)
                    .ok_or_else(missing_data)?;
                push_address(address, output, seen)?;
            }
            Ok(())
        }
        _ => Err(missing_data()),
    }
}

fn push_address(
    address: &str,
    output: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), ImportError> {
    if address.is_empty() {
        return Ok(());
    }
    let url = validate_media_url(address)?;
    if !url.host_str().is_some_and(is_tiktok_media_host) || url.port_or_known_default() != Some(443)
    {
        return Err(unavailable(
            "Adres filmu nie należy do rozpoznanej sieci TikToka.",
        ));
    }
    // Keep the exact query and escaping. Modifying a signed CDN URL can invalidate it.
    if seen.insert(address.into()) {
        if output.len() == MAX_MEDIA_CANDIDATES {
            return Err(ImportError::TooLarge);
        }
        output.push(address.into());
    }
    Ok(())
}

fn parse_profile(
    data: &Value,
    canonical: &Url,
    request: &BrowseRequest,
) -> Result<BrowseResult, ImportError> {
    let info = data.get("userInfo").ok_or_else(missing_data)?;
    let user = info.get("user").ok_or_else(missing_data)?;
    let handle = normalized_handle(required_text(user, "uniqueId", MAX_HANDLE_BYTES)?)?;
    if let BrowseRequest::Profile(expected) = request
        && !handle.eq_ignore_ascii_case(normalized_handle(expected)?)
    {
        return Err(unavailable("TikTok zwrócił inny profil niż żądany."));
    }
    let profile = Profile {
        handle: handle.into(),
        nickname: optional_text(user, "nickname", 1024)?
            .unwrap_or(handle)
            .into(),
        bio: optional_text(user, "signature", MAX_TEXT_BYTES)?
            .unwrap_or("")
            .into(),
        followers: stat(info, "followerCount")?,
        following: stat(info, "followingCount")?,
        likes: stat(info, "heartCount")?,
        verified: required_bool(user, "verified")?,
        is_private: required_bool(user, "privateAccount")?,
    };
    let mut result = match info.get("itemList") {
        None | Some(Value::Null) => BrowseResult::default(),
        Some(items) => parse_items(items, canonical)?,
    };
    // A profile can report thousands of posts yet omit its post list in SSR.
    // Empty/missing itemList therefore never means that this user has no posts.
    if result.videos.is_empty() {
        result.notice = if profile.is_private {
            "Profil jest prywatny. Odpowiedź nie udostępnia listy filmów.".into()
        } else {
            "Dane profilu zostały pobrane. TikTok nie udostępnił listy jego filmów w tej odpowiedzi.".into()
        };
    }
    if result
        .metadata
        .values()
        .any(|metadata| !metadata.author_handle.eq_ignore_ascii_case(handle))
    {
        return Err(unavailable("Lista profilu zawiera film innego autora."));
    }
    result.profile = Some(profile);
    Ok(result)
}

/// Public profile embeds publish their own selected user's data and ten video
/// records. This is JSON parsing only: the embed UI is never loaded or run.
fn parse_profile_embed(data: &Value, request: &BrowseRequest) -> Result<BrowseResult, ImportError> {
    let BrowseRequest::Profile(requested) = request else {
        return Err(missing_data());
    };
    let requested = normalized_handle(requested)?;
    let route = format!("/embed/@{requested}");
    let entry = data
        .pointer("/source/data")
        .and_then(|data| data.get(&route))
        .ok_or_else(missing_data)?;
    if !required_bool(entry, "isReady")? || required_bool(entry, "isError")? {
        return Err(unavailable("TikTok nie udostępnił tego profilu."));
    }
    let user = entry.get("userInfo").ok_or_else(missing_data)?;
    if user.get("code").and_then(Value::as_u64) != Some(200)
        || user.get("customErrorCode").and_then(Value::as_u64) != Some(0)
    {
        return Err(unavailable("TikTok nie udostępnił danych tego profilu."));
    }
    let handle = normalized_handle(required_text(user, "uniqueId", MAX_HANDLE_BYTES)?)?;
    if !handle.eq_ignore_ascii_case(requested) {
        return Err(unavailable("TikTok zwrócił inny profil niż żądany."));
    }
    let profile = Profile {
        handle: handle.into(),
        nickname: optional_text(user, "nickname", 1024)?
            .unwrap_or(handle)
            .into(),
        bio: optional_text(user, "signature", MAX_TEXT_BYTES)?
            .unwrap_or("")
            .into(),
        followers: counter(user, "followerCount")?,
        following: counter(user, "followingCount")?,
        likes: counter(user, "heartCount")?,
        verified: required_bool(user, "verified")?,
        is_private: required_bool(user, "privateAccount")?,
    };
    let items = entry
        .get("videoList")
        .and_then(Value::as_array)
        .ok_or_else(missing_data)?;
    if items.len() > MAX_ITEMS {
        return Err(ImportError::TooLarge);
    }
    let author_url = format!("https://www.tiktok.com/@{handle}");
    let mut result = BrowseResult::default();
    let mut ids = BTreeSet::new();
    let mut unavailable_posts = 0;
    for item in items {
        let id = required_text(item, "id", 256)?;
        validate_id(id)?;
        if !ids.insert(id) {
            return Err(unavailable(
                "TikTok zwrócił powtórzony identyfikator filmu.",
            ));
        }
        let author = normalized_handle(required_text(item, "authorUniqueId", MAX_HANDLE_BYTES)?)?;
        if !author.eq_ignore_ascii_case(handle) {
            return Err(unavailable("Lista profilu zawiera film innego autora."));
        }
        if required_bool(item, "privateItem")?
            || required_text(item, "playAddr", super::MAX_URL_BYTES)?.is_empty()
        {
            // Observed public embed lists include records with playAddr="".
            // They are not playable Videos, but do not invalidate the profile.
            unavailable_posts += 1;
            continue;
        }
        let (candidates, variants) = media_sources(item, id)?;
        let metadata = PostMetadata {
            author_handle: handle.into(),
            author_url: author_url.clone(),
            views: counter(item, "playCount")?,
            media_candidates: candidates.clone(),
            media_variants: variants,
            ..PostMetadata::default()
        };
        if result.metadata.insert(id.into(), metadata).is_some() {
            return Err(unavailable(
                "TikTok zwrócił powtórzony identyfikator filmu.",
            ));
        }
        result.videos.push(Video {
            id: id.into(),
            author: handle.into(),
            caption: required_text(item, "desc", MAX_TEXT_BYTES)?.into(),
            source: MediaSource::Https(candidates[0].clone()),
            original_url: Some(format!("{author_url}/video/{id}")),
            duration: None,
        });
    }
    result.notice = if result.videos.is_empty() {
        "Dane profilu zostały pobrane. TikTok nie udostępnił listy jego filmów w tej odpowiedzi."
            .into()
    } else {
        "Publiczny podgląd profilu. Lista może zawierać tylko część filmów; ta odpowiedź nie udostępnia kursora następnej strony.".into()
    };
    if unavailable_posts != 0 {
        result.notice = format!(
            "Publiczny podgląd profilu, częściowa lista filmów. Wpisy pominięte z powodu braku dostępnego odtwarzania: {unavailable_posts}. Brak kursora następnej strony."
        );
    }
    result.profile = Some(profile);
    Ok(result)
}

fn parse_comments(
    data: &Value,
    expected_video: &str,
    expected_parent: Option<&str>,
) -> Result<BrowseResult, ImportError> {
    let comments = data
        .get("comments")
        .and_then(Value::as_array)
        .ok_or_else(missing_data)?;
    if comments.len() > MAX_ITEMS {
        return Err(ImportError::TooLarge);
    }
    let mut result = BrowseResult {
        reply_parent_id: expected_parent.map(str::to_owned),
        ..BrowseResult::default()
    };
    let mut ids = BTreeSet::new();
    for item in comments {
        result.comments.push(parse_comment(
            item,
            expected_video,
            expected_parent,
            expected_parent.is_none(),
            &mut ids,
        )?);
    }
    parse_pagination(data, &mut result)?;
    result.notice = if expected_parent.is_some() {
        "Publiczne odpowiedzi wątku; dodawanie odpowiedzi wymaga integracji konta."
    } else {
        "Publiczne komentarze; osadzone odpowiedzi są podglądem, nie pełnym wątkiem."
    }
    .into();
    Ok(result)
}

/// One shared page budget includes top-level comments and all preview replies.
/// Replies are flat under their actual root; reply_to_reply_id records an
/// optional direct addressee without recursively expanding another thread.
fn parse_comment(
    item: &Value,
    expected_video: &str,
    expected_parent: Option<&str>,
    allow_embedded: bool,
    ids: &mut BTreeSet<String>,
) -> Result<Comment, ImportError> {
    if ids.len() >= MAX_ITEMS {
        return Err(ImportError::TooLarge);
    }
    if required_text(item, "aweme_id", 256)? != expected_video {
        return Err(unavailable("TikTok zwrócił komentarz do innego filmu."));
    }
    let id = required_text(item, "cid", 256)?;
    validate_id(id)?;
    if id == "0" || Some(id) == expected_parent || !ids.insert(id.into()) {
        return Err(unavailable(
            "TikTok zwrócił powtórzony lub nieprawidłowy identyfikator komentarza.",
        ));
    }
    let parent_id = optional_comment_id(item, "reply_id")?;
    if parent_id != expected_parent {
        return Err(unavailable(
            "TikTok zwrócił odpowiedź do innego lub nieokreślonego wątku.",
        ));
    }
    let reply_to_id = optional_comment_id(item, "reply_to_reply_id")?;
    if reply_to_id == Some(id) || (expected_parent.is_none() && reply_to_id.is_some()) {
        return Err(unavailable("TikTok zwrócił nieprawidłowy cel odpowiedzi."));
    }
    let user = item
        .get("user")
        .filter(|value| value.is_object())
        .ok_or_else(missing_data)?;
    let handle = optional_text(user, "unique_id", MAX_HANDLE_BYTES)?
        .filter(|handle| !handle.is_empty())
        .map(normalized_handle)
        .transpose()?;
    let nickname = optional_text(user, "nickname", 1024)?.filter(|text| !text.is_empty());
    let mut comment = Comment {
        id: id.into(),
        author: nickname.or(handle).unwrap_or("Konto TikTok").into(),
        author_handle: handle.map(str::to_owned),
        text: required_text(item, "text", MAX_TEXT_BYTES)?.into(),
        likes: counter(item, "digg_count")?,
        reply_count: counter(item, "reply_comment_total")?,
        parent_id: parent_id.map(str::to_owned),
        reply_to_id: reply_to_id.map(str::to_owned),
        embedded_replies: Vec::new(),
    };
    match item.get("reply_comment") {
        None | Some(Value::Null) => {}
        Some(Value::Array(replies)) if replies.is_empty() => {}
        Some(Value::Array(replies)) if allow_embedded && replies.len() <= MAX_ITEMS => {
            for reply in replies {
                comment.embedded_replies.push(parse_comment(
                    reply,
                    expected_video,
                    Some(id),
                    false,
                    ids,
                )?);
            }
        }
        Some(Value::Array(replies)) if replies.len() > MAX_ITEMS => {
            return Err(ImportError::TooLarge);
        }
        _ => {
            return Err(unavailable(
                "TikTok zwrócił nieobsługiwaną strukturę zagnieżdżonych odpowiedzi.",
            ));
        }
    }
    // Counters and previews can come from different server cache snapshots.
    // Preserve the reported Option without discarding correctly bound rows
    // or inventing a new total from this partial preview.
    Ok(comment)
}

fn optional_comment_id<'a>(item: &'a Value, field: &str) -> Result<Option<&'a str>, ImportError> {
    match optional_text(item, field, 256)? {
        None | Some("0") => Ok(None),
        Some(value) => {
            validate_id(value)?;
            Ok(Some(value))
        }
    }
}

fn parse_pagination(data: &Value, result: &mut BrowseResult) -> Result<(), ImportError> {
    result.cursor = match data.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(cursor)) if cursor.len() <= 20 && decimal_u64(cursor).is_some() => {
            Some(cursor.clone())
        }
        Some(value) => Some(value.as_u64().ok_or_else(missing_data)?.to_string()),
    };
    result.has_more = match data.get("has_more").or_else(|| data.get("hasMore")) {
        None | Some(Value::Null) => None,
        Some(Value::Bool(value)) => Some(*value),
        Some(value) => match value.as_u64() {
            Some(0) => Some(false),
            Some(1) => Some(true),
            _ => return Err(missing_data()),
        },
    };
    if result.has_more == Some(true) && result.cursor.is_none() {
        return Err(unavailable(
            "TikTok zapowiedział kolejną stronę bez poprawnego kursora.",
        ));
    }
    Ok(())
}

fn expected_video_id(
    canonical: &Url,
    request: &BrowseRequest,
) -> Result<Option<String>, ImportError> {
    let from_response = video_id_from_url(canonical);
    let from_request = video_id_from_url(&request.url()?);
    if let (Some(left), Some(right)) = (&from_request, &from_response)
        && left != right
    {
        return Err(unavailable(
            "Przekierowanie TikToka prowadzi do innego filmu.",
        ));
    }
    Ok(from_request.or(from_response))
}

fn require_success(data: &Value) -> Result<(), ImportError> {
    require_no_challenge(data)?;
    if !data.is_object() {
        return Err(missing_data());
    }
    let mut seen = false;
    for key in ["statusCode", "status_code"] {
        if let Some(value) = data.get(key) {
            seen = true;
            let status = value.as_i64().ok_or_else(missing_data)?;
            if status != 0 {
                return Err(unavailable(
                    "TikTok nie udostępnia tych danych w bieżącej sesji.",
                ));
            }
        }
    }
    if !seen {
        return Err(missing_data());
    }
    Ok(())
}

fn require_success_if_present(data: &Value) -> Result<(), ImportError> {
    require_no_challenge(data)?;
    if data.get("statusCode").is_some() || data.get("status_code").is_some() {
        require_success(data)?;
    }
    Ok(())
}

fn require_no_challenge(data: &Value) -> Result<(), ImportError> {
    // These are the existing recognized challenge fields. Missing payloads,
    // arbitrary HTML and unrelated service status codes are not a diagnosis.
    if [
        "captcha",
        "verify_center_decision_conf",
        "verify_center_secondary_decision_conf",
    ]
    .iter()
    .any(|key| {
        data.get(*key).is_some_and(|value| match value {
            Value::Null => false,
            Value::Bool(value) => *value,
            Value::String(value) => !value.is_empty(),
            Value::Array(value) => !value.is_empty(),
            Value::Object(value) => !value.is_empty(),
            Value::Number(_) => true,
        })
    }) {
        return Err(ImportError::VerificationRequired);
    }
    Ok(())
}

fn stat(item: &Value, name: &str) -> Result<Option<u64>, ImportError> {
    for key in ["statsV2", "stats"] {
        if let Some(stats) = item.get(key).filter(|v| !v.is_null()) {
            if !stats.is_object() {
                return Err(missing_data());
            }
            if let Some(value) = counter(stats, name)? {
                return Ok(Some(value));
            }
        }
    }
    Ok(None)
}

fn counter(value: &Value, key: &str) -> Result<Option<u64>, ImportError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => decimal_u64(value).map(Some).ok_or_else(missing_data),
        Some(value) => value.as_u64().map(Some).ok_or_else(missing_data),
    }
}

fn decimal_u64(value: &str) -> Option<u64> {
    (!value.is_empty() && value.len() <= 20 && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn required_bool(value: &Value, key: &str) -> Result<bool, ImportError> {
    value
        .get(key)
        .and_then(Value::as_bool)
        .ok_or_else(missing_data)
}

fn required_text<'a>(value: &'a Value, key: &str, max: usize) -> Result<&'a str, ImportError> {
    optional_text(value, key, max)?.ok_or_else(missing_data)
}

fn optional_text<'a>(
    value: &'a Value,
    key: &str,
    max: usize,
) -> Result<Option<&'a str>, ImportError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.len() <= max && !text.contains('\0') => Ok(Some(text)),
        _ => Err(unavailable(
            "TikTok zwrócił nieprawidłowe lub zbyt długie pole tekstowe.",
        )),
    }
}

fn normalized_handle(value: &str) -> Result<&str, ImportError> {
    let handle = value.trim().strip_prefix('@').unwrap_or(value.trim());
    if handle.is_empty()
        || handle.len() > MAX_HANDLE_BYTES
        || !handle
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.'))
    {
        return Err(invalid("Nieprawidłowa nazwa konta TikTok."));
    }
    Ok(handle)
}

fn validate_id(value: &str) -> Result<(), ImportError> {
    if value.is_empty() || value.len() > 256 || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(invalid(
            "Nieprawidłowy identyfikator filmu lub komentarza TikTok.",
        ));
    }
    Ok(())
}

fn missing_data() -> ImportError {
    unavailable(
        "TikTok nie udostępnił danych tej funkcji w obsługiwanym formacie. Odpowiedź może wymagać sesji konta lub dodatkowej weryfikacji.",
    )
}
fn unavailable(message: &str) -> ImportError {
    ImportError::Unavailable(message.into())
}
fn invalid(message: &str) -> ImportError {
    ImportError::InvalidInput(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str) -> Value {
        json!({"id":id,"author":{"uniqueId":"example.user"},"desc":"Opis 🌍",
            "video":{"duration":8,"playAddr":"https://v16.tiktokcdn.com/video.mp4?token=a%2Fb&x=2"},
            "stats":{"diggCount":2,"playCount":42,"commentCount":0,"collectCount":"9"}})
    }
    fn html(scope: &str, value: Value) -> Vec<u8> {
        let mut scopes = serde_json::Map::new();
        scopes.insert(scope.into(), value);
        format!(
            "<script id='__UNIVERSAL_DATA_FOR_REHYDRATION__'>{}</script>",
            json!({"__DEFAULT_SCOPE__":scopes})
        )
        .into_bytes()
    }
    fn parse(data: &[u8], request: BrowseRequest) -> Result<BrowseResult, ImportError> {
        parse_response(data, &request.url()?, &request)
    }

    #[test]
    fn requests_encode_data_and_reject_route_injection() {
        let url = BrowseRequest::Search("kot & pies/雪".into()).url().unwrap();
        assert_eq!(
            url.query_pairs()
                .find(|(key, _)| key == "keyword")
                .unwrap()
                .1,
            "kot & pies/雪"
        );
        assert_eq!(
            BrowseRequest::Profile(" @tiktok ".into())
                .url()
                .unwrap()
                .as_str(),
            "https://www.tiktok.com/embed/@tiktok"
        );
        for handle in ["", "../api", "hello?x=1", "foo#bar", "a\0b"] {
            assert!(BrowseRequest::Profile(handle.into()).url().is_err());
        }
        for cursor in ["-1", "1.0", "x&aid=0", "18446744073709551616"] {
            assert!(
                BrowseRequest::MoreComments {
                    video_id: "123".into(),
                    cursor: cursor.into()
                }
                .url()
                .is_err()
            );
        }
        assert!(
            BrowseRequest::Video("https://www.tiktok.com/login".into())
                .url()
                .is_err()
        );
        assert!(
            BrowseRequest::Video("https://www.tiktok.com.evil.test/@x/video/1".into())
                .url()
                .is_err()
        );
    }

    #[test]
    fn real_feed_scope_has_no_invented_pagination_or_personalization() {
        let data = html(
            "webapp.foryou.video",
            json!({"statusCode":0,"itemList":[item("123"),item("456")]}),
        );
        let result = parse(&data, BrowseRequest::Discover).unwrap();
        assert_eq!(result.videos.len(), 2);
        assert_eq!(
            result.videos[0].original_url.as_deref(),
            Some("https://www.tiktok.com/@example.user/video/123")
        );
        assert_eq!((result.cursor, result.has_more), (None, None));
        assert_eq!(result.metadata["123"].saves, Some(9));
        assert_eq!(result.metadata["123"].comments, Some(0));
        assert!(parse(&data, BrowseRequest::Search("rust".into())).is_err());
        assert!(parse(&data, BrowseRequest::Profile("example.user".into())).is_err());
    }

    #[test]
    fn photo_posts_keep_the_original_route_and_never_become_video_streams() {
        // Synthetic fixture for the observed imagePost web schema. A separate
        // live Windows probe must verify real transport and image decoding.
        let mut photo = item("123");
        photo["video"] = json!({"playAddr":"","duration":0});
        photo["imagePost"] = json!({"images":[{
            "imageURL":{"urlList":["https://p16.tiktokcdn.com/image.jpeg?signature=a%2Fb"]},
            "imageWidth":750,"imageHeight":1000
        }]});
        let data = html(
            "webapp.video-detail",
            json!({"statusCode":0,"itemInfo":{"itemStruct":photo}}),
        );
        for route in ["photo", "video"] {
            let request =
                BrowseRequest::Video(format!("https://www.tiktok.com/@example.user/{route}/123"));
            let result = parse(&data, request).unwrap();
            let expected = "https://www.tiktok.com/@example.user/photo/123";
            assert_eq!(
                result.videos[0].source,
                MediaSource::Photos(expected.into())
            );
            assert_eq!(result.videos[0].original_url.as_deref(), Some(expected));
            assert_eq!(result.videos[0].duration, None);
            assert!(result.metadata["123"].media_candidates.is_empty());
            assert_eq!(
                result.metadata["123"].photo.as_ref().unwrap().images.len(),
                1
            );
            let playlist = super::super::Playlist {
                version: 1,
                videos: result.videos.clone(),
            };
            let bytes = serde_json::to_vec(&playlist).unwrap();
            assert_eq!(
                super::super::parse_playlist(&bytes, None).unwrap(),
                result.videos
            );
        }
        assert!(
            parse(
                &data,
                BrowseRequest::Video("https://www.tiktok.com/@example.user/photo/999".into())
            )
            .is_err()
        );
        let data = html(
            "webapp.foryou.video",
            json!({"statusCode":0,"itemList":[photo,item("456")]}),
        );
        assert_eq!(
            parse(&data, BrowseRequest::Discover).unwrap().videos.len(),
            2
        );
    }

    #[test]
    fn h264_candidates_preserve_signed_urls_and_reject_foreign_hosts() {
        let mut post = item("123");
        let signed = "https://v16.tiktokcdn.com/alternate.mp4?sig=a%2Fb%2Bc&x=1&x=2";
        post["video"]["bitrateInfo"] = json!([
            {"CodecType":"h265_hvc1","PlayAddr":{"UrlList":["https://v16.tiktokcdn.com/hevc.mp4"]}},
            {"CodecType":"h264","Bitrate":2000000,"PlayAddr":{"UrlList":["https://v19.tiktokcdn.com/other.mp4"]}},
            {"CodecType":"h264","Bitrate":500000,"PlayAddr":{"UrlList":[signed,signed]}}
        ]);
        let request = BrowseRequest::Video("https://www.tiktok.com/@example.user/video/123".into());
        let data = html(
            "webapp.video-detail",
            json!({"statusCode":0,"itemInfo":{"itemStruct":post}}),
        );
        let result = parse(&data, request.clone()).unwrap();
        let candidates = &result.metadata["123"].media_candidates;
        assert_eq!(candidates.len(), 3);
        assert_eq!(candidates[0], signed);
        assert!(!candidates.iter().any(|url| url.contains("hevc")));
        post["video"]["playAddr"] = json!([{ "src":"https://v16.tiktokcdn.com.evil.test/video" }]);
        let data = html(
            "webapp.video-detail",
            json!({"statusCode":0,"itemInfo":{"itemStruct":post}}),
        );
        assert!(parse(&data, request).is_err());
    }

    fn observed_quality_post() -> Value {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/video/observed-h264-variants.json"
        ))
        .unwrap();
        fixture["post"].clone()
    }

    fn parsed_quality_post(post: &Value) -> (Video, PostMetadata) {
        let canonical = Url::parse(&format!(
            "https://www.tiktok.com/@scout2015/video/{}",
            post["id"].as_str().unwrap()
        ))
        .unwrap();
        video_and_metadata(post, &canonical, None).unwrap()
    }

    #[test]
    fn observed_encodings_keep_three_qualities_and_three_mirrors_per_quality() {
        let post = observed_quality_post();
        let records = post["video"]["bitrateInfo"].as_array().unwrap();
        assert!(
            records
                .iter()
                .all(|record| record["PlayAddr"]["Uri"] == records[0]["PlayAddr"]["Uri"])
        );
        let (video, metadata) = parsed_quality_post(&post);
        let variants = &metadata.media_variants;
        assert_eq!(variants.len(), 3, "HEVC records are not offered as H.264");
        assert_eq!(
            variants
                .iter()
                .map(|variant| variant.bitrate_bps)
                .collect::<Vec<_>>(),
            [Some(992_286), Some(1_376_802), Some(2_240_963)]
        );
        assert_eq!(
            variants
                .iter()
                .map(|variant| variant.data_size)
                .collect::<Vec<_>>(),
            [Some(1_307_586), Some(1_814_281), Some(2_953_029)]
        );
        assert_eq!(
            variants
                .iter()
                .map(|variant| &variant.key)
                .collect::<BTreeSet<_>>()
                .len(),
            3
        );
        for variant in variants {
            assert_eq!(variant.post_id, video.id);
            assert_eq!(variant.codec, "h264");
            assert_eq!((variant.width, variant.height), (Some(576), Some(1024)));
            assert_eq!(variant.fps, Some(30));
            assert_eq!(variant.format.as_deref(), Some("mp4"));
            assert_eq!(variant.urls.len(), 3);
            assert!(variant.label().starts_with("576×1024"));
            assert!(variant.label().contains("Mb/s"));
            assert!(!variant.label().contains("540p"));
            assert!(!variant.key.contains("https:"));
            assert!(!variant.key.contains("signature"));
        }
        assert_eq!(metadata.media_candidates.len(), 9);
        assert_eq!(
            video.source,
            MediaSource::Https(variants[0].urls[0].clone())
        );
    }

    #[test]
    fn quality_identity_survives_url_rotation_but_never_a_different_post() {
        use super::super::VideoQuality;
        let mut post = observed_quality_post();
        let (video, before) = parsed_quality_post(&post);
        let chosen = VideoQuality::Variant(before.media_variants[1].key.clone());
        for (index, record) in post["video"]["bitrateInfo"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .enumerate()
        {
            record["PlayAddr"]["Uri"] = json!("changed-unused-media-id");
            record["PlayAddr"]["UrlList"] = json!([
                format!(
                    "https://v19-webapp-prime.tiktok.com/new/{index}.mp4?signature=rotated%2Fvalue"
                ),
                format!("https://v16-webapp-prime.tiktok.com/new/{index}.mp4?signature=other")
            ]);
        }
        let (_, refreshed) = parsed_quality_post(&post);
        assert_eq!(
            before
                .media_variants
                .iter()
                .map(|variant| &variant.key)
                .collect::<Vec<_>>(),
            refreshed
                .media_variants
                .iter()
                .map(|variant| &variant.key)
                .collect::<Vec<_>>()
        );
        let selected = chosen
            .selected_variant(&video.id, &refreshed.media_variants)
            .unwrap()
            .unwrap();
        assert_eq!(selected.bitrate_bps, Some(1_376_802));
        assert!(selected.urls.iter().all(|url| url.contains("/new/")));
        assert!(
            chosen
                .selected_variant("other-post", &refreshed.media_variants)
                .is_err()
        );
        post["id"] = json!("6718335390845095174");
        let (other_video, other_metadata) = parsed_quality_post(&post);
        assert!(
            chosen
                .selected_variant(&other_video.id, &other_metadata.media_variants)
                .is_err()
        );
    }

    #[test]
    fn missing_explicit_quality_errors_instead_of_selecting_another_encoding() {
        use super::super::VideoQuality;
        let mut post = observed_quality_post();
        let (video, before) = parsed_quality_post(&post);
        let chosen = VideoQuality::Variant(before.media_variants[1].key.clone());
        post["video"]["bitrateInfo"]
            .as_array_mut()
            .unwrap()
            .retain(|record| record["Bitrate"].as_u64() != Some(1_376_802));
        let (_, refreshed) = parsed_quality_post(&post);
        assert_eq!(refreshed.media_variants.len(), 2);
        assert!(matches!(
            chosen.selected_variant(&video.id, &refreshed.media_variants),
            Err(ImportError::Unavailable(_))
        ));
        assert!(
            VideoQuality::Auto
                .selected_variant(&video.id, &[])
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unsupported_optional_quality_descriptors_preserve_existing_auto_playback() {
        use super::super::VideoQuality;
        let original = observed_quality_post();
        let (original_video, before) = parsed_quality_post(&original);
        let chosen = VideoQuality::Variant(before.media_variants[2].key.clone());
        for (field, bad) in [
            ("/PlayAddr/DataSize", json!("18446744073709551616")),
            ("/PlayAddr/DataSize", json!("1e5")),
            ("/PlayAddr/DataSize", json!("-1")),
            ("/PlayAddr/DataSize", json!("")),
            ("/PlayAddr/Width", json!(4_294_967_296u64)),
            ("/BitrateFPS", json!(29.97)),
            ("/GearName", json!("")),
        ] {
            let mut post = original.clone();
            *post["video"]["bitrateInfo"][0].pointer_mut(field).unwrap() = bad;
            let (video, metadata) = parsed_quality_post(&post);
            assert_eq!(video.source, original_video.source);
            assert_eq!(metadata.media_candidates, before.media_candidates);
            assert_eq!(metadata.media_variants.len(), 2);
            assert!(
                chosen
                    .selected_variant(&video.id, &metadata.media_variants)
                    .is_err()
            );
        }
    }

    #[test]
    fn ambiguous_encoding_key_is_unselectable_without_breaking_auto_urls() {
        use super::super::VideoQuality;
        let mut post = observed_quality_post();
        let (original_video, before) = parsed_quality_post(&post);
        let chosen = VideoQuality::Variant(before.media_variants[2].key.clone());
        let mut duplicate = post["video"]["bitrateInfo"][0].clone();
        let original_record = duplicate.clone();
        duplicate["PlayAddr"]["UrlList"] = json!(["https://v16.tiktokcdn.com/unrelated.mp4"]);
        post["video"]["bitrateInfo"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        post["video"]["bitrateInfo"]
            .as_array_mut()
            .unwrap()
            .push(original_record);
        let (video, metadata) = parsed_quality_post(&post);
        assert_eq!(video.source, original_video.source);
        assert_eq!(metadata.media_candidates.len(), 10);
        assert!(
            before
                .media_candidates
                .iter()
                .all(|url| metadata.media_candidates.contains(url))
        );
        assert_eq!(metadata.media_variants.len(), 2);
        assert!(
            chosen
                .selected_variant(&video.id, &metadata.media_variants)
                .is_err()
        );
    }

    #[test]
    fn quality_mirror_storage_has_a_shared_bound_even_when_urls_repeat() {
        let mut post = observed_quality_post();
        let original = post["video"]["bitrateInfo"][0].clone();
        let records: Vec<_> = (1..=22)
            .map(|bitrate| {
                let mut record = original.clone();
                record["Bitrate"] = json!(bitrate);
                record
            })
            .collect();
        post["video"]["bitrateInfo"] = json!(records);
        let (_, metadata) = parsed_quality_post(&post);
        assert!(metadata.media_variants.is_empty());
        assert_eq!(
            metadata.media_candidates.len(),
            3,
            "Auto keeps its bounded validated URL set"
        );
    }

    #[test]
    fn published_play_address_variants_are_supported() {
        for address in [
            json!("https://v16.tiktokcdn.com/a.mp4"),
            json!({"UrlList":["https://v16.tiktokcdn.com/a.mp4"]}),
            json!([{ "src":"https://v16.tiktokcdn.com/a.mp4" }]),
        ] {
            let mut post = item("123");
            post["video"]["playAddr"] = address;
            assert!(
                video_and_metadata(
                    &post,
                    &Url::parse("https://www.tiktok.com/foryou").unwrap(),
                    None
                )
                .is_ok()
            );
        }
    }

    #[test]
    fn profile_metadata_does_not_turn_missing_posts_into_an_empty_account() {
        let data = html(
            "webapp.user-detail",
            json!({"statusCode":0,"userInfo":{
                "user":{"uniqueId":"tiktok","nickname":"TikTok","signature":"Bio","verified":true,"privateAccount":false},
                "stats":{"videoCount":100,"followerCount":12},"statsV2":{"heartCount":"345"},"itemList":[]
            }}),
        );
        let result = parse(&data, BrowseRequest::Profile("tiktok".into())).unwrap();
        let profile = result.profile.unwrap();
        assert_eq!(
            (profile.followers, profile.following, profile.likes),
            (Some(12), None, Some(345))
        );
        assert!(profile.verified);
        assert!(result.videos.is_empty());
        assert!(result.notice.contains("nie udostępnił listy"));
        assert!(parse(&data, BrowseRequest::Profile("somebody_else".into())).is_err());
    }

    #[test]
    fn profile_embed_uses_only_the_requested_profile_and_reports_partial_posts() {
        let profile = json!({"isReady":true,"isError":false,"page":1,
            "userInfo":{"uniqueId":"tiktok","nickname":"TikTok","signature":"Bio",
                "verified":true,"privateAccount":false,"code":200,"customErrorCode":0,
                "followerCount":97200000,"followingCount":2,"heartCount":469700000},
            "videoList":[{"id":"123","desc":"Publiczny film","playAddr":"https://v45.tiktokcdn-eu.com/video.mp4",
                "playCount":951200,"privateItem":false,"authorUniqueId":"tiktok"}]});
        let mut data = json!({"source":{"data":{"/embed/@tiktok":profile}}});
        let html = format!("<script id=__FRONTITY_CONNECT_STATE__>{data}</script>");
        let result = parse(html.as_bytes(), BrowseRequest::Profile("tiktok".into())).unwrap();
        assert_eq!(result.videos.len(), 1);
        assert_eq!(result.metadata["123"].views, Some(951200));
        assert_eq!(result.metadata["123"].likes, None);
        assert_eq!(
            result.videos[0].original_url.as_deref(),
            Some("https://www.tiktok.com/@tiktok/video/123")
        );
        assert_eq!((result.cursor, result.has_more), (None, None));
        assert!(result.notice.contains("część filmów"));
        assert!(parse(html.as_bytes(), BrowseRequest::Profile("unrelated".into())).is_err());
        let mut omitted = data["source"]["data"]["/embed/@tiktok"]["videoList"][0].clone();
        omitted["id"] = json!("456");
        omitted["playAddr"] = json!("");
        data["source"]["data"]["/embed/@tiktok"]["videoList"]
            .as_array_mut()
            .unwrap()
            .push(omitted);
        let partial = parse(
            &serde_json::to_vec(&data).unwrap(),
            BrowseRequest::Profile("tiktok".into()),
        )
        .unwrap();
        assert_eq!(partial.videos.len(), 1);
        assert!(partial.notice.contains("odtwarzania: 1"));
        data["source"]["data"]["/embed/@tiktok"]["videoList"][0]["authorUniqueId"] =
            json!("unrelated");
        assert!(
            parse(
                &serde_json::to_vec(&data).unwrap(),
                BrowseRequest::Profile("tiktok".into())
            )
            .is_err()
        );
    }

    #[test]
    fn comments_are_bound_to_the_requested_video_and_have_real_pagination() {
        let mut data = json!({"status_code":0,"comments":[{
            "aweme_id":"123","cid":"456","text":"Komentarz 🌍","digg_count":0,"reply_comment_total":2,
            "user":{"unique_id":"author","nickname":"Imię"}
        }],"cursor":20,"has_more":1});
        let request = BrowseRequest::Comments {
            video_id: "123".into(),
        };
        let result = parse(&serde_json::to_vec(&data).unwrap(), request.clone()).unwrap();
        assert_eq!(result.comments[0].author_handle.as_deref(), Some("author"));
        assert_eq!(result.comments[0].likes, Some(0));
        assert_eq!(result.comments[0].reply_count, Some(2));
        assert_eq!(
            (result.cursor.as_deref(), result.has_more),
            (Some("20"), Some(true))
        );
        data["comments"][0]["aweme_id"] = json!("999");
        assert!(parse(&serde_json::to_vec(&data).unwrap(), request).is_err());
    }

    #[test]
    fn comment_pagination_requires_forward_progress() {
        let data = br#"{"status_code":0,"comments":[],"cursor":20,"has_more":1}"#;
        let more = BrowseRequest::MoreComments {
            video_id: "123".into(),
            cursor: "20".into(),
        };
        assert!(parse(data, more).is_err());
        let data = br#"{"status_code":0,"comments":[],"cursor":40,"has_more":1}"#;
        let more = BrowseRequest::MoreComments {
            video_id: "123".into(),
            cursor: "20".into(),
        };
        assert_eq!(parse(data, more).unwrap().cursor.as_deref(), Some("40"));
    }

    fn observed_comment_preview() -> Value {
        serde_json::from_slice(include_bytes!(
            "../../tests/fixtures/comments/observed-embedded-reply.json"
        ))
        .unwrap()
    }

    fn reply_request(cursor: &str) -> BrowseRequest {
        BrowseRequest::Replies {
            video_id: "6718335390845095173".into(),
            parent_id: "7625100944061334303".into(),
            cursor: cursor.into(),
        }
    }

    // Schema-validation input only. The row is from the observed embedded
    // preview, but this reply-endpoint envelope has NOT been observed live.
    fn reply_schema_case() -> Value {
        let observed = observed_comment_preview();
        json!({"status_code":0,"comments":[observed["comments"][0]["reply_comment"][0]],
            "cursor":20,"has_more":1})
    }

    #[test]
    fn archived_public_response_retains_real_embedded_reply_and_parent_identity() {
        let result = parse(
            &serde_json::to_vec(&observed_comment_preview()).unwrap(),
            BrowseRequest::Comments {
                video_id: "6718335390845095173".into(),
            },
        )
        .unwrap();
        assert!(result.reply_parent_id.is_none());
        let parent = &result.comments[0];
        assert_eq!(parent.id, "7625100944061334303");
        assert_eq!(parent.reply_count, Some(1));
        assert!(parent.parent_id.is_none());
        assert_eq!(parent.embedded_replies.len(), 1);
        let reply = &parent.embedded_replies[0];
        assert_eq!(reply.id, "7638307291271578390");
        assert_eq!(reply.parent_id.as_deref(), Some(parent.id.as_str()));
        assert!(reply.reply_to_id.is_none());
        assert!(reply.embedded_replies.is_empty());
        let mut lagging_counter = observed_comment_preview();
        lagging_counter["comments"][0]["reply_comment_total"] = json!(0);
        let result = parse(
            &serde_json::to_vec(&lagging_counter).unwrap(),
            BrowseRequest::Comments {
                video_id: "6718335390845095173".into(),
            },
        )
        .unwrap();
        assert_eq!(result.comments[0].reply_count, Some(0));
        assert_eq!(result.comments[0].embedded_replies.len(), 1);
    }

    #[test]
    fn reply_schema_requires_bound_video_parent_and_advancing_cursor() {
        let data = reply_schema_case();
        let result = parse(&serde_json::to_vec(&data).unwrap(), reply_request("0")).unwrap();
        assert_eq!(
            result.reply_parent_id.as_deref(),
            Some("7625100944061334303")
        );
        assert_eq!(result.cursor.as_deref(), Some("20"));
        assert_eq!(result.has_more, Some(true));
        for field in ["reply_id", "aweme_id"] {
            let mut wrong = data.clone();
            wrong["comments"][0][field] = json!("999");
            assert!(parse(&serde_json::to_vec(&wrong).unwrap(), reply_request("0")).is_err());
        }
        let mut missing = data.clone();
        missing["comments"][0]
            .as_object_mut()
            .unwrap()
            .remove("reply_id");
        assert!(parse(&serde_json::to_vec(&missing).unwrap(), reply_request("0")).is_err());
        assert!(parse(&serde_json::to_vec(&data).unwrap(), reply_request("20")).is_err());
        let mut duplicate = data.clone();
        duplicate["comments"]
            .as_array_mut()
            .unwrap()
            .push(data["comments"][0].clone());
        assert!(parse(&serde_json::to_vec(&duplicate).unwrap(), reply_request("0")).is_err());
        let mut empty = data;
        empty["comments"] = json!([]);
        assert!(parse(&serde_json::to_vec(&empty).unwrap(), reply_request("0")).is_err());
        empty["has_more"] = json!(0);
        assert!(
            parse(&serde_json::to_vec(&empty).unwrap(), reply_request("0"))
                .unwrap()
                .comments
                .is_empty()
        );
    }

    #[test]
    fn reply_requests_and_redirects_cannot_change_the_thread_or_page() {
        let request = reply_request("0");
        let url = request.url().unwrap();
        let query: BTreeMap<_, _> = url.query_pairs().collect();
        assert_eq!(url.path(), "/api/comment/list/reply/");
        assert_eq!(query["item_id"], "6718335390845095173");
        assert_eq!(query["comment_id"], "7625100944061334303");
        assert_eq!(query["count"], "20");
        for cursor in ["-1", "1.1", "1&count=500", "18446744073709551616"] {
            assert!(reply_request(cursor).url().is_err());
        }
        for parent in ["0", "6718335390845095173", "123&item_id=1"] {
            assert!(
                BrowseRequest::Replies {
                    video_id: "6718335390845095173".into(),
                    parent_id: parent.into(),
                    cursor: "0".into()
                }
                .url()
                .is_err()
            );
        }
        let body = serde_json::to_vec(&reply_schema_case()).unwrap();
        let mut changed = url.clone();
        changed.query_pairs_mut().append_pair("comment_id", "999");
        assert!(parse_response(&body, &changed, &request).is_err());
        let mut changed = url.clone();
        changed.set_path("/api/comment/list/");
        assert!(parse_response(&body, &changed, &request).is_err());
        let mut changed = url;
        changed.set_host(Some("m.tiktok.com")).unwrap();
        assert!(parse_response(&body, &changed, &request).is_err());
    }

    #[test]
    fn reply_previews_share_one_budget_and_never_expand_recursively() {
        let original = observed_comment_preview();
        let request = BrowseRequest::Comments {
            video_id: "6718335390845095173".into(),
        };
        let mut nested = original.clone();
        nested["comments"][0]["reply_comment"][0]["reply_comment"] =
            json!([original["comments"][0]["reply_comment"][0]]);
        assert!(parse(&serde_json::to_vec(&nested).unwrap(), request.clone()).is_err());
        let mut oversized = original.clone();
        let replies = (0..MAX_ITEMS)
            .map(|index| {
                let mut reply = original["comments"][0]["reply_comment"][0].clone();
                reply["cid"] = json!((index + 1000).to_string());
                reply
            })
            .collect::<Vec<_>>();
        oversized["comments"][0]["reply_comment"] = json!(replies);
        oversized["comments"][0]["reply_comment_total"] = json!(MAX_ITEMS);
        assert!(matches!(
            parse(&serde_json::to_vec(&oversized).unwrap(), request),
            Err(ImportError::TooLarge)
        ));
    }

    #[test]
    fn reply_denials_challenges_and_missing_payloads_never_become_empty_success() {
        for body in [b"".as_slice(), b"{}", b"<html>Verify</html>",
            br#"{"status_code":429,"comments":[]}"#,
            br#"{"status_code":0,"captcha":"verification required","comments":[],"has_more":false}"#,
            br#"{"status_code":0,"verify_center_decision_conf":{},"has_more":false}"#,
        ] {
            assert!(parse(body, reply_request("0")).is_err());
        }
    }

    #[test]
    fn empty_missing_error_and_malformed_responses_are_not_false_successes() {
        for data in [
            b"".as_slice(),
            b"{}",
            b"[]",
            b"{\"status_code\":0}",
            b"<html>Login</html>",
            b"{\"status_code\":1,\"comments\":[]}",
            b"{\"status_code\":\"0\",\"comments\":[]}",
        ] {
            assert!(
                parse(
                    data,
                    BrowseRequest::Comments {
                        video_id: "123".into()
                    }
                )
                .is_err()
            );
        }
        let data = br#"{"status_code":0,"comments":[],"cursor":0,"has_more":0}"#;
        assert!(
            parse(
                data,
                BrowseRequest::Comments {
                    video_id: "123".into()
                }
            )
            .unwrap()
            .comments
            .is_empty()
        );
    }

    #[test]
    fn recognized_challenges_stay_typed_and_cannot_become_photo_route_fallback() {
        // Synthetic branch cases for the same recognized fields; these do not
        // claim that an authenticated or challenged session was exercised.
        for key in [
            "captcha",
            "verify_center_decision_conf",
            "verify_center_secondary_decision_conf",
        ] {
            let mut data = json!({"status_code":0,"comments":[],"has_more":false});
            data[key] = json!({"verification":"required"});
            assert!(matches!(
                parse(&serde_json::to_vec(&data).unwrap(), reply_request("0")),
                Err(ImportError::VerificationRequired)
            ));
            let mut context = json!({"statusCode":0});
            context[key] = json!(true);
            assert!(matches!(
                parse(
                    &html("webapp.app-context", context),
                    BrowseRequest::Video("https://www.tiktok.com/@example.user/photo/123".into())
                ),
                Err(ImportError::VerificationRequired)
            ));
            for empty in [Value::Null, json!(false), json!(""), json!([]), json!({})] {
                data[key] = empty;
                assert!(parse(&serde_json::to_vec(&data).unwrap(), reply_request("0")).is_ok());
            }
        }
        assert!(matches!(
            parse(br#"{"status_code":10216}"#, reply_request("0")),
            Err(ImportError::Unavailable(_))
        ));
        assert!(matches!(
            parse(b"<html>Unexpected response</html>", reply_request("0")),
            Err(ImportError::Unavailable(_))
        ));
    }

    #[test]
    fn missing_post_scope_is_distinct_from_denial_challenge_and_malformed_data() {
        let request = BrowseRequest::Video("https://www.tiktok.com/@example.user/photo/123".into());
        let shell = html("webapp.app-context", json!({}));
        assert!(matches!(
            parse(&shell, request.clone()),
            Err(ImportError::MissingPostData)
        ));

        for data in [
            html("webapp.video-detail", json!({"statusCode":10216})),
            html("webapp.app-context", json!({"statusCode":10216})),
            html("webapp.video-detail", json!({"statusCode":0,"itemInfo":{}})),
            html("webapp.app-context", Value::Null),
            b"<html>Verification required: CAPTCHA</html>".to_vec(),
            b"<script id='__UNIVERSAL_DATA_FOR_REHYDRATION__'>{broken JSON</script>".to_vec(),
            br#"{"statusCode":10216}"#.to_vec(),
        ] {
            let result = parse(&data, request.clone());
            assert!(result.is_err());
            assert!(!matches!(result, Err(ImportError::MissingPostData)));
        }
        let denied_shell = format!(
            "<script id='__UNIVERSAL_DATA_FOR_REHYDRATION__'>{}</script>",
            json!({"statusCode":10216,"__DEFAULT_SCOPE__":{"webapp.app-context":{}}})
        );
        assert!(matches!(
            parse(denied_shell.as_bytes(), request.clone()),
            Err(ImportError::Unavailable(_))
        ));

        let with_legacy = |value: Value| {
            let mut data = shell.clone();
            data.extend(format!("<script id='SIGI_STATE'>{value}</script>").bytes());
            data
        };
        let usable_legacy = with_legacy(json!({"ItemModule":{"123":item("123")}}));
        assert_eq!(
            parse(&usable_legacy, request.clone()).unwrap().videos.len(),
            1
        );
        let empty_legacy = with_legacy(json!({"ItemModule":{}}));
        assert!(matches!(
            parse(&empty_legacy, request.clone()),
            Err(ImportError::MissingPostData)
        ));
        let malformed_legacy = with_legacy(json!({"ItemModule":[]}));
        assert!(matches!(
            parse(&malformed_legacy, request.clone()),
            Err(ImportError::Unavailable(_))
        ));
        let denied_legacy =
            with_legacy(json!({"statusCode":10216,"ItemModule":{"123":item("123")}}));
        assert!(matches!(
            parse(&denied_legacy, request),
            Err(ImportError::Unavailable(_))
        ));
    }

    #[test]
    fn invalid_numbers_large_lists_and_redirected_video_ids_are_rejected() {
        let mut post = item("123");
        post["stats"]["diggCount"] = json!(-1);
        let data = html(
            "webapp.foryou.video",
            json!({"statusCode":0,"itemList":[post]}),
        );
        assert!(parse(&data, BrowseRequest::Discover).is_err());
        let data = html(
            "webapp.foryou.video",
            json!({"statusCode":0,"itemList":vec![item("123");MAX_ITEMS+1]}),
        );
        assert!(matches!(
            parse(&data, BrowseRequest::Discover),
            Err(ImportError::TooLarge)
        ));
        let request = BrowseRequest::Video("https://www.tiktok.com/@example.user/video/123".into());
        let data = html(
            "webapp.video-detail",
            json!({"statusCode":0,"itemInfo":{"itemStruct":item("456")}}),
        );
        assert!(
            parse_response(
                &data,
                &Url::parse("https://www.tiktok.com/@example.user/video/456").unwrap(),
                &request
            )
            .is_err()
        );
        assert!(matches!(
            parse(&vec![b' '; MAX_DOCUMENT_BYTES + 1], BrowseRequest::Discover),
            Err(ImportError::TooLarge)
        ));
    }
}
