use std::time::{Duration, Instant};

use crate::config::{Action, Behavior, Config};
use crate::geometry::{Layout, Pad, Point, Side, Zone};
use crate::shapes;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Input {
    TriggerDown {
        other_key_held: bool,
    },
    TriggerUp,
    OtherKeyDown,
    Touch {
        id: i32,
        phase: Phase,
        at: Point,
    },
    /// Whether any physical button of the touchpad is down.
    PadButtons {
        held: bool,
    },
    /// Ends Zone Mode, and with it every touch.
    PadLost,
    Tick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Down,
    Move,
    /// `at` is the last known position.
    Up,
    /// The finger is gone without a deliberate lift, such as a palm.
    Cancel,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// Take the touchpad away from the pointer.
    Grab,
    /// Give the touchpad back.
    Release,
    ShowOverlay,
    HideOverlay,
    /// Press and release a harmless key, so the Trigger Key alone does not open a menu.
    MaskKey,
    Adjust {
        level: Level,
        percent: i32,
    },
    /// Negative is backward.
    Seek {
        seconds: i32,
    },
    Run(Action),
    /// Followed by `Run`.
    ShapeMatched {
        name: String,
    },
    ShapeUnknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Volume,
    Brightness,
}

/// What the Overlay draws on top of the `Layout`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct View {
    pub zone: Option<Zone>,
    pub touch: Option<Point>,
    /// Empty unless a Shape is being drawn on the Canvas.
    pub stroke: Vec<Point>,
    pub pressed_button: Option<usize>,
}

const MM_PER_PERCENT: f32 = 0.5;
const MM_PER_SEEK_STEP: f32 = 8.0;

pub struct Engine {
    config: Config,
    next_config: Option<Config>,
    layout: Layout,
    trigger_held: bool,
    grabbed: bool,
    fingers: Vec<i32>,
    pad_button_held: bool,
    zone_mode: Option<ZoneMode>,
}

struct ZoneMode {
    show_overlay_at: Instant,
    overlay_visible: bool,
    masked: bool,
    touch: Option<ActiveTouch>,
}

struct ActiveTouch {
    id: i32,
    zone: Zone,
    start: Point,
    at: Point,
    button: Option<usize>,
    /// Slider percent or seek steps already sent for this touch.
    steps_sent: f32,
    stroke: Vec<Point>,
}

impl Engine {
    /// `config` must be valid for `pad`.
    pub fn new(config: Config, pad: Pad) -> Self {
        Self {
            layout: Layout::new(&config.edges, pad),
            config,
            next_config: None,
            trigger_held: false,
            grabbed: false,
            fingers: Vec::new(),
            pad_button_held: false,
            zone_mode: None,
        }
    }

