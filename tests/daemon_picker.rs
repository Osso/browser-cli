use serde_json::{Value, json};
use std::fs::{self, DirBuilder};
use std::future::Future;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::process::Command;
use tokio::time::{Duration, timeout};

const ATTACH: &[&str] = &["attach", "@e7"];
const GRANTS: [&str; 2] = ["g1", "g2"];
const DEADLINE: Duration = Duration::from_secs(10);
static NEXT_RUNTIME: AtomicUsize = AtomicUsize::new(0);

struct PickerDaemon {
    backend: &'static str,
    runtime: PathBuf,
    listener: UnixListener,
}

impl PickerDaemon {
    async fn bind_session(backend: &'static str, socket_dir: &str) -> Self {
        let id = NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed);
        let runtime = std::env::temp_dir().join(format!("bcli-picker-{}-{id}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        let socket_dir = runtime.join(socket_dir);
        fs::create_dir(&socket_dir).unwrap();
        let listener = UnixListener::bind(socket_dir.join("shared-tab.sock")).unwrap();
        let daemon = Self {
            backend,
            runtime,
            listener,
        };
        let output = daemon.run(&["tabs", "new"], daemon.serve_new_tab()).await;
        assert!(output.status.success(), "{backend}: {output:?}");
        daemon
    }

    async fn run(&self, args: &[&str], serve: impl Future<Output = ()>) -> Output {
        let child = Command::new(env!("CARGO_BIN_EXE_browser-cli"))
            .args(["--browser", self.backend, "--session", "picker"])
            .args(args)
            .env("HOME", &self.runtime)
            .env("XDG_CONFIG_HOME", &self.runtime)
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("XDG_STATE_HOME", &self.runtime)
            .env_remove("BROWSER_CLI_BROWSER")
            .env_remove("BROWSER_CLI_TAB")
            .env_remove("BROWSER_CLI_SESSION")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let exchange = async { tokio::join!(child.wait_with_output(), serve).0.unwrap() };
        timeout(DEADLINE, exchange)
            .await
            .unwrap_or_else(|_| panic!("{} {args:?} socket exchange timed out", self.backend))
    }

    async fn accept(&self) -> BufReader<UnixStream> {
        BufReader::new(self.listener.accept().await.unwrap().0)
    }

    async fn serve_new_tab(&self) {
        let mut stream = self.accept().await;
        expect_request(
            &mut stream,
            json!({"command": "new", "tab": 0, "argument": ""}),
        )
        .await;
        let tab =
            json!({"id": 9, "title": "", "url": "about:blank", "loaded": false, "instance": "i1"});
        reply(&mut stream, text_result(&tab.to_string())).await;
    }

    async fn pick(&self, response: Value) -> BufReader<UnixStream> {
        let mut stream = self.accept().await;
        expect_request(&mut stream, request("pick_files", json!({"target": "@e7"}))).await;
        reply(&mut stream, response).await;
        stream
    }

    async fn assert_no_new_connection(&self) {
        assert!(
            timeout(Duration::from_millis(50), self.listener.accept())
                .await
                .is_err(),
            "{}: unexpected daemon connection",
            self.backend
        );
    }
}

impl Drop for PickerDaemon {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.runtime) {
            eprintln!("Cannot remove {}: {error}", self.runtime.display());
        }
    }
}

fn request(command: &str, argument: Value) -> Value {
    json!({"command": command, "tab": 9, "instance": "i1", "argument": argument})
}

fn text_result(result: &str) -> Value {
    json!({"ok": true, "result": result})
}

fn picked_grants(expires_in_ms: u32) -> Value {
    text_result(&json!({"files": GRANTS, "expiresInMs": expires_in_ms}).to_string())
}

