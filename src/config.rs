use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, Read, Write};
use std::ops::RangeInclusive;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::de::value::MapAccessDeserializer;
use serde::de::{
    DeserializeOwned, DeserializeSeed, Error, IntoDeserializer, MapAccess, SeqAccess, Visitor,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::geometry::{Layout, Pad, Point, Side};
use crate::shapes;
use crate::words;

pub const PAD_WIDTH_MM: RangeInclusive<f32> = 30.0..=1000.0;
pub const PAD_HEIGHT_MM: RangeInclusive<f32> = 20.0..=1000.0;
pub const OVERLAY_DELAY_MS: RangeInclusive<u32> = 0..=5000;
pub const EDGE_SIZE_MM: RangeInclusive<f32> = 1.0..=100.0;
pub const SENSITIVITY: RangeInclusive<f32> = 0.1..=10.0;
pub const SEEK_SECONDS: RangeInclusive<u16> = 1..=600;
pub const BUTTON_COUNT: RangeInclusive<usize> = 1..=10;
pub const MIN_CANVAS_MM: f32 = 10.0;
pub const MAX_SAMPLE_POINTS: usize = 1000;
const COORDINATE_MM: RangeInclusive<f32> = -1000.0..=1000.0;
/// The smallest pad on which the default edges have their full size.
const FULL_SIZE_PAD: Pad = Pad {
    width_mm: 100.0,
    height_mm: 50.0,
};
const MAX_SYMLINKS: usize = 40;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Config {
    pub trigger_key: TriggerKey,
    pub overlay_delay_ms: u32,
    pub edges: Edges,
    pub shapes: Vec<Shape>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TriggerKey {
    LeftAlt,
    RightAlt,
    LeftCtrl,
    RightCtrl,
    LeftSuper,
    RightSuper,
    Menu,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edges {
    pub left: Edge,
    pub right: Edge,
    pub top: Edge,
    pub bottom: Edge,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Edge {
    pub enabled: bool,
    pub size_mm: f32,
    pub color: Color,
    pub sensitivity: f32,
    pub behavior: Behavior,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Behavior {
    Volume,
    Brightness,
    Seek { seconds: u16 },
    Buttons(Vec<Button>),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Button {
    pub label: String,
    pub action: Action,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Screenshot,
    PlayPause,
    NextTrack,
    PreviousTrack,
    Mute,
    MicMute,
    EmptyWorkspace,
    Launcher,
    LockScreen,
    #[serde(serialize_with = "String::serialize")]
    Command {
        command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Shape {
    pub name: String,
    pub action: Action,
    pub enabled: bool,
    pub samples: [Vec<Point>; 3],
}

/// Written as `#rrggbb` in the config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

/// The config file as written: a missing value stays missing.
#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PartialConfig {
    trigger_key: Option<TriggerKey>,
    overlay_delay_ms: Option<toml::Spanned<u32>>,
    edges: PartialEdges,
    shapes: Option<Vec<PartialShape>>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
struct PartialEdges {
    left: PartialEdge,
    right: PartialEdge,
    top: PartialEdge,
    bottom: PartialEdge,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, expecting = "a table")]
struct PartialEdge {
    enabled: Option<bool>,
    size_mm: Option<toml::Spanned<f32>>,
    color: Option<Color>,
    sensitivity: Option<toml::Spanned<f32>>,
    #[serde(deserialize_with = "behavior")]
    behavior: Option<PartialBehavior>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum PartialBehavior {
    Volume,
    Brightness,
    #[serde(deserialize_with = "seek_seconds")]
    Seek {
        seconds: Option<toml::Spanned<u16>>,
    },
    Buttons(toml::Spanned<Vec<PartialButton>>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, expecting = "a table")]
struct PartialButton {
    label: String,
    #[serde(deserialize_with = "action")]
    action: PartialAction,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
enum PartialAction {
    Screenshot,
    PlayPause,
    NextTrack,
    PreviousTrack,
    Mute,
    MicMute,
    EmptyWorkspace,
    Launcher,
    LockScreen,
    #[serde(deserialize_with = "spanned_command_text")]
    Command {
        command: toml::Spanned<String>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, expecting = "a table")]
struct PartialShape {
    name: toml::Spanned<String>,
    #[serde(deserialize_with = "action")]
    action: PartialAction,
    #[serde(default = "enabled")]
    enabled: bool,
    #[serde(deserialize_with = "samples")]
    samples: [toml::Spanned<Vec<[toml::Spanned<f32>; 2]>>; 3],
}

type Span = std::ops::Range<usize>;

#[derive(Default)]
struct ConfigSpans {
    overlay_delay_ms: Option<Span>,
    edges: [EdgeSpans; 4],
    shapes: Vec<ShapeSpans>,
}

#[derive(Default)]
struct EdgeSpans {
    size_mm: Option<Span>,
    sensitivity: Option<Span>,
    seek_seconds: Option<Span>,
    buttons: Option<Span>,
    button_commands: Vec<Option<Span>>,
}

struct ShapeSpans {
    name: Span,
    command: Option<Span>,
    samples: [SampleSpans; 3],
}

struct SampleSpans {
    span: Span,
    points: Vec<[Span; 2]>,
}

#[derive(Debug)]
pub struct ConfigError {
    pub path: PathBuf,
    pub problem: String,
}

/// A variant written as its name, or as a table with the name and a value.
struct NameOrTable<T> {
    /// What the name of a variant with a value means, or what is missing.
    without_value: fn(&str) -> Option<Result<T, &'static str>>,
    second: &'static str,
}

impl<'de, T: DeserializeOwned> Visitor<'de> for NameOrTable<T> {
    type Value = T;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a name in quotes or a table")
    }

    fn visit_str<E: Error>(self, name: &str) -> Result<T, E> {
        match (self.without_value)(name) {
            Some(result) => result.map_err(E::custom),
            None => T::deserialize(name.into_deserializer()),
        }
    }

    fn visit_map<A: MapAccess<'de>>(self, mut table: A) -> Result<T, A::Error> {
        let value = T::deserialize(MapAccessDeserializer::new(&mut table))?;
        table.next_key_seed(Refuse(self.second))?;
        Ok(value)
    }
}

/// An error that points at whatever comes next.
struct Refuse(&'static str);

impl<'de> DeserializeSeed<'de> for Refuse {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<(), D::Error> {
        struct Any(&'static str);

        impl<'de> Visitor<'de> for Any {
            type Value = ();

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("nothing")
            }

            fn visit_bool<E: Error>(self, _: bool) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_i64<E: Error>(self, _: i64) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_i128<E: Error>(self, _: i128) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_u64<E: Error>(self, _: u64) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_u128<E: Error>(self, _: u128) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_f64<E: Error>(self, _: f64) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_str<E: Error>(self, _: &str) -> Result<(), E> {
                Err(E::custom(self.0))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, _: A) -> Result<(), A::Error> {
                Err(A::Error::custom(self.0))
            }

            fn visit_map<A: MapAccess<'de>>(self, _: A) -> Result<(), A::Error> {
                Err(A::Error::custom(self.0))
            }
        }

        from.deserialize_any(Any(self.0))
    }
}

fn exact_array<'de, D, S, const N: usize>(
    from: D,
    make_seed: impl FnMut() -> S,
    expected: &'static str,
    extra: &'static str,
) -> Result<[S::Value; N], D::Error>
where
    D: Deserializer<'de>,
    S: DeserializeSeed<'de>,
{
    struct Exact<F, S, const N: usize> {
        make_seed: F,
        expected: &'static str,
        extra: &'static str,
        _seed: std::marker::PhantomData<S>,
    }

    impl<'de, F, S, const N: usize> Visitor<'de> for Exact<F, S, N>
    where
        F: FnMut() -> S,
        S: DeserializeSeed<'de>,
    {
        type Value = [S::Value; N];

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str(self.expected)
        }

        fn visit_seq<A: SeqAccess<'de>>(mut self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut items = Vec::with_capacity(N);
            while items.len() < N {
                let Some(item) = seq.next_element_seed((self.make_seed)())? else {
                    return Err(A::Error::invalid_length(items.len(), &self.expected));
                };
                items.push(item);
            }
            seq.next_element_seed(Refuse(self.extra))?;
            Ok(items.try_into().unwrap_or_else(|_| unreachable!()))
        }
    }

    from.deserialize_seq(Exact {
        make_seed,
        expected,
        extra,
        _seed: std::marker::PhantomData,
    })
}

type SpannedSamples = [toml::Spanned<Vec<[toml::Spanned<f32>; 2]>>; 3];

fn samples<'de, D: Deserializer<'de>>(from: D) -> Result<SpannedSamples, D::Error> {
    struct PointSeed;
    impl<'de> DeserializeSeed<'de> for PointSeed {
        type Value = [toml::Spanned<f32>; 2];

        fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
            exact_array(
                from,
                || std::marker::PhantomData::<toml::Spanned<f32>>,
                "2 numbers [x, y]",
                "a point has only 2 coordinates [x, y], remove this one",
            )
        }
    }

    struct SampleSeed;
    impl<'de> DeserializeSeed<'de> for SampleSeed {
        type Value = toml::Spanned<Vec<[toml::Spanned<f32>; 2]>>;

        fn deserialize<D: Deserializer<'de>>(self, from: D) -> Result<Self::Value, D::Error> {
            struct Points;
            impl<'de> DeserializeSeed<'de> for Points {
                type Value = Vec<[toml::Spanned<f32>; 2]>;

                fn deserialize<D: Deserializer<'de>>(
                    self,
                    from: D,
                ) -> Result<Self::Value, D::Error> {
                    struct List;
                    impl<'de> Visitor<'de> for List {
                        type Value = Vec<[toml::Spanned<f32>; 2]>;

                        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                            f.write_str("a list of points in [ ]")
                        }

                        fn visit_seq<A: SeqAccess<'de>>(
                            self,
                            mut seq: A,
                        ) -> Result<Self::Value, A::Error> {
                            let mut points = Vec::new();
                            while let Some(point) = seq.next_element_seed(PointSeed)? {
                                points.push(point);
                            }
                            Ok(points)
                        }
                    }
                    from.deserialize_seq(List)
                }
            }
            struct SpannedPoints(Vec<[toml::Spanned<f32>; 2]>);
            impl<'de> Deserialize<'de> for SpannedPoints {
                fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
                    Points.deserialize(from).map(Self)
                }
            }
            let spanned = toml::Spanned::<SpannedPoints>::deserialize(from)?;
            Ok(toml::Spanned::new(spanned.span(), spanned.into_inner().0))
        }
    }

    exact_array(
        from,
        || SampleSeed,
        "3 samples",
        "a shape has only 3 samples, remove this one",
    )
}

