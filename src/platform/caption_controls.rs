//! Native caption selection and presentation. No caption I/O runs on the UI.

use super::worker_captions::CaptionRequest;
use super::*;
use crate::{
    app::captions::CaptionChoice, captions::CaptionTimeline, tiktok::captions::CaptionTrack,
};

impl Application {
    pub(super) fn published_caption_tracks(&self) -> &[CaptionTrack] {
        self.state
            .current()
            .and_then(|video| self.native_data.metadata.get(&video.id))
            .map_or(&[], |metadata| metadata.caption_tracks.as_slice())
    }

    pub(super) fn can_choose_captions(&self) -> bool {
        self.state
            .current()
            .is_some_and(|video| !matches!(video.source, MediaSource::Photos(_)))
    }

    pub(super) fn choose_captions(&mut self, choice: CaptionChoice) -> Result<()> {
        let Some(video) = self
            .state
            .current()
            .filter(|_| self.can_choose_captions())
            .cloned()
        else {
            self.view.status = "Najpierw wybierz film dla napisów.".into();
            self.dirty = true;
            return Ok(());
        };
        let video_key = crate::app::video_key(&video);
        let request = match &choice {
            CaptionChoice::Local(path) => CaptionRequest::Local {
                video_key: video_key.clone(),
                path: path.clone(),
            },
            CaptionChoice::Published(track) => {
                let Some(metadata) = self
                    .native_data
                    .metadata
                    .get(&video.id)
                    .filter(|metadata| metadata.caption_tracks.contains(track))
                    .cloned()
                else {
                    self.view.status =
                        "Ta ścieżka napisów nie jest już dostępna. Odśwież post.".into();
                    self.dirty = true;
                    return Ok(());
                };
                CaptionRequest::Published {
                    video,
                    metadata,
                    track: track.clone(),
                }
            }
        };
        let request_id = self.worker.captions(request);
        self.captions.begin(&video_key, request_id, choice);
        self.view.status.clone_from(&self.captions.notice);
        self.view.timed_caption.clear();
        self.view_dirty = true;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn open_captions(&mut self) -> Result<()> {
        if !self.can_choose_captions() {
            return Ok(());
        }
        if let Some(path) = dialogs::open_caption_file(self.hwnd)? {
            self.choose_captions(CaptionChoice::Local(path))?;
        }
        Ok(())
    }

    pub(super) fn disable_captions(&mut self) {
        self.worker.cancel_captions();
        self.captions.disable();
        self.view.timed_caption.clear();
        self.view.status.clone_from(&self.captions.notice);
        self.view_dirty = true;
        self.dirty = true;
    }

    pub(super) fn toggle_captions(&mut self) -> Result<()> {
        if self.captions.enabled || self.captions.pending.is_some() {
            self.disable_captions();
        } else if self.captions.enable_loaded() {
            self.view.status.clone_from(&self.captions.notice);
            self.view_dirty = true;
            self.dirty = true;
        } else if let Some(track) = self.published_caption_tracks().first().cloned() {
            self.choose_captions(CaptionChoice::Published(track))?;
        } else {
            self.view.status =
                "Brak opublikowanej ścieżki VTT/SRT. W Ustawieniach możesz otworzyć plik napisów."
                    .into();
            self.dirty = true;
        }
        Ok(())
    }

    pub(super) fn accept_captions(
        &mut self,
        request_id: u64,
        video_key: &str,
        result: std::result::Result<CaptionTimeline, String>,
    ) {
        let matches_current = self
            .state
            .current()
            .is_some_and(|video| crate::app::video_key(video) == video_key);
        if matches_current && self.captions.complete(request_id, video_key, result) {
            self.view.status.clone_from(&self.captions.notice);
            self.view_dirty = true;
            self.dirty = true;
        }
    }

    pub(super) fn refresh_captions(&mut self, seconds: f64) -> bool {
        let mut changed = self.view.captions_enabled != self.captions.enabled
            || self.view.captions_loading != self.captions.pending.is_some();
        self.view.captions_enabled = self.captions.enabled;
        self.view.captions_loading = self.captions.pending.is_some();
        let label = if self.captions.enabled {
            self.captions.label.as_str()
        } else {
            "Wyłączone"
        };
        if self.view.caption_track_label != label {
            changed = true;
            self.view.caption_track_label.clear();
            self.view.caption_track_label.push_str(label);
        }
        if !self.captions.enabled
            || self.captions.pending.is_some()
            || self.captions.timeline.is_none()
        {
            changed |= !self.view.timed_caption.is_empty();
            self.view.timed_caption.clear();
            return changed;
        }
        let ready =
            self.view.has_video && !self.player.is_seeking() && !self.history.waiting_for_seek();
        if ready && seconds.is_finite() && seconds >= 0.0 {
            let text = self.captions.text_at((seconds * 1000.0) as u64);
            if self.view.timed_caption != text {
                changed = true;
                self.view.timed_caption.clear();
                self.view.timed_caption.push_str(text);
            }
        } else {
            changed |= !self.view.timed_caption.is_empty();
            self.view.timed_caption.clear();
        }
        changed
    }
}
