use crate::cdp::CdpConnection;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

/// A named world keeps references private to the document across CLI calls.
pub async fn evaluate(cdp: &mut CdpConnection, expression: &str, by_value: bool) -> Result<Value> {
    let context = create_world(cdp).await?;
    let script = format!(
        "(() => {{ const controls = {}\nreturn {expression}; }})()",
        include_str!("controls.js")
    );
    let params = json!({"contextId": context, "expression": script, "returnByValue": by_value});
    let reply = cdp.send("Runtime.evaluate", params).await?;
    crate::cdp::check_exception(&reply)?;
    let field = if by_value { "value" } else { "objectId" };
    reply["result"]
        .get(field)
        .cloned()
        .context("Missing controls result")
}

async fn create_world(cdp: &mut CdpConnection) -> Result<u64> {
    let tree = cdp.send("Page.getFrameTree", json!({})).await?;
    let frame = tree["frameTree"]["frame"]["id"]
        .as_str()
        .context("No main document")?;
    let world = cdp
        .send(
            "Page.createIsolatedWorld",
            json!({
                "frameId": frame, "worldName": "browser-cli-controls"
            }),
        )
        .await?;
    world["executionContextId"]
        .as_u64()
        .context("No controls world")
}

pub async fn snapshot(
    cdp: &mut CdpConnection,
    scope: Option<&str>,
    diff: bool,
) -> Result<Vec<Value>> {
    let args = json!([scope, diff]);
    let script = format!("controls.snapshot(...{args})");
    let result = evaluate(cdp, &script, true).await?;
    Ok(serde_json::from_value(result)?)
}

pub fn print(rows: &[Value], json: bool) -> Result<()> {
    if json {
        println!("{}", serde_json::to_string(rows)?);
        return Ok(());
    }
    for row in rows {
        let reference = row["ref"].as_str().context("Control has no reference")?;
        let role = row["role"].as_str().context("Control has no role")?;
        ensure!(row["label"].is_string(), "Control has no label");
        let change = row["change"].as_str().unwrap_or("");
        let mut line = format!("{change}{reference} {role} {}", row["label"]);
        if let Some(context) = row.get("context") {
            line.push_str(&format!(" in {context}"));
        }
        for state in ["disabled", "readonly", "checked", "selected"] {
            if let Some(value) = row.get(state) {
                line.push_str(&format!(" {state}={value}"));
            }
        }
        println!("{line}");
    }
    Ok(())
}
