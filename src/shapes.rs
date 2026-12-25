use crate::config::Shape;
use crate::geometry::Point;

/// Anything shorter is a tap, not a Shape.
pub const MIN_LENGTH_MM: f32 = 5.0;

pub fn circle_samples() -> [Vec<Point>; 3] {
    let hundredth = |mm: f32| (mm * 100.0).round() / 100.0;
    [[1.0, 1.0], [1.25, 1.0], [1.0, 1.25]].map(|[rx, ry]: [f32; 2]| {
        (0..=72)
            .map(|i| {
                let angle = i as f32 * std::f32::consts::TAU / 72.0;
                [
                    hundredth(12.5 + 10.0 * rx * angle.sin()),
                    hundredth(12.5 - 10.0 * ry * angle.cos()),
                ]
            })
            .collect()
    })
}

pub fn tick_samples() -> [Vec<Point>; 3] {
    [
        vec![[0.0, 13.0], [7.0, 20.0], [21.0, 0.0]],
        vec![[0.0, 10.0], [8.0, 20.0], [22.0, 3.0]],
        vec![[0.0, 15.0], [6.0, 20.0], [24.0, 0.0]],
    ]
}

pub fn z_samples() -> [Vec<Point>; 3] {
    [
        vec![[0.0, 0.0], [20.0, 0.0], [0.0, 20.0], [20.0, 20.0]],
        vec![[0.0, 0.0], [18.0, 0.0], [0.0, 24.0], [18.0, 24.0]],
        vec![[0.0, 0.0], [24.0, 0.0], [0.0, 18.0], [24.0, 18.0]],
    ]
}

/// Distance the finger drew, without the jitter of a finger at rest.
pub fn length(stroke: &[Point]) -> f32 {
    path_length(&without_jitter(stroke))
}

/// The Shape closest to `stroke`, or `None` if nothing is close enough or the closest is disabled.
pub fn recognise<'a>(stroke: &[Point], shapes: &'a [Shape]) -> Option<&'a Shape> {
    closest(stroke, shapes).filter(|shape| shape.enabled)
}

/// Whether any two Samples hardly look like one Shape.
pub fn differ(samples: &[Vec<Point>]) -> bool {
    let outlines: Vec<_> = samples.iter().filter_map(|s| Outline::new(s)).collect();
    outlines
        .iter()
        .enumerate()
        .any(|(i, a)| outlines[..i].iter().any(|b| a.mismatch(b) > UNLIKE))
}

/// Like `recognise`, but also finds a disabled Shape.
pub fn closest<'a>(stroke: &[Point], shapes: &'a [Shape]) -> Option<&'a Shape> {
    let stroke = Outline::new(stroke)?;
    let own = stroke.allowance();
    shapes
        .iter()
        .filter_map(|shape| {
            shape
                .samples
                .iter()
                .filter_map(|sample| {
                    let sample = Outline::new(sample)?;
                    let mismatch = stroke.mismatch(&sample);
                    // A stroke without corners has none that could have come early or late.
                    (mismatch < sample.allowance().min(own)).then_some(mismatch)
                })
                .min_by(f32::total_cmp)
                .map(|mismatch| (mismatch, shape))
        })
        .min_by(|(a, _), (b, _)| a.total_cmp(b))
        .map(|(_, shape)| shape)
}

const JITTER_MM: f32 = 0.5;
const POINTS: usize = 64;
const FREE_TILT_DEGREES: f32 = 10.0;
/// A stroke counts as closed if its ends are nearer than this fraction of its length.
const CLOSED_GAP: f32 = 0.2;
const SMOOTH_ALLOWANCE: f32 = 0.03;
const MAX_ALLOWANCE: f32 = 0.11;
/// Two honest drawings of one Shape differ more than this about once in a hundred.
const UNLIKE: f32 = 0.2;
const CORNER_SLIP: usize = 3;
/// At most this fraction of a closed stroke's length may be cut from each end.
const MAX_TAIL: f32 = 0.1;

/// The unit direction of travel at equal distances along a stroke. Position and size are gone.
struct Outline {
    directions: Vec<Point>,
    closed: bool,
}

