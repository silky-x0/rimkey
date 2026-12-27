//! Shows the Overlay without a touchpad: `cargo run --example overlay -- volume 3`.
//! `compact-volume` shows the same state in the compact form, and `demo` a short tour.

use std::f32::consts::TAU;
use std::thread;
use std::time::Duration;

use iced::futures::channel::mpsc;
use rimkey::config::{Action, Behavior, Button, Color, Config};
use rimkey::engine::{Level, View};
use rimkey::geometry::{Layout, Pad, Point, Side, Zone};
use rimkey::overlay::{self, Event, Status};

const PAD: Pad = Pad {
    width_mm: 101.0,
    height_mm: 52.0,
};

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let state = args.next().ok_or("name a state, see the source")?;
    let seconds = args.next().and_then(|s| s.parse().ok()).unwrap_or(3.0);
    let (tx, rx) = mpsc::unbounded();
    thread::spawn(move || {
        let send = |event| drop(tx.unbounded_send(event));
        let hold = || thread::sleep(Duration::from_secs_f32(seconds));
        if state == "idle" {
            hold();
        }
        if state == "late-failure" {
            send(Event::Hide);
        } else if state != "idle" {
            let config = config(&state);
            let layout = Layout::new(&config.edges, PAD);
            send(Event::Show {
                config,
                layout,
                compact: state.starts_with("compact-"),
            });
        }
        let state = state.trim_start_matches("compact-");
        match state {
            "idle" => {}
            "demo" => demo(&send),
            "moving" => {
                let steps = (seconds * 125.0) as usize;
                for i in 1..steps {
                    send(touch(Zone::Canvas, &circle(i % 200 + 2), None));
                    thread::sleep(Duration::from_millis(8));
                }
            }
            _ => {
                for event in events(state) {
                    send(event);
                }
                hold();
            }
        }
        send(Event::Hide);
        if state.starts_with("late") {
            thread::sleep(Duration::from_secs(4));
        }
    });
    #[cfg(target_os = "linux")]
    return overlay::run(rx, rimkey::platform::connect_overlay()?);
    #[cfg(windows)]
    overlay::run(rx)
}

/// Rest, a volume slide, a seek and a circle, at the pace of a hand.
fn demo(send: &dyn Fn(Event)) {
    let pause = |ms| thread::sleep(Duration::from_millis(ms));
    let lift = || send(Event::View(View::default()));
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    pause(900);
    for i in 0..=70 {
        let slid = 14.0 * ease(i as f32 / 70.0);
        send(touch(Zone::Edge(Side::Right), &[[95.0, 34.0 - slid]], None));
        send(Event::Status(Status::Level {
            level: Level::Volume,
            percent: 42 + (2.0 * slid) as u32,
            muted: false,
        }));
        pause(16);
    }
    pause(250);
    lift();
    pause(450);
    let mut sent = 0;
    for i in 0..=60 {
        let slid = 26.0 * ease(i as f32 / 60.0);
        send(touch(
            Zone::Edge(Side::Bottom),
            &[[38.0 + slid, 47.0]],
            None,
        ));
        if (slid / 8.0) as i32 > sent {
            sent += 1;
            send(Event::Status(Status::Seek { seconds: 5 }));
        }
        pause(16);
    }
    pause(250);
    lift();
    pause(450);
    for i in 1..=80 {
        let points = (160.0 * ease(i as f32 / 80.0)) as usize;
        send(touch(Zone::Canvas, &circle(points.max(1)), None));
        pause(16);
    }
    lift();
    send(Event::Status(Status::Ran("Circle".into())));
    pause(1100);
}

fn circle(points: usize) -> Vec<Point> {
    (0..points)
        .map(|i| {
            let angle = i as f32 * TAU / 160.0;
            [50.0 + 12.0 * angle.sin(), 26.0 - 12.0 * angle.cos()]
        })
        .collect()
}

fn touch(zone: Zone, path: &[Point], pressed_button: Option<usize>) -> Event {
    Event::View(View {
        zone: Some(zone),
        touch: path.last().copied(),
        stroke: if zone == Zone::Canvas {
            path.to_vec()
        } else {
            Vec::new()
        },
        pressed_button,
    })
}

fn events(state: &str) -> Vec<Event> {
    let level = |level, percent, muted| {
        Event::Status(Status::Level {
            level,
            percent,
            muted,
        })
    };
    let slide = |side, at| touch(Zone::Edge(side), &[at], None);
    let status = Event::Status;
    let error = std::env::args().nth(3);
    let error = error.unwrap_or("grimblast is not installed".into());
    match state {
        "volume" => vec![
            slide(Side::Right, [95.0, 30.0]),
            level(Level::Volume, 63, false),
        ],
        "muted" => vec![level(Level::Volume, 63, true)],
        "brightness" => vec![
            slide(Side::Left, [6.0, 16.0]),
            level(Level::Brightness, 100, false),
        ],
        "seek" => vec![
            slide(Side::Bottom, [70.0, 47.0]),
            status(Status::Seek { seconds: 5 }),
            status(Status::Seek { seconds: 5 }),
        ],
        "button" => vec![touch(Zone::Edge(Side::Top), &[[25.0, 6.0]], Some(1))],
        "button-left" => vec![touch(Zone::Edge(Side::Top), &[[50.0, 20.0]], None)],
        "drawing" => vec![touch(Zone::Canvas, &circle(130), None)],
        "ran" => vec![status(Status::Ran("Play/Pause".into()))],
        "ran-long" => vec![status(Status::Ran(
            "Move this window to an empty workspace on the other monitor".into(),
        ))],
        "no-match" | "late-miss" => vec![status(Status::ShapeUnknown)],
        "failure" | "late-failure" => vec![status(Status::Failed(error))],
        "both" => vec![
            status(Status::Failed(error)),
            slide(Side::Right, [95.0, 30.0]),
            level(Level::Volume, 7, false),
        ],
        _ => Vec::new(),
    }
}

fn config(state: &str) -> Config {
    let mut config = Config::default();
    let button = |label: &str| Button {
        label: label.into(),
        action: Action::Mute,
    };
    match state {
        "disabled-edges" => {
            config.edges.left.enabled = false;
            config.edges.bottom.enabled = false;
            config.shapes.clear();
        }
        "side-buttons" => {
            config.edges.left.behavior = Behavior::Buttons(vec![
                button("Screenshot"),
                button("Empty workspace"),
                button("Mic mute"),
            ]);
            config.edges.top.behavior = Behavior::Volume;
        }
        "long-labels" => {
            let labels = [
                "Start the evening playlist",
                "OK",
                "Donaudampfschifffahrt",
                "暗い画面",
                "Push to talk in the meeting",
                "Next",
                "Previous track",
                "8",
            ];
            config.edges.top.behavior = Behavior::Buttons(labels.map(button).to_vec());
        }
        "odd-colors" => {
            let color = |r, g, b| Color { r, g, b };
            config.edges.left.color = color(0, 0, 0);
            config.edges.right.color = color(255, 255, 255);
            config.edges.top.color = color(128, 128, 128);
            config.edges.bottom.color = color(255, 255, 0);
            config.edges.left.size_mm = 4.0;
            config.edges.bottom.size_mm = 20.0;
        }
        _ => {}
    }
    config
}
