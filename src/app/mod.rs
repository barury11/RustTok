//! Platform-independent application state. No renderer, network, or COM calls.

pub mod captions;

use std::collections::{BTreeSet, HashMap};

use serde::{Deserialize, Serialize};

use crate::tiktok::{MediaSource, Video, photo::MAX_PHOTOS};

pub const MAX_SESSION_ITEMS: usize = 10_000;
pub const MAX_HISTORY_ITEMS: usize = 1000;
pub const MAX_LOCAL_QUERY_CHARS: usize = 256;
pub const SESSION_VERSION: u32 = 2;

/// An actual presentation recorded by the native UI, not an import or a
/// requested download. The vector's order is MRU; wall-clock changes never
/// reorder it. Resume positions still require the current player's bounds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryEntry {
    pub video_key: String,
    pub watched_at_unix_ms: u64,
    #[serde(default)]
    pub position_seconds: Option<f64>,
    #[serde(default)]
    pub photo_index: Option<usize>,
}

impl HistoryEntry {
    fn normalize_resume(&mut self, is_photo: bool) {
        self.position_seconds = self
            .position_seconds
            .filter(|position| position.is_finite() && *position > 0.0);
        self.photo_index = self
            .photo_index
            .filter(|index| is_photo && *index < MAX_PHOTOS);
    }
}

/// Local library scope. It never selects a TikTok endpoint or impersonates a
/// service search. The filter can also narrow saved items or watch history.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LibraryView {
    #[default]
    All,
    Saved,
    History,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalFilter {
    query: String,
    terms: Vec<String>,
}

impl LocalFilter {
    pub fn new(query: &str) -> Self {
        let query: String = query.chars().take(MAX_LOCAL_QUERY_CHARS).collect();
        let query = query.trim().to_owned();
        let terms = query.split_whitespace().map(str::to_lowercase).collect();
        Self { query, terms }
    }

    pub fn query(&self) -> &str {
        &self.query
    }

    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    fn matches(&self, video: &Video) -> bool {
        if self.is_empty() {
            return true;
        }
        let author = video.author.to_lowercase();
        let caption = video.caption.to_lowercase();
        self.terms
            .iter()
            .all(|term| author.contains(term) || caption.contains(term))
    }
}

/// Counts input items, including refreshes of a key repeated within a batch.
/// Capacity skips do not stop later updates of already known videos.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppendOutcome {
    pub selected: Option<usize>,
    pub added: usize,
    pub refreshed: usize,
    pub skipped_capacity: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RemoveOutcome {
    pub removed: Video,
    pub selected: Option<usize>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub version: u32,
    pub videos: Vec<Video>,
    pub bookmarks: BTreeSet<String>,
    pub history: Vec<HistoryEntry>,
    pub selected: Option<usize>,
    pub volume: f32,
    pub muted: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self {
            version: SESSION_VERSION,
            videos: Vec::new(),
            bookmarks: BTreeSet::new(),
            history: Vec::new(),
            selected: None,
            volume: 0.75,
            muted: false,
        }
    }
}

impl Session {
    /// Bound persisted input before exposing it to the UI or media engine.
    pub fn normalize(&mut self) {
        // Version 1 has no history field. serde(default) supplies an empty
        // list, while normalization preserves all existing library settings.
        self.version = SESSION_VERSION;
        self.videos.truncate(MAX_SESSION_ITEMS);
        self.volume = if self.volume.is_finite() {
            self.volume.clamp(0.0, 1.0)
        } else {
            0.75
        };
        if self.selected.is_none_or(|i| i >= self.videos.len()) {
            self.selected = (!self.videos.is_empty()).then_some(0);
        }
        let videos: HashMap<_, _> = self
            .videos
            .iter()
            .map(|video| {
                (
                    video_key(video),
                    matches!(video.source, MediaSource::Photos(_)),
                )
            })
            .collect();
        self.bookmarks.retain(|id| videos.contains_key(id));
        let mut seen = BTreeSet::new();
        self.history.retain_mut(|entry| {
            let Some(&is_photo) = videos.get(&entry.video_key) else {
                return false;
            };
            if entry.watched_at_unix_ms == 0
                || seen.len() >= MAX_HISTORY_ITEMS
                || !seen.insert(entry.video_key.clone())
            {
                return false;
            }
            entry.normalize_resume(is_photo);
            true
        });
    }

