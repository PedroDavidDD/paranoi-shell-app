//! Music: gentle-stream (the generative player behind Gentle Shell's
//! `/gentle:music`) in the title bar. A ♪ button appears once the player is
//! installed (Configuration → Music); it opens a small player with the piece
//! you hear, play/pause, next, volume and a mood field ("rainy night in a
//! small café") that recomposes the music at the next bar.
//!
//! Every gentle-stream control is one `gentle-stream ctl <action> --json` process
//! ([`client`]): `start` attaches to or starts the player, `status` polls it,
//! `volume` and `mood` steer it, `toggle`/`next`/`stop` control it. Starting
//! and reading a mood are gentle-stream's own job (its `start` may open
//! audio, its `mood` may invoke Gentle Shell's model), so the app never
//! re-implements startup or the model prompt.
//!
//! A switch turns it into a YouTube player ([`youtube`]): mpv plays what
//! yt-dlp finds for a link or a search. Only one of the two is ever heard:
//! whatever starts one silences the other first ([`exclusively`]).
//!
//! Cheap when idle: the state is polled every few seconds (to follow a player
//! started elsewhere); the popover polls a little faster while it is open.

pub mod client;
mod view;
mod youtube;

pub use view::title_button;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use gentle_core::music::MusicState;
use gentle_core::youtube::{Playback, Playlist};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::slider::{SliderEvent, SliderState};
use gpui_kit::*;

use crate::features::setup::music::{self as setup, MusicStatus};
use crate::shared::language;

/// Saved YouTube playlist file inside the app's data folder.
const PLAYLIST_FILE: &str = "youtube-playlist.json";
/// Default file name when exporting the YouTube playlist as plain text.
const PLAYLIST_EXPORT_FILE: &str = "paranoi-youtube-playlist.txt";

fn playlist_path() -> Option<PathBuf> {
    crate::shared::data_dir::app().map(|dir| dir.join(PLAYLIST_FILE))
}

fn load_playlist() -> Playlist {
    let Some(path) = playlist_path() else {
        return Playlist::default_list();
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Playlist::default_list();
    };
    Playlist::from_json_or_default(&raw)
}

/// How often a window in the background checks whether it came back.
const INACTIVE_POLL: Duration = Duration::from_secs(2);
/// A status or control request answers in well under this.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(8);
/// Starting the player, or the model reading a mood, may take a while.
const SLOW_TIMEOUT: Duration = Duration::from_secs(120);
/// After the user moves the volume, the player's reported value is ignored
/// this long so an older poll can't snap the slider back.
const VOLUME_SETTLE: Duration = Duration::from_millis(1500);

/// One ctl request to run off the main thread.
struct Request {
    action: &'static str,
    value: Option<String>,
    shell: Option<PathBuf>,
    timeout: Duration,
}

impl Request {
    fn slow(action: &'static str) -> Self {
        Self {
            action,
            value: None,
            shell: None,
            timeout: SLOW_TIMEOUT,
        }
    }
}

/// Run one ctl request against the resolved player. `Ok(None)` means nothing
/// is playing (or the player is gone), which callers take as cleanly stopped.
fn run_request(
    action: &str,
    value: Option<&str>,
    shell: Option<&Path>,
    timeout: Duration,
) -> Result<Option<MusicState>, String> {
    let Some(player) = setup::player() else {
        return Ok(None);
    };
    match client::run(&player, action, value, shell, timeout) {
        Ok(state) => Ok(state),
        Err(client::Error::NoPlayer) => Ok(None),
        Err(client::Error::Failed(error)) => Err(error),
    }
}

/// Held while one player starts, so two starts can't overlap.
static HANDOFF: Mutex<()> = Mutex::new(());

/// Run `play` once `silence` has quieted the other player, and only then.
fn exclusively<T, E>(
    silence: impl FnOnce() -> Result<(), E>,
    play: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let _handoff = HANDOFF.lock().unwrap_or_else(PoisonError::into_inner);
    silence()?;
    play()
}

/// Pause gentle-stream, if it runs.
fn silence_gentle() -> Result<(), Failure> {
    run_request("pause", None, None, CONTROL_TIMEOUT)
        .map(drop)
        .map_err(Failure::Gentle)
}

