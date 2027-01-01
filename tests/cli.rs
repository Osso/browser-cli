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

/// PATH holding only the stand-in `pi` signer.
const SIGNER_ONLY_PATH: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/bin");

/// PATH with the stand-in `pi` signer first, so no test reaches the real pi server.
fn stand_in_signer_path() -> String {
    format!(
        "{}/tests/bin:{}",
        env!("CARGO_MANIFEST_DIR"),
        std::env::var("PATH").unwrap_or_default()
    )
}

/// Assert the request carries the stand-in token, then drop it for comparison.
fn without_capability(mut request: serde_json::Value) -> serde_json::Value {
    let token = request.as_object_mut().unwrap().remove("capability");
    assert_eq!(
        token,
        Some("pcap1.stand-in-payload.stand-in-signature".into()),
        "request was not signed: {request}"
    );
    request
}

fn browser_cli(args: &[&str], env: &[(&str, &str)]) -> std::process::Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_browser-cli"));
    command
        .args(args)
        .env("HOME", env!("CARGO_MANIFEST_DIR"))
        .env("PATH", stand_in_signer_path())
        .env_remove("BROWSER_CLI_BROWSER")
        .env_remove("BROWSER_CLI_TAB")
        .env_remove("BROWSER_CLI_SESSION");
    for (key, value) in env {
        command.env(key, value);
    }
    command.output().unwrap()
}

#[test]
fn capabilities_for_explicit_drivers_need_no_port_or_selection() {
    for backend in ["wpe", "chromium"] {
        let out = browser_cli(&["--browser", backend, "--json", "capabilities"], &[]);
        assert!(out.status.success(), "{out:?}");
        let result: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["backend"], backend);
        let commands = result["commands"].as_array().unwrap();
        for command in ["click", "broker-fill", "broker-unlock", "wait --visible"] {
            assert!(commands.contains(&serde_json::json!(command)));
        }
        for command in ["eval", "attach", "runtime exceptions", "find"] {
            assert_eq!(
                commands.contains(&serde_json::json!(command)),
                backend == "chromium"
            );
        }
    }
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
fn browser_requires_a_selected_target_for_page_commands() {
    for args in [
        vec!["--browser", "browser", "get", "url"],
        vec!["--browser", "browser", "--session", "agent", "get", "url"],
    ] {
        let output = browser_cli(&args, &[("XDG_RUNTIME_DIR", "/tmp"), ("HOME", "/tmp")]);
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("Browser session has no tab")
                || stderr.contains("Pass --tab <id> or --session"),
            "{stderr}"
        );
    }
}

#[test]
fn browser_list_returns_existing_cli_json_fields_without_a_selector() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-browser-list-{}", std::process::id()));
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
        &["--browser", "browser", "--json", "tabs", "list"],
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
        &["--browser", "browser", "tabs", "list"],
        &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
    );
    server.join().unwrap();
    assert!(human.status.success());
    assert_eq!(
        String::from_utf8(human.stdout).unwrap().trim_end(),
        "  [9] Example - https://example.com"
    );
    std::fs::remove_dir_all(runtime).unwrap();
}

fn reply_to_browser_request(
    listener: &UnixListener,
    expected: serde_json::Value,
    result: serde_json::Value,
) {
    reply_text_to_browser_request(listener, expected, &result.to_string());
}

fn reply_text_to_browser_request(
    listener: &UnixListener,
    expected: serde_json::Value,
    result: &str,
) {
    let (stream, _) = listener.accept().unwrap();
    let mut reader = std::io::BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(without_capability(request), expected);
    let response = serde_json::json!({"ok": true, "result": result});
    writeln!(reader.into_inner(), "{response}").unwrap();
}

#[test]
fn browser_tabs_new_sends_url_or_empty_argument_and_prints_the_created_tab() {
    let (runtime, listener) = browser_runtime("new");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let url = "https://example.com/path";
    let row = serde_json::json!({"id":42,"title":"Example","url":url,"loaded":true,"instance":"daemon-1"});
    let expected = row.clone();
    let server = std::thread::spawn(move || {
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab":0,"command":"new","argument":url}),
            row,
        );
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab":0,"command":"new","argument":""}),
            serde_json::json!({"id":43,"title":"","url":"about:blank","loaded":false,"instance":"daemon-1"}),
        );
    });
    let opened = browser_cli(
        &["--browser", "browser", "--json", "tabs", "new", url],
        &env,
    );
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&opened.stdout).unwrap(),
        expected
    );
    let blank = browser_cli(&["--browser", "browser", "tabs", "new"], &env);
    assert!(
        blank.status.success(),
        "{}",
        String::from_utf8_lossy(&blank.stderr)
    );
    assert_eq!(
        String::from_utf8(blank.stdout).unwrap(),
        "✓ Opened tab [43]\n"
    );
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_tabs_new_normalizes_hosts_and_binds_the_session() {
    let (runtime, listener) = browser_runtime("new-session");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", runtime.to_str().unwrap()),
    ];
    let server = std::thread::spawn(move || {
        let url = "https://example.com/path";
        let tab =
            serde_json::json!({"id":17,"title":"","url":url,"loaded":false,"instance":"daemon-2"});
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab":0,"command":"new","argument":url}),
            tab.clone(),
        );
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab":0,"command":"list","argument":""}),
            serde_json::json!([tab]),
        );
    });
    let opened = browser_cli(
        &[
            "--browser",
            "browser",
            "--session",
            "work",
            "tabs",
            "new",
            "example.com/path",
        ],
        &env,
    );
    assert!(
        opened.status.success(),
        "{}",
        String::from_utf8_lossy(&opened.stderr)
    );
    assert_eq!(
        String::from_utf8(opened.stdout).unwrap(),
        "✓ Opened tab [17] for session work\n"
    );
    let listed = browser_cli(
        &[
            "--browser",
            "browser",
            "--session",
            "work",
            "--json",
            "tabs",
            "list",
        ],
        &env,
    );
    assert!(
        listed.status.success(),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&listed.stdout).unwrap();
    assert_eq!(rows[0]["id"], "17");
    assert_eq!(rows[0]["selected"], true);
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_tabs_new_rejects_tab_before_connecting() {
    let output = browser_cli(
        &["--browser", "browser", "--tab", "9", "tabs", "new"],
        &[("XDG_RUNTIME_DIR", "relative")],
    );
    assert!(!output.status.success());
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "Error: --tab cannot be used with tabs new"
    );
}

