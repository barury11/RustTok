//! Native service navigation. The provider returns data, never a web document
//! to be rendered or code to be executed by the application.

use super::*;
use crate::{
    app::{LibraryView, video_key},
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
    pub reply_thread: Option<ReplyThread>,
    pub detail_notice: String,
    pub notice: String,
    pub import_notice: String,
}

pub(super) struct ReplyThread {
    video_id: String,
    parent: Comment,
    replies: Vec<Comment>,
    cursor: Option<String>,
    has_more: bool,
    requested_cursor: Option<String>,
    comments_offset: usize,
    comments_notice: String,
}

impl ReplyThread {
    /// Read-only bounded diagnostics for externally driven UIA smoke tests.
    pub(super) fn diagnostic_state(&self) -> serde_json::Value {
        serde_json::json!({
            "video_id": self.video_id,
            "parent_id": self.parent.id,
            "reply_ids": self.replies.iter().map(|reply| &reply.id).collect::<Vec<_>>(),
            "cursor": self.cursor,
            "has_more": self.has_more,
            "requested_cursor": self.requested_cursor,
            "comments_offset": self.comments_offset,
        })
    }

    fn accept_page(
        &mut self,
        video_id: &str,
        parent_id: &str,
        cursor: &str,
        page: BrowseResult,
    ) -> std::result::Result<String, String> {
        if self.video_id != video_id
            || self.parent.id != parent_id
            || self.requested_cursor.as_deref() != Some(cursor)
            || page.reply_parent_id.as_deref() != Some(parent_id)
            || page.comments.iter().any(|reply| {
                reply.parent_id.as_deref() != Some(parent_id) || !reply.embedded_replies.is_empty()
            })
        {
            return Err("Odpowiedź nie odpowiada otwartemu wątkowi komentarza.".into());
        }
        let mut indexes: BTreeMap<_, _> = self
            .replies
            .iter()
            .enumerate()
            .map(|(index, reply)| (reply.id.clone(), index))
            .collect();
        let mut added = 0;
        for reply in page.comments {
            if let Some(&index) = indexes.get(&reply.id) {
                self.replies[index] = reply;
            } else if self.replies.len() < 1000 {
                indexes.insert(reply.id.clone(), self.replies.len());
                self.replies.push(reply);
                added += 1;
            }
        }
        self.has_more = page.has_more == Some(true)
            && page.cursor.is_some()
            && page.cursor.as_deref() != Some(cursor)
            && (cursor == "0" || added > 0)
            && self.replies.len() < 1000;
        self.cursor = page.cursor;
        self.requested_cursor = None;
        Ok(if self.replies.len() == 1000 {
            "Osiągnięto limit 1000 odpowiedzi w pamięci.".into()
        } else if cursor != "0" && added == 0 {
            "Serwis nie zwrócił nowych odpowiedzi. Dalsze pobieranie wstrzymano.".into()
        } else {
            page.notice
        })
    }
}

impl Application {
    pub(super) fn open_replies(&mut self, row: usize) -> Result<()> {
        if self.view.native.panel != NativePanel::Comments {
            return Ok(());
        }
        if self.play_generation.is_some() || self.photo_generation.is_some() {
            self.view.status =
                "Trwa przygotowanie materiału. Odpowiedzi możesz otworzyć za chwilę.".into();
            self.dirty = true;
            return Ok(());
        }
        let Some(link) = self
            .view
            .native
            .detail_reply_links
            .get(row)
            .and_then(Option::as_ref)
            .cloned()
        else {
            return Ok(());
        };
        if self
            .state
            .current()
            .is_none_or(|video| video.id != link.video_id)
            || self.native_data.comment_video_id.as_deref() != Some(link.video_id.as_str())
        {
            return Ok(());
        }
        let Some(mut parent) = self
            .native_data
            .comments
            .iter()
            .find(|comment| comment.id == link.parent_id && comment.parent_id.is_none())
            .cloned()
        else {
            return Ok(());
        };
        let replies = std::mem::take(&mut parent.embedded_replies);
        self.native_data.reply_thread = Some(ReplyThread {
            video_id: link.video_id.clone(),
            parent,
            replies,
            cursor: None,
            has_more: false,
            requested_cursor: None,
            comments_offset: self.view.native.detail_offset,
            comments_notice: if self.browse_generation.is_some() {
                "Pobieranie komentarzy przerwano przy otwarciu wątku.".into()
            } else {
                self.native_data.detail_notice.clone()
            },
        });
        self.view.focused = Some(UiAction::BackToComments);
        self.browse(BrowseRequest::Replies {
            video_id: link.video_id,
            parent_id: link.parent_id,
            cursor: "0".into(),
        })
    }

