use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::time::{Duration, sleep, timeout};

use crate::{Command, GetCommand};

const ACTION_TIMEOUT: Duration = Duration::from_millis(1500);
const ACTION_PROBE_INTERVAL: Duration = Duration::from_millis(50);
const ELEMENT_KEY: &str = "element-6066-11e4-a52e-4f735466cecf";
const ACTION_PROBE_SCRIPT: &str = r#"
const [element, textAction] = arguments;
if (textAction) {
    const textInputTypes = ["text", "search", "tel", "url", "email", "password", "number",
                            "date", "month", "week", "time", "datetime-local"];
    const editable = element instanceof HTMLInputElement ? textInputTypes.includes(element.type)
        : element instanceof HTMLTextAreaElement || element.isContentEditable;
    if (!editable) return {state: "not_editable"};
    if (element.readOnly || element.getAttribute("aria-readonly") === "true") {
        return {state: "read_only"};
    }
}
if (element.getAttribute("aria-disabled") === "true") return {state: "disabled"};

// Use the center of the first client rect clipped to the viewport, as for WebDriver click.
const rect = element.getClientRects()[0];
if (!rect || rect.width <= 0 || rect.height <= 0) return {state: "no_bounds"};
const left = Math.max(0, rect.left);
const top = Math.max(0, rect.top);
const right = Math.min(window.innerWidth, rect.right);
const bottom = Math.min(window.innerHeight, rect.bottom);
if (right <= left || bottom <= top) {
    element.scrollIntoView({block: "center", inline: "center", behavior: "instant"});
    return {state: "outside_viewport"};
}
const hit = document.elementFromPoint(Math.floor((left + right) / 2), Math.floor((top + bottom) / 2));
if (!element.contains(hit)) return {state: "obscured"};
return {state: "ready", bounds: [rect.left, rect.top, rect.width, rect.height]};
"#;

#[derive(PartialEq)]
struct ActionSample {
    id: String,
    bounds: [f64; 4],
}

enum ActionProbe {
    Ready(ActionSample),
    Pending(&'static str),
}

#[derive(serde::Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum ElementProbe {
    Ready { bounds: [f64; 4] },
    Disabled,
    NoBounds,
    OutsideViewport,
    Obscured,
    ReadOnly,
    NotEditable,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct WpeSessionRecord {
    port: u16,
    session_id: String,
}

struct Driver {
    client: reqwest::Client,
    base: String,
    session_id: String,
}

impl Driver {
    async fn request(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        let mut request = self
            .client
            .request(method, format!("{}{}", self.base, path));
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request
            .send()
            .await
            .context("WPE WebDriver request failed")?;
        Self::decode_response(response).await
    }

    async fn decode_response(response: reqwest::Response) -> Result<Value> {
        let status = response.status();
        let value: Value = response
            .json()
            .await
            .context("WPE WebDriver returned invalid JSON")?;
        if !status.is_success() {
            let error = value
                .pointer("/value/error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error");
            let message = value
                .pointer("/value/message")
                .and_then(Value::as_str)
                .unwrap_or("no message");
            bail!("WPE WebDriver {error}: {message}");
        }
        Ok(value)
    }

    fn session_path(&self, suffix: &str) -> String {
        format!(
            "/session/{}/{}",
            self.session_id,
            suffix.trim_start_matches('/')
        )
    }

    async fn element(&self, selector: &str) -> Result<String> {
        let value = self
            .request(
                reqwest::Method::POST,
                &self.session_path("element"),
                Some(json!({"using": "css selector", "value": selector})),
            )
            .await?;
        value
            .pointer("/value/element-6066-11e4-a52e-4f735466cecf")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .context("WPE WebDriver did not return an element handle")
    }

    async fn matching_elements(&self, selector: &str) -> Result<Vec<String>> {
        let result = self
            .request(
                reqwest::Method::POST,
                &self.session_path("elements"),
                Some(json!({"using": "css selector", "value": selector})),
            )
            .await?;
        let elements = result["value"]
            .as_array()
            .context("WPE WebDriver did not return a list of element handles")?;
        elements
            .iter()
            .map(|element| {
                element[ELEMENT_KEY]
                    .as_str()
                    .map(str::to_owned)
                    .context("WPE WebDriver did not return an element handle")
            })
            .collect()
    }