/// A gentle-stream request that makes it play: YouTube goes quiet first.
fn play_gentle(action: &str, timeout: Duration) -> Result<Option<MusicState>, String> {
    exclusively(
        || {
            youtube::silence();
            Ok(())
        },
        || run_request(action, None, None, timeout),
    )
}

/// What both players are doing. Should both play (gentle-stream started from
/// a terminal meanwhile), the one that isn't `source` is paused.
fn poll(source: Source) -> (Result<Option<MusicState>, String>, Option<Playback>) {
    let gentle = run_request("status", None, None, CONTROL_TIMEOUT);
    let track = youtube::playback();
    let both = matches!(&gentle, Ok(Some(state)) if state.playing)
        && track.as_ref().is_some_and(|track| track.playing);
    if !both {
        return (gentle, track);
    }
    match source {
        Source::Gentle => (gentle, youtube::set_paused(true).ok().flatten()),
        Source::YouTube => (run_request("pause", None, None, CONTROL_TIMEOUT), track),
    }
}

/// Which player the controls drive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Gentle,
    YouTube,
}

/// Why YouTube didn't play.
enum Failure {
    /// gentle-stream couldn't be paused, so YouTube stayed quiet.
    Gentle(String),
    YouTube(youtube::Error),
}

impl Failure {
    /// What to tell the user; `None` when they stopped it themselves.
    fn text(self, cx: &App) -> Option<String> {
        use youtube::Error;
        Some(match self {
            Self::Gentle(error) => error,
            Self::YouTube(Error::Missing) => language::text(cx, "music.youtube.missing"),
            Self::YouTube(Error::Unavailable) => language::text(cx, "music.youtube.unavailable"),
            Self::YouTube(Error::NotFound) => language::text(cx, "music.youtube.not_found"),
            Self::YouTube(Error::Stopped) => return None,
        })
    }
}

/// What the player is busy with.
#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    Starting,
    Composing(String),
    /// yt-dlp is looking for this.
    Finding(String),
}

/// The title-bar button's look changed (installed, playing, paused).
pub struct MusicChanged;

pub struct Music {
    status: Option<MusicStatus>,
    source: Source,
    /// `None`: gentle-stream isn't running.
    state: Option<MusicState>,
    /// `None`: YouTube has nothing to play.
    track: Option<Playback>,
    /// Saved YouTube playlist/history (persisted as JSON).
    playlist: Playlist,
    /// Whether the numbered YouTube list panel is open.
    playlist_open: bool,
    confirm_repeat_list: bool,
    /// Advance to the next playlist entry when the current YouTube track ends.
    auto_advance: bool,
    job: Option<Job>,
    /// The last mood's result or the last error: text and whether it went well.
    note: Option<(String, bool)>,
    /// The player is open: poll faster.
    watching: bool,
    mood: Entity<InputState>,
    /// The YouTube link or search.
    query: Entity<InputState>,
    /// Where the YouTube piece is, 0–100.
    progress: Entity<SliderState>,
    /// The user is dragging the progress: the player doesn't move it.
    seeking: bool,
    volume: Entity<SliderState>,
    /// The user is dragging the volume: the player's value doesn't move it.
    sliding: bool,
    /// A `volume` request is running: drags only update `volume_pending`.
    volume_in_flight: bool,
    /// The latest volume the user chose that no request carries yet.
    volume_pending: Option<u32>,
    /// When the user last moved the volume: answers to polls started before
    /// it carry the old value, so the slider ignores the player for a moment.
    volume_touched: Option<Instant>,
    /// This app started the player, so quitting the app stops it.
    started_here: bool,
    poll_flash: bool,
    _flash: Task<()>,
    _end_event: Task<()>,
    _poll: Task<()>,
    _job: Task<()>,
    _status: Task<()>,
    _subscriptions: [Subscription; 5],
}

impl EventEmitter<MusicChanged> for Music {}