    pub fn handle(&mut self, input: Input, now: Instant) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::TriggerDown { other_key_held } => {
                if !self.trigger_held && !other_key_held {
                    let delay = Duration::from_millis(self.config.overlay_delay_ms.into());
                    self.zone_mode = Some(ZoneMode {
                        show_overlay_at: now + delay,
                        overlay_visible: false,
                        masked: false,
                        touch: None,
                    });
                }
                self.trigger_held = true;
            }
            Input::TriggerUp => {
                self.trigger_held = false;
                self.leave_zone_mode(&mut out);
            }
            Input::OtherKeyDown => self.leave_zone_mode(&mut out),
            Input::Touch { id, phase, at } => match phase {
                Phase::Down => self.touch_down(id, at, &mut out),
                Phase::Move => self.touch_move(id, at, &mut out),
                Phase::Up => self.touch_up(id, at, &mut out),
                Phase::Cancel => drop(self.touch_cancel(id)),
            },
            Input::PadButtons { held } => self.pad_button_held = held,
            Input::PadLost => {
                self.fingers.clear();
                self.pad_button_held = false;
                self.leave_zone_mode(&mut out);
            }
            Input::Tick => {}
        }

        // Before the Grab, which may still be refused.
        if self.deadline().is_some_and(|deadline| deadline <= now)
            && let Some(zone_mode) = &mut self.zone_mode
        {
            zone_mode.show_overlay(&mut out);
        }
        let pad_is_idle = self.fingers.is_empty() && !self.pad_button_held;
        if pad_is_idle && self.grabbed != self.zone_mode.is_some() {
            self.grabbed = !self.grabbed;
            out.push(if self.grabbed {
                Output::Grab
            } else {
                Output::Release
            });
        }
        self.apply_next_config();
        out
    }

    /// Whether the touchpad really is taken, after a `Grab` or `Release`. If that did not happen, the
    /// next input asks again.
    pub fn set_grabbed(&mut self, grabbed: bool) {
        self.grabbed = grabbed;
    }

    /// When to send the next `Tick`.
    pub fn deadline(&self) -> Option<Instant> {
        self.zone_mode
            .as_ref()
            .filter(|zone_mode| self.grabbed && !zone_mode.overlay_visible)
            .map(|zone_mode| zone_mode.show_overlay_at)
    }

    pub fn view(&self) -> View {
        self.zone_mode
            .as_ref()
            .and_then(|zone_mode| zone_mode.touch.as_ref())
            .map(|touch| View {
                zone: Some(touch.zone),
                touch: Some(touch.at),
                stroke: touch.stroke.clone(),
                pressed_button: touch.pressed_button(&self.layout),
            })
            .unwrap_or_default()
    }

    /// Takes effect once the Trigger Key is up and the touchpad is released.
    pub fn set_config(&mut self, config: Config) {
        self.next_config = Some(config);
        self.apply_next_config();
    }

    /// The config in effect, which may be older than the last `set_config`.
    pub fn config(&self) -> &Config {
        &self.config
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    fn apply_next_config(&mut self) {
        if !self.trigger_held
            && !self.grabbed
            && let Some(config) = self.next_config.take()
        {
            self.layout = Layout::new(&config.edges, self.layout.pad);
            self.config = config;
        }
    }

    fn leave_zone_mode(&mut self, out: &mut Vec<Output>) {
        if let Some(zone_mode) = self.zone_mode.take()
            && zone_mode.overlay_visible
        {
            out.push(Output::HideOverlay);
        }
    }

    fn touch_down(&mut self, id: i32, at: Point, out: &mut Vec<Output>) {
        if self.fingers.contains(&id) {
            return;
        }
        let first = self.fingers.is_empty();
        self.fingers.push(id);
        let Some(zone_mode) = &mut self.zone_mode else {
            return;
        };
        // Until the Grab the touch belongs to the pointer.
        if !first || !self.grabbed {
            return;
        }
        zone_mode.show_overlay(out);
        if !zone_mode.masked {
            zone_mode.masked = true;
            out.push(Output::MaskKey);
        }
        let zone = self.layout.zone_at(at);
        zone_mode.touch = Some(ActiveTouch {
            id,
            zone,
            start: at,
            at,
            button: self.layout.button_at(zone, at),
            steps_sent: 0.0,
            stroke: if zone == Zone::Canvas {
                vec![at]
            } else {
                Vec::new()
            },
        });
    }

    fn touch_move(&mut self, id: i32, at: Point, out: &mut Vec<Output>) {
        let Some(touch) = self
            .zone_mode
            .as_mut()
            .and_then(|zone_mode| zone_mode.touch.as_mut())
            .filter(|touch| touch.id == id && touch.at != at)
        else {
            return;
        };
        touch.at = at;
        let Zone::Edge(side) = touch.zone else {
            touch.stroke.push(at);
            return;
        };
        let edge = self.config.edges.get(side);
        let mut slider = |level| {
            let percent = touch.take_steps(side, MM_PER_PERCENT / edge.sensitivity);
            (percent != 0).then_some(Output::Adjust { level, percent })
        };
        out.extend(match &edge.behavior {
            Behavior::Volume => slider(Level::Volume),
            Behavior::Brightness => slider(Level::Brightness),
            Behavior::Seek { seconds } => {
                let steps = touch.take_steps(side, MM_PER_SEEK_STEP / edge.sensitivity);
                (steps != 0).then(|| Output::Seek {
                    seconds: steps * i32::from(*seconds),
                })
            }
            Behavior::Buttons(_) => None,
        });
    }

    fn touch_cancel(&mut self, id: i32) -> Option<ActiveTouch> {
        self.fingers.retain(|&finger| finger != id);
        self.zone_mode
            .as_mut()
            .and_then(|zone_mode| zone_mode.touch.take_if(|touch| touch.id == id))
    }

    fn touch_up(&mut self, id: i32, at: Point, out: &mut Vec<Output>) {
        self.touch_move(id, at, out);
        let Some(touch) = self.touch_cancel(id) else {
            return;
        };
        match touch.zone {
            Zone::Canvas if shapes::length(&touch.stroke) >= shapes::MIN_LENGTH_MM => {
                match shapes::recognise(&touch.stroke, &self.config.shapes) {
                    Some(shape) => out.extend([
                        Output::ShapeMatched {
                            name: shape.name.clone(),
                        },
                        Output::Run(shape.action.clone()),
                    ]),
                    None => out.push(Output::ShapeUnknown),
                }
            }
            Zone::Canvas => {}
            Zone::Edge(side) => {
                if let Behavior::Buttons(buttons) = &self.config.edges.get(side).behavior
                    && let Some(index) = touch.pressed_button(&self.layout)
                {
                    out.push(Output::Run(buttons[index].action.clone()));
                }
            }
        }
    }
}

