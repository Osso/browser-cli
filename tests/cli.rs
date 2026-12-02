use std::io::{BufRead, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::process::Command;

#[test]
fn broker_unlock_remains_available_as_an_optional_command() {
    let output = Command::new(env!("CARGO_BIN_EXE_browser-cli"))
        .args(["broker-unlock", "--help"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Request approval to unlock a Secrets Broker scope"));
    assert!(stdout.contains("--current-origin"));
}

fn browser_cli(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_browser-cli"));
    command
        .args(args)
        .env_remove("BROWSER_CLI_TAB")
        .env_remove("BROWSER_CLI_SESSION");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn wpe_requires_an_explicit_driver_port() {
    let output = browser_cli(
        &[
            "--browser",
            "wpe",
            "--session",
            "isolated",
            "open",
            "https://example.com",
        ],
        &[],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("--port is required for --browser wpe"),
        "{stderr}"
    );
}

#[test]
fn wpe_unsupported_commands_do_not_fall_back_to_cdp() {
    let output = browser_cli(
        &[
            "--browser",
            "wpe",
            "--port",
            "1",
            "--session",
            "isolated",
            "eval",
            "1",
        ],
        &[],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no CDP fallback"), "{stderr}");
}

#[test]
fn shared_browser_requires_a_selected_target_for_page_commands() {
    for args in [
        vec!["--browser", "shared", "get", "url"],
        vec!["--browser", "shared", "--session", "agent", "get", "url"],
    ] {
        let output = browser_cli(&args, &[("XDG_RUNTIME_DIR", "/tmp"), ("HOME", "/tmp")]);
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("Shared session has no tab")
                || stderr.contains("Pass --tab <id> or --session"),
            "{stderr}"
        );
    }
}

#[test]
fn shared_list_returns_existing_cli_json_fields_without_a_selector() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-shared-list-{}", std::process::id()));
    let socket_dir = runtime.join("browser");
    std::fs::create_dir_all(&socket_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["tab"], 0);
        assert_eq!(request["command"], "list");
        assert_eq!(request["argument"], "");
        let mut stream = reader.into_inner();
        stream.write_all(b"{\"ok\":true,\"result\":\"[{\\\"id\\\":9,\\\"title\\\":\\\"Example\\\",\\\"url\\\":\\\"https://example.com\\\",\\\"loaded\\\":true,\\\"instance\\\":\\\"daemon-1\\\"}]\"}\n").unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        line.clear();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["command"], "list");
        reader.into_inner().write_all(b"{\"ok\":true,\"result\":\"[{\\\"id\\\":9,\\\"title\\\":\\\"Example\\\",\\\"url\\\":\\\"https://example.com\\\",\\\"loaded\\\":true,\\\"instance\\\":\\\"daemon-1\\\"}]\"}\n").unwrap();
    });
    let output = browser_cli(
        &["--browser", "shared", "--json", "tabs", "list"],
        &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        rows,
        serde_json::json!([{"id":"9","title":"Example","url":"https://example.com","selected":false}])
    );
    let human = browser_cli(
        &["--browser", "shared", "tabs", "list"],
        &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
    );
    server.join().unwrap();
    assert!(human.status.success());
    assert_eq!(
        String::from_utf8(human.stdout).unwrap().trim_end(),
        " 0: [9] Example - https://example.com"
    );
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn shared_json_get_title_and_url_match_chromium_field_output() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-shared-json-{}", std::process::id()));
    let socket_dir = runtime.join("browser");
    std::fs::create_dir_all(&socket_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
    let server = std::thread::spawn(move || {
        for (field, result) in [("title", "Example"), ("url", "https://example.com")] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["command"], field);
            let response = serde_json::json!({"ok": true, "result": result}).to_string() + "\n";
            reader.into_inner().write_all(response.as_bytes()).unwrap();
        }
    });
    for (field, result) in [("title", "Example"), ("url", "https://example.com")] {
        let output = browser_cli(
            &["--browser", "shared", "--tab", "9", "--json", "get", field],
            &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value, serde_json::json!({field: result}));
    }
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn shared_session_binding_sends_instance_and_rejects_stale_instance_after_restart() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-shared-session-{}", std::process::id()));
    let socket_dir = runtime.join("browser");
    let state = runtime.join("state");
    std::fs::create_dir_all(&socket_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["tab"], 0);
        assert_eq!(request["command"], "list");
        let mut stream = reader.into_inner();
        stream.write_all(b"{\"ok\":true,\"result\":\"[{\\\"id\\\":7,\\\"title\\\":\\\"A\\\",\\\"url\\\":\\\"https://a.example\\\",\\\"loaded\\\":true,\\\"instance\\\":\\\"daemon-1\\\"},{\\\"id\\\":9,\\\"title\\\":\\\"B\\\",\\\"url\\\":\\\"https://b.example\\\",\\\"loaded\\\":true,\\\"instance\\\":\\\"daemon-1\\\"}]\"}\n").unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        line.clear();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["tab"], 9);
        assert_eq!(request["command"], "url");
        assert_eq!(request["instance"], "daemon-1");
        reader
            .into_inner()
            .write_all(b"{\"ok\":true,\"result\":\"https://b.example\"}\n")
            .unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        line.clear();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["instance"], "daemon-1");
        reader
            .into_inner()
            .write_all(b"{\"ok\":false,\"error\":\"stale daemon instance\"}\n")
            .unwrap();
    });
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
    ];
    let switched = browser_cli(
        &[
            "--browser",
            "shared",
            "--session",
            "agent",
            "tabs",
            "switch",
            "1",
        ],
        &env,
    );
    assert!(
        switched.status.success(),
        "{}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let page = browser_cli(
        &["--browser", "shared", "--session", "agent", "get", "url"],
        &env,
    );
    assert!(
        page.status.success(),
        "{}",
        String::from_utf8_lossy(&page.stderr)
    );
    assert_eq!(
        String::from_utf8(page.stdout).unwrap().trim(),
        "https://b.example"
    );
    let after_restart = browser_cli(
        &["--browser", "shared", "--session", "agent", "get", "url"],
        &env,
    );
    assert!(!after_restart.status.success());
    assert_eq!(
        String::from_utf8(after_restart.stderr).unwrap().trim(),
        "Error: Shared browser command failed"
    );
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn shared_tabs_list_and_switch_reject_conflicting_selectors_before_connecting() {
    for args in [
        vec![
            "--browser",
            "shared",
            "--tab",
            "9",
            "--session",
            "s",
            "tabs",
            "list",
        ],
        vec![
            "--browser",
            "shared",
            "--tab",
            "9",
            "--session",
            "s",
            "tabs",
            "switch",
            "0",
        ],
    ] {
        let output = browser_cli(&args, &[]);
        assert!(!output.status.success(), "{args:?} succeeded");
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("either --tab or --session"),
            "{args:?} should reject conflicting selectors before socket access"
        );
    }
}

