use super::{BrowserConfig, CdpConnection, cdp, resolve_upload_paths};
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use tokio::time::{Duration, sleep, timeout};

mod pointer;

pub async fn cmd_pointer(
    config: &BrowserConfig,
    selector: &str,
    action: &str,
    direct: bool,
) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let target = perform(&mut cdp, selector, action, "").await?;
    if target != true {
        if direct {
            pointer::act_directly(&mut cdp, action, &target).await?;
        } else {
            pointer::act(&mut cdp, selector, action, target).await?;
        }
    }
    println!(
        "✓ {}",
        match action {
            "click" => "Clicked",
            "hover" => "Hovered",
            "check" => "Checked",
            _ => "Unchecked",
        }
    );
    Ok(())
}

pub async fn cmd_select(config: &BrowserConfig, selector: &str, value: &str) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    perform(&mut cdp, selector, "select", value).await?;
    println!("✓ Selected");
    Ok(())
}

pub async fn cmd_scroll(config: &BrowserConfig, (x, y): (i32, i32)) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let script = format!("window.scrollBy({{left:{x},top:{y},behavior:'instant'}})");
    cdp.eval(&script).await?;
    println!("✓ Scrolled");
    Ok(())
}

pub async fn cmd_type(config: &BrowserConfig, selector: &str, text: &str) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    perform(&mut cdp, selector, "type", text).await?;
    println!("✓ Typed");
    Ok(())
}

pub async fn cmd_fill(config: &BrowserConfig, selector: &str, text: &str) -> Result<()> {
    let mut cdp = cdp::connect_selected(config).await?;
    let result = perform(&mut cdp, selector, "fill", text).await?;
    if let Some(object_id) = result.as_str() {
        upload(&mut cdp, object_id, &[text.to_owned()]).await?;
    }
    println!("✓ Filled");
    Ok(())
}

pub async fn cmd_attach(config: &BrowserConfig, selector: &str, files: &[String]) -> Result<()> {
    if files.is_empty() {
        bail!("At least one file path is required");
    }
    let mut cdp = cdp::connect_selected(config).await?;
    let result = perform(&mut cdp, selector, "attach", "").await?;
    let object_id = result.as_str().context("Missing file input")?;
    upload(&mut cdp, object_id, files).await?;
    println!(
        "✓ Attached {} file{}",
        files.len(),
        if files.len() == 1 { "" } else { "s" }
    );
    Ok(())
}

async fn upload(cdp: &mut CdpConnection, object_id: &str, files: &[String]) -> Result<()> {
    let paths = resolve_upload_paths(files)?;
    cdp.send(
        "DOM.setFileInputFiles",
        json!({"objectId": object_id, "files": paths}),
    )
    .await?;
    Ok(())
}

async fn perform(
    cdp: &mut CdpConnection,
    selector: &str,
    action: &str,
    text: &str,
) -> Result<Value> {
    let mut condition = "waiting for page".to_owned();
    let task = poll(cdp, selector, action, text, &mut condition);
    timeout(Duration::from_secs(3), task)
        .await
        .with_context(|| format!("{action} timed out: {condition}"))?
}

async fn poll(
    cdp: &mut CdpConnection,
    selector: &str,
    action: &str,
    text: &str,
    condition: &mut String,
) -> Result<Value> {
    let factory = include_str!("action.js").trim_end().trim_end_matches(';');
    let args = json!([selector, action, text]);
    let expression = format!("({factory})(...{args})");
    let id = crate::controls::evaluate(cdp, &expression, false).await?;
    let params = json!({"objectId": id, "functionDeclaration": "function() { return this(); }"});
    loop {
        let reply = cdp.send("Runtime.callFunctionOn", params.clone()).await?;
        crate::cdp::check_exception(&reply)?;
        let result = &reply["result"];
        if result["subtype"] == "node" {
            return Ok(result["objectId"].clone());
        }
        if result["value"] == true {
            return Ok(Value::Bool(true));
        }
        let message = result["value"]
            .as_str()
            .context("Invalid action response")?;
        if message.starts_with('{') {
            return Ok(serde_json::from_str(message)?);
        }
        *condition = message.to_owned();
        sleep(Duration::from_millis(50)).await;
    }
}
