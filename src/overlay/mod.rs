#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use std::time::Duration;

use iced::widget::{canvas, container, text};
use iced::{Color, Element, Length, Size, border};

#[cfg(target_os = "linux")]
pub use linux::run;
#[cfg(windows)]
pub use windows::{CLASS, run};

use crate::config::{Action, Config};
use crate::engine::{Level, View};
use crate::geometry::{Layout, Zone};
use crate::pad_view::{self, Compact, PadView};

const PAD_SIZE: Size = Size::new(480.0, 300.0);
const COMPACT_SIZE: Size = Size::new(260.0, 72.0);
const NOTE_SIZE: Size = Size::new(460.0, 96.0);
const NOTE_TEXT: f32 = 14.0;
const NOTE_PADDING: [f32; 2] = [12.0, 20.0];
const FAILURE_TIME: Duration = Duration::from_secs(3);
/// How long "No match" outlives the pad.
const MISS_TIME: Duration = Duration::from_millis(700);
/// Without a finger for this long, the compact form becomes the whole pad.
const REST_TIME: Duration = Duration::from_millis(800);

#[derive(Debug, Clone)]
pub enum Event {
    Show {
        config: Config,
        layout: Layout,
        /// A finger landed before the delay was over, so the whole pad would only distract.
        compact: bool,
    },
    View(View),
    Status(Status),
    Hide,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Level {
        level: Level,
        percent: u32,
        muted: bool,
    },
    /// The newest step. The Overlay adds up the steps of one touch.
    Seek {
        seconds: i32,
    },
    /// A Button label or Shape name whose Action ran.
    Ran(String),
    ShapeUnknown,
    Failed(String),
}

/// What a wait was for. The number tells whether something newer took its place.
#[derive(Debug, Clone, Copy)]
enum Waited {
    Failure(u32),
    Miss(u32),
    Rest(u32),
}

#[derive(Default)]
struct State {
    pad: Option<(Config, Layout)>,
    compact: bool,
    view: View,
    /// The newest view with a finger in it.
    touched: View,
    /// Counts touches and lifts.
    changes: u32,
    status: Option<Status>,
    /// The Shape that ran the Action in `status`.
    shape: Option<String>,
    failure: Option<String>,
    failures: u32,
    missed: bool,
    misses: u32,
}

/// What is on the screen. A note is a failure or "No match" after the pad is gone.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Surface {
    Pad(Size),
    Compact,
    Note,
}

impl State {
    /// Returns the waits to start. Each one goes to [`State::finish`] when it is over.
    fn update(&mut self, event: Event) -> Vec<(Duration, Waited)> {
        let before = (self.failures, self.misses, self.changes);
        self.handle(event);
        let mut waits = Vec::new();
        if self.failures != before.0 {
            waits.push((FAILURE_TIME, Waited::Failure(self.failures)));
        }
        if self.misses != before.1 {
            waits.push((MISS_TIME, Waited::Miss(self.misses)));
        }
        if self.changes != before.2 && self.is_resting() {
            waits.push((REST_TIME, Waited::Rest(self.changes)));
        }
        waits
    }

    fn finish(&mut self, waited: Waited) {
        match waited {
            Waited::Failure(number) if number == self.failures => self.failure = None,
            Waited::Miss(number) if number == self.misses => self.missed = false,
            Waited::Rest(number) if number == self.changes && self.is_resting() => {
                self.compact = false;
            }
            _ => {}
        }
    }

    fn handle(&mut self, event: Event) {
        if matches!(event, Event::Status(_)) {
            self.failure = None;
        }
        match event {
            Event::Show {
                config,
                layout,
                compact,
            } => {
                self.pad = Some((config, layout));
                self.compact = compact;
                self.view = View::default();
                self.touched = View::default();
                self.changes += 1;
                self.status = None;
                self.failure = None;
                self.missed = false;
            }
            Event::Hide => {
                self.pad = None;
                if self.status.take() == Some(Status::ShapeUnknown) {
                    self.missed = true;
                    self.misses += 1;
                }
            }
            Event::View(view) => {
                if view.touch.is_some() {
                    self.touched = view.clone();
                }
                if view.touch.is_some() != self.view.touch.is_some() {
                    self.changes += 1;
                    if view.touch.is_some() {
                        self.status = None;
                    }
                }
                self.view = view;
            }
            Event::Status(Status::Failed(text)) => {
                self.failure = Some(text.split_whitespace().collect::<Vec<_>>().join(" "));
                self.failures += 1;
            }
            Event::Status(Status::Seek { seconds }) => {
                let before = match self.status {
                    Some(Status::Seek { seconds }) => seconds,
                    _ => 0,
                };
                let seconds = before.saturating_add(seconds);
                self.status = Some(Status::Seek { seconds });
            }
            Event::Status(Status::Ran(name)) => {
                let action = self.action_of_shape(&name);
                self.shape = action.is_some().then(|| name.clone());
                self.status = Some(Status::Ran(action.map_or(name, Into::into)));
            }
            Event::Status(status) => self.status = Some(status),
        }
    }