    pub fn history_entry(&self, key: &str) -> Option<&HistoryEntry> {
        self.history.iter().find(|entry| entry.video_key == key)
    }

    fn history_source_is_photo(&self, key: &str) -> Option<bool> {
        // Normal playback updates the selected source. Avoid scanning or
        // converting every local path on each progress checkpoint.
        self.selected
            .and_then(|index| self.videos.get(index))
            .filter(|video| video_matches_key(video, key))
            .or_else(|| {
                self.videos
                    .iter()
                    .find(|video| video_matches_key(video, key))
            })
            .map(|video| matches!(video.source, MediaSource::Photos(_)))
    }

    /// Call once after the first actual Present of a selection. Timestamp zero
    /// and keys outside the library are rejected. Further playback ticks use
    /// update_resume, so polling never promotes an item or creates a watch.
    pub fn record_presented(
        &mut self,
        key: &str,
        watched_at_unix_ms: u64,
        position_seconds: Option<f64>,
        photo_index: Option<usize>,
    ) -> bool {
        if watched_at_unix_ms == 0 {
            return false;
        }
        let Some(is_photo) = self.history_source_is_photo(key) else {
            return false;
        };
        let mut entry = HistoryEntry {
            video_key: key.to_owned(),
            watched_at_unix_ms,
            position_seconds,
            photo_index,
        };
        entry.normalize_resume(is_photo);
        self.history.retain(|previous| previous.video_key != key);
        self.history.insert(0, entry);
        self.history.truncate(MAX_HISTORY_ITEMS);
        true
    }

    /// Update an already observed item without changing its MRU order or watch
    /// timestamp. None clears that resume component. Zero/nonfinite seconds
    /// also mean no resume position; photo index zero is a valid first image.
    pub fn update_resume(
        &mut self,
        key: &str,
        position_seconds: Option<f64>,
        photo_index: Option<usize>,
    ) -> bool {
        let Some(is_photo) = self.history_source_is_photo(key) else {
            return false;
        };
        let Some(entry) = self.history.iter_mut().find(|entry| entry.video_key == key) else {
            return false;
        };
        let previous = (entry.position_seconds, entry.photo_index);
        entry.position_seconds = position_seconds;
        entry.photo_index = photo_index;
        entry.normalize_resume(is_photo);
        previous != (entry.position_seconds, entry.photo_index)
    }

    /// This is only local watch history; imports and saved items are untouched.
    pub fn clear_history(&mut self) -> bool {
        let changed = !self.history.is_empty();
        self.history.clear();
        changed
    }
}

pub fn video_key(video: &Video) -> String {
    video
        .original_url
        .clone()
        .unwrap_or_else(|| video.source.as_player_source())
}

fn video_matches_key(video: &Video, key: &str) -> bool {
    match (&video.original_url, &video.source) {
        (Some(original), _) => original == key,
        (None, MediaSource::Https(url) | MediaSource::Photos(url)) => url == key,
        (None, MediaSource::Local(_)) => video.source.as_player_source() == key,
    }
}

#[derive(Default)]
pub struct AppState {
    pub session: Session,
    pub bookmarks_only: bool,
    pub history_only: bool,
    pub local_filter: LocalFilter,
    /// Keep a history view stable while a newly presented selection changes
    /// the persisted MRU. Re-entering History explicitly refreshes this order.
    history_view_order: Option<Vec<String>>,
    /// A transient service result set. Library and saved items remain intact.
    pub result_keys: Option<BTreeSet<String>>,
}

impl AppState {
    pub fn new(mut session: Session) -> Self {
        session.normalize();
        Self {
            session,
            bookmarks_only: false,
            history_only: false,
            local_filter: LocalFilter::default(),
            history_view_order: None,
            result_keys: None,
        }
    }

