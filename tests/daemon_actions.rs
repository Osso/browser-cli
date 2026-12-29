use serde_json::{Value, json};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::{Child, Command};
use tokio::time::timeout;

const BACKENDS: [(&str, &str); 2] = [("browser", "browser"), ("agent", "browser-agent")];
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(8);
static NEXT_RUNTIME_ID: AtomicUsize = AtomicUsize::new(0);
const STAND_IN_TOKEN: &str = "pcap1.stand-in-payload.stand-in-signature";

/// PATH with the stand-in `pi` signer first, so no test reaches the real pi server.
fn stand_in_signer_path() -> String {
    format!(
        "{}/tests/bin:{}",
        env!("CARGO_MANIFEST_DIR"),
        std::env::var("PATH").unwrap_or_default()
    )
}

struct FakeDaemon {
    backend: &'static str,
    runtime: PathBuf,
    listener: UnixListener,
}

impl FakeDaemon {
    fn bind(backend: &'static str, socket_dir: &str) -> Self {
        let id = NEXT_RUNTIME_ID.fetch_add(1, Ordering::Relaxed);
        let runtime = std::env::temp_dir().join(format!("bcli-{}-{id}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        let socket_dir = runtime.join(socket_dir);
        fs::create_dir(&socket_dir).unwrap();
        let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
        Self {
            backend,
            runtime,
            listener,
        }
    }

    async fn exchange(&self, args: &[&str], request: Value, response: Value) -> Output {
        self.exchange_sequence(args, &[(request, response)]).await
    }

    fn spawn(&self, args: &[&str]) -> Child {
        Command::new(env!("CARGO_BIN_EXE_browser-cli"))
            .args(["--browser", self.backend, "--tab", "9"])
            .args(args)
            .env("HOME", &self.runtime)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("PATH", stand_in_signer_path())
            .env_remove("BROWSER_CLI_BROWSER")
            .env_remove("BROWSER_CLI_SESSION")
            .env_remove("BROWSER_CLI_TAB")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap()
    }

    async fn exchange_sequence(&self, args: &[&str], exchanges: &[(Value, Value)]) -> Output {
        let output = self.spawn(args).wait_with_output();
        tokio::pin!(output);
        timeout(EXCHANGE_TIMEOUT, async {
            for (request, response) in exchanges {
                tokio::select! {
                    biased;
                    () = self.reply(request, response) => {},
                    early = &mut output => panic!(
                        "{} {args:?} exited before request {request}: {:?}",
                        self.backend,
                        early.unwrap()
                    ),
                }
            }
            tokio::select! {
                biased;
                incoming = self.listener.accept() => {
                    drop(incoming.unwrap());
                    panic!("{} {args:?} made an unexpected extra request", self.backend);
                }
                result = output => result.unwrap(),
            }
        })
        .await
        .unwrap_or_else(|_| panic!("{} {args:?} socket exchange timed out", self.backend))
    }

    async fn reply(&self, expected: &Value, response: &Value) {
        let (stream, _) = self.listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert!(
            line.ends_with('\n'),
            "unterminated daemon request: {line:?}"
        );
        let mut request: Value = serde_json::from_str(&line).unwrap();
        let argument = request["argument"].as_str().expect("wire argument is text");
        if expected["argument"].is_object() {
            request["argument"] = serde_json::from_str(argument).expect("argument is JSON text");
        }
        let token = request.as_object_mut().unwrap().remove("capability");
        assert_eq!(token, Some(STAND_IN_TOKEN.into()), "unsigned request");
        assert_eq!(&request, expected, "{} daemon request", self.backend);
        let response_line = format!("{response}\n");
        reader
            .get_mut()
            .write_all(response_line.as_bytes())
            .await
            .unwrap();
    }
}

impl Drop for FakeDaemon {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.runtime) {
            eprintln!("Cannot remove {}: {error}", self.runtime.display());
        }
    }
}

