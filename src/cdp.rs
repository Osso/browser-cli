use anyhow::{Context, Result, anyhow, bail};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
}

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

        if let Some(details) = result.get("exceptionDetails") {
            let message = details
                .get("exception")
                .and_then(|exception| exception.get("description"))
                .and_then(|description| description.as_str())
                .or_else(|| details.get("text").and_then(|text| text.as_str()))
                .map_or_else(|| details.to_string(), str::to_string);
            return Err(anyhow!("JavaScript exception: {message}"));
        }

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
    cdp.send("Page.navigate", serde_json::json!({ "url": url }))
        .await?;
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
mod tab_lifecycle_tests {
    use super::{
        BrowserConfig, TargetJson, create_background_tab, open_session_url, open_url_with,
        select_target, start_page_ids,
    };
    use crate::fake_cdp::FakeChrome;
    use crate::tab_target::{SessionStore, TabSelector};

    fn config(port: u16) -> BrowserConfig {
        BrowserConfig {
            port,
            user_data_dir: None,
            tab: None,
        }
    }

    fn session_config(port: u16, session: &str) -> BrowserConfig {
        BrowserConfig {
            tab: Some(TabSelector::Session(session.to_string())),
            ..config(port)
        }
    }

    /// A session store in its own temporary directory, removed on drop.
    struct TempStore(SessionStore, std::path::PathBuf);

    impl std::ops::Deref for TempStore {
        type Target = SessionStore;
        fn deref(&self) -> &SessionStore {
            &self.0
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }

    fn temp_store() -> TempStore {
        let dir = std::env::temp_dir().join(format!(
            "browser-cli-lifecycle-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        TempStore(SessionStore::new(dir.clone()), dir)
    }

    fn methods(chrome: &FakeChrome) -> Vec<String> {
        chrome
            .calls()
            .into_iter()
            .map(|(connection, method, _)| format!("{connection} {method}"))
            .collect()
    }

    fn targets(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(id, url)| (id.to_string(), url.to_string()))
            .collect()
    }

    #[tokio::test]
    async fn open_creates_the_missing_session_tab_directly_at_the_url() {
        let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
        let store = temp_store();

        open_url_with(
            &session_config(chrome.port, "k"),
            &store,
            "https://a.example/",
        )
        .await
        .unwrap();

        let (_, _, create) = &chrome.calls()[0];
        assert_eq!(create["url"], "https://a.example/");
        assert_eq!(create["background"], true);
        assert_eq!(methods(&chrome), ["browser Target.createTarget"]);
        assert_eq!(
            chrome.open_targets(),
            targets(&[
                ("USER", "https://user.example/"),
                ("CREATED1", "https://a.example/")
            ])
        );
        assert_eq!(
            store.bound_target("k").unwrap().as_deref(),
            Some("CREATED1")
        );
    }

    #[tokio::test]
    async fn open_replaces_a_stale_session_tab_directly_at_the_url() {
        let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
        let store = temp_store();
        store.bind("k", "CLOSED").unwrap();

        open_url_with(
            &session_config(chrome.port, "k"),
            &store,
            "https://a.example/",
        )
        .await
        .unwrap();

        assert_eq!(methods(&chrome), ["browser Target.createTarget"]);
        assert_eq!(chrome.open_targets()[1].1, "https://a.example/");
        assert_eq!(
            store.bound_target("k").unwrap().as_deref(),
            Some("CREATED1")
        );
    }

    #[tokio::test]
    async fn open_navigates_the_live_session_tab_without_creating_one() {
        let chrome = FakeChrome::start(&[
            ("USER", "https://user.example/"),
            ("MINE", "https://old.example/"),
        ])
        .await;
        let store = temp_store();
        store.bind("k", "MINE").unwrap();

        open_url_with(
            &session_config(chrome.port, "k"),
            &store,
            "https://a.example/",
        )
        .await
        .unwrap();

        assert_eq!(methods(&chrome), ["MINE Page.navigate"]);
        assert_eq!(
            chrome.open_targets(),
            targets(&[
                ("USER", "https://user.example/"),
                ("MINE", "https://a.example/")
            ])
        );
    }

    #[test]
    fn start_pages_are_only_new_tab_and_blank_pages() {
        let page = |id: &str, url: &str| TargetJson {
            id: id.to_string(),
            title: String::new(),
            url: url.to_string(),
            r#type: "page".to_string(),
            web_socket_debugger_url: None,
        };
        let launch_tabs = [
            page("NTP", "chrome://newtab/"),
            page("RESTORED", "https://mail.example/"),
            page("GOOGLE_NTP", "chrome://new-tab-page/"),
            page("SETTINGS", "chrome://settings/"),
        ];

        assert_eq!(start_page_ids(&launch_tabs), ["NTP", "GOOGLE_NTP"]);
    }

    #[tokio::test]
    async fn open_after_launch_closes_the_start_page_after_the_session_tab_exists() {
        let chrome = FakeChrome::start(&[
            ("NTP", "chrome://newtab/"),
            ("RESTORED", "https://mail.example/"),
        ])
        .await;
        let store = temp_store();

        open_session_url(
            &session_config(chrome.port, "k"),
            &store,
            "k",
            "https://a.example/",
            &["NTP".to_string()],
        )
        .await
        .unwrap();

        assert_eq!(
            methods(&chrome),
            ["browser Target.createTarget", "browser Target.closeTarget"]
        );
        assert_eq!(chrome.calls()[1].2["targetId"], "NTP");
        assert_eq!(
            chrome.open_targets(),
            targets(&[
                ("RESTORED", "https://mail.example/"),
                ("CREATED1", "https://a.example/")
            ])
        );
    }

    #[tokio::test]
    async fn page_command_on_a_session_without_a_live_tab_fails_and_creates_nothing() {
        let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
        let unbound = temp_store();
        let stale = temp_store();
        stale.bind("k", "CLOSED").unwrap();

        for store in [&unbound, &stale] {
            let error = select_target(&session_config(chrome.port, "k"), store)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "session 'k' has no tab; run 'open <url>' first"
            );
        }

        assert_eq!(methods(&chrome), Vec::<String>::new());
        assert_eq!(
            chrome.open_targets(),
            targets(&[("USER", "https://user.example/")])
        );
        assert_eq!(unbound.bound_target("k").unwrap(), None);
    }

