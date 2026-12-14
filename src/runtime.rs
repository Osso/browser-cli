use std::io::{self, Write};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use tokio::time::{Duration, Instant, timeout};

use crate::cdp;

pub async fn cmd_runtime(
    config: &cdp::BrowserConfig,
    action: &crate::RuntimeCommand,
    json: bool,
) -> Result<()> {
    let (kind, reload, wait_ms) = match action {
        crate::RuntimeCommand::Console { reload, wait_ms } => ("console", *reload, *wait_ms),
        crate::RuntimeCommand::Exceptions { reload, wait_ms } => ("exceptions", *reload, *wait_ms),
    };
    let events = collect_runtime_events(config, kind, reload, wait_ms).await?;
    print_runtime_events(kind, &events, json, io::stdout().lock())
}

pub(crate) fn print_daemon_events(kind: &str, result: &Value, json: bool) -> Result<()> {
    write_daemon_events(kind, result, json, io::stdout().lock())
}

fn write_daemon_events(kind: &str, result: &Value, json: bool, output: impl Write) -> Result<()> {
    let events = decode_daemon_events(kind, result)?;
    print_runtime_events(kind, &events, json, output)
}

fn decode_daemon_events(kind: &str, result: &Value) -> Result<Vec<Value>> {
    let text_field = match kind {
        "console" => "text",
        "exceptions" => "message",
        _ => bail!("Unknown daemon runtime event kind: {kind}"),
    };
    let encoded = result
        .as_str()
        .with_context(|| format!("Daemon runtime {kind} result must be a JSON-encoded string"))?;
    let events: Vec<Value> = serde_json::from_str(encoded)
        .with_context(|| format!("Daemon runtime {kind} result must encode a JSON array"))?;
    for (index, event) in events.iter().enumerate() {
        validate_daemon_event(kind, text_field, event)
            .with_context(|| format!("Invalid daemon runtime {kind} event at index {index}"))?;
    }
    Ok(events)
}

fn validate_daemon_event(kind: &str, text_field: &str, event: &Value) -> Result<()> {
    ensure!(event.is_object(), "Expected an object");
    ensure!(
        event.get(text_field).is_some_and(Value::is_string),
        "{text_field} must be a string"
    );
    if kind == "console" {
        let label = event.get("type").and_then(Value::as_str);
        ensure!(
            label.is_some_and(|label| !label.is_empty()),
            "type must be a nonempty string"
        );
    }
    ensure!(
        event.get("url").is_none_or(Value::is_string),
        "url must be a string"
    );
    for field in ["lineNumber", "columnNumber"] {
        ensure!(
            event
                .get(field)
                .is_none_or(|value| value.is_i64() || value.is_u64()),
            "{field} must be an integer"
        );
    }
    Ok(())
}

async fn collect_runtime_events(
    config: &cdp::BrowserConfig,
    kind: &str,
    reload: bool,
    wait_ms: u64,
) -> Result<Vec<Value>> {
    let mut cdp = cdp::connect_selected(config).await?;
    cdp.send("Runtime.enable", serde_json::json!({})).await?;
    if reload {
        cdp.send("Page.reload", serde_json::json!({})).await?;
    }

    let deadline = Instant::now() + Duration::from_millis(wait_ms);
    let mut events = Vec::new();
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let Some(message) = timeout(remaining, cdp.recv()).await.unwrap_or(Ok(None))? else {
            break;
        };
        if let Some(event) = format_runtime_event(kind, &message) {
            events.push(event);
        }
    }
    Ok(events)
}

pub(crate) fn format_runtime_event(kind: &str, message: &Value) -> Option<Value> {
    let method = message.get("method")?.as_str()?;
    let params = message.get("params")?;
    match (kind, method) {
        ("console", "Runtime.consoleAPICalled") => Some(format_console_event(params)),
        ("exceptions", "Runtime.exceptionThrown") => Some(format_exception_event(params)),
        _ => None,
    }
}

