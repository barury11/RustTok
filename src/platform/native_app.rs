//! Native service navigation. The provider returns data, never a web document
//! to be rendered or code to be executed by the application.

use super::*;
use crate::{
    app::video_key,
    tiktok::client::{BrowseResult, Comment, PostMetadata, Profile},
};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};

#[derive(Default)]
pub(super) struct NativeData {
    pub request: Option<BrowseRequest>,
    pub metadata: BTreeMap<String, PostMetadata>,
    pub profile: Option<Profile>,
    pub comments: Vec<Comment>,
    pub comment_video_id: Option<String>,
    pub comment_cursor: Option<String>,
    pub comments_have_more: bool,
    pub detail_notice: String,
    pub notice: String,
}

impl Application {
    pub(super) fn browse(&mut self, request: BrowseRequest) -> Result<()> {
        request.url().map_err(|error| fail(error.to_string()))?;
        if matches!(
            request,
            BrowseRequest::Comments { .. } | BrowseRequest::MoreComments { .. }
        ) && (self.play_generation.is_some() || self.photo_generation.is_some())
        {
            self.view.status =
                "Trwa przygotowanie materiału. Komentarze możesz otworzyć za chwilę.".into();
            self.dirty = true;
            return Ok(());
        }
        self.cancel_slider_drag();
        let more_comments = matches!(request, BrowseRequest::MoreComments { .. });
        self.import_generation = None;
        self.cache_generation = None;
        self.play_generation = None;
        self.native_data.detail_notice.clear();
        if let BrowseRequest::Comments { video_id } | BrowseRequest::MoreComments { video_id, .. } =
            &request
        {
            if matches!(&request, BrowseRequest::Comments { .. }) {
                self.native_data.comments.clear();
                self.native_data.comment_cursor = None;
                self.native_data.comments_have_more = false;
            }
            self.native_data.comment_video_id = Some(video_id.clone());
            self.view.native.panel = NativePanel::Comments;
            self.native_data.detail_notice = "Pobieranie publicznych komentarzy…".into();
        } else {
            self.reset_media()?;
            self.state.session.selected = None;
            self.state.result_keys = Some(BTreeSet::new());
            self.state.bookmarks_only = false;
            self.native_data.profile = None;
            self.native_data.comments.clear();
            self.native_data.comment_video_id = None;
            self.native_data.notice.clear();
            self.view.native.section = match &request {
                BrowseRequest::Search(_) => NativeSection::Search,
                BrowseRequest::Profile(_) => NativeSection::Profile,
                _ => NativeSection::Discover,
            };
            self.view.native.panel = NativePanel::Details;
            self.native_data.request = Some(request.clone());
            self.view.is_loading = true;
            self.view.has_video = false;
            self.view.focused = None;
            self.list_offset = 0;
        }
        if !more_comments {
            self.view.native.detail_offset = 0;
        }
        self.view.status = "Pobieranie danych przez natywne HTTPS…".into();
        self.browse_generation = Some(self.worker.browse(request));
        self.view_dirty = true;
        self.dirty = true;
        self.update_timer();
        Ok(())
    }

