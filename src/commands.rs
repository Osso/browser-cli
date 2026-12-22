use anyhow::{Context, Result, anyhow, bail};
use std::path::PathBuf;

use crate::cdp::{self, BrowserConfig, CdpConnection};
use crate::snapshot::{self, SnapshotOptions};
use crate::tab_target::{MISSING_SELECTOR, SessionStore, TabSelector};

const CHECK_CONDITION: &str = r#"(async ({kind, target}) => {
    if (kind === 'url') return location.href.includes(target);
    if (kind === 'load') return document.readyState === 'complete' ||
        (target === 'interactive' && document.readyState === 'interactive');
    if (kind === 'text') return !!document.body?.innerText.includes(target);
    const matches = document.querySelectorAll(target);
    if (kind === 'attached') return matches.length > 0;
    const visible = el => el.checkVisibility({opacityProperty: true, visibilityProperty: true}) &&
        [...el.getClientRects()].some(r => r.width > 0 && r.height > 0);
    if (kind === 'visible') return [...matches].some(visible);
    if (matches.length > 1) throw new Error('Ambiguous ready target');
    const el = matches[0];
    if (!el || !visible(el)) return false;
    const previous = el.getBoundingClientRect();
    await new Promise(resolve => setTimeout(resolve, 50));
    const current = document.querySelectorAll(target);
    if (current.length !== 1 || current[0] !== el || !visible(el)) return false;
    const rect = el.getBoundingClientRect();
    if (['x','y','width','height'].some(k => rect[k] !== previous[k])) return false;
    const hit = document.elementFromPoint(rect.x + rect.width / 2, rect.y + rect.height / 2);
    return !!hit && el.contains(hit) && !hit.closest(':disabled,[aria-disabled=true i],[inert]');
})"#;

/// Schemes whose URLs have no `//`, so `open` must not prefix them with `https://`.
const SCHEMES_WITHOUT_AUTHORITY: [&str; 6] = [
    "about:",
    "blob:",
    "chrome:",
    "data:",
    "javascript:",
    "view-source:",
];

/// The URL `open` navigates to: `input` itself when it names a scheme, otherwise `https://<input>`.
pub fn open_target_url(input: &str) -> String {
    let lowercase = input.to_ascii_lowercase();
    let names_scheme = input.contains("://")
        || SCHEMES_WITHOUT_AUTHORITY
            .iter()
            .any(|scheme| lowercase.starts_with(scheme));
    if names_scheme {
        input.to_string()
    } else {
        format!("https://{input}")
    }
}

pub async fn cmd_open(config: &BrowserConfig, url: String, json: bool) -> Result<()> {
    let destination = open_target_url(&url);
    let mut cdp = cdp::open_url(config, &destination).await?;
    let document = tokio::time::timeout(
        std::time::Duration::from_secs(30),
        read_navigation(&mut cdp, &destination),
    )
    .await
    .context("Timed out waiting for navigation")??;
    if json {
        println!("{document}");
    } else {
        println!(
            "✓ {}",
            document["title"]
                .as_str()
                .context("Missing document title")?
        );
        println!(
            "  {}",
            document["url"].as_str().context("Missing document URL")?
        );
    }
    Ok(())
}

