use std::collections::HashMap;
use std::io::{self, Write};

use anyhow::{Context, Result, anyhow, ensure};
use reqwest::{Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, timeout_at};

use crate::cdp::{self, BrowserConfig, CdpConnection};

#[derive(Deserialize, Serialize)]
struct Request {
    url: String,
    method: String,
}

impl Request {
    fn sanitize(&mut self) -> Result<()> {
        Method::from_bytes(self.method.as_bytes())
            .map_err(|_| anyhow!("Invalid request method"))?;
        self.url = sanitize_url(&self.url)?;
        Ok(())
    }
}

fn sanitize_url(raw: &str) -> Result<String> {
    let mut url = Url::parse(raw).map_err(|_| anyhow!("Invalid request URL"))?;
    // Opaque URLs can carry payloads in place of a path (for example data:).
    if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
        return Ok(format!("{}:", url.scheme()));
    }
    url.set_password(None)
        .map_err(|_| anyhow!("Cannot sanitize request URL"))?;
    url.set_username("")
        .map_err(|_| anyhow!("Cannot sanitize request URL"))?;
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.into())
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum Transport {
    Network,
    Tls,
}

#[derive(Deserialize, Serialize)]
struct FailedRequest {
    #[serde(flatten)]
    request: Request,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    status: Option<u16>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    error: Option<Transport>,
}

pub(crate) fn print_daemon(result: &Value, json: bool) -> Result<()> {
    write_daemon(result, json, io::stdout().lock())
}

fn write_daemon(result: &Value, json: bool, output: impl Write) -> Result<()> {
    let encoded = result
        .as_str()
        .context("Daemon failed-requests result must be a JSON-encoded string")?;
    let mut rows: Vec<FailedRequest> = serde_json::from_str(encoded).map_err(|_| {
        anyhow!("Daemon failed-requests result must be a JSON array of failure rows")
    })?;
    for row in &mut rows {
        if let Some(status) = row.status {
            ensure!(is_http_failure(status), "Expected an HTTP failure status");
            ensure!(
                row.error.is_none(),
                "HTTP status and transport error cannot coexist"
            );
        }
        row.request.sanitize()?;
    }
    write_failures(&rows, json, output)
}

fn is_http_failure(status: u16) -> bool {
    status >= 400
}

fn write_failures(rows: &[FailedRequest], json: bool, mut output: impl Write) -> Result<()> {
    if json {
        serde_json::to_writer(&mut output, rows)?;
        writeln!(output)?;
        return Ok(());
    }
    for row in rows {
        let request = &row.request;
        let label = match (row.status, row.error) {
            (Some(status), _) => format!("HTTP {status}"),
            (None, Some(Transport::Network)) => "network".into(),
            (None, Some(Transport::Tls)) => "tls".into(),
            (None, None) => "status unavailable".into(),
        };
        writeln!(output, "[{label}] {} {}", request.method, request.url)?;
    }
    Ok(())
}

pub(crate) async fn capture(config: &BrowserConfig, wait_ms: u64, json: bool) -> Result<()> {
    ensure!(config.tab.is_some(), crate::tab_target::MISSING_SELECTOR);
    let mut cdp = cdp::connect_selected(config).await.map_err(|_| {
        anyhow!(
            "Cannot connect to the selected Chromium tab on port {}",
            config.port
        )
    })?;
    let document = subscribe(&mut cdp).await?;
    let rows = capture_window(&mut cdp, document, Duration::from_millis(wait_ms)).await?;
    write_failures(&rows, json, io::stdout().lock())
}

async fn subscribe(cdp: &mut CdpConnection) -> Result<Document> {
    // These subscriptions are local to this CDP connection.
    cdp.send("Page.enable", json!({}))
        .await
        .map_err(|_| anyhow!("Cannot monitor Chromium document changes"))?;
    cdp.send("Network.enable", json!({}))
        .await
        .map_err(|_| anyhow!("Cannot monitor Chromium network events"))?;
    let tree = cdp
        .send("Page.getFrameTree", json!({}))
        .await
        .map_err(|_| anyhow!("Cannot identify the current Chromium document"))?;
    Document::read(&tree["frameTree"]["frame"]).context("Chromium has no identifiable document")
}

