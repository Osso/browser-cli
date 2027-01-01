use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const HEADER_END: &[u8] = b"\r\n\r\n";
type Reply = (&'static str, Value);
type CapturedRequest = (String, Value);

/// Reads one HTTP request; returns its path and JSON body (Null when empty).
async fn read_json_request(stream: &mut TcpStream) -> CapturedRequest {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !request.windows(4).any(|w| w == HEADER_END) {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(
            read > 0,
            "connection closed before the full request arrived"
        );
        request.extend_from_slice(&chunk[..read]);
    }
    let text = String::from_utf8_lossy(&request).into_owned();
    let request_line = text.lines().next().unwrap();
    let path = request_line.split_whitespace().nth(1).unwrap().to_owned();
    let header_end = request.windows(4).position(|w| w == HEADER_END).unwrap() + 4;
    let length = text
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length: ")
                .and_then(|n| n.trim().parse::<usize>().ok())
        })
        .unwrap_or(0);
    while request.len() < header_end + length {
        let read = stream.read(&mut chunk).await.unwrap();
        assert!(
            read > 0,
            "connection closed before the full request arrived"
        );
        request.extend_from_slice(&chunk[..read]);
    }
    let body = if length > 0 {
        serde_json::from_slice(&request[header_end..header_end + length]).unwrap()
    } else {
        Value::Null
    };
    (path, body)
}

async fn write_json_response(stream: &mut TcpStream, body: &Value) {
    let status = match body.pointer("/value/error").and_then(Value::as_str) {
        Some("invalid selector") => "400 Bad Request",
        Some("stale element reference" | "invalid session id") => "404 Not Found",
        Some(error) => panic!("no fixture status for {error}"),
        None => "200 OK",
    };
    let bytes = serde_json::to_vec(body).unwrap();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&bytes).await.unwrap();
}

async fn response(
    listener: TcpListener,
    replies: impl IntoIterator<Item = Reply>,
) -> Vec<CapturedRequest> {
    let mut requests = Vec::new();
    for (expected_path, body) in replies {
        let (mut stream, _) = listener.accept().await.unwrap();
        let (path, parsed) = read_json_request(&mut stream).await;
        assert!(
            path.ends_with(expected_path),
            "unexpected request path: {path}"
        );
        requests.push((path, parsed));
        write_json_response(&mut stream, &body).await;
    }
    requests
}

#[tokio::test]
async fn session_creation_passes_wpe_release_binary_and_automation_argument() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(response(
        listener,
        vec![("/session", json!({"value":{"sessionId":"wpe-1"}}))],
    ));
    let binary = Path::new("/opt/wpe/release-browser");
    assert_eq!(
        create_session(&format!("http://{addr}"), binary)
            .await
            .unwrap(),
        "wpe-1"
    );
    let requests = server.await.unwrap();
    assert_eq!(
        requests[0]
            .1
            .pointer("/capabilities/alwaysMatch/browserName"),
        Some(&json!("Browser"))
    );
    assert_eq!(
        requests[0]
            .1
            .pointer("/capabilities/alwaysMatch/wpe:browserOptions/binary"),
        Some(&json!(binary))
    );
    assert_eq!(
        requests[0]
            .1
            .pointer("/capabilities/alwaysMatch/wpe:browserOptions/args"),
        Some(&json!(["--automation"]))
    );
}

#[tokio::test]
async fn multiple_handles_require_and_switch_to_explicit_tab() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(response(
        listener,
        vec![
            ("/window/handles", json!({"value":["handle-a","handle-b"]})),
            ("/window", json!({"value":null})),
        ],
    ));
    let driver = Driver {
        client: reqwest::Client::new(),
        base: format!("http://{addr}"),
        session_id: "session-a".into(),
    };
    assert_eq!(
        driver.selected_window(Some("handle-b")).await.unwrap(),
        "handle-b"
    );
    let requests = server.await.unwrap();
    assert!(requests[1].0.ends_with("/window"));
    assert_eq!(requests[1].1, json!({"handle":"handle-b"}));
}

