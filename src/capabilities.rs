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
    "globalcomix-web-next",
    "screenshot",
    "screenshot --format",
    "screenshot --quality",
    "wait",
    "wait --visible",
    "broker-fill",
    "broker-unlock",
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
    "save-secret",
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
    "failed-requests",
    "broker-unlock",
    "broker-fill",
];

const DAEMON_COMMANDS: &[(&str, &[&str])] = &[
    ("list", &["tabs list", "tabs switch"]),
    ("new", &["tabs new"]),
    ("close", &["close", "tabs close"]),
    ("count", &["get count", "wait <selector>"]),
    (
        "wait_state",
        &[
            "wait --visible",
            "wait --ready",
            "wait --text",
            "wait --url",
            "wait --load",
        ],
    ),
    ("url", &["get url"]),
    ("title", &["get title"]),
    ("text", &["get text"]),
    ("snapshot", &["snapshot -ic"]),
    (
        "snapshot_refs",
        &["snapshot --scope", "snapshot --diff", "find"],
    ),
    (
        "screenshot",
        &["screenshot", "screenshot --format", "screenshot --quality"],
    ),
    ("press_modifiers", &["press <Modifier+Key>"]),
    ("value", &["get value", "save-secret"]),
    ("attr", &["get attr"]),
    ("html", &["get html"]),
    ("downloads", &["downloads"]),
    ("screenshot_full", &["screenshot --full"]),
    ("screenshot_element", &["screenshot --element"]),
    ("screenshot_annotated", &["screenshot --annotate"]),
    ("runtime_console", &["runtime console"]),
    ("runtime_exceptions", &["runtime exceptions"]),
    ("failed_requests", &["failed-requests"]),
    ("enpass_fill", &["enpass-fill"]),
    ("enpass_second_step", &["enpass-second-step"]),
    ("dialog", &["dialog", "dialog show"]),
    (
        "dialog_reply",
        &["dialog accept", "dialog dismiss", "dialog answer"],
    ),
];

fn daemon_commands(advertised: &[String], allow_eval: bool) -> BTreeSet<&'static str> {
    let available: BTreeSet<_> = advertised.iter().map(String::as_str).collect();
    let mut commands = BTreeSet::from(["wait <ms>"]);
    for &(operation, names) in DAEMON_COMMANDS {
        if available.contains(operation) {
            commands.extend(names);
        }
    }
    for name in [
        "open", "back", "forward", "reload", "click", "type", "fill", "select", "check", "uncheck",
        "hover", "scroll", "press", "attach",
    ] {
        if available.contains(name) {
            commands.insert(name);
        }
    }
    if allow_eval && available.contains("eval") {
        commands.insert("eval");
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