async fn read_navigation(cdp: &mut CdpConnection, destination: &str) -> Result<serde_json::Value> {
    let must_leave_blank = matches!(
        destination.split(':').next(),
        Some("http" | "https" | "file" | "data")
    );
    loop {
        let document = cdp.eval("({title:document.title, url:location.href, loading:document.readyState==='loading'})").await?;
        let url = document["url"].as_str().context("Missing document URL")?;
        if url.starts_with("chrome-error://") {
            bail!("Navigation failed: Chromium loaded an error page");
        }
        if !(must_leave_blank && url == "about:blank") && document["loading"] == false {
            return Ok(serde_json::json!({"url":url,"title":document["title"]}));
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}

pub async fn cmd_simple_page(config: &BrowserConfig, method: &str, label: &str) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    cdp.send(method, serde_json::json!({})).await?;
    println!("✓ {}", label);
    Ok(())
}

mod action;
pub use action::{cmd_attach, cmd_fill, cmd_pointer, cmd_scroll, cmd_select, cmd_type};

fn click_point(rect: &serde_json::Value) -> Result<(f64, f64)> {
    let value = |name| {
        rect.get(name)
            .and_then(serde_json::Value::as_f64)
            .ok_or_else(|| anyhow!("Click target rectangle is missing {name}"))
    };
    let x = value("x")?;
    let y = value("y")?;
    let width = value("width")?;
    let height = value("height")?;
    if width <= 0.0 || height <= 0.0 {
        return Err(anyhow!("Click target is not visible"));
    }
    Ok((x + width / 2.0, y + height / 2.0))
}

fn mouse_click_events(point: (f64, f64)) -> Vec<(&'static str, serde_json::Value)> {
    let (x, y) = point;
    vec![
        (
            "mousePressed",
            serde_json::json!({ "type": "mousePressed", "x": x, "y": y, "button": "left", "clickCount": 1 }),
        ),
        (
            "mouseReleased",
            serde_json::json!({ "type": "mouseReleased", "x": x, "y": y, "button": "left", "clickCount": 1 }),
        ),
    ]
}

fn resolve_upload_paths(files: &[String]) -> Result<Vec<String>> {
    files
        .iter()
        .map(|file| {
            let path = PathBuf::from(file);
            if !path.exists() {
                return Err(anyhow!("File not found: {}", file));
            }
            path.canonicalize()
                .with_context(|| format!("Failed to resolve file path: {}", file))
                .map(|path| path.to_string_lossy().into_owned())
        })
        .collect()
}

pub async fn cmd_press(config: &BrowserConfig, key: &str) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    cdp.send(
        "Input.dispatchKeyEvent",
        serde_json::json!({ "type": "keyDown", "key": key }),
    )
    .await?;
    cdp.send(
        "Input.dispatchKeyEvent",
        serde_json::json!({ "type": "keyUp", "key": key }),
    )
    .await?;
    println!("✓ Pressed {}", key);
    Ok(())
}

pub async fn cmd_eval(config: &BrowserConfig, script: &str, json: bool) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let result = cdp.eval(script).await?;
    print_eval_result(&result, json)
}

pub fn print_eval_result(result: &serde_json::Value, json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(result)?);
    } else {
        println!("{}", serde_json::to_string_pretty(result)?);
    }
    Ok(())
}

pub async fn cmd_snapshot(config: &BrowserConfig, options: SnapshotOptions) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let output = snapshot::take_snapshot(&mut cdp, &options).await?;
    println!("{}", output);
    Ok(())
}

pub async fn cmd_get(config: &BrowserConfig, what: &crate::GetCommand, json: bool) -> Result<()> {
    let target = cdp::selected_target(config).await?;
    let ws = target
        .web_socket_debugger_url
        .as_deref()
        .context("Selected tab has no debugger URL")?;

    match what {
        crate::GetCommand::Title => print_field(json, "title", &target.title),
        crate::GetCommand::Url => print_field(json, "url", &target.url),
        crate::GetCommand::Text { selector } => {
            eval_and_print_str(ws, &build_text_script(selector)?).await?;
        }
        crate::GetCommand::Html { selector } => {
            eval_selector_field(ws, selector, "innerHTML").await?;
        }
        crate::GetCommand::Value { selector } => {
            eval_selector_field(ws, selector, "value").await?;
        }
        crate::GetCommand::Attr { selector, name } => {
            eval_selector_attr(ws, selector, name).await?;
        }
        crate::GetCommand::Count { selector } => {
            eval_selector_count(ws, selector).await?;
        }
    }
    Ok(())
}