async fn expect_request(stream: &mut BufReader<UnixStream>, expected: Value) {
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert!(
        line.ends_with('\n'),
        "expected a newline-terminated request: {line:?}"
    );
    let mut actual: Value = serde_json::from_str(&line).unwrap();
    let argument = actual["argument"]
        .as_str()
        .expect("wire argument must be text");
    if expected["argument"].is_object() {
        actual["argument"] =
            serde_json::from_str(argument).expect("wire argument must encode JSON");
    }
    assert_eq!(actual, expected);
}

async fn expect_attach(stream: &mut BufReader<UnixStream>) {
    expect_request(
        stream,
        request("attach", json!({"target": "@e7", "files": GRANTS})),
    )
    .await;
}

async fn reply(stream: &mut BufReader<UnixStream>, response: Value) {
    stream
        .get_mut()
        .write_all(format!("{response}\n").as_bytes())
        .await
        .unwrap();
}

fn assert_attach_failed(output: &Output) -> String {
    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.is_empty(), "{output:?}");
    for grant in GRANTS {
        assert!(!stderr.contains(grant), "grant echoed to stderr: {stderr}");
    }
    stderr.into_owned()
}

#[tokio::test]
async fn attaches_picked_grants_on_the_same_connection_without_echoing_them() {
    let daemon = PickerDaemon::bind_session("browser", "browser").await;
    let output = daemon
        .run(ATTACH, async {
            let mut stream = daemon.pick(picked_grants(30_000)).await;
            expect_attach(&mut stream).await;
            reply(&mut stream, text_result("ok")).await;
        })
        .await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        std::str::from_utf8(&output.stdout).unwrap(),
        "✓ Attached 2 files\n"
    );
    assert!(output.stderr.is_empty(), "{output:?}");
    daemon.assert_no_new_connection().await;
}

#[tokio::test]
async fn rejects_unavailable_picker_invalid_payload_and_zero_expiry_without_attaching() {
    let daemon = PickerDaemon::bind_session("browser", "browser").await;
    let cases = [
        ("unavailable", json!({"ok": false, "error": "unavailable"})),
        ("malformed result", text_result("not JSON")),
        (
            "invalid grant list",
            text_result(r#"{"files":["g1",7],"expiresInMs":30000}"#),
        ),
        ("zero expiry", picked_grants(0)),
    ];
    for (case, response) in cases {
        let output = daemon
            .run(ATTACH, async {
                let mut stream = daemon.pick(response).await;
                let mut extra = String::new();
                stream.read_line(&mut extra).await.unwrap();
                assert!(extra.is_empty(), "{case}: unexpected request {extra:?}");
            })
            .await;
        let stderr = assert_attach_failed(&output);
        if case == "unavailable" {
            assert!(
                stderr.to_ascii_lowercase().contains("unavailable"),
                "{stderr}"
            );
        }
        daemon.assert_no_new_connection().await;
    }
}

#[tokio::test]
async fn does_not_replay_attach_when_the_daemon_disconnects_before_replying() {
    let daemon = PickerDaemon::bind_session("browser", "browser").await;
    let output = daemon
        .run(ATTACH, async {
            let mut stream = daemon.pick(picked_grants(30_000)).await;
            expect_attach(&mut stream).await;
            // Drop the connection after receiving attach, without confirming its outcome.
        })
        .await;
    assert_attach_failed(&output);
    daemon.assert_no_new_connection().await;
}

#[tokio::test]
async fn refuses_command_line_paths_in_both_daemon_backends_without_contacting_the_daemon() {
    for (backend, socket_dir) in [("browser", "browser"), ("agent", "browser-agent")] {
        let daemon = PickerDaemon::bind_session(backend, socket_dir).await;
        let path = daemon.runtime.join("synthetic-upload.txt");
        fs::write(&path, b"synthetic fixture").unwrap();
        let output = daemon
            .run(&["attach", "@e7", path.to_str().unwrap()], async {})
            .await;
        let stderr = assert_attach_failed(&output);
        assert!(
            stderr.to_ascii_lowercase().contains("path"),
            "{backend}: {stderr}"
        );
        daemon.assert_no_new_connection().await;
    }
}
