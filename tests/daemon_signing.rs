//! Every Browser and Agent daemon request carries its own Pi capability token.
//! A stand-in `pi` (tests/bin/pi) logs each signing call and returns a fixed token.

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs::{self, DirBuilder};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixListener;
use tokio::process::Command;
use tokio::time::{Duration, timeout};

const BACKENDS: [(&str, &str); 2] = [("browser", "browser"), ("agent", "browser-agent")];
const TOKEN: &str = "pcap1.stand-in-payload.stand-in-signature";
const REFUSING_SIGNER: &str = "#!/bin/sh\nprintf '%s\\n' 'pi server: not_allowed: Browser use is off for this session' >&2\nexit 1\n";
const DEADLINE: Duration = Duration::from_secs(10);
static NEXT_RUNTIME: AtomicUsize = AtomicUsize::new(0);

struct Daemon {
    backend: &'static str,
    runtime: PathBuf,
    listener: UnixListener,
    path: String,
}

impl Daemon {
    fn bind(backend: &'static str, socket_dir: &str) -> Self {
        let id = NEXT_RUNTIME.fetch_add(1, Ordering::Relaxed);
        let runtime = std::env::temp_dir().join(format!("bcli-sign-{}-{id}", std::process::id()));
        DirBuilder::new().mode(0o700).create(&runtime).unwrap();
        fs::create_dir(runtime.join(socket_dir)).unwrap();
        let listener =
            UnixListener::bind(runtime.join(socket_dir).join("shared-tab.sock")).unwrap();
        let path = format!(
            "{}/tests/bin:{}",
            env!("CARGO_MANIFEST_DIR"),
            std::env::var("PATH").unwrap_or_default()
        );
        Self {
            backend,
            runtime,
            listener,
            path,
        }
    }

    /// Replace the stand-in signer with `script` for this daemon's runs.
    fn install_signer(&mut self, script: &str) {
        let bin = self.runtime.join("bin");
        fs::create_dir(&bin).unwrap();
        fs::write(bin.join("pi"), script).unwrap();
        fs::set_permissions(bin.join("pi"), fs::Permissions::from_mode(0o700)).unwrap();
        self.path = bin.display().to_string();
    }

    fn sign_log(&self) -> PathBuf {
        self.runtime.join("sign.log")
    }

    /// Signing calls so far, each as its argument list; the log is consumed.
    fn take_signing_calls(&self) -> Vec<Vec<String>> {
        let log = fs::read_to_string(self.sign_log()).unwrap_or_default();
        let _ = fs::remove_file(self.sign_log());
        log.split_terminator("\n\n")
            .map(|call| call.lines().map(str::to_owned).collect())
            .collect()
    }

    /// Run the CLI from `cwd`, answering each expected request with its response.
    async fn run(&self, cwd: &Path, args: &[&str], exchanges: &[(Value, Value)]) -> Output {
        let child = Command::new(env!("CARGO_BIN_EXE_browser-cli"))
            .args(["--browser", self.backend])
            .args(args)
            .current_dir(cwd)
            .env("HOME", &self.runtime)
            .env("PATH", &self.path)
            .env("BROWSER_CLI_TEST_SIGN_LOG", self.sign_log())
            .env("XDG_RUNTIME_DIR", &self.runtime)
            .env("XDG_STATE_HOME", &self.runtime)
            .env_remove("BROWSER_CLI_BROWSER")
            .env_remove("BROWSER_CLI_SESSION")
            .env_remove("BROWSER_CLI_TAB")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let serve = async {
            for (expected, response) in exchanges {
                self.reply(expected, response).await;
            }
        };
        let exchange = async { tokio::join!(child.wait_with_output(), serve).0.unwrap() };
        let output = timeout(DEADLINE, exchange)
            .await
            .unwrap_or_else(|_| panic!("{} {args:?} timed out", self.backend));
        self.assert_no_new_connection().await;
        output
    }

    async fn reply(&self, expected: &Value, response: &Value) {
        let mut stream = BufReader::new(self.listener.accept().await.unwrap().0);
        let mut line = String::new();
        stream.read_line(&mut line).await.unwrap();
        let mut request: Value = serde_json::from_str(&line).unwrap();
        let token = request.as_object_mut().unwrap().remove("capability");
        assert_eq!(
            token,
            Some(TOKEN.into()),
            "{}: unsigned request",
            self.backend
        );
        assert_eq!(&request, expected, "{} request", self.backend);
        let response = format!("{response}\n");
        stream
            .get_mut()
            .write_all(response.as_bytes())
            .await
            .unwrap();
    }

