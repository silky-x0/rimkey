#[cfg(target_os = "linux")]
mod linux;
#[cfg(windows)]
mod windows;

use std::time::Duration;

use iced::widget::{canvas, container, text};
use iced::{Element, Length, Size, border};

#[cfg(target_os = "linux")]
pub use linux::run;
#[cfg(windows)]
pub use windows::{CLASS, run};

use crate::config::Config;
use crate::engine::{Level, View};
use crate::geometry::Layout;
use crate::pad_view::{self, PadView};

const PAD_SIZE: Size = Size::new(560.0, 360.0);
const FAILURE_SIZE: Size = Size::new(460.0, 96.0);
const FAILURE_CHARS: usize = 150;
const FAILURE_TIME: Duration = Duration::from_secs(3);
#[derive(Debug, Clone)]
pub enum Event {
    Show {
        config: Config,
        layout: Layout,
        /// A finger landed before the delay ended.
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

#[derive(Default)]
struct State {
    pad: Option<(Config, Layout)>,
    view: View,
    status: Option<Status>,
    failure: Option<String>,
    failures: u32,
}

/// What is on the screen. A failure gets its own small surface once the pad is gone.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Surface {
    Pad(Size),
    Failure,
}

impl State {
    fn handle(&mut self, event: Event) {
        match event {
            Event::Show { config, layout, .. } => {
                self.pad = Some((config, layout));
                self.view = View::default();
                self.status = None;
            }
            Event::Hide => self.pad = None,
            Event::View(view) => {
                if view.touch.is_some() && self.view.touch.is_none() {
                    self.status = None;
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
            Event::Status(status) => self.status = Some(status),
        }
    }

    fn surface(&self) -> Option<Surface> {
        match (&self.pad, &self.failure) {
            (Some((_, layout)), _) => Some(Surface::Pad(pad_view::pad_size(layout.pad, PAD_SIZE))),
            (None, Some(_)) => Some(Surface::Failure),
            (None, None) => None,
        }
    }

    fn view<'a, Message: 'a>(&'a self) -> Element<'a, Message> {
        if let Some((config, layout)) = &self.pad {
            let has_shapes = config.shapes.iter().any(|shape| shape.enabled);
            return canvas(PadView {
                config,
                layout: layout.clone(),
                view: self.view.clone(),
                status: self.status.as_ref(),
                failure: self.failure.as_deref(),
                hint: if has_shapes { "Draw a shape" } else { "" },
                on_zone: None,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }
        let failure = self.failure.as_deref().unwrap_or_default();
        let mut shown: String = failure.chars().take(FAILURE_CHARS).collect();
        if shown.len() < failure.len() {
            shown.push('…');
        }
        let plate = container(
            text(shown)
                .size(14)
                .color(pad_view::ERROR)
                .center()
                .wrapping(text::Wrapping::WordOrGlyph),
        )
        .padding([12, 20])
        .style(|_| container::background(pad_view::PLATE).border(border::rounded(12)));
        container(plate)
            .center_x(Length::Fill)
            .align_bottom(Length::Fill)
            .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::Pad;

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
        let pad = Some(Surface::Pad(Size::new(560.0, 280.0)));
        assert_eq!(state([show()]).surface(), pad);
        assert_eq!(state([show(), failed()]).surface(), pad);
        assert_eq!(
            state([show(), failed(), Event::Hide]).surface(),
            Some(Surface::Failure)
        );
        assert_eq!(
            state([show(), Event::Hide, failed()]).surface(),
            Some(Surface::Failure)
        );
        assert_eq!(state([show(), seek(5), Event::Hide]).surface(), None);
        assert_eq!(state([show(), Event::Hide, seek(5)]).surface(), None);
    }

    #[test]
    fn a_failure_of_several_lines_becomes_one_paragraph() {
        let text = "error at line 5\n  |\n5 | size_mm = x\n";
        let state = state([Event::Status(Status::Failed(text.into()))]);
        let shown = state.failure.as_deref();
        assert_eq!(shown, Some("error at line 5 | 5 | size_mm = x"));
    }
}
