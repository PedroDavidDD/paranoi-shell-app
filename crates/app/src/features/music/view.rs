//! The player as it shows: the ♪ button in the title bar and the island it
//! opens (the piece over a moving equalizer, controls, volume and the mood
//! field).

use crate::shared::button::ActionButton;
use gentle_core::youtube::clock;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::Input;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::slider::Slider;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, Selectable, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::{Job, Music, Source};
use crate::shared::language;
use crate::shared::ui;

/// The equalizer's height and bar count.
const EQ_H: f32 = 40.;
const EQ_BARS: usize = 34;

/// A stable 0..1 per bar, so each bar keeps its own pace.
fn bar_seed(i: usize, salt: u32) -> f32 {
    let mut x = (i as u32).wrapping_mul(0x9E37_79B9) ^ salt.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xFFFF) as f32 / 65536.
}

/// Bar `i`'s height (0..1) at time `t`: two slow waves rolling across the
/// bars and a quicker flicker of its own. gentle-stream's `ctl --json`
/// reports no levels, so this follows the music's pulse, not its sound.
fn bar_level(i: usize, t: f32) -> f32 {
    let x = i as f32 / EQ_BARS as f32;
    let swell = 0.5 + 0.5 * (t * 1.1 - x * 5.5).sin();
    let roll = 0.5 + 0.5 * (t * 0.6 + x * 9.0 + 1.3).sin();
    let own = 0.5 + 0.5 * (t * (2.2 + 2.6 * bar_seed(i, 1)) + 6.3 * bar_seed(i, 2)).sin();
    // Lower in the middle-low range less, so the shape reads as music.
    let tilt = 0.75 + 0.25 * (std::f32::consts::PI * x).sin();
    ((0.15 + 0.45 * swell * roll + 0.4 * own * swell) * tilt).clamp(0.06, 1.)
}

