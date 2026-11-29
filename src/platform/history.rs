//! Runtime observation and bounded resume for the local library. Imports and
//! downloads are not history entries; only an actual visible Present is.

use super::*;
use crate::app::{HistoryEntry, LibraryView, video_key};
use crate::tiktok::Video;

struct PendingResume {
    key: String,
    seconds: Option<f64>,
    photo_index: Option<usize>,
    target: Option<f64>,
    seeked: bool,
}

pub(super) struct HistoryRuntime {
    presented_key: Option<String>,
    presented_photo_index: Option<usize>,
    pending: Option<PendingResume>,
    last_checkpoint: Instant,
    pub resumed_target: Option<f64>,
    pub resumed_time: Option<f64>,
    pub smoke: ResumeSmoke,
}

#[derive(Default)]
pub(super) struct ResumeSmoke {
    pub initial_history_empty: Option<bool>,
    pub saved_seconds: Option<f64>,
    pub round_trip_verified: bool,
    pub first_present_seconds: Option<f64>,
    pub frames_after_resume: u64,
    pub complete: bool,
    saved_key: Option<String>,
    waiting_generation: Option<u64>,
}

impl Default for HistoryRuntime {
    fn default() -> Self {
        Self {
            presented_key: None,
            presented_photo_index: None,
            pending: None,
            last_checkpoint: Instant::now(),
            resumed_target: None,
            resumed_time: None,
            smoke: ResumeSmoke::default(),
        }
    }
}

impl HistoryRuntime {
    pub fn reset_selection(&mut self) {
        self.presented_key = None;
        self.presented_photo_index = None;
        self.pending = None;
        self.resumed_target = None;
        self.resumed_time = None;
    }

    pub fn waiting_for_seek(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.seconds.is_some())
    }

    pub fn photo_index(&self, count: usize) -> Option<usize> {
        self.pending
            .as_ref()
            .and_then(|pending| pending.photo_index)
            .filter(|_| count > 0)
            .map(|index| index.min(count - 1))
    }

    pub fn photo_selected(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.photo_index = None;
        }
    }

    pub fn cancel_seek(&mut self) {
        if let Some(pending) = &mut self.pending {
            pending.seconds = None;
        }
    }
}

pub(super) fn resume_label(entry: Option<&HistoryEntry>) -> String {
    let Some(entry) = entry else {
        return String::new();
    };
    if let Some(index) = entry.photo_index {
        format!("Zdjęcie {}", index + 1)
    } else if let Some(seconds) = entry.position_seconds {
        format!("Wznów {}", crate::ui::format_time(seconds))
    } else {
        "Oglądano".into()
    }
}

fn bounded_seconds(position: f64, duration: f64) -> Option<f64> {
    if !position.is_finite()
        || position <= 0.0
        || !duration.is_finite()
        || duration <= 0.25
        || position >= duration - 0.25
    {
        return None;
    }
    Some(position)
}

impl Application {
    pub(super) fn queue_session(&mut self) -> Result<()> {
        self.session_save_generation = self
            .session_writer
            .queue(&self.state.session)
            .map_err(fail)?;
        Ok(())
    }

    pub(super) fn begin_history_selection(&mut self, video: &Video) {
        let key = video_key(video);
        if let Some(entry) = self.state.session.history_entry(&key) {
            self.history.pending = Some(PendingResume {
                key,
                seconds: entry.position_seconds,
                photo_index: entry.photo_index,
                target: None,
                seeked: false,
            });
        }
    }

    pub(super) fn apply_pending_resume(&mut self) -> Result<()> {
        if !self.active_source || !self.player.is_ready() {
            return Ok(());
        }
        let Some(pending) = &mut self.history.pending else {
            return Ok(());
        };
        let Some(saved) = pending.seconds else {
            return Ok(());
        };
        if self
            .state
            .current()
            .is_none_or(|video| video_key(video) != pending.key)
        {
            pending.seconds = None;
            return Ok(());
        }
        if pending.target.is_none() {
            let Some(target) = bounded_seconds(saved, self.player.duration()) else {
                pending.seconds = None;
                self.view.status = "Poprzednia pozycja nie mieści się przed końcem materiału; odtwarzanie od początku.".into();
                return Ok(());
            };
            self.player.seek(target)?;
            pending.target = Some(target);
            pending.seeked = false;
            self.view.status = format!("Wznawianie od {}…", crate::ui::format_time(target));
            self.dirty = true;
            self.update_timer();
        }
        Ok(())
    }

