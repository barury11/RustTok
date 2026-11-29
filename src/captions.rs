//! Bounded, plain-text WebVTT/SubRip captions for the native media clock.
//!
//! This is deliberately a text renderer, not an HTML/CSS implementation. Cue
//! positioning, STYLE/REGION blocks, formatting tags and karaoke timestamps do
//! not run code or create resources. Their visible text is rendered by the
//! caller. Files must be UTF-8; a leading UTF-8 BOM and CRLF/CR are accepted.
//!
//! Syntax references: <https://www.w3.org/TR/webvtt1/#syntax> and
//! <https://www.loc.gov/preservation/digital/formats/fdd/fdd000569.shtml>.

use std::fmt;

pub const MAX_CAPTION_BYTES: usize = 512 * 1024;
pub const MAX_CAPTION_CUES: usize = 4096;
pub const MAX_CUE_TEXT_BYTES: usize = 4096;
pub const MAX_DISPLAY_TEXT_BYTES: usize = 8192;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CaptionFormat {
    WebVtt,
    Srt,
}

impl CaptionFormat {
    pub const fn label(self) -> &'static str {
        match self {
            Self::WebVtt => "VTT",
            Self::Srt => "SRT",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptionCue {
    pub start_ms: u64,
    pub end_ms: u64,
    /// Plain text only. An encoded literal `<` remains a literal character;
    /// the caller must pass this to its text renderer, never an HTML parser.
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionError {
    TooLarge,
    InvalidUtf8,
    InvalidHeader,
    InvalidTiming,
    TooManyCues,
    CueTooLong,
    Empty,
}

impl fmt::Display for CaptionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooLarge => "Plik napisów przekracza limit 512 KiB.",
            Self::InvalidUtf8 => "Napisy muszą być zapisane w kodowaniu UTF-8.",
            Self::InvalidHeader => "Plik nie ma poprawnego nagłówka WebVTT.",
            Self::InvalidTiming => "Plik napisów zawiera nieprawidłowy czas lub układ fragmentu.",
            Self::TooManyCues => "Plik napisów przekracza limit 4096 fragmentów.",
            Self::CueTooLong => "Fragment napisów przekracza limit 4 KiB tekstu.",
            Self::Empty => "Plik nie zawiera obsługiwanych fragmentów napisów z tekstem.",
        })
    }
}

impl std::error::Error for CaptionError {}

/// Immutable and shareable. The maximum-end interval index avoids replaying
/// earlier cues after a seek, and correctly retains long overlapping cues.
/// Building the index uses O(n) space; queries prune expired subtrees rather
/// than scanning the entire preceding history. No per-millisecond table is
/// built, so very large valid timestamps cannot increase memory use.
#[derive(Clone, Debug)]
pub struct CaptionTimeline {
    cues: Vec<CaptionCue>,
    max_end: Vec<u64>,
    leaf_base: usize,
    boundaries: Vec<u64>,
}

impl CaptionTimeline {
    fn new(mut cues: Vec<CaptionCue>) -> Self {
        // Stable sorting accepts a misordered local file without changing any
        // cue's timing or reversing simultaneous speakers.
        cues.sort_by_key(|cue| cue.start_ms);
        let leaf_base = cues.len().next_power_of_two();
        let mut max_end = vec![0; leaf_base * 2];
        for (index, cue) in cues.iter().enumerate() {
            max_end[leaf_base + index] = cue.end_ms;
        }
        for index in (1..leaf_base).rev() {
            max_end[index] = max_end[index * 2].max(max_end[index * 2 + 1]);
        }
        let mut boundaries: Vec<_> = cues
            .iter()
            .flat_map(|cue| [cue.start_ms, cue.end_ms])
            .collect();
        boundaries.sort_unstable();
        boundaries.dedup();
        Self {
            cues,
            max_end,
            leaf_base,
            boundaries,
        }
    }

    pub fn cues(&self) -> &[CaptionCue] {
        &self.cues
    }

    pub fn cue_count(&self) -> usize {
        self.cues.len()
    }