async fn eval_selector_field(ws_url: &str, selector: &str, field: &str) -> Result<()> {
    let script = format!(
        "document.querySelector({})?.{} || ''",
        serde_json::to_string(selector)?,
        field
    );
    eval_and_print_str(ws_url, &script).await
}

async fn eval_selector_attr(ws_url: &str, selector: &str, name: &str) -> Result<()> {
    let script = format!(
        "document.querySelector({})?.getAttribute({}) || ''",
        serde_json::to_string(selector)?,
        serde_json::to_string(name)?
    );
    eval_and_print_str(ws_url, &script).await
}

async fn eval_selector_count(ws_url: &str, selector: &str) -> Result<()> {
    let script = format!(
        "document.querySelectorAll({}).length",
        serde_json::to_string(selector)?
    );
    let result = CdpConnection::connect(ws_url).await?.eval(&script).await?;
    println!("{}", result);
    Ok(())
}

fn build_text_script(selector: &Option<String>) -> Result<String> {
    Ok(match selector {
        Some(sel) => format!(
            "document.querySelector({})?.innerText || ''",
            serde_json::to_string(sel)?
        ),
        None => "document.body.innerText".to_string(),
    })
}

async fn eval_and_print_str(ws_url: &str, script: &str) -> Result<()> {
    let mut cdp = CdpConnection::connect(ws_url).await?;
    print_eval_str(&mut cdp, script).await
}

fn print_field(json: bool, key: &str, value: &str) {
    if json {
        println!("{}", serde_json::json!({ key: value }));
    } else {
        println!("{}", value);
    }
}

async fn print_eval_str(cdp: &mut CdpConnection, script: &str) -> Result<()> {
    let result = cdp.eval(script).await?;
    if let Some(text) = result.as_str() {
        println!("{}", text);
    }
    Ok(())
}

pub async fn cmd_tabs(
    config: &BrowserConfig,
    action: &crate::TabsCommand,
    json: bool,
) -> Result<()> {
    match action {
        crate::TabsCommand::List => print_tab_list(config, json).await,
        crate::TabsCommand::New { url } => create_tab(config, url.as_deref()).await,
        crate::TabsCommand::Close => close_tab(config).await,
        crate::TabsCommand::Switch { index } => bind_session_tab(config, *index).await,
    }
}

async fn print_tab_list(config: &BrowserConfig, json: bool) -> Result<()> {
    let targets = cdp::get_targets(config.port).await?;
    let selected = selected_tab_id(config)?;
    print!("{}", format_tab_list(&targets, selected.as_deref(), json)?);
    Ok(())
}

pub fn format_tab_list(
    targets: &[cdp::TargetJson],
    selected: Option<&str>,
    json: bool,
) -> Result<String> {
    if json {
        let tabs: Vec<_> = targets
            .iter()
            .map(|target| {
                let mut row = serde_json::json!({
                    "title": target.title,
                    "url": target.url,
                    "id": target.id,
                    "selected": selected == Some(target.id.as_str()),
                });
                if let Some(opener) = &target.opener {
                    row["opener"] = opener.as_str().into();
                }
                row
            })
            .collect();
        return Ok(format!("{}\n", serde_json::to_string_pretty(&tabs)?));
    }
    let lines = targets
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let mark = if selected == Some(target.id.as_str()) {
                "*"
            } else {
                " "
            };
            format!(
                "{mark}{index}: [{}] {} - {}",
                target.id, target.title, target.url
            )
        })
        .collect::<Vec<_>>();
    Ok(lines.join("\n") + if lines.is_empty() { "" } else { "\n" })
}

/// The tab this invocation would act on, without creating one.
fn selected_tab_id(config: &BrowserConfig) -> Result<Option<String>> {
    match &config.tab {
        Some(TabSelector::Tab(id)) => Ok(Some(id.clone())),
        Some(TabSelector::Session(session)) => {
            SessionStore::default_location()?.bound_target(session)
        }
        None => Ok(None),
    }
}