#[test]
fn browser_json_get_title_and_url_match_chromium_field_output() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-browser-json-{}", std::process::id()));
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
            &["--browser", "browser", "--tab", "9", "--json", "get", field],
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
fn browser_session_binding_sends_instance_and_rejects_stale_instance_after_restart() {
    let runtime = std::env::temp_dir().join(format!(
        "browser-cli-browser-session-{}",
        std::process::id()
    ));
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
            "browser",
            "--session",
            "agent",
            "tabs",
            "switch",
            "9",
        ],
        &env,
    );
    assert!(
        switched.status.success(),
        "{}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let page = browser_cli(
        &["--browser", "browser", "--session", "agent", "get", "url"],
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
        &["--browser", "browser", "--session", "agent", "get", "url"],
        &env,
    );
    assert!(!after_restart.status.success());
    assert_eq!(
        String::from_utf8(after_restart.stderr).unwrap().trim(),
        "Error: Browser url: stale daemon instance"
    );
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_tabs_list_and_switch_reject_conflicting_selectors_before_connecting() {
    for args in [
        vec![
            "--browser",
            "browser",
            "--tab",
            "9",
            "--session",
            "s",
            "tabs",
            "list",
        ],
        vec![
            "--browser",
            "browser",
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
fn browser_inspects_the_selected_tab_and_prints_json_values() {
    let (runtime, listener) = browser_runtime("inspection");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("PATH", SIGNER_ONLY_PATH),
    ];
    let cases = [
        (
            vec!["snapshot", "--interactive", "--compact"],
            "snapshot",
            "",
            serde_json::json!([{"role":"button","label":"Save","selector":"#save"}]),
        ),
        (
            vec!["eval", "document.title"],
            "eval",
            "document.title",
            serde_json::json!("Title"),
        ),
        (
            vec!["--json", "eval", "[1, null]"],
            "eval",
            "[1, null]",
            serde_json::json!([1, null]),
        ),
    ];
    for (args, name, argument, value) in cases {
        let expected = serde_json::json!({"tab":9,"command":name,"argument":argument});
        std::thread::scope(|scope| {
            scope.spawn(|| reply_to_browser_request(&listener, expected, value.clone()));
            let mut command = vec!["--tab", "9"];
            command.extend(args);
            let output = browser_cli(&command, &env);
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
                value
            );
        });
    }
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn daemon_backends_name_the_unsupported_command_and_what_works_instead() {
    let unlock = ["broker-unlock", "--current-origin"];
    let cases: [(&str, &[&str], &str, &str); 5] = [
        (
            "browser",
            &["snapshot", "--full"],
            "--browser browser supports only snapshot --interactive --compact",
            "get text",
        ),
        (
            "agent",
            &["eval", "1"],
            "eval is not supported by --browser agent",
            "--browser chromium",
        ),
        (
            "browser",
            &unlock,
            "broker-unlock is not supported by --browser browser",
            "enpass-fill",
        ),
        (
            "agent",
            &unlock,
            "broker-unlock is not supported by --browser agent",
            "ask the user to log in",
        ),
        (
            "agent",
            &["broker-fill", "--current-origin"],
            "broker-fill is not supported by --browser agent",
            "--browser chromium",
        ),
    ];
    for (backend, args, refusal, alternative) in cases {
        // Without a tab: the refusal must not depend on one.
        let args = [&["--browser", backend], args].concat();
        let output = browser_cli(&args, &[("XDG_RUNTIME_DIR", "/tmp")]);
        assert!(!output.status.success());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains(refusal), "{args:?}: {stderr}");
        assert!(stderr.contains(alternative), "{args:?}: {stderr}");
    }
}

#[test]
fn browser_fill_and_type_send_json_pairs_without_echoing_text() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-browser-input-{}", std::process::id()));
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
            &["--browser", "browser", "--tab", "9", verb, selector, text],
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

fn backend_runtime(name: &str, socket_subdir: &str) -> (std::path::PathBuf, UnixListener) {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-browser-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&runtime);
    let socket_dir = runtime.join(socket_subdir);
    std::fs::create_dir_all(&socket_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
    (runtime, listener)
}

fn browser_runtime(name: &str) -> (std::path::PathBuf, UnixListener) {
    backend_runtime(name, "browser")
}

fn agent_runtime(name: &str) -> (std::path::PathBuf, UnixListener) {
    backend_runtime(name, "browser-agent")
}

#[test]
fn runtime_queries_both_daemons_without_reloading() {
    for (backend, (dir, listener)) in [
        ("browser", browser_runtime("browser-events")),
        ("agent", agent_runtime("agent-events")),
    ] {
        let env = [("XDG_RUNTIME_DIR", dir.to_str().unwrap())];
        let server = std::thread::spawn(move || {
            reply_to_browser_request(
                &listener,
                serde_json::json!({"tab":17,"command":"runtime_console","argument":""}),
                serde_json::json!([{"type":"error","text":"load-marker","lineNumber":4}]),
            );
            reply_to_browser_request(
                &listener,
                serde_json::json!({"tab":17,"command":"runtime_exceptions","argument":""}),
                serde_json::json!([]),
            );
            let (mut stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            std::io::BufReader::new(&stream)
                .read_line(&mut line)
                .unwrap();
            writeln!(
                stream,
                "{}",
                serde_json::json!({"ok":false,"error":"unavailable"})
            )
            .unwrap();
        });
        let call = |kind| {
            browser_cli(
                &[
                    "--browser",
                    backend,
                    "--tab",
                    "17",
                    "--json",
                    "runtime",
                    kind,
                ],
                &env,
            )
        };
        let output = call("console");
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
            serde_json::json!([{"type":"error","text":"load-marker","lineNumber":4}])
        );
        let empty = call("exceptions");
        assert!(empty.status.success(), "{empty:?}");
        assert_eq!(empty.stdout, b"[]\n");
        let unavailable = call("exceptions");
        assert!(!unavailable.status.success());
        assert!(unavailable.stdout.is_empty());
        assert_eq!(
            unavailable.stderr,
            b"Error: Browser runtime_exceptions: unavailable\n"
        );
        server.join().unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[test]
fn runtime_daemon_rejects_cdp_options_before_connecting() {
    for option in ["--reload", "--wait-ms=1500"] {
        let out = browser_cli(
            &[
                "--browser",
                "agent",
                "--tab",
                "1",
                "runtime",
                "console",
                option,
            ],
            &[],
        );
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("require --browser chromium"));
    }
}

fn enpass_call(
    options: &[&str],
    origin: &str,
    username: &str,
    env: &[(&str, &str)],
) -> std::process::Output {
    enpass_command_call("enpass-fill", options, origin, username, env)
}

fn enpass_command_call(
    command: &str,
    options: &[&str],
    origin: &str,
    username: &str,
    env: &[(&str, &str)],
) -> std::process::Output {
    let mut args = options.to_vec();
    args.extend([command, "--origin", origin, "--username", username]);
    browser_cli(&args, env)
}

#[test]
fn enpass_fill_rejects_missing_targets_invalid_origins_and_other_backends() {
    let (runtime, listener) = browser_runtime("enpass-reject");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", runtime.to_str().unwrap()),
    ];
    let account = "account-no-echo@example.test";
    let missing = enpass_call(
        &["--browser", "browser"],
        "https://example.test",
        account,
        &env,
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Pass --tab <id> or --session"));
    let unbound = enpass_call(
        &["--browser", "browser", "--session", "unbound"],
        "https://example.test",
        account,
        &env,
    );
    assert!(!unbound.status.success());
    assert!(String::from_utf8_lossy(&unbound.stderr).contains("Browser session has no tab"));
    let empty_account = enpass_call(
        &["--browser", "browser", "--tab", "9"],
        "https://example.test",
        "",
        &env,
    );
    assert!(!empty_account.status.success());
    assert_eq!(
        String::from_utf8_lossy(&empty_account.stderr).trim(),
        "Error: Enpass username must not be empty"
    );
    for backend in ["chromium", "wpe"] {
        let output = enpass_call(
            &["--browser", backend, "--tab", "9"],
            "https://example.test",
            account,
            &env,
        );
        assert!(!output.status.success());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr).trim(),
            "Error: enpass-fill requires --browser browser"
        );
    }
    for origin in [
        "not-an-origin",
        "https://example.test/",
        "https://example.test/path",
        "https://identity:secret@example.test",
        "https://example.test?query=secret",
        "https://example.test#secret",
        "https://EXAMPLE.test",
        "https://example.test:443",
        "http://example.test",
        "http://localhost.evil.test",
        "file://localhost",
    ] {
        let output = enpass_call(
            &["--browser", "browser", "--tab", "9"],
            origin,
            account,
            &env,
        );
        assert!(!output.status.success(), "accepted {origin}");
        assert!(output.stdout.is_empty());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Enpass origin"));
        assert!(!stderr.contains(origin));
        assert!(!stderr.contains(account));
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn enpass_item_rejects_noncanonical_uuids_and_other_backends() {
    let (runtime, listener) = browser_runtime("enpass-item-reject");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let item = "0b9d1c52-7e3a-4f60-8a1b-2c3d4e5f6a7b";
    let call = |command: &str, backend: &str, item: &str| {
        let options = ["--browser", backend, "--tab", "9"];
        let mut args = options.to_vec();
        args.extend([command, "--origin", "https://example.test"]);
        args.extend(["--username", "fixture", "--item", item]);
        let output = browser_cli(&args, &env);
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        String::from_utf8(output.stderr).unwrap()
    };
    for command in ["enpass-fill", "enpass-second-step"] {
        for invalid in [
            "",
            "not-a-uuid",
            "0B9D1C52-7E3A-4F60-8A1B-2C3D4E5F6A7B",
            "0b9d1c527e3a4f608a1b2c3d4e5f6a7b",
            "{0b9d1c52-7e3a-4f60-8a1b-2c3d4e5f6a7b}",
            "0b9d1c52-7e3a-4f60-8a1b-2c3d4e5f6a7g",
            "0b9d1c5-27e3a-4f60-8a1b-2c3d4e5f6a7b",
        ] {
            assert_eq!(
                call(command, "browser", invalid).trim(),
                "Error: Enpass item must be a canonical UUID: lowercase hexadecimal in 8-4-4-4-12 form"
            );
        }
        for backend in ["agent", "chromium", "wpe"] {
            assert_eq!(
                call(command, backend, item).trim(),
                format!("Error: {command} requires --browser browser")
            );
        }
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn daemon_only_commands_are_rejected_by_chromium_and_wpe() {
    for backend in ["chromium", "wpe"] {
        for action in [
            &["dialog"][..],
            &["dialog", "accept", "id"],
            &["downloads", "--wait"],
        ] {
            let mut args = vec!["--browser", backend, "--port", "1", "--tab", "9"];
            args.extend(action);
            let output = browser_cli(&args, &[]);
            assert!(!output.status.success(), "{backend} {action:?}");
            assert_eq!(
                String::from_utf8_lossy(&output.stderr).trim(),
                format!(
                    "Error: {} requires --browser browser or --browser agent",
                    action[0]
                )
            );
        }
    }
}

fn assert_enpass_request(reader: &mut impl BufRead, origin: &str, account: &str, instance: &str) {
    assert_enpass_command(reader, "enpass_fill", origin, account, instance);
}

fn assert_enpass_command(
    reader: &mut impl BufRead,
    command: &str,
    origin: &str,
    account: &str,
    instance: &str,
) {
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let request: serde_json::Value = serde_json::from_str(&line).unwrap();
    let argument = serde_json::json!({"origin": origin, "username": account}).to_string();
    let expected = serde_json::json!({
        "tab": 9, "instance": instance, "command": command, "argument": argument
    });
    assert_eq!(without_capability(request), expected);
}

#[test]
fn enpass_fill_sends_exact_request_and_redacts_all_results() {
    let (runtime, listener) = browser_runtime("enpass-response");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let origin = "https://example.test:8443";
    let account = "test\"account@example.test";
    let cases = [
        (
            r#"{"ok":true,"result":"filled"}"#,
            true,
            "✓ Enpass fill completed",
        ),
        (
            r#"{"ok":true,"result":"username filled"}"#,
            true,
            "✓ Username filled. The page shows no password field: continue the form, then run enpass-fill again",
        ),
        (
            r#"{"ok":false,"error":"denied","result":"do-not-print"}"#,
            false,
            "Error: Enpass fill denied: Enpass did not find exactly one login for this site and username. The item needs a website field with this site or its parent domain, and exactly this username. Enpass does not tell which part is missing. Ask the user to check the item",
        ),
        (
            r#"{"ok":false,"error":"denied: locked"}"#,
            false,
            "Error: Enpass fill denied: Enpass is locked. Ask the user to unlock it, then try again",
        ),
        (
            r#"{"ok":false,"error":"denied: 12 items match"}"#,
            false,
            "Error: Enpass fill denied: 12 items match. Select one with --item UUID",
        ),
        (
            r#"{"ok":false,"error":"denied: do-not-print items match"}"#,
            false,
            "Error: Browser command failed",
        ),
        (
            r#"{"ok":false,"error":"denied: do-not-print"}"#,
            false,
            "Error: Browser command failed",
        ),
        (
            r#"{"ok":false,"error":"unavailable: no_login_field","result":"do-not-print"}"#,
            false,
            "Error: Enpass fill unavailable: the page shows no username or password field that can be filled. Open the login form first",
        ),
        (
            r#"{"ok":false,"error":"do-not-print"}"#,
            false,
            "Error: Browser command failed",
        ),
        (
            r#"{"ok":true,"result":"do-not-print"}"#,
            false,
            "Error: Enpass fill was not confirmed",
        ),
        (
            r#"{"ok":"do-not-print","result":"filled"}"#,
            false,
            "Error: Browser returned invalid JSON",
        ),
    ];
    let server = std::thread::spawn(move || {
        for (response, _, _) in cases {
            reply_to_browser_request(
                &listener,
                serde_json::json!({"tab":0,"command":"list","argument":""}),
                serde_json::json!([{"id":9,"title":"Fixture","url":origin,"loaded":true,"instance":"daemon-2"}]),
            );
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            assert_enpass_request(&mut reader, origin, account, "daemon-2");
            writeln!(reader.into_inner(), "{response}").unwrap();
        }
    });
    for (_, success, message) in cases {
        let output = enpass_call(
            &["--browser", "browser", "--tab", "9"],
            origin,
            account,
            &env,
        );
        assert_eq!(output.status.success(), success);
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        if success {
            assert_eq!(stdout.trim(), message);
            assert!(stderr.is_empty());
        } else {
            assert!(stdout.is_empty());
            assert_eq!(stderr.trim(), message);
        }
    }
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn enpass_second_step_reports_only_fixed_outcomes_and_waits_for_the_user() {
    let (runtime, listener) = browser_runtime("enpass-second-step");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let origin = "https://example.test";
    let account = "fixture-account";
    let call = |backend| {
        enpass_command_call(
            "enpass-second-step",
            &["--browser", backend, "--tab", "9"],
            origin,
            account,
            &env,
        )
    };
    let rejected = call("wpe");
    assert_eq!(
        String::from_utf8_lossy(&rejected.stderr).trim(),
        "Error: enpass-second-step requires --browser browser"
    );
    let cases = [
        (
            r#"{"ok":true,"result":"code filled"}"#,
            "✓ One-time code filled. The form is not submitted",
        ),
        (
            r#"{"ok":true,"result":"filled"}"#,
            "Error: Enpass second step was not confirmed",
        ),
        (
            r#"{"ok":false,"error":"denied","result":"do-not-print"}"#,
            "Error: Enpass second step denied: Enpass did not find exactly one login with a one-time code for this site and username. Enpass does not tell which part is missing. Ask the user to check the item",
        ),
        (
            r#"{"ok":false,"error":"denied: locked"}"#,
            "Error: Enpass second step denied: Enpass is locked. Ask the user to unlock it, then try again",
        ),
        (
            r#"{"ok":false,"error":"denied: 2 items match"}"#,
            "Error: Enpass second step denied: 2 items match. Select one with --item UUID",
        ),
        (
            r#"{"ok":false,"error":"unavailable: no_code_field"}"#,
            "Error: Enpass second step unavailable: the page shows no one-time code field that can be filled. For a passkey, click the passkey button of the page. Backup codes are not supported",
        ),
        (
            r#"{"ok":false,"error":"unavailable: several_code_fields"}"#,
            "Error: Enpass second step unavailable: the page shows more than one possible code field. Close the other forms first",
        ),
        (
            r#"{"ok":false,"error":"do-not-print"}"#,
            "Error: Browser command failed",
        ),
    ];
    let server = std::thread::spawn(move || {
        for (index, (response, _)) in cases.iter().enumerate() {
            reply_to_browser_request(
                &listener,
                serde_json::json!({"tab":0,"command":"list","argument":""}),
                serde_json::json!([{"id":9,"title":"Fixture","url":origin,"loaded":true,"instance":"daemon-2"}]),
            );
            let (stream, _) = listener.accept().unwrap();
            let mut reader = std::io::BufReader::new(stream);
            assert_enpass_command(
                &mut reader,
                "enpass_second_step",
                origin,
                account,
                "daemon-2",
            );
            if index == 0 {
                // An approval in Enpass can take longer than the five-second regular deadline.
                std::thread::sleep(std::time::Duration::from_secs(6));
            }
            writeln!(reader.into_inner(), "{response}").unwrap();
        }
    });
    for (_, message) in cases {
        let output = call("browser");
        let success = message.starts_with('✓');
        assert_eq!(output.status.success(), success);
        let (shown, empty) = if success {
            (output.stdout, output.stderr)
        } else {
            (output.stderr, output.stdout)
        };
        assert_eq!(String::from_utf8(shown).unwrap().trim(), message);
        assert!(empty.is_empty());
    }
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn enpass_fill_uses_browser_session_binding_and_interactive_deadline() {
    let (runtime, listener) = browser_runtime("enpass-session");
    let state = runtime.join("state");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
    ];
    let origin = "http://localhost:8080";
    let account = "fixture-account";
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(request["command"], "list");
        let tabs = serde_json::json!([{"id":9,"title":"Fixture","url":origin,"loaded":true,"instance":"daemon-1"}]);
        let response = serde_json::json!({"ok": true, "result": tabs.to_string()});
        writeln!(reader.into_inner(), "{response}").unwrap();
        let (stream, _) = listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        assert_enpass_request(&mut reader, origin, account, "daemon-1");
        // A human confirmation can take longer than the five-second regular deadline.
        std::thread::sleep(std::time::Duration::from_secs(6));
        writeln!(reader.into_inner(), "{{\"ok\":true,\"result\":\"filled\"}}").unwrap();
    });
    let switched = browser_cli(
        &[
            "--browser",
            "browser",
            "--session",
            "agent",
            "tabs",
            "switch",
            "9",
        ],
        &env,
    );
    assert!(
        switched.status.success(),
        "{}",
        String::from_utf8_lossy(&switched.stderr)
    );
    let output = enpass_call(
        &["--browser", "browser", "--session", "agent", "--json"],
        origin,
        account,
        &env,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "✓ Enpass fill completed"
    );
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn page_commands_without_a_tab_or_session_fail_instead_of_using_the_active_tab() {
    // Port 1 has no browser: the command must fail on selection before touching Chrome.
    for args in [
        vec!["--browser", "chromium", "--port", "1", "eval", "1"],
        vec![
            "--browser",
            "chromium",
            "--port",
            "1",
            "open",
            "https://example.com",
        ],
        vec!["--browser", "chromium", "--port", "1", "tabs", "close"],
    ] {
        let output = browser_cli(&args, &[]);
        assert!(!output.status.success(), "{args:?} succeeded");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("No tab selected"), "{args:?}: {stderr}");
    }
}

#[test]
fn tab_and_session_together_are_rejected() {
    let output = browser_cli(
        &[
            "--browser",
            "chromium",
            "--tab",
            "A",
            "--session",
            "s",
            "eval",
            "1",
        ],
        &[],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("either --tab or --session"), "{stderr}");
}

#[test]
fn explicit_tab_flag_overrides_the_environment_session() {
    // With the env session ignored, --tab is the selector, so `tabs switch` rejects it
    // before contacting Chrome (a session would have been rebound instead).
    let output = browser_cli(
        &[
            "--browser",
            "chromium",
            "--port",
            "1",
            "--tab",
            "A",
            "tabs",
            "switch",
            "0",
        ],
        &[("BROWSER_CLI_SESSION", "agent-session")],
    );
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("--tab already names the tab"), "{stderr}");
}

#[test]
fn agent_backend_uses_browser_agent_socket_and_browser_does_not() {
    let (runtime, listener) = agent_runtime("agent-only");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let server = std::thread::spawn(move || {
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "list", "argument": ""}),
            serde_json::json!([{"id": 5, "title": "Agent", "url": "https://agent.example", "loaded": true, "instance": "agent-1"}]),
        );
    });
    let browser_backend = browser_cli(&["--browser", "browser", "tabs", "list"], &env);
    assert!(!browser_backend.status.success());
    let browser_err = String::from_utf8(browser_backend.stderr).unwrap();
    assert!(
        browser_err.contains("browser/shared-tab.sock"),
        "expected browser to target browser/shared-tab.sock, got: {browser_err}"
    );
    let agent = browser_cli(&["--browser", "agent", "--json", "tabs", "list"], &env);
    assert!(
        agent.status.success(),
        "{}",
        String::from_utf8_lossy(&agent.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&agent.stdout).unwrap();
    assert_eq!(rows[0]["id"], "5");
    assert_eq!(rows[0]["title"], "Agent");
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_env_selects_default_backend_documents_help_and_rejects_invalid_values() {
    let help = browser_cli(&["--help"], &[]);
    assert!(help.status.success());
    let help_text = String::from_utf8(help.stdout).unwrap();
    assert!(help_text.contains("Precedence: --browser"), "{help_text}");
    assert!(
        help_text.contains("compiled default `browser`"),
        "{help_text}"
    );
    assert!(
        help_text.contains("[possible values: browser, chromium, wpe, agent]"),
        "{help_text}"
    );

    let legacy_flag = browser_cli(&["--browser", "shared", "tabs", "list"], &[]);
    assert!(!legacy_flag.status.success());
    let legacy_err = String::from_utf8(legacy_flag.stderr).unwrap();
    assert!(
        legacy_err.contains("invalid value 'shared' for '--browser <BROWSER>'"),
        "{legacy_err}"
    );

    for value in ["not-a-backend", "shared"] {
        let invalid = browser_cli(&["tabs", "list"], &[("BROWSER_CLI_BROWSER", value)]);
        assert!(!invalid.status.success());
        let invalid_err = String::from_utf8(invalid.stderr).unwrap();
        assert!(
            invalid_err.contains("BROWSER_CLI_BROWSER") && invalid_err.contains(value),
            "{invalid_err}"
        );
    }

    let (runtime, listener) = agent_runtime("env-default");
    let server = std::thread::spawn(move || {
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "list", "argument": ""}),
            serde_json::json!([{"id": 8, "title": "Env", "url": "https://env.example", "loaded": true, "instance": "agent-1"}]),
        );
    });
    let env_agent = browser_cli(
        &["--json", "tabs", "list"],
        &[
            ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
            ("BROWSER_CLI_BROWSER", "agent"),
        ],
    );
    assert!(
        env_agent.status.success(),
        "{}",
        String::from_utf8_lossy(&env_agent.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&env_agent.stdout).unwrap();
    assert_eq!(rows[0]["id"], "8");
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_config_file_provides_default_backend_below_flag_and_env() {
    let (runtime, listener) = browser_runtime("default-backend");
    let home = runtime.join("home");
    let state = runtime.join("state");
    let config_file = home.join(".config/environment.d/70-browser-cli.conf");
    std::fs::create_dir_all(config_file.parent().unwrap()).unwrap();
    let url = "https://example.invalid/start";
    let url2 = "https://example.invalid/second";
    let created = serde_json::json!({"id": 10, "title": "", "url": url, "loaded": false, "instance": "daemon-1"});
    let server = std::thread::spawn(move || {
        // Bare (no flag, no env, no config file): compiled default `browser`
        // must hit the same fake socket as the configured case below.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": url}),
            created,
        );
        // Config-file case uses a fresh session key, so it also creates via
        // `new` on the same socket.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": url2}),
            serde_json::json!({"id": 11, "title": "", "url": url2, "loaded": false, "instance": "daemon-1"}),
        );
    });
    let base = [
        ("HOME", home.to_str().unwrap()),
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
        ("PATH", SIGNER_ONLY_PATH),
    ];
    let open_args = ["--session", "default", "open", url];

    // Missing file and no env/flag: compiled default is the `browser` daemon,
    // not Chromium, so bare open hits the fake socket and prints the URL.
    let missing_file = browser_cli(&open_args, &base);
    assert!(
        missing_file.status.success(),
        "{}",
        String::from_utf8_lossy(&missing_file.stderr)
    );
    assert_eq!(String::from_utf8(missing_file.stdout).unwrap().trim(), url);

    std::fs::write(&config_file, "BROWSER_CLI_BROWSER=browser\n").unwrap();
    let mut overrides = base.to_vec();
    overrides.push(("BROWSER_CLI_BROWSER", "wpe"));
    let env_wins = browser_cli(&["tabs", "list"], &overrides);
    assert!(!env_wins.status.success());
    assert!(
        String::from_utf8_lossy(&env_wins.stderr).contains("--port is required for --browser wpe")
    );
    let flag_wins = browser_cli(&["--browser", "agent", "tabs", "list"], &overrides);
    assert!(!flag_wins.status.success());
    assert!(String::from_utf8_lossy(&flag_wins.stderr).contains("browser-agent/shared-tab.sock"));

    // Neither flag nor env: the file selects the `browser` backend. A fresh
    // session key avoids the live binding created by the bare case above.
    let open_args2 = ["--session", "configured", "open", url2];
    let from_file = browser_cli(&open_args2, &base);
    assert!(
        from_file.status.success(),
        "{}",
        String::from_utf8_lossy(&from_file.stderr)
    );
    assert_eq!(String::from_utf8(from_file.stdout).unwrap().trim(), url2);
    server.join().unwrap();

    for malformed in [
        "BROWSER_CLI_BROWSER=browser\nBROWSER_CLI_BROWSER=wpe\n",
        "BROWSER_CLI_BROWSER=\n",
        "BROWSER_CLI_BROWSER=bogus\n",
        "BROWSER_CLI_BROWSER=shared\n",
        "OTHER=1\n",
    ] {
        std::fs::write(&config_file, malformed).unwrap();
        let output = browser_cli(&open_args, &base);
        assert!(!output.status.success(), "{malformed:?}");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("70-browser-cli.conf"), "{stderr}");
        assert!(stderr.contains("BROWSER_CLI_BROWSER"), "{stderr}");
    }
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_and_agent_session_bindings_are_isolated() {
    let runtime = std::env::temp_dir().join(format!(
        "browser-cli-isolated-bindings-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&runtime);
    let browser_dir = runtime.join("browser");
    let agent_dir = runtime.join("browser-agent");
    let state = runtime.join("state");
    std::fs::create_dir_all(&browser_dir).unwrap();
    std::fs::create_dir_all(&agent_dir).unwrap();
    std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o700)).unwrap();
    let browser_listener = UnixListener::bind(browser_dir.join("shared-tab.sock")).unwrap();
    let agent_listener = UnixListener::bind(agent_dir.join("shared-tab.sock")).unwrap();
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
    ];

    let agent_server = std::thread::spawn(move || {
        reply_to_browser_request(
            &agent_listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": "https://agent.example"}),
            serde_json::json!({"id": 101, "title": "Agent", "url": "https://agent.example", "loaded": true, "instance": "agent-inst"}),
        );
        let (stream, _) = agent_listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            without_capability(request),
            serde_json::json!({"tab": 101, "command": "url", "argument": "", "instance": "agent-inst"})
        );
        writeln!(
            reader.into_inner(),
            r#"{{"ok":true,"result":"https://agent.example"}}"#
        )
        .unwrap();
    });
    let browser_server = std::thread::spawn(move || {
        reply_to_browser_request(
            &browser_listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": "https://browser.example"}),
            serde_json::json!({"id": 202, "title": "Browser", "url": "https://browser.example", "loaded": true, "instance": "browser-inst"}),
        );
        let (stream, _) = browser_listener.accept().unwrap();
        let mut reader = std::io::BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let request: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            without_capability(request),
            serde_json::json!({"tab": 202, "command": "url", "argument": "", "instance": "browser-inst"})
        );
        writeln!(
            reader.into_inner(),
            r#"{{"ok":true,"result":"https://browser.example"}}"#
        )
        .unwrap();
    });

    let bound_agent = browser_cli(
        &[
            "--browser",
            "agent",
            "--session",
            "work",
            "tabs",
            "new",
            "https://agent.example",
        ],
        &env,
    );
    assert!(
        bound_agent.status.success(),
        "{}",
        String::from_utf8_lossy(&bound_agent.stderr)
    );

    // Binding on agent must NOT resolve on browser.
    let browser_before = browser_cli(
        &["--browser", "browser", "--session", "work", "get", "url"],
        &env,
    );
    assert!(!browser_before.status.success());
    assert!(
        String::from_utf8_lossy(&browser_before.stderr).contains("Browser session has no tab"),
        "{}",
        String::from_utf8_lossy(&browser_before.stderr)
    );

    let bound_browser = browser_cli(
        &[
            "--browser",
            "browser",
            "--session",
            "work",
            "tabs",
            "new",
            "https://browser.example",
        ],
        &env,
    );
    assert!(
        bound_browser.status.success(),
        "{}",
        String::from_utf8_lossy(&bound_browser.stderr)
    );

    let agent_url = browser_cli(
        &["--browser", "agent", "--session", "work", "get", "url"],
        &env,
    );
    assert!(agent_url.status.success());
    assert_eq!(
        String::from_utf8(agent_url.stdout).unwrap().trim(),
        "https://agent.example"
    );

    let browser_url = browser_cli(
        &["--browser", "browser", "--session", "work", "get", "url"],
        &env,
    );
    assert!(browser_url.status.success());
    assert_eq!(
        String::from_utf8(browser_url.stdout).unwrap().trim(),
        "https://browser.example"
    );

    agent_server.join().unwrap();
    browser_server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn agent_open_auto_creates_and_binds_tab_then_navigates_same_tab() {
    let (runtime, listener) = agent_runtime("open-auto-new");
    let state = runtime.join("state");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
        ("BROWSER_CLI_SESSION", "worker"),
    ];
    let first_url = "https://example.com/start";
    let second_url = "https://example.com/next";
    let created = serde_json::json!({
        "id": 31,
        "title": "Start",
        "url": first_url,
        "loaded": true,
        "instance": "agent-1"
    });
    let server = std::thread::spawn(move || {
        // First open (unbound session): creates tab directly via `new` with normalized URL.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": first_url}),
            created.clone(),
        );
        // Second open (live binding): checks `list`, then sends `open` to the bound tab.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "list", "argument": ""}),
            serde_json::json!([created]),
        );
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 31, "command": "open", "argument": second_url, "instance": "agent-1"}),
            second_url,
        );
    });

    let first = browser_cli(&["--browser", "agent", "open", "example.com/start"], &env);
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(String::from_utf8(first.stdout).unwrap().trim(), first_url);

    let second = browser_cli(&["--browser", "agent", "open", second_url], &env);
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(String::from_utf8(second.stdout).unwrap().trim(), second_url);

    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_open_replaces_stale_binding_when_tab_closed_or_instance_changed() {
    let (runtime, listener) = browser_runtime("open-stale");
    let state = runtime.join("state");
    let env = [
        ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
        ("XDG_STATE_HOME", state.to_str().unwrap()),
    ];
    let server = std::thread::spawn(move || {
        // Initial open creates tab 10 on daemon-1.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": "https://one.example"}),
            serde_json::json!({"id": 10, "title": "One", "url": "https://one.example", "loaded": true, "instance": "daemon-1"}),
        );
        // Next open sees tab 10 closed -> creates tab 11 on daemon-1.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "list", "argument": ""}),
            serde_json::json!([]),
        );
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": "https://two.example"}),
            serde_json::json!({"id": 11, "title": "Two", "url": "https://two.example", "loaded": true, "instance": "daemon-1"}),
        );
        // Next open sees daemon restarted (instance changed from daemon-1 to daemon-2) -> creates tab 12 on daemon-2.
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "list", "argument": ""}),
            serde_json::json!([{"id": 11, "title": "Other", "url": "https://other.example", "loaded": true, "instance": "daemon-2"}]),
        );
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": "https://three.example"}),
            serde_json::json!({"id": 12, "title": "Three", "url": "https://three.example", "loaded": true, "instance": "daemon-2"}),
        );
        // Following get url uses the newly bound tab 12 with daemon-2.
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 12, "command": "url", "argument": "", "instance": "daemon-2"}),
            "https://three.example",
        );
    });

    for url in [
        "https://one.example",
        "https://two.example",
        "https://three.example",
    ] {
        let out = browser_cli(
            &["--browser", "browser", "--session", "stale", "open", url],
            &env,
        );
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), url);
    }
    let current = browser_cli(
        &["--browser", "browser", "--session", "stale", "get", "url"],
        &env,
    );
    assert!(
        current.status.success(),
        "{}",
        String::from_utf8_lossy(&current.stderr)
    );
    assert_eq!(
        String::from_utf8(current.stdout).unwrap().trim(),
        "https://three.example"
    );

    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn browser_and_agent_open_without_tab_or_session_stays_an_error() {
    for backend in ["browser", "agent"] {
        let output = browser_cli(
            &["--browser", backend, "open", "https://example.com"],
            &[("XDG_RUNTIME_DIR", "/tmp")],
        );
        assert!(!output.status.success(), "{backend} open should fail");
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(
            stderr.contains("Pass --tab <id> or --session <key>"),
            "{backend}: {stderr}"
        );
    }
}

