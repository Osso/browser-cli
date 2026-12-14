use anyhow::{Context, Result};
use clap::{ArgGroup, Args};
use serde::Serialize;
use tokio::time::{Duration, sleep, timeout};

#[derive(Args)]
#[command(group(ArgGroup::new("condition").required(true).args(["target", "url", "load", "text", "visible", "ready"])))]
pub struct WaitArgs {
    /// CSS selector (attached, even when hidden) or milliseconds to sleep
    #[arg(value_parser = nonempty)]
    pub target: Option<String>,
    /// Current document URL contains this literal substring
    #[arg(short, long, value_parser = nonempty)]
    url: Option<String>,
    /// Minimum document ready state
    #[arg(short, long, value_parser = ["interactive", "complete"])]
    load: Option<String>,
    /// Rendered body text contains this literal substring
    #[arg(long, value_parser = nonempty)]
    text: Option<String>,
    /// At least one visible element matches this CSS selector
    #[arg(long, value_parser = nonempty)]
    visible: Option<String>,
    /// One visible, stable, enabled, unobstructed element matches this CSS selector
    #[arg(long, value_parser = nonempty)]
    ready: Option<String>,
    /// Deadline for a condition in milliseconds (default 30000; WPE 10000)
    #[arg(long, value_parser = clap::value_parser!(u64).range(1..))]
    pub timeout_ms: Option<u64>,
}

fn nonempty(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("expected a non-empty condition".into());
    }
    Ok(value.into())
}

#[derive(Serialize)]
pub struct Condition<'a> {
    pub kind: &'static str,
    pub target: &'a str,
}

impl WaitArgs {
    pub fn condition(&self) -> Condition<'_> {
        let (kind, target) = [
            ("attached", &self.target),
            ("visible", &self.visible),
            ("ready", &self.ready),
            ("text", &self.text),
            ("url", &self.url),
            ("load", &self.load),
        ]
        .into_iter()
        .find_map(|(kind, value)| value.as_deref().map(|value| (kind, value)))
        .expect("clap requires one condition");
        Condition { kind, target }
    }

    pub async fn sleep_if_requested(&self) -> Result<bool> {
        let Some(ms) = self
            .target
            .as_deref()
            .and_then(|value| value.parse::<u64>().ok())
        else {
            return Ok(false);
        };
        anyhow::ensure!(
            self.timeout_ms.is_none(),
            "--timeout-ms requires a condition, not a sleep"
        );
        sleep(Duration::from_millis(ms)).await;
        println!("✓ Waited {ms}ms");
        Ok(true)
    }
}

impl Condition<'_> {
    pub async fn until(
        &self,
        limit_ms: u64,
        mut check: impl AsyncFnMut() -> Result<bool>,
    ) -> Result<()> {
        let poll = async {
            while !check().await? {
                sleep(Duration::from_millis(200)).await;
            }
            Ok(())
        };
        timeout(Duration::from_millis(limit_ms), poll)
            .await
            .with_context(|| {
                format!(
                    "Timed out after {limit_ms}ms waiting for {}: {}",
                    self.kind, self.target
                )
            })?
    }

    pub fn report(&self) {
        if self.kind == "attached" {
            println!("✓ Element found");
        } else {
            println!("✓ Condition met: {}", self.kind);
        }
    }
}