impl Music {
    /// The piece: a petal disc with a note, its name and what it is, and the
    /// stop button (Gentle) or playlist toggle (YouTube).
    fn render_header(&self, cx: &mut Context<Self>) -> Div {
        let (title, details) = self.header_copy(cx);
        let badge = div()
            .size(rems(36. / 16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(rems(ui::ISLAND_ROW / 16.))
            .bg(ui::petal().opacity(0.14))
            .text_color(ui::petal())
            .child(Icon::new(IconName::Music).small());
        let labels = v_flex()
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::fg())
                    .truncate()
                    .child(title),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(ui::muted())
                    .truncate()
                    .child(details),
            );
        if self.source == Source::YouTube {
            return h_flex()
                .gap_1p5()
                .items_center()
                .child(
                    div()
                        .id("music-youtube-header")
                        .flex_1()
                        .min_w_0()
                        .rounded(rems(ui::ISLAND_ROW / 16.))
                        .cursor_pointer()
                        .hover(|d| d.bg(ui::surface_hover()))
                        .tooltip(|window, cx| {
                            Tooltip::new(language::text(cx, "music.youtube.list_tip"))
                                .build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_playlist(cx)))
                        .child(h_flex().gap_2p5().child(badge).child(labels)),
                )
                .child(
                    ActionButton::new("music-youtube-list")
                        .ghost()
                        .xsmall()
                        .selected(self.playlist_open)
                        .icon(Icon::new(IconName::List))
                        .tooltip(language::text(cx, "music.youtube.list_tip"))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_playlist(cx))),
                );
        }
        h_flex()
            .gap_2p5()
            .child(badge)
            .child(labels)
            .when(self.state.is_some(), |d| {
                d.child(
                    ActionButton::new("music-stop")
                        .ghost()
                        .xsmall()
                        .icon(Icon::new(IconName::Square))
                        .tooltip(language::text(cx, "music.stop_tip"))
                        .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                )
            })
    }

    fn header_copy(&self, cx: &App) -> (String, String) {
        if self.source == Source::YouTube {
            let count = self.playlist.len();
            let place = self
                .playlist
                .current_index()
                .map(|index| format!("YouTube · {} / {count}", index + 1));
            if let Some(track) = self.track.as_ref().filter(|track| !track.loading) {
                let title = if !track.title.is_empty() {
                    track.title.clone()
                } else {
                    self.playlist
                        .current_entry()
                        .map_or_else(|| "YouTube".to_string(), |entry| entry.title.clone())
                };
                let details = place.unwrap_or_else(|| language::text(cx, "music.youtube.subtitle"));
                return (title, details);
            }
            if let Some(entry) = self.playlist.current_entry() {
                let details = place.unwrap_or_else(|| language::text(cx, "music.youtube.subtitle"));
                return (entry.title.clone(), details);
            }
            return (
                "YouTube".to_string(),
                language::text(cx, "music.youtube.subtitle"),
            );
        }
        match &self.state {
            Some(state) => {
                let mut details = state.details();
                if !state.mood.is_empty() {
                    details = format!("{details} · \u{201c}{}\u{201d}", state.mood);
                }
                (state.name.clone(), details)
            }
            None => (
                language::text(cx, "music.title"),
                language::text(cx, "music.subtitle"),
            ),
        }
    }

    /// Numbered YouTube playlist/history with `.txt` import and export.
    fn render_playlist(&self, cx: &mut Context<Self>) -> Div {
        use gentle_core::youtube::Repeat;
        let selected = self.playlist.selected_repeat_count();
        let repeat_list = self.playlist.repeat == Repeat::List;
        let rows: Vec<_> = (0..self.playlist.len())
            .map(|index| self.render_playlist_row(index, cx))
            .collect();
        let header = h_flex()
            .items_center()
            .justify_between()
            .gap_2()
            .px_1()
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(ui::muted())
                    .child(format!(
                        "{} · {}",
                        language::text(cx, "music.youtube.list_title"),
                        self.playlist.len()
                    )),
            )
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        ActionButton::new("music-youtube-repeat")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw))
                            .selected(repeat_list)
                            .tooltip(language::text(cx, "music.youtube.repeat.list"))
                            .disabled(self.playlist.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                if this.playlist.selected_repeat_count() > 0 {
                                    this.confirm_repeat_list = true;
                                } else {
                                    this.playlist.repeat = if this.playlist.repeat == Repeat::List {
                                        Repeat::Off
                                    } else {
                                        Repeat::List
                                    };
                                    this.save_playlist(cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        ActionButton::new("music-youtube-import")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Upload))
                            .tooltip(language::text(cx, "music.youtube.import_tip"))
                            .on_click(cx.listener(|this, _, _, cx| this.import_playlist(cx))),
                    )
                    .child(
                        ActionButton::new("music-youtube-export")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Download))
                            .tooltip(language::text(cx, "music.youtube.export_tip"))
                            .disabled(self.playlist.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.export_playlist(cx))),
                    ),
            );
        let list_body = if rows.is_empty() {
            div()
                .px_2()
                .py_3()
                .text_xs()
                .text_color(ui::faint())
                .child(language::text(cx, "music.youtube.list_empty"))
                .into_any_element()
        } else {
            v_flex()
                .id("music-youtube-list-items")
                .max_h(rems(190. / 16.))
                .overflow_y_scroll()
                .gap_0p5()
                .children(rows)
                .into_any_element()
        };
        v_flex()
            .p_2()
            .gap_1p5()
            .rounded(rems(ui::ISLAND_ROW / 16.))
            .bg(ui::well())
            .border_1()
            .border_color(ui::border())
            .child(header)
            .when(selected > 0, |d| {
                d.child(div().text_xs().text_color(ui::accent()).child(format!(
                    "{} ({selected})",
                    language::text(cx, "music.youtube.repeat.selected")
                )))
            })
            .when(self.confirm_repeat_list, |d| {
                d.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_xs()
                                .child(language::text(cx, "music.youtube.repeat.confirm")),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    ActionButton::new("music-repeat-confirm")
                                        .small()
                                        .primary()
                                        .label(language::text(cx, "music.youtube.repeat.continue"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_repeat_list = false;
                                            this.playlist.repeat = Repeat::List;
                                            this.save_playlist(cx);
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    ActionButton::new("music-repeat-cancel")
                                        .small()
                                        .ghost()
                                        .label(language::text(cx, "music.youtube.repeat.cancel"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.confirm_repeat_list = false;
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            .child(list_body)
    }

    fn render_playlist_row(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let entry = &self.playlist.items[index];
        let is_active = self.playlist.current_index() == Some(index);
        let number_color = if is_active { ui::petal() } else { ui::faint() };
        h_flex()
            .items_center()
            .gap_1()
            .rounded(rems(6. / 16.))
            .when(is_active, |d| d.bg(ui::petal().opacity(0.12)))
            .hover(|d| d.bg(ui::surface_hover()))
            .child(
                div()
                    .id(("music-youtube-item", index))
                    .flex_1()
                    .min_w_0()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.play_playlist_index(index, cx);
                    }))
                    .child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .w(rems(20. / 16.))
                                    .text_size(ui::code_rems(11.))
                                    .font_family(ui::mono())
                                    .text_color(number_color)
                                    .child(format!("{}.", index + 1)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .truncate()
                                    .when(is_active, |d| {
                                        d.font_weight(FontWeight::SEMIBOLD).text_color(ui::petal())
                                    })
                                    .when(!is_active, |d| d.text_color(ui::fg()))
                                    .child(entry.title.clone()),
                            ),
                    ),
            )
            .child(
                ActionButton::new(("music-youtube-loop", index))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::RefreshCw))
                    .selected(self.playlist.repeats_item(&entry.query))
                    .tooltip(language::text(cx, "music.youtube.repeat.track"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.playlist.toggle_repeat_item(index);
                        this.save_playlist(cx);
                        cx.notify();
                    })),
            )
            .child(
                ActionButton::new(("music-youtube-remove", index))
                    .ghost()
                    .xsmall()
                    .icon(Icon::new(IconName::X))
                    .tooltip(language::text(cx, "music.youtube.remove_tip"))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.remove_playlist_item(index, cx);
                    })),
            )
    }

    /// The equalizer, in a sunken well: bars moving with the music while it
    /// plays (at the slow live rate, still with reduced motion), resting low
    /// when paused.
    fn render_equalizer(&self, playing: bool, cx: &App) -> Div {
        let moving = playing && !cx.reduce_motion();
        let t = ui::live_clock();
        div()
            .px_3()
            .py_2p5()
            .rounded(rems(ui::ISLAND_ROW / 16.))
            .bg(ui::well())
            .child(
                h_flex()
                    .h(px(EQ_H))
                    .items_center()
                    .gap(px(3.))
                    .children((0..EQ_BARS).map(move |i| {
                        let level = if moving {
                            bar_level(i, t)
                        } else if playing {
                            bar_level(i, 0.)
                        } else {
                            0.08
                        };
                        // Centered bars, mirrored up and down like a waveform.
                        div()
                            .flex_1()
                            .h(px(3. + level * (EQ_H - 3.)))
                            .rounded_full()
                            .bg(if playing {
                                ui::petal().opacity(0.4 + 0.6 * level)
                            } else {
                                ui::faint().opacity(0.5)
                            })
                    }))
                    .when(moving, |d| {
                        d.child(
                            canvas(
                                |_, window, cx| ui::request_slow_frame(window, cx),
                                |_, _, _, _| {},
                            )
                            .size_0(),
                        )
                    }),
            )
    }

    fn render_now(&self, cx: &mut Context<Self>) -> Div {
        let Some(state) = &self.state else {
            return v_flex()
                .py_2()
                .gap_2()
                .items_center()
                .child(self.render_equalizer(false, cx).w_full())
                .child(
                    ActionButton::new("music-start")
                        .small()
                        .primary()
                        .icon(Icon::new(IconName::Play))
                        .label(language::text(cx, "music.start"))
                        .disabled(self.job.is_some())
                        .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                );
        };
        let playing = state.playing;
        v_flex()
            .gap_3()
            .child(self.render_equalizer(playing, cx))
            .child(
                h_flex()
                    .gap_2()
                    .child(self.render_toggle(playing, cx))
                    .child(
                        ActionButton::new("music-next")
                            .ghost()
                            .small()
                            .icon(Icon::new(IconName::SkipForward))
                            .tooltip(language::text(cx, "music.next_tip"))
                            .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                    )
                    .child(self.render_volume(cx)),
            )
    }

    /// The main control: a round petal button.
    fn render_toggle(&self, playing: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id("music-toggle")
            .size(rems(32. / 16.))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .bg(ui::petal())
            .text_color(ui::popover_bg())
            .hover(|d| d.bg(ui::petal_active()))
            .tooltip(move |window, cx| {
                Tooltip::new(if playing {
                    language::text(cx, "music.pause_tip")
                } else {
                    language::text(cx, "music.play_tip")
                })
                .build(window, cx)
            })
            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx)))
            .child(
                Icon::new(if playing {
                    IconName::Pause
                } else {
                    IconName::Play
                })
                .small(),
            )
    }

    fn render_volume(&self, cx: &App) -> Div {
        self.render_volume_controls(true, cx)
    }

    fn render_volume_controls(&self, with_divider: bool, cx: &App) -> Div {
        let volume = self.volume.read(cx).value().start();
        h_flex()
            .flex_1()
            .gap_2()
            .when(with_divider, |d| {
                d.child(div().w(px(1.)).h(rems(1.)).mx_1().bg(ui::border()))
            })
            .child(Icon::new(IconName::Volume2).small().text_color(ui::faint()))
            .child(
                div().flex_1().child(
                    Slider::new(&self.volume)
                        .horizontal()
                        .accessibility_label(language::text(cx, "music.volume_label")),
                ),
            )
            .child(
                div()
                    .w(rems(30. / 16.))
                    .text_right()
                    .text_size(ui::code_rems(12.))
                    .font_family(ui::mono())
                    .text_color(ui::faint())
                    .child(format!("{volume:.0}%")),
            )
    }

    /// YouTube's piece: how far it is, and its controls.
    fn render_track(&self, cx: &mut Context<Self>) -> Div {
        let track = self.track.as_ref().filter(|track| !track.loading);
        let playing = track.is_some_and(|track| track.playing);
        let body = v_flex().gap_3().when(!self.playlist_open, |d| {
            d.child(self.render_equalizer(playing, cx))
        });
        let Some(track) = track else {
            if !self.playlist_open && !self.playlist.is_empty() && self.job.is_none() {
                return v_flex()
                    .py_2()
                    .gap_2()
                    .items_center()
                    .child(self.render_equalizer(false, cx).w_full())
                    .child(
                        ActionButton::new("music-youtube-start")
                            .small()
                            .primary()
                            .icon(Icon::new(IconName::Play))
                            .label(language::text(cx, "music.start"))
                            .on_click(cx.listener(|this, _, _, cx| this.toggle(cx))),
                    );
            }
            return body;
        };
        let time = |seconds: f64| {
            div()
                .flex_none()
                .text_size(ui::code_rems(12.))
                .font_family(ui::mono())
                .text_color(ui::faint())
                .child(clock(seconds))
        };
        body.when(track.duration > 0., |d| {
            d.child(
                h_flex()
                    .gap_2()
                    .child(time(track.position))
                    .child(
                        div().flex_1().child(
                            Slider::new(&self.progress)
                                .horizontal()
                                .accessibility_label(language::text(cx, "music.youtube.progress")),
                        ),
                    )
                    .child(time(track.duration)),
            )
        })
        .child(
            h_flex()
                .justify_center()
                .items_center()
                .gap_1p5()
                .child(
                    ActionButton::new("music-youtube-prev")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::SkipBack))
                        .tooltip(language::text(cx, "music.youtube.prev_tip"))
                        .disabled(!self.playlist.has_prev())
                        .on_click(cx.listener(|this, _, _, cx| this.prev(cx))),
                )
                .child(
                    ActionButton::new("music-back")
                        .ghost()
                        .small()
                        .label(language::text(cx, "music.youtube.back"))
                        .tooltip(language::text(cx, "music.youtube.back_tip"))
                        .on_click(cx.listener(|this, _, _, cx| this.skip(-10, cx))),
                )
                .child(self.render_toggle(playing, cx))
                .child(
                    ActionButton::new("music-forward")
                        .ghost()
                        .small()
                        .label(language::text(cx, "music.youtube.forward"))
                        .tooltip(language::text(cx, "music.youtube.forward_tip"))
                        .on_click(cx.listener(|this, _, _, cx| this.skip(10, cx))),
                )
                .child(
                    ActionButton::new("music-youtube-next")
                        .ghost()
                        .small()
                        .icon(Icon::new(IconName::SkipForward))
                        .tooltip(language::text(cx, "music.youtube.next_tip"))
                        .disabled(!self.playlist.has_next())
                        .on_click(cx.listener(|this, _, _, cx| this.next(cx))),
                ),
        )
        .child(self.render_volume_controls(false, cx))
    }

    fn render_query(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_1p5()
            .child(
                ui::field()
                    .child(Icon::new(IconName::Search).small().text_color(ui::faint()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.query).appearance(false).small()),
                    )
                    .child(ui::key_button("music-query-send", "↵").on_click(
                        cx.listener(|this, _, window, cx| this.submit_query(window, cx)),
                    )),
            )
            .child(self.render_note("music.youtube.hint", cx))
    }

    fn render_mood(&self, cx: &mut Context<Self>) -> Div {
        v_flex()
            .gap_1p5()
            .child(
                ui::field()
                    .child(
                        Icon::new(IconName::Sparkles)
                            .small()
                            .text_color(ui::faint()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.mood).appearance(false).small()),
                    )
                    .child(
                        ui::key_button("music-mood-send", "↵").on_click(
                            cx.listener(|this, _, window, cx| this.submit_mood(window, cx)),
                        ),
                    ),
            )
            .child(self.render_note("music.mood.hint", cx))
    }

    /// What the player is busy with, its last news, or `hint`.
    fn render_note(&self, hint: &'static str, cx: &App) -> Div {
        match (&self.job, &self.note) {
            (Some(job), _) => h_flex()
                .gap_2()
                .text_xs()
                .text_color(ui::muted())
                .child(Spinner::new().xsmall().color(ui::accent()))
                .child(match job {
                    Job::Starting => language::text(cx, "music.job.starting"),
                    Job::Composing(mood) => format!(
                        "{} “{mood}”…",
                        language::text(cx, "music.job.composing.prefix")
                    ),
                    Job::Finding(query) => format!(
                        "{} “{query}”…",
                        language::text(cx, "music.job.finding.prefix")
                    ),
                }),
            (None, Some((text, ok))) => div()
                .text_xs()
                .text_color(if *ok { ui::success() } else { ui::danger() })
                .child(text.clone()),
            (None, None) => div()
                .text_xs()
                .text_color(ui::faint())
                .child(language::text(cx, hint)),
        }
    }

    /// The switch between the two players.
    fn render_source(&self, cx: &mut Context<Self>) -> Div {
        const SOURCES: [Source; 2] = [Source::Gentle, Source::YouTube];
        ui::segmented(
            "music-source",
            &["Gentle", "YouTube"],
            SOURCES.iter().position(|source| *source == self.source),
            cx.listener(|this, index: &usize, _, cx| this.set_source(SOURCES[*index], cx)),
        )
    }
}

