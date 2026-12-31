use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::{Duration, Instant, sleep, timeout};

use crate::{Command, DialogCommand, EnpassArgs, GetCommand, TabsCommand};
mod downloads;
mod signing;

pub(crate) use downloads::DownloadsArgs;

const BROWSER_SOCKET_RELATIVE_PATH: &str = "browser/shared-tab.sock";
const AGENT_SOCKET_RELATIVE_PATH: &str = "browser-agent/shared-tab.sock";
/// Holds one runtime directory for each managed project that has its own browser.
const PROJECT_BROWSERS_DIR: &str = "/run/pi-agent-browser";
const BROWSER_SESSION_STORE_DIR: &str = "browser-cli/shared-sessions";
const AGENT_SESSION_STORE_DIR: &str = "browser-cli/agent-sessions";
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_SCREENSHOT_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);
/// The daemons give these commands 10 s: page load, target checks, movement and the page handlers.
const POINTER_TIMEOUT: Duration = Duration::from_secs(12);
const ENPASS_FILL_TIMEOUT: Duration = Duration::from_secs(70);
/// No new attempt starts after this time; Browser itself waits 3 s for a document in each one.
const DOCUMENT_RETRY_LIMIT: Duration = Duration::from_secs(15);
const DOCUMENT_RETRY_PAUSE: Duration = Duration::from_millis(100);
/// Browser refuses with this reason before it does anything.
const DOCUMENT_NOT_READY: &str = "target document is not ready";
/// A new document replaced the old one, possibly after a part of the operation.
const DOCUMENT_CHANGED: &str = "document changed";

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

    pub(crate) fn flag_name(self) -> &'static str {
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
    capability: &'a str,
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
    /// The tab whose page opened this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    opener: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct ClickResult {
    opened: Vec<BrowserTab>,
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
    let deadline = match request.command {
        "enpass_fill" | "enpass_second_step" => ENPASS_FILL_TIMEOUT,
        "click" | "hover" | "click_direct" | "hover_direct" => POINTER_TIMEOUT,
        _ => IO_TIMEOUT,
    };
    timeout(
        deadline,
        send_to_socket_with_limit(socket, request, max_response_bytes),
    )
    .await
    .context("Browser socket I/O timed out")?
}

/// Sends a request, and repeats it while a navigation replaces the document.
async fn send(
    backend: SharedBackend,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let start = Instant::now();
    loop {
        match send_once(backend, tab, command, argument, instance).await {
            Err(error) if can_repeat(command, &error) && start.elapsed() < DOCUMENT_RETRY_LIMIT => {
                sleep(DOCUMENT_RETRY_PAUSE).await;
            }
            result => return result,
        }
    }
}

fn can_repeat(command: &str, error: &anyhow::Error) -> bool {
    has_reason(error, DOCUMENT_NOT_READY)
        || (only_reads(command) && has_reason(error, DOCUMENT_CHANGED))
}

fn only_reads(command: &str) -> bool {
    matches!(
        command,
        "title" | "text" | "url" | "html" | "value" | "attr" | "count" | "snapshot"
    ) || command.starts_with("screenshot")
}

fn has_reason(error: &anyhow::Error, reason: &str) -> bool {
    error.to_string().ends_with(reason)
}

async fn send_once(
    backend: SharedBackend,
    tab: u64,
    command: &str,
    argument: &str,
    instance: Option<&str>,
) -> Result<serde_json::Value> {
    let socket = socket_path(backend, std::env::var_os("XDG_RUNTIME_DIR"))?;
    let max_response_bytes = if command.starts_with("screenshot") {
        MAX_SCREENSHOT_RESPONSE_BYTES
    } else {
        MAX_RESPONSE_BYTES
    };
    let capability = signing::sign(&signing::Operation {
        command,
        tab,
        instance,
        argument,
    })
    .await?;
    let request = Request {
        tab,
        command,
        argument,
        instance,
        capability: &capability,
    };
    send_with_limit(&socket, &request, max_response_bytes).await
}

pub(crate) async fn capabilities(backend: SharedBackend) -> Result<Vec<String>> {
    let payload = send(backend, 0, "capabilities", "", None).await?;
    let text = payload.as_str().context("Invalid capabilities response")?;
    serde_json::from_str(text).context("Expected a JSON array of daemon operations")
}

