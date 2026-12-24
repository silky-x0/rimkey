//! iced lets only text fields take keyboard focus. This gives it to any widget.

use iced::advanced::widget::operation::{Focusable, Operation, Outcome, Scrollable};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, operation};
use iced::{
    Border, Color, Element, Event, Length, Rectangle, Renderer, Size, Task, Theme, Vector, border,
};

use crate::pad_view::INK;

const RING_GAP: f32 = 3.0;
const SCROLL_MARGIN: f32 = 24.0;

type OnKey<'a, Message> = Box<dyn Fn(Named) -> Option<Message> + 'a>;

struct Focus<'a, Message> {
    id: Option<Id>,
    content: Element<'a, Message>,
    on_key: OnKey<'a, Message>,
}

#[derive(Default)]
struct State {
    focused: bool,
}

/// Tab reaches `content`, and `on_key` gets the keys pressed while it has the focus.
pub fn focus<'a, Message: 'a>(
    content: impl Into<Element<'a, Message>>,
    on_key: impl Fn(Named) -> Option<Message> + 'a,
) -> Element<'a, Message> {
    Element::new(Focus {
        id: None,
        content: content.into(),
        on_key: Box::new(on_key),
    })
}

/// `focus` that `operation::focus` finds by `id`.
pub fn focus_as<'a, Message: 'a>(
    id: impl Into<Id>,
    content: impl Into<Element<'a, Message>>,
    on_key: impl Fn(Named) -> Option<Message> + 'a,
) -> Element<'a, Message> {
    Element::new(Focus {
        id: Some(id.into()),
        content: content.into(),
        on_key: Box::new(on_key),
    })
}

impl Focusable for State {
    fn is_focused(&self) -> bool {
        self.focused
    }

    fn focus(&mut self) {
        self.focused = true;
    }

    fn unfocus(&mut self) {
        self.focused = false;
    }
}

impl<Message> Widget<Message, Theme, Renderer> for Focus<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let content = self.content.as_widget_mut();
        let node = content.layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(node.size(), vec![node])
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();
        operation.focusable(self.id.as_ref(), layout.bounds(), state);
        let content = self.content.as_widget_mut();
        operation.traverse(&mut |operation| {
            let layout = layout.children().next().unwrap();
            content.operate(&mut tree.children[0], layout, renderer, operation);
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_)) if state.focused => {
                state.focused = false;
                shell.request_redraw();
            }
            Event::Keyboard(keyboard::Event::KeyPressed { key, .. }) if state.focused => {
                let key = match key {
                    Key::Named(named) => Some(*named),
                    Key::Character(c) if c == " " => Some(Named::Space),
                    _ => None,
                };
                if let Some(message) = key.and_then(&self.on_key) {
                    shell.publish(message);
                    shell.capture_event();
                    return;
                }
            }
            _ => {}
        }
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout.children().next().unwrap(),
            cursor,
            viewport,
        );
        if tree.state.downcast_ref::<State>().focused {
            let ring = renderer::Quad {
                bounds: layout.bounds().expand(RING_GAP),
                border: Border {
                    color: INK,
                    width: 2.0,
                    radius: border::radius(6.0 + RING_GAP),
                },
                ..renderer::Quad::default()
            };
            renderer::Renderer::fill_quad(renderer, ring, Color::TRANSPARENT);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout.children().next().unwrap(),
            cursor,
            viewport,
            renderer,
        )
    }

    fn overlay<'a>(
        &'a mut self,
        tree: &'a mut Tree,
        layout: Layout<'a>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'a, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next().unwrap(),
            renderer,
            viewport,
            translation,
        )
    }
}

/// Where to scroll so that the focused widget is in view.
pub fn hidden_focus() -> Task<Option<(Id, f32)>> {
    iced::advanced::widget::operate(HiddenFocus::default())
}

pub fn scroll_to<Message: Send + 'static>((id, y): (Id, f32)) -> Task<Message> {
    operation::scroll_to(
        id,
        operation::AbsoluteOffset {
            x: None,
            y: Some(y),
        },
    )
}

#[derive(Default)]
struct HiddenFocus {
    scrollable: Option<Scrolled>,
    found: Option<(Id, f32)>,
}

struct Scrolled {
    id: Id,
    window: Rectangle,
    content: Rectangle,
    offset: f32,
}

impl Operation<Option<(Id, f32)>> for HiddenFocus {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<(Id, f32)>>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        window: Rectangle,
        content: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.scrollable = id.map(|id| Scrolled {
            id: id.clone(),
            window,
            content,
            offset: translation.y,
        });
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if let Some(scrolled) = &self.scrollable
            && state.is_focused()
            && scrolled.content.contains(bounds.center())
            && let Some(y) = offset_to_show(bounds, scrolled.window, scrolled.offset)
        {
            self.found = Some((scrolled.id.clone(), y));
        }
    }

    fn finish(&self) -> Outcome<Option<(Id, f32)>> {
        Outcome::Some(self.found.clone())
    }
}

/// `widget` is where it would be without scrolling.
fn offset_to_show(widget: Rectangle, window: Rectangle, offset: f32) -> Option<f32> {
    let top = widget.y - window.y - SCROLL_MARGIN;
    let bottom = widget.y + widget.height - window.y - window.height + SCROLL_MARGIN;
    if offset > top {
        Some(top.max(0.0))
    } else if offset < bottom {
        Some(bottom)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolls_only_to_a_hidden_widget() {
        let at = |y, height| Rectangle {
            x: 0.0,
            y,
            width: 100.0,
            height,
        };
        let window = at(50.0, 200.0);
        assert_eq!(offset_to_show(at(100.0, 30.0), window, 0.0), None);
        assert_eq!(offset_to_show(at(300.0, 30.0), window, 0.0), Some(104.0));
        assert_eq!(offset_to_show(at(300.0, 30.0), window, 104.0), None);
        assert_eq!(offset_to_show(at(100.0, 30.0), window, 104.0), Some(26.0));
        assert_eq!(offset_to_show(at(55.0, 30.0), window, 10.0), Some(0.0));
    }
}