async fn create_tab(config: &BrowserConfig, url: Option<&str>) -> Result<()> {
    let target = cdp::create_background_tab(config, url.unwrap_or("about:blank")).await?;
    if let Some(TabSelector::Session(session)) = &config.tab {
        SessionStore::default_location()?.bind(session, &target.id)?;
    }
    println!("✓ New tab {}", target.id);
    Ok(())
}

async fn close_tab(config: &BrowserConfig) -> Result<()> {
    let target = cdp::selected_target(config).await?;
    let mut browser = cdp::connect_browser(config.port).await?;
    browser
        .send(
            "Target.closeTarget",
            serde_json::json!({ "targetId": target.id }),
        )
        .await?;
    println!("✓ Tab {} closed", target.id);
    Ok(())
}

async fn bind_session_tab(config: &BrowserConfig, idx: usize) -> Result<()> {
    let session = match &config.tab {
        Some(TabSelector::Session(session)) => session,
        Some(TabSelector::Tab(_)) => {
            bail!("tabs switch rebinds a --session; --tab already names the tab")
        }
        None => bail!(MISSING_SELECTOR),
    };
    let targets = cdp::get_targets(config.port).await?;
    let target = targets.get(idx).context("Tab index out of range")?;
    SessionStore::default_location()?.bind(session, &target.id)?;
    println!(
        "✓ Session now uses tab {}: {} [{}]",
        idx, target.title, target.id
    );
    Ok(())
}

pub async fn cmd_wait(config: &BrowserConfig, args: crate::wait::WaitArgs) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    if args.sleep_if_requested().await? {
        return Ok(());
    }
    let condition = args.condition();
    wait_for_condition(&mut cdp, &condition, args.timeout_ms.unwrap_or(30_000)).await?;
    condition.report();
    Ok(())
}

