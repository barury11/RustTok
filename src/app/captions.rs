//! One selected text track, tied to a stable post and a cancellable request.

use std::path::PathBuf;

use crate::{captions::CaptionTimeline, tiktok::captions::CaptionTrack};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CaptionChoice {
    Local(PathBuf),
    Published(CaptionTrack),
}

impl CaptionChoice {
    pub fn label(&self) -> String {
        match self {
            Self::Local(path) => path
                .file_name()
                .map(|name| {
                    name.to_string_lossy()
                        .chars()
                        .filter(|character| !character.is_control())
                        .take(128)
                        .collect()
                })
                .unwrap_or_else(|| "Plik napisów".into()),
            Self::Published(track) => track.language.clone(),
        }
    }
}

#[derive(Default)]
pub struct CaptionState {
    pub post_key: Option<String>,
    pub choice: Option<CaptionChoice>,
    pub label: String,
    pub timeline: Option<CaptionTimeline>,
    pub enabled: bool,
    pub pending: Option<u64>,
    pub notice: String,
    text: String,
    cached_from: Option<u64>,
    cached_until: Option<u64>,
}

impl CaptionState {
    /// A quality switch retains loaded text because the stable post is the
    /// same. A different post cannot inherit its predecessor's track or cues.
    pub fn select_post(&mut self, key: Option<&str>) -> bool {
        if self.post_key.as_deref() == key {
            return false;
        }
        *self = Self {
            post_key: key.map(str::to_owned),
            ..Self::default()
        };
        true
    }

    pub fn begin(&mut self, key: &str, request_id: u64, choice: CaptionChoice) {
        self.select_post(Some(key));
        self.label = choice.label();
        self.choice = Some(choice);
        self.timeline = None;
        self.enabled = true;
        self.pending = Some(request_id);
        self.notice = "Wczytywanie napisów…".into();
        self.invalidate_text();
    }

    /// Returns false for a completion from an older track, another post, an
    /// explicit cancellation, or a result delivered after captions were off.
    pub fn complete(
        &mut self,
        request_id: u64,
        key: &str,
        result: Result<CaptionTimeline, String>,
    ) -> bool {
        if self.pending != Some(request_id) || self.post_key.as_deref() != Some(key) {
            return false;
        }
        self.pending = None;
        match result {
            Ok(timeline) => {
                self.notice = format!("Napisy gotowe: {} fragmentów.", timeline.cue_count());
                self.timeline = Some(timeline);
                self.enabled = true;
            }
            Err(message) => {
                self.timeline = None;
                self.enabled = false;
                self.notice = format!("Nie można wczytać napisów: {message}");
            }
        }
        self.invalidate_text();
        true
    }

    pub fn disable(&mut self) {
        self.pending = None;
        self.enabled = false;
        self.notice = "Napisy wyłączone.".into();
        self.invalidate_text();
    }

    pub fn enable_loaded(&mut self) -> bool {
        if self.timeline.is_none() || self.pending.is_some() {
            return false;
        }
        self.enabled = true;
        self.notice = "Napisy włączone.".into();
        self.invalidate_text();
        true
    }

    pub fn invalidate_text(&mut self) {
        self.text.clear();
        self.cached_from = None;
        self.cached_until = None;
    }

    /// Caption changes use the media clock, including seek, rate and pause.
    /// No cue scan, text concatenation or allocation is repeated between cue
    /// boundaries. Moving backwards invalidates the half-open cached interval.
    pub fn text_at(&mut self, milliseconds: u64) -> &str {
        if !self.enabled || self.pending.is_some() {
            return "";
        }
        let Some(timeline) = &self.timeline else {
            return "";
        };
        let cached = self.cached_from.is_some_and(|from| milliseconds >= from)
            && self.cached_until.is_none_or(|until| milliseconds < until);
        if !cached {
            self.text = timeline.text_at(milliseconds);
            self.cached_from = Some(milliseconds);
            self.cached_until = timeline.next_change_after(milliseconds);
        }
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::captions::{CaptionFormat, parse};

    fn timeline() -> CaptionTimeline {
        parse(
            b"WEBVTT\n\n00:00.100 --> 00:01.000\nFirst\n\n00:02.000 --> 00:03.000\nSecond\n",
            CaptionFormat::WebVtt,
        )
        .unwrap()
    }

    fn choice() -> CaptionChoice {
        CaptionChoice::Local(PathBuf::from("synthetic.vtt"))
    }

    #[test]
    fn old_requests_and_other_posts_cannot_replace_current_text() {
        let mut state = CaptionState::default();
        state.begin("post-one", 1, choice());
        state.begin("post-one", 2, choice());
        assert!(!state.complete(1, "post-one", Ok(timeline())));
        assert!(!state.complete(2, "post-two", Ok(timeline())));
        assert_eq!(state.pending, Some(2));
        assert!(state.complete(2, "post-one", Ok(timeline())));
        assert_eq!(state.text_at(500), "First");
        assert!(state.select_post(Some("post-two")));
        assert_eq!(state.text_at(500), "");
        assert!(state.timeline.is_none());
    }

    #[test]
    fn disable_cancels_pending_but_loaded_text_survives_same_post_quality_switch() {
        let mut state = CaptionState::default();
        state.begin("post", 1, choice());
        state.disable();
        assert!(!state.complete(1, "post", Ok(timeline())));
        state.begin("post", 2, choice());
        assert!(state.complete(2, "post", Ok(timeline())));
        assert!(!state.select_post(Some("post")));
        assert_eq!(state.text_at(500), "First");
        state.disable();
        assert_eq!(state.text_at(500), "");
        assert!(state.enable_loaded());
        assert_eq!(state.text_at(500), "First");
    }

    #[test]
    fn caption_cache_handles_gaps_exact_boundaries_and_backward_seek() {
        let mut state = CaptionState::default();
        state.begin("post", 1, choice());
        state.complete(1, "post", Ok(timeline()));
        for (time, expected) in [
            (0, ""),
            (100, "First"),
            (999, "First"),
            (1000, ""),
            (1999, ""),
            (2000, "Second"),
            (3000, ""),
            (500, "First"),
            (0, ""),
        ] {
            assert_eq!(state.text_at(time), expected, "clock={time}");
        }
    }
}
