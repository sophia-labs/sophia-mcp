//! `sophia status`: home and rule; whether an engine is live; its pid, port
//! and versions; and how many graphs it holds. Never starts an engine.

use std::time::Duration;

use serde_json::{json, Value};

use super::{home_json, record_json, Common, Outcome};
use crate::backend::local::{LocalGarden, LocalGardenOptions};
use crate::backend::Backend;

pub async fn run(c: &Common) -> anyhow::Result<Outcome> {
    let home = c.resolved()?;
    let mut out = home_json(&home);
    let mut text = format!(
        "home    {}\n        ({})",
        home.dir.display(),
        home.rule.describe()
    );
    let default_graph = super::doors::default_graph(super::doors::LOCAL);
    out["defaultGraph"] = json!(default_graph);
    if let Some(g) = &default_graph {
        text.push_str(&format!("\ngraph   {g} (the default: `sophia graph use`)"));
    }
    let record = sophia_home::read_record(&home.dir);
    let live = matches!(&record, Ok(Some(r)) if r.is_live());
    out["live"] = json!(live);
    match &record {
        Ok(None) => {
            out["record"] = json!("none");
            text.push_str("\nengine  not running");
        }
        Err(e) => {
            out["record"] = json!("unreadable");
            text.push_str(&format!("\nengine  not running (record unreadable: {e})"));
        }
        Ok(Some(r)) if !live => {
            out["record"] = json!("stale");
            out["engine"] = record_json(r);
            text.push_str("\nengine  not running (a stale record is left from an earlier run)");
        }
        Ok(Some(r)) => {
            out["record"] = json!("live");
            out["engine"] = record_json(r);
            text.push_str(&format!(
                "\nengine  running: pid {}, port {}",
                r.pid.unwrap_or_default(),
                r.port
            ));
            if let Some(v) = &r.engine_version {
                text.push_str(&format!(", version {v}"));
            }
            if let Some(f) = r.storage_format {
                text.push_str(&format!(", storage format {f}"));
            }
            if let Some(c) = &r.engine_commit {
                text.push_str(&format!(", commit {c}"));
            }
            match count_graphs(&home.dir).await {
                Ok(n) => {
                    out["graphs"] = json!(n);
                    text.push_str(&format!("\ngraphs  {n}"));
                }
                Err(e) => {
                    out["graphs"] = Value::Null;
                    out["graphsError"] = json!(format!("{e:#}"));
                    text.push_str(&format!("\ngraphs  unknown ({e:#})"));
                }
            }
        }
    }
    Ok(Outcome::ok(out, text))
}

/// One `list_graphs` call against the live engine.
async fn count_graphs(home: &std::path::Path) -> anyhow::Result<u64> {
    let opts = LocalGardenOptions {
        home: home.to_path_buf(),
        garden_bin: None,
        port: None,
        health_timeout: Duration::from_secs(10),
        request_timeout: Duration::from_secs(30),
        ephemeral: false,
        token: None,
        agent: None,
    };
    let local = LocalGarden::attach_only(&opts)
        .await?
        .ok_or_else(|| anyhow::anyhow!("the engine stopped"))?;
    let result = local
        .call_tool(json!({"name": "list_graphs", "arguments": {}}))
        .await?;
    graph_count(&result).ok_or_else(|| anyhow::anyhow!("unexpected list_graphs result"))
}

/// `structuredContent.count`, else the length of `structuredContent.graphs`.
pub fn graph_count(result: &Value) -> Option<u64> {
    let sc = result.get("structuredContent")?;
    sc.get("count")
        .and_then(Value::as_u64)
        .or_else(|| sc.get("graphs")?.as_array().map(|a| a.len() as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_count_reads_count_or_the_list() {
        assert_eq!(
            graph_count(&json!({"structuredContent": {"graphs": [], "count": 3}})),
            Some(3)
        );
        assert_eq!(
            graph_count(&json!({"structuredContent": {"graphs": [1, 2]}})),
            Some(2)
        );
        assert_eq!(graph_count(&json!({"content": []})), None);
    }
}
