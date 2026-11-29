//! Bounded observations for an external UI Automation client. This module
//! never chooses a control, selects media, performs network IO or starts a timer.

use super::*;
use worker_cache::CacheClearOutcome;

const MAX_SNAPSHOTS: usize = 128;

#[derive(Default)]
pub(super) struct InteractionSmoke {
    pub capture_complete: bool,
    pub new_frame_ready: bool,
    pub frames_presented: u64,
    load_count: u64,
    frames_for_load: u64,
    first_source: Option<String>,
    snapshots: Vec<serde_json::Value>,
    truncated: bool,
    cache_completion: Option<serde_json::Value>,
}

impl Application {
    fn interaction_snapshot(&self, event: &str) -> serde_json::Value {
        let video = self.state.current();
        let metadata = video.and_then(|video| self.native_data.metadata.get(&video.id));
        let variant = video.and_then(|video| {
            self.selected_quality
                .selected_variant(
                    &video.id,
                    metadata.map_or(&[], |metadata| metadata.media_variants.as_slice()),
                )
                .ok()
                .flatten()
        });
        let source = video.map(|video| video.source.as_player_source());
        let active_path = self
            .active_cached_path
            .as_deref()
            .or_else(|| self.active_stream.as_ref().map(SourceHandle::path));
        let actual_size = self.player.video_size();
        serde_json::json!({
            "event": event,
            "elapsed_ms": self.started.elapsed().as_secs_f64() * 1000.0,
            "video_id": video.map(|video| &video.id),
            "media_load_count": self.media_load_count,
            "new_frames_presented": self.interaction_smoke.frames_presented,
            "source_changed_from_initial": self.interaction_smoke.first_source.as_ref()
                .zip(source.as_ref()).is_some_and(|(first, current)| first != current),
            "selected_quality": if self.selected_quality == VideoQuality::Auto { "auto" } else { "variant" },
            "quality_label": self.view.quality_label,
            "published_quality_count": metadata.map_or(0, |metadata| metadata.media_variants.len()),
            "selected_source_in_variant": variant.zip(source.as_ref())
                .is_some_and(|(variant, source)| variant.urls.contains(source)),
            "selected_width": variant.and_then(|variant| variant.width),
            "selected_height": variant.and_then(|variant| variant.height),
            "selected_bitrate_bps": variant.and_then(|variant| variant.bitrate_bps),
            "decoder_width": actual_size.0,
            "decoder_height": actual_size.1,
            "resume_target_seconds": self.history.resumed_target,
            "active_source": self.active_source,
            "active_cache_file_exists": active_path.is_some_and(Path::is_file),
            "active_cache_filename": active_path.filter(|path| path.starts_with(self.data_root.join("cache")))
                .and_then(Path::file_name).map(|name| name.to_string_lossy()),
            "stream_complete": self.active_stream.as_ref().map(|source| source.snapshot().complete),
            "stream_fallback_used": self.stream_fallback_used,
            "captions": {
                "enabled": self.captions.enabled,
                "loading": self.captions.pending.is_some(),
                "cue_count": self.captions.timeline.as_ref().map_or(0, crate::captions::CaptionTimeline::cue_count),
                "track_label": self.view.caption_track_label,
                "visible_text_bytes": self.view.timed_caption.len(),
                "visible_text_fingerprint": format!("{:016x}", crate::tiktok::stable_hash(self.view.timed_caption.as_bytes())),
                "active_intervals_ms": self.captions.timeline.as_ref().map(|timeline| {
                    timeline.active_cues((self.player.current_time().max(0.0) * 1000.0) as u64)
                        .iter().take(16).map(|cue| [cue.start_ms, cue.end_ms]).collect::<Vec<_>>()
                }),
            },
            "media_state": self.player.diagnostic_state(),
            "media_muted": self.player.is_muted(),
            "panel": format!("{:?}", self.view.native.panel),
            "detail_offset": self.view.native.detail_offset,
            "comments_video_id": self.native_data.comment_video_id,
            "comment_ids": self.native_data.comments.iter().map(|comment| &comment.id).collect::<Vec<_>>(),
            "comments_cursor": self.native_data.comment_cursor,
            "thread": self.native_data.reply_thread.as_ref().map(native_app::ReplyThread::diagnostic_state),
            "browse_pending": self.browse_generation.is_some(),
            "prepare_pending": self.play_generation.is_some(),
            "cache_pending": self.cache_clear.request_id.is_some(),
            "cache_blocks_source_changes": self.cache_clear.blocking_sources,
            "cache_completion": self.interaction_smoke.cache_completion,
        })
    }