fn tiny_png_base64() -> String {
    use base64::Engine;
    let rgba = image::RgbaImage::from_pixel(2, 2, image::Rgba([30, 120, 220, 255]));
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(rgba)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    base64::engine::general_purpose::STANDARD.encode(png.into_inner())
}

#[test]
fn agent_screenshot_transcodes_png_payload_to_valid_jpeg_file() {
    let (runtime, listener) = agent_runtime("screenshot");
    let out_path = runtime.join("shot.jpg");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let payload = tiny_png_base64();
    let server = std::thread::spawn(move || {
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 9, "command": "screenshot", "argument": ""}),
            &payload,
        );
    });

    let output = browser_cli(
        &[
            "--browser",
            "agent",
            "--tab",
            "9",
            "screenshot",
            out_path.to_str().unwrap(),
        ],
        &env,
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8(output.stdout).unwrap().trim(),
        format!("✓ Screenshot saved to {}", out_path.display())
    );
    let bytes = std::fs::read(&out_path).unwrap();
    assert_eq!(&bytes[..2], &[0xFF, 0xD8]);
    let decoded = image::load_from_memory_with_format(&bytes, image::ImageFormat::Jpeg).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (2, 2));

    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn agent_wait_polls_count_until_nonzero_and_sleeps_ms() {
    let (runtime, listener) = agent_runtime("wait");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let server = std::thread::spawn(move || {
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 9, "command": "count", "argument": "#ready"}),
            "0",
        );
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 9, "command": "count", "argument": "#ready"}),
            "1",
        );
    });

    let start = std::time::Instant::now();
    let selector_wait = browser_cli(
        &["--browser", "agent", "--tab", "9", "wait", "#ready"],
        &env,
    );
    let elapsed = start.elapsed();
    assert!(
        selector_wait.status.success(),
        "{}",
        String::from_utf8_lossy(&selector_wait.stderr)
    );
    assert_eq!(
        String::from_utf8(selector_wait.stdout).unwrap().trim(),
        "✓ Element found"
    );
    assert!(
        elapsed >= std::time::Duration::from_millis(150),
        "expected ~200ms poll delay, got {elapsed:?}"
    );

    let ms_wait = browser_cli(&["--browser", "agent", "wait", "20"], &env);
    assert!(
        ms_wait.status.success(),
        "{}",
        String::from_utf8_lossy(&ms_wait.stderr)
    );
    assert_eq!(
        String::from_utf8(ms_wait.stdout).unwrap().trim(),
        "✓ Waited 20ms"
    );

    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn wait_conditions_require_one_valid_input() {
    for args in [
        vec!["wait"],
        vec!["wait", "--load", "idle"],
        vec!["wait", "--text", " "],
        vec!["wait", "--url", "foo", "#x"],
        vec!["wait", "--visible", "#x", "--ready", "#y"],
        vec!["wait", "--text", "ok", "--timeout-ms", "0"],
    ] {
        let out = browser_cli(&args, &[]);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn browser_wait_checks_each_condition_on_the_selected_tab() {
    let (runtime, listener) = browser_runtime("wait-conditions");
    let cases = [
        ("visible", "#form"),
        ("ready", "#submit"),
        ("text", "Your \"item\""),
        ("url", "/done"),
        ("load", "interactive"),
    ];
    let server = std::thread::spawn(move || {
        for (kind, target) in cases {
            let argument = format!(
                r#"{{"kind":"{kind}","target":{}}}"#,
                serde_json::json!(target)
            );
            let expected = serde_json::json!({"tab":7,"command":"wait_state","argument":argument});
            if kind == "url" {
                reply_text_to_browser_request(&listener, expected.clone(), "false");
            }
            reply_text_to_browser_request(&listener, expected, "true");
        }
    });
    for (kind, target) in cases {
        let out = browser_cli(
            &[
                "--browser",
                "browser",
                "--tab",
                "7",
                "wait",
                &format!("--{kind}"),
                target,
                "--timeout-ms",
                "1500",
            ],
            &[("XDG_RUNTIME_DIR", runtime.to_str().unwrap())],
        );
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            format!("✓ Condition met: {kind}")
        );
    }
    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn agent_wait_deadline_includes_a_stalled_probe() {
    let (runtime, listener) = agent_runtime("wait-deadline");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let start = std::time::Instant::now();
    let out = browser_cli(
        &[
            "--browser",
            "agent",
            "--tab",
            "9",
            "wait",
            "#absent",
            "--timeout-ms",
            "100",
        ],
        &env,
    );
    assert!(!out.status.success());
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
    assert!(out.stdout.is_empty());
    assert!(
        String::from_utf8_lossy(&out.stderr)
            .contains("Timed out after 100ms waiting for attached: #absent")
    );
    drop(listener);
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn agent_back_forward_reload_and_get_count_send_expected_requests() {
    let (runtime, listener) = agent_runtime("nav-and-count");
    let env = [("XDG_RUNTIME_DIR", runtime.to_str().unwrap())];
    let server = std::thread::spawn(move || {
        for command in ["back", "forward", "reload"] {
            reply_text_to_browser_request(
                &listener,
                serde_json::json!({"tab": 9, "command": command, "argument": ""}),
                "ok",
            );
        }
        reply_text_to_browser_request(
            &listener,
            serde_json::json!({"tab": 9, "command": "count", "argument": ".item"}),
            "4",
        );
    });

    for (args, expected_stdout) in [
        (vec!["--browser", "agent", "--tab", "9", "back"], "✓ Back"),
        (
            vec!["--browser", "agent", "--tab", "9", "forward"],
            "✓ Forward",
        ),
        (
            vec!["--browser", "agent", "--tab", "9", "reload"],
            "✓ Reloaded",
        ),
        (
            vec!["--browser", "agent", "--tab", "9", "get", "count", ".item"],
            "4",
        ),
    ] {
        let out = browser_cli(&args, &env);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            expected_stdout
        );
    }

    server.join().unwrap();
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn a_failed_binding_reports_the_tab_that_was_created() {
    let (runtime, listener) = browser_runtime("bind-failure");
    let state = runtime.join("state");
    std::fs::write(&state, "not a directory").unwrap();
    let server = std::thread::spawn(move || {
        reply_to_browser_request(
            &listener,
            serde_json::json!({"tab": 0, "command": "new", "argument": ""}),
            serde_json::json!({"id": 9, "title": "", "url": "about:blank", "loaded": true, "instance": "daemon-1"}),
        );
    });
    let output = browser_cli(
        &["--browser", "browser", "--session", "s", "tabs", "new"],
        &[
            ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
            ("XDG_STATE_HOME", state.to_str().unwrap()),
        ],
    );
    server.join().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("Tab 9 is open"), "{stderr}");
    std::fs::remove_dir_all(runtime).unwrap();
}
