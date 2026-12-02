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
fn shared_browser_requires_an_explicit_tab_and_rejects_sessions() {
    let missing_tab = browser_cli(
        &["--browser", "shared", "get", "url"],
        &[("XDG_RUNTIME_DIR", "/tmp")],
    );
    assert!(!missing_tab.status.success());
    assert!(
        String::from_utf8(missing_tab.stderr)
            .unwrap()
            .contains("--tab <id> is required")
    );

    let session_only = browser_cli(
        &["--browser", "shared", "--session", "agent", "get", "url"],
        &[("XDG_RUNTIME_DIR", "/tmp")],
    );
    assert!(!session_only.status.success());
    assert!(
        String::from_utf8(session_only.stderr)
            .unwrap()
            .contains("does not support --session")
    );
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
fn shared_email_fill_uses_explicit_tab_and_never_echoes_identifier_or_daemon_errors() {
    let runtime =
        std::env::temp_dir().join(format!("browser-cli-shared-cli-{}", std::process::id()));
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
        let mut stream = reader.into_inner();
        stream
            .write_all(b"{\"ok\":true,\"result\":\"reader@example.com secret detail\"}\n")
            .unwrap();
        request
    });

    let output = browser_cli(
        &[
            "--browser",
            "shared",
            "--tab",
            "9",
            "fill",
            "input[type=email]",
            "reader@example.com",
        ],
        &[
            ("XDG_RUNTIME_DIR", runtime.to_str().unwrap()),
            ("BROWSER_CLI_SESSION", "injected"),
        ],
    );
    let request = server.join().unwrap();
    assert_eq!(request["tab"], 9);
    assert_eq!(request["command"], "email");
    assert_eq!(request["argument"], "reader@example.com");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert_eq!(stdout.trim(), "Email identifier entered");
    assert!(!stdout.contains("reader@example.com"));
    assert!(output.stderr.is_empty());
    std::fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn shared_browser_rejects_password_fill_before_connecting() {
    let output = browser_cli(
        &[
            "--browser",
            "shared",
            "--tab",
            "9",
            "fill",
            "input[type=password]",
            "secret",
        ],
        &[("XDG_RUNTIME_DIR", "/tmp")],
    );
    assert!(!output.status.success());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("Only fill 'input[type=email]'")
    );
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