impl Render for Music {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = v_flex()
            .w_full()
            .p_3()
            .gap_3()
            .child(self.render_header(cx))
            .child(self.render_source(cx));
        match self.source {
            Source::Gentle => body.child(self.render_now(cx)).child(self.render_mood(cx)),
            Source::YouTube => body
                .when(self.playlist_open, |d| d.child(self.render_playlist(cx)))
                .child(self.render_track(cx))
                .child(self.render_query(cx)),
        }
    }
}

/// The title bar's ♪ button, once gentle-stream is installed. It wears a
/// small equalizer while the music plays.
pub fn title_button(music: &Entity<Music>, cx: &App) -> Option<AnyElement> {
    let model = music.read(cx);
    if !model.available() {
        return None;
    }
    let trigger = MusicTrigger {
        playing: model.playing(),
        flash: model.youtube_playing() && model.poll_flash,
        open: model.is_open(),
    };
    let content = music.clone();
    let watch = music.clone();
    Some(
        div()
            // Clicks here are not title-bar drags.
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                Popover::new("music")
                    .anchor(Anchor::TopRight)
                    .trigger(trigger)
                    .open(model.is_open())
                    .on_open_change(move |open, window, cx| {
                        watch.update(cx, |music, cx| music.set_open(*open, window, cx));
                    })
                    .w(rems(340. / 16.))
                    // The island, as the composer's menus and chip cards.
                    .appearance(false)
                    .content(move |_, _, cx| {
                        ui::island(cx).w_full().child(ui::popover_in(
                            ElementId::Name("music-in".into()),
                            div().child(content.clone()),
                        ))
                    }),
            )
            .into_any_element(),
    )
}