    async fn any_visible(&self, selector: &str) -> Result<bool> {
        for id in self.matching_elements(selector).await? {
            match self.query_element_flag(&id, "displayed").await {
                Ok(true) => return Ok(true),
                Ok(false) => (),
                Err(error)
                    if error
                        .to_string()
                        .starts_with("WPE WebDriver stale element reference:") =>
                {
                    ()
                }
                Err(error) => return Err(error),
            }
        }
        Ok(false)
    }

    async fn find_unique_action_element(&self, selector: &str) -> Result<Option<String>> {
        let elements = self.matching_elements(selector).await?;
        match elements.as_slice() {
            [] => Ok(None),
            [element] => Ok(Some(element.clone())),
            _ => bail!(
                "WPE selector {selector:?} is ambiguous ({} matches)",
                elements.len()
            ),
        }
    }

    async fn query_element_flag(&self, id: &str, flag: &str) -> Result<bool> {
        let result = self
            .request(
                reqwest::Method::GET,
                &self.session_path(&format!("element/{id}/{flag}")),
                None,
            )
            .await?;
        result["value"]
            .as_bool()
            .with_context(|| format!("WPE WebDriver did not return a Boolean for {flag}"))
    }

    async fn probe_action_element(&self, selector: &str, text_action: bool) -> Result<ActionProbe> {
        let Some(id) = self.find_unique_action_element(selector).await? else {
            return Ok(ActionProbe::Pending("no matching element"));
        };
        if !self.query_element_flag(&id, "displayed").await? {
            return Ok(ActionProbe::Pending("element is not displayed"));
        }
        if !self.query_element_flag(&id, "enabled").await? {
            return Ok(ActionProbe::Pending("element is disabled"));
        }
        match self.query_action_geometry(&id, text_action).await? {
            ElementProbe::Ready { bounds } => Ok(ActionProbe::Ready(ActionSample { id, bounds })),
            ElementProbe::Disabled => Ok(ActionProbe::Pending("element is disabled")),
            ElementProbe::NoBounds => Ok(ActionProbe::Pending("element has no visible bounds")),
            ElementProbe::OutsideViewport => {
                Ok(ActionProbe::Pending("element is outside the viewport"))
            }
            ElementProbe::Obscured => Ok(ActionProbe::Pending(
                "element does not receive pointer events",
            )),
            ElementProbe::ReadOnly => bail!("WPE element for {selector:?} is read-only"),
            ElementProbe::NotEditable => {
                bail!("WPE element for {selector:?} is not a supported text-editable element")
            }
        }
    }

    async fn query_action_geometry(&self, id: &str, text_action: bool) -> Result<ElementProbe> {
        let result = self
            .request(
                reqwest::Method::POST,
                &self.session_path("execute/sync"),
                Some(json!({"script": ACTION_PROBE_SCRIPT, "args": [{(ELEMENT_KEY): id}, text_action]})),
            )
            .await?;
        serde_json::from_value(result["value"].clone())
            .context("WPE WebDriver returned invalid action readiness data")
    }

    async fn await_action_element(&self, selector: &str, text_action: bool) -> Result<String> {
        let mut waiting_for = "readiness probe did not complete";
        timeout(ACTION_TIMEOUT, async {
            let mut previous = None;
            loop {
                match self.probe_action_element(selector, text_action).await? {
                    ActionProbe::Ready(sample) if previous.as_ref() == Some(&sample) => {
                        return Ok(sample.id);
                    }
                    ActionProbe::Ready(sample) => {
                        previous = Some(sample);
                        waiting_for = "element bounds did not stabilize";
                    }
                    ActionProbe::Pending(reason) => {
                        previous = None;
                        waiting_for = reason;
                    }
                }
                sleep(ACTION_PROBE_INTERVAL).await;
            }
        })
        .await
        .with_context(|| format!("WPE element for {selector:?} is not ready: {waiting_for}"))?
    }

    async fn element_command(&self, id: &str, command: &str, body: Option<Value>) -> Result<Value> {
        self.request(
            reqwest::Method::POST,
            &self.session_path(&format!("element/{id}/{command}")),
            body,
        )
        .await
    }

    async fn navigate(&self, url: &str) -> Result<()> {
        self.request(
            reqwest::Method::POST,
            &self.session_path("url"),
            Some(json!({"url": url})),
        )
        .await?;
        Ok(())
    }

