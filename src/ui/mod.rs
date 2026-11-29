//! Retained native view data and DPI-independent layout/hit testing.
//! All source data is supplied by the application; the UI does not fetch pages.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativeSection {
    Discover,
    Search,
    Profile,
    #[default]
    Library,
    Bookmarks,
    History,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NativePanel {
    #[default]
    Details,
    Comments,
    Replies,
    Capabilities,
}

#[derive(Clone, Debug)]
pub struct NativeView {
    pub section: NativeSection,
    pub panel: NativePanel,
    pub heading: String,
    pub subtitle: String,
    /// Metadata can exist even when the media URL is unavailable or denied.
    pub has_post: bool,
    pub post_identity: Option<String>,
    /// None means unavailable, never a fabricated zero or engagement count.
    pub likes: Option<u64>,
    pub views: Option<u64>,
    pub comments: Option<u64>,
    pub saves: Option<u64>,
    pub detail_title: String,
    /// Bounded paragraphs prepared by the source/application. Long paragraphs
    /// should be split into short readable portions before entering this model.
    pub detail_lines: Vec<String>,
    /// Same indexes as detail_lines; identities come from parsed comments,
    /// never from a reflow row number or a fragment's displayed text.
    pub detail_reply_links: Vec<Option<ReplyLink>>,
    pub reply_context: Option<ReplyLink>,
    pub detail_offset: usize,
    pub can_refresh: bool,
    pub can_copy_link: bool,
    pub can_more_comments: bool,
    pub can_more_replies: bool,
    pub local_query: String,
    pub local_view: bool,
    pub can_clear_history: bool,
    pub can_remove_local: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplyLink {
    pub video_id: String,
    pub parent_id: String,
    pub author: String,
}

impl Default for NativeView {
    fn default() -> Self {
        Self {
            section: NativeSection::Library,
            panel: NativePanel::Details,
            heading: "Twoja biblioteka".into(),
            subtitle: "Filmy z plików i dodanych źródeł".into(),
            has_post: false,
            post_identity: None,
            likes: None,
            views: None,
            comments: None,
            saves: None,
            detail_title: "Zacznij od filmu".into(),
            detail_lines: vec![
                "Wklej publiczny link do filmu lub otwórz plik z dysku.".into(),
                "Opis i dostępne statystyki pojawią się tutaj.".into(),
            ],
            detail_reply_links: Vec::new(),
            reply_context: None,
            detail_offset: 0,
            can_refresh: false,
            can_copy_link: false,
            can_more_comments: false,
            can_more_replies: false,
            local_query: String::new(),
            local_view: true,
            can_clear_history: false,
            can_remove_local: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiAction {
    Account,
    PhotoPrevious,
    PhotoNext,
    OpenFile,
    ImportUrl,
    Previous,
    Next,
    TogglePlayback,
    CyclePlaybackRate,
    ToggleFullscreen,
    PlaybackSettings,
    ToggleMute,
    ToggleBookmark,
    Seek(f32),
    Volume(f32),
    Select(usize),
    ShowAll,
    ShowBookmarks,
    ShowHelp,
    Discover,
    Search,
    OpenProfile,
    RefreshFeed,
    ShowLibrary,
    ShowDetails,
    ShowComments,
    CopyLink,
    ShowCapabilities,
    DetailsUp,
    DetailsDown,
    MoreComments,
    OpenReplies(usize),
    BackToComments,
    MoreReplies,
    ShowHistory,
    SearchLibrary,
    ClearLibrarySearch,
    ClearHistory,
    RemoveLocal,
}

#[derive(Clone, Debug, Default)]
pub struct UiEntry {
    /// Stable media identity. A recycled list row must not retarget a retained
    /// accessibility provider to a different film.
    pub identity: String,
    pub title: String,
    pub author: String,
    pub bookmarked: bool,
    pub is_photo: bool,
    pub resume_label: String,
}

#[derive(Clone, Debug, Default)]
pub struct PhotoView {
    pub post_identity: String,
    pub index: usize,
    pub count: usize,
    /// True only after a decoded image was uploaded to the renderer.
    pub ready: bool,
}

#[derive(Clone, Debug)]
pub struct UiSnapshot {
    pub native: NativeView,
    pub photo: Option<PhotoView>,
    pub title: String,
    pub author: String,
    pub caption: String,
    /// Plain timed text derived from the actual Media Foundation clock.
    pub timed_caption: String,
    pub caption_track_label: String,
    pub captions_enabled: bool,
    pub captions_loading: bool,
    pub status: String,
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub muted: bool,
    pub volume: f32,
    pub playback_rate: f64,
    pub is_fullscreen: bool,
    pub quality_label: String,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_loading: bool,
    pub audio_status: String,
    pub is_loading: bool,
    pub bookmarked: bool,
    pub bookmarks_only: bool,
    pub entries: Vec<UiEntry>,
    pub total_items: usize,
    pub list_offset: usize,
    pub current_index: Option<usize>,
    pub focused: Option<UiAction>,
    pub hovered: Option<UiAction>,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            native: NativeView::default(),
            photo: None,
            title: String::new(),
            author: String::new(),
            caption: String::new(),
            timed_caption: String::new(),
            caption_track_label: String::new(),
            captions_enabled: false,
            captions_loading: false,
            status: "Gotowy".into(),
            current_time: 0.0,
            duration: 0.0,
            paused: true,
            muted: false,
            volume: 1.0,
            playback_rate: 1.0,
            is_fullscreen: false,
            quality_label: "Auto".into(),
            has_video: false,
            has_audio: false,
            audio_loading: false,
            audio_status: String::new(),
            is_loading: false,
            bookmarked: false,
            bookmarks_only: false,
            entries: Vec::new(),
            total_items: 0,
            list_offset: 0,
            current_index: None,
            focused: None,
            hovered: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}
impl Rect {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub fn width(self) -> f32 {
        (self.right - self.left).max(0.0)
    }
    pub fn height(self) -> f32 {
        (self.bottom - self.top).max(0.0)
    }
    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.left && x < self.right && y >= self.top && y < self.bottom
    }
    pub fn inset(self, d: f32) -> Self {
        Self::new(self.left + d, self.top + d, self.right - d, self.bottom - d)
    }
}

#[derive(Clone, Debug)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    pub sidebar: Rect,
    pub compact: bool,
    pub player_area: Rect,
    pub video: Rect,
    pub previous: Rect,
    pub next: Rect,
    pub bookmark: Rect,
    pub playback: Rect,
    pub playback_rate: Rect,
    pub progress: Rect,
    pub mute: Rect,
    pub volume: Rect,
    pub account: Rect,
    pub photo_previous: Rect,
    pub photo_next: Rect,
    pub photo_counter: Rect,
    pub open_file: Rect,
    pub import_url: Rect,
    pub all: Rect,
    pub bookmarks: Rect,
    pub help: Rect,
    pub empty_open: Rect,
    pub empty_import: Rect,
    pub rows: Vec<Rect>,
    pub discover: Rect,
    pub search: Rect,
    pub history: Rect,
    pub library_search: Rect,
    pub clear_library_search: Rect,
    pub clear_history: Rect,
    pub remove_local: Rect,
    pub profile: Rect,
    pub refresh: Rect,
    pub fullscreen: Rect,
    pub settings: Rect,
    pub capabilities: Rect,
    pub details: Option<Rect>,
    pub detail_author: Rect,
    pub detail_tabs: [Rect; 3],
    pub detail_rows: Vec<Rect>,
    pub details_up: Rect,
    pub details_down: Rect,
    pub copy_link: Rect,
}

impl Layout {
    /// Photos keep separate navigation and media-control rows, including while
    /// audio is loading. Geometry therefore does not jump when MF becomes ready.
    pub fn with_view(mut self, view: &UiSnapshot) -> Self {
        if view.photo.is_some() {
            self.player_area.bottom -= 66.0;
            let card_height = self.player_area.height().max(32.0);
            let card_width =
                (card_height * 9.0 / 16.0).min((self.player_area.width() - 76.0).max(32.0));
            let card_height = card_width * 16.0 / 9.0;
            let left = self.player_area.left + (self.player_area.width() - card_width - 68.0) * 0.5;
            let top =
                self.player_area.top + ((self.player_area.height() - card_height) * 0.5).max(0.0);
            self.video = Rect::new(left, top, left + card_width, top + card_height);
            let rail = self.video.right + 14.0;
            let middle = self.video.top + self.video.height() * 0.5;
            self.previous = Rect::new(rail, middle - 100.0, rail + 44.0, middle - 56.0);
            self.next = Rect::new(rail, middle - 42.0, rail + 44.0, middle + 2.0);
            self.bookmark = Rect::new(rail, middle + 34.0, rail + 44.0, middle + 78.0);
            for rect in [
                &mut self.photo_previous,
                &mut self.photo_next,
                &mut self.photo_counter,
            ] {
                rect.top -= 66.0;
                rect.bottom -= 66.0;
            }
        }
        self
    }