async fn capture_window(
    cdp: &mut CdpConnection,
    document: Document,
    duration: Duration,
) -> Result<Vec<FailedRequest>> {
    let deadline = Instant::now()
        .checked_add(duration)
        .context("Failed-requests wait is too large")?;
    let mut window = CaptureWindow::new(document);
    let mut rows = Vec::new();
    while Instant::now() < deadline {
        let Ok(message) = timeout_at(deadline, cdp.recv()).await else {
            break;
        };
        let message = message
            .map_err(|_| anyhow!("Cannot read Chromium network events"))?
            .context("Chromium disconnected during failed-requests capture")?;
        rows.extend(window.observe(&message)?);
    }
    Ok(rows)
}

struct Document {
    frame: String,
    loader: String,
}

impl Document {
    fn read(frame: &Value) -> Option<Self> {
        let frame_id = frame["id"].as_str()?;
        let loader = frame["loaderId"].as_str()?;
        if frame_id.is_empty() || loader.is_empty() {
            return None;
        }
        Some(Self {
            frame: frame_id.to_owned(),
            loader: loader.to_owned(),
        })
    }

    fn owns(&self, params: &Value) -> bool {
        params["frameId"].as_str() == Some(self.frame.as_str())
            && params["loaderId"].as_str() == Some(self.loader.as_str())
    }

    fn check_navigation(&self, frame: &Value) -> Result<()> {
        if frame["parentId"].is_null() {
            let frame_id = frame["id"].as_str();
            let loader_id = frame["loaderId"].as_str();
            ensure!(
                frame_id == Some(self.frame.as_str()) && loader_id == Some(self.loader.as_str()),
                "Chromium document changed during failed-requests capture"
            );
        }
        Ok(())
    }
}

struct CaptureWindow {
    document: Document,
    pending: HashMap<String, Request>,
}

impl CaptureWindow {
    fn new(document: Document) -> Self {
        Self {
            document,
            pending: HashMap::new(),
        }
    }

    fn observe(&mut self, message: &Value) -> Result<Option<FailedRequest>> {
        let method = message["method"].as_str().unwrap_or("");
        let params = &message["params"];
        if method == "Page.frameNavigated" {
            self.document.check_navigation(&params["frame"])?;
        }
        Ok(params["requestId"]
            .as_str()
            .and_then(|id| self.observe_request(method, id, params)))
    }

    fn observe_request(&mut self, event: &str, id: &str, params: &Value) -> Option<FailedRequest> {
        match event {
            "Network.requestWillBeSent" => self.track_request(id, params),
            "Network.responseReceived" => return self.record_response(id, params),
            "Network.loadingFailed" => return self.record_transport_failure(id, params),
            "Network.loadingFinished" => {
                self.pending.remove(id);
            }
            _ => {}
        }
        None
    }

    fn track_request(&mut self, id: &str, params: &Value) {
        // Redirects reuse the request ID. Replace the URL and method together.
        self.pending.remove(id);
        if !self.document.owns(params) {
            return;
        }
        if let Some(request) = sanitize_cdp_request(&params["request"]) {
            self.pending.insert(id.to_owned(), request);
        }
    }

    fn record_response(&mut self, id: &str, params: &Value) -> Option<FailedRequest> {
        if params["loaderId"].as_str() != Some(self.document.loader.as_str()) {
            return None;
        }
        let status = u16::try_from(params["response"]["status"].as_u64()?).ok()?;
        if !is_http_failure(status) {
            return None;
        }
        Some(FailedRequest {
            request: self.pending.remove(id)?,
            status: Some(status),
            error: None,
        })
    }