fn behavior<'de, D: Deserializer<'de>>(from: D) -> Result<Option<PartialBehavior>, D::Error> {
    from.deserialize_any(NameOrTable {
        without_value: |name| match name {
            "seek" => Some(Ok(PartialBehavior::Seek { seconds: None })),
            "buttons" => Some(Err(
                r#"write { buttons = [{ label = "Mute", action = "mute" }] }"#,
            )),
            _ => None,
        },
        second: "an edge has only one behavior, remove this one",
    })
    .map(Some)
}

fn action<'de, D: Deserializer<'de>>(from: D) -> Result<PartialAction, D::Error> {
    from.deserialize_any(NameOrTable {
        without_value: |name| {
            (name == "command").then_some(Err(r#"write { command = "kitty" }, with your command"#))
        },
        second: "only one action is possible, remove this one",
    })
}

fn seek_seconds<'de, D: Deserializer<'de>>(
    from: D,
) -> Result<Option<toml::Spanned<u16>>, D::Error> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields, expecting = "a table such as { seconds = 5 }")]
    struct Seek {
        seconds: Option<toml::Spanned<u16>>,
    }
    Seek::deserialize(from).map(|seek| seek.seconds)
}

fn spanned_command_text<'de, D: Deserializer<'de>>(
    from: D,
) -> Result<toml::Spanned<String>, D::Error> {
    struct CommandText(String);
    impl<'de> Deserialize<'de> for CommandText {
        fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
            command_text(from).map(Self)
        }
    }
    let spanned = toml::Spanned::<CommandText>::deserialize(from)?;
    Ok(toml::Spanned::new(spanned.span(), spanned.into_inner().0))
}

fn command_text<'de, D: Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    struct Text;

    impl Visitor<'_> for Text {
        type Value = String;

        fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
            f.write_str(r#"text in quotes, as in { command = "kitty" }"#)
        }

        fn visit_str<E: Error>(self, text: &str) -> Result<String, E> {
            Ok(text.into())
        }
    }

    from.deserialize_str(Text)
}

fn default_seek_seconds() -> u16 {
    5
}

fn enabled() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        let shape = |name: &str, action, samples| Shape {
            name: name.into(),
            action,
            enabled: true,
            samples,
        };
        Self {
            trigger_key: TriggerKey::LeftAlt,
            overlay_delay_ms: 200,
            edges: Edges::default(),
            shapes: vec![
                shape("Circle", Action::Launcher, shapes::circle_samples()),
                shape("Tick", Action::Screenshot, shapes::tick_samples()),
                shape("Z", Action::LockScreen, shapes::z_samples()),
            ],
        }
    }
}

impl Default for Edges {
    fn default() -> Self {
        let edge = |size_mm, [r, g, b]: [u8; 3], behavior| Edge {
            enabled: true,
            size_mm,
            color: Color { r, g, b },
            sensitivity: 1.0,
            behavior,
        };
        let button = |label: &str, action| Button {
            label: label.into(),
            action,
        };
        Self {
            left: edge(12.0, [0xf5, 0xb8, 0x3d], Behavior::Brightness),
            right: edge(12.0, [0x4d, 0xa3, 0xff], Behavior::Volume),
            top: edge(
                10.0,
                [0xe5, 0x73, 0x8f],
                Behavior::Buttons(vec![
                    button("Screenshot", Action::Screenshot),
                    button("Play/Pause", Action::PlayPause),
                    button("Mute", Action::Mute),
                    button("Mic mute", Action::MicMute),
                    button(words::EMPTY_WORKSPACE, Action::EmptyWorkspace),
                ]),
            ),
            bottom: edge(
                10.0,
                [0x4f, 0xd1, 0x9c],
                Behavior::Seek {
                    seconds: default_seek_seconds(),
                },
            ),
        }
    }
}