struct TargetSelection {
    tab: Option<String>,
    session: Option<String>,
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
        Command::Screenshot(args) => take_screenshot(backend, selection, args).await,
        Command::Wait(args) => wait_command(backend, selection, args).await,
        Command::Attach { selector, files } => attach(backend, selection, &selector, &files).await,
        Command::SaveSecret { target, output } => {
            save_secret(backend, selection, &target, &output).await
        }
        Command::Find { query } => search(backend, selection, &query, json).await,
        Command::Runtime { action } => read_runtime(backend, selection, action, json).await,
        Command::Dialog { action } => dialog(backend, selection, action, json).await,
        Command::Downloads(args) => downloads::run(backend, selection, args, json).await,
        Command::FailedRequests { wait_ms } => {
            if wait_ms.is_some() {
                bail!("--wait-ms requires --browser chromium");
            }
            let (tab, instance) = resolve_tab(backend, selection).await?;
            let result = send(backend, tab, "failed_requests", "", instance.as_deref()).await?;
            crate::failures::print_daemon(&result, json)
        }
        command => run_page_command(backend, command, selection, json).await,
    }
}

#[derive(Serialize)]
struct DialogReply<'a> {
    id: &'a str,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<&'a str>,
}

#[derive(Deserialize, Serialize)]
struct PageDialog {
    id: String,
    #[serde(rename = "type")]
    kind: DialogKind,
    text: String,
    origin: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum DialogKind {
    Alert,
    Confirm,
    Prompt,
}

impl DialogKind {
    fn name(self) -> &'static str {
        match self {
            Self::Alert => "alert",
            Self::Confirm => "confirm",
            Self::Prompt => "prompt",
        }
    }
}

/// The daemon serves only the caller's own Agent tab and rejects stale IDs; a reply is never retried.
async fn dialog(
    backend: SharedBackend,
    selection: TargetSelection,
    action: Option<DialogCommand>,
    json: bool,
) -> Result<()> {
    let (tab, bound) = resolve_tab(backend, selection).await?;
    let instance = fetch_tab_instance(backend, tab, bound, "dialog").await?;
    let Some(reply) = action.as_ref().and_then(dialog_reply) else {
        let result = send(backend, tab, "dialog", "", Some(&instance)).await?;
        return print_dialog(&result, json);
    };
    let argument = serde_json::to_string(&reply)?;
    let result = send_once(backend, tab, "dialog_reply", &argument, Some(&instance)).await?;
    if result != "ok" {
        bail!("Browser did not confirm the dialog reply");
    }
    println!("✓ Dialog {}ed", reply.action);
    Ok(())
}

fn dialog_reply(action: &DialogCommand) -> Option<DialogReply<'_>> {
    let (id, action, text) = match action {
        DialogCommand::Show => return None,
        DialogCommand::Accept { id } => (id, "accept", None),
        DialogCommand::Dismiss { id } => (id, "dismiss", None),
        DialogCommand::Answer { id, text } => (id, "answer", Some(text.as_str())),
    };
    Some(DialogReply { id, action, text })
}

fn print_dialog(result: &serde_json::Value, json: bool) -> Result<()> {
    let text = result
        .as_str()
        .context("Browser dialog response is not text")?;
    let dialog: Option<PageDialog> =
        serde_json::from_str(text).context("Browser returned an invalid dialog")?;
    if json {
        println!("{}", serde_json::to_string(&dialog)?);
        return Ok(());
    }
    match dialog {
        None => println!("No open dialog"),
        Some(dialog) => println!(
            "{} {} {}\n{}",
            dialog.kind.name(),
            dialog.id,
            dialog.origin,
            dialog.text
        ),
    }
    Ok(())
}

/// Browser reads the files itself; the signed argument binds their absolute paths.
async fn attach(
    backend: SharedBackend,
    selection: TargetSelection,
    target: &str,
    files: &[String],
) -> Result<()> {
    let paths = files
        .iter()
        .map(|file| absolute_path(file))
        .collect::<Result<Vec<_>>>()?;
    let argument = serde_json::json!({"target": target, "files": paths}).to_string();
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let result = send(backend, tab, "attach", &argument, instance.as_deref()).await?;
    if result != "ok" {
        bail!("Browser did not confirm attachment");
    }
    let count = paths.len();
    let noun = if count == 1 { "file" } else { "files" };
    println!("✓ Attached {count} {noun}");
    Ok(())
}

