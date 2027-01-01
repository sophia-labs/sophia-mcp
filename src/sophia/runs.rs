//! `sophia run`, `follow`, `results`, `runs` and `stop`: plan runs on Sophia
//! Compute, through a door (design-sophia-runs §2, 2026-12-16).
//!
//! They call the door's whole MCP (`<base>/mcp`) and name the graph in the
//! arguments. The run tools reach Sophia Compute, beyond any one graph, so a
//! graph's own address (a cell) refuses them; `sophia call --graph` meets
//! that refusal.
//!
//! `run <doc>` starts a plan document as it is now (reading it is the
//! approval; `--digest` pins what you read). `follow <run>` waits on the run,
//! printing each change to stderr as it happens, and prints the end on
//! stdout: it exits 0 when the run completed and 1 when it failed or was
//! stopped, so a harness that notifies on exit hears "done" for free.
//! `results <run>` prints every item; `runs` lists recent runs; `stop`
//! stops one.

use anyhow::{anyhow, Context};
use serde_json::{json, Value};

use super::doors;
use super::{FollowArgs, Outcome, ResultsArgs, RunArgs, RunsArgs, StopArgs};
use crate::backend::Backend;

/// How long one follow call waits for the run to move (the tool's cap is 60 s;
/// the door's client gives up at 120 s).
const FOLLOW_WAIT_MS: u64 = 30_000;

async fn connect(d: &super::DoorArgs) -> anyhow::Result<doors::Connected> {
    let home = d.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let door = doors::resolve(d.door.as_deref(), &sophia_home::process_env, &dir)?;
    doors::connect(door, &d.engine, &home.dir).await
}

/// One run tool, at the door's whole MCP. The tool's answer is JSON: the
/// structured content, else the first text block parsed.
async fn tool(c: &doors::Connected, name: &str, arguments: Value) -> anyhow::Result<Value> {
    let result = c
        .direct()?
        .call_tool(json!({"name": name, "arguments": arguments}))
        .await
        .with_context(|| format!("tool {name}"))?;
    let text = result["content"][0]["text"].as_str().unwrap_or("");
    if result["isError"] == json!(true) {
        return Err(anyhow!("{name}: {text}"));
    }
    if result["structuredContent"].is_object() {
        return Ok(result["structuredContent"].clone());
    }
    serde_json::from_str(text).with_context(|| format!("{name} answered no JSON: {text}"))
}

/// `provider/model`, as Compute names models (llamacpp/qwen3.8-27b).
fn inference(model: &str) -> anyhow::Result<Value> {
    let (provider, model) = model
        .split_once('/')
        .filter(|(p, m)| !p.is_empty() && !m.is_empty())
        .ok_or_else(|| {
            super::Coded::new(2, "--model is provider/model, like llamacpp/qwen3.8-27b")
        })?;
    Ok(json!({"provider": provider, "model": model}))
}

fn ended_code(answer: &Value) -> i32 {
    if answer["status"] == json!("completed") {
        0
    } else {
        1
    }
}

/// Follow a run until it ends: each new summary to stderr (unless quiet),
/// the last answer back.
async fn follow_until_end(
    c: &doors::Connected,
    run_id: &str,
    mut since: Option<Value>,
    quiet: bool,
) -> anyhow::Result<Value> {
    let mut last_summary = String::new();
    loop {
        let mut arguments = json!({"runId": run_id, "waitMs": FOLLOW_WAIT_MS});
        if let Some(seq) = since.as_ref().filter(|seq| seq.is_u64()) {
            arguments["sinceSeq"] = seq.clone();
        }
        let answer = tool(c, "workflow_run_follow", arguments).await?;
        let summary = answer["summary"].as_str().unwrap_or("").to_string();
        if answer["ended"] == json!(true) {
            return Ok(answer);
        }
        if !quiet && !summary.is_empty() && summary != last_summary {
            eprintln!("{summary}");
        }
        last_summary = summary;
        if answer["status"] == json!("upstream_error") || answer["view"].is_null() {
            return Err(anyhow!("following {run_id}: {answer}"));
        }
        since = Some(answer["view"]["seq"].clone());
    }
}