    pub fn new(width: f32, height: f32) -> Self {
        let width = width.max(320.0);
        let height = height.max(360.0);
        let compact = width < 900.0;
        let sidebar_width = if compact { 76.0 } else { 228.0 };
        let sidebar = Rect::new(0.0, 0.0, sidebar_width, height - 36.0);
        let main_left = sidebar_width + 24.0;
        let main_right = width - 24.0;
        let details = if main_right - main_left >= 560.0 {
            let panel_width = if width >= 1220.0 { 296.0 } else { 252.0 };
            Some(Rect::new(
                main_right - panel_width,
                112.0,
                main_right,
                height - 48.0,
            ))
        } else {
            None
        };
        let player_right = details.map_or(main_right, |r| r.left - 24.0);
        let player_area = Rect::new(main_left, 112.0, player_right, height - 130.0);
        let card_height = player_area.height().max(160.0);
        let card_width = (card_height * 9.0 / 16.0).min((player_area.width() - 76.0).max(110.0));
        let card_height = card_width * 16.0 / 9.0;
        let left = main_left + (player_area.width() - card_width - 68.0) * 0.5;
        let top = player_area.top + ((player_area.height() - card_height) * 0.5).max(0.0);
        let video = Rect::new(left, top, left + card_width, top + card_height);
        let rail = video.right + 14.0;
        let middle = video.top + video.height() * 0.5;
        let previous = Rect::new(rail, middle - 100.0, rail + 44.0, middle - 56.0);
        let next = Rect::new(rail, middle - 42.0, rail + 44.0, middle + 2.0);
        let bookmark = Rect::new(rail, middle + 34.0, rail + 44.0, middle + 78.0);
        let progress = Rect::new(main_left, height - 100.0, player_right, height - 84.0);
        let playback = Rect::new(main_left, height - 77.0, main_left + 36.0, height - 41.0);
        let playback_rate = Rect::new(
            player_right - 196.0,
            height - 77.0,
            player_right - 150.0,
            height - 41.0,
        );
        let mute = Rect::new(
            player_right - 138.0,
            height - 77.0,
            player_right - 102.0,
            height - 41.0,
        );
        let volume = Rect::new(
            player_right - 92.0,
            height - 68.0,
            player_right,
            height - 50.0,
        );
        let nav_right = sidebar_width - 16.0;
        let nav_top = if height < 600.0 { 92.0 } else { 100.0 };
        let nav_height = if height < 600.0 { 30.0 } else { 36.0 };
        let nav = |index: f32| {
            let y = nav_top + index * (nav_height + 4.0);
            Rect::new(16.0, y, nav_right, y + nav_height)
        };
        let discover = nav(0.0);
        let search = nav(1.0);
        let profile = nav(2.0);
        let all = nav(3.0);
        let bookmarks = nav(4.0);
        let history = nav(5.0);
        let account = Rect::new(16.0, height - 214.0, nav_right, height - 172.0);
        let open_file = Rect::new(16.0, height - 164.0, nav_right, height - 122.0);
        let import_url = Rect::new(16.0, height - 114.0, nav_right, height - 72.0);
        let help = Rect::new(
            sidebar_width - 40.0,
            height - 64.0,
            sidebar_width - 16.0,
            height - 40.0,
        );
        let center = (main_left + player_right) * 0.5;
        let photo_previous = Rect::new(center - 105.0, height - 94.0, center - 63.0, height - 52.0);
        let photo_next = Rect::new(center + 63.0, height - 94.0, center + 105.0, height - 52.0);
        let photo_counter = Rect::new(center - 55.0, height - 94.0, center + 55.0, height - 52.0);
        let empty_open = Rect::new(center - 144.0, middle + 58.0, center - 6.0, middle + 100.0);
        let empty_import = Rect::new(center + 6.0, middle + 58.0, center + 144.0, middle + 100.0);
        let mut rows = Vec::new();
        if !compact {
            let mut y = history.bottom + 44.0;
            while y + 54.0 < account.top - 16.0 {
                rows.push(Rect::new(16.0, y, nav_right, y + 54.0));
                y += 60.0;
            }
        }
        let refresh = Rect::new(main_right - 256.0, 28.0, main_right - 216.0, 68.0);
        let fullscreen = Rect::new(main_right - 204.0, 28.0, main_right - 164.0, 68.0);
        let settings = Rect::new(main_right - 152.0, 28.0, main_right - 112.0, 68.0);
        let capabilities = Rect::new(main_right - 100.0, 28.0, main_right, 68.0);
        let library_search = Rect::new(main_left, 80.0, main_left + 164.0, 108.0);
        let clear_library_search = Rect::new(main_left + 172.0, 80.0, main_left + 204.0, 108.0);
        let remove_local = Rect::new(main_right - 306.0, 80.0, main_right - 154.0, 108.0);
        let clear_history = Rect::new(main_right - 146.0, 80.0, main_right, 108.0);
        let mut detail_author = Rect::default();
        let mut detail_tabs = [Rect::default(); 3];
        let mut detail_rows = Vec::new();
        let mut details_up = Rect::default();
        let mut details_down = Rect::default();
        let mut copy_link = Rect::default();
        if let Some(panel) = details {
            detail_author = Rect::new(
                panel.left + 16.0,
                panel.top + 12.0,
                panel.right - 16.0,
                panel.top + 44.0,
            );
            let tab_width = (panel.width() - 32.0) / 3.0;
            for (index, tab) in detail_tabs.iter_mut().enumerate() {
                let x = panel.left + 16.0 + index as f32 * tab_width;
                *tab = Rect::new(x, panel.top + 54.0, x + tab_width, panel.top + 86.0);
            }
            let mut y = panel.top + 206.0;
            while y + 42.0 <= panel.bottom - 56.0 {
                detail_rows.push(Rect::new(
                    panel.left + 16.0,
                    y,
                    panel.right - 16.0,
                    y + 42.0,
                ));
                y += 48.0;
            }
            details_up = Rect::new(
                panel.left + 16.0,
                panel.bottom - 42.0,
                panel.left + 44.0,
                panel.bottom - 14.0,
            );
            details_down = Rect::new(
                panel.left + 50.0,
                panel.bottom - 42.0,
                panel.left + 78.0,
                panel.bottom - 14.0,
            );
            copy_link = Rect::new(
                panel.right - 126.0,
                panel.bottom - 44.0,
                panel.right - 14.0,
                panel.bottom - 12.0,
            );
        }
        Self {
            width,
            height,
            sidebar,
            compact,
            player_area,
            video,
            previous,
            next,
            bookmark,
            playback,
            playback_rate,
            progress,
            mute,
            volume,
            account,
            photo_previous,
            photo_next,
            photo_counter,
            open_file,
            import_url,
            all,
            bookmarks,
            help,
            empty_open,
            empty_import,
            rows,
            discover,
            search,
            history,
            library_search,
            clear_library_search,
            clear_history,
            remove_local,
            profile,
            refresh,
            fullscreen,
            settings,
            capabilities,
            details,
            detail_author,
            detail_tabs,
            detail_rows,
            details_up,
            details_down,
            copy_link,
        }
    }