async fn save_secret(
    backend: SharedBackend,
    selection: TargetSelection,
    target: &str,
    output: &Path,
) -> Result<()> {
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let instance = instance.as_deref();
    let secret = match send(backend, tab, "value", target, instance).await {
        // `value` has found exactly one element, but it is not a form field.
        Err(error) if error.to_string() == "Browser value: invalid argument" => {
            send(backend, tab, "text", target, instance).await?
        }
        result => result?,
    };
    let secret = secret.as_str().context("Browser response is not text")?;
    crate::secret_file::save(secret, output)
}

fn absolute_path(file: &str) -> Result<String> {
    let path = std::path::absolute(file).with_context(|| format!("Cannot resolve {file}"))?;
    path.to_str()
        .map(str::to_owned)
        .with_context(|| format!("File path is not UTF-8: {file}"))
}

async fn require_snapshot_refs(backend: SharedBackend) -> Result<()> {
    let operations = capabilities(backend).await?;
    if !operations.iter().any(|op| op == "snapshot_refs") {
        bail!(
            "{} daemon lacks snapshot_refs support for --scope, --diff and find",
            backend.flag_name()
        );
    }
    Ok(())
}

async fn search(
    backend: SharedBackend,
    selection: TargetSelection,
    query: &str,
    json: bool,
) -> Result<()> {
    let (tab, instance) = resolve_tab(backend, selection).await?;
    require_snapshot_refs(backend).await?;
    // The search must not replace the baseline of the next snapshot diff.
    let argument = serde_json::json!({"scope": null, "diff": false, "baseline": false}).to_string();
    let result = send(backend, tab, "snapshot", &argument, instance.as_deref()).await?;
    let text = result
        .as_str()
        .context("Invalid browser snapshot response")?;
    let rows = serde_json::from_str(text).context("Malformed browser snapshot")?;
    crate::controls::find(query, rows, json).await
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
        TabsCommand::Switch { id } => switch_browser_session(backend, selection.session, &id).await,
        TabsCommand::Close => run_page_command(backend, Command::Close, selection, json).await,
    }
}

async fn take_screenshot(
    backend: SharedBackend,
    selection: TargetSelection,
    args: crate::screenshot::ScreenshotArgs,
) -> Result<()> {
    args.validate()?;
    let (command, argument) = match args.element.as_deref() {
        Some(target) => ("screenshot_element", target),
        None if args.annotate => ("screenshot_annotated", ""),
        None if args.full => ("screenshot_full", ""),
        None => ("screenshot", ""),
    };
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let result = send(backend, tab, command, argument, instance.as_deref()).await?;
    args.save_png(
        result
            .as_str()
            .context("Browser screenshot response is not text")?,
    )
}

async fn wait_command(
    backend: SharedBackend,
    selection: TargetSelection,
    args: crate::wait::WaitArgs,
) -> Result<()> {
    if args.sleep_if_requested().await? {
        return Ok(());
    }
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let condition = args.condition();
    let (command, argument) = if condition.kind == "attached" {
        ("count", condition.target.to_owned())
    } else {
        ("wait_state", serde_json::to_string(&condition)?)
    };
    condition
        .until(args.timeout_ms.unwrap_or(30_000), async || {
            // This wait has its own timeout.
            let reply = send_once(backend, tab, command, &argument, instance.as_deref()).await;
            let result = match reply {
                Err(error) if is_between_documents(&error) => return Ok(false),
                result => result?,
            };
            if command == "count" {
                return Ok(parse_element_count(&result)? > 0);
            }
            match result.as_str() {
                Some("true") => Ok(true),
                Some("false") => Ok(false),
                _ => bail!("Invalid browser wait result"),
            }
        })
        .await?;
    condition.report();
    Ok(())
}

/// The daemon refuses a page operation while a navigation replaces the document.
fn is_between_documents(error: &anyhow::Error) -> bool {
    has_reason(error, DOCUMENT_CHANGED) || has_reason(error, DOCUMENT_NOT_READY)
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
    id: &str,
) -> Result<()> {
    let session = session.with_context(|| {
        format!(
            "--browser {} tabs switch requires --session <key>",
            backend.flag_name()
        )
    })?;
    switch_session(backend, &session, id).await
}