    pub fn current(&self) -> Option<&Video> {
        self.session
            .selected
            .and_then(|i| self.session.videos.get(i))
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        // A service result set is separate from local search and history. A
        // remembered local query therefore never hides a TikTok search result.
        let local = self.result_keys.is_none();
        let visible = |&index: &usize| {
            let video = &self.session.videos[index];
            self.result_keys
                .as_ref()
                .is_none_or(|keys| keys.contains(&video_key(video)))
                && (!self.bookmarks_only || self.is_bookmarked(video))
                && (!local || self.local_filter.matches(video))
        };
        if local && self.history_only {
            let indexes: HashMap<_, _> = self
                .session
                .videos
                .iter()
                .enumerate()
                .map(|(index, video)| (video_key(video), index))
                .collect();
            let present: BTreeSet<_> = self
                .session
                .history
                .iter()
                .map(|entry| entry.video_key.as_str())
                .collect();
            if let Some(order) = &self.history_view_order {
                return order
                    .iter()
                    .filter(|key| present.contains(key.as_str()))
                    .filter_map(|key| indexes.get(key).copied())
                    .filter(visible)
                    .collect();
            }
            return self
                .session
                .history
                .iter()
                .filter_map(|entry| indexes.get(&entry.video_key).copied())
                .filter(visible)
                .collect();
        }
        (0..self.session.videos.len()).filter(visible).collect()
    }

    pub fn set_library_view(&mut self, view: LibraryView) {
        self.result_keys = None;
        self.bookmarks_only = view == LibraryView::Saved;
        self.history_only = view == LibraryView::History;
        self.history_view_order = self.history_only.then(|| {
            self.session
                .history
                .iter()
                .take(MAX_HISTORY_ITEMS)
                .map(|entry| entry.video_key.clone())
                .collect()
        });
    }

    pub fn set_local_filter(&mut self, query: &str) -> bool {
        let next = LocalFilter::new(query);
        if self.local_filter == next {
            return false;
        }
        self.local_filter = next;
        true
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

    /// Remove only a library record and its local references. There is no disk
    /// or network operation here. Selection follows the visible ordering from
    /// before removal, including history's MRU order and the local filter.
    pub fn remove_current(&mut self) -> Option<RemoveOutcome> {
        let current = self.session.selected?;
        let key = video_key(self.session.videos.get(current)?);
        let visible = self.visible_indices();
        let next = if let Some(position) = visible.iter().position(|&index| index == current) {
            visible
                .get(position + 1)
                .or_else(|| position.checked_sub(1).and_then(|index| visible.get(index)))
                .copied()
        } else {
            visible.first().copied()
        };
        let removed = self.session.videos.remove(current);
        self.session.bookmarks.remove(&key);
        self.session.history.retain(|entry| entry.video_key != key);
        if let Some(keys) = &mut self.result_keys {
            keys.remove(&key);
        }
        self.session.selected = next.map(|index| if index > current { index - 1 } else { index });
        Some(RemoveOutcome {
            removed,
            selected: self.session.selected,
        })
    }

    /// Adds imports without throwing away saved items. Returns the selected index.
    pub fn append(&mut self, videos: Vec<Video>) -> Option<usize> {
        self.append_with_outcome(videos).selected
    }

    pub fn append_with_outcome(&mut self, videos: Vec<Video>) -> AppendOutcome {
        let mut outcome = AppendOutcome::default();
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
                if let Some(entry) = self
                    .session
                    .history
                    .iter_mut()
                    .find(|entry| entry.video_key == key)
                {
                    entry.normalize_resume(matches!(video.source, MediaSource::Photos(_)));
                }
                self.session.videos[index] = video;
                outcome.selected.get_or_insert(index);
                outcome.refreshed += 1;
                continue;
            }
            if self.session.videos.len() >= MAX_SESSION_ITEMS {
                outcome.skipped_capacity += 1;
                continue;
            }
            outcome.selected.get_or_insert(self.session.videos.len());
            existing.insert(key, self.session.videos.len());
            self.session.videos.push(video);
            outcome.added += 1;
        }
        if let Some(index) = outcome.selected {
            self.session.selected = Some(index);
            self.bookmarks_only = false;
            self.history_only = false;
            self.history_view_order = None;
        }
        outcome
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