fn parse_stdout_json(output: Output) -> Value {
    assert!(output.status.success(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[tokio::test]
async fn daemon_actions_forward_targets_and_print_text_results() {
    let cases: &[(&[&str], &str, Value, &str)] = &[
        (
            &["select", "@e1", "val"],
            "select",
            json!({"target": "@e1", "value": "val"}),
            "✓ Selected",
        ),
        (&["check", "@e1"], "check", json!("@e1"), "✓ Checked"),
        (&["uncheck", "@e1"], "uncheck", json!("@e1"), "✓ Unchecked"),
        (&["hover", "@e1"], "hover", json!("@e1"), "✓ Hovered"),
        (
            &["hover", "--direct", "@e1"],
            "hover_direct",
            json!("@e1"),
            "✓ Hovered",
        ),
        (
            &["scroll", "down", "300"],
            "scroll",
            json!({"target": "", "x": 0, "y": 300}),
            "✓ Scrolled",
        ),
        (
            &["press", "Control+a"],
            "press",
            json!("Control+a"),
            "✓ Pressed",
        ),
        (&["get", "value", "#a"], "value", json!("#a"), "Atlas"),
        (&["get", "html", "#a"], "html", json!("#a"), "<b>Atlas</b>"),
        (&["close"], "close", json!(""), "✓ Closed"),
        (&["tabs", "close"], "close", json!(""), "✓ Closed"),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for (args, command, argument, result) in cases {
            let request = json!({"tab": 9, "command": command, "argument": argument});
            let response = json!({"ok": true, "result": result});
            let output = daemon.exchange(args, request, response).await;
            assert!(output.status.success(), "{backend} {args:?}: {output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.trim_end(), *result, "{backend} {args:?}");
        }
    }
}

#[tokio::test]
async fn daemon_element_annotated_and_full_screenshots_keep_the_supplied_png() {
    use base64::Engine;
    let mut cursor = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(12, 7)
        .write_to(&mut cursor, image::ImageFormat::Png)
        .unwrap();
    let png = cursor.into_inner();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
    for (backend, directory) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, directory);
        let path = daemon.runtime.join("test.png");
        for (flags, command, argument) in [
            (vec!["--element", "@a"], "screenshot_element", "@a"),
            (vec!["--annotate"], "screenshot_annotated", ""),
            (vec!["--full"], "screenshot_full", ""),
        ] {
            let mut args = vec!["screenshot", "--format", "png", path.to_str().unwrap()];
            args.extend(flags);
            let output = daemon
                .exchange(
                    &args,
                    json!({"tab":9,"command":command,"argument":argument}),
                    json!({"ok":true,"result":encoded}),
                )
                .await;
            assert!(output.status.success(), "{output:?}");
            assert_eq!(fs::read(&path).unwrap(), png);
            fs::remove_file(&path).unwrap();
        }
    }
}

fn capabilities_exchange(operations: &[&str]) -> (Value, Value) {
    (
        json!({"tab": 0, "command": "capabilities", "argument": ""}),
        json!({"ok": true, "result": json!(operations).to_string()}),
    )
}

#[tokio::test]
async fn daemon_snapshot_decodes_scoped_diff_as_json() {
    let args = ["--json", "snapshot", "-ic", "--scope", "#a", "--diff"];
    let rows = json!([{"ref": "@a", "label": "Save", "role": "button"}]);
    let request =
        json!({"tab": 9, "command": "snapshot", "argument": {"scope": "#a", "diff": true}});
    let response = json!({"ok": true, "result": rows.to_string()});
    let exchanges = [
        capabilities_exchange(&["snapshot", "snapshot_refs"]),
        (request, response),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let output = daemon.exchange_sequence(&args, &exchanges).await;
        assert_eq!(parse_stdout_json(output), rows, "{backend} snapshot");
    }
}

#[tokio::test]
async fn daemon_find_keeps_the_snapshot_diff_baseline() {
    let request = json!({
        "tab": 9,
        "command": "snapshot",
        "argument": {"scope": null, "diff": false, "baseline": false}
    });
    let exchanges = [
        capabilities_exchange(&["snapshot", "snapshot_refs"]),
        (request, json!({"ok": true, "result": "[]"})),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let output = daemon
            .exchange_sequence(&["--json", "find", "Save"], &exchanges)
            .await;
        assert_eq!(parse_stdout_json(output), json!([]), "{backend}");
    }
}

#[tokio::test]
async fn daemon_scoped_snapshot_diff_and_find_require_snapshot_refs() {
    let cases: &[&[&str]] = &[
        &["snapshot", "-ic", "--scope", "#a"],
        &["snapshot", "-ic", "--diff"],
        &["find", "Save"],
    ];
    let exchanges = [capabilities_exchange(&["snapshot"])];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for args in cases {
            let output = daemon.exchange_sequence(args, &exchanges).await;
            assert!(!output.status.success(), "{backend} {args:?}: {output:?}");
            assert!(output.stdout.is_empty(), "{backend} {args:?}: {output:?}");
            let stderr = std::str::from_utf8(&output.stderr).unwrap();
            assert!(
                stderr.contains("snapshot_refs"),
                "{backend} {args:?}: {stderr}"
            );
        }
    }
}

#[tokio::test]
async fn daemon_capabilities_use_tab_zero_and_report_supported_commands() {
    let args = ["--json", "capabilities"];
    let advertised = json!([
        "open",
        "snapshot",
        "click",
        "wait_state",
        "close",
        "runtime_console"
    ]);
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let request = json!({"tab": 0, "command": "capabilities", "argument": ""});
        let response = json!({"ok": true, "result": advertised.to_string()});
        let output = daemon.exchange(&args, request, response).await;
        let capabilities = parse_stdout_json(output);
        assert_eq!(capabilities["backend"], backend);
        let commands = capabilities["commands"].as_array().unwrap();
        assert!(commands.contains(&json!("click")), "{capabilities}");
        assert!(!commands.contains(&json!("attach")), "{capabilities}");
        assert!(!commands.contains(&json!("find")), "{capabilities}");
        assert!(!commands.contains(&json!("dialog")), "{capabilities}");
        let request = json!({"tab":0,"command":"capabilities","argument":""});
        let operations = json!([
            "snapshot",
            "snapshot_refs",
            "attach",
            "failed_requests",
            "dialog",
            "dialog_reply"
        ]);
        let response = json!({"ok":true,"result":operations.to_string()});
        let updated = parse_stdout_json(daemon.exchange(&args, request, response).await);
        let commands = updated["commands"].as_array().unwrap();
        for name in [
            "find",
            "snapshot --diff",
            "attach",
            "failed-requests",
            "dialog",
            "dialog show",
            "dialog accept",
            "dialog dismiss",
            "dialog answer",
        ] {
            assert!(commands.contains(&json!(name)), "{updated}");
        }
    }
}

