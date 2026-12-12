use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::{Duration, timeout};

use crate::{Command, GetCommand, TabsCommand};

const SHARED_SOCKET_RELATIVE_PATH: &str = "browser/shared-tab.sock";
const AGENT_SOCKET_RELATIVE_PATH: &str = "browser-agent/shared-tab.sock";
const SHARED_SESSION_STORE_DIR: &str = "browser-cli/shared-sessions";
const AGENT_SESSION_STORE_DIR: &str = "browser-cli/agent-sessions";
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const ENPASS_FILL_TIMEOUT: Duration = Duration::from_secs(70);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedBackend {
    Shared,
    Agent,
}

impl SharedBackend {
    fn socket_relative_path(self) -> &'static str {
        match self {
            Self::Shared => SHARED_SOCKET_RELATIVE_PATH,
            Self::Agent => AGENT_SOCKET_RELATIVE_PATH,
        }
    }

    fn session_store_dir(self) -> &'static str {
        match self {
            Self::Shared => SHARED_SESSION_STORE_DIR,
            Self::Agent => AGENT_SESSION_STORE_DIR,
        }
    }

    fn flag_name(self) -> &'static str {
        match self {
            Self::Shared => "shared",
            Self::Agent => "agent",
        }
    }
}

#[derive(Serialize)]
struct Request<'a> {
    tab: u64,
    command: &'a str,
    argument: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    instance: Option<&'a str>,
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    result: Option<serde_json::Value>,
    error: Option<serde_json::Value>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SharedTab {
    id: u64,
    title: String,
    url: String,
    loaded: bool,
    instance: String,
}

fn socket_path(backend: SharedBackend, runtime_dir: Option<std::ffi::OsString>) -> Result<PathBuf> {
    let flag = backend.flag_name();
    let runtime_dir =
        runtime_dir.with_context(|| format!("XDG_RUNTIME_DIR is required for --browser {flag}"))?;
    let runtime_dir = PathBuf::from(runtime_dir);
    if !runtime_dir.is_absolute() {
        bail!("XDG_RUNTIME_DIR must be an absolute path for --browser {flag}");
    }
    Ok(runtime_dir.join(backend.socket_relative_path()))
}

async fn send(
    backend: SharedBackend,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let socket = socket_path(backend, std::env::var_os("XDG_RUNTIME_DIR"))?;
    let deadline = if command == "enpass_fill" {
        ENPASS_FILL_TIMEOUT
    } else {
        IO_TIMEOUT
    };
    timeout(
        deadline,
        send_to_socket(&socket, tab, command, argument, instance),
    )
    .await
    .context("Shared browser socket I/O timed out")?
}

pub async fn run(
    backend: SharedBackend,
    command: Command,
    tab: Option<String>,
    session: Option<String>,
    json: bool,
) -> Result<()> {
    match command {
        Command::Tabs {
            action: TabsCommand::List,
        } => list_tabs(backend, tab.as_deref(), session.as_deref(), json).await,
        Command::Tabs {
            action: TabsCommand::New { url },
        } => {
            new_tab(
                backend,
                tab.as_deref(),
                session.as_deref(),
                url.as_deref(),
                json,
            )
            .await
        }
        Command::Tabs {
            action: TabsCommand::Switch { index },
        } => switch_shared_session(backend, session, index).await,
        Command::Tabs { .. } => bail!(
            "Only tabs list, tabs new and tabs switch are supported by --browser {}",
            backend.flag_name()
        ),
        Command::Open { url } => open_url(backend, tab, session, &url).await,
        command => run_page_command(backend, command, tab, session, json).await,
    }
}

async fn open_url(
    backend: SharedBackend,
    tab: Option<String>,
    session: Option<String>,
    url: &str,
) -> Result<()> {
    let target_url = crate::commands::open_target_url(url);
    match (tab, session) {
        (Some(_), Some(_)) => bail!("Pass either --tab or --session, not both"),
        (Some(tab_id), None) => {
            let id = tab_id
                .parse::<u64>()
                .context("--tab must be a numeric shared-browser tab ID")?;
            navigate_tab(backend, id, None, &target_url).await
        }
        (None, Some(key)) => open_session_url(backend, &key, &target_url).await,
        (None, None) => bail!(
            "Pass --tab <id> or --session <key> for --browser {}",
            backend.flag_name()
        ),
    }
}