    pub(super) fn received_page(
        &mut self,
        request: BrowseRequest,
        page: BrowseResult,
    ) -> Result<()> {
        let more_comments = matches!(request, BrowseRequest::MoreComments { .. });
        if let BrowseRequest::Comments { video_id } | BrowseRequest::MoreComments { video_id, .. } =
            request
        {
            if self
                .state
                .current()
                .is_some_and(|video| video.id == video_id)
            {
                let mut seen: BTreeSet<_> = self
                    .native_data
                    .comments
                    .iter()
                    .map(|comment| comment.id.clone())
                    .collect();
                self.native_data.comments.extend(
                    page.comments
                        .into_iter()
                        .filter(|comment| seen.insert(comment.id.clone())),
                );
                self.native_data.comments.truncate(1000);
                self.native_data.comment_video_id = Some(video_id);
                self.native_data.comments_have_more = page.has_more == Some(true)
                    && page.cursor.is_some()
                    && page.cursor != self.native_data.comment_cursor
                    && self.native_data.comments.len() < 1000;
                self.native_data.comment_cursor = page.cursor;
                self.native_data.detail_notice = page.notice;
                self.view.native.panel = NativePanel::Comments;
                self.view.status =
                    format!("Pobrano komentarze: {}.", self.native_data.comments.len());
            }
        } else {
            let smoke_video = if self.options.smoke_native {
                Some(
                    page.videos
                        .iter()
                        .find(|video| matches!(video.source, MediaSource::Https(_)))
                        .map(video_key)
                        .ok_or_else(|| {
                            fail("Publiczny zestaw nie zawiera filmu do testu odtwarzania.")
                        })?,
                )
            } else {
                None
            };
            self.native_data.notice = page.notice;
            self.native_data.profile = page.profile;
            self.native_data.metadata.extend(page.metadata);
            self.state.result_keys = Some(page.videos.iter().map(video_key).collect());
            self.state.session.selected = None;
            let first = self.state.append(page.videos);
            let first = smoke_video
                .as_ref()
                .and_then(|key| {
                    self.state
                        .session
                        .videos
                        .iter()
                        .position(|video| &video_key(video) == key)
                })
                .or(first);
            if let Some(index) = first {
                self.select(index)?;
            } else {
                self.active_source = false;
                self.wants_play = false;
                self.view.is_loading = false;
                self.view.status = if self.native_data.notice.is_empty() {
                    "Pobrano dane profilu; odpowiedź nie udostępnia filmów.".into()
                } else {
                    self.native_data.notice.clone()
                };
            }
            // Retain metadata only for persisted video identities.
            let ids: BTreeSet<_> = self
                .state
                .session
                .videos
                .iter()
                .map(|v| v.id.clone())
                .collect();
            self.native_data.metadata.retain(|id, _| ids.contains(id));
        }
        if !more_comments {
            self.view.native.detail_offset = 0;
        }
        self.view_dirty = true;
        self.dirty = true;
        Ok(())
    }

    pub(super) fn show_library(&mut self, saved: bool) -> Result<()> {
        let interrupted_prepare = self.play_generation.is_some() || self.photo_generation.is_some();
        self.worker.cancel();
        self.import_generation = None;
        self.cache_generation = None;
        self.browse_generation = None;
        self.play_generation = None;
        self.photo_generation = None;
        self.state.result_keys = None;
        self.state.bookmarks_only = saved;
        self.native_data.request = None;
        self.native_data.profile = None;
        self.native_data.detail_notice.clear();
        self.native_data.notice.clear();
        self.view.native.section = if saved {
            NativeSection::Bookmarks
        } else {
            NativeSection::Library
        };
        self.view.native.panel = NativePanel::Details;
        self.view.native.detail_offset = 0;
        self.view.is_loading = self.active_source && !self.player.is_ready();
        self.list_offset = 0;
        self.reveal_selection = true;
        self.view_dirty = true;
        self.dirty = true;
        let visible = self.state.visible_indices();
        if interrupted_prepare
            && self
                .state
                .session
                .selected
                .is_some_and(|selected| visible.contains(&selected))
        {
            if let Some(selected) = self.state.session.selected {
                self.select(selected)?;
            }
        } else if self
            .state
            .session
            .selected
            .is_none_or(|selected| !visible.contains(&selected))
        {
            if let Some(&first) = visible.first() {
                self.select(first)?;
            } else {
                self.reset_media()?;
                self.state.session.selected = None;
                self.view.is_loading = false;
                self.update_timer();
            }
        }
        Ok(())
    }