    /// What the Shape called `name` does, if a Shape was drawn last and that is certain. The name of
    /// a custom command says more than the word for it.
    fn action_of_shape(&self, name: &str) -> Option<&'static str> {
        let (config, _) = self.pad.as_ref()?;
        let shapes = config.shapes.iter();
        let mut shapes = shapes.filter(|shape| shape.enabled && shape.name == name);
        let action = &shapes.next()?.action;
        let is_certain = shapes.all(|shape| shape.action == *action)
            && self.touched.zone == Some(Zone::Canvas)
            && !matches!(action, Action::Command { .. });
        is_certain.then(|| pad_view::action_name(action))
    }

    fn surface(&self) -> Option<Surface> {
        match &self.pad {
            Some(_) if self.compact => Some(Surface::Compact),
            Some((_, layout)) => Some(Surface::Pad(pad_view::pad_size(layout.pad, PAD_SIZE))),
            None => (self.failure.is_some() || self.missed).then_some(Surface::Note),
        }
    }

    fn note(&self) -> (String, Color) {
        let Some(failure) = &self.failure else {
            return (pad_view::NO_MATCH.into(), pad_view::INK);
        };
        let [y, x] = NOTE_PADDING;
        let room = Size::new(NOTE_SIZE.width - 2.0 * x, NOTE_SIZE.height - 2.0 * y);
        let shown = pad_view::shorten_lines(failure, NOTE_TEXT, pad_view::SANS, room);
        (shown, pad_view::ERROR)
    }

    /// Compact with no finger on the touchpad.
    fn is_resting(&self) -> bool {
        self.pad.is_some() && self.compact && self.view.touch.is_none()
    }

    fn view<'a, Message: 'a>(&'a self) -> Element<'a, Message> {
        if let Some((config, layout)) = &self.pad {
            if self.compact {
                return canvas(Compact {
                    config,
                    layout,
                    view: &self.touched,
                    status: self.status.as_ref(),
                    failure: self.failure.as_deref(),
                    shape: self.shape.as_deref(),
                })
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
            }
            return canvas(PadView {
                config,
                layout: layout.clone(),
                view: self.view.clone(),
                status: self.status.as_ref(),
                failure: self.failure.as_deref(),
                shape: self.shape.as_deref(),
                hint: "No shapes yet",
                selected: None,
                ghost: false,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }
        let (shown, color) = self.note();
        let width = pad_view::text_width(&shown, NOTE_TEXT, pad_view::SANS);
        // See `pad_view::draw_text` for right-to-left text in one line.
        let align = if width <= NOTE_SIZE.width - 2.0 * NOTE_PADDING[1] {
            text::Alignment::Default
        } else {
            text::Alignment::Center
        };
        let plate = container(
            text(shown)
                .size(NOTE_TEXT)
                .color(color)
                .align_x(align)
                .wrapping(text::Wrapping::WordOrGlyph),
        )
        .padding(NOTE_PADDING)
        .style(|_| {
            container::background(pad_view::PLATE)
                .border(border::rounded(12).width(1).color(pad_view::BORDER))
        });
        container(plate)
            .center_x(Length::Fill)
            .align_bottom(Length::Fill)
            .into()
    }
}

impl Surface {
    fn size(self) -> Size {
        match self {
            Self::Pad(size) => size,
            Self::Compact => COMPACT_SIZE,
            Self::Note => NOTE_SIZE,
        }
    }
}

#[cfg(test)]
mod tests {
    use iced::Rectangle;

    use super::*;
    use crate::geometry::{Pad, Side};
    use crate::headless::{Picture, RIGHT_TO_LEFT, Screen};
    use crate::words::LAUNCHER;

    const PAD: Pad = Pad {
        width_mm: 100.0,
        height_mm: 50.0,
    };

    fn state(events: impl IntoIterator<Item = Event>) -> State {
        let mut state = State::default();
        events.into_iter().for_each(|event| state.handle(event));
        state
    }

    fn show() -> Event {
        let config = Config::default();
        let layout = Layout::new(&config.edges, PAD);
        Event::Show {
            config,
            layout,
            compact: false,
        }
    }

    fn show_compact() -> Event {
        let Event::Show { config, layout, .. } = show() else {
            unreachable!()
        };
        Event::Show {
            config,
            layout,
            compact: true,
        }
    }

    fn view(touch: Option<[f32; 2]>) -> Event {
        Event::View(View {
            touch,
            ..View::default()
        })
    }

    fn seek(seconds: i32) -> Event {
        Event::Status(Status::Seek { seconds })
    }

    fn failed() -> Event {
        Event::Status(Status::Failed("no player".into()))
    }

    fn is_error([r, g, _]: [u8; 3]) -> bool {
        r > 0xb0 && g < 0xa0
    }

    #[test]
    fn a_new_hold_clears_the_last_failure() {
        let state = state([show(), failed(), Event::Hide, show_compact()]);
        assert_eq!(state.failure, None);
    }

    #[test]
    fn a_late_failure_during_a_hold_is_still_shown() {
        let mut state = state([show_compact(), failed()]);
        let picture = Screen::new(COMPACT_SIZE).draw(state.view::<()>());
        assert!(
            picture
                .find(iced::Rectangle::with_size(COMPACT_SIZE), is_error)
                .is_some()
        );
        state.handle(Event::Hide);
        assert_eq!(state.surface(), Some(Surface::Note));
    }

    #[test]
    fn a_failure_never_replaces_the_touched_readout() {
        let touch = View {
            zone: Some(Zone::Edge(Side::Right)),
            touch: Some([99.0, 20.0]),
            ..View::default()
        };
        let level = Status::Level {
            level: crate::engine::Level::Brightness,
            percent: 50,
            muted: false,
        };
        let state = state([
            show_compact(),
            Event::View(touch),
            Event::Status(level),
            failed(),
        ]);
        let picture = Screen::new(COMPACT_SIZE).draw(state.view::<()>());
        let all = iced::Rectangle::with_size(COMPACT_SIZE);
        assert!(
            picture.find(all, crate::headless::is_ink).is_some(),
            "no readout drawn"
        );
        assert!(
            picture.find(all, is_error).is_none(),
            "failure over the readout"
        );
    }

    #[test]
    fn seek_steps_add_up_until_the_next_touch() {
        let touch = Some([50.0, 45.0]);
        let slide = [show(), view(touch), seek(5), view(touch), seek(5)];
        let mut state = state(slide);
        assert_eq!(state.status, Some(Status::Seek { seconds: 10 }));
        state.handle(view(None));
        assert_eq!(state.status, Some(Status::Seek { seconds: 10 }));
        state.handle(view(touch));
        assert_eq!(state.status, None);
        state.handle(seek(-5));
        assert_eq!(state.status, Some(Status::Seek { seconds: -5 }));
    }

    #[test]
    fn a_failure_outlives_the_pad_and_other_messages_do_not() {
        let pad = Some(Surface::Pad(pad_view::pad_size(PAD, PAD_SIZE)));
        assert_eq!(state([show()]).surface(), pad);
        assert_eq!(state([show(), failed()]).surface(), pad);
        assert_eq!(
            state([show(), failed(), Event::Hide]).surface(),
            Some(Surface::Note)
        );
        assert_eq!(
            state([show(), Event::Hide, failed()]).surface(),
            Some(Surface::Note)
        );
        assert_eq!(state([show(), seek(5), Event::Hide]).surface(), None);
        assert_eq!(state([show(), Event::Hide, seek(5)]).surface(), None);
    }

    #[test]
    fn a_new_result_takes_the_failure_away() {
        let ran = || Event::Status(Status::Ran("Launcher".into()));
        for result in [ran(), seek(5), Event::Status(Status::ShapeUnknown)] {
            assert_eq!(state([show(), failed(), result]).failure, None);
        }
        let touch = view(Some([50.0, 25.0]));
        let mut state = state([show(), failed(), ran(), failed(), touch]);
        assert_eq!(state.failure.as_deref(), Some("no player"));
        // The time of the first failure is over.
        state.finish(Waited::Failure(1));
        assert!(state.failure.is_some());
    }

    #[test]
    fn no_match_outlives_the_pad_for_a_moment() {
        let miss = || Event::Status(Status::ShapeUnknown);
        let mut missed = state([show(), miss()]);
        missed.update(Event::Hide);
        assert_eq!(missed.surface(), Some(Surface::Note));
        missed.finish(Waited::Miss(1));
        assert_eq!(missed.surface(), None);
        // A new touch takes the old result away.
        let touch = view(Some([50.0, 25.0]));
        let state = state([show(), miss(), touch, Event::Hide]);
        assert_eq!(state.surface(), None);
    }

    #[test]
    fn the_compact_form_becomes_the_pad_once_the_finger_rests() {
        let mut state = State::default();
        let touch = Some([95.0, 25.0]);
        for event in [show_compact(), view(touch), view(None), view(touch)] {
            state.update(event);
        }
        assert_eq!(state.surface(), Some(Surface::Compact));
        // The finger came back before the time was over.
        state.finish(Waited::Rest(3));
        state.finish(Waited::Rest(4));
        assert_eq!(state.surface(), Some(Surface::Compact));
        state.update(view(None));
        assert_eq!(state.touched.touch, touch);
        state.finish(Waited::Rest(5));
        assert!(matches!(state.surface(), Some(Surface::Pad(_))));
    }

    #[test]
    fn the_users_shapes_are_in_the_canvas_at_rest() {
        let size = Size::new(480.0, 240.0);
        let scale = size.width / PAD.width_mm;
        for (count, in_first_row) in [(0, 0), (1, 1), (3, 3), (20, 8)] {
            let mut config = Config::default();
            let shapes = config.shapes.iter().cycle().take(count).cloned();
            config.shapes = shapes.collect();
            let layout = Layout::new(&config.edges, PAD);
            let canvas = layout.canvas();
            let show = Event::Show {
                config,
                layout,
                compact: false,
            };
            let picture = Screen::new(size).draw(state([show]).view::<()>());
            picture.save(&format!("overlay-{count}-shapes"));
            let rows = if count == 20 { 3.0 } else { 1.0 };
            let has_ink = |x: &i32| {
                let column = Rectangle {
                    x: *x as f32,
                    y: canvas.min[1] * scale,
                    width: 1.0,
                    height: canvas.height() * scale / rows,
                };
                let is_white = |[r, g, b]: [u8; 3]| r.min(g).min(b) > 0xd0;
                picture.find(column, is_white).is_some()
            };
            let columns = (canvas.min[0] * scale) as i32..(canvas.max[0] * scale) as i32;
            let starts = columns.filter(|x| has_ink(x) && !has_ink(&(x - 1)));
            assert_eq!(starts.count(), in_first_row, "{count} shapes");
        }
    }

    #[test]
    fn a_recognised_shape_shows_what_it_ran() {
        let ran = |name: &str| Event::Status(Status::Ran(name.into()));
        let touch = |zone| {
            Event::View(View {
                zone: Some(zone),
                touch: Some([50.0, 25.0]),
                ..View::default()
            })
        };
        let after = |zone, change: &dyn Fn(&mut Config), name: &str| {
            let Event::Show {
                mut config,
                layout,
                compact,
            } = show()
            else {
                unreachable!()
            };
            change(&mut config);
            let show = Event::Show {
                config,
                layout,
                compact,
            };
            let state = state([show, touch(zone), view(None), ran(name)]);
            let Some(Status::Ran(shown)) = state.status else {
                unreachable!()
            };
            (shown, state.shape)
        };
        let same = |_: &mut Config| {};
        let launcher = (LAUNCHER.to_owned(), Some("Circle".to_owned()));
        assert_eq!(after(Zone::Canvas, &same, "Circle"), launcher);
        // A Button can have the name of a Shape, and some Actions say what they did.
        let top = Zone::Edge(Side::Top);
        assert_eq!(after(top, &same, "Circle"), ("Circle".into(), None));
        assert_eq!(after(Zone::Canvas, &same, "Muted"), ("Muted".into(), None));
        let command = |config: &mut Config| {
            config.shapes[0].action = Action::Command {
                command: "kitty".into(),
            };
        };
        assert_eq!(
            after(Zone::Canvas, &command, "Circle"),
            ("Circle".into(), None)
        );
        // Nothing tells which of the two it was.
        let twice = |config: &mut Config| config.shapes[1].name = "Circle".into();
        assert_eq!(
            after(Zone::Canvas, &twice, "Circle"),
            ("Circle".into(), None)
        );
    }

    /// The Overlay after the first Shape, renamed to `shape`, ran its Action.
    fn ran_by(shape: &str, compact: bool) -> Picture {
        let Event::Show {
            mut config, layout, ..
        } = show()
        else {
            unreachable!()
        };
        config.shapes[0].name = shape.into();
        let touch = Event::View(View {
            zone: Some(Zone::Canvas),
            touch: Some([50.0, 25.0]),
            ..View::default()
        });
        let show = Event::Show {
            config,
            layout,
            compact,
        };
        let ran = Event::Status(Status::Ran(shape.into()));
        let state = state([show, touch, view(None), ran]);
        assert_eq!(state.shape.as_deref(), Some(shape));
        let size = state.surface().unwrap().size();
        Screen::new(size).draw(state.view::<()>())
    }

    #[test]
    fn the_full_overlay_names_the_shape_that_ran() {
        assert!(ran_by("Circle", false) != ran_by("Zigzag", false));
    }

    #[test]
    fn the_compact_overlay_names_the_shape_that_ran() {
        assert!(ran_by("Circle", true) != ran_by("Zigzag", true));
    }

    #[test]
    fn a_right_to_left_failure_is_drawn_on_its_plate() {
        let is_error = |[r, g, _]: [u8; 3]| r > 0xb0 && g < 0xa0;
        for name in RIGHT_TO_LEFT {
            let failed = Event::Status(Status::Failed(name.into()));
            let state = state([failed]);
            let picture = Screen::new(NOTE_SIZE).draw(state.view::<()>());
            picture.save(&format!("note-{}", name.len()));
            let all = Rectangle::with_size(NOTE_SIZE);
            let ink = picture.find(all, is_error);
            let ink = ink.unwrap_or_else(|| panic!("{name}: nothing drawn"));
            let off = ink.center_x() - all.center_x();
            assert!(off.abs() < 4.0, "{name}: {off} px off the center");
        }
    }

    #[test]
    fn a_long_failure_ends_in_an_ellipsis() {
        let shown = |text: &str| {
            let state = state([Event::Status(Status::Failed(text.into()))]);
            state.note().0
        };
        assert_eq!(shown("no player"), "no player");
        let long = "The command could not be started. ".repeat(20);
        let cut = shown(&long);
        let kept = cut.strip_suffix('…').unwrap_or_else(|| panic!("{cut}"));
        assert!(kept.len() > 100 && long.starts_with(kept), "{cut}");
        assert_eq!(state([]).note().0, pad_view::NO_MATCH);
    }

    #[test]
    fn a_failure_of_wide_letters_stays_on_its_note() {
        let japanese = "コマンド「wpctl」を実行できませんでした。そのようなファイルやディレクトリはありません。設定ファイルを確認してください。";
        let is_background = |pixel| pixel == [0x40, 0x00, 0x80];
        for text in [
            japanese.repeat(12),
            "漢".repeat(600),
            "😀".repeat(600),
            "W".repeat(600),
        ] {
            let state = state([Event::Status(Status::Failed(text.clone()))]);
            assert!(state.note().0.ends_with('…'), "{text}");
            let picture = Screen::new(NOTE_SIZE).draw(state.view::<()>());
            picture.save(&format!("note-wide-{}", text.chars().next().unwrap()));
            let top = Rectangle::new(iced::Point::ORIGIN, Size::new(NOTE_SIZE.width, 4.0));
            let plate = picture.find(top, |pixel| !is_background(pixel));
            assert_eq!(plate, None, "{text}: the plate is taller than the Note");
        }
    }

    #[test]
    fn showing_again_forgets_the_last_time() {
        let miss = || Event::Status(Status::ShapeUnknown);
        for old in [miss(), seek(5)] {
            assert_eq!(state([show(), old, show()]).status, None);
        }
        let state = state([show(), miss(), Event::Hide, show()]);
        assert!(!state.missed && state.status.is_none());
        assert!(matches!(state.surface(), Some(Surface::Pad(_))));
    }

    #[test]
    fn an_old_timer_leaves_a_newer_no_match_alone() {
        let miss = || Event::Status(Status::ShapeUnknown);
        let mut state = State::default();
        for event in [show(), miss(), Event::Hide, show(), miss(), Event::Hide] {
            state.update(event);
        }
        state.finish(Waited::Miss(1));
        assert_eq!(state.surface(), Some(Surface::Note));
        state.finish(Waited::Miss(2));
        assert_eq!(state.surface(), None);
    }

    #[test]
    fn a_failure_of_several_lines_becomes_one_paragraph() {
        let text = "error at line 5\n  |\n5 | size_mm = x\n";
        let state = state([Event::Status(Status::Failed(text.into()))]);
        let shown = state.failure.as_deref();
        assert_eq!(shown, Some("error at line 5 | 5 | size_mm = x"));
    }

    #[test]
    fn a_failure_stays_for_its_full_time() {
        let mut state = State::default();
        state.update(failed());
        state.update(failed());
        state.finish(Waited::Failure(1));
        assert!(state.surface().is_some());
        state.finish(Waited::Failure(2));
        assert!(state.surface().is_none());
    }
}
