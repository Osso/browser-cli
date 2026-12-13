use anyhow::{Context, Result, bail};
use base64::Engine;
use image::ImageFormat;
use image::codecs::jpeg::JpegEncoder;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::{Duration, Instant, timeout};

use crate::{Command, GetCommand, TabsCommand};

const BROWSER_SOCKET_RELATIVE_PATH: &str = "browser/shared-tab.sock";
const AGENT_SOCKET_RELATIVE_PATH: &str = "browser-agent/shared-tab.sock";
const BROWSER_SESSION_STORE_DIR: &str = "browser-cli/shared-sessions";
const AGENT_SESSION_STORE_DIR: &str = "browser-cli/agent-sessions";
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_SCREENSHOT_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const ENPASS_FILL_TIMEOUT: Duration = Duration::from_secs(70);
const WAIT_SELECTOR_TIMEOUT: Duration = Duration::from_secs(30);
const WAIT_POLL_INTERVAL: Duration = Duration::from_millis(200);
const SCREENSHOT_JPEG_QUALITY: u8 = 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedBackend {
    Browser,
    Agent,
}

impl SharedBackend {
    fn socket_relative_path(self) -> &'static str {
        match self {
            Self::Browser => BROWSER_SOCKET_RELATIVE_PATH,
            Self::Agent => AGENT_SOCKET_RELATIVE_PATH,
        }
    }

    fn session_store_dir(self) -> &'static str {
        match self {
            Self::Browser => BROWSER_SESSION_STORE_DIR,
            Self::Agent => AGENT_SESSION_STORE_DIR,
        }
    }

    fn flag_name(self) -> &'static str {
        match self {
            Self::Browser => "browser",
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
struct BrowserTab {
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

async fn send_with_limit(
    socket: &Path,
    request: &Request<'_>,
    max_response_bytes: usize,
) -> Result<serde_json::Value> {
    let deadline = if request.command == "enpass_fill" {
        ENPASS_FILL_TIMEOUT
    } else {
        IO_TIMEOUT
    };
    timeout(
        deadline,
        send_to_socket_with_limit(socket, request, max_response_bytes),
    )
    .await
    .context("Browser socket I/O timed out")?
}

async fn send(
    backend: SharedBackend,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let socket = socket_path(backend, std::env::var_os("XDG_RUNTIME_DIR"))?;
    let max_response_bytes = if command == "screenshot" {
        MAX_SCREENSHOT_RESPONSE_BYTES
    } else {
        MAX_RESPONSE_BYTES
    };
    let request = Request {
        tab,
        command,
        argument,
        instance,
    };
    send_with_limit(&socket, &request, max_response_bytes).await
}

struct TargetSelection {
    tab: Option<String>,
    session: Option<String>,
}

enum WaitKind {
    Millis(u64),
    Selector(String),
}

pub async fn run(
    backend: SharedBackend,
    command: Command,
    tab: Option<String>,
    session: Option<String>,
    json: bool,
) -> Result<()> {
    let selection = TargetSelection { tab, session };
    match command {
        Command::Tabs { action } => run_tabs_command(backend, action, selection, json).await,
        Command::Open { url } => open_url(backend, selection, &url).await,
        Command::Screenshot { path, full } => {
            take_screenshot(backend, selection, &path, full).await
        }
        Command::Wait { target, url, load } => {
            let kind = parse_wait_kind(backend, target, url, load)?;
            wait_command(backend, selection, kind).await
        }
        command => run_page_command(backend, command, selection, json).await,
    }
}

async fn run_tabs_command(
    backend: SharedBackend,
    action: TabsCommand,
    selection: TargetSelection,
    json: bool,
) -> Result<()> {
    match action {
        TabsCommand::List => {
            list_tabs(
                backend,
                selection.tab.as_deref(),
                selection.session.as_deref(),
                json,
            )
            .await
        }
        TabsCommand::New { url } => {
            new_tab(
                backend,
                selection.tab.as_deref(),
                selection.session.as_deref(),
                url.as_deref(),
                json,
            )
            .await
        }
        TabsCommand::Switch { index } => {
            switch_browser_session(backend, selection.session, index).await
        }
        TabsCommand::Close => bail!(
            "Only tabs list, tabs new and tabs switch are supported by --browser {}",
            backend.flag_name()
        ),
    }
}

async fn take_screenshot(
    backend: SharedBackend,
    selection: TargetSelection,
    path: &str,
    full: bool,
) -> Result<()> {
    if full {
        bail!(
            "--full screenshot is not supported by --browser {}",
            backend.flag_name()
        );
    }
    let (tab_id, instance) = resolve_tab(backend, selection).await?;
    let result = send(backend, tab_id, "screenshot", "", instance.as_deref()).await?;
    let encoded = result
        .as_str()
        .context("Browser screenshot response is not text")?;
    let jpeg = transcode_base64_png_to_jpeg(encoded)?;
    std::fs::write(path, jpeg).with_context(|| format!("Failed to write screenshot to {path}"))?;
    println!("✓ Screenshot saved to {path}");
    Ok(())
}

fn transcode_base64_png_to_jpeg(encoded: &str) -> Result<Vec<u8>> {
    let png_bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .context("Invalid base64 screenshot payload")?;
    let dynamic = image::load_from_memory_with_format(&png_bytes, ImageFormat::Png)
        .context("Failed to decode screenshot PNG")?;
    let rgb = dynamic.to_rgb8();
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, SCREENSHOT_JPEG_QUALITY);
    encoder
        .encode_image(&rgb)
        .context("Failed to encode screenshot as JPEG")?;
    Ok(jpeg)
}

struct PollTarget<'a> {
    socket: &'a Path,
    tab_id: u64,
    instance: Option<&'a str>,
}