    pub fn detail_offset(&self, view: &UiSnapshot) -> usize {
        view.native.detail_offset.min(
            view.native
                .detail_lines
                .len()
                .saturating_sub(self.detail_rows.len().max(1)),
        )
    }

    /// Coordinates are DIPs; divide physical pointer coordinates by DPI/96.
    pub fn hit_test_view(&self, view: &UiSnapshot, x: f32, y: f32) -> Option<UiAction> {
        // Pointer moves are frequent: only keyboard/UIA traversal allocates an
        // action list. Hit testing uses stack data and the retained visible rows.
        let has_post = view.native.has_post || view.has_video;
        for (rect, action, enabled) in [
            (self.discover, UiAction::Discover, true),
            (self.search, UiAction::Search, true),
            (self.profile, UiAction::OpenProfile, true),
            (self.all, UiAction::ShowLibrary, true),
            (self.bookmarks, UiAction::ShowBookmarks, true),
            (self.history, UiAction::ShowHistory, true),
            (self.library_search, UiAction::SearchLibrary, true),
            (
                self.clear_library_search,
                UiAction::ClearLibrarySearch,
                view.native.local_view && !view.native.local_query.is_empty(),
            ),
            (
                self.clear_history,
                UiAction::ClearHistory,
                view.native.can_clear_history,
            ),
            (
                self.remove_local,
                UiAction::RemoveLocal,
                view.native.can_remove_local,
            ),
            (self.account, UiAction::Account, true),
            (self.open_file, UiAction::OpenFile, true),
            (self.import_url, UiAction::ImportUrl, true),
            (self.refresh, UiAction::RefreshFeed, view.native.can_refresh),
            (self.fullscreen, UiAction::ToggleFullscreen, true),
            (self.settings, UiAction::PlaybackSettings, true),
            (self.capabilities, UiAction::ShowCapabilities, true),
            (self.previous, UiAction::Previous, has_post),
            (self.next, UiAction::Next, has_post),
            (self.bookmark, UiAction::ToggleBookmark, has_post),
            (
                self.playback,
                UiAction::TogglePlayback,
                view.has_video || view.has_audio,
            ),
            (
                self.mute,
                UiAction::ToggleMute,
                view.has_video || view.has_audio,
            ),
            (
                self.playback_rate,
                UiAction::CyclePlaybackRate,
                view.has_video || view.has_audio,
            ),
            (self.help, UiAction::ShowHelp, true),
            (
                self.photo_previous,
                UiAction::PhotoPrevious,
                view.photo.as_ref().is_some_and(|photo| photo.index > 0),
            ),
            (
                self.photo_next,
                UiAction::PhotoNext,
                view.photo
                    .as_ref()
                    .is_some_and(|photo| photo.index + 1 < photo.count),
            ),
        ] {
            if enabled && rect.contains(x, y) {
                return Some(action);
            }
        }
        if let Some(index) = self
            .rows
            .iter()
            .take(view.entries.len())
            .position(|row| row.contains(x, y))
        {
            return Some(UiAction::Select(index));
        }
        if self.details.is_some() {
            let offset = self.detail_offset(view);
            let more = view.native.panel == NativePanel::Comments && view.native.can_more_comments;
            let more_replies =
                view.native.panel == NativePanel::Replies && view.native.can_more_replies;
            for (rect, action, enabled) in [
                (self.detail_tabs[0], UiAction::ShowDetails, true),
                (
                    self.detail_tabs[1],
                    UiAction::ShowComments,
                    view.native.has_post,
                ),
                (self.detail_tabs[2], UiAction::ShowCapabilities, true),
                (self.details_up, UiAction::DetailsUp, offset > 0),
                (
                    self.details_down,
                    UiAction::DetailsDown,
                    offset + self.detail_rows.len() < view.native.detail_lines.len(),
                ),
                (
                    self.copy_link,
                    if more {
                        UiAction::MoreComments
                    } else if more_replies {
                        UiAction::MoreReplies
                    } else {
                        UiAction::CopyLink
                    },
                    more || more_replies || view.native.can_copy_link,
                ),
            ] {
                if enabled && rect.contains(x, y) {
                    return Some(action);
                }
            }
            if view.native.panel == NativePanel::Replies && self.detail_author.contains(x, y) {
                return Some(UiAction::BackToComments);
            }
            if view.native.panel == NativePanel::Comments {
                for (row, bounds) in self.detail_rows.iter().enumerate() {
                    let index = offset + row;
                    if view
                        .native
                        .detail_reply_links
                        .get(index)
                        .is_some_and(Option::is_some)
                        && bounds.contains(x, y)
                    {
                        return Some(UiAction::OpenReplies(index));
                    }
                }
            }
        }
        if !view.native.has_post && !view.has_video && !view.is_loading {
            if self.empty_open.contains(x, y) {
                return Some(UiAction::OpenFile);
            }
            if self.empty_import.contains(x, y) {
                return Some(UiAction::ImportUrl);
            }
        }
        if view.has_video || view.has_audio {
            if view.has_video && self.video.contains(x, y) {
                return Some(UiAction::TogglePlayback);
            }
            if self.progress.contains(x, y) {
                return Some(UiAction::Seek(
                    ((x - self.progress.left) / self.progress.width()).clamp(0.0, 1.0),
                ));
            }
            if self.volume.contains(x, y) {
                return Some(UiAction::Volume(
                    ((x - self.volume.left) / self.volume.width()).clamp(0.0, 1.0),
                ));
            }
        }
        if view.native.has_post && self.detail_author.contains(x, y) {
            return Some(UiAction::OpenProfile);
        }
        None
    }

