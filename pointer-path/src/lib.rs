//! Timed pointer movement from a point to a target, shaped like a hand movement.
//!
//! A fast curved stroke stops short of the target and a slower correction finishes
//! the movement. The same seed gives the same path.

use std::time::Duration;

/// Movements shorter than this many pixels need no correction.
const CORRECTION_DISTANCE: f64 = 60.0;

/// Points stay this far inside the right and bottom edge of the view.
const EDGE: f64 = 0.01;

/// A `movement` never takes less time.
pub const MIN_DURATION: Duration = Duration::from_millis(1000);

/// No path takes longer.
pub const MAX_DURATION: Duration = Duration::from_millis(1500);

/// No path has more steps.
pub const MAX_STEPS: usize = 189;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// One pointer move. `at` counts from the start of the movement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Step {
    pub at: Duration,
    pub point: Point,
}

/// A place in the view where a movement can start when no earlier position is known.
pub fn start_point(view: Rect, seed: u64) -> Point {
    let mut random = Random(seed);
    Point {
        x: view.x + view.width * random.between(0.1, 0.9),
        y: view.y + view.height * random.between(0.1, 0.9),
    }
}

/// How long the button stays down in a click.
pub fn press_duration(seed: u64) -> Duration {
    milliseconds(Random(seed).between(50.0, 110.0))
}

/// The moves from `from` to a point near the center of `target`, in `MIN_DURATION` to
/// `MAX_DURATION`. All points are in `view`.
/// The last step is the point to press. It is inside `target` if the center of `target` is in `view`.
/// A `target` without size gives its exact position.
pub fn movement(from: Point, target: Rect, view: Rect, seed: u64) -> Vec<Step> {
    let unhurried = |hand_time: f64| MIN_DURATION.as_millis() as f64 + 0.4 * hand_time;
    path(from, target, view, seed, unhurried)
}

/// Like `movement`, but as short as a hand needs. For a target that moved during a `movement`.
pub fn correction(from: Point, target: Rect, view: Rect, seed: u64) -> Vec<Step> {
    path(from, target, view, seed, |hand_time| hand_time)
}

/// `total_time` gives the time of the path from the time that a hand needs, in milliseconds.
fn path(
    from: Point,
    target: Rect,
    view: Rect,
    seed: u64,
    total_time: impl Fn(f64) -> f64,
) -> Vec<Step> {
    let mut random = Random(seed);
    let end = clamp(point_near_center(target, &mut random), view);
    let distance = length(end.x - from.x, end.y - from.y);
    let stroke = Stroke::new(from, end, distance, &mut random);
    let main_time = main_duration(distance, target) * random.between(0.85, 1.15);
    let correction = Correction::new(main_time, distance, &mut random);
    let hand_time = correction.end().max(main_time);
    let total = total_time(hand_time);

    let mut steps = Vec::new();
    let mut at = random.between(8.0, 14.0);
    while at < total {
        let hand_at = at * hand_time / total;
        let main = stroke.at(eased(hand_at / main_time));
        let corrected = eased((hand_at - correction.start) / correction.time);
        let point = Point {
            x: main.x + (end.x - stroke.aim.x) * corrected,
            y: main.y + (end.y - stroke.aim.y) * corrected,
        };
        steps.push(Step {
            at: milliseconds(at),
            point: clamp(point, view),
        });
        at += random.between(8.0, 14.0);
    }
    steps.push(Step {
        at: milliseconds(total),
        point: end,
    });
    steps
}

/// The main stroke: a cubic curve with an uneven bend that ends at `aim`.
struct Stroke {
    from: Point,
    controls: [Point; 2],
    aim: Point,
}