async fn wait_for_condition(
    cdp: &mut CdpConnection,
    condition: &crate::wait::Condition<'_>,
    limit_ms: u64,
) -> Result<()> {
    let argument = serde_json::to_string(condition)?;
    let script = format!("{CHECK_CONDITION}({argument})");
    condition
        .until(limit_ms, async || {
            cdp.eval_await(&script)
                .await?
                .as_bool()
                .context("Invalid CDP wait result")
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_keeps_urls_that_name_a_scheme_and_prefixes_bare_hosts() {
        let cases = [
            ("about:blank", "about:blank"),
            ("data:text/html,<p>hi</p>", "data:text/html,<p>hi</p>"),
            ("chrome://version", "chrome://version"),
            ("http://localhost:3000/a", "http://localhost:3000/a"),
            ("example.com/path", "https://example.com/path"),
            ("localhost:3000", "https://localhost:3000"),
        ];
        for (input, expected) in cases {
            assert_eq!(open_target_url(input), expected, "{input}");
        }
    }
    use futures::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio::time::{Duration, timeout};
    use tokio_tungstenite::{accept_async, tungstenite::Message};

    /// CDP fixture: answers a non-awaiting evaluate with a pending Promise, and
    /// an awaiting one with `response` once the client releases it.
    async fn serve_selector_wait(
        listener: TcpListener,
        response: Value,
        request_seen: oneshot::Sender<()>,
        response_released: oneshot::Receiver<()>,
    ) {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let request = ws.next().await.unwrap().unwrap();
        let request: Value = serde_json::from_str(request.to_text().unwrap()).unwrap();
        assert_eq!(request["method"], "Runtime.evaluate");
        let awaits_promise = request["params"]["awaitPromise"] == true;
        request_seen.send(()).unwrap();
        if !awaits_promise {
            ws.send(Message::Text(
                json!({"id": request["id"], "result": {"result": {
                    "type": "object", "className": "Promise", "description": "Promise"
                }}})
                .to_string(),
            ))
            .await
            .unwrap();
        }
        response_released.await.unwrap();
        if awaits_promise {
            let mut response = response;
            response["id"] = request["id"].clone();
            ws.send(Message::Text(response.to_string())).await.unwrap();
        }
    }

    /// Runs the production wait; reports whether it finished before the
    /// fixture released its response, and its result.
    async fn run_selector_wait(
        address: std::net::SocketAddr,
        request_received: oneshot::Receiver<()>,
        release_response: oneshot::Sender<()>,
    ) -> (bool, Result<()>) {
        let mut cdp = CdpConnection::connect(&format!("ws://{address}"))
            .await
            .unwrap();
        let condition = crate::wait::Condition {
            kind: "attached",
            target: "#delayed",
        };
        let wait = wait_for_condition(&mut cdp, &condition, 30000);
        tokio::pin!(wait);
        let pending_check = async {
            request_received.await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        // Poll the production wait while the fixture receives its request.
        let early = tokio::select! {
            result = &mut wait => Some(result),
            () = pending_check => None,
        };
        release_response.send(()).unwrap();
        match early {
            Some(result) => (true, result),
            None => (false, wait.await),
        }
    }

    async fn selector_wait_response(response: Value) -> (bool, Result<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (request_seen, request_received) = oneshot::channel();
        let (release_response, response_released) = oneshot::channel();
        let server = serve_selector_wait(listener, response, request_seen, response_released);
        let client = run_selector_wait(address, request_received, release_response);
        let (_, result) = timeout(Duration::from_secs(5), async {
            tokio::join!(server, client)
        })
        .await
        .unwrap();
        result
    }

    #[tokio::test]
    async fn selector_wait_stays_pending_until_resolution() {
        let (early, result) = selector_wait_response(json!({
            "result": {"result": {"type": "boolean", "value": true}}
        }))
        .await;
        assert!(!early, "selector wait completed before Promise resolution");
        result.unwrap();
    }

    #[tokio::test]
    async fn selector_wait_stays_pending_until_timeout_rejection() {
        let (early, result) = selector_wait_response(json!({
            "result": {
                "result": {"type": "string", "value": "Timeout"},
                "exceptionDetails": {"text": "Uncaught (in promise) Timeout"}
            }
        }))
        .await;
        assert!(!early, "selector wait completed before Promise rejection");
        assert_eq!(
            result.unwrap_err().to_string(),
            "JavaScript exception: Uncaught (in promise) Timeout"
        );
    }

    #[tokio::test]
    async fn selector_wait_propagates_exception_description() {
        let (early, result) = selector_wait_response(json!({
            "result": {
                "result": {"type": "undefined"},
                "exceptionDetails": {
                    "text": "Uncaught (in promise)",
                    "exception": {"description": "SyntaxError: invalid selector"}
                }
            }
        }))
        .await;
        assert!(!early, "selector wait completed before Promise rejection");
        assert_eq!(
            result.unwrap_err().to_string(),
            "JavaScript exception: SyntaxError: invalid selector"
        );
    }

    #[tokio::test]
    async fn selector_wait_propagates_protocol_error() {
        let (early, result) = selector_wait_response(json!({
            "error": {"code": -32000, "message": "Execution context was destroyed"}
        }))
        .await;
        assert!(
            !early,
            "selector wait completed before delayed protocol error"
        );
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("Execution context was destroyed")
        );
    }

    #[test]
    fn builds_real_pointer_click_for_visible_element_center() {
        let point =
            click_point(&serde_json::json!({"x": 10.0, "y": 20.0, "width": 40.0, "height": 20.0}))
                .unwrap();
        assert_eq!((30.0, 30.0), point);
        assert_eq!(
            vec!["mousePressed", "mouseReleased"],
            mouse_click_events(point)
                .iter()
                .map(|(event, _)| *event)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn rejects_zero_size_click_target() {
        assert!(
            click_point(&serde_json::json!({"x": 0, "y": 0, "width": 0, "height": 20})).is_err()
        );
    }
}
