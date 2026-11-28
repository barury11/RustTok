//! Small, retained application view model and DPI-independent hit testing.
//!
//! The drawing backend lives in `renderer`; this module is platform independent.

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
}

#[derive(Clone, Debug, Default)]
pub struct UiEntry {
    pub title: String,
    pub author: String,
    pub bookmarked: bool,
}

#[derive(Clone, Debug)]
pub struct UiSnapshot {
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
            let mut y = 256.0;
            while y + 54.0 < open_file.top - 16.0 {
                rows.push(Rect::new(16.0, y, nav_right, y + 54.0));
                y += 60.0;
            }
        }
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
        let mut actions = vec![UiAction::ShowAll, UiAction::ShowBookmarks];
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
}
