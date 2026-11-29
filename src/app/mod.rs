//! Platform-independent application state. No renderer, network, or COM calls.

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::tiktok::Video;

pub const MAX_SESSION_ITEMS: usize = 10_000;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    pub videos: Vec<Video>,
    pub bookmarks: BTreeSet<String>,
    pub selected: Option<usize>,
    pub volume: f32,
    pub muted: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            version: 1,
            videos: Vec::new(),
            bookmarks: BTreeSet::new(),
            selected: None,
            volume: 0.75,
            muted: false,
        }
    }
}

impl Session {
    /// Bound persisted input before exposing it to the UI or media engine.
    pub fn normalize(&mut self) {
        self.version = 1;
        self.videos.truncate(MAX_SESSION_ITEMS);
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            0.75
        };
        if self.selected.is_none_or(|i| i >= self.videos.len()) {
            self.selected = (!self.videos.is_empty()).then_some(0);
        }
        let ids: BTreeSet<_> = self.videos.iter().map(video_key).collect();
        self.bookmarks.retain(|id| ids.contains(id));
    }
}

pub fn video_key(video: &Video) -> String {
    video
        .original_url
        .clone()
        .unwrap_or_else(|| video.source.as_player_source())
}

#[derive(Default)]
pub struct AppState {
    pub session: Session,
    pub bookmarks_only: bool,
    /// A transient service result set. Library and saved items remain intact.
    pub result_keys: Option<BTreeSet<String>>,
}

impl AppState {
    pub fn new(mut session: Session) -> Self {
        session.normalize();
        Self {
            session,
            bookmarks_only: false,
            result_keys: None,
        }
    }

    pub fn current(&self) -> Option<&Video> {
        self.session
            .selected
            .and_then(|i| self.session.videos.get(i))
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        self.session
            .videos
            .iter()
            .enumerate()
            .filter(|(_, v)| {
                self.result_keys
                    .as_ref()
                    .is_none_or(|keys| keys.contains(&video_key(v)))
            })
            .filter(|(_, v)| !self.bookmarks_only || self.is_bookmarked(v))
            .map(|(i, _)| i)
            .collect()
    }

    pub fn is_bookmarked(&self, video: &Video) -> bool {
        self.session.bookmarks.contains(&video_key(video))
    }

    pub fn toggle_bookmark(&mut self) -> bool {
        let Some(key) = self.current().map(video_key) else {
            return false;
        };
        if !self.session.bookmarks.remove(&key) {
            self.session.bookmarks.insert(key);
            true
        } else {
            false
        }
    }

    /// Adds imports without throwing away saved items. Returns the selected index.
    pub fn append(&mut self, videos: Vec<Video>) -> Option<usize> {
        let mut first = None;
        let mut existing: HashMap<String, usize> = self
            .session
            .videos
            .iter()
            .enumerate()
            .map(|(index, video)| (video_key(video), index))
            .collect();
        for video in videos {
            let key = video_key(&video);
            if let Some(&index) = existing.get(&key) {
                // Public CDN URLs expire. Reimport replaces the playback URL
                // while the stable page identity keeps bookmarks intact.
                self.session.videos[index] = video;
                first.get_or_insert(index);
                continue;
            }
            if self.session.videos.len() >= MAX_SESSION_ITEMS {
                break;
            }
            first.get_or_insert(self.session.videos.len());
            existing.insert(key, self.session.videos.len());
            self.session.videos.push(video);
        }
        if let Some(index) = first {
            self.session.selected = Some(index);
            self.bookmarks_only = false;
        }
        first
    }

    /// Navigation is bounded; reaching the end never wraps unexpectedly.
    pub fn neighbor(&self, forward: bool) -> Option<usize> {
        let visible = self.visible_indices();
        let Some(current) = self.session.selected else {
            return visible.first().copied();
        };
        let Some(position) = visible.iter().position(|&i| i == current) else {
            return visible.first().copied();
        };
        if forward {
            visible.get(position + 1).copied()
        } else {
            position
                .checked_sub(1)
                .and_then(|p| visible.get(p))
                .copied()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tiktok::MediaSource;

    fn video(id: &str) -> Video {
        Video {
            id: id.into(),
            author: "Test".into(),
            caption: id.into(),
            source: MediaSource::Local(std::path::PathBuf::from(format!("{id}.mp4"))),
            original_url: None,
            duration: None,
        }
    }

    #[test]
    fn imports_deduplicate_without_losing_bookmarks() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b")]);
        assert!(state.toggle_bookmark());
        state.append(vec![video("a"), video("c")]);
        assert_eq!(state.session.videos.len(), 3);
        assert_eq!(state.session.selected, Some(0));
        assert!(state.is_bookmarked(state.current().unwrap()));
    }

    #[test]
    fn filtered_navigation_does_not_select_hidden_items_or_wrap() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b"), video("c")]);
        state.toggle_bookmark();
        state.session.selected = Some(2);
        state.toggle_bookmark();
        state.bookmarks_only = true;
        assert_eq!(state.neighbor(true), None);
        assert_eq!(state.neighbor(false), Some(0));
        state.session.selected = Some(0);
        assert_eq!(state.neighbor(true), Some(2));
        assert_eq!(state.neighbor(false), None);
    }

    #[test]
    fn damaged_preferences_cannot_select_outside_the_playlist() {
        let mut session = Session {
            videos: vec![video("a")],
            selected: Some(99),
            volume: f32::NAN,
            ..Session::default()
        };
        session.bookmarks.insert("missing".into());
        session.normalize();
        assert_eq!(session.selected, Some(0));
        assert_eq!(session.volume, 0.75);
        assert!(session.bookmarks.is_empty());
    }

    #[test]
    fn service_results_do_not_discard_library_or_saved_items() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b"), video("c")]);
        state.toggle_bookmark();
        state.result_keys = Some(BTreeSet::from([video_key(&video("b"))]));
        assert_eq!(state.visible_indices(), vec![1]);
        assert_eq!(state.neighbor(true), Some(1));
        state.result_keys = Some(BTreeSet::new());
        assert!(state.visible_indices().is_empty());
        state.result_keys = None;
        state.bookmarks_only = true;
        assert_eq!(state.visible_indices(), vec![0]);
        assert_eq!(state.session.videos.len(), 3);
    }

    #[test]
    fn reimport_refreshes_expiring_source_without_removing_bookmark() {
        let mut original = video("a");
        original.original_url = Some("https://www.tiktok.com/@example/video/123456789".into());
        let mut state = AppState::default();
        state.append(vec![original.clone()]);
        state.toggle_bookmark();
        original.source = MediaSource::Https("https://example.com/refreshed.mp4".into());
        state.append(vec![original.clone()]);
        assert_eq!(state.session.videos.len(), 1);
        assert_eq!(state.current().unwrap().source, original.source);
        assert!(state.is_bookmarked(state.current().unwrap()));
    }
}