async fn open_session_url(backend: SharedBackend, session: &str, url: &str) -> Result<()> {
    if let Some((id, instance)) = live_session_binding(backend, session).await? {
        return navigate_tab(backend, id, Some(&instance), url).await;
    }
    let tab = request_new_tab(backend, url).await?;
    bind_session(backend, session, &tab)?;
    println!("{}", tab.url);
    Ok(())
}

async fn navigate_tab(
    backend: SharedBackend,
    tab_id: u64,
    instance: Option<&str>,
    url: &str,
) -> Result<()> {
    let result = send(backend, tab_id, "open", url, instance).await?;
    let text = result
        .as_str()
        .context("Shared browser response result is not text")?;
    println!("{text}");
    Ok(())
}

async fn live_session_binding(
    backend: SharedBackend,
    session: &str,
) -> Result<Option<(u64, String)>> {
    let Some(bound) = session_store(backend)?.bound_target(session)? else {
        return Ok(None);
    };
    let Some((id, instance)) = parse_binding(&bound) else {
        return Ok(None);
    };
    let tabs = request_tabs(backend).await?;
    let is_live = tabs
        .iter()
        .any(|tab| tab.id == id && tab.instance == instance);
    Ok(is_live.then(|| (id, instance.to_string())))
}

fn parse_binding(bound: &str) -> Option<(u64, &str)> {
    let (id, instance) = bound.split_once(':')?;
    let id = id.parse::<u64>().ok()?;
    (!instance.is_empty()).then_some((id, instance))
}

async fn switch_shared_session(
    backend: SharedBackend,
    session: Option<String>,
    index: usize,
) -> Result<()> {
    let session = session.with_context(|| {
        format!(
            "--browser {} tabs switch requires --session <key>",
            backend.flag_name()
        )
    })?;
    switch_session(backend, &session, index).await
}

async fn run_page_command(
    backend: SharedBackend,
    command: Command,
    tab: Option<String>,
    session: Option<String>,
    json: bool,
) -> Result<()> {
    let (tab_id, instance) = resolve_tab(backend, tab, session).await?;
    let (name, argument) = command_request(backend, command)?;
    let result = send(backend, tab_id, name, &argument, instance.as_deref()).await?;
    if name == "enpass_fill" {
        if result.as_str() != Some("filled") {
            bail!("Enpass fill was not confirmed");
        }
        println!("✓ Enpass fill completed");
    } else if matches!(name, "fill" | "type") {
        println!("✓ {name}");
    } else {
        let text = result
            .as_str()
            .context("Shared browser response result is not text")?;
        if json && matches!(name, "title" | "url") {
            println!("{}", serde_json::json!({(name): text}));
        } else {
            println!("{text}");
        }
    }
    Ok(())
}

async fn list_tabs(
    backend: SharedBackend,
    tab: Option<&str>,
    session: Option<&str>,
    json: bool,
) -> Result<()> {
    let tabs = request_tabs(backend).await?;
    let selected = match (tab, session) {
        (Some(id), _) => Some(
            id.parse::<u64>()
                .context("--tab must be a numeric shared-browser tab ID")?,
        ),
        (None, Some(key)) => session_store(backend)?
            .bound_target(key)?
            .and_then(|bound| {
                let (id, expected_instance) = parse_binding(&bound)?;
                tabs.iter()
                    .any(|item| item.id == id && item.instance == expected_instance)
                    .then_some(id)
            }),
        (None, None) => None,
    };
    let targets = tabs
        .iter()
        .map(|item| crate::cdp::TargetJson {
            id: item.id.to_string(),
            title: item.title.clone(),
            url: item.url.clone(),
            r#type: "page".to_string(),
            web_socket_debugger_url: None,
        })
        .collect::<Vec<_>>();
    let selected = selected.map(|id| id.to_string());
    print!(
        "{}",
        crate::commands::format_tab_list(&targets, selected.as_deref(), json)?
    );
    Ok(())
}