    #[test]
    fn version_one_session_migrates_without_inventing_watch_history() {
        let item = video("legacy");
        let key = video_key(&item);
        let old = serde_json::json!({
            "version": 1,
            "videos": [item],
            "bookmarks": [key],
            "selected": 0,
            "volume": 0.4,
            "muted": true
        });
        let mut session: Session = serde_json::from_value(old).unwrap();
        session.normalize();
        assert_eq!(session.version, SESSION_VERSION);
        assert_eq!(session.videos.len(), 1);
        assert_eq!(session.selected, Some(0));
        assert_eq!(session.volume, 0.4);
        assert!(session.muted);
        assert!(session.bookmarks.contains(&key));
        assert!(session.history.is_empty());
    }

    #[test]
    fn only_presented_known_items_create_history_and_progress_does_not_reorder_it() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b")]);
        let a = video_key(&state.session.videos[0]);
        let b = video_key(&state.session.videos[1]);
        assert!(state.session.history.is_empty());
        assert!(!state.session.update_resume(&a, Some(2.0), None));
        assert!(
            !state
                .session
                .record_presented("foreign", 100, Some(1.0), None)
        );
        assert!(!state.session.record_presented(&a, 0, Some(1.0), None));
        assert!(state.session.record_presented(&a, 100, Some(1.0), None));
        assert!(state.session.record_presented(&b, 200, Some(2.0), None));
        assert!(state.session.update_resume(&a, Some(13.5), None));
        assert!(!state.session.update_resume(&a, Some(13.5), None));
        assert_eq!(state.session.history[0].video_key, b);
        assert_eq!(state.session.history[1].video_key, a);
        assert_eq!(state.session.history[1].watched_at_unix_ms, 100);
        assert_eq!(state.session.history[1].position_seconds, Some(13.5));