async fn read_runtime(
    backend: SharedBackend,
    selection: TargetSelection,
    action: crate::RuntimeCommand,
    json: bool,
) -> Result<()> {
    let (kind, options) = action.parts();
    if options.reload || options.wait_ms.is_some() {
        bail!(
            "--reload and --wait-ms require --browser chromium; daemon queries read the current document without replay"
        );
    }
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let name = format!("runtime_{kind}");
    let result = send(backend, tab, &name, "", instance.as_deref()).await?;
    crate::runtime::print_daemon_events(kind, &result, json)
}

async fn run_page_command(
    backend: SharedBackend,
    command: Command,
    selection: TargetSelection,
    json: bool,
) -> Result<()> {
    let (name, argument) = command_request(backend, command)?;
    let (tab_id, instance) = resolve_tab(backend, selection).await?;
    let instance = match enpass_action(name) {
        Some(action) => Some(fetch_tab_instance(backend, tab_id, instance, action).await?),
        None => instance,
    };
    // Older daemons ignore snapshot arguments and return the whole document.
    if name == "snapshot" && !argument.is_empty() {
        require_snapshot_refs(backend).await?;
    }
    let result = send(backend, tab_id, name, &argument, instance.as_deref()).await?;
    print_page_result(name, &result, json)
}

/// The daemon requires a signed instance for these actions; `--tab` alone carries none.
async fn fetch_tab_instance(
    backend: SharedBackend,
    tab_id: u64,
    bound: Option<String>,
    action: &str,
) -> Result<String> {
    let instance = match bound {
        Some(instance) => instance,
        None => {
            let tabs = request_tabs(backend)
                .await
                .map_err(|_| anyhow::anyhow!("Cannot list browser tabs for {action}"))?;
            tabs.into_iter()
                .find(|tab| tab.id == tab_id)
                .context("Selected browser tab not found")?
                .instance
        }
    };
    if instance.is_empty() {
        bail!("{action} requires a browser instance");
    }
    Ok(instance)
}