async fn request_tabs(backend: SharedBackend) -> Result<Vec<SharedTab>> {
    let value = send(backend, 0, "list", "", None).await?;
    let rows = value
        .as_str()
        .context("Shared browser returned an invalid list response")?;
    serde_json::from_str(rows)
        .map_err(|_| anyhow::anyhow!("Shared browser returned an invalid tab list"))
}

async fn request_new_tab(backend: SharedBackend, argument: &str) -> Result<SharedTab> {
    let result = send(backend, 0, "new", argument, None).await?;
    let row = result
        .as_str()
        .context("Shared browser returned an invalid new tab response")?;
    serde_json::from_str(row)
        .map_err(|_| anyhow::anyhow!("Shared browser returned an invalid new tab row"))
}

async fn new_tab(
    backend: SharedBackend,
    tab: Option<&str>,
    session: Option<&str>,
    url: Option<&str>,
    json: bool,
) -> Result<()> {
    if tab.is_some() {
        bail!("--tab cannot be used with tabs new");
    }
    let argument = url
        .map(crate::commands::open_target_url)
        .unwrap_or_default();
    let tab = request_new_tab(backend, &argument).await?;
    if let Some(key) = session {
        bind_session(backend, key, &tab)?;
    }
    if json {
        println!("{}", serde_json::to_string(&tab)?);
    } else {
        let suffix = session
            .map(|key| format!(" for session {key}"))
            .unwrap_or_default();
        println!("✓ Opened tab [{}]{suffix}", tab.id);
    }
    Ok(())
}

async fn switch_session(backend: SharedBackend, session: &str, index: usize) -> Result<()> {
    let tabs = request_tabs(backend).await?;
    let tab = tabs.get(index).context("Tab index out of range")?;
    bind_session(backend, session, tab)?;
    println!("✓ Session now uses tab {index}: {} [{}]", tab.title, tab.id);
    Ok(())
}

fn bind_session(backend: SharedBackend, session: &str, tab: &SharedTab) -> Result<()> {
    session_store(backend)?.bind(session, &format!("{}:{}", tab.id, tab.instance))
}

async fn resolve_tab(
    backend: SharedBackend,
    tab: Option<String>,
    session: Option<String>,
) -> Result<(u64, Option<String>)> {
    match (tab, session) {
        (Some(_), Some(_)) => bail!("Pass either --tab or --session, not both"),
        (Some(tab), None) => Ok((
            tab.parse()
                .context("--tab must be a numeric shared-browser tab ID")?,
            None,
        )),
        (None, Some(key)) => {
            let binding = session_store(backend)?
                .bound_target(&key)?
                .context("Shared session has no tab; run `tabs switch <index>` first")?;
            let (id, instance) = binding
                .split_once(':')
                .context("Invalid shared session binding")?;
            Ok((
                id.parse().context("Invalid shared session tab ID")?,
                Some(instance.to_string()),
            ))
        }
        (None, None) => bail!(
            "Pass --tab <id> or --session <key> for --browser {}",
            backend.flag_name()
        ),
    }
}

fn session_store(backend: SharedBackend) -> Result<crate::tab_target::SessionStore> {
    let state = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .map(|home| home.join(".local/state"))
        })
        .context("Cannot locate shared session store: HOME is not set")?;
    Ok(crate::tab_target::SessionStore::new(
        state.join(backend.session_store_dir()),
    ))
}

fn command_request(backend: SharedBackend, command: Command) -> Result<(&'static str, String)> {
    let request = match command {
        Command::EnpassFill { origin, username } => {
            ("enpass_fill", enpass_argument(&origin, &username)?)
        }
        Command::Open { url } => ("open", crate::commands::open_target_url(&url)),
        Command::Click { selector } => ("click", selector),
        Command::Fill { selector, text } => {
            ("fill", serde_json::json!([selector, text]).to_string())
        }
        Command::Type { selector, text } => {
            ("type", serde_json::json!([selector, text]).to_string())
        }
        Command::Press { key } => ("press", key),
        Command::Get { what } => get_request(backend, what)?,
        Command::Snapshot {
            interactive: true,
            compact: true,
            react: false,
            depth: None,
            filter: None,
            full: false,
            mini: false,
        } => ("snapshot", String::new()),
        _ => bail!(
            "Command is not supported by --browser {}",
            backend.flag_name()
        ),
    };
    Ok(request)
}