    async fn selected_window(&self, tab: Option<&str>) -> Result<String> {
        let handles = self
            .request(
                reqwest::Method::GET,
                &self.session_path("window/handles"),
                None,
            )
            .await?;
        let handles = handles
            .get("value")
            .and_then(Value::as_array)
            .context("WPE WebDriver returned no window handles")?;
        let names: Vec<&str> = handles.iter().filter_map(Value::as_str).collect();
        let selected = match tab {
            Some(tab) if names.contains(&tab) => tab.to_owned(),
            Some(tab) => bail!("WPE window handle '{tab}' is not in this named session"),
            None if names.len() == 1 => names[0].to_owned(),
            None => bail!(
                "WPE session has {} window handles; pass --tab <handle> explicitly",
                names.len()
            ),
        };
        self.request(
            reqwest::Method::POST,
            &self.session_path("window"),
            Some(json!({"handle": selected})),
        )
        .await?;
        Ok(selected)
    }
}

struct SessionLock(std::fs::File);

impl SessionLock {
    fn acquire(session: &str) -> Result<Self> {
        let path = session_store_path(session)?.with_extension("lock");
        Self::acquire_path(&path)
    }

    fn acquire_path(path: &Path) -> Result<Self> {
        let parent = path.parent().context("WPE session store has no parent")?;
        std::fs::create_dir_all(parent).context("Failed to create WPE session store")?;
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(path)?;
        #[cfg(unix)]
        if unsafe { libc::flock(std::os::fd::AsRawFd::as_raw_fd(&file), libc::LOCK_EX) } != 0 {
            return Err(std::io::Error::last_os_error())
                .context("Failed to lock WPE named session");
        }
        Ok(Self(file))
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::flock(std::os::fd::AsRawFd::as_raw_fd(&self.0), libc::LOCK_UN);
        }
    }
}

fn session_store_path(session: &str) -> Result<PathBuf> {
    let root = match std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    {
        Some(path) => path,
        None => PathBuf::from(
            std::env::var_os("HOME").context("Cannot locate WPE session store: HOME is not set")?,
        )
        .join(".local/state"),
    };
    Ok(session_store_path_in(&root, session))
}

fn session_store_path_in(root: &Path, session: &str) -> PathBuf {
    let key = session
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    root.join("browser-cli/wpe-sessions").join(key)
}

fn wpe_binary() -> Result<PathBuf> {
    let value = std::env::var_os("BROWSER_CLI_WPE_BINARY")
        .context("Set BROWSER_CLI_WPE_BINARY to the absolute WPE browser release path")?;
    let path = PathBuf::from(value);
    if !path.is_absolute() || !path.is_file() {
        bail!(
            "BROWSER_CLI_WPE_BINARY must be an absolute path to an existing browser release file"
        );
    }
    Ok(path)
}

