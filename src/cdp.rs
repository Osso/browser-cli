use anyhow::{Context, Result, anyhow, bail};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::Message;

use crate::tab_target::{
    MISSING_SELECTOR, SessionStore, TabSelector, choose_tab, live_session_tab,
};

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
    fn setsid() -> i32;
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct TargetJson {
    pub id: String,
    pub title: String,
    pub url: String,
    pub r#type: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: Option<String>,
    /// Daemon tabs only: the tab whose page opened this one.
    #[serde(skip)]
    pub opener: Option<String>,
}

/// Longest wait for Chrome to answer one request. Chrome can leave a request
/// unanswered forever (a tab that never commits a document, a screenshot of a
/// page that never paints); page-side waits such as `wait <selector>` give up
/// after 30s, so this bound only ends requests Chrome will never answer.
const CDP_RESPONSE_TIMEOUT: Duration = Duration::from_secs(60);

pub struct CdpConnection {
    ws: tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    next_id: i32,
}

impl CdpConnection {
    pub async fn connect(ws_url: &str) -> Result<Self> {
        let (ws, _) = tokio_tungstenite::connect_async(ws_url).await?;
        Ok(Self { ws, next_id: 1 })
    }

    pub async fn send(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value> {
        let id = self.next_id;
        self.next_id += 1;

        let msg = serde_json::json!({ "id": id, "method": method, "params": params });
        self.ws.send(Message::Text(msg.to_string())).await?;

        timeout(CDP_RESPONSE_TIMEOUT, self.response(id))
            .await
            .map_err(|_| {
                anyhow!(
                    "CDP {method} got no response within {}s",
                    CDP_RESPONSE_TIMEOUT.as_secs()
                )
            })?
    }

    async fn response(&mut self, id: i32) -> Result<serde_json::Value> {
        while let Some(resp) = self.recv().await? {
            if resp.get("id") != Some(&serde_json::json!(id)) {
                continue;
            }
            if let Some(error) = resp.get("error") {
                return Err(anyhow!("CDP error: {}", error));
            }
            return Ok(resp.get("result").cloned().unwrap_or(serde_json::json!({})));
        }
        Err(anyhow!("No response from CDP"))
    }

    pub async fn recv(&mut self) -> Result<Option<serde_json::Value>> {
        while let Some(msg) = self.ws.next().await {
            let Ok(Message::Text(text)) = msg else {
                continue;
            };
            let mut de = serde_json::Deserializer::from_str(&text);
            de.disable_recursion_limit();
            return Ok(Some(serde_json::Value::deserialize(&mut de)?));
        }
        Ok(None)
    }

    pub async fn eval(&mut self, expression: &str) -> Result<serde_json::Value> {
        self.evaluate(expression, false).await
    }

    pub async fn eval_await(&mut self, expression: &str) -> Result<serde_json::Value> {
        self.evaluate(expression, true).await
    }

    async fn evaluate(
        &mut self,
        expression: &str,
        await_promise: bool,
    ) -> Result<serde_json::Value> {
        let mut params = serde_json::json!({
            "expression": expression,
            "returnByValue": true
        });
        if await_promise {
            params["awaitPromise"] = serde_json::json!(true);
        }
        let result = self.send("Runtime.evaluate", params).await?;

        check_exception(&result)?;

        if let Some(value) = result.get("result").and_then(|r| r.get("value")) {
            Ok(value.clone())
        } else if let Some(desc) = result
            .get("result")
            .and_then(|r| r.get("description"))
            .and_then(|d| d.as_str())
        {
            Ok(serde_json::json!(desc))
        } else {
            Ok(serde_json::json!(null))
        }
    }
}

pub(crate) fn check_exception(result: &serde_json::Value) -> Result<()> {
    if let Some(details) = result.get("exceptionDetails") {
        let message = details
            .get("exception")
            .and_then(|exception| exception.get("description"))
            .and_then(|description| description.as_str())
            .or_else(|| details.get("text").and_then(|text| text.as_str()))
            .map_or_else(|| details.to_string(), str::to_string);
        return Err(anyhow!("JavaScript exception: {message}"));
    }

    Ok(())
}

/// Resolves the first installed Chromium/Chrome to its absolute path.
/// `chromium` comes first so Ubuntu resolves to `/snap/bin/chromium` instead of
/// the `/usr/bin/chromium-browser` shell wrapper, which hides the snap.
fn find_chrome_executable() -> Option<PathBuf> {
    const CANDIDATES: &[&str] = &[
        "chromium",
        "chromium-browser",
        "google-chrome-stable",
        "google-chrome",
    ];
    CANDIDATES.iter().find_map(|candidate| {
        let output = Command::new("which").arg(candidate).output().ok()?;
        let path = String::from_utf8(output.stdout).ok()?;
        let path = path.trim();
        (output.status.success() && !path.is_empty()).then(|| PathBuf::from(path))
    })
}

#[derive(Debug, PartialEq)]
struct WaylandSession {
    runtime_dir: PathBuf,
    display: String,
    dbus_address: Option<OsString>,
}

fn resolve_wayland_display<'a>(
    explicit_wayland: Option<&str>,
    x11_display: Option<&str>,
    runtime_entries: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    if let Some(display) = explicit_wayland.filter(|display| !display.is_empty()) {
        return Some(display.to_string());
    }
    if x11_display.is_some_and(|display| !display.is_empty()) {
        return None;
    }

