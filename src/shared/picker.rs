use super::{
    IO_TIMEOUT, MAX_RESPONSE_BYTES, Request, SharedBackend, TargetSelection, exchange,
    request_tabs, resolve_tab, socket_path,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::process::Stdio;
use tokio::{
    net::UnixStream,
    process::Command,
    time::{Duration, timeout},
};

const PICKER_DEADLINE: Duration = Duration::from_secs(120);
const SIGN_DEADLINE: Duration = Duration::from_secs(5);
const GRANT_MS: u64 = 30_000;
const TOKEN_PREFIX: &str = "pcap1.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Challenge {
    op: PickOp,
}

/// The operation Browser asks pi server to sign. Every field is signed as is.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PickOp {
    instance: String,
    tab: String,
    target: String,
    origin: String,
    field: String,
    challenge: String,
}

impl PickOp {
    fn parse(result: &Value, tab: u64, instance: &str, target: &str) -> Result<Self> {
        let encoded = result.as_str().context("Missing picker challenge")?;
        let Challenge { op } = serde_json::from_str(encoded)
            .map_err(|_| anyhow::anyhow!("Malformed picker challenge"))?;
        let selected = op.instance == instance && op.tab == tab.to_string() && op.target == target;
        ensure!(
            selected,
            "Picker challenge does not match the selected tab and target"
        );
        let complete = [&op.origin, &op.field, &op.challenge]
            .iter()
            .all(|value| !value.is_empty());
        ensure!(complete, "Incomplete picker challenge");
        Ok(op)
    }

    fn signing_args(&self) -> Vec<String> {
        [
            ("instance", &self.instance),
            ("tab", &self.tab),
            ("target", &self.target),
            ("origin", &self.origin),
            ("field", &self.field),
            ("challenge", &self.challenge),
        ]
        .into_iter()
        .flat_map(|(key, value)| ["--op".to_owned(), format!("{key}={value}")])
        .collect()
    }
}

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
    let challenge = timeout(IO_TIMEOUT, exchange(&mut stream, &pick, MAX_RESPONSE_BYTES))
        .await
        .context("File picker challenge timed out")??;
    let op = PickOp::parse(&challenge, tab, &instance, target)?;
    let token = sign_with_pi_server(&op).await?;
    let approval = json!({"token": token}).to_string();
    let approve = Request {
        command: "approve_pick",
        argument: &approval,
        ..pick
    };
    let receipt = timeout(
        PICKER_DEADLINE,
        exchange(&mut stream, &approve, MAX_RESPONSE_BYTES),
    )
    .await
    .context("File picker timed out")??;
    let grants = Grants::parse(&receipt)?;
    apply_grants(&mut stream, pick, target, grants).await
}

/// pi server identifies this process's session itself; the CLI never holds a key.
async fn sign_with_pi_server(op: &PickOp) -> Result<String> {
    let mut command = Command::new("pi");
    command
        .args(["server", "capability", "sign", "--verifier", "browser"])
        .args(op.signing_args())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(SIGN_DEADLINE, command.output())
        .await
        .context("pi server capability signing timed out")?
        .context("Cannot run pi server capability sign")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.lines().next().unwrap_or("no reason given");
        bail!("Picker approval was not signed: {reason}");
    }
    let token = String::from_utf8(output.stdout).unwrap_or_default();
    let token = token.strip_suffix('\n').unwrap_or_default();
    let valid =
        token.starts_with(TOKEN_PREFIX) && token.bytes().all(|byte| byte.is_ascii_graphic());
    ensure!(valid, "pi server returned an invalid capability token");
    Ok(token.to_owned())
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
