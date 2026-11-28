//! Small, retained application view model and DPI-independent hit testing.
//!
//! The drawing backend lives in `renderer`; this module is platform independent.

use crate::online::{OnlinePage, OnlineStatus, OnlineView};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiAction {
    OpenFile,
    ImportUrl,
    Previous,
    Next,
    TogglePlayback,
    ToggleMute,
    ToggleBookmark,
    Seek(f32),
    Volume(f32),
    Select(usize),
    ShowAll,
    ShowBookmarks,
    ShowHelp,
    OpenOnline(OnlinePage),
    OnlineSearch,
    OnlineBack,
    OnlineForward,
    OnlineReload,
    OnlineExternal,
    OnlineRetry,
    OnlineInstallRuntime,
    ShowLocal,
    OnlineFocus,
}

#[derive(Clone, Debug, Default)]
pub struct UiEntry {
    pub title: String,
    pub author: String,
    pub bookmarked: bool,
}

#[derive(Clone, Debug)]
pub struct UiSnapshot {
    /// None keeps the lightweight local player active. The online page is owned
    /// by WebView2; this snapshot describes only the surrounding native chrome.
    pub online: Option<OnlineView>,
    pub title: String,
    pub author: String,
    pub caption: String,
    pub status: String,
    pub current_time: f64,
    pub duration: f64,
    pub paused: bool,
    pub muted: bool,
    pub volume: f32,
    pub has_video: bool,
    pub is_loading: bool,
    pub bookmarked: bool,
    pub bookmarks_only: bool,
    pub entries: Vec<UiEntry>,
    /// Number of items in the filtered playlist, before visible-row slicing.
    pub total_items: usize,
    /// Index of the first visible row in that filtered playlist.
    pub list_offset: usize,
    pub current_index: Option<usize>,
    pub focused: Option<UiAction>,
    pub hovered: Option<UiAction>,
}

