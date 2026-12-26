//! `save-secret`: the value goes from the page to a new private file and is never printed.

use crate::cdp::{self, BrowserConfig};
use anyhow::{Context, Result, bail};
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub async fn save_from_chromium(config: &BrowserConfig, target: &str, output: &Path) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let script = format!(
        "({})(controls, {})",
        include_str!("secret_file.js").trim_end(),
        serde_json::to_string(target)?
    );
    let secret = crate::controls::evaluate(&mut cdp, &script, true).await?;
    save(secret.as_str().context("Target has no text")?, output)
}

/// Saves the value without the white space around it.
pub fn save(secret: &str, output: &Path) -> Result<()> {
    let secret = secret.trim();
    if secret.is_empty() {
        bail!("Target is empty; no file was written");
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(output)
        .with_context(|| format!("Cannot create {}", output.display()))?;
    if let Err(error) = file.write_all(secret.as_bytes()) {
        std::fs::remove_file(output)
            .with_context(|| format!("Cannot remove incomplete {}", output.display()))?;
        return Err(error).with_context(|| format!("Cannot write {}", output.display()));
    }
    println!(
        "✓ Saved {} characters to {}",
        secret.chars().count(),
        output.display()
    );
    Ok(())
}