fn print_page_result(name: &str, result: &serde_json::Value, json: bool) -> Result<()> {
    match name {
        "enpass_fill" => {
            let message = match result.as_str() {
                Some("filled") => "✓ Enpass fill completed",
                Some("username filled") => {
                    "✓ Username filled. The page shows no password field: continue the form, then run enpass-fill again"
                }
                _ => bail!("Enpass fill was not confirmed"),
            };
            println!("{message}");
        }
        "enpass_second_step" => {
            if result.as_str() != Some("code filled") {
                bail!("Enpass second step was not confirmed");
            }
            println!("✓ One-time code filled. The form is not submitted");
        }
        "fill" | "type" => println!("✓ {name}"),
        "back" | "forward" | "reload" => {
            result
                .as_str()
                .context("Browser response result is not text")?;
            println!("✓ {}", navigation_label(name));
        }
        "count" => println!("{}", parse_element_count(result)?),
        "click" | "click_direct" => print_click(result, json)?,
        "attr" => print_attribute(result, json)?,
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

fn print_click(result: &serde_json::Value, json: bool) -> Result<()> {
    let text = result
        .as_str()
        .context("Browser click response is not text")?;
    let click: ClickResult = serde_json::from_str(text)
        .context("The click was sent, but Browser returned an invalid click result")?;
    if json {
        println!("{}", serde_json::to_string(&click)?);
        return Ok(());
    }
    println!("✓ Clicked");
    for tab in &click.opened {
        println!("Opened tab [{}] {} - {}", tab.id, tab.title, tab.url);
    }
    Ok(())
}

/// Text output prints an absent attribute as an empty line; `--json` prints `null`.
fn print_attribute(result: &serde_json::Value, json: bool) -> Result<()> {
    let text = result
        .as_str()
        .context("Browser attr response is not text")?;
    let value: Option<String> =
        serde_json::from_str(text).context("Invalid browser attr response")?;
    if json {
        println!("{}", serde_json::to_string(&value)?);
    } else {
        println!("{}", value.unwrap_or_default());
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
            opener: item.opener.map(|id| id.to_string()),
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

async fn switch_session(backend: SharedBackend, session: &str, id: &str) -> Result<()> {
    let tabs = request_tabs(backend).await?;
    let tab = tabs
        .iter()
        .find(|tab| tab.id.to_string() == id)
        .with_context(|| format!("No tab has ID {id}; `tabs list` shows the IDs"))?;
    bind_session(backend, session, tab)?;
    println!(
        "✓ Session now uses tab [{}] {} - {}",
        tab.id, tab.title, tab.url
    );
    Ok(())
}

fn bind_session(backend: SharedBackend, session: &str, tab: &BrowserTab) -> Result<()> {
    session_store(backend)
        .and_then(|store| store.bind(session, &format!("{}:{}", tab.id, tab.instance)))
        .with_context(|| {
            format!(
                "Tab {0} is open, but session {session} is not bound to it; use --tab {0}",
                tab.id
            )
        })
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
            let binding = session_store(backend)?.bound_target(&key)?.context(
                "Browser session has no tab; run `open <url>` or `tabs switch <id>` first",
            )?;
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
        Command::EnpassFill { login } => ("enpass_fill", enpass_argument(&login)?),
        Command::EnpassSecondStep { login } => ("enpass_second_step", enpass_argument(&login)?),
        Command::Back => ("back", String::new()),
        Command::Forward => ("forward", String::new()),
        Command::Reload => ("reload", String::new()),
        Command::Close => ("close", String::new()),
        Command::Get { what } => get_request(what),
        Command::Eval { script } if backend == SharedBackend::Browser => ("eval", script),
        Command::Snapshot(args) if args.actionable() => {
            let argument = if args.scope.is_some() || args.diff {
                serde_json::json!({"scope":args.scope,"diff":args.diff}).to_string()
            } else {
                String::new()
            };
            ("snapshot", argument)
        }
        other => return interaction_request(backend, other),
    };
    Ok(request)
}

fn interaction_request(backend: SharedBackend, command: Command) -> Result<(&'static str, String)> {
    let request = match command {
        Command::Click {
            selector,
            direct: false,
        } => ("click", selector),
        Command::Click { selector, .. } => ("click_direct", selector),
        Command::Hover {
            selector,
            direct: false,
        } => ("hover", selector),
        Command::Hover { selector, .. } => ("hover_direct", selector),
        // The daemons set a checkbox without pointer input.
        Command::Check { selector, .. } => ("check", selector),
        Command::Uncheck { selector, .. } => ("uncheck", selector),
        Command::Select { selector, value } => (
            "select",
            serde_json::json!({"target":selector,"value":value}).to_string(),
        ),
        Command::Scroll { direction, pixels } => {
            let (x, y) = direction.offsets(pixels);
            (
                "scroll",
                serde_json::json!({"target":"","x":x,"y":y}).to_string(),
            )
        }
        Command::Fill { selector, text } => {
            ("fill", serde_json::json!([selector, text]).to_string())
        }
        Command::Type { selector, text } => {
            ("type", serde_json::json!([selector, text]).to_string())
        }
        Command::Press { key } => ("press", key),
        Command::Snapshot(_) => bail!(
            "--browser {} supports only snapshot --interactive --compact (-ic), with --scope or --diff. For page text use `get text`; other snapshot options need --browser chromium",
            backend.flag_name()
        ),
        Command::Eval { .. } => bail!(
            "eval is not supported by --browser {}. Read the page with `get`, `snapshot -ic` or `wait`; JavaScript needs --browser browser or --browser chromium",
            backend.flag_name()
        ),
        Command::BrokerUnlock { .. } => return Err(broker_unsupported(backend, "broker-unlock")),
        Command::BrokerFill { .. } => return Err(broker_unsupported(backend, "broker-fill")),
        _ => unreachable!("`run` or `command_request` handles every other command"),
    };
    Ok(request)
}

fn broker_unsupported(backend: SharedBackend, command: &str) -> anyhow::Error {
    let login = match backend {
        SharedBackend::Browser => "Use `enpass-fill --origin ORIGIN --username NAME`",
        SharedBackend::Agent => "Agent has no login fill: ask the user to log in",
    };
    anyhow::anyhow!(
        "{command} is not supported by --browser {}. {login}; {command} needs --browser chromium",
        backend.flag_name()
    )
}

fn enpass_argument(login: &EnpassArgs) -> Result<String> {
    let EnpassArgs {
        origin,
        username,
        item,
    } = login;
    let url = reqwest::Url::parse(origin).map_err(|_| anyhow::anyhow!("Invalid Enpass origin"))?;
    let secure = url.scheme() == "https";
    let local = url.scheme() == "http" && url.host_str() == Some("localhost");
    if !(secure || local) || url.origin().ascii_serialization() != *origin {
        bail!("Enpass origin must be an exact serialized HTTPS origin or HTTP localhost origin");
    }
    if username.is_empty() {
        bail!("Enpass username must not be empty");
    }
    let mut argument = serde_json::json!({"origin": origin, "username": username});
    if let Some(item) = item {
        if !is_canonical_uuid(item) {
            bail!("Enpass item must be a canonical UUID: lowercase hexadecimal in 8-4-4-4-12 form");
        }
        argument["item"] = item.as_str().into();
    }
    Ok(argument.to_string())
}

fn is_canonical_uuid(text: &str) -> bool {
    text.len() == 36
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => matches!(byte, b'0'..=b'9' | b'a'..=b'f'),
        })
}

fn get_request(what: GetCommand) -> (&'static str, String) {
    match what {
        GetCommand::Url => ("url", String::new()),
        GetCommand::Title => ("title", String::new()),
        GetCommand::Text { selector } => ("text", selector.unwrap_or_default()),
        GetCommand::Count { selector } => ("count", selector),
        GetCommand::Value { selector } => ("value", selector),
        GetCommand::Html { selector } => ("html", selector),
        GetCommand::Attr { selector, name } => {
            ("attr", serde_json::json!([selector, name]).to_string())
        }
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
        capability: "pcap1.synthetic",
    };
    send_to_socket_with_limit(socket, &request, MAX_RESPONSE_BYTES).await
}

async fn send_to_socket_with_limit(
    socket: &Path,
    request: &Request<'_>,
    max_response_bytes: usize,
) -> Result<serde_json::Value> {
    let mut stream = UnixStream::connect(socket).await.map_err(|error| {
        let hint = connect_hint(socket, error.kind());
        let failure = format!(
            "Failed to connect to browser socket {}{hint}",
            socket.display()
        );
        anyhow::Error::new(error).context(failure)
    })?;
    exchange(&mut stream, request, max_response_bytes).await
}

fn connect_hint(socket: &Path, error: ErrorKind) -> &'static str {
    if !matches!(error, ErrorKind::NotFound | ErrorKind::ConnectionRefused) {
        return "";
    }
    let has_no_browser = socket
        .ancestors()
        .find(|path| path.parent() == Some(Path::new(PROJECT_BROWSERS_DIR)))
        .is_some_and(|project| !project.exists());
    if has_no_browser {
        ": this project has no browser of its own. Pass `host` (for example aso), or ask Maintenance for a browser"
    } else {
        ": the browser does not run now"
    }
}