#[tokio::test]
async fn page_url_title_and_selected_element_text_use_w3c_getters() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(response(
        listener,
        vec![
            ("/url", json!({"value":"https://example.test"})),
            ("/title", json!({"value":"Example"})),
            (
                "/element",
                json!({"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}),
            ),
            ("/element/e1/text", json!({"value":"Visible text"})),
        ],
    ));
    let driver = Driver {
        client: reqwest::Client::new(),
        base: format!("http://{addr}"),
        session_id: "session-a".into(),
    };

    get(&driver, GetCommand::Url, false).await.unwrap();
    get(&driver, GetCommand::Title, false).await.unwrap();
    get(
        &driver,
        GetCommand::Text {
            selector: Some("main".into()),
        },
        false,
    )
    .await
    .unwrap();

    let requests = server.await.unwrap();
    assert!(requests[0].0.ends_with("/url"));
    assert!(requests[1].0.ends_with("/title"));
    assert_eq!(
        requests[2].1,
        json!({"using":"css selector","value":"main"})
    );
    assert!(requests[3].0.ends_with("/element/e1/text"));
}

#[tokio::test]
async fn handle_from_another_session_is_rejected_without_switching() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(response(
        listener,
        vec![("/window/handles", json!({"value":["owned"]}))],
    ));
    let driver = Driver {
        client: reqwest::Client::new(),
        base: format!("http://{addr}"),
        session_id: "session-a".into(),
    };
    let error = driver
        .selected_window(Some("other-session-handle"))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("not in this named session"));
    assert_eq!(server.await.unwrap().len(), 1);
}

#[tokio::test]
async fn an_ended_session_is_replaced_by_open_and_forgotten_by_other_commands() {
    let store = std::env::temp_dir().join(format!("browser-cli-wpe-ended-{}", std::process::id()));
    for create in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(&store, json!({"port":port,"session_id":"old"}).to_string()).unwrap();
        let mut replies = vec![(
            "/session/old/window/handles",
            json!({"value":{"error":"invalid session id","message":"gone"}}),
        )];
        if create {
            replies.extend([
                ("/session", json!({"value":{"sessionId":"new"}})),
                ("/session/new/window/handles", json!({"value":["a"]})),
                ("/session/new/window", json!({"value":null})),
            ]);
        }
        let server = tokio::spawn(response(listener, replies));
        let result = connect_stored(&store, port, "s", Path::new("/wpe"), None, create).await;
        server.await.unwrap();
        if create {
            assert_eq!(result.unwrap().session_id, "new");
            let record = std::fs::read_to_string(&store).unwrap();
            assert_eq!(validate_session_record(&record, port, "s").unwrap(), "new");
        } else {
            let error = result.err().unwrap().to_string();
            assert!(error.contains("has ended; run 'open <url>'"), "{error}");
            assert!(!store.exists());
        }
    }
}

#[test]
fn named_sessions_map_to_independent_store_files() {
    let root = Path::new("/state");
    let research = session_store_path_in(root, "research");
    let testing = session_store_path_in(root, "testing");
    assert_ne!(research, testing);
}

#[cfg(unix)]
#[test]
fn named_session_lock_serializes_concurrent_commands() {
    use std::{sync::mpsc, thread, time::Duration};

    let root = std::env::temp_dir().join(format!("browser-cli-wpe-lock-{}", std::process::id()));
    let path = root.join("session.lock");
    let first = SessionLock::acquire_path(&path).unwrap();
    let (sender, receiver) = mpsc::channel();
    let worker_path = path.clone();
    let worker = thread::spawn(move || {
        let _second = SessionLock::acquire_path(&worker_path).unwrap();
        sender.send(()).unwrap();
    });

    assert!(receiver.recv_timeout(Duration::from_millis(50)).is_err());
    drop(first);
    receiver.recv_timeout(Duration::from_secs(1)).unwrap();
    worker.join().unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn compact_snapshot_serialization_omits_pretty_whitespace() {
    let labels = json!([{"label":"Save"}]);
    assert_eq!(
        format_snapshot_labels(&labels, true).unwrap(),
        r#"[{"label":"Save"}]"#
    );
    assert!(
        format_snapshot_labels(&labels, false)
            .unwrap()
            .contains('\n')
    );
}

#[test]
fn named_session_refuses_a_different_driver_port() {
    let record = r#"{"port":4444,"session_id":"wpe-1"}"#;
    assert_eq!(
        validate_session_record(record, 4444, "research").unwrap(),
        "wpe-1"
    );
    let error = validate_session_record(record, 4445, "research").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("refusing to use it on port 4445")
    );
}