    pub(super) fn observe_resume_seeked(&mut self) {
        if let Some(pending) = &mut self.history.pending
            && let Some(target) = pending.target
            && self.active_source
            && !self.player.is_seeking()
            && self.player.current_time() + 0.1 >= target
        {
            pending.seeked = true;
            if self.view.photo.is_some() {
                self.finish_resume();
            }
            self.dirty = true;
        }
    }

    pub(super) fn observe_resume_frame(&mut self) {
        if self
            .history
            .pending
            .as_ref()
            .is_some_and(|pending| pending.seeked)
            && !self.player.is_seeking()
        {
            self.finish_resume();
        }
    }

    fn finish_resume(&mut self) {
        if let Some(pending) = &mut self.history.pending
            && pending.seconds.take().is_some()
        {
            self.history.resumed_target = pending.target;
            self.history.resumed_time = Some(self.player.current_time());
            self.view.status = format!(
                "Wznowiono od {}.",
                crate::ui::format_time(self.player.current_time())
            );
            self.view.is_loading = false;
            self.view_dirty = true;
            self.dirty = true;
        }
    }

    fn observed_position(&self) -> Option<f64> {
        if self.active_source && self.player.is_ready() && !self.history.waiting_for_seek() {
            bounded_seconds(self.player.current_time(), self.player.duration())
        } else {
            self.history
                .presented_key
                .as_ref()
                .and_then(|key| self.state.session.history_entry(key))
                .and_then(|entry| entry.position_seconds)
        }
    }

