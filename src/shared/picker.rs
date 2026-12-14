use super::{
    MAX_RESPONSE_BYTES, Request, SharedBackend, TargetSelection, exchange, request_tabs,
    resolve_tab, socket_path,
};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{
    net::UnixStream,
    time::{Duration, timeout},
};

const PICKER_DEADLINE: Duration = Duration::from_secs(120);
const GRANT_MS: u64 = 30_000;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Grants {
    files: Vec<String>,
    expires_in_ms: u64,
}

impl Grants {
    fn parse(result: &Value) -> Result<Self> {
        let encoded = result.as_str().context("Missing picker grants")?;
        let grants: Self = serde_json::from_str(encoded)
            .map_err(|_| anyhow::anyhow!("Malformed picker grants"))?;
        ensure!(
            (1..=GRANT_MS).contains(&grants.expires_in_ms),
            "Invalid picker grant lifetime"
        );
        ensure!(
            !grants.files.is_empty() && grants.files.iter().all(|id| !id.is_empty()),
            "Missing picker grant"
        );
        Ok(grants)
    }
}

pub(super) async fn attach(
    backend: SharedBackend,
    selection: TargetSelection,
    target: &str,
    files: &[String],
) -> Result<()> {
    ensure!(
        files.is_empty(),
        "Daemon uploads use the browser file picker; do not supply paths"
    );
    let (tab, instance) = resolve_picker_tab(backend, selection).await?;
    let socket = socket_path(backend, std::env::var_os("XDG_RUNTIME_DIR"))?;
    let mut stream = UnixStream::connect(socket)
        .await
        .context("Cannot connect to the browser picker")?;
    let arg = json!({"target":target}).to_string();
    let pick = Request {
        tab,
        instance: Some(&instance),
        command: "pick_files",
        argument: &arg,
    };
    let result = timeout(
        PICKER_DEADLINE,
        exchange(&mut stream, &pick, MAX_RESPONSE_BYTES),
    )
    .await
    .context("File picker timed out")??;
    let grants = Grants::parse(&result)?;
    apply_grants(&mut stream, pick, target, grants).await
}

async fn resolve_picker_tab(
    backend: SharedBackend,
    selection: TargetSelection,
) -> Result<(u64, String)> {
    let (tab, binding) = resolve_tab(backend, selection).await?;
    let instance = match binding {
        Some(instance) => instance,
        None => {
            request_tabs(backend)
                .await?
                .into_iter()
                .find(|row| row.id == tab)
                .context("Selected tab is not available")?
                .instance
        }
    };
    Ok((tab, instance))
}

async fn apply_grants(
    stream: &mut UnixStream,
    pick: Request<'_>,
    target: &str,
    grants: Grants,
) -> Result<()> {
    let argument = json!({"target":target,"files":grants.files}).to_string();
    let apply = Request {
        command: "attach",
        argument: &argument,
        ..pick
    };
    let deadline = Duration::from_millis(grants.expires_in_ms);
    let result = timeout(deadline, exchange(stream, &apply, MAX_RESPONSE_BYTES))
        .await
        .context("Attachment confirmation timed out; check the selected field before retrying")??;
    ensure!(result == "ok", "Browser did not confirm attachment");
    let count = grants.files.len();
    let noun = if count == 1 { "file" } else { "files" };
    println!("✓ Attached {count} {noun}");
    Ok(())
}