    /// The next start/end strictly after this media-clock position. A caller
    /// can reuse text_at(at_ms) until this boundary, unless it seeks backwards
    /// or replaces/disables the track. This also works inside caption gaps.
    pub fn next_change_after(&self, at_ms: u64) -> Option<u64> {
        let next = self
            .boundaries
            .partition_point(|boundary| *boundary <= at_ms);
        self.boundaries.get(next).copied()
    }

    /// Cues use half-open intervals: visible at start_ms, absent at end_ms.
    /// Overlaps are returned in stable start-time order, including after a
    /// backwards seek. At most MAX_CAPTION_CUES references can be returned.
    pub fn active_cues(&self, at_ms: u64) -> Vec<&CaptionCue> {
        let mut result = Vec::new();
        self.for_each_active(at_ms, &mut |cue| {
            result.push(cue);
            true
        });
        result
    }

    /// Join simultaneous captions for the native plain-text overlay. Extreme
    /// overlaps are limited to 8 KiB at a UTF-8 boundary and marked with an
    /// ellipsis; the complete bounded cues remain available through cues().
    pub fn text_at(&self, at_ms: u64) -> String {
        let mut result = String::new();
        self.for_each_active(at_ms, &mut |cue| {
            let separator = usize::from(!result.is_empty());
            if result.len() + separator + cue.text.len() <= MAX_DISPLAY_TEXT_BYTES {
                if separator != 0 {
                    result.push('\n');
                }
                result.push_str(&cue.text);
                return true;
            }
            const ELLIPSIS: &str = "…";
            let limit = MAX_DISPLAY_TEXT_BYTES - ELLIPSIS.len();
            truncate_utf8(&mut result, limit);
            if !result.is_empty() && result.len() < limit {
                result.push('\n');
            }
            let remaining = limit - result.len();
            let mut count = remaining.min(cue.text.len());
            while !cue.text.is_char_boundary(count) {
                count -= 1;
            }
            result.push_str(&cue.text[..count]);
            result.push_str(ELLIPSIS);
            false
        });
        result
    }

    fn for_each_active<'a>(&'a self, at_ms: u64, visit: &mut impl FnMut(&'a CaptionCue) -> bool) {
        let started = self.cues.partition_point(|cue| cue.start_ms <= at_ms);
        self.visit_active(1, (0, self.leaf_base), started, at_ms, visit);
    }

    fn visit_active<'a>(
        &'a self,
        node: usize,
        span: (usize, usize),
        started: usize,
        at_ms: u64,
        visit: &mut impl FnMut(&'a CaptionCue) -> bool,
    ) -> bool {
        let (left, right) = span;
        if left >= started || self.max_end[node] <= at_ms {
            return true;
        }
        if right - left == 1 {
            return visit(&self.cues[left]);
        }
        let middle = left + (right - left) / 2;
        self.visit_active(node * 2, (left, middle), started, at_ms, visit)
            && self.visit_active(node * 2 + 1, (middle, right), started, at_ms, visit)
    }
}

fn truncate_utf8(text: &mut String, limit: usize) {
    if text.len() > limit {
        let mut end = limit;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    }
}