    pub(super) fn back_to_comments(&mut self) {
        let Some(thread) = self.native_data.reply_thread.take() else {
            return;
        };
        if self.browse_generation.take().is_some() {
            // Image navigation may already have reused the control queue.
            // Returning from the thread must only cancel its own browse job.
            self.worker.cancel();
        }
        self.view.native.panel = NativePanel::Comments;
        self.view.native.detail_offset = thread.comments_offset;
        self.native_data.detail_notice = thread.comments_notice;
        self.view.focused = Some(UiAction::ShowComments);
        self.view_dirty = true;
        self.dirty = true;
    }

    pub(super) fn more_replies(&mut self) -> Result<()> {
        if self.view.native.panel != NativePanel::Replies || self.browse_generation.is_some() {
            return Ok(());
        }
        if let Some(thread) = &self.native_data.reply_thread
            && thread.has_more
            && let Some(cursor) = &thread.cursor
        {
            self.browse(BrowseRequest::Replies {
                video_id: thread.video_id.clone(),
                parent_id: thread.parent.id.clone(),
                cursor: cursor.clone(),
            })?;
        }
        Ok(())
    }

    pub(super) fn cancel_reply_request(&mut self) {
        if let Some(thread) = &mut self.native_data.reply_thread {
            thread.requested_cursor = None;
            thread.has_more = false;
        }
    }