#[tokio::test]
async fn daemon_failures_preserve_http_and_transport_categories() {
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let request = json!({"tab":9,"command":"failed_requests","argument":""});
        let rows = json!([{"url":"https://example.test/missing","method":"GET","status":404,"error":null},{"url":"https://example.test/down","method":"GET","status":null,"error":"network"}]);
        let response = json!({"ok":true,"result":rows.to_string()});
        let output = daemon
            .exchange(&["--json", "failed-requests"], request, response)
            .await;
        assert_eq!(parse_stdout_json(output), rows);
    }
}

const DIALOG_ID: &str = "5f0c2a4e-8b1d-4c3a-9e7f-2d6b1a0c9e11";

/// `--tab` carries no instance, so dialog requests first read it from the signed tab list.
fn tab_instance_exchange() -> (Value, Value) {
    let tabs =
        json!([{"id":9,"title":"T","url":"https://example.test/","loaded":true,"instance":"i1"}]);
    (
        json!({"tab": 0, "command": "list", "argument": ""}),
        json!({"ok": true, "result": tabs.to_string()}),
    )
}

fn dialog_exchanges(command: &str, argument: &str, response: Value) -> [(Value, Value); 2] {
    [
        tab_instance_exchange(),
        (
            json!({"tab": 9, "instance": "i1", "command": command, "argument": argument}),
            response,
        ),
    ]
}