fn enpass_argument(origin: &str, username: &str) -> Result<String> {
    let url = reqwest::Url::parse(origin).map_err(|_| anyhow::anyhow!("Invalid Enpass origin"))?;
    let secure = url.scheme() == "https";
    let local = url.scheme() == "http" && url.host_str() == Some("localhost");
    if !(secure || local) || url.origin().ascii_serialization() != origin {
        bail!("Enpass origin must be an exact serialized HTTPS origin or HTTP localhost origin");
    }
    if username.is_empty() {
        bail!("Enpass username must not be empty");
    }
    Ok(serde_json::json!({"origin": origin, "username": username}).to_string())
}

fn get_request(backend: SharedBackend, what: GetCommand) -> Result<(&'static str, String)> {
    match what {
        GetCommand::Url => Ok(("url", String::new())),
        GetCommand::Title => Ok(("title", String::new())),
        GetCommand::Text { selector } => Ok(("text", selector.unwrap_or_default())),
        _ => bail!(
            "Command is not supported by --browser {}",
            backend.flag_name()
        ),
    }
}

async fn send_to_socket(
    socket: &PathBuf,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let mut stream = UnixStream::connect(socket).await.with_context(|| {
        format!(
            "Failed to connect to shared browser socket {}",
            socket.display()
        )
    })?;
    let request = serde_json::to_vec(&Request {
        tab,
        command,
        argument,
        instance,
    })?;
    if request.len() + 1 > MAX_REQUEST_BYTES {
        bail!("Shared browser request exceeds the message size limit");
    }
    write_request(&mut stream, &request).await?;
    let response = read_bounded_line(&mut stream).await?;
    let response: Response = serde_json::from_slice(&response)
        .map_err(|_| anyhow::anyhow!("Shared browser returned invalid JSON"))?;
    response_result(command, response)
}

/// Writes one newline-terminated request and closes the write side.
async fn write_request(stream: &mut UnixStream, request: &[u8]) -> Result<()> {
    stream
        .write_all(request)
        .await
        .context("Failed to write shared browser request")?;
    stream
        .write_all(b"\n")
        .await
        .context("Failed to finish shared browser request")?;
    stream
        .shutdown()
        .await
        .context("Failed to close shared browser request")
}

fn response_result(command: &str, response: Response) -> Result<serde_json::Value> {
    if response.ok {
        return response
            .result
            .context("Shared browser response has no result");
    }
    if command == "enpass_fill" {
        match response.error.as_ref().and_then(serde_json::Value::as_str) {
            Some("denied") => bail!("Enpass fill denied"),
            Some("unavailable") => bail!("Enpass fill unavailable"),
            _ => (),
        }
    }
    bail!("Shared browser command failed")
}