struct PollOptions {
    limit: Duration,
    interval: Duration,
}

fn parse_wait_kind(
    backend: SharedBackend,
    target: Option<String>,
    url: Option<String>,
    load: Option<String>,
) -> Result<WaitKind> {
    let flag = backend.flag_name();
    if url.is_some() {
        bail!("URL wait is not supported by --browser {flag}");
    }
    if load.is_some() {
        bail!("Load state wait is not supported by --browser {flag}");
    }
    let Some(target) = target else {
        bail!("wait requires milliseconds or a CSS selector for --browser {flag}");
    };
    if let Ok(ms) = target.parse::<u64>() {
        return Ok(WaitKind::Millis(ms));
    }
    Ok(WaitKind::Selector(target))
}

async fn wait_command(
    backend: SharedBackend,
    selection: TargetSelection,
    kind: WaitKind,
) -> Result<()> {
    let selector = match kind {
        WaitKind::Millis(ms) => {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            println!("✓ Waited {ms}ms");
            return Ok(());
        }
        WaitKind::Selector(selector) => selector,
    };
    let (tab_id, instance) = resolve_tab(backend, selection).await?;
    let socket = socket_path(backend, std::env::var_os("XDG_RUNTIME_DIR"))?;
    let poll_target = PollTarget {
        socket: &socket,
        tab_id,
        instance: instance.as_deref(),
    };
    let options = PollOptions {
        limit: WAIT_SELECTOR_TIMEOUT,
        interval: WAIT_POLL_INTERVAL,
    };
    wait_for_selector(&poll_target, &selector, options).await?;
    println!("✓ Element found");
    Ok(())
}

async fn wait_for_selector(
    target: &PollTarget<'_>,
    selector: &str,
    options: PollOptions,
) -> Result<()> {
    let deadline = Instant::now() + options.limit;
    let request = Request {
        tab: target.tab_id,
        command: "count",
        argument: selector,
        instance: target.instance,
    };
    loop {
        let result = send_with_limit(target.socket, &request, MAX_RESPONSE_BYTES).await?;
        if parse_element_count(&result)? > 0 {
            return Ok(());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("Timed out waiting for selector: {selector}");
        }
        tokio::time::sleep(options.interval.min(remaining)).await;
    }
}

fn parse_element_count(result: &serde_json::Value) -> Result<u64> {
    let text = result
        .as_str()
        .context("Browser count response is not text")?;
    text.trim()
        .parse::<u64>()
        .context("Browser returned an invalid element count")
}