async fn create_session(base: &str, binary: &Path) -> Result<String> {
    let response = reqwest::Client::new()
        .post(format!("{base}/session"))
        .json(&json!({
            "capabilities": { "alwaysMatch": { "browserName": "Browser", "wpe:browserOptions": {
                "binary": binary, "args": ["--automation"]
            }}}
        }))
        .send()
        .await
        .context("Could not connect to the configured local WPE WebDriver port")?;
    let status = response.status();
    let value: Value = response
        .json()
        .await
        .context("WPE WebDriver returned invalid session JSON")?;
    if !status.is_success() {
        bail!(
            "WPE WebDriver session creation failed: {}",
            value
                .pointer("/value/message")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
        );
    }
    value
        .pointer("/value/sessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .context("WPE WebDriver did not return a session id")
}

async fn connect(port: u16, session: &str, tab: Option<&str>, create: bool) -> Result<Driver> {
    let binary = wpe_binary()?;
    let store = session_store_path(session)?;
    connect_stored(&store, port, session, &binary, tab, create).await
}

async fn connect_stored(
    store: &Path,
    port: u16,
    session: &str,
    binary: &Path,
    tab: Option<&str>,
    create: bool,
) -> Result<Driver> {
    let base = format!("http://127.0.0.1:{port}");
    let session_id = load_or_create_session_id(store, port, session, &base, binary, create).await?;
    let mut driver = Driver {
        client: reqwest::Client::new(),
        base,
        session_id,
    };
    match driver.selected_window(tab).await {
        Err(error) if is_ended_session(&error) => {
            std::fs::remove_file(store)?;
            if !create {
                bail!("WPE session '{session}' has ended; run 'open <url>' to start it again");
            }
            driver.session_id = create_and_store_session(store, port, &driver.base, binary).await?;
            driver.selected_window(tab).await?;
        }
        result => {
            result?;
        }
    }
    Ok(driver)
}

fn is_ended_session(error: &anyhow::Error) -> bool {
    error
        .to_string()
        .starts_with("WPE WebDriver invalid session id:")
}

async fn load_or_create_session_id(
    store: &Path,
    port: u16,
    session: &str,
    base: &str,
    binary: &Path,
    create: bool,
) -> Result<String> {
    match std::fs::read_to_string(store) {
        Ok(record) => validate_session_record(&record, port, session),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && create => {
            create_and_store_session(store, port, base, binary).await
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            bail!("WPE session '{session}' does not exist; run 'open <url>' first")
        }
        Err(error) => Err(error).context("Failed to read WPE named session"),
    }
}

fn validate_session_record(data: &str, port: u16, session: &str) -> Result<String> {
    let record: WpeSessionRecord =
        serde_json::from_str(data).context("WPE named session record is invalid")?;
    if record.port != port {
        bail!(
            "WPE named session '{session}' belongs to driver port {}; refusing to use it on port {port}",
            record.port
        );
    }
    Ok(record.session_id)
}

async fn create_and_store_session(
    store: &Path,
    port: u16,
    base: &str,
    binary: &Path,
) -> Result<String> {
    let session_id = create_session(base, binary).await?;
    if let Some(parent) = store.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let record = WpeSessionRecord {
        port,
        session_id: session_id.clone(),
    };
    std::fs::write(store, serde_json::to_vec(&record)?)
        .context("Failed to save WPE named session")?;
    Ok(session_id)
}

fn validate_command(command: &Command) -> Result<()> {
    match command {
        Command::Open { .. }
        | Command::GlobalcomixWebNext
        | Command::BrokerFill { .. }
        | Command::BrokerUnlock { .. }
        | Command::Close
        | Command::Click { .. }
        | Command::Type { .. }
        | Command::Fill { .. }
        | Command::Press { .. }
        | Command::Get { .. } => Ok(()),
        Command::Screenshot(args) if !args.full && args.element.is_none() && !args.annotate => {
            args.validate()
        }
        Command::Wait(args) if matches!(args.condition().kind, "attached" | "visible") => Ok(()),
        Command::Snapshot(_) if is_supported_interactive_snapshot(command) => Ok(()),
        Command::Wait(_) => bail!("WPE supports only selector, --visible or millisecond waits"),
        Command::Snapshot(_) => bail!(
            "WPE snapshot supports only 'snapshot --interactive'; output is an interactive DOM label list, not an accessibility tree"
        ),
        _ => bail!("This command is not supported for --browser wpe; no CDP fallback is available"),
    }
}

fn is_supported_interactive_snapshot(command: &Command) -> bool {
    matches!(
        command,
        Command::Snapshot(crate::SnapshotArgs {
            interactive: true,
            scope: None,
            diff: false,
            react: false,
            depth: None,
            filter: None,
            full: false,
            mini: false,
            ..
        })
    )
}

fn require_session(session: Option<String>) -> Result<String> {
    session
        .filter(|s| !s.trim().is_empty())
        .context("WPE requires an explicit --session name or BROWSER_CLI_SESSION")
}

pub async fn run(
    command: Command,
    port: u16,
    session: Option<String>,
    tab: Option<String>,
    json_output: bool,
) -> Result<()> {
    validate_command(&command)?;
    let session = require_session(session)?;
    let _lock = SessionLock::acquire(&session)?;
    let driver = connect(
        port,
        &session,
        tab.as_deref(),
        matches!(command, Command::Open { .. }),
    )
    .await?;
    dispatch(command, &driver, &session, json_output).await
}

async fn dispatch(
    command: Command,
    driver: &Driver,
    session: &str,
    json_output: bool,
) -> Result<()> {
    match command {
        Command::Open { url } => open_url(driver, &url).await,
        Command::Close => close_session(driver, session).await,
        Command::GlobalcomixWebNext => enable_web_next(driver).await,
        Command::Screenshot(args) => {
            let result = driver
                .request(
                    reqwest::Method::GET,
                    &driver.session_path("screenshot"),
                    None,
                )
                .await?;
            args.save_png(
                result["value"]
                    .as_str()
                    .context("WebDriver did not return a screenshot")?,
            )
        }
        Command::BrokerFill { broker } => {
            let scope = broker_scope(driver, &broker).await?;
            crate::fill_target(&broker, &scope, &driver.session_id)
        }
        Command::BrokerUnlock { broker } => {
            let scope = broker_scope(driver, &broker).await?;
            crate::unlock_scope(&broker, &scope)
        }
        Command::Click { selector, .. } => click_element(driver, &selector).await,
        Command::Type { selector, text } => send_text(driver, &selector, &text, false).await,
        Command::Fill { selector, text } => send_text(driver, &selector, &text, true).await,
        Command::Press { key } => press_key(driver, &key).await,
        Command::Get { what } => get(driver, what, json_output).await,
        Command::Wait(args) => wait(driver, args).await,
        Command::Snapshot(args) => snapshot(driver, args.compact).await,
        _ => bail!("This command is not supported for --browser wpe; no CDP fallback is available"),
    }
}

/// The named-session lock covers window selection, top-frame selection and the broker call.
async fn broker_scope(driver: &Driver, args: &crate::BrokerArgs) -> Result<String> {
    driver
        .request(
            reqwest::Method::POST,
            &driver.session_path("frame"),
            Some(json!({"id":null})),
        )
        .await?;
    if !args.current_origin {
        return crate::explicit_broker_scope(args);
    }
    let page = driver
        .request(reqwest::Method::GET, &driver.session_path("url"), None)
        .await?;
    let url = page["value"]
        .as_str()
        .context("WebDriver did not return a page URL")?;
    crate::broker::read_mapped_scope_for_url(
        &crate::scope_config_path(args)?,
        url,
        args.scope.as_deref(),
    )
}

async fn enable_web_next(driver: &Driver) -> Result<()> {
    let page = driver
        .request(reqwest::Method::GET, &driver.session_path("url"), None)
        .await?;
    anyhow::ensure!(
        page["value"] == "https://globalcomix.com/favicon.ico",
        "Open https://globalcomix.com/favicon.ico first"
    );
    driver
        .request(
            reqwest::Method::POST,
            &driver.session_path("cookie"),
            Some(json!({"cookie":{"name":"web_next","value":"1","path":"/"}})),
        )
        .await?;
    Ok(())
}

async fn open_url(driver: &Driver, url: &str) -> Result<()> {
    driver.navigate(url).await?;
    println!("Opened {url}");
    Ok(())
}

async fn close_session(driver: &Driver, session: &str) -> Result<()> {
    driver
        .request(
            reqwest::Method::DELETE,
            &format!("/session/{}", driver.session_id),
            None,
        )
        .await?;
    std::fs::remove_file(session_store_path(session)?)?;
    println!("Closed WPE session '{session}'");
    Ok(())
}

async fn click_element(driver: &Driver, selector: &str) -> Result<()> {
    let id = driver.await_action_element(selector, false).await?;
    driver
        .element_command(&id, "click", Some(json!({})))
        .await?;
    println!("Clicked {selector}");
    Ok(())
}

async fn press_key(driver: &Driver, key: &str) -> Result<()> {
    let active = driver
        .request(
            reqwest::Method::GET,
            &driver.session_path("element/active"),
            None,
        )
        .await?;
    let id = active
        .pointer("/value/element-6066-11e4-a52e-4f735466cecf")
        .and_then(Value::as_str)
        .context("WPE WebDriver returned no active element")?;
    let key = w3c_key(key);
    driver
        .element_command(id, "value", Some(json!({"text": key, "value": [key]})))
        .await?;
    println!("Pressed {key}");
    Ok(())
}

async fn send_text(driver: &Driver, selector: &str, text: &str, clear: bool) -> Result<()> {
    let id = driver.await_action_element(selector, true).await?;
    if clear {
        driver
            .element_command(&id, "clear", Some(json!({})))
            .await?;
    }
    driver.element_command(&id, "value", Some(json!({"text": text, "value": text.chars().map(|c| c.to_string()).collect::<Vec<_>>()}))).await?;
    println!("{} {selector}", if clear { "Filled" } else { "Typed into" });
    Ok(())
}

fn w3c_key(key: &str) -> String {
    match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => "\u{e007}".into(),
        "tab" => "\u{e004}".into(),
        "escape" | "esc" => "\u{e00c}".into(),
        "backspace" => "\u{e003}".into(),
        "delete" => "\u{e017}".into(),
        "arrowup" | "up" => "\u{e013}".into(),
        "arrowdown" | "down" => "\u{e015}".into(),
        "arrowleft" | "left" => "\u{e012}".into(),
        "arrowright" | "right" => "\u{e014}".into(),
        _ => key.to_owned(),
    }
}