async fn read_bounded_line(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(stream).take((MAX_RESPONSE_BYTES + 1) as u64);
    let mut response = Vec::new();
    let bytes_read = reader
        .read_until(b'\n', &mut response)
        .await
        .context("Failed to read shared browser response")?;
    if response.last() == Some(&b'\n') {
        response.pop();
        if response.len() > MAX_RESPONSE_BYTES {
            bail!("Shared browser response exceeds the message size limit");
        }
        return Ok(response);
    }
    if bytes_read > MAX_RESPONSE_BYTES {
        bail!("Shared browser response exceeds the message size limit");
    }
    bail!("Shared browser closed the socket before completing its response")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::os::unix::fs::PermissionsExt;
    use tokio::net::UnixListener;

    fn temporary_socket() -> (PathBuf, PathBuf) {
        let directory = std::env::temp_dir().join(format!(
            "browser-cli-shared-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = directory.join("shared-tab.sock");
        (directory, socket)
    }

    #[tokio::test]
    async fn sends_request_and_preserves_json_array_result() {
        let (directory, socket) = temporary_socket();
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_bounded_line(&mut stream).await.unwrap();
            let request: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["tab"], 0);
            assert_eq!(request["command"], "list");
            assert_eq!(request["argument"], "");
            stream.write_all(b"{\"ok\":true,\"result\":\"[{\\\"id\\\":9,\\\"title\\\":\\\"T\\\",\\\"url\\\":\\\"https://example.com\\\",\\\"loaded\\\":true,\\\"instance\\\":\\\"i1\\\"}]\"}\n").await.unwrap();
        });
        let result = send_to_socket(&socket, 0, "list", "", None).await.unwrap();
        let tabs: Value = serde_json::from_str(result.as_str().unwrap()).unwrap();
        assert_eq!(tabs[0]["id"], 9);
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn rejects_oversized_replies() {
        let (directory, socket) = temporary_socket();
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _request = read_bounded_line(&mut stream).await.unwrap();
            stream
                .write_all(&vec![b'x'; MAX_RESPONSE_BYTES + 1])
                .await
                .unwrap();
        });
        let error = send_to_socket(&socket, 9, "url", "", None)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("exceeds the message size limit"));
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn returns_daemon_errors_without_exposing_details() {
        let (directory, socket) = temporary_socket();
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let _request = read_bounded_line(&mut stream).await.unwrap();
            stream
                .write_all(b"{\"ok\":false,\"error\":\"tab is protected\"}\n")
                .await
                .unwrap();
        });
        let error = send_to_socket(&socket, 9, "click", "#button", None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Shared browser command failed");
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn snapshot_argument_is_empty_and_open_url_matches_chromium_normalization() {
        let request = command_request(
            SharedBackend::Shared,
            Command::Snapshot {
                interactive: true,
                compact: true,
                react: false,
                depth: None,
                filter: None,
                full: false,
                mini: false,
            },
        )
        .unwrap();
        assert_eq!(request, ("snapshot", String::new()));
        assert_eq!(
            command_request(
                SharedBackend::Shared,
                Command::Open {
                    url: "example.com/path".into(),
                },
            )
            .unwrap(),
            ("open", "https://example.com/path".into())
        );
        assert_eq!(
            command_request(
                SharedBackend::Shared,
                Command::Open {
                    url: "http://example.com/path".into(),
                },
            )
            .unwrap(),
            ("open", "http://example.com/path".into())
        );
        assert!(
            command_request(
                SharedBackend::Shared,
                Command::Get {
                    what: GetCommand::Html {
                        selector: "main".into(),
                    },
                },
            )
            .is_err()
        );
    }

    #[test]
    fn runtime_directory_must_be_absolute() {
        assert!(
            socket_path(SharedBackend::Shared, None)
                .unwrap_err()
                .to_string()
                .contains("XDG_RUNTIME_DIR is required")
        );
        assert!(
            socket_path(SharedBackend::Shared, Some("relative".into()))
                .unwrap_err()
                .to_string()
                .contains("absolute path")
        );
        assert!(
            socket_path(SharedBackend::Shared, Some("/run/user/1000".into()))
                .unwrap()
                .ends_with(SHARED_SOCKET_RELATIVE_PATH)
        );
        assert!(
            socket_path(SharedBackend::Agent, Some("/run/user/1000".into()))
                .unwrap()
                .ends_with(AGENT_SOCKET_RELATIVE_PATH)
        );
    }

    #[test]
    fn fill_and_type_encode_selector_and_text_without_echoing_them() {
        for (command, expected_name) in [
            (
                Command::Fill {
                    selector: "input[type=password]".into(),
                    text: "sensitive".into(),
                },
                "fill",
            ),
            (
                Command::Type {
                    selector: "#search".into(),
                    text: "private query".into(),
                },
                "type",
            ),
        ] {
            let (name, argument) = command_request(SharedBackend::Shared, command).unwrap();
            assert_eq!(name, expected_name);
            let pair: serde_json::Value = serde_json::from_str(&argument).unwrap();
            assert_eq!(pair.as_array().unwrap().len(), 2);
        }
    }
}