    let mut displays = runtime_entries
        .into_iter()
        .filter(|name| {
            name.strip_prefix("wayland-").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit())
            })
        })
        .map(str::to_string)
        .collect::<Vec<_>>();
    displays.sort();
    displays.into_iter().next()
}

fn discover_wayland_session() -> Option<WaylandSession> {
    let explicit_wayland = std::env::var("WAYLAND_DISPLAY").ok();
    let x11_display = std::env::var("DISPLAY").ok();
    let explicit_dbus = std::env::var_os("DBUS_SESSION_BUS_ADDRESS");
    let mut session = discover_wayland_session_with(
        explicit_wayland.as_deref(),
        x11_display.as_deref(),
        wayland_runtime_dir,
    )?;
    session.dbus_address = resolve_dbus_address(explicit_dbus, &session.runtime_dir);
    Some(session)
}

fn resolve_dbus_address(explicit: Option<OsString>, runtime_dir: &Path) -> Option<OsString> {
    resolve_dbus_address_with(explicit, runtime_dir, is_live_unix_socket)
}

fn resolve_dbus_address_with(
    explicit: Option<OsString>,
    runtime_dir: &Path,
    is_live_socket: impl FnOnce(&Path) -> bool,
) -> Option<OsString> {
    if let Some(address) = explicit.filter(|address| !address.is_empty()) {
        return Some(address);
    }
    let user_id = runtime_dir.file_name()?.to_str()?;
    let canonical_runtime_dir = runtime_dir.parent() == Some(Path::new("/run/user"))
        && user_id.chars().all(|character| character.is_ascii_digit());
    if !canonical_runtime_dir {
        return None;
    }
    let bus_socket = runtime_dir.join("bus");
    is_live_socket(&bus_socket)
        .then(|| OsString::from(format!("unix:path=/run/user/{user_id}/bus")))
}

#[cfg(unix)]
fn is_live_unix_socket(path: &Path) -> bool {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket())
        && UnixStream::connect(path).is_ok()
}

#[cfg(not(unix))]
fn is_live_unix_socket(_path: &Path) -> bool {
    false
}

fn discover_wayland_session_with(
    explicit_wayland: Option<&str>,
    x11_display: Option<&str>,
    read_runtime_dir: impl FnOnce() -> Option<PathBuf>,
) -> Option<WaylandSession> {
    if x11_display.is_some_and(|display| !display.is_empty())
        && explicit_wayland.is_none_or(|display| display.is_empty())
    {
        return None;
    }

    let runtime_dir = read_runtime_dir()?;
    let socket_names = wayland_socket_names(&runtime_dir);
    let display = resolve_wayland_display(
        explicit_wayland,
        x11_display,
        socket_names.iter().map(String::as_str),
    )?;

    Some(WaylandSession {
        runtime_dir,
        display,
        dbus_address: None,
    })
}

fn wayland_runtime_dir() -> Option<PathBuf> {
    let configured_runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");

    #[cfg(unix)]
    let effective_user_id = Some(unsafe { geteuid() });
    #[cfg(not(unix))]
    let effective_user_id = None;

    select_wayland_runtime_dir(configured_runtime_dir, effective_user_id)
}

fn select_wayland_runtime_dir(
    configured_runtime_dir: Option<std::ffi::OsString>,
    effective_user_id: Option<u32>,
) -> Option<PathBuf> {
    if let Some(runtime_dir) = configured_runtime_dir.filter(|path| !path.is_empty()) {
        return Some(runtime_dir.into());
    }

    effective_user_id.map(|user_id| PathBuf::from(format!("/run/user/{user_id}")))
}