    #[tokio::test]
    async fn background_tab_that_never_appears_is_closed_not_leaked() {
        let chrome = FakeChrome::start(&[("USER", "https://user.example/")]).await;
        chrome.stop_listing_created_targets();

        let error = create_background_tab(&config(chrome.port), "https://a.example/")
            .await
            .unwrap_err();

        assert!(
            format!("{error:#}").contains("CREATED1 did not appear"),
            "{error:#}"
        );
        assert_eq!(
            chrome.open_targets(),
            [("USER".to_string(), "https://user.example/".to_string())]
        );
    }
}

#[cfg(test)]
mod eval_tests {
    use super::CdpConnection;
    use anyhow::Result;
    use futures::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::time::{Duration, timeout};
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    async fn eval_response(response: Value) -> Result<Value> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = async {
            let (stream, _) = listener.accept().await?;
            let mut ws = accept_async(stream).await?;
            let request = ws.next().await.expect("CDP evaluation request")?;
            let request: Value = serde_json::from_str(request.to_text()?)?;
            assert_ne!(request["params"]["awaitPromise"], true);
            ws.send(Message::Text(
                json!({"id": request["id"], "result": response}).to_string(),
            ))
            .await?;
            Ok::<_, anyhow::Error>(())
        };
        let client = async {
            let mut cdp = CdpConnection::connect(&format!("ws://{address}")).await?;
            cdp.eval("document.querySelector('#missing').value").await
        };
        let (server_result, eval_result) = timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await?;
        server_result?;
        eval_result
    }

    #[tokio::test]
    async fn eval_rejects_exception_details_with_description() {
        let error = eval_response(json!({
            "result": {"type": "object", "subtype": "error", "description": "TypeError: Cannot read properties of null (reading 'value')"},
            "exceptionDetails": {
                "exceptionId": 1, "text": "Uncaught", "lineNumber": 0, "columnNumber": 34,
                "exception": {"type": "object", "subtype": "error", "description": "TypeError: Cannot read properties of null (reading 'value')"}
            }
        }))
        .await
        .expect_err("JavaScript exception must not be a successful description");

        assert!(
            error
                .to_string()
                .contains("TypeError: Cannot read properties of null (reading 'value')")
        );
    }

