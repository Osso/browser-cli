//! Per-request Pi capability tokens for the Browser and Agent daemons.
//!
//! pi server identifies this process's session itself and signs one token per
//! request; the CLI never holds a key. The token goes only into the request
//! body: never argv, environment, logs, errors or output.

use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::process::Stdio;
use tokio::{
    process::Command,
    time::{Duration, timeout},
};

const SIGN_DEADLINE: Duration = Duration::from_secs(5);
const TOKEN_PREFIX: &str = "pcap1.";

/// The signed operation: exactly the request fields Browser checks.
pub(super) struct Operation<'a> {
    pub command: &'a str,
    pub tab: u64,
    pub instance: Option<&'a str>,
    pub argument: &'a str,
}

impl Operation<'_> {
    fn signing_args(&self) -> Vec<String> {
        [
            ("command", self.command.to_owned()),
            ("tab", self.tab.to_string()),
            ("instance", self.instance.unwrap_or("none").to_owned()),
            ("argument", argument_digest(self.argument)),
        ]
        .into_iter()
        .flat_map(|(key, value)| ["--op".to_owned(), format!("{key}={value}")])
        .collect()
    }
}

/// Lowercase hex SHA-256 of the exact UTF-8 bytes of the argument as sent.
fn argument_digest(argument: &str) -> String {
    Sha256::digest(argument.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub(super) async fn sign(operation: &Operation<'_>) -> Result<String> {
    let mut command = Command::new("pi");
    command
        .args(["server", "capability", "sign", "--verifier", "browser"])
        .args(operation.signing_args())
        .stdin(Stdio::null())
        .kill_on_drop(true);
    let output = timeout(SIGN_DEADLINE, command.output())
        .await
        .context("pi server capability signing timed out")?
        .context("Cannot run pi server capability sign")?;
    if !output.status.success() {
        let reason = String::from_utf8_lossy(&output.stderr);
        let reason = reason.lines().next().unwrap_or("no reason given");
        bail!("Browser operation was not signed: {reason}");
    }
    let token = String::from_utf8(output.stdout).unwrap_or_default();
    let token = token.strip_suffix('\n').unwrap_or_default();
    let valid =
        token.starts_with(TOKEN_PREFIX) && token.bytes().all(|byte| byte.is_ascii_graphic());
    ensure!(valid, "pi server returned an invalid capability token");
    Ok(token.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_command_tab_instance_and_argument_digest() {
        let operation = Operation {
            command: "click",
            tab: 9,
            instance: Some("i1"),
            argument: "#go",
        };
        assert_eq!(
            operation.signing_args(),
            [
                "--op",
                "command=click",
                "--op",
                "tab=9",
                "--op",
                "instance=i1",
                "--op",
                "argument=d854b6966f4bc3e0305fec3cd9de14133aaaa45bfa05ba6db022024de13f2871",
            ]
        );
    }

    #[test]
    fn browser_wide_commands_sign_tab_zero_and_absent_instance_as_none() {
        let args = Operation {
            command: "list",
            tab: 0,
            instance: None,
            argument: "",
        }
        .signing_args();
        assert_eq!(
            args,
            [
                "--op",
                "command=list",
                "--op",
                "tab=0",
                "--op",
                "instance=none",
                "--op",
                "argument=e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ]
        );
    }
}
