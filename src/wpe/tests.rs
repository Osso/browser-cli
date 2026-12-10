use super::*;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const HEADER_END: &[u8] = b"\r\n\r\n";

/// Reads one HTTP request; returns its path and JSON body (Null when empty).
async fn read_json_request(stream: &mut TcpStream) -> (String, Value) {
    let mut request = Vec::new();
    let mut chunk = [0_u8; 4096];
    while !request.windows(4).any(|w| w == HEADER_END) {
        let read = stream.read(&mut chunk).await.unwrap();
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
    let bytes = serde_json::to_vec(body).unwrap();
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        bytes.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(&bytes).await.unwrap();
}

async fn response(
    listener: TcpListener,
    replies: Vec<(&'static str, Value)>,
) -> Vec<(String, Value)> {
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

#[tokio::test]
async fn navigation_and_element_actions_use_w3c_endpoints() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let replies = vec![
        ("/url", json!({"value":null})),
        (
            "/element",
            json!({"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}),
        ),
        ("/element/e1/clear", json!({"value":null})),
        ("/element/e1/value", json!({"value":null})),
        (
            "/element",
            json!({"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}),
        ),
        ("/element/e1/value", json!({"value":null})),
        (
            "/element",
            json!({"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}),
        ),
        ("/element/e1/click", json!({"value":null})),
        (
            "/element/active",
            json!({"value":{"element-6066-11e4-a52e-4f735466cecf":"e1"}}),
        ),
        ("/element/e1/value", json!({"value":null})),
    ];
    let server = tokio::spawn(response(listener, replies));
    let driver = Driver {
        client: reqwest::Client::new(),
        base: format!("http://{addr}"),
        session_id: "session-a".into(),
    };

    driver.navigate("https://example.test").await.unwrap();
    send_text(&driver, "#email", "reader@example.test", true)
        .await
        .unwrap();
    send_text(&driver, "#email", "!", false).await.unwrap();
    click_element(&driver, "button[type=submit]").await.unwrap();
    press_key(&driver, "Enter").await.unwrap();

    let requests = server.await.unwrap();
    assert_eq!(requests[0].1, json!({"url":"https://example.test"}));
    assert_eq!(
        requests[1].1,
        json!({"using":"css selector","value":"#email"})
    );
    assert_eq!(requests[3].1["text"], "reader@example.test");
    assert_eq!(requests[5].1["text"], "!");
    assert_eq!(requests[7].0.rsplit('/').next(), Some("click"));
    assert_eq!(requests[9].1["text"], "\u{e007}");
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