    #[tokio::test]
    async fn eval_rejects_exception_details_with_text_before_value() {
        let error = eval_response(json!({
            "result": {"type": "string", "value": "Timeout"},
            "exceptionDetails": {
                "exceptionId": 2, "text": "Uncaught (in promise) Timeout", "lineNumber": 0, "columnNumber": 0
            }
        }))
        .await
        .expect_err("JavaScript exception must take precedence over a value");

        assert!(error.to_string().contains("Uncaught (in promise) Timeout"));
    }

    #[tokio::test]
    async fn eval_rejects_exception_details_without_value_or_description() {
        let error = eval_response(json!({
            "result": {"type": "undefined"},
            "exceptionDetails": {
                "exceptionId": 3, "text": "Uncaught SyntaxError: Unexpected token ')'", "lineNumber": 0, "columnNumber": 0
            }
        }))
        .await
        .expect_err("JavaScript exception must not become successful null");

        assert!(
            error
                .to_string()
                .contains("Uncaught SyntaxError: Unexpected token ')'")
        );
    }

    #[tokio::test]
    async fn eval_preserves_successful_values_descriptions_and_undefined() {
        let cases = [
            (json!({"type": "number", "value": 42}), json!(42)),
            (json!({"type": "boolean", "value": false}), json!(false)),
            (
                json!({"type": "string", "value": "ready", "description": "ignored"}),
                json!("ready"),
            ),
            (
                json!({"type": "object", "value": {"count": 2}}),
                json!({"count": 2}),
            ),
            (json!({"type": "object", "value": [1, 2]}), json!([1, 2])),
            (
                json!({"type": "object", "subtype": "null", "value": null}),
                Value::Null,
            ),
            (
                json!({"type": "object", "className": "Promise", "description": "Promise"}),
                json!("Promise"),
            ),
            (json!({"type": "undefined"}), Value::Null),
        ];
        for (remote_object, expected) in cases {
            assert_eq!(
                eval_response(json!({"result": remote_object}))
                    .await
                    .unwrap(),
                expected
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChromeDisplay, WaylandSession, apply_wayland_session, chrome_display, chrome_launch_args,
        default_user_data_dir, discover_wayland_session_with, is_live_unix_socket, lock_holder_pid,
        profile_holder_pid, resolve_dbus_address_with, resolve_wayland_display,
        select_wayland_runtime_dir, wayland_socket_names,
    };
    use std::ffi::OsString;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};
    use std::os::unix::fs::symlink;
    use std::os::unix::net::UnixListener;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    fn create_test_runtime_dir() -> PathBuf {
        let runtime_dir = std::env::temp_dir().join(format!(
            "browser-cli-wayland-test-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&runtime_dir).expect("create test runtime directory");
        runtime_dir
    }

    #[test]
    fn native_chromium_uses_config_profile() {
        assert_eq!(
            default_user_data_dir(Path::new("/usr/bin/chromium")),
            Path::new("/home/osso/.config/chromium")
        );
    }

    #[test]
    fn snap_chromium_uses_snap_profile() {
        assert_eq!(
            default_user_data_dir(Path::new("/snap/bin/chromium")),
            Path::new("/home/osso/snap/chromium/common/chromium")
        );
    }

    #[test]
    fn chrome_launch_args_use_default_chromium_profile() {
        let args = chrome_launch_args(
            9222,
            ChromeDisplay::X11,
            default_user_data_dir(Path::new("/usr/bin/chromium")),
        );

        assert!(args.contains(&OsString::from("--remote-debugging-port=9222")));
        assert!(args.contains(&OsString::from(
            "--user-data-dir=/home/osso/.config/chromium"
        )));
        assert!(args.contains(&OsString::from("--no-first-run")));
        assert!(args.contains(&OsString::from("--no-default-browser-check")));
    }

    #[test]
    fn chrome_launch_args_open_no_startup_tab() {
        let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/profile"));

        assert!(
            args.iter()
                .all(|arg| arg.to_string_lossy().starts_with("--")),
            "{args:?}"
        );
    }

    #[test]
    fn lock_target_yields_the_holder_pid() {
        assert_eq!(lock_holder_pid("aso-4242"), Some(4242));
        assert_eq!(lock_holder_pid("my-host-name-77"), Some(77));
        assert_eq!(lock_holder_pid("linked"), None);
        assert_eq!(lock_holder_pid("aso-"), None);
    }

    #[test]
    fn stale_lock_from_a_dead_process_is_not_a_holder() {
        let profile = create_test_runtime_dir();
        symlink("aso-2147483647", profile.join("SingletonLock")).unwrap();

        assert_eq!(profile_holder_pid(&profile), None);
    }

    #[test]
    fn chrome_launch_args_use_explicit_profile() {
        let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/custom-profile"));

        assert!(args.contains(&OsString::from("--user-data-dir=/tmp/custom-profile")));
        assert!(!args.contains(&OsString::from(
            "--user-data-dir=/home/osso/.config/chromium"
        )));
    }

    #[test]
    fn chrome_launch_args_preserve_non_utf8_profile_path() {
        let path = PathBuf::from(OsString::from_vec(b"/tmp/profile-\xff".to_vec()));

        let args = chrome_launch_args(9222, ChromeDisplay::X11, &path);
        let profile_arg = args
            .iter()
            .find(|arg| arg.as_os_str().as_bytes().starts_with(b"--user-data-dir="))
            .expect("profile argument");

        assert_eq!(
            profile_arg.as_os_str().as_bytes(),
            b"--user-data-dir=/tmp/profile-\xff"
        );
    }

    #[test]
    fn chrome_launch_args_use_native_wayland_when_available() {
        let args = chrome_launch_args(9222, ChromeDisplay::Wayland, Path::new("/tmp/profile"));

        assert!(args.contains(&OsString::from("--ozone-platform=wayland")));
    }

    #[test]
    fn chrome_launch_args_preserve_x11_without_wayland() {
        let args = chrome_launch_args(9222, ChromeDisplay::X11, Path::new("/tmp/profile"));

        assert!(!args.iter().any(|arg| {
            let arg = arg.to_string_lossy();
            arg.starts_with("--ozone-platform=") || arg.starts_with("--headless")
        }));
    }

    #[test]
    fn chrome_launch_args_run_headless_without_a_display() {
        let args = chrome_launch_args(9222, ChromeDisplay::Headless, Path::new("/tmp/profile"));

        assert!(args.contains(&OsString::from("--headless=new")));
    }

    #[test]
    fn the_display_follows_wayland_then_x11_then_none() {
        assert_eq!(chrome_display(true, Some(":0")), ChromeDisplay::Wayland);
        assert_eq!(chrome_display(false, Some(":0")), ChromeDisplay::X11);
        assert_eq!(chrome_display(false, Some("")), ChromeDisplay::Headless);
        assert_eq!(chrome_display(false, None), ChromeDisplay::Headless);
    }

    #[test]
    fn configured_runtime_directory_wins_over_user_fallback() {
        let runtime_dir = select_wayland_runtime_dir(Some("/custom/runtime".into()), Some(1000));

        assert_eq!(runtime_dir.as_deref(), Some(Path::new("/custom/runtime")));
    }

    #[test]
    fn missing_runtime_directory_uses_effective_user_directory() {
        let runtime_dir = select_wayland_runtime_dir(None, Some(1000));

        assert_eq!(runtime_dir.as_deref(), Some(Path::new("/run/user/1000")));
    }

    #[test]
    fn wayland_session_is_added_to_chromium_environment() {
        let mut command = Command::new("chromium");
        let session = WaylandSession {
            runtime_dir: PathBuf::from("/run/user/1000"),
            display: "wayland-1".to_string(),
            dbus_address: Some("unix:path=/run/user/1000/bus".into()),
        };

        apply_wayland_session(&mut command, Some(&session));
        let environment = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(ToOwned::to_owned)))
            .collect::<Vec<_>>();

        assert!(environment.contains(&("XDG_RUNTIME_DIR".into(), Some("/run/user/1000".into()))));
        assert!(environment.contains(&("WAYLAND_DISPLAY".into(), Some("wayland-1".into()))));
        assert!(environment.contains(&(
            "DBUS_SESSION_BUS_ADDRESS".into(),
            Some("unix:path=/run/user/1000/bus".into())
        )));
    }

    #[test]
    fn explicit_dbus_address_wins_over_runtime_discovery() {
        let address = resolve_dbus_address_with(
            Some("unix:path=/custom/bus".into()),
            Path::new("/run/user/1000"),
            |_| false,
        );

        assert_eq!(address, Some("unix:path=/custom/bus".into()));
    }

    #[test]
    fn empty_dbus_address_uses_live_canonical_runtime_bus() {
        let address =
            resolve_dbus_address_with(Some(OsString::new()), Path::new("/run/user/1000"), |path| {
                path == Path::new("/run/user/1000/bus")
            });

        assert_eq!(address, Some("unix:path=/run/user/1000/bus".into()));
    }

    #[test]
    fn dbus_discovery_rejects_noncanonical_runtime_path() {
        let address = resolve_dbus_address_with(None, Path::new("/tmp/runtime-1000"), |_| true);

        assert_eq!(address, None);
    }

    #[test]
    fn dbus_discovery_rejects_missing_or_stale_bus() {
        let address = resolve_dbus_address_with(None, Path::new("/run/user/1000"), |_| false);

        assert_eq!(address, None);
    }

    #[test]
    fn live_unix_socket_validation_rejects_regular_file_and_stale_socket() {
        let runtime_dir = create_test_runtime_dir();
        let regular_file = runtime_dir.join("regular");
        std::fs::write(&regular_file, "not a socket").expect("write regular file");
        assert!(!is_live_unix_socket(&regular_file));

        let socket = runtime_dir.join("bus");
        let listener = UnixListener::bind(&socket).expect("bind live socket");
        assert!(is_live_unix_socket(&socket));
        drop(listener);
        assert!(!is_live_unix_socket(&socket));
        std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
    }

    #[test]
    fn explicit_wayland_display_wins_over_runtime_discovery() {
        let display =
            resolve_wayland_display(Some("wayland-9"), None, ["wayland-1", "wayland-1.lock"]);

        assert_eq!(display.as_deref(), Some("wayland-9"));
    }

    #[test]
    fn x11_display_disables_wayland_socket_discovery() {
        let runtime_dir = create_test_runtime_dir();
        let unrelated_listener =
            UnixListener::bind(runtime_dir.join("pipewire-0")).expect("bind unrelated socket");
        unrelated_listener
            .set_nonblocking(true)
            .expect("make unrelated socket nonblocking");

        let session = discover_wayland_session_with(None, Some(":0"), || Some(runtime_dir.clone()));

        assert_eq!(session, None);
        let accept_error = unrelated_listener
            .accept()
            .expect_err("X11 selection must not connect to runtime sockets");
        assert_eq!(accept_error.kind(), std::io::ErrorKind::WouldBlock);
        drop(unrelated_listener);
        std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
    }

    #[test]
    fn missing_desktop_environment_uses_wayland_runtime_socket() {
        let display =
            resolve_wayland_display(None, None, ["wayland-1.lock", "pipewire-0", "wayland-1"]);

        assert_eq!(display.as_deref(), Some("wayland-1"));
    }

    #[test]
    fn runtime_discovery_ignores_non_socket_names() {
        let display =
            resolve_wayland_display(None, None, ["wayland-1.lock", "niri.wayland-1.sock"]);

        assert_eq!(display, None);
    }

    #[test]
    fn runtime_discovery_ignores_stale_wayland_sockets() {
        let runtime_dir = create_test_runtime_dir();
        let stale_path = runtime_dir.join("wayland-0");
        let stale_listener = UnixListener::bind(&stale_path).expect("bind stale socket");
        drop(stale_listener);
        let live_listener =
            UnixListener::bind(runtime_dir.join("wayland-1")).expect("bind live socket");
        let unrelated_listener =
            UnixListener::bind(runtime_dir.join("pipewire-0")).expect("bind unrelated socket");
        unrelated_listener
            .set_nonblocking(true)
            .expect("make unrelated socket nonblocking");

        let names = wayland_socket_names(&runtime_dir);

        assert_eq!(names, vec!["wayland-1"]);
        let accept_error = unrelated_listener
            .accept()
            .expect_err("discovery must not connect to unrelated sockets");
        assert_eq!(accept_error.kind(), std::io::ErrorKind::WouldBlock);
        drop(live_listener);
        drop(unrelated_listener);
        std::fs::remove_dir_all(runtime_dir).expect("remove test runtime directory");
    }
}