impl PartialConfig {
    fn into_config(self, default: Config) -> (Config, ConfigSpans) {
        let (overlay_delay_ms, delay_span) = take_spanned(self.overlay_delay_ms);
        let (left, left_spans) = self.edges.left.into_edge(default.edges.left);
        let (right, right_spans) = self.edges.right.into_edge(default.edges.right);
        let (top, top_spans) = self.edges.top.into_edge(default.edges.top);
        let (bottom, bottom_spans) = self.edges.bottom.into_edge(default.edges.bottom);
        let (shapes, shape_spans) = match self.shapes {
            Some(shapes) => shapes.into_iter().map(PartialShape::into_shape).unzip(),
            None => (default.shapes, Vec::new()),
        };
        let config = Config {
            trigger_key: self.trigger_key.unwrap_or(default.trigger_key),
            overlay_delay_ms: overlay_delay_ms.unwrap_or(default.overlay_delay_ms),
            edges: Edges {
                left,
                right,
                top,
                bottom,
            },
            shapes,
        };
        let spans = ConfigSpans {
            overlay_delay_ms: delay_span,
            edges: [left_spans, right_spans, top_spans, bottom_spans],
            shapes: shape_spans,
        };
        (config, spans)
    }
}

impl PartialEdge {
    fn into_edge(self, default: Edge) -> (Edge, EdgeSpans) {
        let (size_mm, size_span) = take_spanned(self.size_mm);
        let (sensitivity, sensitivity_span) = take_spanned(self.sensitivity);
        let (behavior, seek_seconds, buttons, button_commands) = match self.behavior {
            Some(behavior) => behavior.into_behavior(),
            None => (default.behavior, None, None, Vec::new()),
        };
        let edge = Edge {
            enabled: self.enabled.unwrap_or(default.enabled),
            size_mm: size_mm.unwrap_or(default.size_mm),
            color: self.color.unwrap_or(default.color),
            sensitivity: sensitivity.unwrap_or(default.sensitivity),
            behavior,
        };
        let spans = EdgeSpans {
            size_mm: size_span,
            sensitivity: sensitivity_span,
            seek_seconds,
            buttons,
            button_commands,
        };
        (edge, spans)
    }
}

impl PartialBehavior {
    fn into_behavior(self) -> (Behavior, Option<Span>, Option<Span>, Vec<Option<Span>>) {
        match self {
            PartialBehavior::Volume => (Behavior::Volume, None, None, Vec::new()),
            PartialBehavior::Brightness => (Behavior::Brightness, None, None, Vec::new()),
            PartialBehavior::Seek { seconds } => {
                let (seconds, span) = take_spanned(seconds);
                (
                    Behavior::Seek {
                        seconds: seconds.unwrap_or_else(default_seek_seconds),
                    },
                    span,
                    None,
                    Vec::new(),
                )
            }
            PartialBehavior::Buttons(buttons) => {
                let span = buttons.span();
                let (buttons, commands) = buttons
                    .into_inner()
                    .into_iter()
                    .map(|button| {
                        let (action, command) = button.action.into_action();
                        (
                            Button {
                                label: button.label,
                                action,
                            },
                            command,
                        )
                    })
                    .unzip();
                (Behavior::Buttons(buttons), None, Some(span), commands)
            }
        }
    }
}

impl PartialAction {
    fn into_action(self) -> (Action, Option<Span>) {
        match self {
            PartialAction::Screenshot => (Action::Screenshot, None),
            PartialAction::PlayPause => (Action::PlayPause, None),
            PartialAction::NextTrack => (Action::NextTrack, None),
            PartialAction::PreviousTrack => (Action::PreviousTrack, None),
            PartialAction::Mute => (Action::Mute, None),
            PartialAction::MicMute => (Action::MicMute, None),
            PartialAction::EmptyWorkspace => (Action::EmptyWorkspace, None),
            PartialAction::Launcher => (Action::Launcher, None),
            PartialAction::LockScreen => (Action::LockScreen, None),
            PartialAction::Command { command } => {
                let span = command.span();
                (
                    Action::Command {
                        command: command.into_inner(),
                    },
                    Some(span),
                )
            }
        }
    }
}

impl PartialShape {
    fn into_shape(self) -> (Shape, ShapeSpans) {
        let name_span = self.name.span();
        let (action, command) = self.action.into_action();
        let mut samples = [const { Vec::new() }; 3];
        let mut sample_spans: [Option<SampleSpans>; 3] = [None, None, None];
        for (i, sample) in self.samples.into_iter().enumerate() {
            let span = sample.span();
            let mut points = Vec::new();
            let mut point_spans = Vec::new();
            for [x, y] in sample.into_inner() {
                point_spans.push([x.span(), y.span()]);
                points.push([x.into_inner(), y.into_inner()]);
            }
            samples[i] = points;
            sample_spans[i] = Some(SampleSpans {
                span,
                points: point_spans,
            });
        }
        let shape = Shape {
            name: self.name.into_inner(),
            action,
            enabled: self.enabled,
            samples,
        };
        let spans = ShapeSpans {
            name: name_span,
            command,
            samples: sample_spans.map(|s| s.unwrap_or_else(|| unreachable!())),
        };
        (shape, spans)
    }
}

fn take_spanned<T>(spanned: Option<toml::Spanned<T>>) -> (Option<T>, Option<Span>) {
    match spanned {
        Some(spanned) => {
            let span = spanned.span();
            (Some(spanned.into_inner()), Some(span))
        }
        None => (None, None),
    }
}

impl Edges {
    pub fn get_mut(&mut self, side: Side) -> &mut Edge {
        match side {
            Side::Left => &mut self.left,
            Side::Right => &mut self.right,
            Side::Top => &mut self.top,
            Side::Bottom => &mut self.bottom,
        }
    }

    pub fn get(&self, side: Side) -> &Edge {
        match side {
            Side::Left => &self.left,
            Side::Right => &self.right,
            Side::Top => &self.top,
            Side::Bottom => &self.bottom,
        }
    }
}

impl TryFrom<String> for Color {
    type Error = String;

    fn try_from(text: String) -> Result<Self, String> {
        text.strip_prefix('#')
            .filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .map(|rgb| {
                let [_, r, g, b] = rgb.to_be_bytes();
                Color { r, g, b }
            })
            .ok_or_else(|| format!("color {text:?} is not #rrggbb"))
    }
}

impl From<Color> for String {
    fn from(Color { r, g, b }: Color) -> Self {
        format!("#{r:02x}{g:02x}{b:02x}")
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.problem)
    }
}

impl std::error::Error for ConfigError {}

impl Config {
    pub fn default_path() -> Option<PathBuf> {
        Some(dirs::config_dir()?.join("rimkey").join("config.toml"))
    }

