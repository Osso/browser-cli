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

pub async fn rows(cdp: &mut CdpConnection) -> Result<Vec<Value>> {
    let result = evaluate(cdp, "controls.rows()", true).await?;
    Ok(serde_json::from_value(result)?)
}

fn candidate(row: &Value) -> Result<Value> {
    ensure!(
        row["ref"]
            .as_str()
            .is_some_and(|id| id.starts_with('@') && id.len() > 1),
        "Semantic find requires a reference-capable browser"
    );
    let role = row["role"].as_str().context("Control has no role")?;
    let label = row["label"].as_str().context("Control has no label")?;
    let mut item = json!({"role":role, "label":label});
    if let Some(context) = row["context"].as_str() {
        item["context"] = json!(context);
    }
    Ok(item)
}

pub async fn find(query: &str, rows: Vec<Value>, json: bool) -> Result<()> {
    ensure!(!query.trim().is_empty(), "Search query cannot be blank");
    let candidates = rows.iter().map(candidate).collect::<Result<Vec<_>>>()?;
    let order = crate::find::rank(query, &candidates).await?;
    let matches = order
        .into_iter()
        .map(|index| rows[index].clone())
        .collect::<Vec<_>>();
    print(&matches, json)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_sends_only_control_descriptions_to_the_ranker() {
        let row = json!({"role":"textbox","label":"Address","context":"Shipping", "ref":"@e4", "selector":"#address", "value":"private", "selected":"private", "html":"private", "url":"private"});
        assert_eq!(
            candidate(&row).unwrap(),
            json!({"role":"textbox","label":"Address","context":"Shipping"})
        );
        assert!(candidate(&json!({"role":"button","label":"Save","selector":"#save"})).is_err());
    }
}