    pub fn focusable_actions_view(&self, view: &UiSnapshot) -> Vec<UiAction> {
        let mut actions = vec![
            UiAction::Discover,
            UiAction::Search,
            UiAction::OpenProfile,
            UiAction::ShowLibrary,
            UiAction::ShowBookmarks,
            UiAction::ShowHistory,
            UiAction::SearchLibrary,
        ];
        if view.native.local_view && !view.native.local_query.is_empty() {
            actions.push(UiAction::ClearLibrarySearch);
        }
        if view.native.can_clear_history {
            actions.push(UiAction::ClearHistory);
        }
        if view.native.can_remove_local {
            actions.push(UiAction::RemoveLocal);
        }
        actions.extend((0..view.entries.len().min(self.rows.len())).map(UiAction::Select));
        actions.extend([UiAction::Account, UiAction::OpenFile, UiAction::ImportUrl]);
        if view.native.can_refresh {
            actions.push(UiAction::RefreshFeed);
        }
        actions.extend([
            UiAction::ToggleFullscreen,
            UiAction::PlaybackSettings,
            UiAction::ShowCapabilities,
        ]);
        if view.native.has_post || view.has_video {
            actions.extend([UiAction::Previous, UiAction::Next, UiAction::ToggleBookmark]);
        }
        if view.has_video || view.has_audio {
            actions.extend([
                UiAction::TogglePlayback,
                UiAction::CyclePlaybackRate,
                UiAction::ToggleMute,
            ]);
        }
        if let Some(photo) = &view.photo {
            if photo.index > 0 {
                actions.push(UiAction::PhotoPrevious);
            }
            if photo.index + 1 < photo.count {
                actions.push(UiAction::PhotoNext);
            }
        }
        if self.details.is_some() {
            actions.push(UiAction::ShowDetails);
            if view.native.has_post {
                actions.push(UiAction::ShowComments);
            }
            if view.native.panel == NativePanel::Comments && view.native.can_more_comments {
                actions.push(UiAction::MoreComments);
            } else if view.native.panel == NativePanel::Replies && view.native.can_more_replies {
                actions.push(UiAction::MoreReplies);
            } else if view.native.can_copy_link {
                actions.push(UiAction::CopyLink);
            }
            let offset = self.detail_offset(view);
            if view.native.panel == NativePanel::Replies {
                actions.push(UiAction::BackToComments);
            } else if view.native.panel == NativePanel::Comments {
                for index in offset..offset + self.detail_rows.len() {
                    if view
                        .native
                        .detail_reply_links
                        .get(index)
                        .is_some_and(Option::is_some)
                    {
                        actions.push(UiAction::OpenReplies(index));
                    }
                }
            }
            if offset > 0 {
                actions.push(UiAction::DetailsUp);
            }
            if offset + self.detail_rows.len() < view.native.detail_lines.len() {
                actions.push(UiAction::DetailsDown);
            }
        }
        actions.push(UiAction::ShowHelp);
        actions
    }