impl ZoneMode {
    fn show_overlay(&mut self, out: &mut Vec<Output>) {
        if !self.overlay_visible {
            self.overlay_visible = true;
            out.push(Output::ShowOverlay);
        }
    }
}

impl ActiveTouch {
    fn pressed_button(&self, layout: &Layout) -> Option<usize> {
        self.button
            .filter(|_| layout.button_at(self.zone, self.at) == self.button)
    }

    /// Whole steps slid since the last call. The remainder stays for the next one.
    fn take_steps(&mut self, side: Side, mm_per_step: f32) -> i32 {
        let slid = match side {
            Side::Left | Side::Right => self.start[1] - self.at[1],
            Side::Top | Side::Bottom => self.at[0] - self.start[0],
        };
        let steps = (slid / mm_per_step - self.steps_sent).trunc();
        self.steps_sent += steps;
        steps as i32
    }
}

#[cfg(test)]
mod tests {
    use super::Output::*;
    use super::*;

    const PAD: Pad = Pad {
        width_mm: 100.0,
        height_mm: 50.0,
    };
    // Default Zones on PAD: left x < 12, right x > 88, top y < 10 in five 20 mm Buttons,
    // bottom y > 40.
    const LEFT: Point = [5.0, 30.0];
    const RIGHT: Point = [95.0, 30.0];
    const BOTTOM: Point = [50.0, 45.0];
    const CANVAS: Point = [50.0, 25.0];
    const PLAY: Point = [30.0, 5.0];

    struct Rig {
        engine: Engine,
        start: Instant,
        now: Instant,
    }

    impl Rig {
        fn new() -> Self {
            Self::with(|_| {})
        }

        fn with(change: impl FnOnce(&mut Config)) -> Self {
            let mut config = Config::default();
            change(&mut config);
            config.validate(PAD).unwrap();
            let start = Instant::now();
            Self {
                engine: Engine::new(config, PAD),
                start,
                now: start,
            }
        }

        /// Trigger Key held, Overlay up, key masked, no finger down.
        fn in_zone_mode(change: impl FnOnce(&mut Config)) -> Self {
            let mut rig = Self::with(change);
            assert_eq!(rig.trigger(), [Grab]);
            assert_eq!(rig.down(99, CANVAS), [ShowOverlay, MaskKey]);
            assert_eq!(rig.up(99, CANVAS), []);
            rig
        }

        fn send(&mut self, input: Input) -> Vec<Output> {
            self.engine.handle(input, self.now)
        }

        fn at_ms(&mut self, ms: u64) -> &mut Self {
            self.now = self.start + Duration::from_millis(ms);
            self
        }

        fn trigger(&mut self) -> Vec<Output> {
            self.send(Input::TriggerDown {
                other_key_held: false,
            })
        }

        fn touch(&mut self, id: i32, phase: Phase, at: Point) -> Vec<Output> {
            self.send(Input::Touch { id, phase, at })
        }

        fn down(&mut self, id: i32, at: Point) -> Vec<Output> {
            self.touch(id, Phase::Down, at)
        }

        fn slide(&mut self, id: i32, at: Point) -> Vec<Output> {
            self.touch(id, Phase::Move, at)
        }

        fn up(&mut self, id: i32, at: Point) -> Vec<Output> {
            self.touch(id, Phase::Up, at)
        }