async fn start_action_driver(
    replies: impl IntoIterator<Item = Reply, IntoIter: Send> + Send + 'static,
) -> (Driver, tokio::task::JoinHandle<Vec<CapturedRequest>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let driver = Driver {
        client: reqwest::Client::new(),
        base: format!("http://{addr}"),
        session_id: "session-a".into(),
    };
    (driver, tokio::spawn(response(listener, replies)))
}

#[tokio::test]
async fn webdriver_broker_fill_selects_top_frame_and_sends_only_scope_and_session() {
    let (driver, server) = start_action_driver([("/frame", json!({"value":null}))]).await;
    let (socket, verify) = crate::broker::tests::expect_fill("browser:fixture", "session-a");
    let broker = crate::BrokerArgs {
        socket,
        scope: Some("browser:fixture".into()),
        current_origin: false,
        scope_config: None,
    };
    let command = Command::BrokerFill { broker };
    validate_command(&command).unwrap();
    dispatch(command, &driver, "fixture", false).await.unwrap();
    verify();
    assert_eq!(
        server.await.unwrap(),
        [("/session/session-a/frame".into(), json!({"id":null}))]
    );
}

#[tokio::test]
async fn webdriver_broker_refuses_insecure_current_origin_before_fill() {
    let (driver, server) = start_action_driver([
        ("/frame", json!({"value":null})),
        ("/url", json!({"value":"http://example.test/"})),
    ])
    .await;
    let path =
        crate::broker::tests::write_scope_config(r#"{"example.test":"browser:fixture"}"#, 0o600);
    let broker = crate::BrokerArgs {
        socket: path.with_extension("sock"),
        scope: None,
        current_origin: true,
        scope_config: Some(path.clone()),
    };
    let error = dispatch(Command::BrokerFill { broker }, &driver, "fixture", false)
        .await
        .unwrap_err();
    std::fs::remove_file(path).unwrap();
    assert!(
        error.to_string().contains("requires an HTTPS origin"),
        "{error}"
    );
    assert_eq!(server.await.unwrap().len(), 2);
}

#[tokio::test]
async fn webdriver_visible_wait_skips_hidden_matches_until_one_is_displayed() {
    use clap::Parser;
    let command = crate::Cli::try_parse_from(["browser-cli", "wait", "--visible", ".profile"])
        .unwrap()
        .command;
    validate_command(&command).unwrap();
    let (driver, server) = start_action_driver([
        ("/elements", json!({"value":[element_ref("hidden")]})),
        ("/element/hidden/displayed", json!({"value":false})),
        (
            "/elements",
            json!({"value":[element_ref("hidden"),element_ref("shown")]}),
        ),
        ("/element/hidden/displayed", json!({"value":false})),
        ("/element/shown/displayed", json!({"value":true})),
    ])
    .await;
    dispatch(command, &driver, "fixture", false).await.unwrap();
    let requests = server.await.unwrap();
    assert_eq!(
        requests[0].1,
        json!({"using":"css selector","value":".profile"})
    );
}

#[tokio::test]
async fn webdriver_monitor_preference_is_bound_to_the_bootstrap_page() {
    let (driver, server) = start_action_driver([
        ("/url", json!({"value":"https://example.test/favicon.ico"})),
        (
            "/url",
            json!({"value":"https://globalcomix.com/favicon.ico"}),
        ),
        ("/cookie", json!({"value":null})),
    ])
    .await;
    assert!(
        enable_web_next(&driver)
            .await
            .unwrap_err()
            .to_string()
            .contains("Open https://globalcomix.com/favicon.ico first")
    );
    dispatch(Command::GlobalcomixWebNext, &driver, "fixture", false)
        .await
        .unwrap();
    assert_eq!(
        server.await.unwrap()[2].1,
        json!({"cookie":{"name":"web_next","value":"1","path":"/"}})
    );
}

#[tokio::test]
async fn webdriver_monitor_captures_only_the_viewport() {
    use clap::Parser;
    let full = crate::Cli::try_parse_from(["browser-cli", "screenshot", "--full"])
        .unwrap()
        .command;
    assert!(validate_command(&full).is_err());
    let command = crate::Cli::try_parse_from(["browser-cli", "screenshot", "--format", "png"])
        .unwrap()
        .command;
    validate_command(&command).unwrap();
    let (driver, server) =
        start_action_driver([("/screenshot", json!({"value":"invalid!"}))]).await;
    let error = dispatch(command, &driver, "fixture", false)
        .await
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("Invalid base64 screenshot payload")
    );
    assert_eq!(server.await.unwrap().len(), 1);
}

