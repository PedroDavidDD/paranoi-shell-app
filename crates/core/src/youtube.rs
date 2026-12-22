//! What the app says to mpv to play YouTube's sound, and what mpv answers:
//! mpv's JSON IPC, one JSON object per line. mpv finds the sound through
//! yt-dlp, which its own `ytdl://` addresses call.

use serde_json::{Value, json};
use url::Url;

/// How many results of a search are queued.
const SEARCH_RESULTS: usize = 10;

const HOSTS: [&str; 5] = [
    "youtube.com",
    "www.youtube.com",
    "m.youtube.com",
    "music.youtube.com",
    "youtu.be",
];

/// The address mpv loads for what the user typed: a YouTube link, or words to
/// search for. `None` when it is empty or a link to somewhere else.
pub fn target(typed: &str) -> Option<String> {
    let typed = typed.split_whitespace().collect::<Vec<_>>().join(" ");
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
    use super::*;

    #[test]
    fn words_are_searched_and_links_are_played() {
        assert_eq!(
            target("  a little   faster "),
            Some("ytdl://ytsearch10:a little faster".into())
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