async fn get(driver: &Driver, what: GetCommand, json_output: bool) -> Result<()> {
    match what {
        GetCommand::Url => get_page_field(driver, "url", json_output).await,
        GetCommand::Title => get_page_field(driver, "title", json_output).await,
        GetCommand::Text { selector } => get_text(driver, selector.as_deref(), json_output).await,
        _ => bail!(
            "WPE supports get url, get title, and get text only; other get operations are not supported"
        ),
    }
}

async fn get_page_field(driver: &Driver, field: &str, json_output: bool) -> Result<()> {
    let value = driver
        .request(reqwest::Method::GET, &driver.session_path(field), None)
        .await?;
    print_value(field, value, json_output);
    Ok(())
}

async fn get_text(driver: &Driver, selector: Option<&str>, json_output: bool) -> Result<()> {
    let id = driver.element(selector.unwrap_or("body")).await?;
    let value = driver
        .request(
            reqwest::Method::GET,
            &driver.session_path(&format!("element/{id}/text")),
            None,
        )
        .await?;
    print_value("text", value, json_output);
    Ok(())
}

fn print_value(name: &str, value: Value, json_output: bool) {
    let value = value.get("value").cloned().unwrap_or(Value::Null);
    if json_output {
        println!("{}", json!({name:value}));
    } else {
        println!("{}", value.as_str().unwrap_or(""));
    }
}