        // The system wall clock may move backwards between presentations.
        assert!(state.session.record_presented(&a, 50, Some(4.0), None));
        assert_eq!(state.session.history.len(), 2);
        let stored = serde_json::to_vec(&state.session).unwrap();
        let mut restored: Session = serde_json::from_slice(&stored).unwrap();
        restored.normalize();
        assert_eq!(restored.history[0].video_key, a);
        assert_eq!(restored.history[1].video_key, b);
        assert_eq!(restored.history[0].watched_at_unix_ms, 50);
    }

    #[test]
    fn history_normalization_rejects_foreign_duplicates_and_invalid_resume_values() {
        let a = video("a");
        let a_key = video_key(&a);
        let mut photo = video("photo");
        photo.source = MediaSource::Photos("https://www.tiktok.com/@test/photo/123".into());
        let photo_key = video_key(&photo);
        let entry = |key: &str, timestamp| HistoryEntry {
            video_key: key.into(),
            watched_at_unix_ms: timestamp,
            position_seconds: Some(f64::NAN),
            photo_index: Some(0),
        };
        let mut session = Session {
            videos: vec![a, photo],
            history: vec![
                entry("foreign", 10),
                entry(&a_key, 0),
                entry(&a_key, 20),
                entry(&a_key, 30),
                entry(&photo_key, 40),
            ],
            ..Session::default()
        };
        session.normalize();
        assert_eq!(session.history.len(), 2);
        assert_eq!(session.history[0].video_key, a_key);
        assert_eq!(session.history[0].watched_at_unix_ms, 20);
        assert_eq!(session.history[0].position_seconds, None);
        assert_eq!(session.history[0].photo_index, None);
        assert_eq!(session.history[1].photo_index, Some(0));

        for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN, -1.0, 0.0] {
            session.update_resume(&a_key, Some(value), Some(0));
            assert_eq!(
                session.history_entry(&a_key).unwrap().position_seconds,
                None
            );
            assert_eq!(session.history_entry(&a_key).unwrap().photo_index, None);
        }
        session.update_resume(&photo_key, Some(3.0), Some(MAX_PHOTOS - 1));
        assert_eq!(
            session.history_entry(&photo_key).unwrap().photo_index,
            Some(MAX_PHOTOS - 1)
        );
        session.update_resume(&photo_key, Some(3.0), Some(MAX_PHOTOS));
        assert_eq!(session.history_entry(&photo_key).unwrap().photo_index, None);
        assert_eq!(
            session.history_entry(&photo_key).unwrap().position_seconds,
            Some(3.0)
        );
    }

    #[test]
    fn history_is_bounded_and_clear_preserves_imports_and_bookmarks() {
        let mut state = AppState::default();
        state.append(
            (0..MAX_HISTORY_ITEMS + 3)
                .map(|i| video(&i.to_string()))
                .collect(),
        );
        state.toggle_bookmark();
        let bookmarks = state.session.bookmarks.clone();
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for (index, key) in keys.iter().enumerate() {
            assert!(
                state
                    .session
                    .record_presented(key, index as u64 + 1, Some(1.0), None)
            );
        }
        assert_eq!(state.session.history.len(), MAX_HISTORY_ITEMS);
        assert_eq!(state.session.history[0].video_key, *keys.last().unwrap());
        assert_eq!(state.session.history.last().unwrap().video_key, keys[3]);
        // A restored over-limit list obeys the same cap as live recording.
        state
            .session
            .history
            .extend(keys[..3].iter().map(|key| HistoryEntry {
                video_key: key.clone(),
                watched_at_unix_ms: 1,
                position_seconds: None,
                photo_index: None,
            }));
        state.session.normalize();
        assert_eq!(state.session.history.len(), MAX_HISTORY_ITEMS);
        assert_eq!(state.session.history.last().unwrap().video_key, keys[3]);
        assert!(state.session.clear_history());
        assert!(!state.session.clear_history());
        assert_eq!(state.session.videos.len(), MAX_HISTORY_ITEMS + 3);
        assert_eq!(state.session.bookmarks, bookmarks);
    }

    #[test]
    fn history_navigation_and_local_filter_are_separate_from_service_results() {
        let mut state = AppState::default();
        let mut a = video("a");
        a.author = "ŻÓŁW".into();
        a.caption = "Spacer 雪".into();
        let mut b = video("b");
        b.caption = "Inne miejsce".into();
        let mut c = video("c");
        c.author = "Żółw".into();
        c.caption = "Zdjęcie 雪".into();
        state.append(vec![a, b, c]);
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for &index in &[1, 0, 2] {
            state
                .session
                .record_presented(&keys[index], 100 + index as u64, None, None);
        }
        state.session.bookmarks.insert(keys[0].clone());
        state.set_library_view(LibraryView::History);
        assert_eq!(state.visible_indices(), vec![2, 0, 1]);
        assert!(state.set_local_filter("  żółw  雪  "));
        assert!(!state.set_local_filter("żółw  雪"));
        assert_eq!(state.visible_indices(), vec![2, 0]);
        state.session.selected = Some(2);
        assert_eq!(state.neighbor(false), None);
        assert_eq!(state.neighbor(true), Some(0));
        state.session.selected = Some(0);
        assert_eq!(state.neighbor(true), None);
        assert_eq!(state.neighbor(false), Some(2));
        state.session.selected = Some(1);
        assert_eq!(state.neighbor(true), Some(2));

        state.result_keys = Some(BTreeSet::from([keys[1].clone()]));
        assert_eq!(
            state.visible_indices(),
            vec![1],
            "local query does not filter the service"
        );
        state.set_library_view(LibraryView::Saved);
        assert_eq!(state.visible_indices(), vec![0]);
        state.set_library_view(LibraryView::All);
        assert_eq!(state.visible_indices(), vec![0, 2]);
        state.set_local_filter("absent");
        assert!(state.visible_indices().is_empty());
        assert_eq!(state.neighbor(true), None);
        state.set_local_filter("");
        assert_eq!(state.visible_indices(), vec![0, 1, 2]);
    }

    #[test]
    fn local_filter_bounds_unicode_without_cutting_a_character() {
        let filter = LocalFilter::new(&"雪".repeat(MAX_LOCAL_QUERY_CHARS + 10));
        assert_eq!(filter.query().chars().count(), MAX_LOCAL_QUERY_CHARS);
        assert_eq!(filter.query().len(), MAX_LOCAL_QUERY_CHARS * 3);
        assert!(!filter.is_empty());
        assert!(LocalFilter::new(" \t\n ").is_empty());
    }

    #[test]
    fn full_library_reports_skips_but_still_refreshes_later_existing_items() {
        let mut state = AppState::new(Session {
            videos: (0..MAX_SESSION_ITEMS)
                .map(|i| video(&i.to_string()))
                .collect(),
            ..Session::default()
        });
        state.toggle_bookmark();
        let original_key = video_key(&state.session.videos[0]);
        state
            .session
            .record_presented(&original_key, 1, Some(4.0), None);
        let mut first = video("0");
        first.caption = "Refreshed first".into();
        let mut last = video(&(MAX_SESSION_ITEMS - 1).to_string());
        last.caption = "Refreshed last".into();
        let outcome = state.append_with_outcome(vec![video("new-a"), first, video("new-b"), last]);
        assert_eq!(
            outcome,
            AppendOutcome {
                selected: Some(0),
                added: 0,
                refreshed: 2,
                skipped_capacity: 2,
            }
        );
        assert_eq!(state.session.videos.len(), MAX_SESSION_ITEMS);
        assert_eq!(state.session.videos[0].caption, "Refreshed first");
        assert_eq!(
            state.session.videos.last().unwrap().caption,
            "Refreshed last"
        );
        assert!(state.session.bookmarks.contains(&original_key));
        assert_eq!(
            state
                .session
                .history_entry(&original_key)
                .unwrap()
                .position_seconds,
            Some(4.0)
        );
        assert_eq!(state.session.history.len(), 1, "refreshing is not watching");
        let selected = state.session.selected;
        let skipped = state.append_with_outcome(vec![video("new-c")]);
        assert_eq!(skipped.selected, None);
        assert_eq!(skipped.skipped_capacity, 1);
        assert_eq!(state.session.selected, selected);
        let removed = state.remove_current().unwrap();
        assert_eq!(removed.removed.id, "0");
        assert_eq!(state.session.videos.len(), MAX_SESSION_ITEMS - 1);
        assert!(!state.session.bookmarks.contains(&original_key));
        assert!(state.session.history.is_empty());
        let recovered = state.append_with_outcome(vec![video("new-c")]);
        assert_eq!(recovered.added, 1);
        assert_eq!(recovered.skipped_capacity, 0);
        assert_eq!(state.session.videos.len(), MAX_SESSION_ITEMS);
    }

    #[test]
    fn append_outcome_counts_each_input_and_keeps_legacy_selection_contract() {
        let mut state = AppState::default();
        let mut updated = video("a");
        updated.caption = "Updated in the same batch".into();
        let outcome = state.append_with_outcome(vec![video("a"), updated, video("b")]);
        assert_eq!(
            outcome,
            AppendOutcome {
                selected: Some(0),
                added: 2,
                refreshed: 1,
                skipped_capacity: 0,
            }
        );
        assert_eq!(state.session.videos.len(), 2);
        assert_eq!(state.session.videos[0].caption, "Updated in the same batch");
        assert_eq!(state.append(vec![video("b")]), Some(1));
        assert_eq!(state.append(Vec::new()), None);
    }

    #[test]
    fn removing_current_preserves_filtered_selection_and_unrelated_local_data() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b"), video("c"), video("d")]);
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for (index, key) in keys.iter().enumerate() {
            state
                .session
                .record_presented(key, index as u64 + 1, None, None);
        }
        state
            .session
            .bookmarks
            .extend([keys[1].clone(), keys[3].clone()]);
        state.set_library_view(LibraryView::Saved);
        state.session.selected = Some(1);
        let removed = state.remove_current().unwrap();
        assert_eq!(removed.removed.id, "b");
        assert_eq!(removed.selected, Some(2));
        assert_eq!(state.current().unwrap().id, "d");
        assert_eq!(state.visible_indices(), vec![2]);
        assert!(!state.session.bookmarks.contains(&keys[1]));
        assert!(state.session.bookmarks.contains(&keys[3]));
        assert!(state.session.history_entry(&keys[1]).is_none());
        assert_eq!(state.session.history.len(), 3);

        let removed = state.remove_current().unwrap();
        assert_eq!(removed.removed.id, "d");
        assert_eq!(removed.selected, None);
        assert!(state.current().is_none());
        assert_eq!(state.session.videos.len(), 2);
        assert!(state.remove_current().is_none());

        state.set_library_view(LibraryView::All);
        state.session.selected = Some(0);
        state.result_keys = Some(BTreeSet::from([keys[0].clone(), keys[2].clone()]));
        let removed = state.remove_current().unwrap();
        assert_eq!(removed.removed.id, "a");
        assert_eq!(removed.selected, Some(0));
        assert_eq!(state.current().unwrap().id, "c");
        assert_eq!(state.result_keys, Some(BTreeSet::from([keys[2].clone()])));
        assert_eq!(state.session.history.len(), 1);
    }

    #[test]
    fn removing_history_entry_uses_mru_order_and_never_selects_a_hidden_row() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b"), video("c")]);
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for (index, key) in keys.iter().enumerate() {
            state
                .session
                .record_presented(key, index as u64 + 1, None, None);
        }
        state.set_library_view(LibraryView::History);
        assert_eq!(state.visible_indices(), vec![2, 1, 0]);
        state.session.selected = Some(1);
        assert_eq!(state.remove_current().unwrap().selected, Some(0));
        assert_eq!(state.current().unwrap().id, "a");
        assert_eq!(state.visible_indices(), vec![1, 0]);
        state.set_local_filter("c");
        assert_eq!(state.visible_indices(), vec![1]);
        // An old selected item may become hidden by a new filter. Removing it
        // still picks the visible item, rather than its hidden vector neighbor.
        assert_eq!(state.remove_current().unwrap().selected, Some(0));
        assert_eq!(state.current().unwrap().id, "c");
        assert_eq!(state.visible_indices(), vec![0]);
        assert!(state.remove_current().unwrap().selected.is_none());
        assert!(state.session.videos.is_empty());
        assert!(state.session.history.is_empty());
    }

    #[test]
    fn history_next_reaches_older_items_while_presentations_update_the_real_mru() {
        let mut state = AppState::default();
        state.append(vec![video("a"), video("b"), video("c")]);
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for (index, key) in keys.iter().enumerate() {
            state
                .session
                .record_presented(key, index as u64 + 1, None, None);
        }
        state.set_library_view(LibraryView::History);
        state.session.selected = Some(2);
        assert_eq!(state.visible_indices(), vec![2, 1, 0]);
        for expected in [1, 0] {
            assert_eq!(state.neighbor(true), Some(expected));
            state.session.selected = Some(expected);
            state
                .session
                .record_presented(&keys[expected], 100, Some(1.0), None);
            assert_eq!(state.session.history[0].video_key, keys[expected]);
            assert_eq!(state.visible_indices(), vec![2, 1, 0]);
        }
        assert_eq!(state.neighbor(true), None);
        assert_eq!(state.neighbor(false), Some(1));
        state.set_library_view(LibraryView::History);
        assert_eq!(
            state.visible_indices(),
            vec![0, 1, 2],
            "re-entry uses the new MRU"
        );
        state.set_library_view(LibraryView::All);
        assert_eq!(state.visible_indices(), vec![0, 1, 2]);
        assert!(state.history_view_order.is_none());
    }

    #[test]
    fn history_snapshot_cannot_resurrect_evicted_cleared_or_missing_records() {
        let mut state = AppState::default();
        state.append(
            (0..=MAX_HISTORY_ITEMS)
                .map(|i| video(&i.to_string()))
                .collect(),
        );
        let keys: Vec<_> = state.session.videos.iter().map(video_key).collect();
        for (index, key) in keys.iter().take(MAX_HISTORY_ITEMS).enumerate() {
            state
                .session
                .record_presented(key, index as u64 + 1, None, None);
        }
        state.set_library_view(LibraryView::History);
        assert_eq!(state.visible_indices().len(), MAX_HISTORY_ITEMS);
        state
            .session
            .record_presented(&keys[MAX_HISTORY_ITEMS], 2000, None, None);
        let visible = state.visible_indices();
        assert_eq!(visible.len(), MAX_HISTORY_ITEMS - 1);
        assert!(
            !visible.contains(&0),
            "the oldest record was evicted from real history"
        );
        assert!(
            !visible.contains(&MAX_HISTORY_ITEMS),
            "new history waits for re-entry"
        );
        // Even a stale history record cannot display a video absent from the
        // library. Normal remove_current additionally deletes that record.
        state.session.videos.remove(123);
        assert_eq!(state.visible_indices().len(), MAX_HISTORY_ITEMS - 2);
        state.session.clear_history();
        assert!(state.visible_indices().is_empty());
        state.set_library_view(LibraryView::All);
        assert_eq!(state.visible_indices().len(), MAX_HISTORY_ITEMS);
    }
}
