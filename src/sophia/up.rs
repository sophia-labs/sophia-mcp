//! `sophia up`: attach to the home's engine or start it, then print the link.

use anyhow::{anyhow, Context};
use serde_json::json;

use super::{home_json, record_json, EngineVerb, Outcome};
use crate::backend::local::{resolve_gardend_bin, Attachment, LocalGarden};

pub async fn run(v: &EngineVerb) -> anyhow::Result<Outcome> {
    let home = v.common.resolved()?;
    let opts = v.engine.options(home.dir.clone());
    let local = LocalGarden::start(opts)
        .await
        .context("reaching the engine")?;
    let started = matches!(local.attachment(), Attachment::Started { .. });
    let record = sophia_home::live_record(&home.dir)
        .ok_or_else(|| anyhow!("the engine stopped right after it was reached"))?;
    let url = browser_link(v, &home.dir)?;

    let mut out = home_json(&home);
    out["engine"] = record_json(&record);
    out["started"] = json!(started);
    out["url"] = json!(url);
    let text = format!(
        "Sophia is running for {} (gardend pid {}, port {}; {}).\n  Open Sophia: {url}",
        home.dir.display(),
        record
            .pid
            .map(|p| p.to_string())
            .unwrap_or_else(|| "?".into()),
        record.port,
        if started {
            "started now, and left running"
        } else {
            "it was already running"
        },
    );
    Ok(Outcome::ok(out, text))
}

/// `gardend url --profile <home>`: the engine's own link (it carries the key).
fn browser_link(v: &EngineVerb, home: &std::path::Path) -> anyhow::Result<String> {
    let bin = resolve_gardend_bin(v.engine.garden_bin.as_deref())?;
    let out = std::process::Command::new(&bin)
        .arg("url")
        .arg("--profile")
        .arg(home)
        .stdin(std::process::Stdio::null())
        .output()
        .with_context(|| format!("running {} url", bin.display()))?;
    let link = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || link.is_empty() {
        return Err(anyhow!(
            "`{} url --profile {}` failed ({}): {}",
            bin.display(),
            home.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(link)
}