    /// The defaults, with thinner edges on a pad smaller than `FULL_SIZE_PAD`.
    pub fn defaults_for(pad: Pad) -> Result<Self, String> {
        let mut config = Self::default();
        let edges = &mut config.edges;
        for (edge, scale) in [
            (&mut edges.left, pad.width_mm / FULL_SIZE_PAD.width_mm),
            (&mut edges.right, pad.width_mm / FULL_SIZE_PAD.width_mm),
            (&mut edges.top, pad.height_mm / FULL_SIZE_PAD.height_mm),
            (&mut edges.bottom, pad.height_mm / FULL_SIZE_PAD.height_mm),
        ] {
            edge.size_mm = (edge.size_mm * scale.min(1.0) * 10.0).round() / 10.0;
        }
        config.validate(pad)?;
        Ok(config)
    }

    /// A missing file gives the defaults. The result is valid for `pad`.
    pub fn load(path: &Path, pad: Pad) -> Result<Self, ConfigError> {
        let read = || {
            let (partial, text): (PartialConfig, Option<String>) = match File::open(path) {
                Ok(mut file) => {
                    #[cfg(unix)]
                    only_yours(path, &file)?;
                    let mut bytes = Vec::new();
                    file.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
                    let text = String::from_utf8(bytes).map_err(|e| {
                        let valid = &e.as_bytes()[..e.utf8_error().valid_up_to()];
                        let prefix = std::str::from_utf8(valid).unwrap_or("");
                        let (line, column) = line_and_column(prefix);
                        format!("The file is not valid UTF-8 text at line {line}, column {column}.")
                    })?;
                    let partial = toml::from_str(&text).map_err(|e| plain_words(&e.to_string()))?;
                    (partial, Some(text))
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (PartialConfig::default(), None),
                Err(e) => return Err(e.to_string()),
            };
            let (config, spans) = partial.into_config(Self::defaults_for(pad)?);
            config.validate_at(pad, text.as_deref().map(|t| (t, &spans)))?;
            Ok(config)
        };
        read().map_err(|problem| ConfigError::new(path, problem))
    }

    /// Refuses to write a config that `load` would reject.
    pub fn save(&self, path: &Path, pad: Pad) -> Result<(), ConfigError> {
        let write = || {
            self.validate(pad)?;
            let text = toml::to_string(self).map_err(|e| e.to_string())?;
            write_atomically(path, &text).map_err(|e| e.to_string())
        };
        write().map_err(|problem| ConfigError::new(path, problem))
    }

    pub fn validate(&self, pad: Pad) -> Result<(), String> {
        self.validate_at(pad, None)
    }

    fn validate_at(&self, pad: Pad, source: Option<(&str, &ConfigSpans)>) -> Result<(), String> {
        let text = source.map(|(text, _)| text);
        let spans = source.map(|(_, spans)| spans);
        in_range("touchpad width in mm", pad.width_mm, PAD_WIDTH_MM)?;
        in_range("touchpad height in mm", pad.height_mm, PAD_HEIGHT_MM)?;
        locate(
            text,
            spans.and_then(|s| s.overlay_delay_ms.as_ref()),
            in_range("overlay_delay_ms", self.overlay_delay_ms, OVERLAY_DELAY_MS),
        )?;
        for (i, (name, edge)) in [
            ("edges.left", &self.edges.left),
            ("edges.right", &self.edges.right),
            ("edges.top", &self.edges.top),
            ("edges.bottom", &self.edges.bottom),
        ]
        .into_iter()
        .enumerate()
        {
            let edge_spans = spans.map(|s| &s.edges[i]);
            locate(
                text,
                edge_spans.and_then(|s| s.size_mm.as_ref()),
                in_range(&format!("{name}.size_mm"), edge.size_mm, EDGE_SIZE_MM),
            )?;
            locate(
                text,
                edge_spans.and_then(|s| s.sensitivity.as_ref()),
                in_range(
                    &format!("{name}.sensitivity"),
                    edge.sensitivity,
                    SENSITIVITY,
                ),
            )?;
            match &edge.behavior {
                Behavior::Volume | Behavior::Brightness => {}
                Behavior::Seek { seconds } => locate(
                    text,
                    edge_spans.and_then(|s| s.seek_seconds.as_ref()),
                    in_range(&format!("{name} seek seconds"), *seconds, SEEK_SECONDS),
                )?,
                Behavior::Buttons(buttons) => {
                    locate(
                        text,
                        edge_spans.and_then(|s| s.buttons.as_ref()),
                        in_range(
                            &format!("{name} number of buttons"),
                            buttons.len(),
                            BUTTON_COUNT,
                        ),
                    )?;
                    for (j, button) in buttons.iter().enumerate() {
                        locate(
                            text,
                            edge_spans
                                .and_then(|s| s.button_commands.get(j))
                                .and_then(Option::as_ref),
                            button
                                .action
                                .validate(&format!("{name} button {:?}", button.label)),
                        )?;
                    }
                }
            }
        }

        let canvas = Layout::new(&self.edges, pad).canvas();
        for (edges, size) in [
            ("left and right", canvas.width()),
            ("top and bottom", canvas.height()),
        ] {
            if size < MIN_CANVAS_MM {
                return Err(format!(
                    "the {edges} edges leave {size} mm for the Canvas, which needs at least {MIN_CANVAS_MM} mm"
                ));
            }
        }
        for (i, shape) in self.shapes.iter().enumerate() {
            shape.validate_at(text, spans.and_then(|s| s.shapes.get(i)))?;
        }
        Ok(())
    }
}

impl Shape {
    fn validate_at(&self, text: Option<&str>, spans: Option<&ShapeSpans>) -> Result<(), String> {
        if self.name.trim().is_empty() {
            return locate(
                text,
                spans.map(|s| &s.name),
                Err("a shape has an empty name".into()),
            );
        }
        let name = format!("shape {:?}", self.name);
        locate(
            text,
            spans.and_then(|s| s.command.as_ref()),
            self.action.validate(&name),
        )?;
        for (i, sample) in self.samples.iter().enumerate() {
            let sample_spans = spans.map(|s| &s.samples[i]);
            let name = format!("{name} sample {}", i + 1);
            if sample.len() > MAX_SAMPLE_POINTS {
                return locate(
                    text,
                    sample_spans.map(|s| &s.span),
                    Err(format!(
                        "{name} has {} points, at most {MAX_SAMPLE_POINTS} are allowed",
                        sample.len()
                    )),
                );
            }
            for (p, point) in sample.iter().enumerate() {
                for (c, &coordinate) in point.iter().enumerate() {
                    locate(
                        text,
                        sample_spans
                            .and_then(|s| s.points.get(p))
                            .map(|pair| &pair[c]),
                        in_range(&format!("{name} coordinate"), coordinate, COORDINATE_MM),
                    )?;
                }
            }
            if shapes::length(sample) < shapes::MIN_LENGTH_MM {
                return locate(
                    text,
                    sample_spans.map(|s| &s.span),
                    Err(format!(
                        "{name} is shorter than {} mm",
                        shapes::MIN_LENGTH_MM
                    )),
                );
            }
        }
        Ok(())
    }
}

fn locate(
    text: Option<&str>,
    span: Option<&Span>,
    result: Result<(), String>,
) -> Result<(), String> {
    match (text, span, result) {
        (Some(text), Some(span), Err(problem)) => Err(format_span(text, span.clone(), &problem)),
        (_, _, result) => result,
    }
}

fn plain_words(problem: &str) -> String {
    let mut plain = problem.trim_end().to_owned();
    for (from, to) in [
        ("expected unit", "expected only the name in quotes"),
        ("expected enum", "expected a name in quotes or in { }"),
        (
            "wanted string or table",
            "expected a name in quotes or a table",
        ),
        ("expected f32", "expected a number"),
        ("expected f64", "expected a number"),
        ("expected u8", "expected a whole number of 0 or more"),
        ("expected u16", "expected a whole number of 0 or more"),
        ("expected u32", "expected a whole number of 0 or more"),
        ("expected u64", "expected a whole number of 0 or more"),
        ("expected usize", "expected a whole number of 0 or more"),
        ("expected a boolean", "expected true or false"),
        ("expected a string", "expected text in quotes"),
        ("expected a sequence", "expected a list in [ ]"),
        ("invalid type: sequence", "invalid type: a list in [ ]"),
        ("invalid type: map", "invalid type: a table"),
    ] {
        plain = plain.replace(from, to);
    }
    plain
}

fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{FEFF}').unwrap_or(text)
}