async fn exchange(
    stream: &mut UnixStream,
    request: &Request<'_>,
    max_response_bytes: usize,
) -> Result<serde_json::Value> {
    let payload = serde_json::to_vec(request)?;
    if payload.len() + 1 > MAX_REQUEST_BYTES {
        bail!("Browser request exceeds the message size limit");
    }
    write_request(stream, &payload).await?;
    stream
        .shutdown()
        .await
        .context("Failed to close browser request")?;
    let response = read_bounded_line(stream, max_response_bytes).await?;
    let response: Response = serde_json::from_slice(&response)
        .map_err(|_| anyhow::anyhow!("Browser returned invalid JSON"))?;
    response_result(request.command, response)
}

async fn write_request(stream: &mut UnixStream, request: &[u8]) -> Result<()> {
    stream
        .write_all(request)
        .await
        .context("Failed to write browser request")?;
    stream
        .write_all(b"\n")
        .await
        .context("Failed to finish browser request")
}

/// The name of an Enpass daemon command in messages.
fn enpass_action(command: &str) -> Option<&'static str> {
    match command {
        "enpass_fill" => Some("Enpass fill"),
        "enpass_second_step" => Some("Enpass second step"),
        _ => None,
    }
}

/// The reasons that have another meaning for the second step than for a login fill.
fn second_step_failure(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "denied" => {
            "denied: Enpass did not find exactly one login with a one-time code for this site and username. Enpass does not tell which part is missing. Ask the user to check the item"
        }
        "unavailable: no_code_field" => {
            "unavailable: the page shows no one-time code field that can be filled. For a passkey, click the passkey button of the page. Backup codes are not supported"
        }
        "unavailable: several_code_fields" => {
            "unavailable: the page shows more than one possible code field. Close the other forms first"
        }
        "unavailable: enpass_error" => "unavailable: Enpass could not give the one-time code",
        _ => return enpass_failure(reason),
    })
}

