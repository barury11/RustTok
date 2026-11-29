//! Bounded photo-carousel metadata from TikTok's inert public item JSON.
//!
//! CDN addresses are kept byte-for-byte as published. In particular, no image
//! format, signature or expiry parameter is manufactured or rewritten here.

use super::{ImportError, is_tiktok_media_host, validate_media_url};
use serde_json::Value;
use std::collections::BTreeSet;

pub const MAX_PHOTOS: usize = 64;
pub const MAX_IMAGE_CANDIDATES: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoImage {
    pub urls: Vec<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoMusic {
    pub url: Option<String>,
    pub title: String,
    pub author: String,
    pub duration_seconds: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhotoPost {
    pub title: String,
    pub images: Vec<PhotoImage>,
    pub music: Option<PhotoMusic>,
}

pub fn parse_image_post(item: &Value) -> Result<Option<PhotoPost>, ImportError> {
    let post = match item.get("imagePost") {
        None | Some(Value::Null) => return Ok(None),
        Some(post) => post.as_object().ok_or_else(invalid_photo)?,
    };
    let images = post
        .get("images")
        .and_then(Value::as_array)
        .ok_or_else(invalid_photo)?;
    if images.len() > MAX_PHOTOS {
        return Err(ImportError::TooLarge);
    }
    if images.is_empty() {
        return Err(invalid_photo());
    }
    let mut output = Vec::with_capacity(images.len());
    for image in images {
        let image = image.as_object().ok_or_else(invalid_photo)?;
        let mut urls = Vec::new();
        let mut seen = BTreeSet::new();
        // imageURL is present in observed public web item JSON. Other published
        // variants may offer a format whose WIC codec is installed on Windows.
        for name in ["imageURL", "displayImage", "downloadImage"] {
            if let Some(value) = image.get(name) {
                collect_urls(value, &mut urls, &mut seen)?;
            }
        }
        if urls.is_empty() {
            return Err(ImportError::Unavailable(
                "TikTok nie udostępnił adresu jednego ze zdjęć.".into(),
            ));
        }
        // JPEG/PNG have native Windows decoders. Only reorder existing URLs;
        // optional WebP remains a fallback and its signed address is unchanged.
        urls.sort_by_key(|address| {
            let path = address.split('?').next().unwrap_or(address);
            let extension = path.rsplit('.').next().unwrap_or("");
            !["jpeg", "jpg", "png"]
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
        output.push(PhotoImage {
            urls,
            width: dimension(image.get("imageWidth"))?,
            height: dimension(image.get("imageHeight"))?,
        });
    }
    Ok(Some(PhotoPost {
        title: bounded_text(post.get("title"), 32 * 1024)?.into(),
        images: output,
        music: parse_music(item.get("music"))?,
    }))
}

fn collect_urls(
    value: &Value,
    output: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), ImportError> {
    match value {
        Value::Null => Ok(()),
        Value::String(address) => push_url(address, output, seen),
        Value::Object(object) => {
            let Some(values) = object.get("urlList").or_else(|| object.get("UrlList")) else {
                return Err(invalid_photo());
            };
            let values = values.as_array().ok_or_else(invalid_photo)?;
            if values.len() > MAX_IMAGE_CANDIDATES {
                return Err(ImportError::TooLarge);
            }
            for value in values {
                push_url(value.as_str().ok_or_else(invalid_photo)?, output, seen)?;
            }
            Ok(())
        }
        _ => Err(invalid_photo()),
    }
}

fn push_url(
    address: &str,
    output: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) -> Result<(), ImportError> {
    if address.is_empty() {
        return Ok(());
    }
    validate_cdn_url(address)?;
    if seen.insert(address.into()) {
        if output.len() == MAX_IMAGE_CANDIDATES {
            return Err(ImportError::TooLarge);
        }
        output.push(address.into());
    }
    Ok(())
}

fn validate_cdn_url(address: &str) -> Result<(), ImportError> {
    let url = validate_media_url(address)?;
    if !url.host_str().is_some_and(is_tiktok_media_host) || url.port_or_known_default() != Some(443)
    {
        return Err(ImportError::Unavailable(
            "Adres zdjęcia lub dźwięku nie należy do rozpoznanej sieci TikToka.".into(),
        ));
    }
    Ok(())
}

fn dimension(value: Option<&Value>) -> Result<Option<u32>, ImportError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(value) => value
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| *value != 0)
            .map(Some)
            .ok_or_else(invalid_photo),
    }
}

fn parse_music(value: Option<&Value>) -> Result<Option<PhotoMusic>, ImportError> {
    let music = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(value) => value.as_object().ok_or_else(invalid_photo)?,
    };
    let url = bounded_text(music.get("playUrl"), super::MAX_URL_BYTES)?;
    let url = if url.is_empty() {
        None
    } else {
        validate_cdn_url(url)?;
        Some(url.into())
    };
    let duration_seconds = match music.get("duration") {
        None | Some(Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(invalid_photo)?,
        ),
    };
    Ok(Some(PhotoMusic {
        url,
        title: bounded_text(music.get("title"), 4096)?.into(),
        author: bounded_text(
            music.get("authorName").or_else(|| music.get("author")),
            1024,
        )?
        .into(),
        duration_seconds,
    }))
}