async fn wait(driver: &Driver, args: crate::wait::WaitArgs) -> Result<()> {
    if args.sleep_if_requested().await? {
        return Ok(());
    }
    let condition = args.condition();
    condition
        .until(args.timeout_ms.unwrap_or(10_000), async || {
            if condition.kind == "visible" {
                return driver.any_visible(condition.target).await;
            }
            match driver.element(condition.target).await {
                Ok(_) => Ok(true),
                Err(error)
                    if error
                        .to_string()
                        .starts_with("WPE WebDriver no such element:") =>
                {
                    Ok(false)
                }
                Err(error) => Err(error),
            }
        })
        .await?;
    condition.report();
    Ok(())
}

async fn snapshot(driver: &Driver, compact: bool) -> Result<()> {
    let script = r#"return Array.from(document.querySelectorAll('a,button,input,select,textarea,summary,[role="button"],[role="link"],[role="checkbox"],[role="radio"],[role="combobox"],[role="menuitem"],[tabindex]:not([tabindex="-1"])')).filter(e=>!e.disabled&&e.getClientRects().length>0).map((e,i)=>({index:i,tag:e.tagName.toLowerCase(),role:e.getAttribute('role')||'',label:e.getAttribute('aria-label')||e.innerText||e.getAttribute('placeholder')||e.getAttribute('name')||'',type:e.getAttribute('type')||''}));"#;
    let result = driver
        .request(
            reqwest::Method::POST,
            &driver.session_path("execute/sync"),
            Some(json!({"script": script, "args": []})),
        )
        .await?;
    let labels = result.get("value").unwrap_or(&Value::Null);
    let output = format_snapshot_labels(labels, compact)?;
    println!("Interactive DOM labels (not a full accessibility tree):\n{output}");
    Ok(())
}

fn format_snapshot_labels(labels: &Value, compact: bool) -> Result<String> {
    if compact {
        Ok(serde_json::to_string(labels)?)
    } else {
        Ok(serde_json::to_string_pretty(labels)?)
    }
}

#[cfg(test)]
mod tests;