#[derive(IntoElement)]
struct MusicTrigger {
    flash: bool,
    playing: bool,
    open: bool,
}

impl Selectable for MusicTrigger {
    fn selected(mut self, selected: bool) -> Self {
        self.open = selected;
        self
    }

    fn is_selected(&self) -> bool {
        self.open
    }
}

impl RenderOnce for MusicTrigger {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        const BARS: [f32; 3] = [6., 11., 8.];
        div()
            .id("music-button")
            .relative()
            .when(self.flash, |d| {
                d.child(
                    div()
                        .absolute()
                        .bottom(px(2.))
                        .w(px(14.))
                        .h(px(2.))
                        .bg(ui::petal()),
                )
            })
            .role(Role::Button)
            .aria_label(language::text(cx, "music.title"))
            .aria_expanded(self.open)
            .size(rems(28. / 16.))
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .cursor_pointer()
            .hover(|s| s.bg(ui::surface_hover()))
            .when(self.open, |d| d.bg(ui::surface_hover()))
            .when(!self.open, |d| {
                d.tooltip(|window, cx| {
                    Tooltip::new(language::text(cx, "music.title")).build(window, cx)
                })
            })
            .child(if self.playing {
                h_flex()
                    .gap(px(2.))
                    .items_end()
                    .h(px(12.))
                    .children(
                        BARS.map(|h| div().w(px(2.5)).h(px(h)).rounded_full().bg(ui::petal())),
                    )
                    .into_any_element()
            } else {
                Icon::new(IconName::Music)
                    .small()
                    .text_color(ui::fg())
                    .into_any_element()
            })
            .test_support()
    }
}
