use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::time::{Duration, sleep, timeout};

use super::{SharedBackend, TargetSelection, resolve_tab, send};

const POLL_INTERVAL: Duration = Duration::from_millis(200);
const DEFAULT_WAIT_MS: u64 = 30_000;

#[derive(clap::Args)]
pub(crate) struct DownloadsArgs {
    /// Wait until the tab has a download and none is in progress; fail if the newest one failed
    #[arg(long)]
    wait: bool,
    /// Deadline for --wait in milliseconds (default 30000)
    #[arg(long, requires = "wait", value_parser = clap::value_parser!(u64).range(1..))]
    timeout_ms: Option<u64>,
    /// Wait for a download newer than this ID; older ones do not end the wait
    #[arg(long, requires = "wait", value_name = "ID")]
    after: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum DownloadState {
    InProgress,
    Finished,
    Failed,
}

#[derive(Debug, Deserialize, Serialize)]
struct Download {
    id: String,
    url: String,
    path: String,
    state: DownloadState,
    bytes: u64,
    error: Option<String>,
}

pub(super) async fn run(
    backend: SharedBackend,
    selection: TargetSelection,
    args: DownloadsArgs,
    json: bool,
) -> Result<()> {
    let (tab, instance) = resolve_tab(backend, selection).await?;
    let read = async || read_downloads(backend, tab, instance.as_deref()).await;
    if !args.wait {
        return print_downloads(&read().await?, json);
    }
    let limit = args.timeout_ms.unwrap_or(DEFAULT_WAIT_MS);
    let settled = async {
        loop {
            let downloads = read().await?;
            if is_settled(newer_than(&downloads, args.after.as_deref())?) {
                return anyhow::Ok(downloads);
            }
            sleep(POLL_INTERVAL).await;
        }
    };
    let downloads = timeout(Duration::from_millis(limit), settled)
        .await
        .with_context(|| format!("Timed out after {limit}ms waiting for downloads"))??;
    print_downloads(&downloads, json)?;
    fail_if_newest_failed(&downloads)
}

async fn read_downloads(
    backend: SharedBackend,
    tab: u64,
    instance: Option<&str>,
) -> Result<Vec<Download>> {
    let result = send(backend, tab, "downloads", "", instance).await?;
    let text = result
        .as_str()
        .context("Browser downloads response is not text")?;
    serde_json::from_str(text).context("Invalid browser downloads response")
}

/// A server can start a download after the click reply, so an older finished one proves nothing.
fn newer_than<'a>(downloads: &'a [Download], after: Option<&str>) -> Result<&'a [Download]> {
    let Some(id) = after else {
        return Ok(downloads);
    };
    let position = downloads
        .iter()
        .position(|download| download.id == id)
        .with_context(|| format!("Unknown download {id}"))?;
    Ok(&downloads[position + 1..])
}

fn is_settled(downloads: &[Download]) -> bool {
    !downloads.is_empty()
        && downloads
            .iter()
            .all(|download| download.state != DownloadState::InProgress)
}

fn fail_if_newest_failed(downloads: &[Download]) -> Result<()> {
    match downloads.last() {
        Some(Download {
            state: DownloadState::Failed,
            error,
            ..
        }) => bail!(
            "Download failed: {}",
            error.as_deref().unwrap_or("unknown reason")
        ),
        _ => Ok(()),
    }
}

fn print_downloads(downloads: &[Download], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(downloads)?);
        return Ok(());
    }
    if downloads.is_empty() {
        println!("No downloads");
    }
    for download in downloads {
        println!("{}", describe(download));
    }
    Ok(())
}

fn describe(download: &Download) -> String {
    let Download {
        id,
        url,
        path,
        bytes,
        ..
    } = download;
    match download.state {
        DownloadState::InProgress if path.is_empty() => format!("… [{id}] starting from {url}"),
        DownloadState::InProgress => {
            format!("… [{id}] {path} ({bytes} bytes so far) from {url}")
        }
        DownloadState::Finished => format!("✓ [{id}] {path} ({bytes} bytes) from {url}"),
        DownloadState::Failed => format!(
            "✗ [{id}] {url}: {}",
            download.error.as_deref().unwrap_or("unknown reason")
        ),
    }
}
