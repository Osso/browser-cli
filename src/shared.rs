use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::{Duration, timeout};

use crate::{Command, GetCommand};

const SOCKET_RELATIVE_PATH: &str = "browser/shared-tab.sock";
const MAX_REQUEST_BYTES: usize = 16 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize)]
struct Request<'a> {
    tab: u64,
    command: &'a str,
    argument: &'a str,
}

#[derive(Deserialize)]
struct Response {
    ok: bool,
    result: Option<String>,
}

fn socket_path(runtime_dir: Option<std::ffi::OsString>) -> Result<PathBuf> {
    let runtime_dir = runtime_dir.context("XDG_RUNTIME_DIR is required for --browser shared")?;
    let runtime_dir = PathBuf::from(runtime_dir);
    if !runtime_dir.is_absolute() {
        bail!("XDG_RUNTIME_DIR must be an absolute path for --browser shared");
    }
    Ok(runtime_dir.join(SOCKET_RELATIVE_PATH))
}

pub async fn send(tab: u64, command: &str, argument: &str) -> Result<String> {
    let socket = socket_path(std::env::var_os("XDG_RUNTIME_DIR"))?;
    timeout(IO_TIMEOUT, send_to_socket(&socket, tab, command, argument))
        .await
        .context("Shared browser socket I/O timed out")?
}

pub async fn run(command: Command, tab: u64) -> Result<()> {
    let (name, argument) = command_request(command)?;
    let result = send(tab, name, &argument).await?;
    if name == "email" {
        println!("Email identifier entered");
    } else {
        println!("{result}");
    }
    Ok(())
}

fn command_request(command: Command) -> Result<(&'static str, String)> {
    let request = match command {
        Command::Open { url } => {
            validate_open_url(&url)?;
            ("open", url)
        }
        Command::Click { selector } => ("click", selector),
        Command::Fill { selector, text } if selector == "input[type=email]" => {
            validate_email_identifier(&text)?;
            ("email", text)
        }
        Command::Fill { .. } => {
            bail!("Only fill 'input[type=email]' is supported by --browser shared")
        }
        Command::Press { key } => ("press", key),
        Command::Get {
            what: GetCommand::Url,
        } => ("url", String::new()),
        Command::Get {
            what: GetCommand::Title,
        } => ("title", String::new()),
        Command::Get {
            what: GetCommand::Text { selector },
        } => ("text", selector.unwrap_or_default()),
        Command::Snapshot {
            interactive: true,
            compact: true,
            react: false,
            depth: None,
            filter: None,
            full: false,
            mini: false,
        } => ("snapshot", String::new()),
        _ => bail!("Command is not supported by --browser shared"),
    };
    Ok(request)
}

fn validate_open_url(value: &str) -> Result<()> {
    let url = reqwest::Url::parse(value).context("Shared open requires a valid URL")?;
    let is_https = url.scheme() == "https";
    let is_localhost_http = url.scheme() == "http" && url.host_str() == Some("localhost");
    if (!is_https && !is_localhost_http) || !url.username().is_empty() || url.password().is_some() {
        bail!("Shared open allows HTTPS or http://localhost without URL credentials");
    }
    Ok(())
}

async fn send_to_socket(
    socket: &PathBuf,
    tab: u64,
    command: &str,
    argument: &str,
) -> Result<String> {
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
    })?;
    if request.len() + 1 > MAX_REQUEST_BYTES {
        bail!("Shared browser request exceeds the message size limit");
    }

    stream
        .write_all(&request)
        .await
        .context("Failed to write shared browser request")?;
    stream
        .write_all(b"\n")
        .await
        .context("Failed to finish shared browser request")?;
    stream
        .shutdown()
        .await
        .context("Failed to close shared browser request")?;

    let response = read_bounded_line(&mut stream).await?;
    let response: Response =
        serde_json::from_slice(&response).context("Shared browser returned invalid JSON")?;
    if response.ok {
        return response
            .result
            .context("Shared browser response has no result");
    }
    bail!("Shared browser command failed")
}

fn validate_email_identifier(email: &str) -> Result<()> {
    let Some((local, domain)) = email.split_once('@') else {
        bail!("Shared email identifier is invalid");
    };
    if email.len() > 254
        || local.is_empty()
        || domain.is_empty()
        || domain.contains('@')
        || email.chars().any(char::is_whitespace)
        || email.chars().any(char::is_control)
    {
        bail!("Shared email identifier is invalid or too long");
    }
    Ok(())
}

async fn read_bounded_line(stream: &mut UnixStream) -> Result<Vec<u8>> {
    let response_limit = (MAX_RESPONSE_BYTES + 1) as u64;
    let mut reader = BufReader::new(stream).take(response_limit);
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
    async fn sends_protocol_request_and_returns_daemon_result() {
        let (directory, socket) = temporary_socket();
        let listener = UnixListener::bind(&socket).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let request = read_bounded_line(&mut stream).await.unwrap();
            let request: Value = serde_json::from_slice(&request).unwrap();
            assert_eq!(request["tab"], 9);
            assert_eq!(request["command"], "text");
            assert_eq!(request["argument"], "#headline");
            stream
                .write_all(b"{\"ok\":true,\"result\":\"Hello\"}\n")
                .await
                .unwrap();
        });

        let result = send_to_socket(&socket, 9, "text", "#headline")
            .await
            .unwrap();
        assert_eq!(result, "Hello");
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

        let error = send_to_socket(&socket, 9, "url", "").await.unwrap_err();
        assert!(error.to_string().contains("exceeds the message size limit"));
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn returns_daemon_errors_without_fallback() {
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

        let error = send_to_socket(&socket, 9, "click", "#button")
            .await
            .unwrap_err();
        assert_eq!(error.to_string(), "Shared browser command failed");
        server.await.unwrap();
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn shared_open_accepts_https_and_parsed_localhost_http_only() {
        assert!(validate_open_url("https://example.com/path").is_ok());
        assert!(validate_open_url("http://localhost:8080/path").is_ok());
        assert!(validate_open_url("http://localhost.example/path").is_err());
        assert!(validate_open_url("http://127.0.0.1/path").is_err());
        assert!(validate_open_url("https://user:password@example.com").is_err());
    }

    #[test]
    fn snapshot_request_has_no_argument() {
        let request = command_request(Command::Snapshot {
            interactive: true,
            compact: true,
            react: false,
            depth: None,
            filter: None,
            full: false,
            mini: false,
        })
        .unwrap();
        assert_eq!(request, ("snapshot", String::new()));
    }

    #[test]
    fn validates_bounded_email_identifiers() {
        assert!(validate_email_identifier("reader@example.com").is_ok());
        assert!(validate_email_identifier(&format!("{}@example.com", "a".repeat(242))).is_ok());
        assert!(validate_email_identifier(&format!("{}@example.com", "a".repeat(243))).is_err());
        assert!(validate_email_identifier("not-an-email").is_err());
        assert!(validate_email_identifier("reader @example.com").is_err());
    }

    #[test]
    fn runtime_directory_is_mandatory_and_absolute() {
        assert!(
            socket_path(None)
                .unwrap_err()
                .to_string()
                .contains("XDG_RUNTIME_DIR is required")
        );
        assert!(
            socket_path(Some("relative".into()))
                .unwrap_err()
                .to_string()
                .contains("absolute path")
        );
        assert!(
            socket_path(Some("/run/user/1000".into()))
                .unwrap()
                .ends_with(SOCKET_RELATIVE_PATH)
        );
    }
}