    async fn assert_no_new_connection(&self) {
        let extra = timeout(Duration::from_millis(50), self.listener.accept()).await;
        assert!(
            extra.is_err(),
            "{}: unexpected daemon connection",
            self.backend
        );
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.runtime) {
            eprintln!("Cannot remove {}: {error}", self.runtime.display());
        }
    }
}

fn signing_call(command: &str, tab: &str, instance: &str, argument: &str) -> Vec<String> {
    let digest: String = Sha256::digest(argument.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let mut call: Vec<String> = ["server", "capability", "sign", "--verifier", "browser"]
        .map(str::to_owned)
        .into();
    for op in [
        format!("command={command}"),
        format!("tab={tab}"),
        format!("instance={instance}"),
        format!("argument={digest}"),
    ] {
        call.extend(["--op".to_owned(), op]);
    }
    call
}

fn ok(result: &str) -> Value {
    json!({"ok": true, "result": result})
}

fn assert_no_token(output: &Output) {
    for stream in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(stream);
        assert!(!text.contains("pcap1."), "token echoed: {text}");
    }
}

#[tokio::test]
async fn enpass_fill_signs_only_the_selected_instance() {
    let daemon = Daemon::bind("browser", "browser");
    let origin = "https://example.test";
    let args = [
        "--tab",
        "9",
        "enpass-fill",
        "--origin",
        origin,
        "--username",
        "fixture",
    ];
    let list = json!({"tab":0,"command":"list","argument":""});
    let other = json!({"id":8,"title":"","url":origin,"loaded":true,"instance":"other"});
    let tab = json!({"id":9,"title":"","url":origin,"loaded":true,"instance":"selected"});
    let argument = json!({"origin":origin,"username":"fixture"}).to_string();
    let fill = json!({"tab":9,"instance":"selected","command":"enpass_fill","argument":argument});
    let tabs = json!([other, tab]).to_string();
    let output = daemon
        .run(
            &daemon.runtime,
            &args,
            &[(list.clone(), ok(&tabs)), (fill, ok("filled"))],
        )
        .await;
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        daemon.take_signing_calls(),
        [
            signing_call("list", "0", "none", ""),
            signing_call("enpass_fill", "9", "selected", &argument)
        ]
    );

    let mut empty = tab;
    empty["instance"] = "".into();
    for response in [
        ok(&json!([other]).to_string()),
        ok(&json!([empty]).to_string()),
        json!({"ok":false,"error":"do-not-print"}),
    ] {
        let output = daemon
            .run(&daemon.runtime, &args, &[(list.clone(), response)])
            .await;
        assert!(!output.status.success());
        assert!(!String::from_utf8_lossy(&output.stderr).contains("do-not-print"));
        assert_eq!(
            daemon.take_signing_calls(),
            [signing_call("list", "0", "none", "")]
        );
    }
}

#[tokio::test]
async fn enpass_item_is_sent_and_signed_for_both_actions() {
    let daemon = Daemon::bind("browser", "browser");
    let origin = "https://example.test";
    let item = "0b9d1c52-7e3a-4f60-8a1b-2c3d4e5f6a7b";
    let argument = json!({"origin":origin,"username":"fixture","item":item}).to_string();
    let tabs =
        json!([{"id":9,"title":"","url":origin,"loaded":true,"instance":"selected"}]).to_string();
    for (action, command, result) in [
        ("enpass-fill", "enpass_fill", "filled"),
        ("enpass-second-step", "enpass_second_step", "code filled"),
    ] {
        let mut args = vec!["--tab", "9", action, "--origin", origin];
        args.extend(["--username", "fixture", "--item", item]);
        let list = json!({"tab":0,"command":"list","argument":""});
        let request = json!({"tab":9,"instance":"selected","command":command,"argument":argument});
        let output = daemon
            .run(
                &daemon.runtime,
                &args,
                &[(list, ok(&tabs)), (request, ok(result))],
            )
            .await;
        assert!(output.status.success(), "{action}: {output:?}");
        assert_eq!(
            daemon.take_signing_calls(),
            [
                signing_call("list", "0", "none", ""),
                signing_call(command, "9", "selected", &argument)
            ]
        );
    }
}

