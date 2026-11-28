//! `sophia up`: attach to the home's engine or start it, then print the link.
//!
//! With no `gardend` anywhere it first fetches the newest engine release
//! (see `crate::engines`). With `--from <garden.tar>` it first unpacks a
//! take-home archive into a home that has no graphs yet.
//!
//! The link carries the home's owner key. It is printed whole only when
//! stdout is a terminal or `--show-key` is given; otherwise without the key
//! (`--json`: `url` without the key and `"keyWithheld": true`).

use std::io::IsTerminal;
use std::path::Path;

use anyhow::{anyhow, Context};
use serde_json::json;

use super::{home_json, record_json, takehome, Outcome, UpArgs};
use crate::backend::local::{locate_gardend, resolve_gardend_bin, Attachment, LocalGarden};

/// The engine, up: what `up` and `open` both need.
pub struct Up {
    pub home: sophia_home::Resolved,
    /// The JSON report so far (home, fetch, unpack, engine, started).
    pub out: serde_json::Value,
    pub record: sophia_home::Record,
    /// The full link, key included. Never print it unless asked.
    pub full_link: String,
    pub started: bool,
}

pub async fn run(v: &UpArgs) -> anyhow::Result<Outcome> {
    let Up {
        home,
        mut out,
        record,
        full_link: full,
        started,
    } = bring_up(v).await?;
    let show = v.show_key || (!v.common.json && std::io::stdout().is_terminal());
    let (url, withheld) = if show {
        (full, false)
    } else {
        (without_key(&full), true)
    };
    out["url"] = json!(url);
    out["keyWithheld"] = json!(withheld);
    let mut text = format!(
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
    if withheld {
        text.push_str(
            "\n  (key withheld: stdout is not a terminal; `sophia up --show-key` prints it)",
        );
    }
    Ok(Outcome::ok(out, text))
}

/// Fill the home from `--from`, fetch an engine if none is installed,
/// attach or start, and read the link.
pub async fn bring_up(v: &UpArgs) -> anyhow::Result<Up> {
    let home = v.common.resolved()?;
    let mut out = home_json(&home);

    if let Some(archive) = &v.from {
        if sophia_home::live_record(&home.dir).is_some() {
            return Err(anyhow!(
                "an engine is serving {}; --from only fills a new home",
                home.dir.display()
            ));
        }
        let unpacked = takehome::unpack(archive, &home.dir)?;
        out["unpacked"] = json!({"graphs": unpacked.graphs, "files": unpacked.files});
    }

    let mut engine = v.engine.clone();
    if engine.garden_bin.is_none() && locate_gardend(None).is_none() {
        let installed = fetch_engine().await?;
        out["fetchedEngine"] = json!({
            "version": installed.version,
            "path": installed.bin.display().to_string(),
            "downloaded": installed.fetched,
            "asset": installed.asset,
            "sha256": installed.sha256,
        });
        engine.garden_bin = Some(installed.bin);
    }

    let local = LocalGarden::start(engine.options(home.dir.clone()))
        .await
        .context("reaching the engine")?;
    let started = matches!(local.attachment(), Attachment::Started { .. });
    let record = sophia_home::live_record(&home.dir)
        .ok_or_else(|| anyhow!("the engine stopped right after it was reached"))?;
    let full_link = browser_link(engine.garden_bin.as_deref(), &home.dir)?;
    out["engine"] = record_json(&record);
    out["started"] = json!(started);
    Ok(Up {
        home,
        out,
        record,
        full_link,
        started,
    })
}

/// The newest engine release, installed under the engines directory.
async fn fetch_engine() -> anyhow::Result<crate::engines::Installed> {
    let target = crate::update::current_target().ok_or_else(|| {
        anyhow!("no gardend found, and no engine release is built for this system")
    })?;
    let dir = crate::engines::engines_dir_for_process()
        .ok_or_else(|| anyhow!("no gardend found, and nowhere to install one (HOME is unset)"))?;
    let base = crate::engines::engine_base(&sophia_home::process_env);
    eprintln!("sophia: no gardend found; fetching the newest engine from {base}");
    crate::engines::fetch(&base, target, &dir).await.context(
        "no gardend found, and fetching one failed (pass --garden-bin, or set SOPHIA_ENGINE_URL)",
    )
}

/// `http://host:port/#key=...` without the key.
pub fn without_key(url: &str) -> String {
    match url.split_once("#key=") {
        Some((base, _)) => base.to_string(),
        None => url.to_string(),
    }
}

/// `gardend url --profile <home>`: the engine's own link (it carries the key).
fn browser_link(garden_bin: Option<&Path>, home: &Path) -> anyhow::Result<String> {
    let bin = resolve_gardend_bin(garden_bin)?;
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
            "`{} url --profile {}` failed ({})",
            bin.display(),
            home.display(),
            out.status
        ));
    }
    Ok(link)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_cut_from_the_link() {
        assert_eq!(
            without_key("http://127.0.0.1:5/#key=sophia-key-abc"),
            "http://127.0.0.1:5/"
        );
        assert_eq!(without_key("http://127.0.0.1:5/"), "http://127.0.0.1:5/");
    }
}
