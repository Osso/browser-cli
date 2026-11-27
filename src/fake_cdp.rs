//! In-process fake of Chromium's DevTools HTTP (`/json`, `/json/version`) and
//! WebSocket endpoints, so tab lifecycle code runs against a real CDP wire.

use futures::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{
    Callback, ErrorResponse, Request, Response,
};

struct FakeTarget {
    id: String,
    url: String,
    /// Listed in `/json`; an unlisted target exists but never shows up.
    listed: bool,
}

#[derive(Default)]
struct State {
    targets: Vec<FakeTarget>,
    /// `(connection, method, params)`; connection is `browser` or a page ID.
    calls: Vec<(String, String, Value)>,
    created: usize,
    list_created: bool,
}

pub struct FakeChrome {
    pub port: u16,
    state: Arc<Mutex<State>>,
}

impl FakeChrome {
    /// Starts a browser with these `(id, url)` page targets.
    pub async fn start(pages: &[(&str, &str)]) -> Self {
        let state = Arc::new(Mutex::new(State {
            targets: pages
                .iter()
                .map(|(id, url)| FakeTarget {
                    id: id.to_string(),
                    url: url.to_string(),
                    listed: true,
                })
                .collect(),
            list_created: true,
            ..State::default()
        }));
        let http = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ws = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = http.local_addr().unwrap().port();
        let ws_port = ws.local_addr().unwrap().port();
        tokio::spawn(serve_http(http, ws_port, state.clone()));
        tokio::spawn(serve_ws(ws, state.clone()));
        Self { port, state }
    }

    /// Targets created from now on never appear in `/json`.
    pub fn stop_listing_created_targets(&self) {
        self.state.lock().unwrap().list_created = false;
    }

    pub fn calls(&self) -> Vec<(String, String, Value)> {
        self.state.lock().unwrap().calls.clone()
    }

    /// Every open target, listed or not, as `(id, url)`.
    pub fn open_targets(&self) -> Vec<(String, String)> {
        let state = self.state.lock().unwrap();
        state
            .targets
            .iter()
            .map(|target| (target.id.clone(), target.url.clone()))
            .collect()
    }
}

async fn serve_http(listener: TcpListener, ws_port: u16, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(answer_http(stream, ws_port, state.clone()));
    }
}

async fn answer_http(mut stream: TcpStream, ws_port: u16, state: Arc<Mutex<State>>) {
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    while !request.windows(4).any(|window| window == b"\r\n\r\n") {
        match stream.read(&mut buffer).await {
            Ok(0) | Err(_) => return,
            Ok(read) => request.extend_from_slice(&buffer[..read]),
        }
    }
    let request = String::from_utf8_lossy(&request);
    let path = request.split_whitespace().nth(1).unwrap_or("");
    let body = match path {
        "/json/version" => json!({
            "webSocketDebuggerUrl": format!("ws://127.0.0.1:{ws_port}/devtools/browser/fake")
        }),
        "/json" => listed_targets(&state.lock().unwrap(), ws_port),
        _ => json!({}),
    }
    .to_string();
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
}

fn listed_targets(state: &State, ws_port: u16) -> Value {
    state
        .targets
        .iter()
        .filter(|target| target.listed)
        .map(|target| {
            json!({
                "id": target.id,
                "title": "",
                "url": target.url,
                "type": "page",
                "webSocketDebuggerUrl": format!("ws://127.0.0.1:{ws_port}/devtools/page/{}", target.id),
            })
        })
        .collect()
}

async fn serve_ws(listener: TcpListener, state: Arc<Mutex<State>>) {
    while let Ok((stream, _)) = listener.accept().await {
        tokio::spawn(answer_ws(stream, state.clone()));
    }
}

async fn answer_ws(stream: TcpStream, state: Arc<Mutex<State>>) {
    let mut path = String::new();
    let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(stream, CapturePath(&mut path)).await
    else {
        return;
    };
    let connection = path.rsplit('/').next().unwrap_or("").to_string();
    let connection = if path.contains("/browser/") {
        "browser".to_string()
    } else {
        connection
    };
    while let Some(Ok(Message::Text(text))) = ws.next().await {
        let request: Value = serde_json::from_str(&text).unwrap();
        let method = request["method"].as_str().unwrap_or("").to_string();
        let result = apply_call(
            &mut state.lock().unwrap(),
            &connection,
            &method,
            &request["params"],
        );
        let reply = json!({ "id": request["id"], "result": result });
        if ws.send(Message::Text(reply.to_string())).await.is_err() {
            return;
        }
    }
}

/// Records the WebSocket request path, which names the browser or page connection.
struct CapturePath<'a>(&'a mut String);

impl Callback for CapturePath<'_> {
    fn on_request(self, request: &Request, response: Response) -> Result<Response, ErrorResponse> {
        *self.0 = request.uri().path().to_string();
        Ok(response)
    }
}

fn apply_call(state: &mut State, connection: &str, method: &str, params: &Value) -> Value {
    state
        .calls
        .push((connection.to_string(), method.to_string(), params.clone()));
    match method {
        "Target.createTarget" => {
            state.created += 1;
            let id = format!("CREATED{}", state.created);
            let listed = state.list_created;
            state.targets.push(FakeTarget {
                id: id.clone(),
                url: params["url"].as_str().unwrap_or("").to_string(),
                listed,
            });
            json!({ "targetId": id })
        }
        "Target.closeTarget" => {
            let id = params["targetId"].as_str().unwrap_or("");
            state.targets.retain(|target| target.id != id);
            json!({ "success": true })
        }
        "Page.navigate" => {
            let url = params["url"].as_str().unwrap_or("").to_string();
            if let Some(target) = state.targets.iter_mut().find(|t| t.id == connection) {
                target.url = url;
            }
            json!({ "frameId": "frame" })
        }
        _ => json!({}),
    }
}