async fn open_url(backend: SharedBackend, selection: TargetSelection, url: &str) -> Result<()> {
    let target_url = crate::commands::open_target_url(url);
    match (selection.tab, selection.session) {
        (Some(_), Some(_)) => bail!("Pass either --tab or --session, not both"),
        (Some(tab_id), None) => {
            let id = tab_id
                .parse::<u64>()
                .context("--tab must be a numeric browser tab ID")?;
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
        .context("Browser response result is not text")?;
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

async fn switch_browser_session(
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
    selection: TargetSelection,
    json: bool,
) -> Result<()> {
    let (tab_id, instance) = resolve_tab(backend, selection).await?;
    let (name, argument) = command_request(backend, command)?;
    let result = send(backend, tab_id, name, &argument, instance.as_deref()).await?;
    print_page_result(name, &result, json)
}

fn print_page_result(name: &str, result: &serde_json::Value, json: bool) -> Result<()> {
    match name {
        "enpass_fill" => {
            if result.as_str() != Some("filled") {
                bail!("Enpass fill was not confirmed");
            }
            println!("✓ Enpass fill completed");
        }
        "fill" | "type" => println!("✓ {name}"),
        "back" | "forward" | "reload" => {
            result
                .as_str()
                .context("Browser response result is not text")?;
            println!("✓ {}", navigation_label(name));
        }
        "count" => println!("{}", parse_element_count(result)?),
        "eval" => {
            let text = result
                .as_str()
                .context("Browser eval response is not text")?;
            let value = serde_json::from_str(text).context("Invalid browser eval JSON")?;
            crate::commands::print_eval_result(&value, json)?;
        }
        _ => {
            let text = result
                .as_str()
                .context("Browser response result is not text")?;
            if json && matches!(name, "title" | "url") {
                println!("{}", serde_json::json!({(name): text}));
            } else {
                println!("{text}");
            }
        }
    }
    Ok(())
}

fn navigation_label(command: &str) -> &'static str {
    match command {
        "back" => "Back",
        "forward" => "Forward",
        _ => "Reloaded",
    }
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
                .context("--tab must be a numeric browser tab ID")?,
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

async fn request_tabs(backend: SharedBackend) -> Result<Vec<BrowserTab>> {
    let value = send(backend, 0, "list", "", None).await?;
    let rows = value
        .as_str()
        .context("Browser returned an invalid list response")?;
    serde_json::from_str(rows).map_err(|_| anyhow::anyhow!("Browser returned an invalid tab list"))
}

async fn request_new_tab(backend: SharedBackend, argument: &str) -> Result<BrowserTab> {
    let result = send(backend, 0, "new", argument, None).await?;
    let row = result
        .as_str()
        .context("Browser returned an invalid new tab response")?;
    serde_json::from_str(row)
        .map_err(|_| anyhow::anyhow!("Browser returned an invalid new tab row"))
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

fn bind_session(backend: SharedBackend, session: &str, tab: &BrowserTab) -> Result<()> {
    session_store(backend)?.bind(session, &format!("{}:{}", tab.id, tab.instance))
}

async fn resolve_tab(
    backend: SharedBackend,
    selection: TargetSelection,
) -> Result<(u64, Option<String>)> {
    match (selection.tab, selection.session) {
        (Some(_), Some(_)) => bail!("Pass either --tab or --session, not both"),
        (Some(tab), None) => Ok((
            tab.parse()
                .context("--tab must be a numeric browser tab ID")?,
            None,
        )),
        (None, Some(key)) => {
            let binding = session_store(backend)?
                .bound_target(&key)?
                .context("Browser session has no tab; run `tabs switch <index>` first")?;
            let (id, instance) = binding
                .split_once(':')
                .context("Invalid browser session binding")?;
            Ok((
                id.parse().context("Invalid browser session tab ID")?,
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
        .context("Cannot locate browser session store: HOME is not set")?;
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
        Command::Back => ("back", String::new()),
        Command::Forward => ("forward", String::new()),
        Command::Reload => ("reload", String::new()),
        Command::Click { selector } => ("click", selector),
        Command::Fill { selector, text } => {
            ("fill", serde_json::json!([selector, text]).to_string())
        }
        Command::Type { selector, text } => {
            ("type", serde_json::json!([selector, text]).to_string())
        }
        Command::Press { key } => ("press", key),
        Command::Get { what } => get_request(backend, what)?,
        Command::Eval { script } if backend == SharedBackend::Browser => ("eval", script),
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
        GetCommand::Count { selector } => Ok(("count", selector)),
        _ => bail!(
            "Command is not supported by --browser {}",
            backend.flag_name()
        ),
    }
}

#[cfg(test)]
async fn send_to_socket(
    socket: &Path,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let request = Request {
        tab,
        command,
        argument,
        instance,
    };
    send_to_socket_with_limit(socket, &request, MAX_RESPONSE_BYTES).await
}

async fn send_to_socket_with_limit(
    socket: &Path,
    request: &Request<'_>,
    max_response_bytes: usize,
) -> Result<serde_json::Value> {
    let mut stream = UnixStream::connect(socket)
        .await
        .with_context(|| format!("Failed to connect to browser socket {}", socket.display()))?;
    let payload = serde_json::to_vec(request)?;
    if payload.len() + 1 > MAX_REQUEST_BYTES {
        bail!("Browser request exceeds the message size limit");
    }
    write_request(&mut stream, &payload).await?;
    let response = read_bounded_line(&mut stream, max_response_bytes).await?;
    let response: Response = serde_json::from_slice(&response)
        .map_err(|_| anyhow::anyhow!("Browser returned invalid JSON"))?;
    response_result(request.command, response)
}

/// Writes one newline-terminated request and closes the write side.
async fn write_request(stream: &mut UnixStream, request: &[u8]) -> Result<()> {
    stream
        .write_all(request)
        .await
        .context("Failed to write browser request")?;
    stream
        .write_all(b"\n")
        .await
        .context("Failed to finish browser request")?;
    stream
        .shutdown()
        .await
        .context("Failed to close browser request")
}

fn response_result(command: &str, response: Response) -> Result<serde_json::Value> {
    if response.ok {
        return response.result.context("Browser response has no result");
    }
    if command == "enpass_fill" {
        match response.error.as_ref().and_then(serde_json::Value::as_str) {
            Some("denied") => bail!("Enpass fill denied"),
            Some("unavailable") => bail!("Enpass fill unavailable"),
            _ => (),
        }
    }
    bail!("Browser command failed")
}

async fn read_bounded_line(stream: &mut UnixStream, max_bytes: usize) -> Result<Vec<u8>> {
    let mut reader = BufReader::new(stream).take((max_bytes + 1) as u64);
    let mut response = Vec::new();
    let bytes_read = reader
        .read_until(b'\n', &mut response)
        .await
        .context("Failed to read browser response")?;
    if response.last() == Some(&b'\n') {
        response.pop();
        if response.len() > max_bytes {
            bail!("Browser response exceeds the message size limit");
        }
        return Ok(response);
    }
    if bytes_read > max_bytes {
        bail!("Browser response exceeds the message size limit");
    }
    bail!("Browser closed the socket before completing its response")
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
            let request = read_bounded_line(&mut stream, MAX_RESPONSE_BYTES)
                .await
                .unwrap();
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
            let _request = read_bounded_line(&mut stream, MAX_RESPONSE_BYTES)
                .await
                .unwrap();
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
            let _request = read_bounded_line(&mut stream, MAX_RESPONSE_BYTES)
                .await
                .unwrap();
            stream
                .write_all(b"{\"ok\":false,\"error\":\"tab is protected\"}\n")
                .await
                .unwrap();
        });
        let error = send_to_socket(&socket, 9, "click", "#button", None)
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Browser command failed");
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn snapshot_argument_is_empty_and_open_url_matches_chromium_normalization() {
        let request = command_request(
            SharedBackend::Browser,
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
                SharedBackend::Browser,
                Command::Open {
                    url: "example.com/path".into(),
                },
            )
            .unwrap(),
            ("open", "https://example.com/path".into())
        );
        assert_eq!(
            command_request(
                SharedBackend::Browser,
                Command::Open {
                    url: "http://example.com/path".into(),
                },
            )
            .unwrap(),
            ("open", "http://example.com/path".into())
        );
        assert!(
            command_request(
                SharedBackend::Browser,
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
            socket_path(SharedBackend::Browser, None)
                .unwrap_err()
                .to_string()
                .contains("XDG_RUNTIME_DIR is required")
        );
        assert!(
            socket_path(SharedBackend::Browser, Some("relative".into()))
                .unwrap_err()
                .to_string()
                .contains("absolute path")
        );
        assert!(
            socket_path(SharedBackend::Browser, Some("/run/user/1000".into()))
                .unwrap()
                .ends_with(BROWSER_SOCKET_RELATIVE_PATH)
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
            let (name, argument) = command_request(SharedBackend::Browser, command).unwrap();
            assert_eq!(name, expected_name);
            let pair: serde_json::Value = serde_json::from_str(&argument).unwrap();
            assert_eq!(pair.as_array().unwrap().len(), 2);
        }
    }

    #[test]
    fn transcode_base64_png_to_jpeg_handles_rgba_and_produces_valid_jpeg() {
        let rgba = image::RgbaImage::from_pixel(4, 3, image::Rgba([200, 40, 10, 255]));
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(rgba)
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(png.into_inner());
        let jpeg = transcode_base64_png_to_jpeg(&encoded).unwrap();
        assert_eq!(&jpeg[..2], &[0xFF, 0xD8]);
        let decoded = image::load_from_memory_with_format(&jpeg, ImageFormat::Jpeg).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (4, 3));
    }

    #[tokio::test]
    async fn wait_for_selector_times_out_when_count_stays_zero() {
        let (directory, socket) = temporary_socket();
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let request = read_bounded_line(&mut stream, MAX_RESPONSE_BYTES)
                    .await
                    .unwrap();
                let request: Value = serde_json::from_slice(&request).unwrap();
                assert_eq!(request["command"], "count");
                assert_eq!(request["argument"], "#missing");
                stream
                    .write_all(b"{\"ok\":true,\"result\":\"0\"}\n")
                    .await
                    .unwrap();
            }
        });
        let target = PollTarget {
            socket: &socket,
            tab_id: 9,
            instance: Some("inst-1"),
        };
        let error = wait_for_selector(
            &target,
            "#missing",
            PollOptions {
                limit: Duration::from_millis(60),
                interval: Duration::from_millis(20),
            },
        )
        .await
        .unwrap_err();
        assert!(error.to_string().contains("Timed out waiting for selector"));
        server.abort();
        std::fs::remove_dir_all(directory).unwrap();
    }
}