/// Parse the declared format without format guessing, lossy decoding, network
/// requests or script execution. A malformed cue fails the file as a whole;
/// it cannot silently change timing or turn an error page into captions.
pub fn parse(bytes: &[u8], format: CaptionFormat) -> Result<CaptionTimeline, CaptionError> {
    if bytes.len() > MAX_CAPTION_BYTES {
        return Err(CaptionError::TooLarge);
    }
    let text = std::str::from_utf8(bytes).map_err(|_| CaptionError::InvalidUtf8)?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines = normalized.split('\n').peekable();

    if format == CaptionFormat::WebVtt {
        let header = lines.next().ok_or(CaptionError::InvalidHeader)?;
        let suffix = header
            .strip_prefix("WEBVTT")
            .ok_or(CaptionError::InvalidHeader)?;
        if (!suffix.is_empty() && !suffix.starts_with([' ', '\t'])) || header.contains("-->") {
            return Err(CaptionError::InvalidHeader);
        }
        // WebVTT's header ends at a blank line. In particular, do not consume
        // a missing-separator first cue as harmless header metadata.
        for line in lines.by_ref() {
            if line.trim().is_empty() {
                break;
            }
            if line.contains("-->") {
                return Err(CaptionError::InvalidHeader);
            }
        }
    }

    let mut cues = Vec::new();
    let mut parsed_count = 0;
    while let Some(first) = lines.find(|line| !line.trim().is_empty()) {
        if format == CaptionFormat::WebVtt && is_metadata_block(first) {
            for line in lines.by_ref() {
                if line.trim().is_empty() {
                    break;
                }
            }
            continue;
        }
        parsed_count += 1;
        if parsed_count > MAX_CAPTION_CUES {
            return Err(CaptionError::TooManyCues);
        }
        let timing = if first.contains("-->") {
            first
        } else {
            if format == CaptionFormat::Srt
                && !first.trim().bytes().all(|byte| byte.is_ascii_digit())
            {
                return Err(CaptionError::InvalidTiming);
            }
            lines.next().ok_or(CaptionError::InvalidTiming)?
        };
        let (start_ms, end_ms) = parse_timing(timing, format)?;
        let mut raw = String::new();
        while let Some(line) = lines.peek() {
            if line.trim().is_empty() {
                lines.next();
                break;
            }
            let separator = usize::from(!raw.is_empty());
            if raw.len() + separator + line.len() > MAX_CUE_TEXT_BYTES {
                return Err(CaptionError::CueTooLong);
            }
            if separator != 0 {
                raw.push('\n');
            }
            raw.push_str(lines.next().expect("peeked line"));
        }
        let text = plain_text(&raw)?;
        if !text.is_empty() {
            cues.push(CaptionCue {
                start_ms,
                end_ms,
                text,
            });
        }
    }
    if cues.is_empty() {
        return Err(CaptionError::Empty);
    }
    Ok(CaptionTimeline::new(cues))
}

fn is_metadata_block(line: &str) -> bool {
    let line = line.trim_end_matches([' ', '\t']);
    matches!(line, "STYLE" | "REGION" | "NOTE")
        || line
            .strip_prefix("NOTE")
            .is_some_and(|suffix| suffix.starts_with([' ', '\t']))
}

fn parse_timing(line: &str, format: CaptionFormat) -> Result<(u64, u64), CaptionError> {
    if line
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        return Err(CaptionError::InvalidTiming);
    }
    let mut fields = line.split([' ', '\t']).filter(|field| !field.is_empty());
    let start = fields.next().ok_or(CaptionError::InvalidTiming)?;
    if fields.next() != Some("-->") {
        return Err(CaptionError::InvalidTiming);
    }
    let end = fields.next().ok_or(CaptionError::InvalidTiming)?;
    if fields.any(|field| format == CaptionFormat::Srt || field.contains("-->")) {
        return Err(CaptionError::InvalidTiming);
    }
    let start_ms = timestamp(start, format).ok_or(CaptionError::InvalidTiming)?;
    let end_ms = timestamp(end, format).ok_or(CaptionError::InvalidTiming)?;
    if end_ms <= start_ms {
        return Err(CaptionError::InvalidTiming);
    }
    Ok((start_ms, end_ms))
}

fn timestamp(value: &str, format: CaptionFormat) -> Option<u64> {
    let separator = match format {
        CaptionFormat::WebVtt => '.',
        CaptionFormat::Srt => ',',
    };
    let (whole, millis) = value.split_once(separator)?;
    let millis = digits(millis, 3)?;
    let mut parts = whole.split(':');
    let first = parts.next()?;
    let second = parts.next()?;
    let third = parts.next();
    if parts.next().is_some() {
        return None;
    }
    let (hours, minutes, seconds) = match third {
        Some(seconds) => {
            if first.len() < 2 || !first.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            (
                first.parse::<u64>().ok()?,
                digits(second, 2)?,
                digits(seconds, 2)?,
            )
        }
        None if format == CaptionFormat::WebVtt => (0, digits(first, 2)?, digits(second, 2)?),
        None => return None,
    };
    if minutes >= 60 || seconds >= 60 {
        return None;
    }
    hours
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?
        .checked_add(seconds)?
        .checked_mul(1000)?
        .checked_add(millis)
}