#[cfg(unix)]
fn wayland_socket_names(runtime_dir: &Path) -> Vec<String> {
    use std::os::unix::fs::FileTypeExt;
    use std::os::unix::net::UnixStream;

    let Ok(entries) = std::fs::read_dir(runtime_dir) else {
        return Vec::new();
    };

    entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_type()
                .is_ok_and(|file_type| file_type.is_socket())
        })
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let suffix = name.strip_prefix("wayland-")?;
            let is_wayland_display =
                !suffix.is_empty() && suffix.chars().all(|character| character.is_ascii_digit());
            is_wayland_display.then_some((name, entry.path()))
        })
        .filter(|(_, path)| UnixStream::connect(path).is_ok())
        .map(|(name, _)| name)
        .collect()
}

#[cfg(not(unix))]
fn wayland_socket_names(_runtime_dir: &Path) -> Vec<String> {
    Vec::new()
}

const DEFAULT_CHROMIUM_USER_DATA_DIR: &str = "/home/osso/.config/chromium";
/// Snap confinement denies hidden directories in $HOME, so snap Chromium
/// cannot lock a profile in ~/.config; use the snap's own profile location.
const SNAP_CHROMIUM_USER_DATA_DIR: &str = "/home/osso/snap/chromium/common/chromium";

fn default_user_data_dir(chrome: &Path) -> &'static Path {
    if chrome.starts_with("/snap") {
        Path::new(SNAP_CHROMIUM_USER_DATA_DIR)
    } else {
        Path::new(DEFAULT_CHROMIUM_USER_DATA_DIR)
    }
}

pub struct BrowserConfig {
    pub port: u16,
    pub user_data_dir: Option<PathBuf>,
    pub tab: Option<TabSelector>,
}

/// Where Chrome draws: a Wayland or X11 session, or nowhere (a server such
/// as agent-server has no display, where a headed Chrome exits at once).
#[derive(Clone, Copy, Debug, PartialEq)]
enum ChromeDisplay {
    Wayland,
    X11,
    Headless,
}

fn chrome_display(wayland_session: bool, x11_display: Option<&str>) -> ChromeDisplay {
    if wayland_session {
        ChromeDisplay::Wayland
    } else if x11_display.is_some_and(|display| !display.is_empty()) {
        ChromeDisplay::X11
    } else {
        ChromeDisplay::Headless
    }
}

fn chrome_launch_args(port: u16, display: ChromeDisplay, user_data_dir: &Path) -> Vec<OsString> {
    let mut user_data_argument = OsString::from("--user-data-dir=");
    user_data_argument.push(user_data_dir.as_os_str());
    let mut args = vec![
        OsString::from(format!("--remote-debugging-port={}", port)),
        user_data_argument,
        OsString::from("--no-first-run"),
        OsString::from("--no-default-browser-check"),
        // Suppress the "Restore pages? Chrome didn't shut down correctly" bubble
        // that appears when the profile was left dirty by a prior unclean exit.
        OsString::from("--disable-session-crashed-bubble"),
        OsString::from("--hide-crash-restore-bubble"),
    ];
    match display {
        ChromeDisplay::Wayland => args.push(OsString::from("--ozone-platform=wayland")),
        ChromeDisplay::Headless => args.push(OsString::from("--headless=new")),
        ChromeDisplay::X11 => {}
    }
    args
}

/// Chromium writes `<profile>/SingletonLock` as a symlink to `<hostname>-<pid>`
/// while a browser process holds the profile. A launch for that profile would
/// only forward to the live browser, open a tab, and never enable the debug port.
fn lock_holder_pid(lock_target: &str) -> Option<u32> {
    let (_, pid) = lock_target.rsplit_once('-')?;
    pid.parse().ok()
}

fn profile_holder_pid(profile: &Path) -> Option<u32> {
    let target = std::fs::read_link(profile.join("SingletonLock")).ok()?;
    let pid = lock_holder_pid(target.to_str()?)?;
    process_is_running(pid).then_some(pid)
}

#[cfg(unix)]
fn process_is_running(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    // SAFETY: signal 0 performs only an existence and permission check.
    let alive = unsafe { libc::kill(pid, 0) } == 0;
    let denied = std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM);
    alive || denied
}

#[cfg(not(unix))]
fn process_is_running(_pid: u32) -> bool {
    false
}

fn apply_wayland_session(command: &mut Command, session: Option<&WaylandSession>) {
    if let Some(session) = session {
        command
            .env("XDG_RUNTIME_DIR", &session.runtime_dir)
            .env("WAYLAND_DISPLAY", &session.display);
        if let Some(dbus_address) = &session.dbus_address {
            command.env("DBUS_SESSION_BUS_ADDRESS", dbus_address);
        }
    }
}

