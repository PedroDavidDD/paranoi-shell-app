//! What the app says to mpv to play YouTube's sound, and what mpv answers:
//! mpv's JSON IPC, one JSON object per line. mpv finds the sound through
//! yt-dlp, which its own `ytdl://` addresses call.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

/// How many results of a search are queued: best match, so the app's own
/// playlist owns "next" instead of repeating copies of the same search.
const SEARCH_RESULTS: usize = 1;

/// Initial playlist entries shown the first time YouTube mode is opened.
pub const DEFAULT_QUERIES: [&str; 2] = [
    "a little faster by tomorrow",
    "廻廻奇譚 - Eve MV(Live Film ver)",
];

const HOSTS: [&str; 5] = [
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

fn normalize_spaces(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn normalized_key(text: &str) -> String {
    normalize_spaces(text).to_lowercase()
}

/// One saved song in the YouTube playlist/history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackEntry {
    /// Original search text or YouTube link.
    pub query: String,
    /// Display name: starts as `query` and updates to mpv's title once played.
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_url: Option<String>,
}

impl TrackEntry {
    pub fn new(query: impl Into<String>) -> Self {
        let cleaned = normalize_spaces(&query.into());
        Self {
            title: cleaned.clone(),
            query: cleaned,
            resolved_url: None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
    #[default]
    Off,
    List,
    Track(String),
    Selected(Vec<String>),
}

/// Persisted YouTube track list with an optional active index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Playlist {
    pub items: Vec<TrackEntry>,
    #[serde(default)]
    pub current: Option<usize>,
    #[serde(default)]
    pub repeat: Repeat,
}

impl Playlist {
    pub fn default_list() -> Self {
        Self {
            items: DEFAULT_QUERIES.into_iter().map(TrackEntry::new).collect(),
            current: None,
            repeat: Repeat::Off,
        }
    }

    pub fn from_json_or_default(raw: &str) -> Self {
        let Ok(mut playlist) = serde_json::from_str::<Self>(raw) else {
            return Self::default_list();
        };
        playlist
            .items
            .retain(|entry| target(&entry.query).is_some());
        if playlist.items.is_empty() {
            return Self::default_list();
        }
        playlist.current = None;
        playlist
    }

    pub fn to_json(&self) -> Option<String> {
        serde_json::to_string_pretty(self).ok()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current
    }

    pub fn current_entry(&self) -> Option<&TrackEntry> {
        self.current.and_then(|index| self.items.get(index))
    }

    pub fn has_prev(&self) -> bool {
        self.current.is_some_and(|index| index > 0)
    }

    pub fn prev_index(&self) -> Option<usize> {
        self.current.and_then(|index| index.checked_sub(1))
    }

    pub fn has_next(&self) -> bool {
        self.current
            .is_some_and(|index| index + 1 < self.items.len())
    }

    pub fn next_index(&self) -> Option<usize> {
        let index = self.current?;
        let next = index + 1;
        (next < self.items.len()).then_some(next)
    }

    pub fn repeats_item(&self, query: &str) -> bool {
        match &self.repeat {
            Repeat::Track(track) => track == query,
            Repeat::Selected(tracks) => tracks.iter().any(|track| track == query),
            _ => false,
        }
    }

    pub fn selected_repeat_count(&self) -> usize {
        self.items
            .iter()
            .filter(|entry| self.repeats_item(&entry.query))
            .count()
    }

    pub fn toggle_repeat_item(&mut self, index: usize) {
        let Some(query) = self.items.get(index).map(|entry| entry.query.clone()) else {
            return;
        };
        let mut selected: Vec<_> = self
            .items
            .iter()
            .filter(|entry| self.repeats_item(&entry.query))
            .map(|entry| entry.query.clone())
            .collect();
        if let Some(position) = selected.iter().position(|track| track == &query) {
            selected.remove(position);
        } else {
            selected.push(query);
        }
        self.repeat = if selected.is_empty() {
            Repeat::Off
        } else {
            Repeat::Selected(selected)
        };
    }

    pub fn automatic_next(&self) -> Option<usize> {
        match &self.repeat {
            Repeat::Off => self.next_index(),
            Repeat::List => self
                .next_index()
                .or_else(|| (!self.is_empty()).then_some(0)),
            Repeat::Selected(_) => {
                let start = self.current.map_or(0, |index| index + 1);
                let matches = |index: &usize| self.repeats_item(&self.items[*index].query);
                (start..self.items.len())
                    .find(matches)
                    .or_else(|| (0..start.min(self.items.len())).find(matches))
                    .or_else(|| self.next_index())
            }
            Repeat::Track(query) => self
                .items
                .iter()
                .position(|entry| &entry.query == query)
                .or_else(|| self.next_index()),
        }
    }

    pub fn remember_url(&mut self, query: &str, url: String) -> bool {
        let Some(entry) = self.items.iter_mut().find(|entry| entry.query == query) else {
            return false;
        };
        if entry.resolved_url.as_ref() == Some(&url) {
            return false;
        }
        entry.resolved_url = Some(url);
        true
    }

    pub fn select(&mut self, index: usize) -> Option<&TrackEntry> {
        if index >= self.items.len() {
            return None;
        }
        self.current = Some(index);
        self.items.get(index)
    }

    /// Add `query` (or select it if already in the list). Returns `None` when
    /// `query` is empty or a non-YouTube URL.
    pub fn add_or_select(&mut self, query: &str) -> Option<usize> {
        let cleaned = normalize_spaces(query);
        target(&cleaned)?;
        let key = normalized_key(&cleaned);
        if let Some(existing) = self.items.iter().position(|entry| {
            normalized_key(&entry.query) == key || normalized_key(&entry.title) == key
        }) {
            self.current = Some(existing);
            return Some(existing);
        }
        let index = self.items.len();
        self.items.push(TrackEntry::new(cleaned));
        self.current = Some(index);
        Some(index)
    }

    /// Replace the active item's display title with the resolved YouTube title.
    pub fn update_current_title(&mut self, title: &str) -> bool {
        let title = title.trim();
        if title.is_empty() {
            return false;
        }
        let Some(entry) = self.current.and_then(|index| self.items.get_mut(index)) else {
            return false;
        };
        if entry.title == title {
            return false;
        }
        entry.title = title.to_string();
        true
    }

    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.items.len() {
            return false;
        }
        self.items.remove(index);
        self.current = match self.current {
            Some(current) if current == index => None,
            Some(current) if current > index => Some(current - 1),
            other => other,
        };
        true
    }

    /// One query or link per line, ready to save as `.txt`.
    pub fn to_plain_text(&self) -> String {
        self.items
            .iter()
            .map(|entry| entry.query.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Append valid lines from a `.txt` file, skipping blanks, `#` comments,
    /// non-YouTube links and duplicates. Returns how many tracks were added.
    pub fn import_plain_text(&mut self, text: &str) -> usize {
        let mut added = 0;
        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let cleaned = normalize_spaces(trimmed);
            if target(&cleaned).is_none() {
                continue;
            }
            let key = normalized_key(&cleaned);
            let exists = self.items.iter().any(|entry| {
                normalized_key(&entry.query) == key || normalized_key(&entry.title) == key
            });
            if exists {
                continue;
            }
            self.items.push(TrackEntry::new(cleaned));
            added += 1;
        }
        added
    }
}

/// The address mpv loads for what the user typed: a YouTube link, or words to
/// search for. `None` when it is empty or a link to somewhere else.
pub fn target(typed: &str) -> Option<String> {
    let typed = normalize_spaces(typed);
    if typed.is_empty() {
        return None;
    }
    let bare_link = HOSTS
        .iter()
        .any(|host| typed.to_lowercase().starts_with(&format!("{host}/")));
    if !bare_link && !typed.contains("://") {
        return Some(format!("ytdl://ytsearch{SEARCH_RESULTS}:{typed}"));
    }
    let link = if bare_link {
        format!("https://{typed}")
    } else {
        typed
    };
    let url = Url::parse(&link).ok()?;
    let known = matches!(url.scheme(), "http" | "https")
        && url.host_str().is_some_and(|host| HOSTS.contains(&host));
    known.then(|| format!("ytdl://{url}"))
}

/// The properties [`playback`] reads, in its order.
pub const PROPERTIES: [&str; 8] = [
    "idle-active",
    "pause",
    "media-title",
    "time-pos",
    "duration",
    "volume",
    "playlist-pos",
    "playlist-count",
];

/// What mpv is doing.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Playback {
    /// Nothing is heard yet: yt-dlp is still finding the sound.
    pub loading: bool,
    pub playing: bool,
    pub title: String,
    /// Seconds.
    pub position: f64,
    /// Seconds; 0 when unknown (a live stream).
    pub duration: f64,
    /// 0–100.
    pub volume: f64,
    /// The piece's place in the queue, from 1.
    pub place: u64,
    pub count: u64,
}

impl Playback {
    pub fn has_next(&self) -> bool {
        self.place < self.count
    }

    /// How far it is, 0–100.
    pub fn percent(&self) -> f64 {
        if self.duration > 0. {
            (self.position / self.duration * 100.).clamp(0., 100.)
        } else {
            0.
        }
    }
}

/// The state behind the answers to [`PROPERTIES`] (null: unavailable now).
/// `None`: mpv has nothing to play.
pub fn playback(values: &[Value]) -> Option<Playback> {
    let [idle, pause, title, position, duration, volume, place, count] = values else {
        return None;
    };
    if idle.as_bool() != Some(false) {
        return None;
    }
    let loading = position.is_null();
    Some(Playback {
        loading,
        playing: !loading && pause.as_bool() == Some(false),
        title: title.as_str().unwrap_or_default().to_string(),
        position: position.as_f64().unwrap_or(0.).max(0.),
        duration: duration.as_f64().unwrap_or(0.).max(0.),
        volume: volume.as_f64().unwrap_or(0.),
        place: place.as_i64().map_or(0, |at| (at + 1).max(0) as u64),
        count: count.as_u64().unwrap_or(0),
    })
}

/// One command as mpv reads it, its line break included.
pub fn request(id: usize, command: &Value) -> String {
    format!("{}\n", json!({ "command": command, "request_id": id }))
}

/// The request a line from mpv answers, and its data (null when it failed).
/// `None` for events.
pub fn reply(line: &str) -> Option<(usize, Value)> {
    let mut value: Value = serde_json::from_str(line.trim()).ok()?;
    if value.get("event").is_some() {
        return None;
    }
    let id = value["request_id"].as_u64()? as usize;
    let data = if value["error"] == "success" {
        value["data"].take()
    } else {
        Value::Null
    };
    Some((id, data))
}

/// `3:05`, or `1:02:03` from an hour on.
pub fn clock(seconds: f64) -> String {
    let seconds = seconds.max(0.) as u64;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn selected_repeat_cycles_only_marked_rows_in_playlist_order() {
        let mut list = Playlist::default_list();
        list.add_or_select("third song");
        list.toggle_repeat_item(2);
        list.toggle_repeat_item(0);
        assert_eq!(list.selected_repeat_count(), 2);
        assert_eq!(list.automatic_next(), Some(0));
        list.select(0);
        assert_eq!(list.automatic_next(), Some(2));
        assert_eq!(list.next_index(), Some(1));
        list.toggle_repeat_item(0);
        assert_eq!(list.selected_repeat_count(), 1);
        list.toggle_repeat_item(2);
        assert_eq!(list.repeat, Repeat::Off);
    }

    #[test]
    fn automatic_repeat_does_not_change_manual_next() {
        let mut list = Playlist::default_list();
        list.select(1);
        assert_eq!(list.automatic_next(), None);
        list.repeat = Repeat::List;
        assert_eq!(list.automatic_next(), Some(0));
        assert_eq!(list.next_index(), None);
        list.repeat = Repeat::Track(list.items[1].query.clone());
        assert_eq!(list.automatic_next(), Some(1));
    }

    #[test]
    fn persists_resolved_video_and_repeat_without_changing_query() {
        let mut list = Playlist::default_list();
        let query = list.items[0].query.clone();
        let url = "https://www.youtube.com/watch?v=abcdefghijk";
        assert!(list.remember_url(&query, url.into()));
        list.repeat = Repeat::Track(query.clone());
        let restored = Playlist::from_json_or_default(&list.to_json().unwrap());
        assert_eq!(restored.items[0].resolved_url.as_deref(), Some(url));
        assert_eq!(restored.items[0].query, query);
        assert_eq!(restored.repeat, list.repeat);
    }

    use super::*;

    #[test]
    fn words_are_searched_and_links_are_played() {
        assert_eq!(
            target("  a little   faster "),
            Some("ytdl://ytsearch1:a little faster".into())
        );
        assert_eq!(
            target("https://www.youtube.com/watch?v=abc&t=5"),
            Some("ytdl://https://www.youtube.com/watch?v=abc&t=5".into())
        );
        assert_eq!(
            target("youtu.be/abc"),
            Some("ytdl://https://youtu.be/abc".into())
        );
        assert_eq!(target("   "), None);
    }

    #[test]
    fn default_playlist_has_the_two_initial_tracks() {
        let playlist = Playlist::default_list();
        assert_eq!(playlist.len(), 2);
        assert_eq!(playlist.items[0].query, "a little faster by tomorrow");
        assert_eq!(playlist.items[1].query, "廻廻奇譚 - Eve MV(Live Film ver)");
        assert_eq!(playlist.current_index(), None);
        assert!(!playlist.has_next());
    }

    #[test]
    fn playlist_adds_dedupes_advances_and_stops_at_end() {
        let mut playlist = Playlist::default_list();
        assert_eq!(
            playlist.select(0).map(|e| e.query.as_str()),
            Some(DEFAULT_QUERIES[0])
        );
        assert!(!playlist.has_prev());
        assert_eq!(playlist.prev_index(), None);
        assert!(playlist.has_next());
        assert_eq!(playlist.next_index(), Some(1));

        // Selecting the last track disables next and enables prev.
        assert_eq!(
            playlist.select(1).map(|e| e.query.as_str()),
            Some(DEFAULT_QUERIES[1])
        );
        assert!(playlist.has_prev());
        assert_eq!(playlist.prev_index(), Some(0));
        assert!(!playlist.has_next());
        assert_eq!(playlist.next_index(), None);

        // Adding a duplicate selects existing entry without growing the list.
        assert_eq!(
            playlist.add_or_select("  A LITTLE   FASTER BY TOMORROW "),
            Some(0)
        );
        assert_eq!(playlist.len(), 2);

        // Adding a new track appends and selects it.
        assert_eq!(playlist.add_or_select("en los años mil 600"), Some(2));
        assert_eq!(playlist.len(), 3);
        assert!(!playlist.has_next());

        // Non-YouTube links are rejected.
        assert_eq!(playlist.add_or_select("https://example.com/song"), None);
    }

    #[test]
    fn playlist_removes_and_adjusts_active_index() {
        let mut playlist = Playlist::default_list();
        playlist.select(1);
        assert!(playlist.remove(0));
        assert_eq!(playlist.current_index(), Some(0));
        assert!(playlist.remove(0));
        assert_eq!(playlist.current_index(), None);
        assert!(!playlist.remove(0));
    }

    #[test]
    fn playlist_plain_text_and_json_round_trip() {
        let mut playlist = Playlist::default_list();
        let exported = playlist.to_plain_text();
        assert_eq!(
            exported,
            "a little faster by tomorrow\n廻廻奇譚 - Eve MV(Live Film ver)"
        );

        let added = playlist.import_plain_text(
            "# comment\n\na little faster by tomorrow\nhttps://example.com/bad\nnew song\n",
        );
        assert_eq!(added, 1);
        assert_eq!(playlist.len(), 3);

        playlist.select(2);
        assert!(playlist.update_current_title("New Song (Official)"));
        let json = playlist.to_json().unwrap();
        let restored = Playlist::from_json_or_default(&json);
        assert_eq!(restored.len(), 3);
        assert_eq!(restored.items[2].title, "New Song (Official)");
        assert_eq!(restored.current_index(), None);

        // Corrupt JSON falls back cleanly to defaults.
        assert_eq!(
            Playlist::from_json_or_default("not json").len(),
            DEFAULT_QUERIES.len()
        );
    }

    #[test]
    fn links_elsewhere_and_local_files_are_refused() {
        for link in [
            "https://example.com/a",
            "https://youtube.com.example.com/a",
            "https://youtube.com@example.com/a",
            "file:///c:/secret.mp3",
            "ytdl://https://example.com/a",
        ] {
            assert_eq!(target(link), None, "{link}");
        }
    }

    #[test]
    fn reads_a_piece_of_a_queue() {
        let state = playback(&[
            json!(false),
            json!(false),
            json!("A song"),
            json!(30.5),
            json!(122.),
            json!(80.),
            json!(9),
            json!(10),
        ])
        .unwrap();
        assert!(state.playing && !state.loading);
        assert_eq!(state.title, "A song");
        assert_eq!(state.percent(), 25.);
        assert_eq!((state.place, state.count), (10, 10));
        assert!(!state.has_next());
    }

    #[test]
    fn tells_loading_from_nothing_to_play() {
        let mut values = vec![Value::Null; PROPERTIES.len()];
        values[0] = json!(false);
        values[1] = json!(false);
        let state = playback(&values).unwrap();
        assert!(state.loading && !state.playing);
        assert_eq!(state.percent(), 0.);

        values[0] = json!(true);
        assert_eq!(playback(&values), None);
        assert_eq!(playback(&[]), None);
    }

    #[test]
    fn matches_replies_and_skips_events() {
        assert_eq!(
            request(3, &json!(["seek", 10])),
            "{\"command\":[\"seek\",10],\"request_id\":3}\n"
        );
        assert_eq!(
            reply(r#"{"data":1.5,"request_id":3,"error":"success"}"#),
            Some((3, json!(1.5)))
        );
        assert_eq!(
            reply(r#"{"request_id":4,"error":"property unavailable"}"#),
            Some((4, Value::Null))
        );
        assert_eq!(reply(r#"{"event":"seek"}"#), None);
        assert_eq!(reply("not json"), None);
    }

    #[test]
    fn writes_times() {
        assert_eq!(clock(5.9), "0:05");
        assert_eq!(clock(185.), "3:05");
        assert_eq!(clock(3723.), "1:02:03");
    }
}