impl Stroke {
    fn new(from: Point, end: Point, distance: f64, random: &mut Random) -> Self {
        if distance < 1.0 {
            return Self {
                from,
                controls: [from, end],
                aim: end,
            };
        }
        let along = ((end.x - from.x) / distance, (end.y - from.y) / distance);
        let side = random.sign();
        let offset = |forward: f64, sideways: f64| Point {
            x: from.x + along.0 * forward - along.1 * sideways * side,
            y: from.y + along.1 * forward + along.0 * sideways * side,
        };
        let controls = [
            offset(
                distance * random.between(0.2, 0.4),
                distance * random.between(0.02, 0.12),
            ),
            offset(
                distance * random.between(0.6, 0.85),
                distance * random.between(0.08, 0.25),
            ),
        ];
        let aim = if distance < CORRECTION_DISTANCE {
            end
        } else {
            offset(
                distance - (distance * random.between(0.04, 0.12)).min(50.0),
                (distance * random.between(0.01, 0.06)).min(25.0),
            )
        };
        Self {
            from,
            controls,
            aim,
        }
    }

    fn at(&self, t: f64) -> Point {
        let rest = 1.0 - t;
        let weights = [
            rest * rest * rest,
            3.0 * rest * rest * t,
            3.0 * rest * t * t,
            t * t * t,
        ];
        let points = [self.from, self.controls[0], self.controls[1], self.aim];
        let sum = |value: fn(&Point) -> f64| {
            points
                .iter()
                .zip(weights)
                .map(|(point, weight)| value(point) * weight)
                .sum()
        };
        Point {
            x: sum(|point| point.x),
            y: sum(|point| point.y),
        }
    }
}

/// The slower movement that starts before the main stroke has stopped. Times in milliseconds.
struct Correction {
    start: f64,
    time: f64,
}

impl Correction {
    fn new(main_time: f64, distance: f64, random: &mut Random) -> Self {
        let start = main_time * random.between(0.75, 0.95);
        let time = if distance < CORRECTION_DISTANCE {
            main_time - start
        } else {
            random.between(160.0, 300.0)
        };
        Self { start, time }
    }

    fn end(&self) -> f64 {
        self.start + self.time
    }
}

/// Fitts's law in milliseconds: far and small targets take longer.
fn main_duration(distance: f64, target: Rect) -> f64 {
    let size = target.width.min(target.height).max(4.0);
    (90.0 + 90.0 * (distance / size + 1.0).log2()).min(800.0)
}

/// Minimum-jerk progress: slow start, fast middle, slow end.
fn eased(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (10.0 - 15.0 * t + 6.0 * t * t)
}

fn point_near_center(target: Rect, random: &mut Random) -> Point {
    let mut near = |start: f64, size: f64| {
        let spread = (size * 0.15).min(8.0);
        start + size / 2.0 + random.between(-spread, spread)
    };
    Point {
        x: near(target.x, target.width),
        y: near(target.y, target.height),
    }
}

fn clamp(point: Point, view: Rect) -> Point {
    let within = |value: f64, start: f64, size: f64| value.min(start + size - EDGE).max(start);
    Point {
        x: within(point.x, view.x, view.width),
        y: within(point.y, view.y, view.height),
    }
}

fn length(x: f64, y: f64) -> f64 {
    x.hypot(y)
}

fn milliseconds(value: f64) -> Duration {
    Duration::from_micros((value * 1000.0) as u64)
}