#[test]
fn shared_browser_rejects_unsupported_commands_without_fallback() {
    let output = browser_cli(
        &["--browser", "shared", "--tab", "9", "eval", "1"],
        &[("XDG_RUNTIME_DIR", "/tmp")],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("not supported by --browser shared")
    );
}

#[test]
fn shared_fill_and_type_send_json_pairs_without_echoing_text() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-shared-input-{}", std::process::id()));
    let socket_dir = runtime.join("browser");
    std::fs::create_dir_all(&socket_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
    let server = std::thread::spawn(move || {
        for expected in [
            ("fill", "input[type=password]", "secret-value"),
            ("type", "#search", "private-query"),
        ] {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let request: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(request["command"], expected.0);
            let pair: Vec<String> =
                serde_json::from_str(request["argument"].as_str().unwrap()).unwrap();
            assert_eq!(pair, [expected.1, expected.2]);
            reader
                .into_inner()
                .write_all(b"{\"ok\":true,\"result\":\"must-not-echo\"}\n")
                .unwrap();
        }
    });
    for (verb, selector, text) in [
        ("fill", "input[type=password]", "secret-value"),
        ("type", "#search", "private-query"),
    ] {
        let output = browser_cli(
            &["--browser", "shared", "--tab", "9", verb, selector, text],
            &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
        );
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains(text));
        assert!(!stdout.contains("must-not-echo"));
    }
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn page_commands_without_a_tab_or_session_fail_instead_of_using_the_active_tab() {
    // Port 1 has no browser: the command must fail on selection before touching Chrome.
    for args in [
        vec!["--port", "1", "eval", "1"],
        vec!["--port", "1", "open", "https://example.com"],
        vec!["--port", "1", "tabs", "close"],
    ] {
        let output = browser_cli(&args, &[]);
        assert!(!output.status.success(), "{args:?} succeeded");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("No tab selected"), "{args:?}: {stderr}");
    }
}

#[test]
fn tab_and_session_together_are_rejected() {
    let output = browser_cli(&["--tab", "A", "--session", "s", "eval", "1"], &[]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("either --tab or --session"), "{stderr}");
}

#[test]
fn explicit_tab_flag_overrides_the_environment_session() {
    // With the env session ignored, --tab is the selector, so `tabs switch` rejects it
    // before contacting Chrome (a session would have been rebound instead).
    let output = browser_cli(
        &["--port", "1", "--tab", "A", "tabs", "switch", "0"],
        &[("BROWSER_CLI_SESSION", "agent-session")],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--tab already names the tab"), "{stderr}");
}
