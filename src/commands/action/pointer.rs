//! Pointer input for Chromium. See `docs/specs/pointer-movement.md`.

use super::{CdpConnection, perform};
use anyhow::{Context, Result, bail};
use pointer_path::{Point, Rect, Step, correction, movement, press_duration, start_point};
use serde_json::{Value, json};
use std::hash::{BuildHasher, RandomState};
use tokio::time::{Duration, Instant, sleep, sleep_until};

/// Paths to one target, including the first. A target that moves on every time is an error.
const MAX_PATHS: usize = 4;

/// Moves the pointer to the target like a hand does, then clicks unless `action` is `hover`.
pub(super) async fn act(
    cdp: &mut CdpConnection,
    selector: &str,
    action: &str,
    mut target: Value,
) -> Result<()> {
    let view = rect(&target["view"])?;
    let mut from = point(&target["from"])
        .filter(|from| contains(view, *from))
        .unwrap_or_else(|| start_point(view, seed()));
    let mut steps = movement(from, rect(&target)?, view, seed());
    for _ in 0..MAX_PATHS {
        from = steps.last().context("Empty pointer movement")?.point;
        play(cdp, &steps).await?;
        // The check needs two equal samples, which is also the pause before the press.
        let position = json!({"x": from.x, "y": from.y}).to_string();
        target = perform(cdp, selector, action, &position).await?;
        if target == true {
            return Ok(());
        }
        if target["hit"] == true {
            return match action {
                "hover" => Ok(()),
                _ => press(cdp, action, &target["ref"], from, press_duration(seed())).await,
            };
        }
        steps = correction(from, center(rect(&target)?), view, seed());
    }
    bail!("{action} failed: the target moved away from the pointer")
}

/// One event at the exact center, without a movement.
pub(super) async fn act_directly(
    cdp: &mut CdpConnection,
    action: &str,
    target: &Value,
) -> Result<()> {
    let center = center(rect(target)?);
    let at = Point {
        x: center.x,
        y: center.y,
    };
    if action == "hover" {
        return mouse_event(cdp, "mouseMoved", at).await;
    }
    press(cdp, action, &target["ref"], at, Duration::ZERO).await
}

/// Sends each step at its time. Steps that a slow page has made late are left out.
async fn play(cdp: &mut CdpConnection, steps: &[Step]) -> Result<()> {
    let start = Instant::now();
    for (index, step) in steps.iter().enumerate() {
        let next_is_due = steps
            .get(index + 1)
            .is_some_and(|next| next.at <= start.elapsed());
        if next_is_due {
            continue;
        }
        sleep_until(start + step.at).await;
        mouse_event(cdp, "mouseMoved", step.point).await?;
    }
    Ok(())
}

async fn press(
    cdp: &mut CdpConnection,
    action: &str,
    reference: &Value,
    at: Point,
    duration: Duration,
) -> Result<()> {
    mouse_event(cdp, "mousePressed", at).await?;
    sleep(duration).await;
    mouse_event(cdp, "mouseReleased", at).await?;
    if matches!(action, "check" | "uncheck") {
        let script = format!("controls.select({reference})[0].checked");
        if crate::controls::evaluate(cdp, &script, true).await? != (action == "check") {
            bail!("Checkbox did not reach requested state");
        }
    }
    Ok(())
}

async fn mouse_event(cdp: &mut CdpConnection, kind: &str, at: Point) -> Result<()> {
    let mut params = json!({"type": kind, "x": at.x, "y": at.y});
    if kind != "mouseMoved" {
        params["button"] = json!("left");
        params["clickCount"] = json!(1);
    }
    cdp.send("Input.dispatchMouseEvent", params).await?;
    Ok(())
}

fn point(value: &Value) -> Option<Point> {
    Some(Point {
        x: value["x"].as_f64()?,
        y: value["y"].as_f64()?,
    })
}

fn rect(value: &Value) -> Result<Rect> {
    let field = |name: &str| {
        value[name]
            .as_f64()
            .with_context(|| format!("Pointer target rectangle is missing {name}"))
    };
    let rect = Rect {
        x: field("x")?,
        y: field("y")?,
        width: field("width")?,
        height: field("height")?,
    };
    if rect.width <= 0.0 || rect.height <= 0.0 {
        bail!("Pointer target is not visible");
    }
    Ok(rect)
}

/// The center as a target without size, which leaves no choice of the point.
fn center(rect: Rect) -> Rect {
    Rect {
        x: rect.x + rect.width / 2.0,
        y: rect.y + rect.height / 2.0,
        width: 0.0,
        height: 0.0,
    }
}

fn contains(rect: Rect, point: Point) -> bool {
    (rect.x..rect.x + rect.width).contains(&point.x)
        && (rect.y..rect.y + rect.height).contains(&point.y)
}

fn seed() -> u64 {
    RandomState::new().hash_one(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn center_is_the_middle_of_a_visible_target() {
        let target = rect(&json!({"x": 10.0, "y": 20.0, "width": 40.0, "height": 20.0})).unwrap();
        let center = center(target);
        assert_eq!((center.x, center.y), (30.0, 30.0));
        assert!(rect(&json!({"x": 0, "y": 0, "width": 0, "height": 20})).is_err());
        assert!(rect(&json!({"x": 0, "y": 0, "width": 5})).is_err());
    }
}
