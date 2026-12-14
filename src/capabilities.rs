use crate::{BrowserKind, daemon_backend, shared};
use anyhow::Result;
use std::collections::BTreeSet;

const WPE: &[&str] = &[
    "open",
    "close",
    "click",
    "type",
    "fill",
    "press",
    "get url",
    "get title",
    "get text",
    "snapshot -i",
    "wait",
];
const CHROMIUM: &[&str] = &[
    "open",
    "close",
    "back",
    "forward",
    "reload",
    "click",
    "fill",
    "type",
    "select",
    "check",
    "uncheck",
    "hover",
    "scroll",
    "attach",
    "press",
    "eval",
    "get title",
    "get url",
    "get text",
    "get html",
    "get attr",
    "get value",
    "get count",
    "snapshot",
    "snapshot -ic",
    "snapshot --scope",
    "snapshot --diff",
    "find",
    "wait",
    "wait --visible",
    "wait --ready",
    "wait --url",
    "wait --text",
    "wait --load",
    "tabs list",
    "tabs new",
    "tabs close",
    "tabs switch",
    "screenshot",
    "screenshot --full",
    "screenshot --element",
    "screenshot --annotate",
    "screenshot --format",
    "screenshot --quality",
    "runtime console",
    "runtime exceptions",
    "broker-unlock",
    "broker-fill",
];

fn daemon_commands(advertised: &[String], allow_eval: bool) -> BTreeSet<&'static str> {
    let mut commands = BTreeSet::from(["wait <ms>"]);
    for operation in advertised {
        let names: &[&str] = match operation.as_str() {
            "list" => &["tabs list", "tabs switch"],
            "new" => &["tabs new"],
            "close" => &["close", "tabs close"],
            "count" => &["get count", "wait <selector>"],
            "wait_state" => &[
                "wait --visible",
                "wait --ready",
                "wait --text",
                "wait --url",
                "wait --load",
            ],
            "url" => &["get url"],
            "title" => &["get title"],
            "text" => &["get text"],
            "snapshot" => &[
                "snapshot -ic",
                "snapshot --scope",
                "snapshot --diff",
                "find",
            ],
            "screenshot" => &["screenshot --format", "screenshot --quality"],
            "screenshot_element" => &["screenshot --element"],
            "screenshot_annotated" => &["screenshot --annotate"],
            "runtime_console" => &["runtime console"],
            "runtime_exceptions" => &["runtime exceptions"],
            "enpass_fill" => &["enpass-fill"],
            "attach" if advertised.iter().any(|op| op == "pick_files") => &["attach"],
            "eval" if allow_eval => &["eval"],
            _ => &[],
        };
        commands.extend(names);
    }
    for name in [
        "open",
        "back",
        "forward",
        "reload",
        "click",
        "type",
        "fill",
        "select",
        "check",
        "uncheck",
        "hover",
        "scroll",
        "press",
        "screenshot",
    ] {
        if advertised.iter().any(|s| s == name) {
            commands.insert(name);
        }
    }
    commands
}

pub async fn print(backend: BrowserKind, json: bool) -> Result<()> {
    let (name, commands) = match backend {
        BrowserKind::Wpe => ("wpe", BTreeSet::from_iter(WPE.iter().copied())),
        BrowserKind::Chromium => ("chromium", BTreeSet::from_iter(CHROMIUM.iter().copied())),
        _ => {
            let daemon = daemon_backend(backend).expect("daemon backend");
            let advertised = shared::capabilities(daemon).await?;
            (
                daemon.flag_name(),
                daemon_commands(&advertised, matches!(backend, BrowserKind::Browser)),
            )
        }
    };
    if json {
        println!(
            "{}",
            serde_json::json!({"backend":name,"commands":commands})
        );
    } else {
        println!("Backend: {name}");
        for command in commands {
            println!("{command}");
        }
    }
    Ok(())
}