#[tokio::test]
async fn daemon_dialog_show_prints_the_open_dialog_or_null() {
    // Contract field order; the CLI prints the object in this order.
    let open = format!(
        r#"{{"id":"{DIALOG_ID}","type":"prompt","text":"Name?","origin":"https://example.test"}}"#
    );
    let cases: &[(&[&str], String, &str)] = &[
        (&["--json", "dialog"], "null".into(), "null"),
        (&["dialog", "show"], "null".into(), "No open dialog"),
        (&["--json", "dialog", "show"], open.clone(), &open),
        (
            &["dialog"],
            open.clone(),
            &format!("prompt {DIALOG_ID} https://example.test\nName?"),
        ),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for (args, result, expected) in cases {
            let exchanges = dialog_exchanges("dialog", "", json!({"ok": true, "result": result}));
            let output = daemon.exchange_sequence(args, &exchanges).await;
            assert!(output.status.success(), "{backend} {args:?}: {output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.trim_end(), *expected, "{backend} {args:?}");
        }
    }
}

#[tokio::test]
async fn daemon_dialog_replies_send_compact_json_and_require_ok() {
    let id = DIALOG_ID;
    let cases: &[(&[&str], String, &str)] = &[
        (
            &["dialog", "accept", id],
            format!(r#"{{"id":"{id}","action":"accept"}}"#),
            "✓ Dialog accepted",
        ),
        (
            &["dialog", "dismiss", id],
            format!(r#"{{"id":"{id}","action":"dismiss"}}"#),
            "✓ Dialog dismissed",
        ),
        (
            &["dialog", "answer", id, "-a \"b\""],
            format!(r#"{{"id":"{id}","action":"answer","text":"-a \"b\""}}"#),
            "✓ Dialog answered",
        ),
        (
            &["dialog", "answer", id, ""],
            format!(r#"{{"id":"{id}","action":"answer","text":""}}"#),
            "✓ Dialog answered",
        ),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for (args, argument, expected) in cases {
            let ok = json!({"ok": true, "result": "ok"});
            let exchanges = dialog_exchanges("dialog_reply", argument, ok);
            let output = daemon.exchange_sequence(args, &exchanges).await;
            assert!(output.status.success(), "{backend} {args:?}: {output:?}");
            let stdout = String::from_utf8(output.stdout).unwrap();
            assert_eq!(stdout.trim_end(), *expected, "{backend} {args:?}");
        }
        let argument = format!(r#"{{"id":"{id}","action":"accept"}}"#);
        let unconfirmed = json!({"ok": true, "result": "done"});
        let exchanges = dialog_exchanges("dialog_reply", &argument, unconfirmed);
        let output = daemon
            .exchange_sequence(&["dialog", "accept", id], &exchanges)
            .await;
        assert!(!output.status.success(), "{backend} {output:?}");
        assert!(output.stdout.is_empty(), "{backend} {output:?}");
    }
}

#[tokio::test]
async fn daemon_dialog_reply_relays_a_stale_id_once_without_retry() {
    let argument = format!(r#"{{"id":"{DIALOG_ID}","action":"dismiss"}}"#);
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let stale = json!({"ok": false, "error": "stale dialog"});
        let exchanges = dialog_exchanges("dialog_reply", &argument, stale);
        let output = daemon
            .exchange_sequence(&["dialog", "dismiss", DIALOG_ID], &exchanges)
            .await;
        assert!(!output.status.success(), "{backend} {output:?}");
        assert!(output.stdout.is_empty(), "{backend} {output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Error: Browser dialog_reply: stale dialog\n",
            "{backend}"
        );
    }
}

#[tokio::test]
async fn daemon_click_relays_the_daemon_rule_verbatim() {
    let args = ["click", "@e1"];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for error in ["obstructed", "capability nonce already used"] {
            let request = json!({"tab": 9, "command": "click", "argument": "@e1"});
            let response = json!({"ok": false, "error": error});
            let output = daemon.exchange(&args, request, response).await;
            assert!(!output.status.success(), "{backend} {output:?}");
            assert!(output.stdout.is_empty(), "{backend} {output:?}");
            assert_eq!(
                String::from_utf8(output.stderr).unwrap(),
                format!("Error: Browser click: {error}\n"),
                "{backend}"
            );
        }
    }
}

async fn assert_stdout(
    daemon: &FakeDaemon,
    args: &[&str],
    request: Value,
    result: &str,
    out: &str,
) {
    let response = json!({"ok": true, "result": result});
    let output = daemon.exchange(args, request, response).await;
    assert!(output.status.success(), "{args:?}: {output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), out, "{args:?}");
}

#[tokio::test]
async fn daemon_click_reports_the_tabs_it_opened() {
    let popup = json!({
        "id": 12, "title": "Popped", "url": "https://example.test/pop",
        "loaded": true, "instance": "i1", "opener": 9
    });
    let opened = json!({"opened": [popup]}).to_string();
    let request = json!({"tab": 9, "command": "click", "argument": "#pop"});
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let click = ["click", "#pop"];
        let none = r#"{"opened":[]}"#;
        assert_stdout(&daemon, &click, request.clone(), none, "✓ Clicked\n").await;
        let text = "✓ Clicked\nOpened tab [12] Popped - https://example.test/pop\n";
        assert_stdout(&daemon, &click, request.clone(), &opened, text).await;
        let direct = json!({"tab": 9, "command": "click_direct", "argument": "#pop"});
        let args = ["click", "--direct", "#pop"];
        assert_stdout(&daemon, &args, direct, &opened, text).await;
        let args = ["--json", "click", "#pop"];
        let response = json!({"ok": true, "result": opened});
        let output = daemon.exchange(&args, request.clone(), response).await;
        assert_eq!(parse_stdout_json(output), json!({"opened": [popup]}));
    }
}

#[tokio::test]
async fn daemon_tab_list_shows_the_opener() {
    let row = |id: u64, opener: Value| {
        json!({"id": id, "title": "T", "url": "https://example.test/", "loaded": true,
            "instance": "i1", "opener": opener})
    };
    let rows = json!([row(9, Value::Null), row(12, json!(9))]).to_string();
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let request = json!({"tab": 0, "command": "list", "argument": ""});
        let response = json!({"ok": true, "result": rows});
        let output = daemon
            .exchange(&["--json", "tabs", "list"], request, response)
            .await;
        let tabs = parse_stdout_json(output);
        assert_eq!(tabs[0].get("opener"), None, "{tabs}");
        assert_eq!(tabs[1]["opener"], "9", "{tabs}");
    }
}

#[tokio::test]
async fn daemon_attribute_distinguishes_absent_from_empty_as_json() {
    let request = json!({"tab": 9, "command": "attr", "argument": r##"["#a","href"]"##});
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for (result, text, as_json) in [
            (r#""/pop""#, "/pop\n", "\"/pop\"\n"),
            (r#""""#, "\n", "\"\"\n"),
            ("null", "\n", "null\n"),
        ] {
            let args = ["get", "attr", "#a", "href"];
            assert_stdout(&daemon, &args, request.clone(), result, text).await;
            let args = ["--json", "get", "attr", "#a", "href"];
            assert_stdout(&daemon, &args, request.clone(), result, as_json).await;
        }
    }
}

fn download(state: &str, bytes: u64, error: Value) -> Value {
    json!({"id": "d1", "url": "https://example.test/file.bin", "path": "/home/u/Downloads/file.bin",
        "state": state, "bytes": bytes, "error": error})
}

fn downloads_exchange(rows: Value) -> (Value, Value) {
    (
        json!({"tab": 9, "command": "downloads", "argument": ""}),
        json!({"ok": true, "result": rows.to_string()}),
    )
}

#[tokio::test]
async fn daemon_downloads_wait_polls_until_the_file_is_complete() {
    let finished = json!([download("finished", 3, Value::Null)]);
    let exchanges = [
        downloads_exchange(json!([])),
        downloads_exchange(json!([download("in_progress", 1, Value::Null)])),
        downloads_exchange(finished.clone()),
    ];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let output = daemon
            .exchange_sequence(&["--json", "downloads", "--wait"], &exchanges)
            .await;
        assert_eq!(parse_stdout_json(output), finished, "{backend}");
        let output = daemon
            .exchange_sequence(&["downloads"], &exchanges[..1])
            .await;
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "No downloads\n",
            "{backend}"
        );
        // Browser knows no path until WebKit asks for a destination.
        let mut starting = download("in_progress", 0, Value::Null);
        starting["path"] = json!("");
        let output = daemon
            .exchange_sequence(&["downloads"], &[downloads_exchange(json!([starting]))])
            .await;
        assert_eq!(
            String::from_utf8(output.stdout).unwrap(),
            "… [d1] starting from https://example.test/file.bin\n",
            "{backend}"
        );
    }
}

#[tokio::test]
async fn daemon_downloads_wait_fails_for_a_failed_download() {
    let exchanges = [downloads_exchange(json!([download(
        "failed",
        1,
        json!("disk full")
    )]))];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let output = daemon
            .exchange_sequence(&["downloads", "--wait"], &exchanges)
            .await;
        assert_eq!(output.status.code(), Some(1), "{backend}: {output:?}");
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Error: Download failed: disk full\n",
            "{backend}"
        );
    }
}

#[tokio::test]
async fn daemon_downloads_wait_after_ignores_the_older_download() {
    let old = download("finished", 3, Value::Null);
    let mut new = old.clone();
    new["id"] = json!("d2");
    let both = json!([old, new]);
    let exchanges = [
        downloads_exchange(json!([old])),
        downloads_exchange(both.clone()),
    ];
    let wait = |id| ["--json", "downloads", "--wait", "--after", id];
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let output = daemon.exchange_sequence(&wait("d1"), &exchanges).await;
        assert_eq!(parse_stdout_json(output), both, "{backend}");
        let output = daemon
            .exchange_sequence(&wait("gone"), &exchanges[..1])
            .await;
        assert_eq!(
            String::from_utf8(output.stderr).unwrap(),
            "Error: Unknown download gone\n",
            "{backend}"
        );
    }
}

#[tokio::test]
async fn daemon_text_values_can_start_with_a_hyphen() {
    let pair = r##"["#a","-2"]"##;
    let option = json!({"target": "#a", "value": "-2"});
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        for (command, argument, stdout) in [
            ("fill", json!(pair), "✓ fill\n"),
            ("type", json!(pair), "✓ type\n"),
            ("select", option.clone(), "✓ Selected\n"),
        ] {
            let request = json!({"tab": 9, "command": command, "argument": argument});
            let args = [command, "#a", "-2"];
            assert_stdout(&daemon, &args, request, "✓ Selected", stdout).await;
        }
    }
}

fn field_request(command: &str) -> Value {
    json!({"tab": 9, "command": command, "argument": "#key"})
}

#[tokio::test]
async fn save_secret_writes_a_private_file_and_never_prints_the_value() {
    const SECRET: &str = "synthetic-s\u{e9}cret-1";
    let not_a_field = json!({"ok": false, "error": "invalid argument"});
    let value = json!({"ok": true, "result": SECRET});
    let text = json!({"ok": true, "result": format!("  {SECRET}\n")});
    let reads = [
        vec![(field_request("value"), value)],
        vec![
            (field_request("value"), not_a_field),
            (field_request("text"), text),
        ],
    ];
    for (backend, socket_dir) in BACKENDS {
        for exchanges in &reads {
            let daemon = FakeDaemon::bind(backend, socket_dir);
            let file = daemon.runtime.join("key");
            let path = file.to_str().unwrap();
            let args = ["save-secret", "#key", "--output", path];

            let output = daemon.exchange_sequence(&args, exchanges).await;
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                String::from_utf8(output.stdout).unwrap(),
                format!("✓ Saved 18 characters to {path}\n")
            );
            assert!(output.stderr.is_empty());
            assert_eq!(fs::read_to_string(&file).unwrap(), SECRET);
            let mode = fs::metadata(&file).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);

            fs::write(&file, "earlier").unwrap();
            let refused = daemon.exchange_sequence(&args, exchanges).await;
            assert!(!refused.status.success());
            assert!(!format!("{refused:?}").contains("cret-1"), "value printed");
            assert_eq!(fs::read_to_string(&file).unwrap(), "earlier");
        }
    }
}

