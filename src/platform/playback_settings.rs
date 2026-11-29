//! Native popup settings and explicitly selected, published media encodings.
//! The menu never runs page code or synthesizes a CDN/quality address.

use super::*;
use crate::app::captions::CaptionChoice;
use crate::captions::CaptionFormat;
use crate::tiktok::captions::CaptionTrack;
use crate::tiktok::{MediaVariant, Video, VideoQuality};
use worker_cache::{CacheClearAck, CacheClearOutcome};

const CLEAR_CACHE: u32 = 1;
const OPEN_CAPTIONS: u32 = 2;
const CAPTIONS_OFF: u32 = 3;
const CAPTIONS_ON: u32 = 4;
const QUALITY_BASE: u32 = 100;
const CAPTION_BASE: u32 = 1000;

struct MenuSelection {
    command: u32,
    qualities: Vec<VideoQuality>,
    captions: Vec<CaptionTrack>,
}

struct Popup(HMENU);
impl Popup {
    fn new() -> Result<Self> {
        // SAFETY: This creates one owned, initially empty native menu.
        unsafe { CreatePopupMenu().map(Self) }
    }

    fn item(&self, flags: MENU_ITEM_FLAGS, id: usize, label: &str) -> Result<()> {
        let text = wide(OsStr::new(&label.replace('&', "&&")));
        // SAFETY: AppendMenu copies the terminated label; this menu is live.
        unsafe { AppendMenuW(self.0, flags, id, PCWSTR(text.as_ptr())) }
    }
}
impl Drop for Popup {
    fn drop(&mut self) {
        // SAFETY: Owns the menu, including submenus transferred into it.
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

#[derive(Default)]
pub(super) struct CacheClearState {
    pub request_id: Option<u64>,
    pub blocking_sources: bool,
}

pub(super) fn changes_source(action: UiAction) -> bool {
    !matches!(
        action,
        UiAction::TogglePlayback
            | UiAction::CyclePlaybackRate
            | UiAction::ToggleMute
            | UiAction::ToggleFullscreen
            | UiAction::PlaybackSettings
            | UiAction::Seek(_)
            | UiAction::Volume(_)
            | UiAction::ShowHelp
            | UiAction::ShowDetails
            | UiAction::ShowCapabilities
            | UiAction::DetailsUp
            | UiAction::DetailsDown
            | UiAction::CopyLink
    )
}

#[derive(Default)]
pub(super) struct QualitySmoke {
    pub examined: bool,
    pub available: bool,
    pub verified: bool,
    pub new_frame_ready: bool,
    frames: u64,
    pub before_seconds: Option<f64>,
    pub first_seconds: Option<f64>,
    pub final_seconds: Option<f64>,
    source_before: Option<String>,
    initial_post_id: Option<String>,
    final_post_id: Option<String>,
    source_in_variant: bool,
    source_url_changed: bool,
    fallback_used: bool,
    key: Option<String>,
    load_count_before: Option<u64>,
    width: Option<u32>,
    height: Option<u32>,
    bitrate_bps: Option<u64>,
    actual_size: Option<(u32, u32)>,
}

impl QualitySmoke {
    pub fn finished(&self) -> bool {
        self.examined && (!self.available || self.verified)
    }

    pub fn report(&self, load_count: u64, target: Option<f64>) -> serde_json::Value {
        serde_json::json!({
            "quality_switch_available": self.available,
            "quality_switch_verified": self.verified,
            "quality_switch_status": if self.verified { "verified" } else if self.available { "pending_or_failed" } else if self.examined { "fewer_than_two_distinct_variants" } else { "not_tested" },
            "quality_switch_seconds_before": self.before_seconds,
            "quality_switch_resume_target": target,
            "quality_switch_first_present_seconds": self.first_seconds,
            "quality_switch_final_seconds": self.final_seconds,
            "quality_switch_new_frames": self.frames,
            "quality_switch_source_load_count_before": self.load_count_before,
            "quality_switch_source_load_count_after": load_count,
            "quality_switch_initial_post_id": self.initial_post_id,
            "quality_switch_final_post_id": self.final_post_id,
            "quality_switch_actual_source_in_selected_variant": self.source_in_variant,
            "quality_switch_source_url_changed": self.source_url_changed,
            "quality_switch_fallback_used": self.fallback_used,
            "quality_switch_width": self.width,
            "quality_switch_height": self.height,
            "quality_switch_bitrate_bps": self.bitrate_bps,
            "quality_switch_decoder_width": self.actual_size.map(|size| size.0),
            "quality_switch_decoder_height": self.actual_size.map(|size| size.1),
        })
    }
}

impl Application {
    fn published_variants(&self) -> &[MediaVariant] {
        self.state
            .current()
            .and_then(|video| self.native_data.metadata.get(&video.id))
            .map_or(&[], |metadata| metadata.media_variants.as_slice())
    }

    pub(super) fn refresh_quality_label(&mut self) {
        self.view.quality_label = match &self.selected_quality {
            VideoQuality::Auto => "Auto".into(),
            VideoQuality::Variant(key) => self
                .published_variants()
                .iter()
                .find(|variant| variant.key == *key)
                .map_or_else(|| "Wybrany wariant niedostępny".into(), MediaVariant::label),
        };
    }

    pub(super) fn cached_source_matches_quality(&self, video: &Video) -> bool {
        match &self.selected_quality {
            VideoQuality::Auto => true,
            quality => quality
                .selected_variant(&video.id, self.published_variants())
                .ok()
                .flatten()
                .is_some_and(|variant| {
                    matches!(&video.source, MediaSource::Https(url) if variant.urls.contains(url))
                }),
        }
    }

    fn quality_menu(&self) -> Result<MenuSelection> {
        let menu = Popup::new()?;
        let qualities = Popup::new()?;
        let mut choices = vec![VideoQuality::Auto];
        qualities.item(
            if self.selected_quality == VideoQuality::Auto {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            },
            QUALITY_BASE as usize,
            "Auto",
        )?;
        for variant in self.published_variants() {
            let quality = VideoQuality::Variant(variant.key.clone());
            let flags = if self.selected_quality == quality {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            };
            qualities.item(
                flags,
                QUALITY_BASE as usize + choices.len(),
                &variant.label(),
            )?;
            choices.push(quality);
        }
        let can_choose = !self.cache_clear.blocking_sources
            && self.state.current().is_some_and(|video| {
                matches!(video.source, MediaSource::Https(_))
                    && video
                        .original_url
                        .as_deref()
                        .is_some_and(|url| crate::tiktok::validate_tiktok_url(url).is_ok())
            });
        menu.item(
            if can_choose {
                MF_POPUP
            } else {
                MF_POPUP | MF_GRAYED
            },
            qualities.0.0 as usize,
            "Jakość wideo",
        )?;
        // AppendMenu transferred the submenu into its parent. DestroyMenu on
        // the parent releases it on every later success/error path.
        std::mem::forget(qualities);
        let captions = Popup::new()?;
        captions.item(
            if self.captions.enabled {
                MF_STRING
            } else {
                MF_STRING | MF_CHECKED
            },
            CAPTIONS_OFF as usize,
            "Wyłączone",
        )?;
        if self.captions.timeline.is_some() {
            captions.item(
                if self.captions.enabled {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                CAPTIONS_ON as usize,
                "Włącz wczytane napisy (C)",
            )?;
        }
        captions.item(MF_STRING, OPEN_CAPTIONS as usize, "Otwórz plik VTT/SRT…")?;
        let caption_choices = self.published_caption_tracks().to_vec();
        if !caption_choices.is_empty() {
            captions.item(MF_SEPARATOR, 0, "")?;
        }
        for (index, track) in caption_choices.iter().enumerate() {
            let selected = self.captions.enabled
                && matches!(&self.captions.choice, Some(CaptionChoice::Published(value)) if value == track);
            let format = match track.format {
                CaptionFormat::WebVtt => "VTT",
                CaptionFormat::Srt => "SRT",
            };
            captions.item(
                if selected {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                CAPTION_BASE as usize + index,
                &format!("{} · {} ({})", track.language, format, index + 1),
            )?;
        }
        menu.item(
            if self.can_choose_captions() {
                MF_POPUP
            } else {
                MF_POPUP | MF_GRAYED
            },
            captions.0.0 as usize,
            "Napisy",
        )?;
        // The parent now owns this submenu, including all strings it copied.
        std::mem::forget(captions);
        menu.item(MF_SEPARATOR, 0, "")?;
        menu.item(
            if self.cache_clear.request_id.is_some() {
                MF_STRING | MF_GRAYED
            } else {
                MF_STRING
            },
            CLEAR_CACHE as usize,
            "Wyczyść nieużywany cache",
        )?;
        let anchor = self.layout().settings;
        let mut point = windows::Win32::Foundation::POINT {
            x: (anchor.left * self.scale).round() as i32,
            y: (anchor.bottom * self.scale).round() as i32,
        };
        // SAFETY: Native popup, valid owner/physical coordinates. It uses its
        // own keyboard/UIA handling; main-window events remain queued.
        let command = unsafe {
            windows::Win32::Graphics::Gdi::ClientToScreen(self.hwnd, &mut point).ok()?;
            TrackPopupMenuEx(
                menu.0,
                (TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD | TPM_NONOTIFY).0,
                point.x,
                point.y,
                self.hwnd,
                None,
            )
            .0 as u32
        };
        Ok(MenuSelection {
            command,
            qualities: choices,
            captions: caption_choices,
        })
    }

    pub(super) fn playback_settings(&mut self) -> Result<()> {
        let was_playing = self.active_source && !self.player.is_paused();
        if was_playing {
            self.player.pause()?;
            self.update_timer();
        }
        let result = self.quality_menu().and_then(|selection| {
            let command = selection.command;
            if command == CLEAR_CACHE {
                self.request_cache_clear();
            } else if command == OPEN_CAPTIONS {
                self.open_captions()?;
            } else if command == CAPTIONS_OFF {
                self.disable_captions();
            } else if command == CAPTIONS_ON {
                if !self.captions.enabled {
                    self.toggle_captions()?;
                }
            } else if command >= CAPTION_BASE
                && let Some(track) = selection.captions.get((command - CAPTION_BASE) as usize)
            {
                self.choose_captions(CaptionChoice::Published(track.clone()))?;
            } else if (QUALITY_BASE..CAPTION_BASE).contains(&command)
                && let Some(quality) = selection.qualities.get((command - QUALITY_BASE) as usize)
            {
                self.choose_quality(quality.clone())?;
            }
            Ok(())
        });
        if was_playing && self.active_source && self.wants_play && !self.minimized {
            self.player.play()?;
        }
        self.update_timer();
        result
    }

    pub(super) fn choose_quality(&mut self, quality: VideoQuality) -> Result<()> {
        if self.cache_clear_blocks_sources() {
            return Ok(());
        }
        let Some(index) = self.state.session.selected else {
            return Ok(());
        };
        let Some(video) = self.state.current() else {
            return Ok(());
        };
        if !matches!(video.source, MediaSource::Https(_))
            || video
                .original_url
                .as_deref()
                .is_none_or(|url| crate::tiktok::validate_tiktok_url(url).is_err())
        {
            return Ok(());
        }
        quality
            .selected_variant(&video.id, self.published_variants())
            .map_err(|error| fail(error.to_string()))?;
        if self.selected_quality == quality && self.active_source {
            return Ok(());
        }
        let wants_play = self.wants_play;
        self.selected_quality = quality;
        // select_internal captures the *current* clock via normal history
        // checkpointing, then restores it against the new engine duration.
        // An explicit choice must never reuse the old encoding's cached URL.
        self.select_internal(index, true)?;
        self.wants_play = wants_play;
        self.refresh_quality_label();
        self.view.status = format!("Przygotowanie jakości: {}…", self.view.quality_label);
        self.view_dirty = true;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn cache_clear_blocks_sources(&mut self) -> bool {
        if self.cache_clear.blocking_sources {
            self.view.status =
                "Trwa czyszczenie cache. Zmiana materiału będzie dostępna po zakończeniu.".into();
            self.dirty = true;
            true
        } else {
            false
        }
    }

    fn request_cache_clear(&mut self) {
        if self.cache_clear.request_id.is_some() {
            return;
        }
        if let Some(id) = self.worker.request_cache_clear() {
            self.cache_clear.request_id = Some(id);
            self.view.status =
                "Czyszczenie cache czeka na zakończenie bieżącego transferu. Esc: anuluj.".into();
        } else {
            self.view.status =
                "Czyszczenie cache jest już w toku. Spróbuj po jego zakończeniu.".into();
        }
        self.dirty = true;
    }

    pub(super) fn cache_clear_ready(&mut self, request_id: u64) {
        if self.cache_clear.request_id != Some(request_id) {
            return;
        }
        let busy = self.import_generation.is_some()
            || self.browse_generation.is_some()
            || self.play_generation.is_some()
            || self.photo_generation.is_some()
            || self.photo_audio_generation.is_some()
            || self.cache_generation.is_some()
            || (self.active_source && !self.player.is_ready())
            || self
                .active_stream
                .as_ref()
                .is_some_and(|source| !source.snapshot().complete);
        if busy {
            self.worker
                .acknowledge_cache_clear(request_id, CacheClearAck::Busy);
            return;
        }
        self.cache_clear.blocking_sources = true;
        // Ready follows all earlier transfer results. Only now are the pins
        // current. Open progressive .media.part spools are excluded by the
        // cache namespace; the player's last local file stays pinned too.
        let protected = self.active_cached_path.iter().cloned().collect();
        self.cached.clear();
        self.worker
            .acknowledge_cache_clear(request_id, CacheClearAck::Proceed(protected));
        self.view.status =
            "Czyszczenie nieużywanego cache… Odtwarzany materiał pozostaje chroniony.".into();
        self.dirty = true;
    }

    pub(super) fn cache_cleared(&mut self, request_id: u64, outcome: CacheClearOutcome) {
        if self.cache_clear.request_id != Some(request_id) {
            return;
        }
        self.cache_clear = CacheClearState::default();
        self.view.status = match outcome {
            CacheClearOutcome::Finished(report) => {
                let summary = format!("Usunięto {} plików mediów cache ({:.2} MiB); chronione: {}.", report.removed_media_files, report.removed_media_bytes as f64 / 1_048_576.0, report.protected_files);
                if report.complete() {
                    summary
                } else {
                    format!("{summary} Czyszczenie częściowe: błędy {}, limit {}, anulowane {}.", report.cleanup_errors, report.limit_reached, report.cancelled)
                }
            }
            CacheClearOutcome::Busy => "Cache nie został wyczyszczony: trwała zmiana źródła. Uruchom czyszczenie ponownie po jej zakończeniu.".into(),
            CacheClearOutcome::Cancelled => "Anulowano czyszczenie cache przed rozpoczęciem usuwania.".into(),
            CacheClearOutcome::Failed(error) => format!("Nie można wyczyścić cache: {error}"),
        };
        self.dirty = true;
    }

    pub(super) fn advance_quality_smoke_after_present(&mut self) -> Result<()> {
        if !self.options.smoke_native || !self.view.has_video || self.renderer.is_occluded() {
            return Ok(());
        }
        let fresh = std::mem::take(&mut self.quality_smoke.new_frame_ready);
        let now = self.player.current_time();
        if !self.quality_smoke.examined {
            if self.video_frames < 8 || now <= 2.0 {
                return Ok(());
            }
            let source = self
                .state
                .current()
                .map(|video| video.source.as_player_source());
            let variants = self.published_variants();
            let candidate = (variants.len() >= 2)
                .then(|| {
                    variants
                        .iter()
                        .skip(1)
                        .chain(variants.iter().take(1))
                        .find(|variant| {
                            source
                                .as_ref()
                                .is_some_and(|source| !variant.urls.contains(source))
                        })
                        .cloned()
                })
                .flatten();
            self.quality_smoke.examined = true;
            let Some(variant) = candidate else {
                return Ok(());
            };
            self.quality_smoke.available = true;
            self.quality_smoke.before_seconds = Some(now);
            self.quality_smoke.source_before = source;
            self.quality_smoke.initial_post_id = self.state.current().map(|video| video.id.clone());
            self.quality_smoke.key = Some(variant.key.clone());
            self.quality_smoke.load_count_before = Some(self.media_load_count);
            self.quality_smoke.width = variant.width;
            self.quality_smoke.height = variant.height;
            self.quality_smoke.bitrate_bps = variant.bitrate_bps;
            self.smoke_stage = "quality_switch_prepare";
            self.choose_quality(VideoQuality::Variant(variant.key))?;
            return Ok(());
        }
        if !self.quality_smoke.available
            || self.quality_smoke.verified
            || self.history.waiting_for_seek()
            || self.player.is_seeking()
        {
            return Ok(());
        }
        self.smoke_stage = "quality_switch_frames_and_clock";
        let target = self
            .history
            .resumed_target
            .ok_or_else(|| fail("Zmiana jakości nie przywróciła zapisanej pozycji."))?;
        if self
            .quality_smoke
            .before_seconds
            .is_none_or(|before| (target - before).abs() > 0.1)
        {
            return Err(fail(
                "Zapisana pozycja zmiany jakości różni się od bieżącego zegara.",
            ));
        }
        let video = self
            .state
            .current()
            .ok_or_else(|| fail("Zmiana jakości utraciła post."))?;
        let variant = self
            .selected_quality
            .selected_variant(&video.id, self.published_variants())
            .map_err(|error| fail(error.to_string()))?
            .ok_or_else(|| fail("Wybrana jakość została zastąpiona Auto."))?;
        let source_in_variant =
            matches!(&video.source, MediaSource::Https(source) if variant.urls.contains(source));
        let source_url_changed = matches!(&video.source, MediaSource::Https(source) if self.quality_smoke.source_before.as_ref() != Some(source));
        let expected_load_count = self
            .quality_smoke
            .load_count_before
            .and_then(|before| before.checked_add(if self.stream_fallback_used { 2 } else { 1 }));
        if self.quality_smoke.key.as_deref() != Some(variant.key.as_str())
            || self.quality_smoke.initial_post_id.as_deref() != Some(video.id.as_str())
            || !source_in_variant
            || !source_url_changed
            || expected_load_count != Some(self.media_load_count)
            || !now.is_finite()
            || now + 0.1 < target
            || !self.wants_play
            || self.player.is_paused()
        {
            return Err(fail(
                "Zmiana jakości nie zachowała wskazanego wariantu i odtwarzania.",
            ));
        }
        self.quality_smoke.final_post_id = Some(video.id.clone());
        self.quality_smoke.source_in_variant = source_in_variant;
        self.quality_smoke.source_url_changed = source_url_changed;
        self.quality_smoke.fallback_used = self.stream_fallback_used;
        let actual_size = self.player.video_size();
        if self
            .quality_smoke
            .width
            .zip(self.quality_smoke.height)
            .is_some_and(|expected| expected != actual_size)
        {
            return Err(fail(
                "Rozmiar zdekodowanego wideo nie odpowiada wybranemu wariantowi.",
            ));
        }
        self.quality_smoke.actual_size = Some(actual_size);
        let first = *self.quality_smoke.first_seconds.get_or_insert(now);
        if fresh {
            self.quality_smoke.frames += 1;
        }
        if self.quality_smoke.frames >= 8 && now >= target + 0.5 && now >= first + 0.25 {
            self.quality_smoke.final_seconds = Some(now);
            self.quality_smoke.verified = true;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_guard_blocks_source_mutations_but_preserves_playback_controls() {
        for action in [
            UiAction::Select(0),
            UiAction::PhotoNext,
            UiAction::Discover,
            UiAction::ImportUrl,
            UiAction::OpenFile,
            UiAction::RemoveLocal,
            UiAction::Account,
            UiAction::ShowHistory,
        ] {
            assert!(changes_source(action));
        }
        for action in [
            UiAction::TogglePlayback,
            UiAction::Seek(0.5),
            UiAction::Volume(0.5),
            UiAction::ToggleMute,
            UiAction::ToggleFullscreen,
            UiAction::CyclePlaybackRate,
        ] {
            assert!(!changes_source(action));
        }
    }
}