fn bounded_text(value: Option<&Value>, maximum: usize) -> Result<&str, ImportError> {
    match value {
        None | Some(Value::Null) => Ok(""),
        Some(Value::String(value)) if value.len() <= maximum && !value.contains('\0') => Ok(value),
        _ => Err(invalid_photo()),
    }
}

fn invalid_photo() -> ImportError {
    ImportError::Unavailable("TikTok zwrócił nieprawidłowe dane karuzeli zdjęć.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Synthetic data follows the observed public web schema. This deterministic
    // test is not a live-service check; examples/photo_probe performs that check.
    fn item() -> Value {
        json!({
            "imagePost":{"title":"Tytuł 🌍","images":[
                {"imageURL":{"urlList":["https://p16.tiktokcdn.com/one.webp?sig=a%2Fb%2Bc&x=1&x=2"]},
                 "downloadImage":{"urlList":["https://p19.tiktokcdn-eu.com/one.jpeg?sig=abc%3D"]},
                 "imageWidth":750,"imageHeight":1000},
                {"imageURL":{"urlList":["https://p16.tiktokcdn.com/two.png"]}}
            ]},
            "music":{"playUrl":"https://v45.tiktokcdn-eu.com/audio/?mime_type=audio_mpeg&sig=x%2Fy",
                     "title":"Dźwięk","authorName":"Autor","duration":29}
        })
    }

    #[test]
    fn carousel_retains_order_signatures_dimensions_and_music() {
        let parsed = parse_image_post(&item()).unwrap().unwrap();
        assert_eq!(parsed.title, "Tytuł 🌍");
        assert_eq!(parsed.images.len(), 2);
        assert_eq!(parsed.images[0].width, Some(750));
        assert_eq!(parsed.images[0].height, Some(1000));
        assert_eq!(parsed.images[1].width, None);
        assert_eq!(
            parsed.images[0].urls,
            [
                "https://p19.tiktokcdn-eu.com/one.jpeg?sig=abc%3D",
                "https://p16.tiktokcdn.com/one.webp?sig=a%2Fb%2Bc&x=1&x=2"
            ]
        );
        let music = parsed.music.unwrap();
        assert_eq!(music.author, "Autor");
        assert_eq!(music.duration_seconds, Some(29));
        assert_eq!(
            music.url.as_deref(),
            Some("https://v45.tiktokcdn-eu.com/audio/?mime_type=audio_mpeg&sig=x%2Fy")
        );
    }

    #[test]
    fn malformed_or_untrusted_carousels_are_not_empty_successes() {
        assert!(parse_image_post(&json!({"video":{}})).unwrap().is_none());
        for value in [json!({}), json!({"images":[]}), json!({"images":[{}]})] {
            assert!(parse_image_post(&json!({"imagePost":value})).is_err());
        }
        for url in [
            "https://p16.tiktokcdn.com.evil.test/a.jpg",
            "http://p16.tiktokcdn.com/a.jpg",
            "https://p16.tiktokcdn.com:8443/a.jpg",
            "https://user@p16.tiktokcdn.com/a.jpg",
        ] {
            let mut value = item();
            value["imagePost"]["images"][0]["imageURL"]["urlList"][0] = json!(url);
            assert!(parse_image_post(&value).is_err());
        }
        let mut value = item();
        value["imagePost"]["images"] = json!(vec![
            value["imagePost"]["images"][0].clone();
            MAX_PHOTOS + 1
        ]);
        assert!(matches!(
            parse_image_post(&value),
            Err(ImportError::TooLarge)
        ));
        let mut value = item();
        value["imagePost"]["images"][0]["imageURL"]["urlList"] = json!(vec![
            "https://p16.tiktokcdn.com/a.jpg";
            MAX_IMAGE_CANDIDATES
                + 1
        ]);
        assert!(matches!(
            parse_image_post(&value),
            Err(ImportError::TooLarge)
        ));
    }
}
