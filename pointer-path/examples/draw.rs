//! Prints an SVG with nine sample movements: `cargo run -p pointer-path --example draw > /tmp/paths.svg`
use pointer_path::{Point, Rect, movement};

fn main() {
    let view = Rect {
        x: 0.0,
        y: 0.0,
        width: 380.0,
        height: 380.0,
    };
    let target = Rect {
        x: 296.0,
        y: 88.0,
        width: 40.0,
        height: 24.0,
    };
    println!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="1140" height="1140"><rect width="1140" height="1140" fill="white"/>"#
    );
    for seed in 0..9u32 {
        let (left, top) = (seed % 3 * 380, seed / 3 * 380);
        let steps = movement(Point { x: 50.0, y: 316.0 }, target, view, seed.into());
        println!(
            r#"<g transform="translate({left},{top})"><rect width="380" height="380" fill="none" stroke="silver"/>"#
        );
        println!(
            r#"<text x="20" y="40" font-size="18">{} ms, {} moves</text>"#,
            steps.last().unwrap().at.as_millis(),
            steps.len()
        );
        for step in steps {
            println!(
                r#"<circle cx="{:.1}" cy="{:.1}" r="4" fill="orangered"/>"#,
                step.point.x, step.point.y
            );
        }
        println!("</g>");
    }
    println!("</svg>");
}