impl Outline {
    fn new(stroke: &[Point]) -> Option<Self> {
        let stroke = without_jitter(stroke);
        let length = path_length(&stroke);
        let (&first, &last) = (stroke.first()?, stroke.last()?);
        if length < MIN_LENGTH_MM {
            return None;
        }
        let closed = distance(first, last) < CLOSED_GAP * length;
        if closed {
            let ring = Self::from_path(without_tails(&stroke), closed);
            // The tails of a cornered stroke can be all that sets its Shape apart.
            if ring.allowance() < MAX_ALLOWANCE {
                return Some(ring);
            }
        }
        Some(Self::from_path(&stroke, closed))
    }

    fn from_path(stroke: &[Point], closed: bool) -> Self {
        let points = resample(stroke, path_length(stroke) / (POINTS - 1) as f32);
        let directions = (0..POINTS)
            .map(|i| {
                let (from, to) = (points[i.saturating_sub(1)], points[(i + 1).min(POINTS - 1)]);
                let distance = distance(from, to).max(f32::MIN_POSITIVE);
                [0, 1].map(|axis| (to[axis] - from[axis]) / distance)
            })
            .collect();
        Self { directions, closed }
    }

    /// 0 for the same Shape, about 1 for unrelated ones.
    fn mismatch(&self, sample: &Self) -> f32 {
        let backward: Vec<Point> = self
            .directions
            .iter()
            .rev()
            .map(|d| [-d[0], -d[1]])
            .collect();
        let starts = if self.closed && sample.closed {
            POINTS
        } else {
            1
        };
        let sample = sample.directions.iter().cycle();
        (0..starts)
            .flat_map(|start| {
                [&self.directions, &backward]
                    .map(|stroke| compare(stroke, sample.clone().skip(start), FREE_TILT_DEGREES))
            })
            .fold(f32::INFINITY, f32::min)
    }

    /// People draw corners a little early or late, which costs a cornered Sample far more than
    /// a smooth one. Without this, a limit loose enough for a tick takes a square for a circle.
    fn allowance(&self) -> f32 {
        let slipped = compare(
            &self.directions[..POINTS - CORNER_SLIP],
            self.directions[CORNER_SLIP..].iter(),
            180.0,
        );
        (SMOOTH_ALLOWANCE + 2.0 * slipped).min(MAX_ALLOWANCE)
    }
}

/// One minus the mean cosine between two runs of directions, after turning one of them by up to
/// `free_tilt_degrees` towards the other.
fn compare<'a>(a: &[Point], b: impl Iterator<Item = &'a Point>, free_tilt_degrees: f32) -> f32 {
    let (mut dot, mut cross) = (0.0, 0.0);
    for (p, q) in a.iter().zip(b) {
        dot += p[0] * q[0] + p[1] * q[1];
        cross += p[0] * q[1] - p[1] * q[0];
    }
    let tilt = cross.atan2(dot).abs();
    let remaining = (tilt - free_tilt_degrees.to_radians()).max(0.0);
    1.0 - dot.hypot(cross) / a.len() as f32 * remaining.cos()
}

fn distance(a: Point, b: Point) -> f32 {
    (b[0] - a[0]).hypot(b[1] - a[1])
}

fn path_length(path: &[Point]) -> f32 {
    path.windows(2).map(|pair| distance(pair[0], pair[1])).sum()
}

fn without_jitter(stroke: &[Point]) -> Vec<Point> {
    let mut kept: Vec<Point> = Vec::with_capacity(stroke.len());
    for &point in stroke {
        if kept
            .last()
            .is_none_or(|&last| distance(last, point) >= JITTER_MM)
        {
            kept.push(point);
        }
    }
    kept
}

/// A closed stroke cut where its start and end come nearest. People draw a circle past its start, or
/// leave a hook there, and a smooth Sample allows for neither.
fn without_tails(stroke: &[Point]) -> &[Point] {
    let most = MAX_TAIL * path_length(stroke);
    if !most.is_finite() {
        return stroke;
    }
    let reach = |pairs: &mut dyn Iterator<Item = &[Point]>| {
        let mut travelled = 0.0;
        1 + pairs
            .take_while(|pair| {
                travelled += distance(pair[0], pair[1]);
                travelled <= most
            })
            .count()
    };
    let head = reach(&mut stroke.windows(2));
    let tail = reach(&mut stroke.windows(2).rev());
    let (mut ring, mut nearest) = (stroke, f32::INFINITY);
    for from in 0..head {
        for to in (stroke.len() - tail..stroke.len()).rev() {
            let gap = distance(stroke[from], stroke[to]);
            if gap < nearest {
                (ring, nearest) = (&stroke[from..=to], gap);
            }
        }
    }
    ring
}