fn element_ref(id: &str) -> Value {
    json!({(ELEMENT_KEY): id})
}

fn probe_replies(probe: Value) -> [Reply; 4] {
    [
        ("/elements", json!({"value": [element_ref("e1")]})),
        ("/element/e1/displayed", json!({"value": true})),
        ("/element/e1/enabled", json!({"value": true})),
        ("/execute/sync", json!({"value": probe})),
    ]
}

fn ready_probe(left: u32) -> Value {
    json!({"state": "ready", "bounds": [left, 20, 100, 40]})
}

fn stable_element_replies() -> impl Iterator<Item = Reply> {
    [ready_probe(10), ready_probe(10)]
        .into_iter()
        .flat_map(probe_replies)
}

#[tokio::test]
async fn navigation_and_element_actions_use_w3c_endpoints() {
    let mut replies = vec![("/url", json!({"value": null}))];
    replies.extend(stable_element_replies());
    replies.extend([
        ("/element/e1/clear", json!({"value": null})),
        ("/element/e1/value", json!({"value": null})),
    ]);
    replies.extend(stable_element_replies());
    replies.push(("/element/e1/value", json!({"value": null})));
    replies.extend(stable_element_replies());
    replies.extend([
        ("/element/e1/click", json!({"value": null})),
        ("/element/active", json!({"value": element_ref("e1")})),
        ("/element/e1/value", json!({"value": null})),
    ]);
    let (driver, server) = start_action_driver(replies).await;

    driver.navigate("https://example.test").await.unwrap();
    send_text(&driver, "#email", "reader@example.test", true)
        .await
        .unwrap();
    send_text(&driver, "#email", "!", false).await.unwrap();
    click_element(&driver, "button[type=submit]").await.unwrap();
    press_key(&driver, "Enter").await.unwrap();

    let requests = server.await.unwrap();
    assert_eq!(requests[0].1, json!({"url":"https://example.test"}));
    let selectors: Vec<_> = requests
        .iter()
        .filter(|(path, _)| path.ends_with("/elements"))
        .map(|(_, body)| body.clone())
        .collect();
    let email = json!({"using":"css selector", "value":"#email"});
    let submit = json!({"using":"css selector", "value":"button[type=submit]"});
    assert_eq!(
        selectors,
        [
            email.clone(),
            email.clone(),
            email.clone(),
            email,
            submit.clone(),
            submit
        ]
    );
    let probe_args: Vec<_> = requests
        .iter()
        .filter(|(path, _)| path.ends_with("/execute/sync"))
        .map(|(_, body)| body["args"].clone())
        .collect();
    let text = json!([element_ref("e1"), true]);
    let click = json!([element_ref("e1"), false]);
    assert_eq!(
        probe_args,
        [
            text.clone(),
            text.clone(),
            text.clone(),
            text,
            click.clone(),
            click
        ]
    );
    let typed: Vec<_> = requests
        .iter()
        .filter(|(path, _)| path.ends_with("/value"))
        .map(|(_, body)| &body["text"])
        .collect();
    assert_eq!(
        typed,
        [
            &json!("reader@example.test"),
            &json!("!"),
            &json!("\u{e007}")
        ]
    );
}