    pub fn action_bounds_view(&self, view: &UiSnapshot, action: UiAction) -> Option<Rect> {
        Some(match action {
            UiAction::Account => self.account,
            UiAction::PhotoPrevious => self.photo_previous,
            UiAction::PhotoNext => self.photo_next,
            UiAction::Discover => self.discover,
            UiAction::Search => self.search,
            UiAction::ShowHistory => self.history,
            UiAction::SearchLibrary => self.library_search,
            UiAction::ClearLibrarySearch => self.clear_library_search,
            UiAction::ClearHistory => self.clear_history,
            UiAction::RemoveLocal => self.remove_local,
            UiAction::OpenProfile => self.profile,
            UiAction::ShowAll | UiAction::ShowLibrary => self.all,
            UiAction::ShowBookmarks => self.bookmarks,
            UiAction::OpenFile => self.open_file,
            UiAction::ImportUrl => self.import_url,
            UiAction::Previous => self.previous,
            UiAction::Next => self.next,
            UiAction::ToggleBookmark => self.bookmark,
            UiAction::TogglePlayback => self.playback,
            UiAction::CyclePlaybackRate => self.playback_rate,
            UiAction::ToggleMute => self.mute,
            UiAction::Seek(_) => self.progress,
            UiAction::Volume(_) => self.volume,
            UiAction::Select(index) => *self.rows.get(index)?,
            UiAction::RefreshFeed => self.refresh,
            UiAction::ToggleFullscreen => self.fullscreen,
            UiAction::PlaybackSettings => self.settings,
            UiAction::ShowCapabilities => self.capabilities,
            UiAction::ShowDetails => {
                self.details?;
                self.detail_tabs[0]
            }
            UiAction::ShowComments => {
                self.details?;
                self.detail_tabs[1]
            }
            UiAction::CopyLink | UiAction::MoreComments | UiAction::MoreReplies => {
                self.details?;
                self.copy_link
            }
            UiAction::BackToComments => {
                self.details?;
                if view.native.panel != NativePanel::Replies {
                    return None;
                }
                self.detail_author
            }
            UiAction::OpenReplies(index) => {
                self.details?;
                if view.native.panel != NativePanel::Comments
                    || view.native.detail_reply_links.get(index)?.is_none()
                {
                    return None;
                }
                *self
                    .detail_rows
                    .get(index.checked_sub(self.detail_offset(view))?)?
            }
            UiAction::DetailsUp => {
                self.details?;
                self.details_up
            }
            UiAction::DetailsDown => {
                self.details?;
                self.details_down
            }
            UiAction::ShowHelp => self.help,
        })
    }