fn format_console_event(params: &Value) -> Value {
    let args = params
        .get("args")
        .and_then(Value::as_array)
        .map(|args| args.iter().map(remote_object_text).collect::<Vec<_>>())
        .unwrap_or_default();
    let mut event = serde_json::json!({
        "type": params.get("type").and_then(Value::as_str).unwrap_or("log"),
        "text": args.join(" "),
        "args": args,
    });
    add_stack_location(&mut event, params);
    event
}

fn format_exception_event(params: &Value) -> Value {
    let details = params.get("exceptionDetails").unwrap_or(params);
    let exception = details.get("exception").unwrap_or(&Value::Null);
    let mut event = serde_json::json!({
        "text": details.get("text").and_then(Value::as_str).unwrap_or("exception"),
        "message": remote_object_text(exception),
        "url": details.get("url").and_then(Value::as_str).unwrap_or(""),
        "lineNumber": details.get("lineNumber").and_then(Value::as_i64).unwrap_or(0),
        "columnNumber": details.get("columnNumber").and_then(Value::as_i64).unwrap_or(0),
    });
    add_stack_location(&mut event, details);
    event
}

fn remote_object_text(value: &Value) -> String {
    if let Some(text) = value.get("value").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(value) = value.get("value") {
        return value.to_string();
    }
    if let Some(text) = value.get("description").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(text) = value.get("unserializableValue").and_then(Value::as_str) {
        return text.to_string();
    }
    String::new()
}

fn add_stack_location(event: &mut Value, params: &Value) {
    let Some(frame) = params
        .get("stackTrace")
        .and_then(|trace| trace.get("callFrames"))
        .and_then(Value::as_array)
        .and_then(|frames| frames.first())
    else {
        return;
    };
    event["url"] = frame
        .get("url")
        .cloned()
        .unwrap_or(Value::String(String::new()));
    event["lineNumber"] = frame
        .get("lineNumber")
        .cloned()
        .unwrap_or(Value::Number(0.into()));
    event["columnNumber"] = frame
        .get("columnNumber")
        .cloned()
        .unwrap_or(Value::Number(0.into()));
}

