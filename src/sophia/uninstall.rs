//! `sophia uninstall`: remove what sophia put on this machine outside the
//! home: fetched engines, engine logs and its notes (`<data dir>/sophia-cli`).
//!
//! An engine sophia started for this home (or one running a fetched engine)
//! is stopped first. Without `--purge` the home is never touched. `--purge`
//! needs an explicit `--yes`, and then removes the home too, but only a
//! directory that looks like a Sophia home, never the user's own home
//! directory, and never while an engine sophia did not start still serves it.
//! The `sophia` binary itself is left for the person to delete.

use std::path::Path;

use anyhow::bail;
use serde_json::json;

use super::down::{stop, Stop};
use super::{home_json, Outcome, UninstallArgs};

/// Does `dir` look like a Sophia home (an engine's profile)?
pub fn looks_like_home(dir: &Path) -> bool {
    [
        sophia_home::KEY_FILE,
        "graphs",
        "profile.json",
        "loopback-client-tokens.json",
    ]
    .iter()
    .any(|n| dir.join(n).exists())
}

/// Is the live engine's executable one of sophia's fetched engines?
fn runs_a_fetched_engine(pid: u32, data: &Path) -> bool {
    std::fs::read_link(format!("/proc/{pid}/exe"))
        .map(|exe| exe.starts_with(data.join("engines")))
        .unwrap_or(false)
}

pub async fn run(a: &UninstallArgs) -> anyhow::Result<Outcome> {
    let home = a.common.resolved()?;
    let data = crate::cli_state::data_dir_for_process();
    let mut out = home_json(&home);
    let mut text = Vec::new();

    // 1. The engine, if sophia started it (or it runs a fetched engine).
    let mut foreign_engine = false;
    if let Some(record) = sophia_home::live_record(&home.dir) {
        let pid = record.pid.unwrap_or_default();
        let ours = data.as_deref().is_some_and(|d| {
            crate::cli_state::note(d, &home.dir).and_then(|n| n.started_pid) == Some(pid)
                || runs_a_fetched_engine(pid, d)
        });
        if ours {
            match stop(&home.dir, &record).await? {
                Stop::Stopped(_) => {
                    out["stoppedEngine"] = json!(pid);
                    text.push(format!("Stopped the engine sophia started (pid {pid})."));
                }
                Stop::StillRunning(_) => {
                    bail!("pid {pid} is still running after SIGTERM; nothing was removed")
                }
                Stop::NotConfirmed(why) => {
                    bail!("cannot confirm pid {pid} is this home's engine ({why}); nothing was removed")
                }
            }
        } else {
            foreign_engine = true;
            out["engineLeftRunning"] = json!(pid);
            text.push(format!(
                "An engine sophia did not start (pid {pid}) serves {}; it is left running.",
                home.dir.display()
            ));
        }
    }

    // 2. --purge checks, before anything is removed.
    if a.purge {
        let user_home = sophia_home::home_dir_from(std::env::consts::OS, &sophia_home::process_env);
        let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
        if foreign_engine {
            bail!("--purge: an engine sophia did not start still serves {}; stop it first. Nothing was removed.", home.dir.display());
        }
        if home.dir.exists() {
            if user_home.as_deref().map(canon) == Some(canon(&home.dir))
                || home.dir.parent().is_none()
            {
                bail!("--purge: refusing to remove {}", home.dir.display());
            }
            if !looks_like_home(&home.dir) {
                bail!(
                    "--purge: {} does not look like a Sophia home; nothing was removed",
                    home.dir.display()
                );
            }
        }
    }

    // 3. sophia's own data directory.
    match &data {
        Some(d) if d.exists() => {
            std::fs::remove_dir_all(d)?;
            out["removed"] = json!([d.display().to_string()]);
            text.push(format!(
                "Removed {} (fetched engines, logs, notes).",
                d.display()
            ));
        }
        _ => {
            out["removed"] = json!([]);
            text.push("No fetched engines or logs to remove.".into());
        }
    }

    // 4. The home, only with --purge --yes.
    if a.purge && home.dir.exists() {
        std::fs::remove_dir_all(&home.dir)?;
        out["purgedHome"] = json!(home.dir.display().to_string());
        text.push(format!(
            "Removed the home {} and every graph in it.",
            home.dir.display()
        ));
    } else {
        out["purgedHome"] = serde_json::Value::Null;
        if !a.purge {
            text.push(format!("The home {} was not touched.", home.dir.display()));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        out["binary"] = json!(exe.display().to_string());
        text.push(format!(
            "This program is {}; delete it (and sophia-mcp beside it) to finish.",
            exe.display()
        ));
    }
    Ok(Outcome::ok(out, text.join("\n")))
}