pub async fn run(a: &RunArgs) -> anyhow::Result<Outcome> {
    let c = connect(&a.graph.door).await?;
    let graph = doors::choose_graph(&c, a.graph.graph.as_deref()).await?;
    let mut arguments = json!({"graphId": graph, "documentId": a.document});
    if let Some(model) = a.model.as_deref() {
        arguments["inference"] = inference(model)?;
    }
    if let Some(digest) = a.digest.as_deref() {
        arguments["digest"] = json!(digest);
    }
    if let Some(inputs) = a.inputs.as_deref() {
        arguments["inputs"] = super::call::parse_arguments(Some(inputs)).context("--inputs")?;
    }
    let started = tool(&c, "workflow_plan_run", arguments).await?;
    let Some(run_id) = started["runId"].as_str().map(str::to_string) else {
        let why = started["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| started["status"].to_string());
        return Ok(Outcome::failed(
            started.clone(),
            format!("{} did not start: {why}", a.document),
        ));
    };
    if !a.follow {
        let text = format!(
            "{run_id}\n{}\nfollow: sophia follow {run_id}",
            started["summary"].as_str().unwrap_or("")
        );
        return Ok(Outcome::ok(started, text));
    }
    if !a.quiet {
        eprintln!("{run_id}");
    }
    let end = follow_until_end(&c, &run_id, Some(started["view"]["seq"].clone()), a.quiet).await?;
    let text = format!(
        "{run_id}\n{}\nresults: sophia results {run_id}",
        end["summary"].as_str().unwrap_or("")
    );
    Ok(Outcome::result(ended_code(&end), end, text))
}

pub async fn follow(a: &FollowArgs) -> anyhow::Result<Outcome> {
    let c = connect(&a.door).await?;
    let end = follow_until_end(&c, &a.run, None, a.quiet).await?;
    let text = format!(
        "{}\nresults: sophia results {}",
        end["summary"].as_str().unwrap_or(""),
        a.run
    );
    Ok(Outcome::result(ended_code(&end), end, text))
}

/// An item as one line: its `text` when it has one, else its JSON.
fn item_line(item: &Value) -> String {
    match item["text"].as_str() {
        Some(text) => text.to_string(),
        None => item.to_string(),
    }
}

pub async fn results(a: &ResultsArgs) -> anyhow::Result<Outcome> {
    let c = connect(&a.door).await?;
    let mut arguments = json!({"runId": a.run});
    if let Some(step) = a.step.as_deref() {
        arguments["step"] = json!(step);
    }
    let answer = tool(&c, "workflow_run_results", arguments).await?;
    let results = &answer["results"];
    if results.is_null() {
        return Ok(Outcome::failed(
            answer.clone(),
            format!("no results for {}: {answer}", a.run),
        ));
    }
    let mut lines = Vec::new();
    for step in results["steps"].as_array().into_iter().flatten() {
        let items = step["items"].as_array().cloned().unwrap_or_default();
        lines.push(format!(
            "## {} ({}): {} item{}",
            step["label"].as_str().unwrap_or("a step"),
            step["model"]["model"].as_str().unwrap_or("model unknown"),
            items.len(),
            if items.len() == 1 { "" } else { "s" }
        ));
        lines.extend(items.iter().map(|i| format!("- {}", item_line(&i["item"]))));
    }
    let json = results.clone();
    Ok(Outcome::ok(json, lines.join("\n")))
}

pub async fn runs(a: &RunsArgs) -> anyhow::Result<Outcome> {
    let c = connect(&a.graph.door).await?;
    let mut arguments = json!({"limit": a.limit});
    // A graph only narrows the list when one is named: the list is the door's.
    if let Some(graph) = a.graph.graph.as_deref() {
        arguments["graphId"] = json!(graph);
    }
    if let Some(document) = a.doc.as_deref() {
        arguments["documentId"] = json!(document);
    }
    let answer = tool(&c, "workflow_run_list", arguments).await?;
    let lines: Vec<String> = answer["runs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| {
            let models = r["models"]
                .as_array()
                .map(|m| {
                    m.iter()
                        .filter_map(Value::as_str)
                        .collect::<Vec<_>>()
                        .join(",")
                })
                .unwrap_or_default();
            format!(
                "{}  {:<9}  {}  {}  {} tokens{}",
                r["runId"].as_str().unwrap_or("?"),
                r["status"].as_str().unwrap_or("?"),
                r["plan"]["title"]
                    .as_str()
                    .or_else(|| r["workflowName"].as_str())
                    .unwrap_or("?"),
                if models.is_empty() {
                    "-".to_string()
                } else {
                    models
                },
                r["tokens"].as_u64().unwrap_or(0),
                r["items"]
                    .as_u64()
                    .map(|n| format!(", {n} items"))
                    .unwrap_or_default(),
            )
        })
        .collect();
    let text = if lines.is_empty() {
        "no runs".to_string()
    } else {
        lines.join("\n")
    };
    Ok(Outcome::ok(answer, text))
}

/// What a stop came to: stopped, still stopping, or already over (left as it
/// ended); anything else is a refusal, in the door's own words.
fn stop_words(run: &str, answer: &Value) -> Result<String, String> {
    match answer["status"].as_str() {
        Some(status @ ("stopped" | "stopping")) => Ok(format!("{run} {status}")),
        Some(status) if answer["alreadyEnded"] == json!(true) => {
            Ok(format!("{run} had already ended: {status}"))
        }
        _ => Err(format!("{run} not stopped: {answer}")),
    }
}

pub async fn stop(a: &StopArgs) -> anyhow::Result<Outcome> {
    let c = connect(&a.door).await?;
    let mut arguments = json!({"runId": a.run});
    if let Some(reason) = a.reason.as_deref() {
        arguments["reason"] = json!(reason);
    }
    let answer = tool(&c, "workflow_run_stop", arguments).await?;
    Ok(match stop_words(&a.run, &answer) {
        Ok(text) => Outcome::ok(answer, text),
        Err(text) => Outcome::failed(answer, text),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_is_a_provider_and_that_providers_own_id() {
        assert_eq!(
            inference("openrouter/google/gemini-2.5-flash").unwrap(),
            json!({"provider": "openrouter", "model": "google/gemini-2.5-flash"})
        );
        for bad in ["qwen", "/qwen", "llamacpp/"] {
            assert!(inference(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_a_completed_run_exits_zero() {
        assert_eq!(ended_code(&json!({"status": "completed"})), 0);
        for status in ["failed", "stopped", "upstream_error"] {
            assert_eq!(ended_code(&json!({"status": status})), 1, "{status}");
        }
    }

    #[test]
    fn a_stop_says_what_became_of_the_run() {
        let said = |answer: Value| stop_words("wfr-1", &answer);
        assert_eq!(said(json!({"status": "stopped"})).unwrap(), "wfr-1 stopped");
        assert_eq!(
            said(json!({"status": "stopping"})).unwrap(),
            "wfr-1 stopping"
        );
        assert_eq!(
            said(json!({"status": "completed", "alreadyEnded": true})).unwrap(),
            "wfr-1 had already ended: completed"
        );
        assert!(said(json!({"status": "upstream_error", "httpStatus": 403})).is_err());
    }
}
