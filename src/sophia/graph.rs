//! `sophia graph ls|info|new`, through the chosen door.
//!
//! A door that speaks the grammar is asked through its control plane. One
//! that does not (an older local engine) is asked through its own tools at
//! `/mcp`. `new` uses the control plane's `create_graph` when it offers one;
//! when it does not, `local` falls back to the engine's own `create_graph`
//! tool and any other door answers exit 3, "not offered by this door".
//! A token without `graphs.write` is refused by the control plane (-32003):
//! exit 4. `info` uses the control plane's `graph_info` when it offers one,
//! else the graph's row from `list_graphs`.

use serde_json::{json, Value};

use super::doors::{self, Connected};
use super::{Coded, GraphVerb, Outcome, EXIT_NOT_OFFERED};
use crate::backend::Backend;

async fn reach(door: &super::DoorArgs) -> anyhow::Result<Connected> {
    let home = door.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(door.door.as_deref(), &sophia_home::process_env, &dir)?;
    doors::connect(d, &door.engine, &home.dir).await
}

fn door_json(c: &Connected) -> Value {
    json!({
        "door": c.door.name,
        "base": c.base,
        "grammar": c.grammar(),
        "owner": c.owner,
    })
}

/// The control plane's `graph_info`, shaped like a `list_graphs` row (plus
/// what the engine adds). "No such graph" (-32004 here) is an ordinary
/// failure, exit 1, as it is without `graph_info`; a refusal stays typed.
async fn graph_info(c: &Connected, id: &str) -> anyhow::Result<Value> {
    let args = json!({"name": "graph_info", "arguments": {"graph_id": id}});
    let r = match c.control()?.call_tool(args).await {
        Ok(r) => r,
        Err(e) => {
            let missing = e
                .chain()
                .filter_map(|x| x.downcast_ref::<crate::backend::UpstreamError>())
                .any(|u| u.rpc_code == Some(-32004));
            if missing {
                anyhow::bail!("the door {} shows no graph {id:?} ({e})", c.door.name);
            }
            return Err(e);
        }
    };
    if r["isError"] == json!(true) {
        anyhow::bail!("graph_info failed: {r}");
    }
    let mut g = r["structuredContent"].clone();
    if !g.is_object() {
        g = r["content"][0]["text"]
            .as_str()
            .and_then(|t| serde_json::from_str(t).ok())
            .unwrap_or(Value::Null);
    }
    if !g.is_object() {
        anyhow::bail!("graph_info returned no graph: {r}");
    }
    if g.get("state").is_none() {
        g["state"] = g.get("lifecycleState").cloned().unwrap_or(Value::Null);
    }
    Ok(g)
}

pub async fn run(v: &GraphVerb) -> anyhow::Result<Outcome> {
    match v {
        GraphVerb::Ls(a) => {
            let c = reach(a).await?;
            let graphs = c.list_graphs().await?;
            let mut out = door_json(&c);
            out["graphs"] = json!(graphs);
            let text = if graphs.is_empty() {
                format!("No graphs at {}.", c.door.name)
            } else {
                graphs
                    .iter()
                    .map(|g| {
                        format!(
                            "{:<24} {:<10} {}",
                            g["graphId"].as_str().unwrap_or("?"),
                            g["role"].as_str().unwrap_or(""),
                            g["title"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(out, text))
        }
        GraphVerb::Info(a) => {
            let c = reach(&a.door).await?;
            let (g, via) =
                if c.grammar() && c.control_tools().await?.iter().any(|t| t == "graph_info") {
                    (graph_info(&c, &a.id).await?, "control plane graph_info")
                } else {
                    let graphs = c.list_graphs().await?;
                    let Some(g) = graphs.into_iter().find(|g| g["graphId"] == json!(a.id)) else {
                        anyhow::bail!("the door {} shows no graph {:?}", c.door.name, a.id);
                    };
                    (g, "list_graphs")
                };
            let mut out = door_json(&c);
            out["graph"] = g.clone();
            out["via"] = json!(via);
            if c.grammar() {
                out["address"] = json!(c.graph_url(&a.id)?);
            }
            let text = format!(
                "{}  (owner {}, role {}, {})\n  title: {}{}",
                a.id,
                g["owner"].as_str().unwrap_or("?"),
                g["role"].as_str().unwrap_or("?"),
                g["state"].as_str().unwrap_or("?"),
                g["title"].as_str().unwrap_or(""),
                out["address"]
                    .as_str()
                    .map(|u| format!("\n  address: {u}"))
                    .unwrap_or_default()
            );
            Ok(Outcome::ok(out, text))
        }
        GraphVerb::Export(_) | GraphVerb::Import(_) => unreachable!("handled in travel.rs"),
        GraphVerb::Backup(_) | GraphVerb::Restore(_) => unreachable!("handled in backup.rs"),
        GraphVerb::Use(a) => {
            let c = reach(&a.door).await?;
            let graphs = c.list_graphs().await?;
            if !graphs.iter().any(|g| g["graphId"] == json!(a.graph)) {
                let names: Vec<&str> = graphs
                    .iter()
                    .filter_map(|g| g["graphId"].as_str())
                    .collect();
                anyhow::bail!(
                    "the door {} shows no graph {:?} (graphs: {})",
                    c.door.name,
                    a.graph,
                    if names.is_empty() {
                        "none".into()
                    } else {
                        names.join(", ")
                    }
                );
            }
            let dir = doors::config_dir_for_process()?;
            let mut file = doors::load(&dir)?;
            file.graphs.insert(c.door.name.clone(), a.graph.clone());
            doors::save(&dir, &file)?;
            let mut out = door_json(&c);
            out["defaultGraph"] = json!(a.graph);
            Ok(Outcome::ok(
                out,
                format!("The default graph at {} is now {}.", c.door.name, a.graph),
            ))
        }
        GraphVerb::New(a) => {
            let c = reach(&a.door).await?;
            let title = a.title.clone().unwrap_or_else(|| a.id.clone());
            let args =
                json!({"name": "create_graph", "arguments": {"graph_id": a.id, "title": title}});
            let mut out = door_json(&c);
            let via = if c.grammar() && c.control_tools().await?.iter().any(|t| t == "create_graph")
            {
                let r = c.control()?.call_tool(args).await?;
                if r["isError"] == json!(true) {
                    anyhow::bail!("create_graph failed: {r}");
                }
                "control plane"
            } else if c.local || !c.grammar() {
                // The engine's own tool: `local` (whatever it speaks), and a
                // door that speaks no grammar (its /mcp is the engine's).
                let r = c.direct()?.call_tool(args).await?;
                if r["isError"] == json!(true) {
                    anyhow::bail!("create_graph failed: {r}");
                }
                "the engine's create_graph tool"
            } else {
                return Err(Coded::new(
                    EXIT_NOT_OFFERED,
                    format!(
                        "the door {} offers no graph creation in its control plane",
                        c.door.name
                    ),
                )
                .into());
            };
            out["created"] = json!(a.id);
            out["via"] = json!(via);
            Ok(Outcome::ok(
                out,
                format!("Created the graph {} at {} ({via}).", a.id, c.door.name),
            ))
        }
    }
}