fn line_and_column(prefix: &str) -> (usize, usize) {
    let prefix = without_bom(prefix);
    let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
    let tail = prefix.rsplit_once('\n').map_or(prefix, |(_, after)| after);
    let column = tail.chars().count() + 1;
    (line, column)
}

fn format_span(text: &str, span: Span, message: &str) -> String {
    let stripped = without_bom(text);
    let bom = text.len() - stripped.len();
    let text = stripped;
    let span = span.start.saturating_sub(bom)..span.end.saturating_sub(bom);
    let start = span.start.min(text.len());
    let line_start = text[..start].rfind('\n').map_or(0, |i| i + 1);
    let (line_num, col_num) = line_and_column(&text[..start]);
    let line_end = text[line_start..]
        .find('\n')
        .map_or(text.len(), |i| line_start + i);
    let content = text[line_start..line_end]
        .strip_suffix('\r')
        .unwrap_or(&text[line_start..line_end]);
    let end = span.end.min(line_end);
    let caret_len = text[start..end].chars().count().max(1);
    let gutter = line_num.to_string().len();
    format!(
        "TOML parse error at line {line_num}, column {col_num}\n\
         {:>gutter$} |\n\
         {line_num} | {content}\n\
         {:>gutter$} | {}{}\n\
         {message}",
        "",
        "",
        " ".repeat(col_num - 1),
        "^".repeat(caret_len),
    )
}

impl Action {
    fn validate(&self, owner: &str) -> Result<(), String> {
        match self {
            Action::Command { command } if command.trim().is_empty() => {
                Err(format!("{owner} has an empty command"))
            }
            _ => Ok(()),
        }
    }
}

impl ConfigError {
    fn new(path: &Path, problem: String) -> Self {
        Self {
            path: path.into(),
            problem,
        }
    }
}

fn in_range<T: PartialOrd + fmt::Display>(
    name: &str,
    value: T,
    range: RangeInclusive<T>,
) -> Result<(), String> {
    if range.contains(&value) {
        return Ok(());
    }
    let (min, max) = range.into_inner();
    Err(format!("{name} is {value}, must be from {min} to {max}"))
}

/// Like ssh with its config: whoever may change the file may put commands in it.
#[cfg(unix)]
fn only_yours(path: &Path, file: &File) -> Result<(), String> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: the call has no requirements.
    let me = unsafe { libc::geteuid() };
    let target = follow_symlinks(path).map_err(|e| e.to_string())?;
    let link = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let opened = file.metadata().map_err(|e| e.to_string())?;
    for (named, metadata) in [(path, &link), (&target, &opened)] {
        if metadata.uid() != me {
            return Err(format!(
                "{} belongs to another user, who could put commands in it. Make it yours with: \
                 sudo chown $USER {}",
                named.display(),
                named.display()
            ));
        }
    }
    if opened.mode() & 0o022 != 0 {
        return Err(format!(
            "Other users may change {}, and so put commands in it. Fix it with: chmod go-w {}",
            target.display(),
            target.display()
        ));
    }
    Ok(())
}

/// Unlike `fs::canonicalize`, this also works when the final target does not exist yet.
fn follow_symlinks(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..MAX_SYMLINKS {
        match fs::read_link(&path) {
            Ok(target) => {
                path.pop();
                path.push(target);
            }
            Err(_) => return Ok(path),
        }
    }
    Err(io::Error::other("too many levels of symbolic links"))
}

