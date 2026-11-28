//! `sophia chat` and `sophia ride`: thin dispatch to the `vehicle` client
//! (found beside `sophia`, then on PATH). Not vendored, not built here.
//!
//! - `sophia chat [args...]` runs `vehicle [args...]` (`vehicle room` when
//!   no args are given): `sophia chat sessions --json` is `vehicle sessions
//!   --json`.
//! - `sophia ride [args...]` runs `vehicle ride [args...]` (JSONL for agents).
//!
//! What is passed, as vehicle documents it (its README, "Every ride command
//! takes", and src/home.rs): `SOPHIA_DOOR` is the address. For a door that
//! speaks the grammar and a chosen graph it is the bound door address
//! `<base>/o/<owner>/g/<graph>` (owner from `/me/capabilities`), else the
//! door's base. `SOPHIA_TOKEN` is the door's token, except on `local`
//! without one, where `SOPHIA_HOME` lets vehicle use the home's owner key
//! itself. The graph, when chosen (`--graph`, `SOPHIA_GRAPH`, the door's
//! default), goes as `--graph <g>` for the verbs that take it. vehicle's
//! exit code is sophia's.

use std::path::PathBuf;

use anyhow::Context;

use super::{doors, Coded, VehicleArgs, EXIT_NOT_OFFERED};
use crate::backend::local::find_on_path;

/// `vehicle` beside this program, else on PATH.
pub fn find() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "vehicle.exe"
    } else {
        "vehicle"
    };
    if let Some(beside) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join(name)))
        .filter(|p| p.is_file())
    {
        return Some(beside);
    }
    find_on_path("vehicle", &std::env::var_os("PATH").unwrap_or_default())
}

/// `vehicle --version`, first line.
pub fn version(bin: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new(bin)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let s = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()?
        .trim()
        .to_string();
    (out.status.success() && !s.is_empty()).then_some(s)
}

/// vehicle verbs that take `--graph`.
const TAKES_GRAPH: &[&str] = &["room", "sessions", "ride"];

pub async fn run(a: &VehicleArgs, ride: bool) -> anyhow::Result<i32> {
    let Some(bin) = find() else {
        return Err(Coded::new(
            EXIT_NOT_OFFERED,
            "`vehicle` is not installed: put the vehicle binary (github.com/sophia-labs/vehicle) beside sophia or on PATH",
        )
        .into());
    };
    let home = a.door.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(a.door.door.as_deref(), &sophia_home::process_env, &dir)?;
    let c = doors::connect(d, &a.door.engine, &home.dir).await?;
    // A graph is optional here (`vehicle sessions` lists across graphs).
    let graph = doors::choose_graph(&c, a.graph.as_deref()).await.ok();
    // vehicle's documented door form: <base>/o/<owner>/g/<graph>, owner as is.
    let address = match (&graph, c.grammar(), &c.owner) {
        (Some(g), true, Some(owner)) => format!("{}/o/{owner}/g/{}", c.base, doors::segment(g)),
        _ => c.base.clone(),
    };
    let mut args: Vec<String> = if ride {
        let mut v = vec!["ride".to_string()];
        v.extend(a.args.iter().cloned());
        v
    } else if a.args.is_empty() {
        vec!["room".to_string()]
    } else {
        a.args.clone()
    };
    let verb = args.first().cloned().unwrap_or_default();
    if let Some(g) = &graph {
        if TAKES_GRAPH.contains(&verb.as_str()) && !args.iter().any(|x| x == "--graph") {
            args.push("--graph".into());
            args.push(g.clone());
        }
    }
    let mut cmd = std::process::Command::new(&bin);
    cmd.args(&args)
        .env("SOPHIA_DOOR", &address)
        .env("SOPHIA_HOME", &home.dir)
        .env_remove("VEHICLE_GARDEND")
        .env_remove("VEHICLE_GRAPH");
    let owner_key = sophia_home::read_owner_key(&home.dir).ok().flatten();
    // The door's token, unless it is just the home's owner key (vehicle reads
    // that itself from SOPHIA_HOME).
    if Some(c.token()) != owner_key.as_deref() {
        cmd.env("SOPHIA_TOKEN", c.token())
            .env_remove("VEHICLE_TOKEN");
    } else {
        cmd.env_remove("SOPHIA_TOKEN");
    }
    tracing::info!(vehicle = %bin.display(), address = %address, args = ?args, "dispatching to vehicle");
    let status = cmd
        .status()
        .with_context(|| format!("running {}", bin.display()))?;
    Ok(status.code().unwrap_or(1))
}