    fn record_transport_failure(&mut self, id: &str, params: &Value) -> Option<FailedRequest> {
        let request = self.pending.remove(id)?;
        Some(FailedRequest {
            request,
            status: None,
            error: Some(classify_transport(params)?),
        })
    }
}

fn sanitize_cdp_request(value: &Value) -> Option<Request> {
    let mut request = Request {
        url: value["url"].as_str()?.to_owned(),
        method: value["method"].as_str()?.to_owned(),
    };
    request.sanitize().ok()?;
    // Only HTTP(S) fetches in the selected document belong in this view.
    let is_http = request.url.starts_with("http://") || request.url.starts_with("https://");
    is_http.then_some(request)
}

fn classify_transport(params: &Value) -> Option<Transport> {
    let canceled = params["canceled"].as_bool().unwrap_or(false);
    let blocked = !params["blockedReason"].is_null() || !params["corsErrorStatus"].is_null();
    let code = params["errorText"].as_str()?.strip_prefix("net::ERR_")?;
    if canceled || blocked || code == "ABORTED" {
        return None;
    }
    let tls = code.starts_with("CERT_") || code.starts_with("SSL_") || code.starts_with("TLS_");
    Some(if tls {
        Transport::Tls
    } else {
        Transport::Network
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_distinguishes_status_transport_and_unavailable_in_both_formats() {
        let rows = json!([
            {"url":"https://user:password@example.test/missing?token=value#secret",
             "method":"GET","status":404,"error":null,"headers":{"Authorization":"secret"}},
            {"url":"https://example.test/network","method":"POST","status":null,"error":"network",
             "body":"secret","errorText":"raw error secret"},
            {"url":"https://example.test/tls","method":"GET","status":null,"error":"tls"},
            {"url":"https://example.test/unknown","method":"GET","status":null,"error":null},
            {"url":"data:text/plain,secret","method":"GET","status":null,"error":null}
        ]);
        let encoded = json!(rows.to_string());
        let mut output = Vec::new();
        write_daemon(&encoded, true, &mut output).unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&output).unwrap(),
            json!([
                {"url":"https://example.test/missing","method":"GET","status":404,"error":null},
                {"url":"https://example.test/network","method":"POST","status":null,"error":"network"},
                {"url":"https://example.test/tls","method":"GET","status":null,"error":"tls"},
                {"url":"https://example.test/unknown","method":"GET","status":null,"error":null},
                {"url":"data:","method":"GET","status":null,"error":null}
            ])
        );
        output.clear();
        write_daemon(&encoded, false, &mut output).unwrap();
        assert_eq!(
            String::from_utf8(output).unwrap(),
            concat!(
                "[HTTP 404] GET https://example.test/missing\n",
                "[network] POST https://example.test/network\n",
                "[tls] GET https://example.test/tls\n",
                "[status unavailable] GET https://example.test/unknown\n",
                "[status unavailable] GET data:\n"
            )
        );
    }

    #[test]
    fn daemon_empty_results_have_no_rows() {
        for (as_json, expected) in [(true, b"[]\n".as_slice()), (false, b"".as_slice())] {
            let mut output = Vec::new();
            write_daemon(&json!("[]"), as_json, &mut output).unwrap();
            assert_eq!(output, expected);
        }
    }

    #[test]
    fn daemon_rejects_malformed_results_without_partial_output_or_raw_error_text() {
        let valid = r#"{"url":"https://example.test/","method":"GET","status":404,"error":null}"#;
        for result in [json!([]), json!("[{"), json!("{}"), json!("[null]")] {
            assert_rejected(result);
        }
        for invalid in [
            r#"{"url":"https://example.test/","method":"GET","error":null}"#,
            r#"{"url":"https://example.test/","method":"GET","status":null}"#,
            r#"{"url":"https://example.test/","method":"GET","status":200,"error":null}"#,
            r#"{"url":"https://example.test/","method":"GET","status":404,"error":"tls"}"#,
            r#"{"url":"https://example.test/","method":"GET","status":null,"error":"secret"}"#,
            r#"{"url":"secret","method":"GET","status":404,"error":null}"#,
            r#"{"url":"https://example.test/","method":"GET\nsecret","status":404,"error":null}"#,
        ] {
            assert_rejected(json!(format!("[{valid},{invalid}]")));
        }
    }

    fn assert_rejected(result: Value) {
        for as_json in [false, true] {
            let mut output = Vec::new();
            let error = write_daemon(&result, as_json, &mut output).unwrap_err();
            assert!(output.is_empty());
            assert!(!format!("{error:#}").contains("secret"));
        }
    }

    #[test]
    fn cdp_reports_only_observed_current_document_requests() {
        let mut window = new_window();
        assert!(observe_http_error(&mut window, "unseen").is_none());
        track(&mut window, "iframe", "child", "child-loader", "/subframe");
        assert!(observe_http_error(&mut window, "iframe").is_none());
        track(&mut window, "next", "main", "new-loader", "/provisional");
        assert!(observe_http_error(&mut window, "next").is_none());
        track(&mut window, "fetch", "main", "original", "/redirect");
        track(
            &mut window,
            "fetch",
            "main",
            "original",
            "/missing?secret#secret",
        );
        let failure = observe_http_error(&mut window, "fetch").unwrap();
        assert_eq!(
            serde_json::to_value(failure).unwrap(),
            json!({
                "url":"https://example.test/missing", "method":"GET", "status":503, "error":null
            })
        );
        assert!(observe_transport_error(&mut window, "fetch", "net::ERR_FAILED", false).is_none());
        let navigation = json!({"method":"Page.frameNavigated", "params":{
            "frame":{"id":"main","loaderId":"new-loader"}
        }});
        assert!(window.observe(&navigation).is_err());
    }

    #[test]
    fn cdp_reports_only_coarse_transport_categories_and_skips_canceled_requests() {
        let mut window = new_window();
        for (error_text, expected) in [
            ("net::ERR_CONNECTION_REFUSED", "network"),
            ("net::ERR_CERT_AUTHORITY_INVALID", "tls"),
        ] {
            track(&mut window, "fetch", "main", "original", "/broken?secret");
            let failure = observe_transport_error(&mut window, "fetch", error_text, false).unwrap();
            assert_eq!(
                serde_json::to_value(failure).unwrap(),
                json!({
                    "url":"https://example.test/broken", "method":"GET", "status":null, "error":expected
                })
            );
        }
        track(&mut window, "fetch", "main", "original", "/canceled");
        assert!(observe_transport_error(&mut window, "fetch", "net::ERR_ABORTED", true).is_none());
    }

    fn new_window() -> CaptureWindow {
        CaptureWindow::new(Document {
            frame: "main".into(),
            loader: "original".into(),
        })
    }

    fn track(window: &mut CaptureWindow, id: &str, frame: &str, loader: &str, path: &str) {
        let message = json!({"method":"Network.requestWillBeSent", "params":{
            "requestId":id, "frameId":frame, "loaderId":loader,
            "request":{"url":format!("https://example.test{path}"), "method":"GET"}
        }});
        assert!(window.observe(&message).unwrap().is_none());
    }

    fn observe_http_error(window: &mut CaptureWindow, id: &str) -> Option<FailedRequest> {
        window
            .observe(&json!({"method":"Network.responseReceived", "params":{
                "requestId":id, "loaderId":"original",
                "response":{"status":503,"headers":{"Set-Cookie":"secret"}}
            }}))
            .unwrap()
    }

    fn observe_transport_error(
        window: &mut CaptureWindow,
        id: &str,
        text: &str,
        canceled: bool,
    ) -> Option<FailedRequest> {
        window
            .observe(&json!({"method":"Network.loadingFailed", "params":{
                "requestId":id, "errorText":text, "canceled":canceled
            }}))
            .unwrap()
    }
}