#[tokio::test]
async fn save_secret_leaves_no_file_without_one_readable_value() {
    let daemon = FakeDaemon::bind("agent", "browser-agent");
    let file = daemon.runtime.join("key");
    let args = ["save-secret", "#key", "--output", file.to_str().unwrap()];
    for (response, message) in [
        (
            json!({"ok": false, "error": "target not found"}),
            "Browser value: target not found",
        ),
        (
            json!({"ok": false, "error": "denied"}),
            "Browser value: denied",
        ),
        (json!({"ok": true, "result": " \n"}), "Target is empty"),
    ] {
        let output = daemon
            .exchange(&args, field_request("value"), response)
            .await;
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(message), "{stderr}");
        assert!(!file.exists());
    }
}

#[tokio::test]
async fn wait_continues_while_a_navigation_replaces_the_document() {
    for (backend, socket_dir) in BACKENDS {
        let daemon = FakeDaemon::bind(backend, socket_dir);
        let count = json!({"tab": 9, "command": "count", "argument": "#key"});
        let changed = json!({"ok": false, "error": "document changed"});
        let not_ready = json!({"ok": false, "error": "target document is not ready"});
        let found = json!({"ok": true, "result": "1"});
        let output = daemon
            .exchange_sequence(
                &["wait", "#key"],
                &[
                    (count.clone(), changed),
                    (count.clone(), not_ready),
                    (count, found),
                ],
            )
            .await;
        assert!(output.status.success(), "{output:?}");
    }
}