impl Music {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mood = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "music.mood.placeholder"))
        });
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder(language::text(cx, "music.youtube.placeholder"))
        });
        let progress = cx.new(|_| SliderState::new().min(0.).max(100.).step(0.1));
        let volume = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(100.)
                .step(1.)
                .default_value(80.)
        });
        let subscriptions = [
            cx.subscribe_in(&mood, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_mood(window, cx);
                }
            }),
            cx.subscribe(&volume, |this, _, event: &SliderEvent, cx| {
                let (value, done) = match event {
                    SliderEvent::Change(value) => (value.start(), false),
                    SliderEvent::Release(value) => (value.start(), true),
                };
                this.sliding = !done;
                let percent = value.round().clamp(0., 100.) as u32;
                this.set_volume(percent, cx);
            }),
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_query(window, cx);
                }
            }),
            cx.subscribe(&progress, |this, _, event: &SliderEvent, cx| match event {
                SliderEvent::Change(_) => this.seeking = true,
                SliderEvent::Release(value) => {
                    let percent = value.start();
                    this.seeking = false;
                    this.send_youtube(move || youtube::seek_percent(percent), cx);
                }
            }),
            // A language chosen later: the fields keep the prompt they were
            // made with until they are given the new one (this view is made once
            // with the workspace).
            cx.observe_global_in::<language::InterfaceLanguage>(window, |this, window, cx| {
                this.refresh_placeholder(window, cx)
            }),
        ];
        let mut this = Self {
            status: None,
            source: Source::Gentle,
            state: None,
            track: None,
            playlist: load_playlist(),
            playlist_open: false,
            confirm_repeat_list: false,
            auto_advance: false,
            job: None,
            note: None,
            watching: false,
            mood,
            query,
            progress,
            seeking: false,
            volume,
            sliding: false,
            volume_in_flight: false,
            volume_pending: None,
            volume_touched: None,
            started_here: false,
            poll_flash: false,
            _flash: Task::ready(()),
            _end_event: Task::ready(()),
            _poll: Task::ready(()),
            _job: Task::ready(()),
            _status: Task::ready(()),
            _subscriptions: subscriptions,
        };
        this._poll = cx.spawn_in(window, async move |this, cx| {
            loop {
                // Nobody looks at a window in the background: check back
                // without asking the player.
                let Ok((wait, asks)) = this.update_in(cx, |this, window, _| {
                    if window.is_window_active() {
                        this.next_poll()
                    } else if this.auto_advance && this.source == Source::YouTube {
                        (INACTIVE_POLL, true)
                    } else {
                        (INACTIVE_POLL, false)
                    }
                }) else {
                    return;
                };
                cx.background_executor().timer(wait).await;
                crate::shared::diagnostics::tick();
                if !asks {
                    continue;
                }
                let Ok((source, ticket)) = this.update(cx, |this, cx| {
                    if this.youtube_playing() {
                        this.poll_flash = true;
                        cx.emit(MusicChanged);
                        this._flash = cx.spawn(async move |this, cx| {
                            cx.background_executor()
                                .timer(Duration::from_millis(180))
                                .await;
                            let _ = this.update(cx, |this, cx| {
                                this.poll_flash = false;
                                cx.emit(MusicChanged);
                            });
                        });
                    }
                    (this.source, youtube::ticket())
                }) else {
                    return;
                };
                let (result, track) = cx
                    .background_executor()
                    .spawn(async move { poll(source) })
                    .await;
                if this
                    .update_in(cx, |this, window, cx| {
                        this.apply(result, window, cx);
                        if !ticket.is_stale() && this.job.is_none() {
                            this.apply_track(track, window, cx);
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
        this.refresh(cx);
        this
    }

    /// A language chosen later: the fields keep the prompt they were made
    /// with until they are given the new one.
    fn refresh_placeholder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = language::text(cx, "music.mood.placeholder");
        self.mood.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        let placeholder = language::text(cx, "music.youtube.placeholder");
        self.query.update(cx, |state, cx| {
            state.set_placeholder(placeholder, window, cx)
        });
        cx.notify();
    }

    /// Look for the player again (after Configuration installs or removes it).
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self._status = cx.spawn(async move |this, cx| {
            let status = cx
                .background_executor()
                .spawn(async { setup::status() })
                .await;
            let _ = this.update(cx, |this, cx| {
                if !status.usable() {
                    this.state = None;
                }
                this.status = Some(status);
                cx.emit(MusicChanged);
                cx.notify();
            });
        });
    }

    /// The button shows: gentle-stream is installed and runs here.
    pub fn available(&self) -> bool {
        self.status.as_ref().is_some_and(MusicStatus::usable)
    }

    fn youtube_playing(&self) -> bool {
        self.source == Source::YouTube
            && self
                .track
                .as_ref()
                .is_some_and(|track| track.playing && !track.loading)
    }

    fn watch_track_end(
        &mut self,
        ticket: youtube::Ticket,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (tx, rx) = async_channel::bounded(1);
        std::thread::spawn(move || youtube::watch_end(ticket, tx));
        self._end_event = cx.spawn_in(window, async move |this, cx| {
            if rx.recv().await.is_err() {
                return;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if !ticket.is_stale()
                    && this.source == Source::YouTube
                    && this.auto_advance
                    && this.job.is_none()
                {
                    this.apply_track(None, window, cx);
                }
            });
        });
    }

    pub fn playing(&self) -> bool {
        self.state.as_ref().is_some_and(|s| s.playing)
            || self.track.as_ref().is_some_and(|t| t.playing)
    }

    pub fn is_open(&self) -> bool {
        self.watching
    }

    /// The same controlled popover is opened by its trigger or a slash command.
    pub fn set_open(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.watching == open {
            return;
        }
        self.watching = open;
        crate::features::browser::popover_open("music", open, window, cx);
        cx.emit(MusicChanged);
        cx.notify();
    }

    /// Use the existing ctl client and mood workflow, never a chat prompt.
    pub fn run_command(&mut self, args: &str, cx: &mut Context<Self>) {
        let args = args.trim();
        if let Some(query) = args.strip_prefix("youtube")
            && (query.is_empty() || query.starts_with(char::is_whitespace))
        {
            self.set_source(Source::YouTube, cx);
            self.play_query(query.trim().to_string(), cx);
            return;
        }
        match args {
            "" | "status" => self.send_status(cx),
            "prev" => self.prev(cx),
            "next" => self.next(cx),
            "stop" => self.stop(cx),
            "play" => self.set_playing(true, cx),
            "pause" => self.set_playing(false, cx),
            mood => {
                self.set_source(Source::Gentle, cx);
                self.set_mood(mood.to_string(), cx);
            }
        }
    }

    /// Change the player the controls drive. The one left behind goes quiet.
    fn set_source(&mut self, source: Source, cx: &mut Context<Self>) {
        if self.source == source {
            return;
        }
        self.source = source;
        if source == Source::Gentle {
            self.playlist_open = false;
        }
        self.note = None;
        self.volume_pending = None;
        match source {
            Source::YouTube => self.send("pause", None, None, CONTROL_TIMEOUT, cx),
            // Still looking for a piece: don't let it start later.
            Source::Gentle if matches!(self.job, Some(Job::Finding(_))) => self.stop_youtube(cx),
            Source::Gentle => self.send_youtube(|| youtube::set_paused(true), cx),
        }
        cx.notify();
    }

    /// How long until the next poll, and whether it asks the players.
    fn next_poll(&self) -> (Duration, bool) {
        if !self.available() {
            return (Duration::from_secs(5), false);
        }
        let wait = if self.watching {
            Duration::from_secs(1)
        } else if self.state.is_some() || self.track.is_some() {
            Duration::from_millis(1500)
        } else {
            // A player started elsewhere (`/gentle:music` in a terminal) shows up.
            Duration::from_secs(4)
        };
        (wait, true)
    }

    fn apply(
        &mut self,
        result: Result<Option<MusicState>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = (self.state.is_some(), self.playing());
        let mut changed = false;
        match result {
            Ok(Some(state)) => {
                if self.source == Source::Gentle {
                    self.show_volume((state.volume * 100.).round(), window, cx);
                }
                changed |= self.state.as_ref() != Some(&state);
                self.state = Some(state);
            }
            Ok(None) => {
                changed = self.state.is_some();
                self.state = None;
                // The player this app started is gone (nothing is still
                // starting it): one that shows up later isn't ours to stop.
                if self.job.is_none() {
                    self.started_here = false;
                }
            }
            Err(error) => {
                let note = Some((error, false));
                changed = self.note != note;
                self.note = note;
            }
        }
        if before != (self.state.is_some(), self.playing()) {
            cx.emit(MusicChanged);
        }
        // Polls mostly bring the same state: redraw only for news.
        if changed {
            cx.notify();
        }
    }

    /// Move the volume slider to the player's value, unless the user is
    /// setting another.
    fn show_volume(&mut self, volume: f32, window: &mut Window, cx: &mut Context<Self>) {
        let slider = self.volume.read(cx).value().start();
        let settling = self.volume_in_flight
            || self.volume_pending.is_some()
            || self
                .volume_touched
                .is_some_and(|at| at.elapsed() < VOLUME_SETTLE);
        if !self.sliding && !settling && (slider - volume).abs() >= 1. {
            self.volume
                .update(cx, |s, cx| s.set_value(volume, window, cx));
        }
    }

    fn save_playlist(&self, cx: &mut Context<Self>) {
        let Some(path) = playlist_path() else {
            return;
        };
        let Some(json) = self.playlist.to_json() else {
            return;
        };
        cx.background_executor()
            .spawn(async move {
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(path, json);
            })
            .detach();
    }

    fn prepare_next(&self, cx: &mut Context<Self>) {
        let Some(entry) = self
            .playlist
            .automatic_next()
            .and_then(|index| self.playlist.items.get(index))
            .filter(|entry| entry.resolved_url.is_none())
        else {
            return;
        };
        let query = entry.query.clone();
        let Some(target) = gentle_core::youtube::target(&query) else {
            return;
        };
        if !target.starts_with("ytdl://ytsearch") {
            return;
        }
        cx.spawn(async move |this, cx| {
            let url = cx
                .background_executor()
                .spawn(async move { youtube::resolve_url(&target) })
                .await;
            if let Some(url) = url {
                let _ = this.update(cx, |this, cx| {
                    if this.playlist.remember_url(&query, url) {
                        this.save_playlist(cx);
                    }
                });
            }
        })
        .detach();
    }

    fn toggle_playlist(&mut self, cx: &mut Context<Self>) {
        self.playlist_open = !self.playlist_open;
        cx.notify();
    }

    fn remove_playlist_item(&mut self, index: usize, cx: &mut Context<Self>) {
        if !self.playlist.remove(index) {
            return;
        }
        self.save_playlist(cx);
        cx.notify();
    }

    fn import_playlist(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(language::text(cx, "music.youtube.import_prompt").into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = picked.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::read_to_string(&path) })
                .await;
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(text) => {
                        let added = this.playlist.import_plain_text(&text);
                        if added > 0 {
                            this.save_playlist(cx);
                            let label = language::text(cx, "music.youtube.imported");
                            this.note = Some((format!("+{added} {label}"), true));
                        } else {
                            this.note =
                                Some((language::text(cx, "music.youtube.import_empty"), false));
                        }
                    }
                    Err(error) => {
                        this.note = Some((error.to_string(), false));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_playlist(&mut self, cx: &mut Context<Self>) {
        let folder = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_else(std::env::temp_dir);
        let text = self.playlist.to_plain_text();
        let picked = cx.prompt_for_new_path(&folder, Some(PLAYLIST_EXPORT_FILE));
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(path))) = picked.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move { std::fs::write(&path, text) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.note = Some(match result {
                    Ok(()) => (language::text(cx, "music.youtube.exported"), true),
                    Err(error) => (error.to_string(), false),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn apply_track(
        &mut self,
        track: Option<Playback>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let was_active = self.track.as_ref().is_some_and(|t| !t.loading && t.playing);
        let ended = was_active
            && track.is_none()
            && self.source == Source::YouTube
            && self.job.is_none()
            && self.auto_advance;
        if self.track == track {
            return;
        }
        let was_playing = self.playing();
        if let Some(track) = &track {
            if self.source == Source::YouTube {
                self.show_volume(track.volume.round() as f32, window, cx);
            }
            if !self.seeking {
                let percent = track.percent() as f32;
                self.progress
                    .update(cx, |s, cx| s.set_value(percent, window, cx));
            }
            if !track.loading && self.playlist.update_current_title(&track.title) {
                self.save_playlist(cx);
            }
        }
        self.track = track;
        if was_playing != self.playing() {
            cx.emit(MusicChanged);
        }
        if ended {
            if let Some(next_index) = self.playlist.automatic_next() {
                self.play_playlist_index(next_index, cx);
                return;
            }
            self.auto_advance = false;
        }
        cx.notify();
    }

    /// A YouTube control, answered with the new state.
    fn send_youtube(
        &mut self,
        control: impl FnOnce() -> Result<Option<Playback>, youtube::Error> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let track = cx
                .background_executor()
                .spawn(async move { control().ok().flatten() })
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.apply_track(track, window, cx));
        })
        .detach();
    }

    fn stop_youtube(&mut self, cx: &mut Context<Self>) {
        self.auto_advance = false;
        youtube::cancel();
        self.send_youtube(
            || {
                youtube::quit();
                Ok(None)
            },
            cx,
        );
    }

    /// Play what the YouTube field says, clearing the field when accepted.
    fn submit_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.query.read(cx).value().to_string();
        if self.play_query(query, cx) {
            self.query.update(cx, |s, cx| s.set_value("", window, cx));
        }
    }

    /// Play a YouTube link, or add and play what searching for `query` finds.
    fn play_query(&mut self, query: String, cx: &mut Context<Self>) -> bool {
        if query.trim().is_empty() {
            return false;
        }
        if matches!(self.job, Some(Job::Starting | Job::Composing(_))) {
            return false;
        }
        let Some(index) = self.playlist.add_or_select(&query) else {
            self.note = Some((language::text(cx, "music.youtube.not_a_link"), false));
            cx.notify();
            return false;
        };
        self.save_playlist(cx);
        self.play_playlist_index(index, cx);
        true
    }

    /// Load and play `playlist.items[index]` through mpv + yt-dlp.
    fn play_playlist_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if matches!(self.job, Some(Job::Starting | Job::Composing(_))) {
            return;
        }
        let Some(entry) = self.playlist.select(index).cloned() else {
            return;
        };
        let Some(target) = entry
            .resolved_url
            .as_deref()
            .and_then(gentle_core::youtube::target)
            .filter(|target| !target.starts_with("ytdl://ytsearch"))
            .or_else(|| gentle_core::youtube::target(&entry.query))
        else {
            self.note = Some((language::text(cx, "music.youtube.not_a_link"), false));
            cx.notify();
            return;
        };
        // Supersede any in-flight YouTube lookup without killing mpv.
        youtube::cancel();
        let ticket = youtube::ticket();
        let volume = self.volume.read(cx).value().start().round() as u32;
        self.auto_advance = false;
        self.job = Some(Job::Finding(entry.title));
        let query = entry.query;
        self.note = None;
        cx.notify();
        self._job = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let url = youtube::resolve_url(&target);
                    let playable = url
                        .as_deref()
                        .and_then(gentle_core::youtube::target)
                        .unwrap_or(target);
                    exclusively(silence_gentle, || {
                        youtube::load(&playable, volume, ticket).map_err(Failure::YouTube)
                    })?;
                    youtube::wait_loaded(ticket)
                        .map(|track| (track, url))
                        .map_err(Failure::YouTube)
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                if ticket.is_stale() {
                    return;
                }
                this.job = None;
                match result {
                    Ok((track, url)) => {
                        this.auto_advance = track.is_some();
                        if track.is_some()
                            && url.is_some_and(|url| this.playlist.remember_url(&query, url))
                        {
                            this.save_playlist(cx);
                        }
                        this.apply_track(track, window, cx);
                        if this.auto_advance {
                            this.watch_track_end(ticket, window, cx);
                            this.prepare_next(cx);
                        }
                    }
                    Err(failure) => {
                        this.auto_advance = false;
                        this.note = failure.text(cx).map(|text| (text, false));
                        this.apply_track(None, window, cx);
                    }
                }
                cx.notify();
            });
        });
    }

    fn skip(&mut self, seconds: i32, cx: &mut Context<Self>) {
        self.send_youtube(move || youtube::skip(seconds), cx);
    }

    /// A gentle-stream control (`pause`, `next`, `stop`), answered with the
    /// new state.
    fn send(
        &mut self,
        action: &'static str,
        value: Option<String>,
        shell: Option<PathBuf>,
        timeout: Duration,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { run_request(action, value.as_deref(), shell.as_deref(), timeout) },
                )
                .await;
            let _ = this.update_in(cx, |this, window, cx| this.apply(result, window, cx));
        })
        .detach();
    }

    /// The user moved the volume. A request can take a whole process (about
    /// half a second, with a player that has no `ctl-session`), so a drag
    /// never queues one per step: one request runs at a time and, when it
    /// ends, the latest value (if it changed) goes next.
    fn set_volume(&mut self, percent: u32, cx: &mut Context<Self>) {
        self.volume_touched = Some(Instant::now());
        self.volume_pending = Some(percent);
        if !self.volume_in_flight {
            self.flush_volume(cx);
        }
    }

    fn flush_volume(&mut self, cx: &mut Context<Self>) {
        let Some(percent) = self.volume_pending.take() else {
            return;
        };
        self.volume_in_flight = true;
        if self.source == Source::YouTube {
            cx.spawn(async move |this, cx| {
                let track = cx
                    .background_executor()
                    .spawn(async move { youtube::set_volume(percent).ok().flatten() })
                    .await;
                let _ = this.update_in(cx, |this, window, cx| {
                    this.volume_in_flight = false;
                    this.volume_touched = Some(Instant::now());
                    this.apply_track(track, window, cx);
                    this.flush_volume(cx);
                });
            })
            .detach();
            return;
        }
        cx.spawn(async move |this, cx| {
            let value = percent.to_string();
            let result = cx
                .background_executor()
                .spawn(async move { run_request("volume", Some(&value), None, CONTROL_TIMEOUT) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.volume_in_flight = false;
                this.volume_touched = Some(Instant::now());
                if this.volume_pending.is_some() {
                    // A newer value is waiting: this answer is already stale.
                    this.flush_volume(cx);
                } else {
                    this.apply(result, window, cx);
                }
            });
        })
        .detach();
    }

    fn send_status(&mut self, cx: &mut Context<Self>) {
        self.send("status", None, None, CONTROL_TIMEOUT, cx);
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.source == Source::YouTube && self.track.is_none() {
            if !self.playlist.is_empty() {
                let index = self.playlist.current_index().unwrap_or(0);
                self.play_playlist_index(index, cx);
            }
            return;
        }
        let playing = match self.source {
            Source::Gentle => self.state.as_ref().is_some_and(|s| s.playing),
            Source::YouTube => self.track.as_ref().is_some_and(|t| t.playing),
        };
        self.set_playing(!playing, cx);
    }

    fn set_playing(&mut self, playing: bool, cx: &mut Context<Self>) {
        match (self.source, playing) {
            (Source::Gentle, false) => self.send("pause", None, None, CONTROL_TIMEOUT, cx),
            (Source::YouTube, false) => self.send_youtube(|| youtube::set_paused(true), cx),
            (Source::Gentle, true) => {
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async { play_gentle("play", CONTROL_TIMEOUT) })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| this.apply(result, window, cx));
                })
                .detach();
            }
            (Source::YouTube, true) => {
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async {
                            exclusively(silence_gentle, || {
                                youtube::set_paused(false).map_err(Failure::YouTube)
                            })
                        })
                        .await;
                    let _ = this.update_in(cx, |this, window, cx| match result {
                        Ok(track) => {
                            this.auto_advance = track.is_some();
                            this.apply_track(track, window, cx);
                        }
                        Err(failure) => {
                            this.note = failure.text(cx).map(|text| (text, false));
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    pub fn prev(&mut self, cx: &mut Context<Self>) {
        if self.source != Source::YouTube {
            return;
        }
        if let Some(prev_index) = self.playlist.prev_index() {
            self.play_playlist_index(prev_index, cx);
        }
    }

    pub fn next(&mut self, cx: &mut Context<Self>) {
        match self.source {
            Source::Gentle => self.send("next", None, None, CONTROL_TIMEOUT, cx),
            Source::YouTube => {
                if let Some(next_index) = self.playlist.next_index() {
                    self.play_playlist_index(next_index, cx);
                }
            }
        }
    }

    /// The app is quitting: stop the music it started, even before a poll
    /// saw it play. A player started elsewhere (`/gentle:music` in a
    /// terminal) keeps playing. Blocking, but bounded requests.
    pub fn shutdown(&self) {
        youtube::shutdown();
        if self.started_here {
            let _ = run_request("stop", None, None, CONTROL_TIMEOUT);
        }
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        self.note = None;
        match self.source {
            Source::Gentle => self.send("stop", None, None, CONTROL_TIMEOUT, cx),
            Source::YouTube => self.stop_youtube(cx),
        }
    }

    /// Send what the mood field says, and clear it.
    fn submit_mood(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.mood.read(cx).value().trim().to_string();
        if text.is_empty() || self.job.is_some() {
            return;
        }
        self.mood.update(cx, |s, cx| s.set_value("", window, cx));
        self.set_mood(text, cx);
    }

    /// Start the player (the default lo-fi piece).
    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.run_job(Job::Starting, vec![Request::slow("start")], false, cx);
    }

    /// Recompose to `mood` (starting the player when nothing plays).
    pub fn set_mood(&mut self, mood: String, cx: &mut Context<Self>) {
        // In a backend the player runs there, with its login PATH: its
        // `gentle-shell` reads the mood.
        let shell = if crate::features::backend::saved() != gentle_core::backend::Backend::Local {
            PathBuf::from("gentle-shell")
        } else {
            let Ok(spec) = pi_rpc::resolve_backend(&std::env::temp_dir()) else {
                self.note = Some((language::text(cx, "music.install_first"), false));
                cx.notify();
                return;
            };
            spec.launcher
        };
        let mut requests = Vec::new();
        // A mood applied to nothing starts the player first: `ctl mood` only
        // attaches to a running one, while `ctl start` is the one that may
        // spawn.
        if self.state.is_none() {
            requests.push(Request::slow("start"));
        }
        requests.push(Request {
            action: "mood",
            value: Some(mood.clone()),
            shell: Some(shell),
            timeout: SLOW_TIMEOUT,
        });
        self.run_job(Job::Composing(mood), requests, true, cx);
    }

    fn run_job(
        &mut self,
        job: Job,
        requests: Vec<Request>,
        note_on_success: bool,
        cx: &mut Context<Self>,
    ) {
        if self.job.is_some() {
            return;
        }
        // Starting (or a mood with nothing playing) makes the player ours.
        if self.state.is_none() {
            self.started_here = true;
        }
        self.job = Some(job);
        self.note = None;
        cx.notify();
        self._job = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut last: Result<Option<MusicState>, String> = Ok(None);
                    for request in requests {
                        // `mood` recomposes what plays; only `start` makes
                        // a sound where there was none.
                        last = if request.action == "start" {
                            play_gentle(request.action, request.timeout)
                        } else {
                            run_request(
                                request.action,
                                request.value.as_deref(),
                                request.shell.as_deref(),
                                request.timeout,
                            )
                        };
                        if last.is_err() {
                            break;
                        }
                    }
                    last
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.job = None;
                this.note = match &result {
                    Ok(Some(state)) if note_on_success => Some((
                        format!(
                            "{} {}",
                            language::text(cx, "music.now_playing.prefix"),
                            state.name
                        ),
                        true,
                    )),
                    Ok(_) => None,
                    Err(error) => Some((error.clone(), false)),
                };
                // Show the new piece now rather than at the next slow poll.
                this.send_status(cx);
                cx.notify();
            });
        });
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: it brings gpui's own `test` attribute along.
    use super::exclusively;
    use std::cell::RefCell;

    #[test]
    fn the_other_player_goes_quiet_before_one_plays() {
        let steps = RefCell::new(Vec::new());
        let played = exclusively(
            || {
                steps.borrow_mut().push("silence");
                Ok::<_, ()>(())
            },
            || {
                steps.borrow_mut().push("play");
                Ok(1)
            },
        );
        assert_eq!(played, Ok(1));
        assert_eq!(*steps.borrow(), ["silence", "play"]);
    }

    #[test]
    fn nothing_plays_when_the_other_player_cannot_be_silenced() {
        let played = exclusively(
            || Err("still playing"),
            || -> Result<(), _> { panic!("both would play") },
        );
        assert_eq!(played, Err("still playing"));
    }
}