    pub(super) fn browse(&mut self, request: BrowseRequest) -> Result<()> {
        if self.cache_clear_blocks_sources() {
            return Ok(());
        }
        request.url().map_err(|error| fail(error.to_string()))?;
        if matches!(
            request,
            BrowseRequest::Comments { .. }
                | BrowseRequest::MoreComments { .. }
                | BrowseRequest::Replies { .. }
        ) && (self.play_generation.is_some() || self.photo_generation.is_some())
        {
            self.view.status =
                "Trwa przygotowanie materiału. Komentarze możesz otworzyć za chwilę.".into();
            self.dirty = true;
            return Ok(());
        }
        self.cancel_slider_drag();
        let more_comments = matches!(request, BrowseRequest::MoreComments { .. })
            || matches!(&request, BrowseRequest::Replies { cursor, .. } if cursor != "0");
        self.import_generation = None;
        self.cache_generation = None;
        self.play_generation = None;
        self.native_data.detail_notice.clear();
        if let BrowseRequest::Replies {
            video_id,
            parent_id,
            cursor,
        } = &request
        {
            let Some(thread) = &mut self.native_data.reply_thread else {
                return Ok(());
            };
            if self
                .state
                .current()
                .is_none_or(|video| &video.id != video_id)
                || &thread.video_id != video_id
                || &thread.parent.id != parent_id
                || (cursor != "0" && thread.cursor.as_ref() != Some(cursor))
            {
                return Ok(());
            }
            thread.requested_cursor = Some(cursor.clone());
            self.view.native.panel = NativePanel::Replies;
            self.native_data.detail_notice = "Pobieranie publicznych odpowiedzi…".into();
        } else if let BrowseRequest::Comments { video_id }
        | BrowseRequest::MoreComments { video_id, .. } = &request
        {
            self.native_data.reply_thread = None;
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
            self.state.history_only = false;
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
        let more_comments = matches!(request, BrowseRequest::MoreComments { .. })
            || matches!(&request, BrowseRequest::Replies { cursor, .. } if cursor != "0");
        if let BrowseRequest::Replies {
            video_id,
            parent_id,
            cursor,
        } = &request
        {
            if self
                .state
                .current()
                .is_none_or(|video| &video.id != video_id)
                || self.view.native.panel != NativePanel::Replies
            {
                return Ok(());
            }
            let Some(thread) = &mut self.native_data.reply_thread else {
                return Ok(());
            };
            match thread.accept_page(video_id, parent_id, cursor, page) {
                Ok(notice) => {
                    self.native_data.detail_notice = notice;
                    self.view.status = format!("Pobrano odpowiedzi: {}.", thread.replies.len());
                }
                Err(error) => {
                    thread.requested_cursor = None;
                    thread.has_more = false;
                    self.native_data.detail_notice = error.clone();
                    self.view.status = error;
                }
            }
        } else if let BrowseRequest::Comments { video_id }
        | BrowseRequest::MoreComments { video_id, .. } = request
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
                let mut count = self
                    .native_data
                    .comments
                    .iter()
                    .map(|comment| 1 + comment.embedded_replies.len())
                    .sum::<usize>();
                let mut limited = false;
                for comment in page.comments {
                    if seen.contains(&comment.id) {
                        continue;
                    }
                    let records = 1 + comment.embedded_replies.len();
                    if count + records > 1000 {
                        limited = true;
                        break;
                    }
                    count += records;
                    seen.insert(comment.id.clone());
                    self.native_data.comments.push(comment);
                }
                self.native_data.comment_video_id = Some(video_id);
                self.native_data.comments_have_more = page.has_more == Some(true)
                    && page.cursor.is_some()
                    && page.cursor != self.native_data.comment_cursor
                    && count < 1000
                    && !limited;
                self.native_data.comment_cursor = page.cursor;
                self.native_data.detail_notice = if limited || count == 1000 {
                    "Osiągnięto limit bufora komentarzy i osadzonych odpowiedzi (1000 rekordów)."
                        .into()
                } else {
                    page.notice
                };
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
            let outcome = self.state.append_with_outcome(page.videos);
            self.set_append_notice(outcome);
            self.queue_session()?;
            let first = outcome.selected;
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
                self.view.status = if !self.native_data.import_notice.is_empty() {
                    self.native_data.import_notice.clone()
                } else if self.native_data.notice.is_empty() {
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

    pub(super) fn show_library(&mut self, scope: LibraryView) -> Result<()> {
        let interrupted_prepare = self.play_generation.is_some() || self.photo_generation.is_some();
        let interrupted_photo = self
            .photo_generation
            .is_some()
            .then(|| self.view.photo.as_ref().map(|photo| photo.index))
            .flatten();
        self.worker.cancel();
        self.import_generation = None;
        self.cache_generation = None;
        self.browse_generation = None;
        self.play_generation = None;
        self.photo_generation = None;
        self.native_data.reply_thread = None;
        self.state.set_library_view(scope);
        self.native_data.request = None;
        self.native_data.profile = None;
        self.native_data.detail_notice.clear();
        self.native_data.notice.clear();
        self.view.native.section = match scope {
            LibraryView::Saved => NativeSection::Bookmarks,
            LibraryView::History => NativeSection::History,
            LibraryView::All => NativeSection::Library,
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
                if let Some(index) = interrupted_photo {
                    // Changing the library filter must not reload this post's
                    // soundtrack merely because its next image was pending.
                    self.request_photo(index);
                } else {
                    self.select(selected)?;
                }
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

    pub(super) fn set_append_notice(&mut self, outcome: crate::app::AppendOutcome) {
        self.native_data.import_notice = if outcome.skipped_capacity > 0 {
            format!(
                "Limit biblioteki: {} postów. Pominięto nowych: {}; odświeżono istniejących: {}. Usuń niepotrzebny wpis z biblioteki, aby zwolnić miejsce; pliki pozostaną na dysku.",
                crate::app::MAX_SESSION_ITEMS,
                outcome.skipped_capacity,
                outcome.refreshed
            )
        } else {
            String::new()
        };
        if !self.native_data.import_notice.is_empty() {
            self.view.status = self.native_data.import_notice.clone();
        }
    }

    pub(super) fn refresh_native_view(&mut self) {
        let current = self.state.current();
        let metadata = current.and_then(|video| self.native_data.metadata.get(&video.id));
        self.view.native.local_view = self.state.result_keys.is_none();
        self.view.native.local_query = if self.view.native.local_view {
            self.state.local_filter.query().to_owned()
        } else {
            String::new()
        };
        self.view.native.can_clear_history = self.view.native.section == NativeSection::History
            && !self.state.session.history.is_empty();
        self.view.native.can_remove_local = self.view.native.local_view && current.is_some();
        self.view.native.has_post = current.is_some();
        self.view.native.post_identity = current.map(video_key);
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
        self.view.native.can_more_replies = self
            .native_data
            .reply_thread
            .as_ref()
            .is_some_and(|thread| thread.has_more && thread.requested_cursor.is_none())
            && self.browse_generation.is_none();
        self.view.native.reply_context = self
            .native_data
            .reply_thread
            .as_ref()
            .filter(|_| self.view.native.panel == NativePanel::Replies)
            .map(|thread| crate::ui::ReplyLink {
                video_id: thread.video_id.clone(),
                parent_id: thread.parent.id.clone(),
                author: thread
                    .parent
                    .author_handle
                    .as_deref()
                    .unwrap_or(&thread.parent.author)
                    .chars()
                    .take(80)
                    .collect(),
            });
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
            _ if self.state.history_only => (
                "Historia oglądania".into(),
                "Lokalnie • ostatnio obejrzane posty".into(),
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
        if self.view.native.local_view && !self.state.local_filter.is_empty() {
            self.view.native.subtitle = format!(
                "Filtr lokalny: {} • wyników: {}",
                self.state.local_filter.query(),
                self.visible.len()
            );
        }
        // Borrow source paragraphs rather than copying all fetched comments on
        // each media notification. The renderer caches a bounded measured prefix.
        let mut lines: Vec<Cow<'_, str>> = Vec::new();
        let mut reply_links = BTreeMap::new();
        match self.view.native.panel {
            NativePanel::Capabilities => {
                self.view.native.detail_title = "Możliwości klienta".into();
                for text in [
                    "Interfejs, HTTPS, stan i sterowanie: Rust. Grafika: Direct2D / Direct3D. Odtwarzanie: Media Foundation.",
                    "Publiczne filmy: bezpośrednie HTTPS i odtwarzanie w trakcie pobierania, gdy format MP4 na to pozwala. W pozostałych przypadkach najpierw pobierany jest cały plik.",
                    "Karuzele zdjęć: natywne dekodowanie, przyciski ← / → i osobne sterowanie dźwiękiem. Dostępność zależy od publicznych adresów obrazów i muzyki.",
                    "Prędkość filmu i dźwięku: 0,5×, 1×, 1,5× lub 2×. Przycisk prędkości i klawisz R zachowują wybór przy zmianie źródła w bieżącej sesji.",
                    "Odkrywaj: początkowy publiczny zestaw. Nie jest to potwierdzony spersonalizowany feed konta ani nieskończona lista.",
                    "Profil: publiczne dane. Lista filmów i komentarze zależą od danych udostępnionych przez serwis.",
                    "Wyszukiwanie jest próbą odczytu publicznej odpowiedzi. Brak obsługi w odpowiedzi jest komunikowany jako niedostępność.",
                    "Zapisane oznacza lokalne zakładki; nie zmienia kolekcji ani polubień na koncie TikTok.",
                    "Historia obejmuje faktycznie wyświetlone posty. Wznawianie używa aktualnej długości filmu i liczby zdjęć. Zapis ustawień i historii chroni Windows DPAPI.",
                    "Szukaj w bibliotece filtruje lokalnie autora i opis. Wyczyść historię usuwa tylko jej wpisy. Usuń z biblioteki nie usuwa pliku z dysku ani pobranego cache.",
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
                    if (comment.reply_count.is_some_and(|count| count > 0)
                        || !comment.embedded_replies.is_empty())
                        && let Some(video_id) = self
                            .native_data
                            .comment_video_id
                            .as_ref()
                            .filter(|id| current.is_some_and(|video| &video.id == *id))
                    {
                        reply_links.insert(
                            lines.len(),
                            crate::ui::ReplyLink {
                                video_id: video_id.clone(),
                                parent_id: comment.id.clone(),
                                author: comment
                                    .author_handle
                                    .as_deref()
                                    .unwrap_or(&comment.author)
                                    .chars()
                                    .take(80)
                                    .collect(),
                            },
                        );
                        let preview = comment.embedded_replies.len();
                        lines.push(
                            match comment.reply_count {
                                Some(count) if count >= preview as u64 => {
                                    format!("Odpowiedzi: {count}")
                                }
                                Some(count) => format!("Odpowiedzi: {count} • podgląd: {preview}"),
                                None => format!("Zobacz odpowiedzi • podgląd: {preview}"),
                            }
                            .into(),
                        );
                    }
                }
                if lines.is_empty() {
                    lines.push("Odpowiedź nie zawiera komentarzy.".into());
                }
            }
            NativePanel::Replies => {
                self.view.native.detail_title = "Wątek komentarza".into();
                if let Some(thread) = &self.native_data.reply_thread {
                    lines.push(
                        format!(
                            "Komentarz @{}",
                            thread
                                .parent
                                .author_handle
                                .as_deref()
                                .unwrap_or(&thread.parent.author)
                        )
                        .into(),
                    );
                    lines.push(thread.parent.text.as_str().into());
                    if let Some(likes) = thread.parent.likes {
                        lines.push(format!("Polubienia komentarza: {likes}").into());
                    }
                    if !self.native_data.detail_notice.is_empty() {
                        lines.push(self.native_data.detail_notice.as_str().into());
                    }
                    if thread.replies.is_empty() {
                        lines.push("Brak odpowiedzi udostępnionych w otrzymanych danych.".into());
                    }
                    let targets: BTreeMap<_, _> = thread
                        .replies
                        .iter()
                        .map(|reply| (reply.id.as_str(), reply))
                        .collect();
                    for reply in &thread.replies {
                        lines.push(
                            format!(
                                "↳ @{}",
                                reply.author_handle.as_deref().unwrap_or(&reply.author)
                            )
                            .into(),
                        );
                        if let Some(target) = reply
                            .reply_to_id
                            .as_deref()
                            .and_then(|id| targets.get(id).copied())
                        {
                            lines.push(
                                format!(
                                    "Do @{}",
                                    target.author_handle.as_deref().unwrap_or(&target.author)
                                )
                                .into(),
                            );
                        }
                        lines.push(reply.text.as_str().into());
                        if let Some(likes) = reply.likes {
                            lines.push(format!("Polubienia: {likes}").into());
                        }
                    }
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
                if !self.native_data.import_notice.is_empty() {
                    lines.push(self.native_data.import_notice.as_str().into());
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
                    self.view.native.detail_reply_links = self
                        .renderer
                        .detail_row_sources()
                        .iter()
                        .map(|source| source.and_then(|source| reply_links.get(&source)).cloned())
                        .collect();
                }
                Err(error) => {
                    self.view.native.detail_lines = vec!["Nie można ułożyć szczegółów.".into()];
                    self.view.native.detail_reply_links.clear();
                    self.view.status = format!("Błąd układu tekstu: {error}");
                }
            }
        } else {
            // No detail rows are visible at this size. A resize marks the view
            // dirty and reflows the original source when the panel fits again.
            self.view.native.detail_lines.clear();
            self.view.native.detail_reply_links.clear();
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

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(id: &str, text: &str) -> Comment {
        Comment {
            id: id.into(),
            parent_id: Some("parent".into()),
            text: text.into(),
            ..Comment::default()
        }
    }

    fn thread() -> ReplyThread {
        ReplyThread {
            video_id: "video".into(),
            parent: Comment {
                id: "parent".into(),
                text: "Actual parent".into(),
                ..Comment::default()
            },
            replies: vec![reply("preview", "Embedded preview")],
            cursor: None,
            has_more: false,
            requested_cursor: Some("0".into()),
            comments_offset: 17,
            comments_notice: "Original notice".into(),
        }
    }

    fn page(comments: Vec<Comment>, cursor: &str) -> BrowseResult {
        BrowseResult {
            comments,
            cursor: Some(cursor.into()),
            has_more: Some(true),
            reply_parent_id: Some("parent".into()),
            ..BrowseResult::default()
        }
    }

    #[test]
    fn reply_pages_merge_embedded_preview_and_stop_later_cursor_without_new_ids() {
        let mut thread = thread();
        thread
            .accept_page(
                "video",
                "parent",
                "0",
                page(vec![reply("preview", "Fresh preview")], "1"),
            )
            .unwrap();
        assert_eq!(thread.replies.len(), 1);
        assert_eq!(thread.replies[0].text, "Fresh preview");
        assert!(
            thread.has_more,
            "the first endpoint page may repeat its embedded preview"
        );
        assert_eq!(thread.cursor.as_deref(), Some("1"));
        thread.requested_cursor = Some("1".into());
        thread
            .accept_page(
                "video",
                "parent",
                "1",
                page(vec![reply("second", "Second reply")], "2"),
            )
            .unwrap();
        assert_eq!(thread.replies.len(), 2);
        assert!(thread.has_more);
        thread.requested_cursor = Some("2".into());
        let notice = thread
            .accept_page(
                "video",
                "parent",
                "2",
                page(vec![reply("second", "Updated reply")], "3"),
            )
            .unwrap();
        assert_eq!(thread.replies.len(), 2);
        assert!(!thread.has_more);
        assert!(thread.requested_cursor.is_none());
        assert!(notice.contains("nie zwrócił nowych"));
        assert_eq!(thread.comments_offset, 17);
        assert_eq!(thread.comments_notice, "Original notice");
    }

    #[test]
    fn reply_page_binding_rejects_stale_context_without_replacing_embedded_data() {
        for invalid in 0..6 {
            let mut thread = thread();
            let mut page = page(vec![reply("new", "New reply")], "1");
            let (mut video_id, mut parent_id, mut cursor) = ("video", "parent", "0");
            match invalid {
                0 => video_id = "another-video",
                1 => parent_id = "another-parent",
                2 => cursor = "99",
                3 => page.reply_parent_id = Some("another-parent".into()),
                4 => page.comments[0].parent_id = Some("another-parent".into()),
                _ => page.comments[0]
                    .embedded_replies
                    .push(reply("nested", "Nested")),
            }
            assert!(
                thread
                    .accept_page(video_id, parent_id, cursor, page)
                    .is_err()
            );
            assert_eq!(thread.replies, vec![reply("preview", "Embedded preview")]);
            assert_eq!(thread.requested_cursor.as_deref(), Some("0"));
            assert!(thread.cursor.is_none());
        }
    }

    #[test]
    fn reply_buffer_stops_at_record_limit_without_enabling_more_pages() {
        let mut thread = thread();
        thread.replies = (0..999)
            .map(|index| reply(&index.to_string(), "Text"))
            .collect();
        let notice = thread
            .accept_page(
                "video",
                "parent",
                "0",
                page(vec![reply("999", "Last"), reply("1000", "Over limit")], "2"),
            )
            .unwrap();
        assert_eq!(thread.replies.len(), 1000);
        assert_eq!(thread.replies.last().unwrap().id, "999");
        assert!(notice.contains("1000"));
        assert!(!thread.has_more);
    }
}