#[tokio::test]
async fn a_missing_socket_tells_a_stopped_browser_from_a_project_without_one() {
    let runtime = std::env::temp_dir().join(format!("bcli-stopped-{}", std::process::id()));
    fs::create_dir(&runtime).unwrap();
    let no_project = "/run/pi-agent-browser/bcli-test-no-such-project";
    for (directory, message) in [
        (
            no_project,
            "this project has no browser of its own. Pass `host`",
        ),
        (runtime.to_str().unwrap(), "the browser does not run now"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_browser-cli"))
            .args(["--browser", "agent", "capabilities"])
            .env("XDG_RUNTIME_DIR", directory)
            .env("PATH", stand_in_signer_path())
            .env_remove("BROWSER_CLI_BROWSER")
            .env_remove("BROWSER_CLI_SESSION")
            .env_remove("BROWSER_CLI_TAB")
            .output()
            .await
            .unwrap();
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        let expected = format!(
            "Failed to connect to browser socket {directory}/browser-agent/shared-tab.sock: {message}"
        );
        assert!(stderr.contains(&expected), "{stderr}");
    }
    fs::remove_dir(&runtime).unwrap();
}

fn refusal(reason: &str) -> Value {
    json!({"ok": false, "error": reason})
}

#[tokio::test]
async fn reads_repeat_while_a_navigation_replaces_the_document() {
    let reads: [(&[&str], &str, &str); 7] = [
        (&["get", "title"], "title", ""),
        (&["get", "url"], "url", ""),
        (&["get", "text"], "text", ""),
        (&["get", "html", "#key"], "html", "#key"),
        (&["get", "value", "#key"], "value", "#key"),
        (&["get", "count", "#key"], "count", "#key"),
        (&["snapshot", "-ic"], "snapshot", ""),
    ];
    for (backend, socket_dir) in BACKENDS {
        for (args, command, argument) in reads {
            let daemon = FakeDaemon::bind(backend, socket_dir);
            let request = json!({"tab": 9, "command": command, "argument": argument});
            let result = if command == "snapshot" { "[]" } else { "1" };
            let output = daemon
                .exchange_sequence(
                    args,
                    &[
                        (request.clone(), refusal("target document is not ready")),
                        (request.clone(), refusal("document changed")),
                        (request, json!({"ok": true, "result": result})),
                    ],
                )
                .await;
            assert!(output.status.success(), "{backend} {args:?}: {output:?}");
        }
    }
}

#[tokio::test]
async fn a_page_change_repeats_only_if_browser_did_nothing() {
    let daemon = FakeDaemon::bind("agent", "browser-agent");
    let request = json!({"tab": 9, "command": "press", "argument": "Enter"});
    let output = daemon
        .exchange_sequence(
            &["press", "Enter"],
            &[
                (request.clone(), refusal("target document is not ready")),
                (request, refusal("document changed")),
            ],
        )
        .await;
    assert!(!output.status.success());
    assert_eq!(output.stderr, b"Error: Browser press: document changed\n");
}

#[tokio::test]
async fn a_read_returns_the_last_error_after_the_retry_limit() {
    let daemon = FakeDaemon::bind("agent", "browser-agent");
    let request = json!({"tab": 9, "command": "title", "argument": ""});
    let not_ready = refusal("target document is not ready");
    let start = Instant::now();
    let output = daemon.spawn(&["get", "title"]).wait_with_output();
    tokio::pin!(output);
    let output = timeout(Duration::from_secs(25), async {
        loop {
            tokio::select! {
                output = &mut output => return output.unwrap(),
                () = daemon.reply(&request, &not_ready) => {}
            }
        }
    })
    .await
    .expect("the retries must end");
    assert!(start.elapsed() >= Duration::from_secs(15));
    assert!(!output.status.success());
    assert_eq!(
        output.stderr,
        b"Error: Browser title: target document is not ready\n"
    );
}

#[tokio::test]
async fn wait_stops_at_an_error_that_a_new_document_cannot_clear() {
    let daemon = FakeDaemon::bind("agent", "browser-agent");
    let output = daemon
        .exchange(
            &["wait", "#key"],
            json!({"tab": 9, "command": "count", "argument": "#key"}),
            json!({"ok": false, "error": "unknown tab"}),
        )
        .await;
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Browser count: unknown tab"), "{stderr}");
}