fn digits(value: &str, length: usize) -> Option<u64> {
    (value.len() == length && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

/// A single linear pass. Tag contents are discarded, named/numeric entities
/// are decoded once, and unrecognised entities remain literal text. This is
/// intentionally not a browser DOM or the complete HTML entity vocabulary.
fn plain_text(raw: &str) -> Result<String, CaptionError> {
    let mut result = String::with_capacity(raw.len());
    let mut position = 0;
    let mut tag_start = None;
    while position < raw.len() {
        let character = raw[position..].chars().next().expect("character boundary");
        if let Some(start) = tag_start {
            if character == '>' {
                let tag = raw[start..position].trim();
                if tag.eq_ignore_ascii_case("br") || tag.eq_ignore_ascii_case("br/") {
                    result.push('\n');
                }
                tag_start = None;
            }
            position += character.len_utf8();
            continue;
        }
        if character == '<' {
            tag_start = Some(position + 1);
            position += 1;
            continue;
        }
        if character == '&' {
            // The bounded look-ahead prevents repeated unterminated '&' from
            // turning entity parsing into a quadratic search.
            if let Some(length) = raw.as_bytes()[position + 1..]
                .iter()
                .take(32)
                .position(|byte| *byte == b';')
            {
                let entity = &raw[position + 1..position + 1 + length];
                if let Some(decoded) = entity_character(entity) {
                    push_plain_character(&mut result, decoded);
                    position += length + 2;
                    continue;
                }
            }
        }
        push_plain_character(&mut result, character);
        position += character.len_utf8();
    }
    if result.len() > MAX_CUE_TEXT_BYTES {
        return Err(CaptionError::CueTooLong);
    }
    Ok(result.trim_matches([' ', '\t', '\n']).to_owned())
}

fn push_plain_character(text: &mut String, character: char) {
    if (character.is_control() && character != '\n' && character != '\t')
        || matches!(character, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
    {
        return;
    }
    text.push(character);
}

fn entity_character(entity: &str) -> Option<char> {
    match entity {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "nbsp" => Some('\u{a0}'),
        "lrm" => Some('\u{200e}'),
        "rlm" => Some('\u{200f}'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        _ => {
            let value = entity.strip_prefix('#')?;
            let number = if let Some(hex) = value.strip_prefix(['x', 'X']) {
                if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                    return None;
                }
                u32::from_str_radix(hex, 16).ok()?
            } else {
                if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                value.parse().ok()?
            };
            char::from_u32(number)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // These are synthetic format fixtures, not observed TikTok transcripts.
    fn vtt(body: &str) -> Result<CaptionTimeline, CaptionError> {
        parse(
            format!("WEBVTT\n\n{body}").as_bytes(),
            CaptionFormat::WebVtt,
        )
    }

    #[test]
    fn vtt_accepts_bom_crlf_metadata_and_plain_multiline_text() {
        let input = "\u{feff}WEBVTT native fixture\r\nKind: captions\r\n\r\n\
            NOTE no rendering of comments\r\nignored\r\n\r\n\
            STYLE\r\n::cue { background-image: url(https://example.invalid); }\r\n\r\n\
            REGION\r\nid:ignored\r\n\r\n\
            first\r\n00:01.000 --> 00:03.500 align:start position:10%\r\n\
            <v Speaker><b>Zażółć</b> &amp; &#x1f642;\r\nDruga linia.\r\n";
        let timeline = parse(input.as_bytes(), CaptionFormat::WebVtt).unwrap();
        assert_eq!(timeline.cue_count(), 1);
        assert_eq!(timeline.text_at(1000), "Zażółć & 🙂\nDruga linia.");
        assert!(timeline.text_at(3500).is_empty());
    }

    #[test]
    fn srt_accepts_numbered_cues_utf8_and_bare_cr() {
        let input = "\u{feff}1\r00:00:01,250 --> 00:00:03,000\r<i>日本語</i>\r\r\
            2\r01:02:03,004 --> 01:02:04,005\rDalszy tekst\r";
        let timeline = parse(input.as_bytes(), CaptionFormat::Srt).unwrap();
        assert_eq!(timeline.cues()[0].start_ms, 1250);
        assert_eq!(timeline.text_at(1250), "日本語");
        assert_eq!(timeline.cues()[1].start_ms, 3_723_004);
    }

    #[test]
    fn overlapping_cues_gaps_boundaries_and_backward_seeks_are_exact() {
        let timeline = vtt("00:01.000 --> 00:10.000\nLong\n\n\
            00:02.000 --> 00:03.000\nShort\n\n\
            00:02.000 --> 00:04.000\nSecond speaker\n\n\
            00:12.000 --> 00:13.000\nLater\n")
        .unwrap();
        for (at, expected) in [
            (0, ""),
            (1000, "Long"),
            (2000, "Long\nShort\nSecond speaker"),
            (3000, "Long\nSecond speaker"),
            (4000, "Long"),
            (10000, ""),
            (12000, "Later"),
            (13000, ""),
            (2500, "Long\nShort\nSecond speaker"),
            (500, ""),
            (9000, "Long"),
        ] {
            assert_eq!(timeline.text_at(at), expected, "at {at}");
        }
    }

    #[test]
    fn misordered_file_is_sorted_without_reversing_simultaneous_cues() {
        let timeline = vtt("00:05.000 --> 00:08.000\nLast\n\n\
            00:01.000 --> 00:03.000\nFirst\n\n\
            00:01.000 --> 00:03.000\nSecond\n")
        .unwrap();
        assert_eq!(timeline.text_at(2000), "First\nSecond");
        assert_eq!(timeline.text_at(6000), "Last");
    }

    #[test]
    fn next_change_uses_all_overlapping_boundaries_and_handles_gaps_and_seeks() {
        let timeline = vtt("00:01.000 --> 00:10.000\nLong\n\n\
            00:02.000 --> 00:03.000\nShort\n\n\
            00:02.000 --> 00:04.000\nOther\n\n\
            00:12.000 --> 00:13.000\nLater\n")
        .unwrap();
        for (at, next) in [
            (0, Some(1000)),
            (1000, Some(2000)),
            (2000, Some(3000)),
            (3500, Some(4000)),
            (4000, Some(10000)),
            (10000, Some(12000)),
            (12500, Some(13000)),
            (13000, None),
            (u64::MAX, None),
            (100, Some(1000)),
        ] {
            assert_eq!(timeline.next_change_after(at), next, "at {at}");
        }
    }

    #[test]
    fn markup_entities_and_controls_never_create_an_html_surface() {
        let timeline = vtt("00:00.000 --> 00:03.000\n\
            <c.green>Hello</c><00:01.000> <script>literal()</script><br/>\
            &lt;b&gt; &amp;lt; &#65; &#x42; &#8238;\u{202e}\0\
            &unknown; &broken")
        .unwrap();
        assert_eq!(
            timeline.text_at(0),
            "Hello literal()\n<b> &lt; A B &unknown; &broken"
        );
    }

    #[test]
    fn incomplete_tags_and_invalid_numeric_entities_remain_bounded() {
        let timeline =
            vtt("00:00.000 --> 00:03.000\nText &#x110000; &#xD800; <unfinished").unwrap();
        assert_eq!(timeline.text_at(0), "Text &#x110000; &#xD800;");
        let repeated = format!(
            "00:00.000 --> 00:03.000\n{}",
            "&".repeat(MAX_CUE_TEXT_BYTES)
        );
        assert_eq!(vtt(&repeated).unwrap().text_at(0).len(), MAX_CUE_TEXT_BYTES);
    }

    #[test]
    fn malformed_times_and_missing_header_separator_fail() {
        for timing in [
            "00:60.000 --> 00:61.000",
            "60:00.000 --> 60:01.000",
            "00:01.000 --> 00:01.000",
            "00:02.000 --> 00:01.000",
            "-1:00.000 --> 00:01.000",
            "00:00.0 --> 00:01.000",
            "0:00.000 --> 00:01.000",
            "00:00,000 --> 00:01,000",
            "00:00.000-->00:01.000",
            "18446744073709551615:00:00.000 --> 99:00:00.000",
            "00:00.000 --> 00:01.000 --> 00:02.000",
        ] {
            assert_eq!(
                vtt(&format!("{timing}\nText")).unwrap_err(),
                CaptionError::InvalidTiming
            );
        }
        assert_eq!(
            parse(
                b"WEBVTT\n00:00.000 --> 00:01.000\nText",
                CaptionFormat::WebVtt
            )
            .unwrap_err(),
            CaptionError::InvalidHeader
        );
        assert_eq!(
            parse(b"WEBVTTx\n\n", CaptionFormat::WebVtt).unwrap_err(),
            CaptionError::InvalidHeader
        );
        assert!(
            parse(
                b"1\n00:00:00.000 --> 00:00:01.000\nText",
                CaptionFormat::Srt
            )
            .is_err()
        );
    }

    #[test]
    fn pages_invalid_utf8_and_over_limit_documents_are_rejected() {
        assert_eq!(
            parse(b"<html>verification</html>", CaptionFormat::WebVtt).unwrap_err(),
            CaptionError::InvalidHeader
        );
        assert_eq!(
            parse(b"{\"error\":1}", CaptionFormat::Srt).unwrap_err(),
            CaptionError::InvalidTiming
        );
        assert_eq!(
            parse(&[0xff, 0xfe], CaptionFormat::Srt).unwrap_err(),
            CaptionError::InvalidUtf8
        );
        assert_eq!(
            parse(&vec![b'a'; MAX_CAPTION_BYTES + 1], CaptionFormat::WebVtt).unwrap_err(),
            CaptionError::TooLarge
        );
    }

    #[test]
    fn raw_text_limit_applies_even_to_discarded_markup() {
        let body = format!(
            "00:00.000 --> 00:01.000\n<{}>",
            "a".repeat(MAX_CUE_TEXT_BYTES)
        );
        assert_eq!(vtt(&body).unwrap_err(), CaptionError::CueTooLong);
        assert_eq!(
            vtt("00:00.000 --> 00:01.000\n<i></i>").unwrap_err(),
            CaptionError::Empty
        );
    }

    #[test]
    fn cue_limit_cannot_be_bypassed_with_empty_visible_text() {
        let body = "00:00.000 --> 00:01.000\n<i></i>\n\n".repeat(MAX_CAPTION_CUES + 1);
        assert_eq!(vtt(&body).unwrap_err(), CaptionError::TooManyCues);
    }

    #[test]
    fn interval_index_matches_brute_force_for_long_overlaps_and_seeks() {
        let mut cues = Vec::new();
        for index in 0..MAX_CAPTION_CUES {
            let start_ms = (index as u64 * 37) % 20_000;
            cues.push(CaptionCue {
                start_ms,
                end_ms: start_ms + if index % 13 == 0 { 40_000 } else { 251 },
                text: index.to_string(),
            });
        }
        let timeline = CaptionTimeline::new(cues);
        for index in 0..300 {
            let at = (index * 7919) % 65_000;
            let expected: Vec<_> = timeline
                .cues()
                .iter()
                .filter(|cue| cue.start_ms <= at && at < cue.end_ms)
                .collect();
            assert_eq!(timeline.active_cues(at), expected);
        }
    }

    #[test]
    fn extreme_overlap_display_is_utf8_bounded_without_losing_stored_cues() {
        let cue = format!("00:00.000 --> 00:02.000\n{}\n\n", "🙂".repeat(1024));
        let timeline = vtt(&cue.repeat(3)).unwrap();
        let text = timeline.text_at(1000);
        assert!(text.len() <= MAX_DISPLAY_TEXT_BYTES);
        assert!(text.ends_with('…'));
        assert_eq!(timeline.active_cues(1000).len(), 3);
        assert_eq!(timeline.cues()[2].text.len(), 4096);
    }
}