fn resample(path: &[Point], step: f32) -> Vec<Point> {
    let mut points = Vec::with_capacity(POINTS);
    let mut travelled = 0.0;
    for pair in path.windows(2) {
        let segment = distance(pair[0], pair[1]);
        while points.len() < POINTS && points.len() as f32 * step <= travelled + segment {
            let t = (points.len() as f32 * step - travelled) / segment;
            points.push([0, 1].map(|axis| pair[0][axis] + t * (pair[1][axis] - pair[0][axis])));
        }
        travelled += segment;
    }
    // Rounding can leave the last point just past the end.
    points.resize(POINTS, path[path.len() - 1]);
    points
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{Action, Config};
    use std::f32::consts::{PI, TAU};

    struct Noise(u64);

    impl Noise {
        /// SplitMix64, uniform in `low..high`.
        fn uniform(&mut self, low: f32, high: f32) -> f32 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^= z >> 31;
            low + (high - low) * (z >> 40) as f32 / (1u32 << 24) as f32
        }
    }

    fn along(path: &[Point], mut distance: f32) -> Point {
        for pair in path.windows(2) {
            let step = path_length(pair);
            if distance <= step && step > 0.0 {
                let t = distance / step;
                return [0, 1].map(|axis| pair[0][axis] + t * (pair[1][axis] - pair[0][axis]));
            }
            distance -= step;
        }
        path[path.len() - 1]
    }

    /// How a finger might draw `path` (about 20 mm across): resized, stretched, tilted up to
    /// `tilt` degrees, either direction, wobbly, at an uneven speed and about 100 samples/s,
    /// with sensor jitter on the 1/32 mm grid of a real touchpad.
    fn draw(path: &[Point], tilt: f32, noise: &mut Noise) -> Vec<Point> {
        let scale = noise.uniform(0.5, 1.6);
        let stretch = noise.uniform(0.85, 1.18);
        let (sin, cos) = noise.uniform(-tilt, tilt).to_radians().sin_cos();
        let mut path: Vec<Point> = path
            .iter()
            .map(|&[x, y]| {
                let (x, y) = (x * scale * stretch, y * scale / stretch);
                [x * cos - y * sin, x * sin + y * cos]
            })
            .collect();
        if noise.uniform(0.0, 1.0) < 0.5 {
            path.reverse();
        }

        let total = path_length(&path);
        let mean_step = total / noise.uniform(40.0, 120.0);
        let wobble = [0, 1].map(|_| {
            (
                noise.uniform(0.0, 0.03) * 20.0 * scale,
                noise.uniform(1.0, 3.0) * TAU / total,
                noise.uniform(0.0, TAU),
            )
        });
        let rounding = noise.uniform(0.0, 1.0) * scale;
        let mut stroke = Vec::new();
        let dwell = noise.uniform(0.0, 15.0) as usize;
        let mut distance = 0.0;
        while distance < total {
            let near =
                [-rounding, 0.0, rounding].map(|offset| along(&path, (distance + offset).max(0.0)));
            stroke.push([0, 1].map(|axis| {
                let (size, frequency, phase) = wobble[axis];
                let jitter = noise.uniform(-0.1, 0.1);
                let value = near.iter().map(|p| p[axis]).sum::<f32>() / 3.0
                    + size * (frequency * distance + phase).sin()
                    + jitter;
                ((value + 50.0) * 32.0).round() / 32.0
            }));
            if stroke.len() > dwell {
                distance += mean_step * noise.uniform(0.2, 1.8);
            }
        }
        stroke
    }

    /// `turns` may be a little under or over 1 for a circle that does not close exactly.
    fn arc(start: f32, turns: f32) -> Vec<Point> {
        (0..=60)
            .map(|i| {
                let angle = start + turns * TAU * i as f32 / 60.0;
                [10.0 * angle.cos(), 10.0 * angle.sin()]
            })
            .collect()
    }

    fn circle(noise: &mut Noise) -> Vec<Point> {
        arc(noise.uniform(0.0, TAU), noise.uniform(0.93, 1.07))
    }

    fn tick(noise: &mut Noise) -> Vec<Point> {
        let short = noise.uniform(6.0, 9.0);
        vec![[0.0, 20.0 - short], [short, 20.0], [22.0, 0.0]]
    }

    fn z(_: &mut Noise) -> Vec<Point> {
        vec![[0.0, 0.0], [20.0, 0.0], [0.0, 20.0], [20.0, 20.0]]
    }

    fn line(noise: &mut Noise) -> Vec<Point> {
        let angle = noise.uniform(0.0, TAU);
        vec![[0.0, 0.0], [25.0 * angle.cos(), 25.0 * angle.sin()]]
    }

    fn l(_: &mut Noise) -> Vec<Point> {
        vec![[0.0, 0.0], [0.0, 20.0], [13.0, 20.0]]
    }

    fn v(_: &mut Noise) -> Vec<Point> {
        vec![[0.0, 0.0], [8.0, 20.0], [16.0, 0.0]]
    }

    fn s(_: &mut Noise) -> Vec<Point> {
        let mut path: Vec<Point> = (0..=30)
            .map(|i| {
                let angle = -0.2 * PI - i as f32 / 30.0 * 1.3 * PI;
                [5.0 * angle.cos(), 5.0 * angle.sin()]
            })
            .collect();
        let half: Vec<Point> = path.iter().rev().map(|&[x, y]| [-x, 10.0 - y]).collect();
        path.extend(half);
        path
    }

    fn polygon(corners: &[Point], noise: &mut Noise) -> Vec<Point> {
        let perimeter = [corners, &corners[..1]].concat();
        let total = path_length(&perimeter);
        let start = noise.uniform(0.0, total);
        (0..=60)
            .map(|i| along(&perimeter, (start + total * i as f32 / 60.0) % total))
            .collect()
    }

    fn square(noise: &mut Noise) -> Vec<Point> {
        polygon(&[[0.0, 0.0], [20.0, 0.0], [20.0, 20.0], [0.0, 20.0]], noise)
    }

    fn triangle(noise: &mut Noise) -> Vec<Point> {
        polygon(&[[10.0, 0.0], [20.0, 17.0], [0.0, 17.0]], noise)
    }

    fn scribble(noise: &mut Noise) -> Vec<Point> {
        let corners = noise.uniform(7.0, 16.0) as usize;
        (0..corners)
            .map(|_| [noise.uniform(0.0, 22.0), noise.uniform(0.0, 22.0)])
            .collect()
    }

    fn back_and_forth(noise: &mut Noise) -> Vec<Point> {
        let strokes = noise.uniform(5.0, 10.0) as usize;
        (0..strokes)
            .map(|i| [(i % 2) as f32 * 18.0, i as f32 * 3.0])
            .collect()
    }

    type Draw = fn(&mut Noise) -> Vec<Point>;
    const RUNS: usize = 1000;

    /// Counts of [Circle, Tick, Z, nothing] over many drawings.
    fn confusion(path: Draw, seed: u64) -> [usize; 4] {
        let shapes = Config::default().shapes;
        let mut noise = Noise(seed);
        let mut counts = [0; 4];
        for _ in 0..RUNS {
            let path = path(&mut noise);
            let found = recognise(&draw(&path, 20.0, &mut noise), &shapes);
            let index = found.map_or(3, |found| {
                shapes.iter().position(|s| s.name == found.name).unwrap()
            });
            counts[index] += 1;
        }
        counts
    }

    /// Smallest and largest mismatch with the best Sample of a default Shape.
    fn mismatches(path: Draw, shape: &Shape, seed: u64) -> (f32, f32) {
        let mut noise = Noise(seed);
        let samples = shape.samples.each_ref().map(|s| Outline::new(s).unwrap());
        (0..RUNS)
            .map(|_| {
                let path = path(&mut noise);
                let stroke = Outline::new(&draw(&path, 20.0, &mut noise)).unwrap();
                samples
                    .iter()
                    .map(|sample| stroke.mismatch(sample))
                    .fold(f32::INFINITY, f32::min)
            })
            .fold((f32::INFINITY, 0.0), |(low, high), m| {
                (low.min(m), high.max(m))
            })
    }

    const POSITIVES: [(&str, Draw); 3] = [("Circle", circle), ("Tick", tick), ("Z", z)];
    const NEGATIVES: [(&str, Draw); 8] = [
        ("line", line),
        ("scribble", scribble),
        ("zigzag", back_and_forth),
        ("L", l),
        ("S", s),
        ("V", v),
        ("triangle", triangle),
        ("square", square),
    ];

    #[test]
    fn samples_of_one_shape_are_alike_and_others_differ() {
        for shape in Config::default().shapes {
            assert!(!differ(&shape.samples), "{}", shape.name);
        }
        let [circle, ..] = circle_samples();
        let [tick, other_tick, _] = tick_samples();
        assert!(differ(&[tick.clone(), other_tick, circle.clone()]));
        assert!(!differ(&[tick]));
        let mut shapes = Config::default().shapes;
        shapes[0].enabled = false;
        assert_eq!(recognise(&circle, &shapes), None);
        assert_eq!(closest(&circle, &shapes), Some(&shapes[0]));
    }

    /// `cargo test --release report -- --ignored --nocapture`
    #[test]
    #[ignore = "prints the numbers behind the allowances"]
    fn report() {
        let shapes = Config::default().shapes;
        for shape in &shapes {
            let allowances = shape
                .samples
                .each_ref()
                .map(|s| Outline::new(s).unwrap().allowance());
            println!("{} allowances {allowances:.3?}", shape.name);
        }
        println!("drawn     [Circle, Tick, Z, none]  mismatch range against each");
        for (name, path) in POSITIVES.into_iter().chain(NEGATIVES) {
            let counts = confusion(path, 1);
            let ranges = shapes
                .iter()
                .map(|shape| mismatches(path, shape, 1))
                .collect::<Vec<_>>();
            println!("{name:9} {counts:4?}  {ranges:.3?}");
        }
    }

    #[test]
    fn defaults_are_recognised_when_drawn_by_hand() {
        for (index, (name, path)) in POSITIVES.into_iter().enumerate() {
            let counts = confusion(path, 1);
            assert!(counts[index] * 1000 >= RUNS * 995, "{name}: {counts:?}");
            assert_eq!(counts[index] + counts[3], RUNS, "{name}: {counts:?}");
        }
    }

    #[test]
    fn other_strokes_match_nothing() {
        for (name, path) in NEGATIVES {
            let counts = confusion(path, 1);
            assert!(counts[3] * 1000 >= RUNS * 995, "{name}: {counts:?}");
        }
    }

    fn name_of(stroke: &[Point]) -> Option<String> {
        let shapes = Config::default().shapes;
        recognise(stroke, &shapes).map(|shape| shape.name.clone())
    }

    fn turned(path: &[Point], degrees: f32) -> Vec<Point> {
        let (sin, cos) = degrees.to_radians().sin_cos();
        path.iter()
            .map(|&[x, y]| [x * cos - y * sin, x * sin + y * cos])
            .collect()
    }

    #[test]
    fn a_circle_matches_from_any_start_in_both_directions() {
        for start in 0..8 {
            for turns in [1.0, -1.0, 0.9, -0.9, 1.1, -1.1] {
                let stroke = arc(start as f32 * TAU / 8.0, turns);
                assert_eq!(
                    name_of(&stroke).as_deref(),
                    Some("Circle"),
                    "{start} {turns}"
                );
            }
        }
        assert_eq!(name_of(&arc(0.0, 0.5)), None);
        assert_eq!(name_of(&arc(0.0, 2.0)), None);
    }

    #[test]
    fn a_circle_may_overshoot_or_end_in_a_hook_but_crossed_tails_still_count() {
        let overshot = arc(-0.3, 1.2);
        assert_eq!(name_of(&overshot).as_deref(), Some("Circle"));
        let mut hooked = arc(0.0, 1.0);
        hooked.extend([[8.5, 0.5], [7.0, 1.0]]);
        assert_eq!(name_of(&hooked).as_deref(), Some("Circle"));

        let dense = |path: &[Point]| resample(path, path_length(path) / (POINTS - 1) as f32);
        let triangle = dense(&[[10.0, 0.0], [20.0, 17.0], [0.0, 17.0], [10.0, 0.0]]);
        let crossed = dense(&[[6.0, -6.8], [20.0, 17.0], [0.0, 17.0], [14.0, -6.8]]);
        let [triangle, crossed] = [triangle, crossed].map(|path| Outline::new(&path).unwrap());
        assert!(crossed.mismatch(&triangle) > 0.05);
    }

    #[test]
    fn a_cornered_stroke_past_its_start_or_with_crossed_tails_is_not_a_circle() {
        let dense = |path: &[Point]| resample(path, path_length(path) / (POINTS - 1) as f32);
        let corner = |k: f32| {
            let angle = k * TAU / 7.0;
            [10.0 * angle.cos(), 10.0 * angle.sin()]
        };
        let between =
            |a: Point, b: Point, t: f32| [0, 1].map(|axis| a[axis] + t * (b[axis] - a[axis]));
        let mut heptagon = vec![between(corner(0.0), corner(1.0), 0.5)];
        heptagon.extend((1..=8).map(|k| corner(k as f32)));
        heptagon.push(between(corner(8.0), corner(9.0), 0.65));
        let mut crossed = heptagon.clone();
        let last = crossed.len() - 1;
        for end in [0, last] {
            crossed[end] = crossed[end].map(|mm| mm * 0.7);
        }
        for stroke in [heptagon, crossed] {
            assert_eq!(name_of(&dense(&stroke)), None, "{stroke:?}");
        }
    }

    #[test]
    fn at_most_a_tenth_of_the_length_is_cut_from_each_end() {
        let ended = |turns: f32, tail: &[Point]| [arc(0.0, turns).as_slice(), tail].concat();
        let hooked = ended(1.0, &[[4.3, 1.9]]);
        let short_tail = ended(0.97, &[[15.6, -1.9]]);
        for stroke in [&hooked, &short_tail] {
            assert_eq!(name_of(stroke).as_deref(), Some("Circle"), "{stroke:?}");
        }

        let long_tail = ended(1.0, &[[18.0, 0.0]]);
        let fast_tail = ended(0.97, &[[14.9, -1.2], [19.9, -0.6], [25.0, 0.0]]);
        let nine = ended(1.0, &[[10.0, -3.0], [10.0, -6.0], [10.0, -9.0]]);
        for stroke in [&long_tail, &fast_tail, &nine] {
            assert_eq!(name_of(stroke), None, "{stroke:?}");
        }
    }

    #[test]
    fn position_size_and_direction_do_not_matter() {
        for (name, samples) in [("Tick", tick_samples()), ("Z", z_samples())] {
            for scale in [0.3, 1.0, 3.0] {
                let mut stroke: Vec<Point> = samples[0]
                    .iter()
                    .map(|p| p.map(|mm| mm * scale + 7.0))
                    .collect();
                assert_eq!(name_of(&stroke).as_deref(), Some(name));
                stroke.reverse();
                assert_eq!(name_of(&stroke).as_deref(), Some(name));
            }
        }
    }

    #[test]
    fn a_small_tilt_matches_and_a_large_one_does_not() {
        for (name, samples) in [("Tick", tick_samples()), ("Z", z_samples())] {
            for degrees in [-20.0, 20.0] {
                let stroke = turned(&samples[0], degrees);
                assert_eq!(name_of(&stroke).as_deref(), Some(name), "{degrees}");
            }
            for degrees in [-90.0, -45.0, 45.0, 90.0] {
                assert_eq!(
                    name_of(&turned(&samples[0], degrees)),
                    None,
                    "{name} {degrees}"
                );
            }
        }
        assert_eq!(name_of(&turned(&tick_samples()[0], 180.0)), None);
    }

    #[test]
    fn disabled_shapes_and_unusable_input_never_match() {
        let mut shapes = Config::default().shapes;
        let stroke = arc(0.0, 1.0);
        shapes[0].enabled = false;
        assert!(recognise(&stroke, &shapes).is_none());
        shapes[0].enabled = true;
        shapes[0].samples = [vec![], vec![[1.0, 1.0]; 9], vec![[f32::NAN; 2]; 9]];
        assert!(recognise(&stroke, &shapes).is_none());
        for stroke in [vec![], vec![[1.0, 1.0]], vec![[f32::NAN; 2]; 9]] {
            assert_eq!(name_of(&stroke), None);
        }
    }

    /// Recorded Samples are as rough as the strokes they are compared with.
    #[test]
    fn recorded_shapes_are_told_apart() {
        let mut noise = Noise(3);
        let mut shapes = Config::default().shapes;
        let recorded = [
            ("square", square as Draw),
            ("triangle", triangle),
            ("S", s),
            ("V", v),
        ];
        shapes.extend(recorded.map(|(name, path)| Shape {
            name: name.into(),
            action: Action::Mute,
            enabled: true,
            samples: [(); 3].map(|()| {
                let path = path(&mut noise);
                draw(&path, 5.0, &mut noise)
            }),
        }));
        for (name, path) in POSITIVES.into_iter().chain(recorded) {
            let mut hits = 0;
            for _ in 0..RUNS {
                let path = path(&mut noise);
                match recognise(&draw(&path, 15.0, &mut noise), &shapes) {
                    Some(found) if found.name == name => hits += 1,
                    Some(found) => panic!("{name} taken for {}", found.name),
                    None => {}
                }
            }
            println!("{name}: {hits}/{RUNS}");
            assert!(hits * 100 >= RUNS * 97, "{name}: {hits}/{RUNS}");
        }
    }

    #[test]
    fn a_resting_finger_has_no_length() {
        let mut noise = Noise(4);
        let rest: Vec<Point> = (0..500)
            .map(|_| [noise.uniform(-0.1, 0.1), noise.uniform(-0.1, 0.1)])
            .collect();
        assert_eq!(length(&rest), 0.0);
        assert_eq!(length(&[[0.0, 0.0], [3.0, 4.0], [3.0, 6.0]]), 7.0);
    }

    fn exact(name: &str, path: Vec<Point>) -> Shape {
        Shape {
            name: name.into(),
            action: Action::Mute,
            enabled: true,
            samples: [(); 3].map(|()| path.clone()),
        }
    }

    fn exact_square() -> Shape {
        let corners = [
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 20.0],
            [0.0, 20.0],
            [0.0, 0.0],
        ];
        exact("Square", corners.to_vec())
    }

    #[test]
    fn the_closest_shape_wins_whatever_the_order() {
        let circle = arc(0.3, 1.0);
        let octagon = (0..=8)
            .map(|k| {
                let angle = k as f32 * TAU / 8.0;
                [10.0 * angle.cos(), 10.0 * angle.sin()]
            })
            .collect();
        let octagon = exact("Octagon", octagon);
        assert!(recognise(&circle, std::slice::from_ref(&octagon)).is_some());
        let mut shapes = Config::default().shapes;
        shapes.insert(0, octagon);
        assert_eq!(recognise(&circle, &shapes).unwrap().name, "Circle");
    }

    #[test]
    fn a_curve_without_a_corner_matches_no_cornered_shape() {
        let curve = vec![
            [60.0, 25.0],
            [59.0, 28.0],
            [57.0, 31.0],
            [54.0, 33.0],
            [50.0, 34.0],
            [46.0, 33.0],
        ];
        let reversed = curve.iter().rev().copied().collect();
        let mut strokes = vec![turned(&curve, -20.0), turned(&curve, 20.0), reversed, curve];
        strokes.extend([0.25, 0.3, 0.35, 0.4].map(|turns| arc(0.0, turns)));
        strokes.extend([-0.2, -0.3].map(|turns| arc(2.0, turns)));
        for stroke in strokes {
            assert_eq!(name_of(&stroke), None, "{stroke:?}");
        }
        assert_eq!(recognise(&arc(0.3, 1.0), &[exact_square()]), None);
    }

    #[test]
    fn a_disabled_shape_still_keeps_its_strokes_from_others() {
        let mut shapes = Config::default().shapes;
        shapes.push(exact_square());
        shapes[0].enabled = false;
        assert!(recognise(&arc(0.3, 1.0), &shapes).is_none());
        let square = &shapes[3].samples[0];
        assert_eq!(recognise(square, &shapes).unwrap().name, "Square");
    }

    #[test]
    fn rough_strokes_match_at_the_full_tilt() {
        for (name, path) in [("Tick", tick as Draw), ("Z", z)] {
            for degrees in [-20.0, 20.0] {
                let mut noise = Noise(5);
                let hits = (0..RUNS)
                    .filter(|_| {
                        let path = turned(&path(&mut noise), degrees);
                        name_of(&draw(&path, 0.0, &mut noise)).as_deref() == Some(name)
                    })
                    .count();
                assert!(hits * 1000 >= RUNS * 995, "{name} {degrees}: {hits}/{RUNS}");
            }
        }
    }

    #[test]
    fn corners_may_come_early_or_late() {
        let tick = |short: f32| [[0.0, 20.0 - short], [short, 20.0], [22.0, 0.0]];
        for short in [3.0, 12.0] {
            assert_eq!(name_of(&tick(short)).as_deref(), Some("Tick"), "{short}");
        }
        assert_eq!(name_of(&tick(16.0)), None);
        let z = |bar: f32| [[0.0, 0.0], [bar, 0.0], [0.0, 20.0], [20.0, 20.0]];
        assert_eq!(name_of(&z(16.0)).as_deref(), Some("Z"));
        assert_eq!(name_of(&z(10.0)), None);
    }
}