    pub(super) fn record_history_after_present(&mut self) -> Result<()> {
        if self.renderer.is_occluded()
            || self.minimized
            || !(self.view.has_video || self.view.photo.as_ref().is_some_and(|photo| photo.ready))
        {
            return Ok(());
        }
        let photo_index = self.view.photo.as_ref().map(|photo| photo.index);
        if self.history.presented_key.is_some() && self.history.presented_photo_index == photo_index
        {
            // Selection changes invalidate this observation in reset_selection.
            // Progress has its own ten-second checkpoint: video frames do not
            // repeatedly allocate the same URL/key or scan the history list.
            return Ok(());
        }
        let Some(key) = self.state.current().map(video_key) else {
            return Ok(());
        };
        if self.options.smoke_resume && self.history.smoke.initial_history_empty.is_none() {
            self.history.smoke.initial_history_empty = Some(self.state.session.history.is_empty());
        }
        let position = self.observed_position();
        let changed = if self.history.presented_key.as_ref() != Some(&key) {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |duration| {
                    duration.as_millis().min(u128::from(u64::MAX)) as u64
                });
            let changed = self
                .state
                .session
                .record_presented(&key, now, position, photo_index);
            if changed {
                self.history.presented_key = Some(key.clone());
            }
            changed
        } else if photo_index != self.history.presented_photo_index {
            self.state
                .session
                .update_resume(&key, position, photo_index)
        } else {
            false
        };
        self.history.presented_photo_index = photo_index;
        if changed {
            self.history.last_checkpoint = Instant::now();
            self.queue_session()?;
            self.view_dirty = true;
            self.dirty = true;
        }
        Ok(())
    }

    pub(super) fn remember_history_progress(&mut self, force: bool) -> Result<()> {
        if self.history.waiting_for_seek()
            || (!force && self.history.last_checkpoint.elapsed() < Duration::from_secs(10))
        {
            return Ok(());
        }
        self.history.last_checkpoint = Instant::now();
        let Some(key) = self.history.presented_key.clone() else {
            return Ok(());
        };
        let position = self.observed_position();
        if self
            .state
            .session
            .update_resume(&key, position, self.history.presented_photo_index)
        {
            self.queue_session()?;
        }
        Ok(())
    }

    pub(super) fn local_view(&self) -> LibraryView {
        if self.state.history_only {
            LibraryView::History
        } else if self.state.bookmarks_only {
            LibraryView::Saved
        } else {
            LibraryView::All
        }
    }

    pub(super) fn search_library(&mut self) -> Result<()> {
        let initial = self.state.local_filter.query().to_owned();
        if let Some(query) = dialogs::search_library(self.hwnd, &initial)? {
            self.state.set_local_filter(&query);
            let scope = if self.state.result_keys.is_none() {
                self.local_view()
            } else {
                LibraryView::All
            };
            self.show_library(scope)?;
        }
        Ok(())
    }

    pub(super) fn handle_session_saved(&mut self) -> Result<()> {
        while let Some(completion) = self.session_writer.take_completion() {
            if self.options.smoke_resume
                && self.history.smoke.waiting_generation == Some(completion.generation)
            {
                completion.result.map_err(fail)?;
                self.smoke_stage = "resume_dpapi_round_trip";
                let restored = storage::load(&self.data_root).map_err(fail)?;
                let key = self
                    .history
                    .smoke
                    .saved_key
                    .as_deref()
                    .ok_or_else(|| fail("Brak tożsamości testowanego materiału."))?;
                let saved = self
                    .history
                    .smoke
                    .saved_seconds
                    .ok_or_else(|| fail("Brak zapisanej pozycji testu."))?;
                let entry = restored
                    .history_entry(key)
                    .ok_or_else(|| fail("DPAPI nie odtworzyło obejrzanego wpisu."))?;
                if entry
                    .position_seconds
                    .is_none_or(|seconds| (seconds - saved).abs() > 0.001)
                    || restored.history.len() != 1
                    || entry.watched_at_unix_ms == 0
                {
                    return Err(fail(
                        "Odczytany stan nie zachował rzeczywistej pozycji i tożsamości historii.",
                    ));
                }
                let index = restored
                    .videos
                    .iter()
                    .position(|video| video_key(video) == key)
                    .ok_or_else(|| fail("Odczytana historia nie ma odpowiadającego filmu."))?;
                self.history.smoke.waiting_generation = None;
                self.history.smoke.round_trip_verified = true;
                self.reset_media()?;
                self.state = AppState::new(restored);
                self.smoke_stage = "resume_reload_local_source";
                self.select(index)?;
            } else if completion.generation >= self.session_save_generation {
                completion.result.map_err(fail)?;
            }
        }
        Ok(())
    }

    pub(super) fn advance_resume_smoke_after_present(&mut self) -> Result<()> {
        if !self.options.smoke_resume || !self.view.has_video || self.renderer.is_occluded() {
            return Ok(());
        }
        let now = self.player.current_time();
        if self.history.smoke.saved_seconds.is_none() {
            if now < 1.0 || self.video_frames < 8 {
                return Ok(());
            }
            if self
                .state
                .current()
                .is_none_or(|video| !matches!(video.source, MediaSource::Local(_)))
            {
                return Err(fail("Test wznowienia wymaga lokalnego filmu."));
            }
            self.player.pause()?;
            self.wants_play = false;
            self.update_timer();
            self.remember_history_progress(true)?;
            let key = self
                .history
                .presented_key
                .clone()
                .ok_or_else(|| fail("Historia powstała bez prezentacji filmu."))?;
            let position = self
                .state
                .session
                .history_entry(&key)
                .and_then(|entry| entry.position_seconds)
                .filter(|seconds| *seconds >= 1.0)
                .ok_or_else(|| fail("Test nie zapisał rzeczywistej niezerowej pozycji."))?;
            self.history.smoke.saved_seconds = Some(position);
            self.history.smoke.saved_key = Some(key);
            self.history.smoke.waiting_generation = Some(self.session_save_generation);
            self.smoke_stage = "resume_wait_for_session_writer";
        } else if self.history.smoke.round_trip_verified
            && self.history.resumed_target.is_some()
            && !self.history.waiting_for_seek()
            && !self.player.is_seeking()
        {
            let target = self.history.resumed_target.unwrap_or_default();
            if now + 0.1 < target {
                return Err(fail(
                    "Pierwsza klatka po wznowieniu poprzedza zapisaną pozycję.",
                ));
            }
            let first = *self.history.smoke.first_present_seconds.get_or_insert(now);
            self.history.smoke.frames_after_resume += 1;
            self.history.smoke.complete = self.history.smoke.frames_after_resume >= 8
                && now >= target + 0.5
                && now >= first + 0.25;
            self.smoke_stage = "resume_observing_frames_and_clock";
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resume_uses_current_bounds_and_never_assumes_the_old_photo_count() {
        assert_eq!(bounded_seconds(900.0, 12.0), None);
        assert_eq!(bounded_seconds(11.9, 12.0), None);
        assert_eq!(bounded_seconds(4.0, 12.0), Some(4.0));
        for value in [f64::NAN, f64::INFINITY, 0.0, -1.0] {
            assert_eq!(bounded_seconds(value, 12.0), None);
            assert_eq!(bounded_seconds(4.0, value), None);
        }
        let mut runtime = HistoryRuntime {
            pending: Some(PendingResume {
                key: "post".into(),
                seconds: Some(3.0),
                photo_index: Some(15),
                target: None,
                seeked: false,
            }),
            ..HistoryRuntime::default()
        };
        assert_eq!(runtime.photo_index(0), None);
        assert_eq!(runtime.photo_index(5), Some(4));
        runtime.photo_selected();
        assert_eq!(
            runtime.photo_index(16),
            None,
            "manual slide navigation must not restore again"
        );
        assert!(runtime.waiting_for_seek());
    }
}