/// SplitMix64. The movement needs variation, not secrecy.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        value ^ (value >> 31)
    }

    fn between(&mut self, low: f64, high: f64) -> f64 {
        low + (high - low) * (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn sign(&mut self) -> f64 {
        if self.next() & 1 == 0 { 1.0 } else { -1.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: Rect = Rect {
        x: 0.0,
        y: 0.0,
        width: 1200.0,
        height: 800.0,
    };
    const BUTTON: Rect = Rect {
        x: 900.0,
        y: 200.0,
        width: 100.0,
        height: 30.0,
    };
    const FROM: Point = Point { x: 100.0, y: 700.0 };

    fn speeds(steps: &[Step]) -> Vec<f64> {
        steps
            .windows(2)
            .map(|pair| {
                let moved = length(
                    pair[1].point.x - pair[0].point.x,
                    pair[1].point.y - pair[0].point.y,
                );
                moved / (pair[1].at - pair[0].at).as_secs_f64().max(0.001)
            })
            .collect()
    }

    #[test]
    fn long_movement_is_fast_in_the_middle_curved_and_ends_near_the_center() {
        for seed in 0..500 {
            let steps = movement(FROM, BUTTON, VIEW, seed);
            assert!(steps.len() > 20, "seed {seed}: {} steps", steps.len());
            assert!(steps.windows(2).all(|pair| pair[0].at <= pair[1].at));
            let total = steps.last().unwrap().at;
            assert!(
                (MIN_DURATION..=MAX_DURATION).contains(&total) && steps.len() <= MAX_STEPS,
                "seed {seed}: {total:?}"
            );

            let end = steps.last().unwrap().point;
            assert!((end.x - 950.0).abs() <= 8.0 && (end.y - 215.0).abs() <= 4.5);

            let speeds = speeds(&steps);
            let fastest = speeds.iter().copied().fold(0.0, f64::max);
            assert!(speeds[0] < fastest / 3.0, "seed {seed}: fast start");
            assert!(
                speeds[speeds.len() - 1] < fastest / 3.0,
                "seed {seed}: fast end"
            );

            let distance = length(end.x - FROM.x, end.y - FROM.y);
            let bend = steps
                .iter()
                .map(|step| {
                    ((end.x - FROM.x) * (step.point.y - FROM.y)
                        - (end.y - FROM.y) * (step.point.x - FROM.x))
                        .abs()
                        / distance
                })
                .fold(0.0, f64::max);
            assert!(bend > distance * 0.02, "seed {seed}: straight path");
        }
    }

    #[test]
    fn seed_selects_the_path() {
        assert_eq!(
            movement(FROM, BUTTON, VIEW, 7),
            movement(FROM, BUTTON, VIEW, 7)
        );
        assert_ne!(
            movement(FROM, BUTTON, VIEW, 7),
            movement(FROM, BUTTON, VIEW, 8)
        );
    }

    #[test]
    fn points_stay_in_the_view_and_the_target() {
        let corner = Rect {
            x: 1190.0,
            y: 0.0,
            width: 10.0,
            height: 4.0,
        };
        for seed in 0..500 {
            let from = start_point(VIEW, seed);
            let steps = movement(from, corner, VIEW, seed);
            for Step { point, .. } in &steps {
                assert!((0.0..VIEW.width).contains(&point.x));
                assert!((0.0..VIEW.height).contains(&point.y));
            }
            let end = steps.last().unwrap().point;
            assert!((1190.0..1200.0).contains(&end.x) && (0.0..4.0).contains(&end.y));
        }
    }

    #[test]
    fn far_and_tiny_targets_keep_the_limits_and_the_end_inside() {
        let view = Rect {
            x: 0.0,
            y: 0.0,
            width: 8000.0,
            height: 4000.0,
        };
        for size in [0.5, 1.0, 3.0] {
            let target = Rect {
                x: 8000.0 - size,
                y: 4000.0 - size,
                width: size,
                height: size,
            };
            for seed in 0..500 {
                let steps = movement(Point { x: 0.0, y: 0.0 }, target, view, seed);
                let Step { at, point } = *steps.last().unwrap();
                assert!(at <= MAX_DURATION && steps.len() <= MAX_STEPS);
                assert!(target.x < point.x && point.x < target.x + size);
                assert!(target.y < point.y && point.y < target.y + size);
            }
        }
    }

    #[test]
    fn target_without_size_is_reached_exactly_even_from_its_own_position() {
        let at = Point { x: 300.0, y: 200.0 };
        let target = Rect {
            x: 300.0,
            y: 200.0,
            width: 0.0,
            height: 0.0,
        };
        for from in [at, FROM] {
            assert_eq!(movement(from, target, VIEW, 1).last().unwrap().point, at);
        }
    }

    #[test]
    fn pointer_on_the_target_moves_only_a_little_and_a_correction_is_short() {
        let center = Point { x: 950.0, y: 215.0 };
        for seed in 0..500 {
            let slow = movement(center, BUTTON, VIEW, seed);
            assert!(slow.last().unwrap().at >= MIN_DURATION);
            let short = correction(center, BUTTON, VIEW, seed);
            assert!(short.last().unwrap().at < Duration::from_millis(200));
            for Step { point, .. } in slow.into_iter().chain(short) {
                assert!(length(point.x - center.x, point.y - center.y) < 12.0);
            }
        }
    }
}