        /// One finger along `path`, returning everything that happened.
        fn stroke(&mut self, path: &[Point]) -> Vec<Output> {
            let mut out = self.down(1, path[0]);
            for &at in &path[1..] {
                out.extend(self.slide(1, at));
            }
            out.extend(self.up(1, path[path.len() - 1]));
            out
        }
    }

    fn volume(percent: i32) -> Output {
        Adjust {
            level: Level::Volume,
            percent,
        }
    }

    fn brightness(percent: i32) -> Output {
        Adjust {
            level: Level::Brightness,
            percent,
        }
    }

    #[test]
    fn a_bare_tap_of_the_trigger_key_only_grabs_and_releases() {
        let mut rig = Rig::new();
        assert_eq!(rig.trigger(), [Grab]);
        assert_eq!(rig.at_ms(100).send(Input::TriggerUp), [Release]);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.at_ms(500).send(Input::Tick), []);
    }

    #[test]
    fn overlay_shows_at_the_deadline() {
        let mut rig = Rig::new();
        assert_eq!(rig.engine.deadline(), None);
        rig.trigger();
        let deadline = rig.start + Duration::from_millis(200);
        assert_eq!(rig.engine.deadline(), Some(deadline));
        assert_eq!(rig.at_ms(199).send(Input::Tick), []);
        assert_eq!(rig.at_ms(200).send(Input::Tick), [ShowOverlay]);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.at_ms(201).send(Input::Tick), []);
        assert_eq!(rig.down(1, CANVAS), [MaskKey]);
        assert_eq!(rig.up(1, CANVAS), []);
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay, Release]);
    }

    #[test]
    fn a_held_pad_button_delays_grab_and_release_like_a_finger() {
        let mut rig = Rig::new();
        rig.send(Input::PadButtons { held: true });
        assert_eq!(rig.trigger(), []);
        assert_eq!(rig.at_ms(200).send(Input::Tick), []);
        assert_eq!(rig.down(1, PLAY), [], "the pointer gets this touch");
        assert_eq!(rig.engine.view(), View::default());
        assert_eq!(rig.send(Input::PadButtons { held: false }), []);
        assert_eq!(rig.up(1, PLAY), [Grab]);
        assert_eq!(rig.send(Input::Tick), [ShowOverlay]);

        assert_eq!(rig.send(Input::PadButtons { held: true }), []);
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay]);
        assert_eq!(rig.send(Input::PadButtons { held: false }), [Release]);
    }

    #[test]
    fn a_refused_grab_is_asked_again_and_its_touch_does_nothing() {
        let mut rig = Rig::new();
        assert_eq!(rig.trigger(), [Grab]);
        rig.engine.set_grabbed(false);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.at_ms(200).down(1, PLAY), []);
        assert_eq!(rig.up(1, PLAY), [Grab]);
        assert_eq!(rig.send(Input::Tick), [ShowOverlay]);
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay, Release]);
        rig.engine.set_grabbed(true);
        assert_eq!(rig.send(Input::Tick), [Release]);
    }

    #[test]
    fn losing_the_touchpad_ends_zone_mode() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, PLAY);
        rig.send(Input::PadButtons { held: true });
        assert_eq!(rig.send(Input::PadLost), [HideOverlay, Release]);
        rig.send(Input::TriggerUp);
        assert_eq!(rig.trigger(), [Grab]);
    }

    #[test]
    fn a_cancelled_touch_runs_nothing_and_no_longer_holds_the_touchpad() {
        let mut rig = Rig::in_zone_mode(|_| {});
        for at in [PLAY, CANVAS] {
            assert_eq!(rig.down(1, at), []);
            assert_eq!(rig.slide(1, [at[0] + 8.0, at[1]]), []);
            assert_eq!(rig.touch(1, Phase::Cancel, at), []);
            assert_eq!(rig.engine.view(), View::default());
        }
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay, Release]);
    }

    #[test]
    fn first_touch_shows_the_overlay_early_and_masks_once() {
        let mut rig = Rig::new();
        rig.trigger();
        assert_eq!(rig.at_ms(20).down(1, CANVAS), [ShowOverlay, MaskKey]);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.up(1, CANVAS), []);
        assert_eq!(rig.down(2, CANVAS), []);
        assert_eq!(rig.up(2, CANVAS), []);
        rig.send(Input::TriggerUp);
        rig.trigger();
        assert_eq!(rig.down(3, CANVAS), [ShowOverlay, MaskKey]);
    }

    #[test]
    fn key_repeat_of_the_trigger_key_changes_nothing() {
        let mut rig = Rig::new();
        rig.trigger();
        assert_eq!(rig.at_ms(100).trigger(), []);
        assert_eq!(
            rig.engine.deadline(),
            Some(rig.start + Duration::from_millis(200))
        );
        rig.at_ms(200).send(Input::Tick);
        rig.down(1, RIGHT);
        assert_eq!(rig.trigger(), []);
        assert_eq!(rig.slide(1, [95.0, 25.0]), [volume(10)]);

        rig.send(Input::OtherKeyDown);
        assert_eq!(rig.trigger(), []);
        assert_eq!(rig.up(1, RIGHT), [Release]);
        assert_eq!(rig.trigger(), []);
    }

    #[test]
    fn finger_resting_at_trigger_down_delays_the_grab_until_every_finger_lifts() {
        let mut rig = Rig::new();
        assert_eq!(rig.down(1, RIGHT), []);
        assert_eq!(rig.down(2, CANVAS), []);
        assert_eq!(rig.trigger(), []);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.at_ms(10).slide(1, [95.0, 10.0]), []);
        assert_eq!(rig.up(1, [95.0, 10.0]), []);
        assert_eq!(rig.down(3, RIGHT), []);
        assert_eq!(rig.up(3, RIGHT), []);
        assert_eq!(rig.up(2, CANVAS), [Grab]);
        assert_eq!(rig.down(4, RIGHT), [ShowOverlay, MaskKey]);
        assert_eq!(rig.slide(4, [95.0, 29.0]), [volume(2)]);
    }

    #[test]
    fn overlay_waits_for_a_late_grab() {
        let mut rig = Rig::new();
        rig.down(1, CANVAS);
        rig.trigger();
        assert_eq!(rig.at_ms(200).send(Input::Tick), []);
        assert_eq!(rig.at_ms(300).up(1, CANVAS), [Grab]);
        assert_eq!(rig.send(Input::Tick), [ShowOverlay]);
    }

    #[test]
    fn trigger_released_before_a_resting_finger_lifts_never_grabs() {
        let mut rig = Rig::new();
        rig.down(1, CANVAS);
        rig.trigger();
        assert_eq!(rig.send(Input::TriggerUp), []);
        assert_eq!(rig.up(1, CANVAS), []);
    }

    #[test]
    fn trigger_released_mid_slide_drops_the_touch_and_releases_after_the_lift() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, RIGHT);
        assert_eq!(rig.slide(1, [95.0, 28.0]), [volume(4)]);
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay]);
        assert_eq!(rig.engine.view(), View::default());
        assert_eq!(rig.slide(1, [95.0, 20.0]), []);
        assert_eq!(rig.down(2, PLAY), []);
        assert_eq!(rig.up(1, [95.0, 20.0]), []);
        assert_eq!(rig.up(2, PLAY), [Release]);
    }

    #[test]
    fn trigger_released_on_a_button_or_canvas_runs_nothing() {
        for path in [
            vec![PLAY],
            shapes::z_samples()[0]
                .iter()
                .map(|p| [p[0] + 40.0, p[1] + 15.0])
                .collect(),
        ] {
            let mut rig = Rig::in_zone_mode(|_| {});
            rig.down(1, path[0]);
            for &at in &path {
                rig.slide(1, at);
            }
            assert_eq!(rig.send(Input::TriggerUp), [HideOverlay]);
            assert_eq!(rig.up(1, path[path.len() - 1]), [Release]);
        }
    }

    #[test]
    fn trigger_pressed_again_before_the_old_touch_lifts_keeps_the_grab() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, RIGHT);
        rig.send(Input::TriggerUp);
        assert_eq!(rig.at_ms(1000).trigger(), []);
        assert_eq!(rig.slide(1, [95.0, 20.0]), []);
        assert_eq!(rig.at_ms(1200).send(Input::Tick), [ShowOverlay]);
        assert_eq!(rig.up(1, [95.0, 20.0]), []);
        assert_eq!(rig.down(2, RIGHT), [MaskKey]);
        assert_eq!(rig.slide(2, [95.0, 29.0]), [volume(2)]);
    }

    #[test]
    fn another_key_ends_zone_mode_until_the_trigger_is_pressed_again() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, RIGHT);
        assert_eq!(rig.send(Input::OtherKeyDown), [HideOverlay]);
        assert_eq!(rig.slide(1, [95.0, 20.0]), []);
        assert_eq!(rig.up(1, [95.0, 20.0]), [Release]);

        assert_eq!(rig.down(2, PLAY), []);
        assert_eq!(rig.up(2, PLAY), []);
        assert_eq!(rig.send(Input::OtherKeyDown), []);
        assert_eq!(rig.at_ms(900).send(Input::Tick), []);
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.send(Input::TriggerUp), []);

        assert_eq!(rig.trigger(), [Grab]);
        assert_eq!(
            rig.stroke(&[PLAY]),
            [ShowOverlay, MaskKey, Run(Action::PlayPause)]
        );
    }

    #[test]
    fn another_key_before_the_overlay_shows_releases_at_once() {
        let mut rig = Rig::new();
        rig.trigger();
        assert_eq!(rig.at_ms(400).send(Input::OtherKeyDown), [Release]);
    }

    #[test]
    fn trigger_pressed_while_another_key_is_held_does_nothing() {
        let mut rig = Rig::new();
        let chord = Input::TriggerDown {
            other_key_held: true,
        };
        assert_eq!(rig.send(chord), []);
        assert_eq!(rig.trigger(), [], "key repeat after the other key went up");
        assert_eq!(rig.engine.deadline(), None);
        assert_eq!(rig.stroke(&[PLAY]), []);
        assert_eq!(rig.send(Input::TriggerUp), []);
        assert_eq!(rig.trigger(), [Grab]);
    }

    #[test]
    fn other_keys_and_touches_without_the_trigger_do_nothing() {
        let mut rig = Rig::new();
        assert_eq!(rig.send(Input::OtherKeyDown), []);
        assert_eq!(rig.send(Input::TriggerUp), []);
        assert_eq!(rig.stroke(&[PLAY]), []);
        assert_eq!(rig.engine.view(), View::default());
    }

    #[test]
    fn only_the_first_finger_counts() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, RIGHT);
        assert_eq!(rig.down(2, LEFT), []);
        assert_eq!(rig.slide(2, [5.0, 20.0]), []);
        assert_eq!(rig.slide(1, [95.0, 29.0]), [volume(2)]);
        assert_eq!(rig.up(1, [95.0, 29.0]), []);
        assert_eq!(rig.slide(2, [5.0, 15.0]), []);
        assert_eq!(rig.engine.view(), View::default());
        assert_eq!(rig.down(3, PLAY), []);
        assert_eq!(rig.up(3, PLAY), []);
        assert_eq!(rig.up(2, [5.0, 15.0]), []);
        assert_eq!(rig.stroke(&[PLAY]), [Run(Action::PlayPause)]);
    }

    #[test]
    fn unknown_and_repeated_touch_events_are_ignored() {
        let mut rig = Rig::new();
        assert_eq!(rig.up(7, CANVAS), []);
        assert_eq!(rig.slide(7, CANVAS), []);
        assert_eq!(rig.trigger(), [Grab]);
        assert_eq!(rig.up(7, CANVAS), []);
        rig.down(1, RIGHT);
        assert_eq!(rig.up(7, CANVAS), []);
        assert_eq!(rig.down(1, LEFT), []);
        assert_eq!(rig.slide(1, [95.0, 29.0]), [volume(2)]);
        assert_eq!(rig.up(1, [95.0, 29.0]), []);
        assert_eq!(rig.up(1, [95.0, 29.0]), []);
        assert_eq!(rig.send(Input::TriggerUp), [HideOverlay, Release]);
    }

    #[test]
    fn sliders_follow_distance_not_position() {
        let mut rig = Rig::in_zone_mode(|_| {});
        assert_eq!(rig.stroke(&[[5.0, 30.0], [5.0, 25.0]]), [brightness(10)]);
        assert_eq!(rig.stroke(&[[5.0, 15.0], [5.0, 20.0]]), [brightness(-10)]);
        assert_eq!(rig.stroke(&[[95.0, 35.0], [90.0, 35.0]]), []);
    }

    #[test]
    fn slow_slides_accumulate() {
        let mut rig = Rig::in_zone_mode(|_| {});
        let path: Vec<Point> = (0..=320).map(|i| [95.0, 35.0 - i as f32 / 32.0]).collect();
        let out = rig.stroke(&path);
        assert_eq!(out, vec![volume(1); 20]);
    }

    #[test]
    fn a_finger_trembling_on_a_step_does_not_flicker() {
        let mut rig = Rig::in_zone_mode(|_| {});
        let path: Vec<Point> = [[95.0, 30.0]]
            .into_iter()
            .chain((0..20).map(|i| [95.0, if i % 2 == 0 { 29.5 } else { 29.6 }]))
            .collect();
        assert_eq!(rig.stroke(&path), [volume(1)]);
    }

    #[test]
    fn sensitivity_multiplies_sliders_and_seek() {
        let mut rig = Rig::in_zone_mode(|c| {
            c.edges.right.sensitivity = 2.0;
            c.edges.bottom.sensitivity = 0.5;
        });
        assert_eq!(rig.stroke(&[RIGHT, [95.0, 29.0]]), [volume(4)]);
        assert_eq!(rig.stroke(&[[20.0, 45.0], [35.0, 45.0]]), []);
        assert_eq!(
            rig.stroke(&[[20.0, 45.0], [36.0, 45.0]]),
            [Seek { seconds: 5 }]
        );
    }

    #[test]
    fn seek_steps_carry_the_remainder_in_both_directions() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, BOTTOM);
        assert_eq!(rig.slide(1, [57.0, 45.0]), []);
        assert_eq!(rig.slide(1, [58.0, 45.0]), [Seek { seconds: 5 }]);
        assert_eq!(rig.slide(1, [74.0, 45.0]), [Seek { seconds: 10 }]);
        assert_eq!(rig.slide(1, [67.0, 45.0]), []);
        assert_eq!(rig.slide(1, [50.0, 45.0]), [Seek { seconds: -15 }]);
    }

    #[test]
    fn any_edge_can_have_any_behavior() {
        let mut rig = Rig::in_zone_mode(|c| {
            c.edges.top.behavior = Behavior::Volume;
            c.edges.left.behavior = Behavior::Seek { seconds: 3 };
        });
        assert_eq!(rig.stroke(&[[20.0, 5.0], [25.0, 5.0]]), [volume(10)]);
        assert_eq!(
            rig.stroke(&[[5.0, 30.0], [5.0, 22.0]]),
            [Seek { seconds: 3 }]
        );
    }

    #[test]
    fn a_touch_stays_with_the_zone_it_started_in() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, RIGHT);
        assert_eq!(rig.slide(1, [50.0, 30.0]), []);
        assert_eq!(rig.slide(1, [30.0, 5.0]), [volume(50)]);
        assert_eq!(
            rig.engine.view(),
            View {
                zone: Some(Zone::Edge(Side::Right)),
                touch: Some([30.0, 5.0]),
                ..View::default()
            }
        );
        assert_eq!(rig.up(1, [30.0, 5.0]), []);
    }

    #[test]
    fn a_button_runs_on_lift() {
        let mut rig = Rig::in_zone_mode(|_| {});
        assert_eq!(rig.down(1, PLAY), []);
        assert_eq!(
            rig.engine.view(),
            View {
                zone: Some(Zone::Edge(Side::Top)),
                touch: Some(PLAY),
                pressed_button: Some(1),
                ..View::default()
            }
        );
        assert_eq!(rig.slide(1, [38.0, 9.0]), []);
        assert_eq!(rig.up(1, [38.0, 9.0]), [Run(Action::PlayPause)]);
        assert_eq!(rig.engine.view(), View::default());
    }

    #[test]
    fn dragging_off_a_button_cancels_unless_the_finger_comes_back() {
        let mut rig = Rig::in_zone_mode(|_| {});
        for off in [[45.0, 5.0], [30.0, 15.0]] {
            rig.down(1, PLAY);
            rig.slide(1, off);
            assert_eq!(rig.engine.view().pressed_button, None);
            assert_eq!(rig.up(1, off), []);
            assert_eq!(rig.stroke(&[PLAY, off, PLAY]), [Run(Action::PlayPause)]);
        }
    }

    #[test]
    fn canvas_runs_the_action_of_the_matching_shape() {
        let mut rig = Rig::in_zone_mode(|_| {});
        let z: Vec<Point> = shapes::z_samples()[0]
            .iter()
            .map(|p| [p[0] + 40.0, p[1] + 15.0])
            .collect();
        rig.down(1, z[0]);
        rig.slide(1, z[1]);
        assert_eq!(
            rig.engine.view(),
            View {
                zone: Some(Zone::Canvas),
                touch: Some(z[1]),
                stroke: vec![z[0], z[1]],
                pressed_button: None,
            }
        );
        rig.up(1, z[1]);
        assert_eq!(
            rig.stroke(&z),
            [ShapeMatched { name: "Z".into() }, Run(Action::LockScreen)]
        );
    }

    #[test]
    fn canvas_reports_unknown_strokes_and_ignores_taps() {
        let mut rig = Rig::in_zone_mode(|_| {});
        assert_eq!(rig.stroke(&[CANVAS, [54.0, 25.0]]), []);
        assert_eq!(rig.stroke(&[CANVAS, [60.0, 25.0]]), [ShapeUnknown]);
    }

    #[test]
    fn a_disabled_edge_becomes_canvas() {
        let mut rig = Rig::in_zone_mode(|c| c.edges.right.enabled = false);
        assert_eq!(rig.stroke(&[[95.0, 35.0], [95.0, 15.0]]), [ShapeUnknown]);
    }

    #[test]
    fn a_new_config_waits_until_idle() {
        let mut rig = Rig::in_zone_mode(|_| {});
        let mut config = Config::default();
        config.edges.right.behavior = Behavior::Brightness;
        config.edges.right.size_mm = 20.0;

        rig.down(1, RIGHT);
        rig.engine.set_config(config.clone());
        assert_eq!(rig.slide(1, [95.0, 29.0]), [volume(2)]);
        rig.send(Input::OtherKeyDown);
        assert_ne!(rig.engine.config(), &config);
        rig.send(Input::TriggerUp);
        assert_ne!(rig.engine.config(), &config);
        assert_eq!(rig.up(1, RIGHT), [Release]);
        assert_eq!(rig.engine.config(), &config);

        rig.trigger();
        rig.down(1, [85.0, 30.0]);
        assert_eq!(rig.slide(1, [85.0, 29.0]), [brightness(2)]);
    }

    #[test]
    fn a_new_config_waits_for_the_trigger_key_after_another_key() {
        let mut rig = Rig::in_zone_mode(|_| {});
        assert_eq!(rig.send(Input::OtherKeyDown), [HideOverlay, Release]);
        let config = Config {
            overlay_delay_ms: 0,
            ..Config::default()
        };
        rig.engine.set_config(config.clone());
        assert_ne!(rig.engine.config(), &config);
        rig.send(Input::TriggerUp);
        assert_eq!(rig.engine.config(), &config);
    }

    #[test]
    fn a_new_config_applies_at_once_when_idle() {
        let mut rig = Rig::new();
        let config = Config {
            overlay_delay_ms: 0,
            ..Config::default()
        };
        rig.engine.set_config(config.clone());
        assert_eq!(rig.engine.config(), &config);
        assert_eq!(rig.trigger(), [Grab]);
        assert_eq!(rig.send(Input::Tick), [ShowOverlay]);
    }

    #[test]
    fn the_position_in_up_counts() {
        let mut rig = Rig::in_zone_mode(|_| {});
        rig.down(1, PLAY);
        assert_eq!(rig.up(1, CANVAS), []);
        rig.down(1, RIGHT);
        assert_eq!(rig.up(1, [95.0, 29.0]), [volume(2)]);
    }

    #[test]
    fn a_button_is_not_run_from_the_same_place_in_another_button_row() {
        let mut rig = Rig::in_zone_mode(|c| c.edges.bottom.behavior = c.edges.top.behavior.clone());
        assert_eq!(rig.stroke(&[PLAY, [30.0, 45.0]]), []);
        assert_eq!(rig.stroke(&[[30.0, 45.0]]), [Run(Action::PlayPause)]);
    }
}
