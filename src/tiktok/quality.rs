//! Published H.264 encodings, kept separate from their interchangeable mirrors.
//!
//! A choice names one post and one set of encoding metadata. CDN addresses,
//! signatures and PlayAddr.Uri are deliberately absent from that identity.

use super::ImportError;
use serde_json::Value;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum VideoQuality {
    #[default]
    Auto,
    Variant(String),
}

impl VideoQuality {
    /// Resolve an explicit choice against this post's current metadata. A
    /// disappeared encoding is an error; it must never silently become Auto.
    pub fn selected_variant<'a>(
        &self,
        post_id: &str,
        variants: &'a [MediaVariant],
    ) -> Result<Option<&'a MediaVariant>, ImportError> {
        match self {
            Self::Auto => Ok(None),
            Self::Variant(key) => variants
                .iter()
                .find(|variant| {
                    variant.key == *key
                        && variant.post_id == post_id
                        && variant.codec == "h264"
                        && !variant.urls.is_empty()
                })
                .map(Some)
                .ok_or_else(|| {
                    ImportError::Unavailable(
                        "Wybrana jakość nie jest już dostępna dla tego posta. Wybierz inną jakość lub Auto."
                            .into(),
                    )
                }),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaVariant {
    /// Opaque, deterministic key. It includes post_id, never any media URL.
    pub key: String,
    pub post_id: String,
    pub codec: String,
    pub format: Option<String>,
    pub gear_name: Option<String>,
    pub quality_type: Option<u32>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub bitrate_bps: Option<u64>,
    pub fps: Option<u32>,
    pub data_size: Option<u64>,
    /// Exact published mirrors of this encoding, preserving signed queries.
    pub urls: Vec<String>,
}

impl MediaVariant {
    pub fn label(&self) -> String {
        let dimensions = match (self.width, self.height) {
            (Some(width), Some(height)) => format!("{width}×{height}"),
            _ => "H.264".into(),
        };
        match self.bitrate_bps {
            Some(bitrate) => format!("{dimensions} · {:.2} Mb/s", bitrate as f64 / 1_000_000.0),
            None => match &self.gear_name {
                Some(gear) => format!("{dimensions} · {gear}"),
                None => dimensions,
            },
        }
    }

    pub(super) fn from_published(
        post_id: &str,
        record: &Value,
        urls: Vec<String>,
    ) -> Result<Self, ImportError> {
        let address = record.get("PlayAddr").ok_or_else(invalid_metadata)?;
        let format = optional_text(record, "Format", 32)?;
        let gear_name = optional_text(record, "GearName", 128)?;
        let quality_type = optional_u32(record, "QualityType", false)?;
        let width = optional_u32(address, "Width", true)?;
        let height = optional_u32(address, "Height", true)?;
        let bitrate_bps = optional_u64(record, "Bitrate", true)?;
        let fps = optional_u32(record, "BitrateFPS", true)?;
        let data_size = match address.get("DataSize") {
            None | Some(Value::Null) => None,
            Some(Value::String(value)) => {
                let size = (!value.is_empty()
                    && value.len() <= 20
                    && value.bytes().all(|byte| byte.is_ascii_digit()))
                .then(|| value.parse::<u64>().ok())
                .flatten()
                .ok_or_else(invalid_metadata)?;
                (size != 0).then_some(size)
            }
            Some(_) => optional_u64(address, "DataSize", true)?,
        };
        // The versioned tuple is unambiguous without relying on a hash. In
        // observed records Uri is identical for several different bitrates.
        // DataSize is descriptive only: a repackaged file can retain quality.
        let key = serde_json::to_string(&(
            1u8,
            post_id,
            "h264",
            &format,
            &gear_name,
            quality_type,
            width,
            height,
            bitrate_bps,
            fps,
        ))?;
        Ok(Self {
            key,
            post_id: post_id.into(),
            codec: "h264".into(),
            format,
            gear_name,
            quality_type,
            width,
            height,
            bitrate_bps,
            fps,
            data_size,
            urls,
        })
    }
}

fn optional_text(value: &Value, key: &str, limit: usize) -> Result<Option<String>, ImportError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text))
            if !text.is_empty() && text.len() <= limit && !text.chars().any(char::is_control) =>
        {
            Ok(Some(text.clone()))
        }
        _ => Err(invalid_metadata()),
    }
}

fn optional_u64(value: &Value, key: &str, positive: bool) -> Result<Option<u64>, ImportError> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let value = value.as_u64().ok_or_else(invalid_metadata)?;
            Ok((!positive || value != 0).then_some(value))
        }
    }
}

fn optional_u32(value: &Value, key: &str, positive: bool) -> Result<Option<u32>, ImportError> {
    optional_u64(value, key, positive)?
        .map(|value| u32::try_from(value).map_err(|_| invalid_metadata()))
        .transpose()
}

fn invalid_metadata() -> ImportError {
    ImportError::Unavailable("TikTok zwrócił nieprawidłowe dane wariantu jakości.".into())
}