fn print_runtime_events(
    kind: &str,
    events: &[Value],
    json: bool,
    mut output: impl Write,
) -> Result<()> {
    if json {
        writeln!(output, "{}", serde_json::to_string_pretty(events)?)?;
        return Ok(());
    }
    for event in events {
        let (label, text) = if kind == "console" {
            let label = event.get("type").and_then(Value::as_str).unwrap_or(kind);
            (label, event.get("text"))
        } else {
            (kind, event.get("message"))
        };
        let text = text.and_then(Value::as_str).unwrap_or("");
        writeln!(output, "[{label}] {text}")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{format_runtime_event, print_runtime_events, write_daemon_events};
    use serde_json::{Value, json};

    #[test]
    fn daemon_console_outputs_ordered_events_in_text_and_json() {
        let events = json!([
            {"type":"error", "text":"page error: \"failed\"", "url":"app.js", "lineNumber":10},
            {"type":"log", "text":""}
        ]);

        assert_daemon_output(
            "console",
            &events,
            "[error] page error: \"failed\"\n[log] \n",
        );
    }

    #[test]
    fn daemon_exceptions_output_messages_with_optional_locations() {
        let events = json!([
            {"message":"ReferenceError: missing", "url":"app.js", "lineNumber":4, "columnNumber":2},
            {"message":"Unhandled exception"}
        ]);

        assert_daemon_output(
            "exceptions",
            &events,
            "[exceptions] ReferenceError: missing\n[exceptions] Unhandled exception\n",
        );
    }

    fn assert_daemon_output(kind: &str, events: &Value, expected_text: &str) {
        let result = json!(events.to_string());
        let mut text = Vec::new();
        write_daemon_events(kind, &result, false, &mut text).unwrap();
        assert_eq!(text.as_slice(), expected_text.as_bytes());

        let mut json = Vec::new();
        write_daemon_events(kind, &result, true, &mut json).unwrap();
        let printed: Value = serde_json::from_slice(&json).unwrap();
        assert_eq!(&printed, events);
    }

    #[test]
    fn daemon_empty_results_print_an_empty_array_or_no_text() {
        for kind in ["console", "exceptions"] {
            assert_daemon_output(kind, &json!([]), "");
        }
    }

    #[test]
    fn daemon_rejects_malformed_results_before_writing_output() {
        let cases = [
            ("console", json!([]), "JSON-encoded string"),
            ("console", json!("[{"), "JSON array"),
            (
                "console",
                json!(r#"{"type":"log","text":"ok"}"#),
                "JSON array",
            ),
            ("console", json!("[null]"), "Expected an object"),
            ("console", json!(r#"[{"text":"ok"}]"#), "type"),
            ("console", json!(r#"[{"type":"","text":"ok"}]"#), "type"),
            ("console", json!(r#"[{"type":1,"text":"ok"}]"#), "type"),
            ("console", json!(r#"[{"type":"log"}]"#), "text"),
            ("console", json!(r#"[{"type":"log","text":false}]"#), "text"),
            (
                "exceptions",
                json!(r#"[{"text":"not a message"}]"#),
                "message",
            ),
            ("exceptions", json!(r#"[{"message":7}]"#), "message"),
            (
                "exceptions",
                json!(r#"[{"message":"one"},{"message":"two","url":null}]"#),
                "url",
            ),
            (
                "exceptions",
                json!(r#"[{"message":"ok","lineNumber":1.5}]"#),
                "lineNumber",
            ),
            (
                "exceptions",
                json!(r#"[{"message":"ok","columnNumber":"2"}]"#),
                "columnNumber",
            ),
        ];
        for (kind, result, expected_error) in cases {
            for json in [false, true] {
                let mut output = Vec::new();
                let error = write_daemon_events(kind, &result, json, &mut output).unwrap_err();
                assert!(format!("{error:#}").contains(expected_error), "{error:#}");
                assert!(output.is_empty(), "wrote output for {result}");
            }
        }
    }

    #[test]
    fn formats_console_api_events() {
        let message = json!({
            "method": "Runtime.consoleAPICalled",
            "params": {
                "type": "error",
                "args": [
                    { "type": "string", "value": "failed" },
                    { "type": "number", "value": 42 }
                ],
                "stackTrace": {
                    "callFrames": [{
                        "url": "https://example.com/app.js",
                        "lineNumber": 10,
                        "columnNumber": 4
                    }]
                }
            }
        });

        let event = format_runtime_event("console", &message).expect("console event");

        assert_eq!(
            event,
            json!({
                "type": "error",
                "text": "failed 42",
                "args": ["failed", "42"],
                "url": "https://example.com/app.js",
                "lineNumber": 10,
                "columnNumber": 4
            })
        );
        let mut text = Vec::new();
        print_runtime_events("console", &[event], false, &mut text).unwrap();
        assert_eq!(text.as_slice(), b"[error] failed 42\n");
    }

    #[test]
    fn formats_runtime_exception_events() {
        let message = json!({
            "method": "Runtime.exceptionThrown",
            "params": {
                "exceptionDetails": {
                    "text": "Uncaught",
                    "url": "https://example.com/app.js",
                    "lineNumber": 20,
                    "columnNumber": 8,
                    "exception": {
                        "type": "object",
                        "description": "Error: boom"
                    }
                }
            }
        });

        let event = format_runtime_event("exceptions", &message).expect("exception event");

        assert_eq!(
            event,
            json!({
                "text": "Uncaught",
                "message": "Error: boom",
                "url": "https://example.com/app.js",
                "lineNumber": 20,
                "columnNumber": 8
            })
        );
        let mut text = Vec::new();
        print_runtime_events("exceptions", &[event], false, &mut text).unwrap();
        assert_eq!(text.as_slice(), b"[exceptions] Error: boom\n");
    }

    #[test]
    fn ignores_unrequested_runtime_events() {
        let message = json!({
            "method": "Runtime.consoleAPICalled",
            "params": { "type": "log", "args": [] }
        });

        assert_eq!(format_runtime_event("exceptions", &message), None);
    }
}