    // Compatibility helpers for callers that only know native playback state.
    pub fn hit_test(&self, x: f32, y: f32) -> Option<UiAction> {
        self.hit_test_for(x, y, true)
    }
    pub fn hit_test_for(&self, x: f32, y: f32, has_video: bool) -> Option<UiAction> {
        self.hit_test_state(x, y, has_video, false)
    }
    pub fn hit_test_state(
        &self,
        x: f32,
        y: f32,
        has_video: bool,
        is_loading: bool,
    ) -> Option<UiAction> {
        self.hit_test_view(
            &UiSnapshot {
                has_video,
                is_loading,
                ..UiSnapshot::default()
            },
            x,
            y,
        )
    }
}

pub fn format_time(seconds: f64) -> String {
    let value = if seconds.is_finite() && seconds > 0.0 {
        seconds as u64
    } else {
        0
    };
    if value >= 3600 {
        format!(
            "{}:{:02}:{:02}",
            value / 3600,
            (value / 60) % 60,
            value % 60
        )
    } else {
        format!("{}:{:02}", value / 60, value % 60)
    }
}

pub fn next_playback_rate(rate: f64) -> f64 {
    match rate {
        0.5 => 1.0,
        1.0 => 1.5,
        1.5 => 2.0,
        2.0 => 0.5,
        _ => 1.0,
    }
}

pub fn format_playback_rate(rate: f64) -> &'static str {
    match rate {
        0.5 => "0,5×",
        1.0 => "1×",
        1.5 => "1,5×",
        2.0 => "2×",
        _ => "—",
    }
}

pub fn format_count(value: Option<u64>) -> String {
    let Some(value) = value else {
        return "—".into();
    };
    if value >= 1_000_000 {
        format!("{:.1} mln", value as f64 / 1_000_000.0)
    } else if value >= 10_000 {
        format!("{:.1} tys.", value as f64 / 1000.0)
    } else {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn center(rect: Rect) -> (f32, f32) {
        (
            (rect.left + rect.right) * 0.5,
            (rect.top + rect.bottom) * 0.5,
        )
    }
    fn overlap(a: Rect, b: Rect) -> bool {
        a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top
    }

    #[test]
    fn supported_sizes_keep_native_panels_away_from_video_and_controls() {
        for (w, h) in [
            (760.0, 520.0),
            (900.0, 520.0),
            (1080.0, 720.0),
            (1600.0, 1000.0),
        ] {
            let l = Layout::new(w, h);
            let details = l.details.expect("minimum application window fits details");
            for r in [
                l.video,
                l.previous,
                l.next,
                l.bookmark,
                l.volume,
                l.progress,
                l.playback,
                l.playback_rate,
                l.mute,
            ] {
                assert!(
                    r.left >= l.sidebar.right
                        && r.right <= w
                        && r.top >= 0.0
                        && r.bottom <= h - 36.0
                );
                assert!(!overlap(r, details));
            }
            assert!(l.bookmarks.bottom < l.account.top);
            assert!(l.account.bottom < l.open_file.top);
            assert!(l.rows.iter().all(|row| row.bottom < l.account.top));
            assert!(!overlap(l.refresh, l.capabilities));
            assert!(!l.detail_rows.is_empty());
            assert!(l.playback_rate.left - 8.0 - (l.playback.right + 12.0) >= 64.0);
        }
    }

    #[test]
    fn metadata_only_posts_keep_navigation_but_disable_playback_and_seek() {
        let l = Layout::new(1100.0, 760.0);
        let mut v = UiSnapshot::default();
        v.native.has_post = true;
        let actions = l.focusable_actions_view(&v);
        assert!(actions.contains(&UiAction::ShowComments));
        assert!(actions.contains(&UiAction::ToggleBookmark));
        assert!(!actions.contains(&UiAction::TogglePlayback));
        let (x, y) = center(l.video);
        assert_eq!(l.hit_test_view(&v, x, y), None);
        let (x, y) = center(l.progress);
        assert_eq!(l.hit_test_view(&v, x, y), None);
        v.has_video = true;
        assert_eq!(l.hit_test_view(&v, x, y), Some(UiAction::Seek(0.5)));
    }

    #[test]
    fn photo_navigation_has_native_hit_targets_without_video_controls() {
        for (width, height) in [(760.0, 520.0), (900.0, 520.0), (1200.0, 800.0)] {
            let mut view = UiSnapshot {
                photo: Some(PhotoView {
                    post_identity: "photo-123".into(),
                    index: 0,
                    count: 2,
                    ready: true,
                }),
                ..UiSnapshot::default()
            };
            view.native.has_post = true;
            let layout = Layout::new(width, height).with_view(&view);
            let actions = layout.focusable_actions_view(&view);
            assert!(actions.contains(&UiAction::Account));
            assert!(actions.contains(&UiAction::PhotoNext));
            assert!(!actions.contains(&UiAction::PhotoPrevious));
            assert!(!actions.contains(&UiAction::TogglePlayback));
            let (x, y) = center(layout.photo_next);
            assert_eq!(layout.hit_test_view(&view, x, y), Some(UiAction::PhotoNext));
            assert!(!overlap(layout.photo_next, layout.video));
            assert!(!overlap(layout.photo_previous, layout.photo_counter));
            assert!(!overlap(layout.photo_next, layout.photo_counter));
            view.photo.as_mut().unwrap().index = 1;
            assert_eq!(layout.hit_test_view(&view, x, y), None);
            let (x, y) = center(layout.photo_previous);
            assert_eq!(
                layout.hit_test_view(&view, x, y),
                Some(UiAction::PhotoPrevious)
            );
            view.photo = None;
            assert_eq!(layout.hit_test_view(&view, x, y), None);
        }
    }

    #[test]
    fn photo_audio_controls_remain_distinct_from_image_navigation_at_small_sizes() {
        for (width, height) in [
            (744.0, 520.0),
            (760.0, 560.0),
            (900.0, 520.0),
            (1280.0, 800.0),
        ] {
            let mut view = UiSnapshot {
                photo: Some(PhotoView {
                    post_identity: "photo-a".into(),
                    index: 1,
                    count: 3,
                    ready: true,
                }),
                has_audio: true,
                duration: 29.0,
                ..UiSnapshot::default()
            };
            view.native.has_post = true;
            let layout = Layout::new(width, height).with_view(&view);
            let controls = [
                layout.photo_previous,
                layout.photo_counter,
                layout.photo_next,
                layout.progress,
                layout.playback,
                layout.playback_rate,
                layout.mute,
                layout.volume,
            ];
            for (index, rect) in controls.iter().enumerate() {
                assert!(rect.left >= layout.sidebar.right && rect.right <= width);
                assert!(rect.top >= layout.video.bottom && rect.bottom <= height - 36.0);
                assert!(
                    !layout
                        .details
                        .is_some_and(|details| overlap(*rect, details))
                );
                for other in &controls[index + 1..] {
                    assert!(!overlap(*rect, *other));
                }
            }
            for (rect, action) in [
                (layout.photo_previous, UiAction::PhotoPrevious),
                (layout.photo_next, UiAction::PhotoNext),
                (layout.playback, UiAction::TogglePlayback),
                (layout.playback_rate, UiAction::CyclePlaybackRate),
                (layout.mute, UiAction::ToggleMute),
                (layout.progress, UiAction::Seek(0.5)),
                (layout.volume, UiAction::Volume(0.5)),
            ] {
                let (x, y) = center(rect);
                assert_eq!(layout.hit_test_view(&view, x, y), Some(action));
            }
            let (x, y) = center(layout.video);
            assert_eq!(layout.hit_test_view(&view, x, y), None);
            view.has_audio = false;
            view.audio_loading = true;
            let pending = Layout::new(width, height).with_view(&view);
            assert_eq!(layout.video, pending.video);
            assert_eq!(layout.photo_next, pending.photo_next);
            let (x, y) = center(pending.playback);
            assert_eq!(pending.hit_test_view(&view, x, y), None);
            assert!(
                !pending
                    .focusable_actions_view(&view)
                    .contains(&UiAction::TogglePlayback)
            );
            assert!(
                !pending
                    .focusable_actions_view(&view)
                    .contains(&UiAction::CyclePlaybackRate)
            );
        }
    }

    #[test]
    fn native_hit_targets_match_available_actions_and_scroll_bounds() {
        for (w, h) in [(760.0, 520.0), (1100.0, 760.0)] {
            let l = Layout::new(w, h);
            let mut v = UiSnapshot::default();
            v.native.has_post = true;
            v.native.can_refresh = true;
            v.native.can_copy_link = true;
            v.native.detail_lines = (0..50).map(|n| n.to_string()).collect();
            v.native.detail_offset = 3;
            for action in l.focusable_actions_view(&v) {
                let rect = l.action_bounds_view(&v, action).unwrap();
                let (x, y) = center(rect);
                assert_eq!(l.hit_test_view(&v, x, y), Some(action));
            }
            v.native.detail_offset = usize::MAX;
            assert!(
                !l.focusable_actions_view(&v)
                    .contains(&UiAction::DetailsDown)
            );
            v.native.detail_offset = 0;
            assert!(!l.focusable_actions_view(&v).contains(&UiAction::DetailsUp));
            v.native.can_refresh = false;
            v.native.can_copy_link = false;
            let (x, y) = center(l.refresh);
            assert_eq!(l.hit_test_view(&v, x, y), None);
            let (x, y) = center(l.copy_link);
            assert_eq!(l.hit_test_view(&v, x, y), None);
        }
    }

    #[test]
    fn unknown_counts_are_not_zero_and_invalid_times_are_safe() {
        assert_eq!(format_count(None), "—");
        assert_eq!(format_count(Some(0)), "0");
        assert_eq!(format_count(Some(12500)), "12.5 tys.");
        assert_eq!(format_time(f64::NAN), "0:00");
        assert_eq!(format_time(f64::INFINITY), "0:00");
        assert_eq!(format_time(-6.0), "0:00");
        assert_eq!(format_time(83.9), "1:23");
        assert_eq!(format_time(3700.0), "1:01:40");
    }

    #[test]
    fn more_comments_and_copy_link_never_share_an_active_hit_target() {
        let layout = Layout::new(1100.0, 760.0);
        let mut view = UiSnapshot::default();
        view.native.can_copy_link = true;
        view.native.can_more_comments = true;
        let (x, y) = center(layout.copy_link);
        assert_eq!(layout.hit_test_view(&view, x, y), Some(UiAction::CopyLink));
        view.native.panel = NativePanel::Comments;
        assert_eq!(
            layout.hit_test_view(&view, x, y),
            Some(UiAction::MoreComments)
        );
        let actions = layout.focusable_actions_view(&view);
        assert!(actions.contains(&UiAction::MoreComments));
        assert!(!actions.contains(&UiAction::CopyLink));
        view.native.can_more_comments = false;
        assert_eq!(layout.hit_test_view(&view, x, y), Some(UiAction::CopyLink));
    }

    #[test]
    fn reply_links_follow_visible_fragment_indices_and_thread_navigation() {
        for (width, height) in [(760.0, 520.0), (1100.0, 760.0)] {
            let layout = Layout::new(width, height);
            let mut view = UiSnapshot::default();
            view.native.has_post = true;
            view.native.panel = NativePanel::Comments;
            view.native.can_copy_link = true;
            view.native.detail_lines = (0..30).map(|index| format!("Fragment {index}")).collect();
            view.native.detail_reply_links = vec![None; 30];
            for index in [0, 3, 29] {
                view.native.detail_reply_links[index] = Some(ReplyLink {
                    video_id: "video".into(),
                    parent_id: format!("parent-{index}"),
                    author: "author".into(),
                });
            }
            view.native.detail_offset = 3;
            let (x, y) = center(layout.detail_rows[0]);
            assert_eq!(
                layout.hit_test_view(&view, x, y),
                Some(UiAction::OpenReplies(3))
            );
            assert!(
                layout
                    .action_bounds_view(&view, UiAction::OpenReplies(0))
                    .is_none()
            );
            assert!(
                layout
                    .action_bounds_view(&view, UiAction::OpenReplies(29))
                    .is_none()
            );
            assert!(
                layout
                    .action_bounds_view(&view, UiAction::OpenReplies(4))
                    .is_none()
            );
            for action in layout.focusable_actions_view(&view) {
                let (x, y) = center(layout.action_bounds_view(&view, action).unwrap());
                assert_eq!(layout.hit_test_view(&view, x, y), Some(action));
            }

            view.native.panel = NativePanel::Replies;
            view.native.reply_context = view.native.detail_reply_links[3].clone();
            view.native.can_more_replies = true;
            let actions = layout.focusable_actions_view(&view);
            assert!(actions.contains(&UiAction::BackToComments));
            assert!(actions.contains(&UiAction::MoreReplies));
            assert!(!actions.contains(&UiAction::CopyLink));
            assert!(
                !actions
                    .iter()
                    .any(|action| matches!(action, UiAction::OpenReplies(_)))
            );
            for action in actions {
                let (x, y) = center(layout.action_bounds_view(&view, action).unwrap());
                assert_eq!(layout.hit_test_view(&view, x, y), Some(action));
            }
            view.native.can_more_replies = false;
            let (x, y) = center(layout.copy_link);
            assert_eq!(layout.hit_test_view(&view, x, y), Some(UiAction::CopyLink));
        }
    }

    #[test]
    fn history_and_local_search_controls_fit_without_retargeting_network_search() {
        for (width, height) in [(744.0, 520.0), (900.0, 520.0), (1140.0, 860.0)] {
            let mut view = UiSnapshot::default();
            view.native.section = NativeSection::History;
            view.native.local_view = true;
            view.native.has_post = true;
            view.native.local_query = "caption".into();
            view.native.can_clear_history = true;
            view.native.can_remove_local = true;
            let layout = Layout::new(width, height).with_view(&view);
            assert!(layout.history.bottom < layout.account.top);
            let toolbar = [
                layout.library_search,
                layout.clear_library_search,
                layout.remove_local,
                layout.clear_history,
            ];
            for (index, rect) in toolbar.iter().enumerate() {
                assert!(rect.left >= layout.sidebar.right && rect.right <= width - 24.0);
                assert!(rect.bottom <= layout.player_area.top);
                for other in &toolbar[index + 1..] {
                    assert!(!overlap(*rect, *other));
                }
            }
            for action in [
                UiAction::Search,
                UiAction::ToggleFullscreen,
                UiAction::PlaybackSettings,
                UiAction::SearchLibrary,
                UiAction::ShowHistory,
                UiAction::ClearLibrarySearch,
                UiAction::ClearHistory,
                UiAction::RemoveLocal,
            ] {
                assert!(layout.focusable_actions_view(&view).contains(&action));
                let (x, y) = center(layout.action_bounds_view(&view, action).unwrap());
                assert_eq!(layout.hit_test_view(&view, x, y), Some(action));
            }
            for (index, rect) in [
                layout.refresh,
                layout.fullscreen,
                layout.settings,
                layout.capabilities,
            ]
            .iter()
            .enumerate()
            {
                assert!(rect.left >= layout.player_area.left && rect.right <= width - 24.0);
                assert!(rect.bottom < layout.library_search.top);
                for other in [
                    layout.refresh,
                    layout.fullscreen,
                    layout.settings,
                    layout.capabilities,
                ]
                .iter()
                .skip(index + 1)
                {
                    assert!(!overlap(*rect, *other));
                }
            }
            view.is_fullscreen = true;
            let fullscreen_layout = Layout::new(width, height).with_view(&view);
            let (x, y) = center(fullscreen_layout.fullscreen);
            assert_eq!(
                fullscreen_layout.hit_test_view(&view, x, y),
                Some(UiAction::ToggleFullscreen)
            );
            view.native.local_view = false;
            view.native.can_clear_history = false;
            view.native.can_remove_local = false;
            let actions = layout.focusable_actions_view(&view);
            assert!(!actions.contains(&UiAction::ClearLibrarySearch));
            assert!(!actions.contains(&UiAction::ClearHistory));
            assert!(!actions.contains(&UiAction::RemoveLocal));
            assert!(actions.contains(&UiAction::SearchLibrary));
        }
    }
}
