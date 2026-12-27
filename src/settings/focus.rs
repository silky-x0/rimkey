//! iced lets only text fields take keyboard focus. This gives it to any widget.

use iced::advanced::widget::operation::{Focusable, Operation, Outcome, Scrollable, focusable};
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::border::Radius;
use iced::keyboard::{self, Key, key::Named};
use iced::widget::{Id, operation};
use iced::{
    Border, Color, Element, Event, Length, Rectangle, Renderer, Size, Task, Theme, Vector, border,
    touch,
};

use crate::pad_view::WHITE;

const RING_GAP: f32 = 3.0;
const FRAME: f32 = 4.0;
const SCROLL_MARGIN: f32 = 24.0;

type OnKey<'a, Message> = Box<dyn Fn(Named) -> Option<Message> + 'a>;

struct Focus<'a, Message> {
    id: Id,
    frame: Option<Frame>,
    content: Element<'a, Message>,
    on_key: OnKey<'a, Message>,
}

struct State {
    id: Id,
    focused: bool,
    /// Whoever clicked knows where, and gets no ring until the next key.
    clicked: bool,
}

/// A ring inside the control instead of around it. The rectangle is relative to the control.
pub type Frame = (Rectangle, Radius);

/// Tab reaches `content`, and `on_key` gets the keys pressed while it has the focus. No two
/// controls share an `id`, so that the focus can come back to the same one.
pub fn focus<'a, Message: 'a>(
    id: impl Into<Id>,
    content: impl Into<Element<'a, Message>>,
    on_key: impl Fn(Named) -> Option<Message> + 'a,
) -> Element<'a, Message> {
    framed_focus(id, content, None, on_key)
}

pub fn framed_focus<'a, Message: 'a>(
    id: impl Into<Id>,
    content: impl Into<Element<'a, Message>>,
    frame: Option<Frame>,
    on_key: impl Fn(Named) -> Option<Message> + 'a,
) -> Element<'a, Message> {
    Element::new(Focus {
        id: id.into(),
        frame,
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
        tree::State::new(State {
            id: self.id.clone(),
            focused: false,
            clicked: false,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        // iced keeps the state by position, where another control can be by now.
        if tree.state.downcast_ref::<State>().id != self.id {
            tree.state = self.state();
        }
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
        operation.focusable(Some(&self.id), layout.bounds(), state);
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
        let clicked = match event {
            Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(touch::Event::FingerPressed { .. }) => true,
            Event::Keyboard(keyboard::Event::KeyPressed { .. }) => false,
            _ => state.clicked,
        };
        if clicked != std::mem::replace(&mut state.clicked, clicked) && state.focused {
            shell.request_redraw();
        }
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if state.focused =>
            {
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
        let state = tree.state.downcast_ref::<State>();
        if state.focused && !state.clicked {
            let bounds = layout.bounds();
            let (bounds, width, radius) = match self.frame {
                Some((frame, radius)) => {
                    let frame = frame + Vector::new(bounds.x, bounds.y);
                    // Leaves the text of a low Button free.
                    let thick = ((frame.height.min(frame.width) - 12.0) / 2.0).clamp(1.0, FRAME);
                    (frame, thick, radius)
                }
                None => (bounds.expand(RING_GAP), 2.0, border::radius(6.0 + RING_GAP)),
            };
            let ring = renderer::Quad {
                bounds,
                border: Border {
                    color: WHITE,
                    width,
                    radius,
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

/// The widget with the focus.
pub fn focused() -> Task<Option<Id>> {
    iced::advanced::widget::operate(Focused(None))
}

struct Focused(Option<Id>);

impl Operation<Option<Id>> for Focused {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<Id>>)) {
        operate(self);
    }

    fn focusable(&mut self, id: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            self.0 = id.cloned();
        }
    }

    fn finish(&self) -> Outcome<Option<Id>> {
        Outcome::Some(self.0.clone())
    }
}

/// Focuses the first of `ids` that is there.
pub fn focus_first<Message: Send + 'static>(ids: Vec<Id>) -> Task<Message> {
    iced::advanced::widget::operate(FirstOf::new(ids, false))
}

/// The same, unless a widget still has the focus.
pub fn focus_if_lost<Message: Send + 'static>(ids: Vec<Id>) -> Task<Message> {
    iced::advanced::widget::operate(FirstOf::new(ids, true))
}

struct FirstOf {
    ids: Vec<Id>,
    found: Option<usize>,
    only_if_lost: bool,
    is_focused: bool,
}

impl FirstOf {
    fn new(ids: Vec<Id>, only_if_lost: bool) -> Self {
        Self {
            ids,
            found: None,
            only_if_lost,
            is_focused: false,
        }
    }
}

impl<T: 'static> Operation<T> for FirstOf {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn focusable(&mut self, id: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        self.is_focused |= state.is_focused();
        let found = self.ids.iter().position(|wanted| Some(wanted) == id);
        self.found = self.found.into_iter().chain(found).min();
    }

    fn finish(&self) -> Outcome<T> {
        match self.found {
            Some(i) if !(self.only_if_lost && self.is_focused) => {
                Outcome::Chain(Box::new(focusable::focus(self.ids[i].clone())))
            }
            _ => Outcome::None,
        }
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
    /// The area that the next `traverse` goes into.
    next: Option<Scrolled>,
    scrollable: Option<Scrolled>,
    found: Option<(Id, f32)>,
}

struct Scrolled {
    id: Id,
    window: Rectangle,
    offset: f32,
}

impl Operation<Option<(Id, f32)>> for HiddenFocus {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<Option<(Id, f32)>>)) {
        let Some(inner) = self.next.take() else {
            return operate(self);
        };
        let outer = self.scrollable.replace(inner);
        operate(self);
        self.scrollable = outer;
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        window: Rectangle,
        _: Rectangle,
        translation: Vector,
        _: &mut dyn Scrollable,
    ) {
        self.next = id.map(|id| Scrolled {
            id: id.clone(),
            window,
            offset: translation.y,
        });
    }

    fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if let Some(scrolled) = &self.scrollable
            && state.is_focused()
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
    let margin = ((window.height - widget.height) / 2.0).clamp(0.0, SCROLL_MARGIN);
    let top = widget.y - window.y - margin;
    let bottom = widget.y + widget.height - window.y - window.height + margin;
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
        assert_eq!(offset_to_show(at(300.0, 180.0), window, 0.0), Some(240.0));
    }
}