impl Default for UiSnapshot {
    fn default() -> Self {
        Self {
            online: None,
            title: String::new(),
            author: String::new(),
            caption: String::new(),
            status: "Gotowy".to_owned(),
            current_time: 0.0,
            duration: 0.0,
            paused: true,
            muted: false,
            volume: 1.0,
            has_video: false,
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
    pub video: Rect,
    pub previous: Rect,
    pub next: Rect,
    pub bookmark: Rect,
    pub playback: Rect,
    pub progress: Rect,
    pub mute: Rect,
    pub volume: Rect,
    pub open_file: Rect,
    pub import_url: Rect,
    pub all: Rect,
    pub bookmarks: Rect,
    pub help: Rect,
    pub empty_open: Rect,
    pub empty_import: Rect,
    pub rows: Vec<Rect>,
    pub online_entry: Rect,
    pub online_content: Rect,
    pub online_address: Rect,
    pub online_nav: Vec<(Rect, UiAction)>,
    pub online_back: Rect,
    pub online_forward: Rect,
    pub online_reload: Rect,
    pub online_external: Rect,
    pub online_retry: Rect,
    pub online_error_external: Rect,
    pub online_install_runtime: Rect,
    pub online_local: Rect,
}

impl Layout {
    pub fn new(width: f32, height: f32) -> Self {
        let width = width.max(320.0);
        let height = height.max(360.0);
        let compact = width < 900.0;
        let sidebar_width = if compact { 76.0 } else { 228.0 };
        let sidebar = Rect::new(0.0, 0.0, sidebar_width, height - 36.0);
        let main_left = sidebar_width + 28.0;
        let main_right = width - 28.0;
        let stage_top = 108.0;
        let stage_bottom = height - 130.0;
        let card_height = (stage_bottom - stage_top).max(160.0);
        let card_width = (card_height * 9.0 / 16.0).min((main_right - main_left - 90.0).max(110.0));
        let card_height = card_width * 16.0 / 9.0;
        let left = main_left + (main_right - main_left - card_width - 76.0) * 0.5;
        let top = stage_top + ((stage_bottom - stage_top - card_height) * 0.5).max(0.0);
        let video = Rect::new(left, top, left + card_width, top + card_height);
        let action_left = video.right + 18.0;
        let middle = video.top + video.height() * 0.5;
        let previous = Rect::new(
            action_left,
            middle - 100.0,
            action_left + 44.0,
            middle - 56.0,
        );
        let next = Rect::new(action_left, middle - 42.0, action_left + 44.0, middle + 2.0);
        let bookmark = Rect::new(
            action_left,
            middle + 34.0,
            action_left + 44.0,
            middle + 78.0,
        );
        let progress = Rect::new(
            main_left + 2.0,
            height - 100.0,
            main_right - 2.0,
            height - 84.0,
        );
        let playback = Rect::new(main_left, height - 77.0, main_left + 36.0, height - 41.0);
        let mute = Rect::new(
            main_right - 138.0,
            height - 77.0,
            main_right - 102.0,
            height - 41.0,
        );
        let volume = Rect::new(main_right - 92.0, height - 68.0, main_right, height - 50.0);
        let nav_right = sidebar_width - 16.0;
        let all = Rect::new(16.0, 104.0, nav_right, 148.0);
        let bookmarks = Rect::new(16.0, 154.0, nav_right, 198.0);
        let online_entry = Rect::new(16.0, 204.0, nav_right, 248.0);
        let open_file = Rect::new(16.0, height - 164.0, nav_right, height - 122.0);
        let import_url = Rect::new(16.0, height - 114.0, nav_right, height - 72.0);
        let help = Rect::new(
            sidebar_width - 40.0,
            height - 64.0,
            sidebar_width - 16.0,
            height - 40.0,
        );
        let center = main_left + (main_right - main_left) * 0.5;
        let empty_open = Rect::new(center - 154.0, middle + 70.0, center - 6.0, middle + 112.0);
        let empty_import = Rect::new(center + 6.0, middle + 70.0, center + 154.0, middle + 112.0);
        let mut rows = Vec::new();
        if !compact {
            let mut y = 306.0;
            while y + 54.0 < open_file.top - 16.0 {
                rows.push(Rect::new(16.0, y, nav_right, y + 54.0));
                y += 60.0;
            }
        }
        let online_left = sidebar_width + 16.0;
        let online_right = width - 16.0;
        let online_content = Rect::new(online_left, 136.0, online_right, height - 52.0);
        let online_address = Rect::new(online_left + 132.0, 84.0, online_right, 120.0);
        let online_back = Rect::new(online_left, 84.0, online_left + 36.0, 120.0);
        let online_forward = Rect::new(online_left + 44.0, 84.0, online_left + 80.0, 120.0);
        let online_reload = Rect::new(online_left + 88.0, 84.0, online_left + 124.0, 120.0);
        let online_external = Rect::new(online_right - 172.0, 24.0, online_right, 62.0);
        let online_local = Rect::new(16.0, height - 116.0, nav_right, height - 74.0);
        let nav_step = ((height - 232.0) / 8.0).clamp(23.0, 46.0);
        let online_nav = [
            UiAction::OpenOnline(OnlinePage::ForYou),
            UiAction::OpenOnline(OnlinePage::Following),
            UiAction::OpenOnline(OnlinePage::Explore),
            UiAction::OnlineSearch,
            UiAction::OpenOnline(OnlinePage::Live),
            UiAction::OpenOnline(OnlinePage::Messages),
            UiAction::OpenOnline(OnlinePage::Studio),
            UiAction::OpenOnline(OnlinePage::Login),
        ]
        .into_iter()
        .enumerate()
        .map(|(index, action)| {
            let top = 100.0 + index as f32 * nav_step;
            (
                Rect::new(16.0, top, nav_right, top + nav_step - 4.0),
                action,
            )
        })
        .collect();
        let error_center = (online_content.left + online_content.right) * 0.5;
        // Keep failure controls above the status bar even at the minimum size.
        let error_buttons_top =
            online_content.top + ((online_content.height() - 312.0) * 0.5).max(0.0) + 198.0;
        let online_retry = Rect::new(
            error_center - 167.0,
            error_buttons_top,
            error_center - 15.0,
            error_buttons_top + 40.0,
        );
        let online_error_external = Rect::new(
            error_center + 1.0,
            error_buttons_top,
            error_center + 177.0,
            error_buttons_top + 40.0,
        );
        let online_install_runtime = Rect::new(
            error_center - 142.0,
            error_buttons_top + 52.0,
            error_center + 142.0,
            error_buttons_top + 88.0,
        );
        Self {
            width,
            height,
            sidebar,
            compact,
            video,
            previous,
            next,
            bookmark,
            playback,
            progress,
            mute,
            volume,
            open_file,
            import_url,
            all,
            bookmarks,
            help,
            empty_open,
            empty_import,
            rows,
            online_entry,
            online_content,
            online_address,
            online_nav,
            online_back,
            online_forward,
            online_reload,
            online_external,
            online_retry,
            online_error_external,
            online_install_runtime,
            online_local,
        }
    }

    /// Pointer coordinates are DIPs. The caller divides physical coordinates by DPI/96.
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
        let common = [
            (self.open_file, UiAction::OpenFile),
            (self.import_url, UiAction::ImportUrl),
            (self.all, UiAction::ShowAll),
            (self.bookmarks, UiAction::ShowBookmarks),
            (self.online_entry, UiAction::OpenOnline(OnlinePage::ForYou)),
            (self.help, UiAction::ShowHelp),
        ];
        for (rect, action) in common {
            if rect.contains(x, y) {
                return Some(action);
            }
        }
        if !has_video && !is_loading {
            if self.empty_open.contains(x, y) {
                return Some(UiAction::OpenFile);
            }
            if self.empty_import.contains(x, y) {
                return Some(UiAction::ImportUrl);
            }
        } else if has_video {
            for (rect, action) in [
                (self.previous, UiAction::Previous),
                (self.next, UiAction::Next),
                (self.bookmark, UiAction::ToggleBookmark),
                (self.playback, UiAction::TogglePlayback),
                (self.mute, UiAction::ToggleMute),
                (self.video, UiAction::TogglePlayback),
            ] {
                if rect.contains(x, y) {
                    return Some(action);
                }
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
        self.rows
            .iter()
            .position(|row| row.contains(x, y))
            .map(UiAction::Select)
    }

    pub fn focusable_actions(&self, item_count: usize, has_video: bool) -> Vec<UiAction> {
        let mut actions = vec![
            UiAction::ShowAll,
            UiAction::ShowBookmarks,
            UiAction::OpenOnline(OnlinePage::ForYou),
        ];
        actions.extend((0..item_count.min(self.rows.len())).map(UiAction::Select));
        actions.extend([UiAction::OpenFile, UiAction::ImportUrl]);
        if has_video {
            actions.extend([
                UiAction::Previous,
                UiAction::Next,
                UiAction::ToggleBookmark,
                UiAction::TogglePlayback,
                UiAction::ToggleMute,
            ]);
        }
        actions.push(UiAction::ShowHelp);
        actions
    }

    /// Hit testing must follow the visible mode. In particular, local playback
    /// controls never remain active under the online browser or its error pane.
    pub fn hit_test_view(&self, view: &UiSnapshot, x: f32, y: f32) -> Option<UiAction> {
        let Some(online) = &view.online else {
            return self.hit_test_state(x, y, view.has_video, view.is_loading);
        };
        for (rect, action) in &self.online_nav {
            if rect.contains(x, y) {
                return Some(*action);
            }
        }
        for (rect, action) in [
            (self.online_local, UiAction::ShowLocal),
            (self.online_external, UiAction::OnlineExternal),
            (self.help, UiAction::ShowHelp),
        ] {
            if rect.contains(x, y) {
                return Some(action);
            }
        }
        match online.status {
            OnlineStatus::Ready => {
                for (rect, action, enabled) in [
                    (self.online_back, UiAction::OnlineBack, online.can_go_back),
                    (
                        self.online_forward,
                        UiAction::OnlineForward,
                        online.can_go_forward,
                    ),
                    (self.online_reload, UiAction::OnlineReload, true),
                    (self.online_content, UiAction::OnlineFocus, true),
                ] {
                    if enabled && rect.contains(x, y) {
                        return Some(action);
                    }
                }
            }
            OnlineStatus::Failed | OnlineStatus::RuntimeMissing => {
                if self.online_retry.contains(x, y) {
                    return Some(UiAction::OnlineRetry);
                }
                if self.online_error_external.contains(x, y) {
                    return Some(UiAction::OnlineExternal);
                }
                if online.status == OnlineStatus::RuntimeMissing
                    && self.online_install_runtime.contains(x, y)
                {
                    return Some(UiAction::OnlineInstallRuntime);
                }
            }
            OnlineStatus::Starting => {}
        }
        None
    }

    pub fn focusable_actions_view(&self, view: &UiSnapshot) -> Vec<UiAction> {
        let Some(online) = &view.online else {
            return self.focusable_actions(view.entries.len(), view.has_video);
        };
        let mut actions: Vec<_> = self.online_nav.iter().map(|(_, action)| *action).collect();
        actions.push(UiAction::ShowLocal);
        if online.status == OnlineStatus::Ready {
            if online.can_go_back {
                actions.push(UiAction::OnlineBack);
            }
            if online.can_go_forward {
                actions.push(UiAction::OnlineForward);
            }
            actions.push(UiAction::OnlineReload);
            actions.push(UiAction::OnlineFocus);
        }
        actions.push(UiAction::OnlineExternal);
        if matches!(
            online.status,
            OnlineStatus::Failed | OnlineStatus::RuntimeMissing
        ) {
            actions.push(UiAction::OnlineRetry);
        }
        if online.status == OnlineStatus::RuntimeMissing {
            actions.push(UiAction::OnlineInstallRuntime);
        }
        actions.push(UiAction::ShowHelp);
        actions
    }

    /// Bounds for native controls only. Web document accessibility belongs to
    /// the WebView2 window and is not synthesized from website content.
    pub fn action_bounds_view(&self, view: &UiSnapshot, action: UiAction) -> Option<Rect> {
        if view.online.is_some() {
            if let Some((rect, _)) = self.online_nav.iter().find(|(_, item)| *item == action) {
                return Some(*rect);
            }
            return match action {
                UiAction::ShowLocal => Some(self.online_local),
                UiAction::OnlineBack => Some(self.online_back),
                UiAction::OnlineForward => Some(self.online_forward),
                UiAction::OnlineReload => Some(self.online_reload),
                UiAction::OnlineExternal => Some(self.online_external),
                UiAction::OnlineRetry => Some(self.online_retry),
                UiAction::OnlineInstallRuntime => Some(self.online_install_runtime),
                UiAction::OnlineFocus => Some(self.online_content),
                UiAction::ShowHelp => Some(self.help),
                _ => None,
            };
        }
        match action {
            UiAction::OpenFile => Some(self.open_file),
            UiAction::ImportUrl => Some(self.import_url),
            UiAction::Previous => Some(self.previous),
            UiAction::Next => Some(self.next),
            UiAction::TogglePlayback => Some(self.playback),
            UiAction::ToggleMute => Some(self.mute),
            UiAction::ToggleBookmark => Some(self.bookmark),
            UiAction::Seek(_) => Some(self.progress),
            UiAction::Volume(_) => Some(self.volume),
            UiAction::Select(index) => self.rows.get(index).copied(),
            UiAction::ShowAll => Some(self.all),
            UiAction::ShowBookmarks => Some(self.bookmarks),
            UiAction::ShowHelp => Some(self.help),
            UiAction::OpenOnline(OnlinePage::ForYou) => Some(self.online_entry),
            _ => None,
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_keeps_controls_and_video_inside_client_area() {
        for (w, h) in [(760.0, 520.0), (1080.0, 720.0), (1600.0, 1000.0)] {
            let layout = Layout::new(w, h);
            for r in [
                layout.video,
                layout.previous,
                layout.next,
                layout.bookmark,
                layout.volume,
            ] {
                assert!(r.left >= layout.sidebar.right);
                assert!(r.right <= w);
                assert!(r.top >= 0.0);
                assert!(r.bottom <= h);
            }
        }
    }

    #[test]
    fn seek_is_normalized_and_empty_player_is_not_clickable() {
        let l = Layout::new(1100.0, 760.0);
        let x = (l.progress.left + l.progress.right) * 0.5;
        let y = (l.progress.top + l.progress.bottom) * 0.5;
        assert_eq!(l.hit_test_for(x, y, true), Some(UiAction::Seek(0.5)));
        assert_eq!(l.hit_test_for(x, y, false), None);
        let empty_x = (l.empty_open.left + l.empty_open.right) * 0.5;
        let empty_y = (l.empty_open.top + l.empty_open.bottom) * 0.5;
        assert_eq!(
            l.hit_test_state(empty_x, empty_y, false, false),
            Some(UiAction::OpenFile)
        );
        assert_eq!(l.hit_test_state(empty_x, empty_y, false, true), None);
        assert_eq!(l.hit_test(-1.0, -1.0), None);
    }

    #[test]
    fn invalid_media_times_are_safe() {
        assert_eq!(format_time(f64::NAN), "0:00");
        assert_eq!(format_time(f64::INFINITY), "0:00");
        assert_eq!(format_time(-6.0), "0:00");
        assert_eq!(format_time(83.9), "1:23");
        assert_eq!(format_time(3700.0), "1:01:40");
    }

    fn online_view(status: OnlineStatus) -> UiSnapshot {
        let mut online = OnlineView::starting(OnlinePage::ForYou, OnlinePage::ForYou.url().into());
        online.status = status;
        UiSnapshot {
            online: Some(online),
            // A retained local video must not activate invisible native controls.
            has_video: true,
            entries: vec![UiEntry::default()],
            ..UiSnapshot::default()
        }
    }

    fn center(rect: Rect) -> (f32, f32) {
        (
            (rect.left + rect.right) * 0.5,
            (rect.top + rect.bottom) * 0.5,
        )
    }

    #[test]
    fn online_content_leaves_native_navigation_and_fallback_visible() {
        for (width, height) in [
            (760.0, 520.0),
            (900.0, 600.0),
            (1100.0, 760.0),
            (1600.0, 1000.0),
        ] {
            let layout = Layout::new(width, height);
            let view = online_view(OnlineStatus::RuntimeMissing);
            for action in layout.focusable_actions_view(&view) {
                let rect = layout
                    .action_bounds_view(&view, action)
                    .expect("visible action bounds");
                assert!(rect.left >= 0.0 && rect.top >= 0.0, "{action:?}");
                assert!(
                    rect.right <= width && rect.bottom <= height - 36.0,
                    "{action:?}"
                );
                let (x, y) = center(rect);
                assert_eq!(layout.hit_test_view(&view, x, y), Some(action));
            }
            let nav_last = layout.online_nav.last().unwrap().0;
            assert!(nav_last.bottom < layout.online_local.top);
            assert!(layout.online_local.bottom < layout.help.top);
            assert!(layout.online_address.bottom < layout.online_content.top);
            assert!(layout.online_content.left > layout.sidebar.right);
            assert!(layout.online_install_runtime.bottom < layout.online_content.bottom);
        }
    }

    #[test]
    fn online_mode_disables_hidden_player_actions_and_unavailable_history() {
        let layout = Layout::new(1100.0, 760.0);
        let mut view = online_view(OnlineStatus::Ready);
        let (x, y) = center(layout.online_back);
        assert_eq!(layout.hit_test_view(&view, x, y), None);
        assert!(
            !layout
                .focusable_actions_view(&view)
                .contains(&UiAction::OnlineBack)
        );
        let (x, y) = center(layout.video);
        assert_eq!(
            layout.hit_test_view(&view, x, y),
            Some(UiAction::OnlineFocus)
        );
        assert!(
            !layout
                .focusable_actions_view(&view)
                .contains(&UiAction::TogglePlayback)
        );
        assert!(
            !layout
                .focusable_actions_view(&view)
                .contains(&UiAction::Select(0))
        );
        view.online.as_mut().unwrap().can_go_back = true;
        let (x, y) = center(layout.online_back);
        assert_eq!(
            layout.hit_test_view(&view, x, y),
            Some(UiAction::OnlineBack)
        );
        assert!(
            layout
                .focusable_actions_view(&view)
                .contains(&UiAction::OnlineBack)
        );
    }

    #[test]
    fn retry_and_runtime_controls_follow_the_visible_failure_state() {
        let layout = Layout::new(1100.0, 760.0);
        let (retry_x, retry_y) = center(layout.online_retry);
        let (install_x, install_y) = center(layout.online_install_runtime);
        for status in [
            OnlineStatus::Starting,
            OnlineStatus::Failed,
            OnlineStatus::RuntimeMissing,
        ] {
            let view = online_view(status);
            let failed = status != OnlineStatus::Starting;
            assert_eq!(
                layout.hit_test_view(&view, retry_x, retry_y),
                failed.then_some(UiAction::OnlineRetry)
            );
            assert_eq!(
                layout.hit_test_view(&view, install_x, install_y),
                (status == OnlineStatus::RuntimeMissing).then_some(UiAction::OnlineInstallRuntime)
            );
        }
        let local = UiSnapshot::default();
        let (x, y) = center(layout.online_entry);
        assert_eq!(
            layout.hit_test_view(&local, x, y),
            Some(UiAction::OpenOnline(OnlinePage::ForYou))
        );
    }
}