#[tokio::test]
async fn each_request_is_signed_with_its_own_command_tab_instance_and_argument() {
    for (backend, socket_dir) in BACKENDS {
        let daemon = Daemon::bind(backend, socket_dir);
        let tab =
            json!({"id": 9, "title": "", "url": "about:blank", "loaded": true, "instance": "i1"});
        let new = daemon
            .run(
                &daemon.runtime,
                &["--session", "s", "tabs", "new"],
                &[(
                    json!({"tab": 0, "command": "new", "argument": ""}),
                    ok(&tab.to_string()),
                )],
            )
            .await;
        assert!(new.status.success(), "{backend}: {new:?}");
        let click = json!({"tab": 9, "instance": "i1", "command": "click", "argument": "#go"});
        let url = json!({"tab": 9, "instance": "i1", "command": "url", "argument": ""});
        for (args, request, result) in [
            (
                &["--session", "s", "click", "#go"][..],
                click,
                r#"{"opened":[]}"#,
            ),
            (
                &["--session", "s", "get", "url"][..],
                url,
                "https://a.test/",
            ),
        ] {
            let output = daemon
                .run(&daemon.runtime, args, &[(request, ok(result))])
                .await;
            assert!(output.status.success(), "{backend}: {output:?}");
            assert_no_token(&output);
        }
        let by_tab = daemon
            .run(
                &daemon.runtime,
                &["--tab", "9", "get", "title"],
                &[(
                    json!({"tab": 9, "command": "title", "argument": ""}),
                    ok("T"),
                )],
            )
            .await;
        assert!(by_tab.status.success(), "{backend}: {by_tab:?}");
        assert_eq!(
            daemon.take_signing_calls(),
            [
                signing_call("new", "0", "none", ""),
                signing_call("click", "9", "i1", "#go"),
                signing_call("url", "9", "i1", ""),
                signing_call("title", "9", "none", ""),
            ],
            "{backend}"
        );
    }
}

#[tokio::test]
async fn attach_sends_and_signs_absolute_paths_and_counts_the_files() {
    for (backend, socket_dir) in BACKENDS {
        let daemon = Daemon::bind(backend, socket_dir);
        let cwd = daemon.runtime.join("work");
        fs::create_dir(&cwd).unwrap();
        let argument = json!({
            "target": "#upload",
            "files": [cwd.join("a.txt"), PathBuf::from("/srv/b.png")],
        })
        .to_string();
        let output = daemon
            .run(
                &cwd,
                &["--tab", "9", "attach", "#upload", "a.txt", "/srv/b.png"],
                &[(
                    json!({"tab": 9, "command": "attach", "argument": argument}),
                    ok("ok"),
                )],
            )
            .await;
        assert!(output.status.success(), "{backend}: {output:?}");
        assert_eq!(
            output.stdout, b"\xe2\x9c\x93 Attached 2 files\n",
            "{backend}"
        );
        assert_no_token(&output);
        assert_eq!(
            daemon.take_signing_calls(),
            [signing_call("attach", "9", "none", &argument)],
            "{backend}"
        );
    }
}

#[tokio::test]
async fn attach_relays_the_daemon_file_rule() {
    let daemon = Daemon::bind("browser", "browser");
    let argument = json!({"target": "#f", "files": ["/missing"]}).to_string();
    let output = daemon
        .run(
            &daemon.runtime,
            &["--tab", "9", "attach", "#f", "/missing"],
            &[(
                json!({"tab": 9, "command": "attach", "argument": argument}),
                json!({"ok": false, "error": "file unavailable"}),
            )],
        )
        .await;
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert_eq!(output.stderr, b"Error: Browser attach: file unavailable\n");
}

#[tokio::test]
async fn a_refused_signature_sends_nothing_to_the_daemon() {
    for (backend, socket_dir) in BACKENDS {
        let mut daemon = Daemon::bind(backend, socket_dir);
        daemon.install_signer(REFUSING_SIGNER);
        for args in [&["tabs", "list"][..], &["--tab", "9", "click", "#go"][..]] {
            let output = daemon.run(&daemon.runtime, args, &[]).await;
            assert!(!output.status.success(), "{backend}: {output:?}");
            assert!(output.stdout.is_empty());
            assert_eq!(
                String::from_utf8_lossy(&output.stderr),
                "Error: Browser operation was not signed: pi server: not_allowed: Browser use is off for this session\n",
                "{backend} {args:?}"
            );
        }
    }
}