fn refuse_running_profile(profile: &Path, port: u16) -> Result<()> {
    let Some(pid) = profile_holder_pid(profile) else {
        return Ok(());
    };
    bail!(
        "Chromium already runs with profile {} (pid {pid}) without remote debugging on port {port}. \
         Close it and retry, or start it with --remote-debugging-port={port}.",
        profile.display()
    )
}

fn start_chrome(config: &BrowserConfig) -> Result<()> {
    let chrome = find_chrome_executable().context("Chrome not found in PATH")?;
    let user_data_dir = config
        .user_data_dir
        .as_deref()
        .unwrap_or_else(|| default_user_data_dir(&chrome));
    refuse_running_profile(user_data_dir, config.port)?;

    let mut command = Command::new(&chrome);
    detach_from_parent(&mut command);

    let wayland_session = discover_wayland_session();
    apply_wayland_session(&mut command, wayland_session.as_ref());

    command
        .args(chrome_launch_args(
            config.port,
            chrome_display(
                wayland_session.is_some(),
                std::env::var("DISPLAY").ok().as_deref(),
            ),
            user_data_dir,
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Failed to start Chrome")?;
    Ok(())
}

#[cfg(unix)]
fn detach_from_parent(command: &mut Command) {
    use std::io;
    use std::os::unix::process::CommandExt;

    unsafe {
        command.pre_exec(|| {
            if setsid() == -1 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        });
    }
}

#[cfg(not(unix))]
fn detach_from_parent(_command: &mut Command) {}

async fn chrome_is_running(port: u16) -> bool {
    let url = format!("http://127.0.0.1:{}/json/version", port);
    reqwest::get(&url).await.is_ok()
}

/// Page targets of the running browser. Never starts one: only `open` with a
/// `--session` auto-starts the browser, because it creates the tab to act on.
pub async fn get_targets(port: u16) -> Result<Vec<TargetJson>> {
    let url = format!("http://127.0.0.1:{}/json", port);
    let targets: Vec<TargetJson> = reqwest::get(&url)
        .await
        .with_context(|| {
            format!(
                "No browser with remote debugging on port {port}. \
                 Run `browser-cli --session <key> open <url>` to start one."
            )
        })?
        .json()
        .await?;
    Ok(targets
        .into_iter()
        .filter(|t| t.r#type == "page" && t.web_socket_debugger_url.is_some())
        .collect())
}

/// URLs of the tab Chromium opens at startup when launched without a URL.
const START_PAGE_URLS: &[&str] = &[
    "chrome://newtab/",
    "chrome://new-tab-page/",
    "chrome://new-tab-page-third-party/",
    "about:blank",
];

/// Starts Chromium when nothing listens on the port. Returns the start-page
/// tabs that this launch opened; restored or other tabs are never included.
async fn launch_browser_if_needed(config: &BrowserConfig) -> Result<Vec<String>> {
    if chrome_is_running(config.port).await {
        return Ok(Vec::new());
    }
    eprintln!(
        "Starting Chrome with remote debugging on port {}...",
        config.port
    );
    start_chrome(config)?;
    wait_for_debug_port(config.port).await?;
    Ok(start_page_ids(&wait_for_launch_tabs(config.port).await?))
}

async fn wait_for_debug_port(port: u16) -> Result<()> {
    for _ in 0..50 {
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
        if chrome_is_running(port).await {
            return Ok(());
        }
    }
    bail!("Chrome started but failed to connect after 5 seconds")
}

/// The debug port can answer before the startup tab is registered.
async fn wait_for_launch_tabs(port: u16) -> Result<Vec<TargetJson>> {
    for _ in 0..50 {
        let targets = get_targets(port).await?;
        if !targets.is_empty() {
            return Ok(targets);
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
    }
    Ok(Vec::new())
}

fn start_page_ids(targets: &[TargetJson]) -> Vec<String> {
    targets
        .iter()
        .filter(|target| START_PAGE_URLS.contains(&target.url.as_str()))
        .map(|target| target.id.clone())
        .collect()
}

async fn close_targets(port: u16, ids: &[String]) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let mut browser = connect_browser(port).await?;
    for id in ids {
        browser
            .send("Target.closeTarget", serde_json::json!({ "targetId": id }))
            .await
            .with_context(|| format!("Failed to close start page {id}"))?;
    }
    Ok(())
}

/// Browser-level CDP connection for `Target.*` commands; never tied to a tab.
pub async fn connect_browser(port: u16) -> Result<CdpConnection> {
    #[derive(Deserialize)]
    struct Version {
        #[serde(rename = "webSocketDebuggerUrl")]
        web_socket_debugger_url: String,
    }
    let version: Version = reqwest::get(format!("http://127.0.0.1:{port}/json/version"))
        .await
        .context("Failed to connect to Chrome")?
        .json()
        .await?;
    CdpConnection::connect(&version.web_socket_debugger_url).await
}

/// Opens a tab without activating it, so other agents' tabs keep focus.
pub async fn create_background_tab(config: &BrowserConfig, url: &str) -> Result<TargetJson> {
    let mut browser = connect_browser(config.port).await?;
    let result = browser
        .send(
            "Target.createTarget",
            serde_json::json!({ "url": url, "background": true }),
        )
        .await?;
    let id = result["targetId"]
        .as_str()
        .context("Chrome did not return the new tab ID")?;
    let error = match wait_for_listed_target(config.port, id).await {
        Ok(target) => return Ok(target),
        Err(error) => error,
    };
    // Never leave an unbound tab behind: nothing could select it again.
    browser
        .send("Target.closeTarget", serde_json::json!({ "targetId": id }))
        .await
        .with_context(|| format!("{error:#}; closing new tab {id} also failed"))?;
    Err(error.context(format!("Closed new tab {id}")))
}

async fn wait_for_listed_target(port: u16, id: &str) -> Result<TargetJson> {
    for _ in 0..30 {
        if let Some(target) = get_targets(port).await?.into_iter().find(|t| t.id == id) {
            return Ok(target);
        }
        tokio::time::sleep(tokio::time::Duration::from_millis(100)).await;
    }
    bail!("New tab {id} did not appear in the target list")
}

/// The live tab this invocation acts on: `--tab`, or the `--session` tab. Never creates one.
pub async fn selected_target(config: &BrowserConfig) -> Result<TargetJson> {
    select_target(config, &SessionStore::default_location()?).await
}

async fn select_target(config: &BrowserConfig, store: &SessionStore) -> Result<TargetJson> {
    let selector = config.tab.as_ref().context(MISSING_SELECTOR)?;
    let targets = get_targets(config.port).await?;
    let bound = match selector {
        TabSelector::Session(session) => store.bound_target(session)?,
        TabSelector::Tab(_) => None,
    };
    choose_tab(&targets, selector, bound.as_deref())
}

/// `open`: navigate the selected live tab. A session without one gets a new
/// background tab created directly at `url`, never at about:blank.
pub async fn open_url(config: &BrowserConfig, url: &str) -> Result<CdpConnection> {
    open_url_with(config, &SessionStore::default_location()?, url).await
}

async fn open_url_with(
    config: &BrowserConfig,
    store: &SessionStore,
    url: &str,
) -> Result<CdpConnection> {
    let selector = config.tab.as_ref().context(MISSING_SELECTOR)?;
    let TabSelector::Session(session) = selector else {
        return navigate_target(&select_target(config, store).await?, url).await;
    };
    let start_pages = launch_browser_if_needed(config).await?;
    open_session_url(config, store, session, url, &start_pages).await
}

/// Closes `start_pages` only after the session tab exists, so the browser
/// window never loses its last tab and quits.
async fn open_session_url(
    config: &BrowserConfig,
    store: &SessionStore,
    session: &str,
    url: &str,
    start_pages: &[String],
) -> Result<CdpConnection> {
    let targets = get_targets(config.port).await?;
    let cdp = match live_session_tab(&targets, store.bound_target(session)?.as_deref()) {
        Some(target) => navigate_target(&target, url).await?,
        None => {
            let target = create_background_tab(config, url).await?;
            store.bind(session, &target.id)?;
            connect_target(&target).await?
        }
    };
    close_targets(config.port, start_pages).await?;
    Ok(cdp)
}

async fn navigate_target(target: &TargetJson, url: &str) -> Result<CdpConnection> {
    let mut cdp = connect_target(target).await?;
    let response = cdp
        .send("Page.navigate", serde_json::json!({ "url": url }))
        .await?;
    if let Some(reason) = response["errorText"].as_str() {
        bail!("Navigation failed: {reason}");
    }
    Ok(cdp)
}

pub async fn connect_selected(config: &BrowserConfig) -> Result<CdpConnection> {
    connect_target(&selected_target(config).await?).await
}

async fn connect_target(target: &TargetJson) -> Result<CdpConnection> {
    let ws_url = target
        .web_socket_debugger_url
        .as_ref()
        .context("Selected tab has no debugger URL")?;
    CdpConnection::connect(ws_url).await
}

#[cfg(test)]
mod tab_lifecycle_tests;

#[cfg(test)]
mod eval_tests;

#[cfg(test)]
mod tests;