/// Explains a failed `enpass-fill` and names the next step. The daemon's own text is never shown.
fn enpass_failure(reason: &str) -> Option<&'static str> {
    Some(match reason {
        "denied" => {
            "denied: Enpass did not find exactly one login for this site and username. The item needs a website field with this site or its parent domain, and exactly this username. Enpass does not tell which part is missing. Ask the user to check the item"
        }
        "denied: locked" => "denied: Enpass is locked. Ask the user to unlock it, then try again",
        "denied: cooldown" => {
            "denied: Enpass refuses requests for a short time. Wait one minute, then try again"
        }
        "denied: busy" => "denied: Enpass waits for another approval. Try again after it",
        "denied: unverified_caller" => {
            "denied: Enpass accepts only the browser-cli that is installed in /usr/local/bin"
        }
        "denied: request_spent" => "denied: Enpass already used this request. Try again",
        "denied: disconnected" => "denied: the connection to Enpass closed. Try again",
        "unavailable" => "unavailable: this tab cannot use Enpass",
        "unavailable: other_origin" => {
            "unavailable: the tab shows another origin. Check it with `get url`"
        }
        "unavailable: loading" => "unavailable: the page is still loading. Wait, then try again",
        "unavailable: no_login_field" => {
            "unavailable: the page shows no username or password field that can be filled. Open the login form first"
        }
        "unavailable: several_login_fields" => {
            "unavailable: the page shows more than one possible login field. Close the other forms first"
        }
        "unavailable: busy" => {
            "unavailable: another login request is open in this tab. Close it, then try again"
        }
        "unavailable: page_changed" => {
            "unavailable: the page or its fields changed during the fill. Check the page, then try again"
        }
        "unavailable: no_connection" => {
            "unavailable: Enpass does not run. Ask the user to start it"
        }
        "unavailable: enpass_error" => {
            "unavailable: Enpass could not give the password. The item can be without a password"
        }
        "unavailable: timeout" => "unavailable: Enpass did not answer in time",
        _ => return None,
    })
}

/// The count in the daemon's `denied: N items match`.
fn matching_item_count(reason: &str) -> Option<u32> {
    reason
        .strip_prefix("denied: ")?
        .strip_suffix(" items match")?
        .parse()
        .ok()
}

fn response_result(command: &str, response: Response) -> Result<serde_json::Value> {
    if response.ok {
        return response.result.context("Browser response has no result");
    }
    let reason = response.error.as_ref().and_then(serde_json::Value::as_str);
    // The Enpass spec allows only its fixed outcomes; other replies stay redacted.
    if let Some(action) = enpass_action(command) {
        let explain = match command {
            "enpass_second_step" => second_step_failure,
            _ => enpass_failure,
        };
        if let Some(count) = reason.and_then(matching_item_count) {
            bail!("{action} denied: {count} items match. Select one with --item UUID");
        }
        if let Some(failure) = reason.and_then(explain) {
            bail!("{action} {failure}");
        }
    } else if let Some(reason) = reason {
        // Browser's daemon errors are fixed rule strings; relay them verbatim.
        bail!("Browser {command}: {reason}")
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
    async fn relays_daemon_error_strings_verbatim() {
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
        assert_eq!(error.to_string(), "Browser click: tab is protected");
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn actionable_snapshot_argument_is_empty() {
        let request = command_request(
            SharedBackend::Browser,
            Command::Snapshot(crate::SnapshotArgs {
                interactive: true,
                compact: true,
                scope: None,
                diff: false,
                react: false,
                depth: None,
                filter: None,
                full: false,
                mini: false,
            }),
        )
        .unwrap();
        assert_eq!(request, ("snapshot", String::new()));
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
}