#[tokio::test]
async fn ambiguous_selector_rejects_click_fill_and_type_without_dispatch() {
    for command in [
        Command::Click {
            selector: ".duplicate".into(),
            direct: false,
        },
        Command::Fill {
            selector: ".duplicate".into(),
            text: "hello".into(),
        },
        Command::Type {
            selector: ".duplicate".into(),
            text: "hello".into(),
        },
    ] {
        let (driver, server) = start_action_driver([(
            "/elements",
            json!({"value": [element_ref("e1"), element_ref("e2")]}),
        )])
        .await;
        let error = dispatch(command, &driver, "fixture", false)
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("ambiguous (2 matches)"),
            "{error:#}"
        );
        let requests = server.await.unwrap();
        assert_eq!(
            requests[0].1,
            json!({"using":"css selector", "value":".duplicate"})
        );
    }
}

#[tokio::test]
async fn fill_rejects_read_only_and_unsupported_targets_before_clear() {
    for (state, expected) in [
        ("read_only", "read-only"),
        ("not_editable", "not a supported text-editable element"),
    ] {
        let (driver, server) = start_action_driver(probe_replies(json!({"state": state}))).await;
        let error = send_text(&driver, "#field", "hello", true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(expected), "{error:#}");
        server.await.unwrap();
    }
}

#[tokio::test]
async fn click_times_out_without_dispatch_when_the_center_stays_blocked() {
    let replies = probe_replies(json!({"state": "obscured"}))
        .into_iter()
        .cycle();
    let (driver, server) = start_action_driver(replies).await;
    let error = click_element(&driver, "#blocked").await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("element does not receive pointer events"),
        "{error:#}"
    );
    server.abort();
    assert!(server.await.unwrap_err().is_cancelled());
}

#[tokio::test]
async fn click_waits_for_a_displayed_enabled_unobscured_element_with_stable_bounds() {
    let mut replies = vec![
        ("/elements", json!({"value": []})),
        ("/elements", json!({"value": [element_ref("e1")]})),
        ("/element/e1/displayed", json!({"value": false})),
        ("/elements", json!({"value": [element_ref("e1")]})),
        ("/element/e1/displayed", json!({"value": true})),
        ("/element/e1/enabled", json!({"value": false})),
    ];
    for probe in [
        json!({"state": "outside_viewport"}),
        json!({"state": "obscured"}),
        ready_probe(10),
        ready_probe(30),
        ready_probe(30),
    ] {
        replies.extend(probe_replies(probe));
    }
    replies.push(("/element/e1/click", json!({"value": null})));
    let (driver, server) = start_action_driver(replies).await;
    click_element(&driver, "#delayed").await.unwrap();
    server.await.unwrap();
}

#[tokio::test]
async fn invalid_selector_surfaces_the_driver_error_without_retry() {
    let (driver, server) = start_action_driver([(
        "/elements",
        json!({"value": {"error": "invalid selector", "message": "Invalid CSS"}}),
    )])
    .await;
    let error = click_element(&driver, "[").await.unwrap_err();
    assert_eq!(
        error.to_string(),
        "WPE WebDriver invalid selector: Invalid CSS"
    );
    server.await.unwrap();
}

#[tokio::test]
async fn fill_does_not_replay_after_native_send_keys_fails() {
    let replies: Vec<_> = stable_element_replies().chain([
        ("/element/e1/clear", json!({"value": null})),
        ("/element/e1/value", json!({"value": {"error": "stale element reference", "message": "Element replaced"}})),
    ]).collect();
    let (driver, server) = start_action_driver(replies).await;
    let error = send_text(&driver, "#field", "hello", true)
        .await
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "WPE WebDriver stale element reference: Element replaced"
    );
    server.await.unwrap();
}

#[test]
fn unsupported_commands_fail_before_connecting_to_any_driver() {
    let error = validate_command(&Command::Eval {
        script: "document.title".into(),
    })
    .unwrap_err();
    assert!(error.to_string().contains("no CDP fallback"));
}

#[test]
fn maps_webdriver_key_names_to_w3c_private_use_codepoints() {
    assert_eq!(w3c_key("Enter"), "\u{e007}");
    assert_eq!(w3c_key("ArrowLeft"), "\u{e012}");
    assert_eq!(w3c_key("x"), "x");
}