    pub(super) fn refresh_native_view(&mut self) {
        let current = self.state.current();
        let metadata = current.and_then(|video| self.native_data.metadata.get(&video.id));
        self.view.native.has_post = current.is_some();
        self.view.native.likes = metadata.and_then(|item| item.likes);
        self.view.native.views = metadata.and_then(|item| item.views);
        self.view.native.comments = metadata.and_then(|item| item.comments);
        self.view.native.saves = metadata.and_then(|item| item.saves);
        self.view.native.can_copy_link = current
            .and_then(|video| video.original_url.as_ref())
            .is_some();
        self.view.native.can_refresh =
            self.native_data.request.is_some() || self.view.photo.is_some();
        self.view.native.can_more_comments =
            self.native_data.comments_have_more && self.browse_generation.is_none();
        let (heading, subtitle) = match &self.native_data.request {
            Some(BrowseRequest::Discover) => (
                "Odkrywaj".into(),
                "Publiczne posty • natywna sesja HTTPS".into(),
            ),
            Some(BrowseRequest::Search(query)) => (
                format!("Szukaj: {query}"),
                "Publiczne wyniki TikToka".into(),
            ),
            Some(BrowseRequest::Profile(handle)) => (
                format!("@{}", handle.trim_start_matches('@')),
                "Publiczny profil TikToka".into(),
            ),
            Some(BrowseRequest::Video(_)) => (
                if self.view.photo.is_some() {
                    "Zdjęcia z TikToka"
                } else {
                    "Film z TikToka"
                }
                .into(),
                "Własny interfejs • natywne multimedia".into(),
            ),
            _ if self.state.bookmarks_only => {
                ("Zapisane".into(), "Zakładki na tym komputerze".into())
            }
            _ => (
                "Biblioteka".into(),
                "Twoje pliki i zaimportowane posty".into(),
            ),
        };
        self.view.native.heading = heading;
        self.view.native.subtitle = subtitle;
        // Borrow source paragraphs rather than copying all fetched comments on
        // each media notification. The renderer caches a bounded measured prefix.
        let mut lines: Vec<Cow<'_, str>> = Vec::new();
        match self.view.native.panel {
            NativePanel::Capabilities => {
                self.view.native.detail_title = "Możliwości klienta".into();
                for text in [
                    "Interfejs, HTTPS, stan i sterowanie: Rust. Grafika: Direct2D / Direct3D. Odtwarzanie: Media Foundation.",
                    "Publiczne filmy: bezpośrednie HTTPS i odtwarzanie w trakcie pobierania, gdy format MP4 na to pozwala. W pozostałych przypadkach najpierw pobierany jest cały plik.",
                    "Karuzele zdjęć: natywne dekodowanie, przyciski ← / → i osobne sterowanie dźwiękiem. Dostępność zależy od publicznych adresów obrazów i muzyki.",
                    "Odkrywaj: początkowy publiczny zestaw. Nie jest to potwierdzony spersonalizowany feed konta ani nieskończona lista.",
                    "Profil: publiczne dane. Lista filmów i komentarze zależą od danych udostępnionych przez serwis.",
                    "Wyszukiwanie jest próbą odczytu publicznej odpowiedzi. Brak obsługi w odpowiedzi jest komunikowany jako niedostępność.",
                    "Zapisane oznacza lokalne zakładki; nie zmienia kolekcji ani polubień na koncie TikTok.",
                    "Konto: własny dialog logowania QR, z potwierdzeniem przez TikToka. Serwis może wymagać dodatkowej weryfikacji albo odmówić dostępu. Sam zapis sesji nie oznacza potwierdzonego logowania.",
                    "Polubienia, obserwowanie, wysyłanie komentarzy, wiadomości, publikacja i LIVE nie są jeszcze zaimplementowane.",
                    "Brak WebView, Chromium, Electron, Node oraz zewnętrznego serwisu pośredniczącego.",
                ] {
                    lines.push(text.into());
                }
            }
            NativePanel::Comments => {
                self.view.native.detail_title = "Komentarze".into();
                if !self.native_data.detail_notice.is_empty() {
                    lines.push(self.native_data.detail_notice.as_str().into());
                }
                for comment in &self.native_data.comments {
                    lines.push(
                        format!(
                            "@{}",
                            comment.author_handle.as_deref().unwrap_or(&comment.author)
                        )
                        .into(),
                    );
                    lines.push(comment.text.as_str().into());
                    if let Some(likes) = comment.likes {
                        lines.push(format!("Polubienia: {likes}").into());
                    }
                }
                if lines.is_empty() {
                    lines.push("Odpowiedź nie zawiera komentarzy.".into());
                }
            }
            NativePanel::Details => {
                self.view.native.detail_title = if self.native_data.profile.is_some() {
                    "Profil i post"
                } else if self.view.photo.is_some() {
                    "O karuzeli zdjęć"
                } else {
                    "O filmie"
                }
                .into();
                if let Some(profile) = &self.native_data.profile {
                    lines.push(format!("{}  @{}", profile.nickname, profile.handle).into());
                    lines.push(profile.bio.as_str().into());
                    if let Some(count) = profile.followers {
                        lines.push(format!("Obserwujący: {count}").into());
                    }
                    if let Some(count) = profile.following {
                        lines.push(format!("Obserwowani: {count}").into());
                    }
                    if let Some(count) = profile.likes {
                        lines.push(format!("Polubienia profilu: {count}").into());
                    }
                    if profile.verified {
                        lines.push("Profil zweryfikowany przez TikToka".into());
                    }
                    if profile.is_private {
                        lines.push("Profil prywatny — filmy wymagają uprawnień".into());
                    }
                }
                if let Some(video) = current {
                    lines.push(format!("@{}", video.author).into());
                    if let Some(photo) = metadata.and_then(|metadata| metadata.photo.as_ref()) {
                        if !photo.title.is_empty() {
                            lines.push(photo.title.as_str().into());
                        }
                        lines.push(format!("Zdjęcia: {}", photo.images.len()).into());
                        if let Some(music) = &photo.music {
                            if !music.title.is_empty() || !music.author.is_empty() {
                                lines.push(
                                    format!("Dźwięk: {} — {}", music.title, music.author).into(),
                                );
                            }
                            if self.view.has_audio {
                                lines.push("Dźwięk odtwarza Media Foundation. Zmiana zdjęcia zachowuje jego pozycję.".into());
                            } else if !self.view.audio_status.is_empty() {
                                lines.push(self.view.audio_status.as_str().into());
                            } else if music.url.is_none() {
                                lines.push("Serwis nie udostępnił ścieżki dźwiękowej.".into());
                            }
                        }
                    }
                    lines.push(video.caption.as_str().into());
                    if let Some(duration) = video.duration {
                        lines.push(format!("Długość: {duration:.1} s").into());
                    }
                }
                if !self.native_data.notice.is_empty() {
                    lines.push(self.native_data.notice.as_str().into());
                }
                if !self.native_data.detail_notice.is_empty() {
                    lines.push(self.native_data.detail_notice.as_str().into());
                }
                if lines.is_empty() {
                    lines.push("Wybierz film, profil albo wklej link.".into());
                }
            }
        }
        let layout = self.layout();
        if let Some(row) = layout.detail_rows.first() {
            match self.renderer.detail_rows(&lines, *row) {
                Ok(rows) => {
                    if self.view.native.detail_lines != rows {
                        self.view.native.detail_lines = rows.to_vec();
                    }
                }
                Err(error) => {
                    self.view.native.detail_lines = vec!["Nie można ułożyć szczegółów.".into()];
                    self.view.status = format!("Błąd układu tekstu: {error}");
                }
            }
        } else {
            // No detail rows are visible at this size. A resize marks the view
            // dirty and reflows the original source when the panel fits again.
            self.view.native.detail_lines.clear();
        }
        self.view.native.detail_offset = self.view.native.detail_offset.min(
            self.view
                .native
                .detail_lines
                .len()
                .saturating_sub(layout.detail_rows.len().max(1)),
        );
    }
}