fn write_atomically(path: &Path, text: &str) -> io::Result<()> {
    // Renaming over a symlink would replace the link instead of its target.
    let path = follow_symlinks(path)?;
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut options = File::options();
    options.write(true).create_new(true);
    // The commands in a new one are nobody else's business.
    #[cfg(unix)]
    options.mode(0o600);
    let (temp, mut file) = create_beside(&path, &options)?;
    let result = (|| {
        #[cfg(unix)]
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temp, &path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// A new file with a name that others cannot guess. `create_new` follows no symlink that was put
/// there and opens no file that is there already.
fn create_beside(path: &Path, options: &OpenOptions) -> io::Result<(PathBuf, File)> {
    let random = RandomState::new();
    let mut attempt = 0_u32;
    loop {
        let suffix = random.hash_one(attempt);
        let temp = path.with_extension(format!("tmp-{}-{suffix:016x}", std::process::id()));
        match options.open(&temp) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && attempt < 100 => {
                attempt += 1;
            }
            opened => return opened.map(|file| (temp, file)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };

    /// A directory of its own for each test, removed afterwards.
    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("rimkey-test-{}-{name}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn file(&self) -> PathBuf {
            self.0.join("config.toml")
        }

        fn load(&self, text: &str) -> Result<Config, ConfigError> {
            fs::write(self.file(), text).unwrap();
            Config::load(&self.file(), PAD)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn problem_with(change: impl FnOnce(&mut Config)) -> String {
        let mut config = Config::default();
        change(&mut config);
        config.validate(PAD).unwrap_err()
    }

    #[test]
    fn defaults_are_the_documented_ones_and_valid() {
        let config = Config::default();
        config.validate(PAD).unwrap();
        assert_eq!(config.trigger_key, TriggerKey::LeftAlt);
        assert_eq!(config.overlay_delay_ms, 200);
        assert_eq!(config.edges.left.behavior, Behavior::Brightness);
        assert_eq!(config.edges.right.behavior, Behavior::Volume);
        assert_eq!(config.edges.bottom.behavior, Behavior::Seek { seconds: 5 });
        let Behavior::Buttons(buttons) = &config.edges.top.behavior else {
            panic!("top edge is not a Button Row");
        };
        let actions: Vec<_> = buttons.iter().map(|b| b.action.clone()).collect();
        assert_eq!(
            actions,
            [
                Action::Screenshot,
                Action::PlayPause,
                Action::Mute,
                Action::MicMute,
                Action::EmptyWorkspace
            ]
        );
        let shapes: Vec<_> = config.shapes.iter().map(|s| s.action.clone()).collect();
        assert_eq!(
            shapes,
            [Action::Launcher, Action::Screenshot, Action::LockScreen]
        );
    }

    #[test]
    fn missing_file_gives_defaults_and_is_not_created() {
        let dir = TempDir::new("missing");
        assert_eq!(Config::load(&dir.file(), PAD).unwrap(), Config::default());
        assert!(!dir.file().exists());
    }

    #[test]
    fn unreadable_file_is_an_error_not_defaults() {
        let dir = TempDir::new("unreadable");
        fs::create_dir(dir.file()).unwrap();
        let error = Config::load(&dir.file(), PAD).unwrap_err();
        assert!(error.to_string().contains("config.toml"));
    }

    #[test]
    fn save_then_load_round_trips_every_kind_of_value() {
        let dir = TempDir::new("round-trip");
        let path = dir.0.join("new/folder/config.toml");
        let mut config = Config {
            trigger_key: TriggerKey::RightSuper,
            overlay_delay_ms: 0,
            ..Config::default()
        };
        config.edges.left.enabled = false;
        config.edges.left.size_mm = 7.3;
        config.edges.left.color = Color {
            r: 1,
            g: 0xab,
            b: 0xff,
        };
        config.edges.right.behavior = Behavior::Seek { seconds: 30 };
        config.edges.bottom.sensitivity = 0.7;
        config.edges.bottom.behavior = Behavior::Buttons(vec![Button {
            label: "Say \"hi\" ✓".into(),
            action: Action::Command {
                command: "notify-send 'a\\b' \"c\"\n".into(),
            },
        }]);
        config.shapes[1].enabled = false;
        config.shapes[2].samples[0][0] = [1.1, 2.2];

        config.save(&path, PAD).unwrap();
        assert_eq!(Config::load(&path, PAD).unwrap(), config);

        Config::default().save(&path, PAD).unwrap();
        assert_eq!(Config::load(&path, PAD).unwrap(), Config::default());
        let files = fs::read_dir(path.parent().unwrap()).unwrap().count();
        assert_eq!(files, 1, "temporary file left behind");
    }

    #[test]
    fn config_file_uses_the_documented_format() {
        let dir = TempDir::new("format");
        let config = dir
            .load(
                r##"
                trigger_key = "menu"
                overlay_delay_ms = 200

                [edges.left]
                size_mm = 9
                color = "#A0b1c2"
                behavior = { buttons = [
                    { label = "Next", action = "next_track" },
                    { label = "Term", action = { command = "kitty" } },
                ] }

                [edges.top]
                behavior = "volume"

                [edges.right]
                behavior = "seek"

                [edges.bottom]
                behavior = { seek = {} }

                [[shapes]]
                name = "Flat"
                action = "mute"
                samples = [[[0, 0], [10, 0]], [[0, 0], [11.5, 0]], [[0, 0], [12, 0]]]
                "##,
            )
            .unwrap();
        assert_eq!(config.trigger_key, TriggerKey::Menu);
        assert_eq!(config.edges.left.size_mm, 9.0);
        assert_eq!(
            config.edges.left.color,
            Color {
                r: 0xa0,
                g: 0xb1,
                b: 0xc2
            }
        );
        let Behavior::Buttons(buttons) = &config.edges.left.behavior else {
            panic!("left edge is not a Button Row");
        };
        assert_eq!(
            buttons[1].action,
            Action::Command {
                command: "kitty".into()
            }
        );
        assert_eq!(config.edges.top.behavior, Behavior::Volume);
        for edge in [config.edges.right, config.edges.bottom] {
            assert_eq!(edge.behavior, Behavior::Seek { seconds: 5 });
        }
        assert_eq!(config.shapes.len(), 1);
        assert!(config.shapes[0].enabled);
        assert_eq!(config.shapes[0].samples[1], [[0.0, 0.0], [11.5, 0.0]]);
    }

    #[test]
    fn missing_edge_fields_take_the_defaults_of_that_edge() {
        let dir = TempDir::new("partial");
        let config = dir
            .load("[edges.right]\nsize_mm = 8.0\n[edges.bottom]\nenabled = false\n")
            .unwrap();
        let mut expected = Config::default();
        expected.edges.right.size_mm = 8.0;
        expected.edges.bottom.enabled = false;
        assert_eq!(config, expected);
        assert_eq!(dir.load("").unwrap(), Config::default());
        assert_eq!(dir.load("shapes = []").unwrap().shapes, []);
    }

    #[test]
    fn invalid_files_name_the_file_and_problem_and_stay_untouched() {
        let dir = TempDir::new("invalid");
        for (text, expected) in [
            ("trigger_key = ", "line 1"),
            ("trigger_key = \"caps_lock\"", "caps_lock"),
            ("overlay_delay = 3", "overlay_delay"),
            ("overlay_delay_ms = -1", "-1"),
            ("[edges.left]\nsize_mm = nan", "edges.left.size_mm"),
            ("[edges.left]\nsensitivty = 2.0", "sensitivty"),
            ("[edges.middle]\nenabled = true", "middle"),
            ("edges = 5", "expected a table"),
            ("edges = { left = 5 }", "expected a table"),
            ("[edges.top]\ncolor = \"red\"", "#rrggbb"),
            ("[edges.top]\ncolor = \"#12345\"", "#rrggbb"),
            ("[edges.top]\ncolor = \"#+1+2+3\"", "#rrggbb"),
            ("[edges.top]\ncolor = \"#aé123\"", "#rrggbb"),
            ("[edges.top]\nbehavior = \"scroll\"", "scroll"),
            ("[edges.top]\nbehavior = { seek = { secs = 1 } }", "secs"),
            ("[edges.top]\n\nbehavior = \"scroll\"", "line 3"),
            ("[edges.top.behavior.seek]\nseconds = -1", "line 2"),
            (
                "[edges.top]\nbehavior = { buttons = [{ label = \"a\", action = \"mute\", icon = 1 }] }",
                "unknown field `icon`",
            ),
            (
                "[[shapes]]\nname = \"a\"\naction = \"mute\"\ncolour = 1\nsamples = [[[0,0],[9,0]], [[0,0],[9,0]], [[0,0],[9,0]]]",
                "unknown field `colour`",
            ),
            (
                "[[shapes]]\nname = \"a\"\naction = \"mute\"\nsamples = [[[0,0],[9,0]]]",
                "3",
            ),
            (
                "[[shapes]]\nname = \"a\"\naction = \"mute\"\nsamples = [\n[[0,0],[9,0]],\n[[0,0],[9,0]],\n[[0,0],[9,0]],\n[[0,0],[9,0]]\n]",
                "line 8",
            ),
            (
                "[[shapes]]\nname = \"a\"\naction = \"mute\"\nsamples = [\n[[0,0,9],[9,0]],\n[[0,0],[9,0]],\n[[0,0],[9,0]]\n]",
                "line 5",
            ),
            ("[edges.left]\nsize_mm = nan", "line 2"),
            (
                "[edges.top]\nbehavior = { buttons = [{ label = \"a\", action = { command = \"  \" } }] }",
                "line 2",
            ),
            (
                "[edges.top.behavior.seek]\nseconds = -1",
                "expected a whole number of 0 or more",
            ),
            (
                "[edges.top.behavior]\nbuttons = 5",
                "expected a list in [ ]",
            ),
            ("trigger_key = 5", "expected a name in quotes or a table"),
            ("[edges.left]\nsize_mm = \"x\"", "expected a number"),
        ] {
            let error = dir.load(text).unwrap_err().to_string();
            assert!(error.contains("config.toml"), "{text}: {error}");
            assert!(error.contains(expected), "{text}: {error}");
            assert_eq!(fs::read_to_string(dir.file()).unwrap(), text);
        }
    }

    #[test]
    fn save_refuses_an_invalid_config_and_keeps_the_old_file() {
        let dir = TempDir::new("refuse");
        dir.load("overlay_delay_ms = 7").unwrap();
        let mut config = Config::default();
        config.edges.left.size_mm = f32::NAN;
        config.save(&dir.file(), PAD).unwrap_err();
        assert_eq!(
            fs::read_to_string(dir.file()).unwrap(),
            "overlay_delay_ms = 7"
        );
    }

    #[cfg(unix)]
    #[test]
    fn save_writes_through_a_symlink() {
        let dir = TempDir::new("symlink");
        let real = dir.0.join("dotfiles.toml");
        fs::write(&real, "").unwrap();
        std::os::unix::fs::symlink(&real, dir.file()).unwrap();
        let config = Config {
            overlay_delay_ms: 42,
            ..Config::default()
        };
        config.save(&dir.file(), PAD).unwrap();
        assert!(dir.file().is_symlink());
        assert_eq!(Config::load(&real, PAD).unwrap(), config);
    }

    #[test]
    fn out_of_range_numbers_are_rejected() {
        for size in [f32::NAN, f32::INFINITY, 0.0, -4.0] {
            let problem = problem_with(|c| c.edges.top.size_mm = size);
            assert!(problem.contains("edges.top.size_mm"), "{problem}");
            let disabled = problem_with(|c| {
                c.edges.top.enabled = false;
                c.edges.top.size_mm = size;
            });
            assert!(disabled.contains("edges.top.size_mm"), "{disabled}");
        }
        for sensitivity in [f32::NAN, f32::INFINITY, 0.0, -1.0] {
            let problem = problem_with(|c| c.edges.left.sensitivity = sensitivity);
            assert!(problem.contains("edges.left.sensitivity"), "{problem}");
        }
        let problem = problem_with(|c| c.edges.bottom.behavior = Behavior::Seek { seconds: 0 });
        assert!(problem.contains("edges.bottom"), "{problem}");
        let problem = problem_with(|c| c.edges.bottom.behavior = Behavior::Seek { seconds: 601 });
        assert!(problem.contains("edges.bottom"), "{problem}");
        let mut longest = Config::default();
        longest.edges.bottom.behavior = Behavior::Seek { seconds: 600 };
        longest.validate(PAD).unwrap();
        let problem = problem_with(|c| c.overlay_delay_ms = u32::MAX);
        assert!(problem.contains("overlay_delay_ms"), "{problem}");
    }

    #[test]
    fn enabled_edges_must_leave_a_canvas() {
        let sides = |c: &mut Config| {
            c.edges.left.size_mm = 60.0;
            c.edges.right.size_mm = 60.0;
        };
        assert!(problem_with(sides).contains("Canvas"));
        assert!(problem_with(|c| c.edges.top.size_mm = 41.0).contains("Canvas"));

        let mut config = Config::default();
        sides(&mut config);
        config.edges.right.enabled = false;
        config.validate(PAD).unwrap();
    }

    #[test]
    fn button_rows_need_buttons_and_commands_need_text() {
        let problem = problem_with(|c| c.edges.top.behavior = Behavior::Buttons(vec![]));
        assert!(problem.contains("edges.top"), "{problem}");
        let blank = Action::Command {
            command: "  ".into(),
        };
        let button = Button {
            label: "x".into(),
            action: blank.clone(),
        };
        let problem = problem_with(|c| c.edges.top.behavior = Behavior::Buttons(vec![button]));
        assert!(problem.contains("command"), "{problem}");
        assert!(problem.contains("edges.top button \"x\""), "{problem}");
        let row = |count| {
            let button = Button {
                label: "x".into(),
                action: Action::Mute,
            };
            Behavior::Buttons(vec![button; count])
        };
        let problem = problem_with(|c| c.edges.top.behavior = row(11));
        assert!(problem.contains("edges.top"), "{problem}");
        let mut fullest = Config::default();
        fullest.edges.top.behavior = row(10);
        fullest.validate(PAD).unwrap();
        let problem = problem_with(|c| c.shapes[0].action = blank);
        assert!(problem.contains("command"), "{problem}");
    }

    #[test]
    fn unusable_samples_are_rejected() {
        let zigzag = |n: usize| (0..n).map(|i| [(i % 2) as f32, 0.0]).collect::<Vec<_>>();
        let mut config = Config::default();
        config.shapes[0].samples[1] = zigzag(1000);
        config.validate(PAD).unwrap();
        for samples in [
            zigzag(1001),
            vec![],
            vec![[5.0, 5.0]; 40],
            vec![[0.0, 0.0], [f32::NAN, 9.0]],
            vec![[0.0, 0.0], [f32::INFINITY, 9.0]],
            vec![[0.0, 0.0], [f32::MAX, 9.0]],
        ] {
            let problem = problem_with(|c| c.shapes[0].samples[1] = samples);
            assert!(problem.contains("Circle"), "{problem}");
        }
        assert!(problem_with(|c| c.shapes[0].name = " ".into()).contains("name"));
    }

    fn pad(width_mm: f32, height_mm: f32) -> Pad {
        Pad {
            width_mm,
            height_mm,
        }
    }

    #[test]
    fn missing_values_are_valid_on_every_supported_pad() {
        let dir = TempDir::new("small-pad");
        for width in (30..=200).step_by(5) {
            for height in (20..=120).step_by(3) {
                let pad = pad(width as f32, height as f32);
                let defaults = Config::defaults_for(pad).unwrap();
                defaults.validate(pad).unwrap();
                let missing = Config::load(&dir.file(), pad).unwrap();
                assert_eq!(missing, defaults, "{pad:?}");
            }
        }

        fs::write(dir.file(), "[edges.left]\ncolor = \"#010203\"").unwrap();
        let small = pad(80.0, 29.0);
        let mut expected = Config::defaults_for(small).unwrap();
        expected.edges.left.color = Color { r: 1, g: 2, b: 3 };
        assert_eq!(Config::load(&dir.file(), small).unwrap(), expected);
    }

    #[test]
    fn default_edges_shrink_with_the_pad_but_never_grow() {
        let sizes = |width, height| {
            let edges = Config::defaults_for(pad(width, height)).unwrap().edges;
            [edges.left, edges.right, edges.top, edges.bottom].map(|edge| edge.size_mm)
        };
        assert_eq!(sizes(101.0, 52.0), [12.0, 12.0, 10.0, 10.0]);
        assert_eq!(sizes(160.0, 100.0), [12.0, 12.0, 10.0, 10.0]);
        assert_eq!(sizes(50.0, 100.0), [6.0, 6.0, 10.0, 10.0]);
        assert_eq!(sizes(200.0, 25.0), [12.0, 12.0, 5.0, 5.0]);
    }

    #[test]
    fn unsupported_pads_are_rejected() {
        let dir = TempDir::new("bad-pad");
        for bad in [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            0.0,
            -100.0,
            19.0,
        ] {
            for (pad, name) in [(pad(bad, 52.0), "width"), (pad(101.0, bad), "height")] {
                for problem in [
                    Config::default().validate(pad).unwrap_err(),
                    Config::defaults_for(pad).unwrap_err(),
                    Config::load(&dir.file(), pad).unwrap_err().problem,
                ] {
                    assert!(problem.contains(&format!("touchpad {name}")), "{problem}");
                }
            }
        }
    }

    #[test]
    fn a_byte_order_mark_shifts_no_column_in_an_error() {
        let plain = format_span("abc = 1", 6..7, "bad");
        assert_eq!(format_span("\u{FEFF}abc = 1", 9..10, "bad"), plain);
        assert_eq!(line_and_column("\u{FEFF}ab"), line_and_column("ab"));
    }

    #[cfg(unix)]
    #[test]
    fn save_makes_a_private_file_whatever_it_was_before() {
        let dir = TempDir::new("permissions");
        let save = || {
            Config::default().save(&dir.file(), PAD).unwrap();
            fs::metadata(dir.file()).unwrap().permissions().mode() & 0o777
        };
        assert_eq!(save(), 0o600);
        for mode in [0o000, 0o644, 0o666, 0o640] {
            fs::set_permissions(dir.file(), fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(save(), 0o600, "was {mode:o}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_creates_the_target_of_a_dangling_symlink() {
        use std::os::unix::fs::symlink;
        let dir = TempDir::new("dangling");
        symlink("second.toml", dir.file()).unwrap();
        symlink("dotfiles/real.toml", dir.0.join("second.toml")).unwrap();
        Config::default().save(&dir.file(), PAD).unwrap();
        assert!(dir.file().is_symlink());
        assert!(dir.0.join("second.toml").is_symlink());
        assert!(dir.0.join("dotfiles/real.toml").is_file());
        assert_eq!(Config::load(&dir.file(), PAD).unwrap(), Config::default());
    }

    #[cfg(unix)]
    #[test]
    fn save_follows_no_symlink_put_in_place_of_its_temporary_file() {
        let dir = TempDir::new("planted");
        let victim = dir.0.join("victim");
        fs::write(&victim, "mine").unwrap();
        let planted = dir
            .file()
            .with_extension(format!("tmp-{}", std::process::id()));
        std::os::unix::fs::symlink(&victim, &planted).unwrap();
        Config::default().save(&dir.file(), PAD).unwrap();
        assert_eq!(fs::read_to_string(&victim).unwrap(), "mine");
        assert!(!dir.file().is_symlink());
        assert_eq!(Config::load(&dir.file(), PAD).unwrap(), Config::default());
        assert!(planted.is_symlink());
        let left: Vec<_> = fs::read_dir(&dir.0)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 3, "{left:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_others_may_change_is_refused() {
        let dir = TempDir::new("others");
        fs::write(dir.file(), "overlay_delay_ms = 7").unwrap();
        for mode in [0o620, 0o602, 0o666] {
            fs::set_permissions(dir.file(), fs::Permissions::from_mode(mode)).unwrap();
            let problem = Config::load(&dir.file(), PAD).unwrap_err().problem;
            let fix = format!("chmod go-w {}", dir.file().display());
            assert!(problem.contains(&fix), "{mode:o}: {problem}");
        }
        for mode in [0o600, 0o644, 0o400] {
            fs::set_permissions(dir.file(), fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(Config::load(&dir.file(), PAD).unwrap().overlay_delay_ms, 7);
        }

        let real = dir.0.join("real.toml");
        fs::rename(dir.file(), &real).unwrap();
        std::os::unix::fs::symlink(&real, dir.file()).unwrap();
        fs::set_permissions(&real, fs::Permissions::from_mode(0o664)).unwrap();
        let problem = Config::load(&dir.file(), PAD).unwrap_err().problem;
        assert!(
            problem.contains(&format!("chmod go-w {}", real.display())),
            "{problem}"
        );

        // SAFETY: the call has no requirements.
        if unsafe { libc::geteuid() } != 0 {
            fs::remove_file(dir.file()).unwrap();
            std::os::unix::fs::symlink("/etc/passwd", dir.file()).unwrap();
            let problem = Config::load(&dir.file(), PAD).unwrap_err().problem;
            assert!(
                problem.contains("/etc/passwd belongs to another user"),
                "{problem}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn save_through_a_symlink_loop_is_an_error() {
        let dir = TempDir::new("loop");
        std::os::unix::fs::symlink("config.toml", dir.file()).unwrap();
        let error = Config::default().save(&dir.file(), PAD).unwrap_err();
        assert!(error.problem.contains("symbolic links"), "{error}");
        assert!(dir.file().is_symlink());
    }
}

#[cfg(test)]
mod hunt_config {
    use super::*;
    const PAD: Pad = Pad {
        width_mm: 101.0,
        height_mm: 52.0,
    };
    const S: &str = "[[0, 0], [20, 0]]";

    fn load(name: &str, bytes: &[u8]) -> Result<Config, ConfigError> {
        let p =
            std::env::temp_dir().join(format!("rimkey-hunt-{}-{name}.toml", std::process::id()));
        fs::write(&p, bytes).unwrap();
        let loaded = Config::load(&p, PAD);
        fs::remove_file(&p).unwrap();
        loaded
    }

    #[test]
    fn a_fourth_sample_is_refused() {
        let text = format!(
            "[[shapes]]\nname = \"a\"\naction = \"mute\"\nsamples = [{S}, {S}, {S}, [[0, 0], [0, 30]]]\n"
        );
        assert!(
            load("four", text.as_bytes()).is_err(),
            "4th sample silently dropped"
        );
    }

    #[test]
    fn a_third_coordinate_is_refused() {
        let text = format!(
            "[[shapes]]\nname = \"a\"\naction = \"mute\"\nsamples = [[[0, 0, 9], [20, 0, 9]], {S}, {S}]\n"
        );
        assert!(
            load("coord", text.as_bytes()).is_err(),
            "3rd coordinate silently dropped"
        );
    }

    #[test]
    fn second_behavior_is_the_one_marked() {
        let text = b"[edges.left.behavior]\nseek = { seconds = 9 }\nbuttons = [{ label = \"a\", action = \"mute\" }]\n";
        let error = load("two", text).unwrap_err();
        assert!(
            error.problem.contains("remove this one"),
            "{}",
            error.problem
        );
        assert!(error.problem.contains("at line 3,"), "{}", error.problem);
    }

    #[test]
    fn out_of_range_error_gives_the_line() {
        let error = load("range", b"\n\n[edges.left]\nsize_mm = 500\n").unwrap_err();
        assert!(error.problem.contains("line 4"), "{}", error.problem);
    }

    #[test]
    fn not_utf8_error_gives_the_line() {
        let error = load("latin1", b"overlay_delay_ms = 3\n# caf\xe9\n").unwrap_err();
        assert!(error.problem.contains("line 2"), "{}", error.problem);
    }

    #[test]
    fn a_wrong_value_is_told_in_plain_words() {
        let error = load("plain", b"overlay_delay_ms = -1\n").unwrap_err();
        assert!(!error.problem.contains("u32"), "{}", error.problem);
    }
}