    pub(super) fn observe_interaction(&mut self, event: &str) {
        if !self.options.smoke_interactive {
            return;
        }
        if self.interaction_smoke.snapshots.len() == MAX_SNAPSHOTS {
            self.interaction_smoke.truncated = true;
            return;
        }
        let snapshot = self.interaction_snapshot(event);
        self.interaction_smoke.snapshots.push(snapshot);
    }

    pub(super) fn observe_interaction_present(&mut self) {
        if !self.options.smoke_interactive {
            return;
        }
        let fresh = std::mem::take(&mut self.interaction_smoke.new_frame_ready);
        if !fresh || !self.view.has_video || self.renderer.is_occluded() {
            return;
        }
        self.interaction_smoke.frames_presented += 1;
        if self.interaction_smoke.load_count != self.media_load_count {
            self.interaction_smoke.load_count = self.media_load_count;
            self.interaction_smoke.frames_for_load = 0;
        }
        self.interaction_smoke.frames_for_load += 1;
        if self.interaction_smoke.first_source.is_none() {
            self.interaction_smoke.first_source = self
                .state
                .current()
                .map(|video| video.source.as_player_source());
        }
        if self.interaction_smoke.frames_for_load == 1 {
            self.observe_interaction("first_frame_after_source_load");
        } else if self.interaction_smoke.frames_for_load == 8 {
            self.observe_interaction("eight_frames_after_source_load");
        }
    }

    pub(super) fn observe_interaction_cache(&mut self, outcome: &CacheClearOutcome) {
        if !self.options.smoke_interactive {
            return;
        }
        self.interaction_smoke.cache_completion = Some(match outcome {
            CacheClearOutcome::Finished(report) => serde_json::json!({
                "status": "finished", "complete": report.complete(),
                "removed_media_files": report.removed_media_files,
                "removed_media_bytes": report.removed_media_bytes,
                "protected_files": report.protected_files,
                "cleanup_errors": report.cleanup_errors,
                "limit_reached": report.limit_reached,
                "cancelled": report.cancelled,
            }),
            CacheClearOutcome::Busy => serde_json::json!({"status": "busy"}),
            CacheClearOutcome::Cancelled => serde_json::json!({"status": "cancelled"}),
            CacheClearOutcome::Failed(_) => serde_json::json!({"status": "failed"}),
        });
    }

    pub(super) fn write_interaction_report(&self, error: Option<&Error>) -> Result<()> {
        let Some(path) = &self.options.report else {
            return Err(fail("Tryb interaktywny wymaga --report."));
        };
        save_smoke_report(
            path,
            &serde_json::json!({
                "schema_version": 1,
                "kind": "native_interactive",
                "passed": error.is_none(),
                "process_id": std::process::id(),
                "native_ui": true,
                "browser_engine": false,
                "account_features_verified": false,
                "interaction_driver": "external; validated by the separate UIA report",
                "capture_complete": self.interaction_smoke.capture_complete,
                "snapshots_truncated": self.interaction_smoke.truncated,
                "snapshots": self.interaction_smoke.snapshots,
                "final": self.interaction_snapshot("closing"),
                "error": error.map(ToString::to_string),
            }),
        )
    }

    pub(super) fn finish_interaction_smoke(&mut self) -> Result<()> {
        if !self.active_source
            || !self.player.is_ready()
            || !self.player.has_video()
            || self.interaction_smoke.frames_presented < 8
            || self.interaction_smoke.truncated
        {
            return Err(fail(
                "Próba interakcji nie zakończyła się z odtwarzanym filmem i pełnym raportem.",
            ));
        }
        self.write_interaction_report(None)?;
        self.smoke_finished_at = Some(Instant::now());
        Ok(())
    }
}
