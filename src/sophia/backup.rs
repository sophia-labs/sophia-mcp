//! `sophia graph backup|restore`: a local graph's own folder, whole.
//!
//! A graph lives in one folder of the home, `graphs/<id>/`: its documents
//! and their Y.Doc state, document history, restore points, artifacts, the
//! source-sync ledger, the semantic index and the RDF store (RocksDB, with
//! its write-ahead log). The engine finds graphs by scanning
//! `graphs/*/graph.json`, so a folder placed under its own id in another
//! home is that graph, with everything it had. That is the archive: a
//! `.tar.gz` of the folder plus one manifest, `sophia-backup.json`, first.
//!
//! What it does not carry, and why:
//! - lock files (`.graph-record-lock/`, `.history-locks/`, the store's
//!   `LOCK`): they belong to the process that held them;
//! - the store's info logs (`LOG`, `LOG.old.*`): diagnostics, full of the
//!   source machine's paths, not data. The write-ahead log (`*.log`) is data
//!   and travels: after a clean stop the engine leaves recent writes there.
//!
//! What travels that you might not expect: the source home's path, written
//! into `graph.json`, `document.json` and artifact manifests (`localPath`)
//! and into the store. The engine reads the graph from where it finds it,
//! so the stale paths are display only, but they say where it came from.
//!
//! A backup with the engine running asks it for the copy: the control
//! plane's `backup_graph` (profile key only) writes the graph's folder as
//! of one point in time (writes arriving meanwhile wait, none is lost),
//! without lock files or info logs and with machine paths normalised, into
//! a temporary folder beside `--out`, removed afterwards whatever happens.
//! An engine too old to offer it must be stopped first, as before; a
//! stopped engine's folder is read as it is. Restore needs it stopped. They work on
//! the local home only (exit 3 through any other door), refuse an existing
//! graph, write atomically (a temporary file or a staging folder, then a
//! rename), and print the archive's sha256.
//!
//! `restore --as <id>`: a graph's id is written into its files (RDF named
//! graphs `urn:mnemosyne:local:graph:<id>:...`, the workspace, document
//! trees, restore points), so a folder is never renamed; the engine's
//! `duplicate_graph` rewrites them. While the archive's own id is free in
//! the home: place it under that id, duplicate it as the new id (restore
//! points and `createdAt` kept), purge the placed original. While that id
//! is taken: refused (exit 3) until the engine can copy from a folder.

use std::fs;
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::doors;
use super::{Coded, Outcome, EXIT_NOT_OFFERED};
use crate::backend::Backend;

pub const SCHEMA: &str = "sophia.graph-backup/1";
pub const MANIFEST: &str = "sophia-backup.json";

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Is this path (relative to the graph folder) left out of an archive?
pub fn excluded(rel: &Path) -> bool {
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let first = parts.first().map(String::as_str).unwrap_or("");
    let last = parts.last().map(String::as_str).unwrap_or("");
    first == ".graph-record-lock"
        || first == ".history-locks"
        || last == ".lock"
        || (first == "store.oxigraph"
            && (last == "LOCK" || last == "LOG" || last.starts_with("LOG.old.")))
}

/// A graph id as the engine names folders: no separators, no dot-names.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// The local home, or exit 3 for any other door; and the engine stopped.
fn local_home(door: &super::DoorArgs, verb: &str) -> anyhow::Result<PathBuf> {
    let (home, live) = local_home_live(door, verb)?;
    if let Some(r) = live {
        bail!(
            "the engine for {} is running (pid {}): stop it with `sophia down`, then run this again. A copy of a running graph store is not consistent",
            home.display(),
            r.pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
        );
    }
    Ok(home)
}

/// The local home (exit 3 for any other door) and its engine's record when
/// one is running.
fn local_home_live(
    door: &super::DoorArgs,
    verb: &str,
) -> anyhow::Result<(PathBuf, Option<sophia_home::Record>)> {
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(door.door.as_deref(), &sophia_home::process_env, &dir)?;
    if d.url.is_some() {
        return Err(Coded::new(
            EXIT_NOT_OFFERED,
            format!(
                "`sophia graph {verb}` works on the local home only (the door {} is not local): it reads or writes the graph's folder on this machine",
                d.name
            ),
        )
        .into());
    }
    let home = door.common.resolved()?.dir;
    let live = sophia_home::live_record(&home);
    Ok((home, live))
}

/// A folder removed when dropped, whatever happened.
struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Ask the running engine for a point-in-time copy of the graph's folder
/// (the control plane's `backup_graph`, profile key only) into a new
/// folder under `tmp`. Exit 1 with the way forward when the engine is too
/// old to offer it.
async fn engine_copy(
    door: &super::DoorArgs,
    home: &Path,
    graph: &str,
    tmp: &Path,
    pid: Option<u32>,
) -> anyhow::Result<(PathBuf, Value)> {
    let dir = doors::config_dir_for_process()?;
    let mut d = doors::resolve(Some("local"), &sophia_home::process_env, &dir)?;
    d.stored_token = None;
    let c = doors::connect(d, &door.engine, home).await?;
    let offers = c.grammar() && c.control_tools().await?.iter().any(|t| t == "backup_graph");
    if !offers {
        bail!(
            "the engine for {} is running (pid {}) and is too old to copy a graph while it runs (its control plane has no backup_graph): stop it with `sophia down` and back up again, or upgrade the engine, which removes the need to stop it",
            home.display(),
            pid.map(|p| p.to_string()).unwrap_or_else(|| "?".into())
        );
    }
    let target = tmp.join(graph);
    let r = c
        .control()?
        .call_tool(json!({"name": "backup_graph", "arguments": {"graphId": graph, "dir": target.display().to_string()}}))
        .await
        .context("asking the running engine for a copy (backup_graph; it takes the profile key: unset SOPHIA_TOKEN)")?;
    if r["isError"] == json!(true) {
        bail!(
            "backup_graph failed: {}",
            r["content"][0]["text"].as_str().unwrap_or("")
        );
    }
    let sc = r["structuredContent"].clone();
    let path = sc["path"].as_str().map(PathBuf::from).unwrap_or(target);
    Ok((path, sc))
}

/// Every file of the folder (sorted), relative, minus the excluded ones.
fn files_of(root: &Path) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    let mut stack = vec![PathBuf::new()];
    while let Some(rel) = stack.pop() {
        for e in fs::read_dir(root.join(&rel))
            .with_context(|| format!("reading {}", root.join(&rel).display()))?
        {
            let e = e?;
            let r = rel.join(e.file_name());
            let ty = e.file_type()?;
            if ty.is_symlink() {
                bail!("{} is a symbolic link: a graph folder holds none, so this is not one to back up", root.join(&r).display());
            } else if ty.is_dir() {
                stack.push(r);
            } else if !excluded(&r) {
                out.push(r);
            }
        }
    }
    out.sort();
    Ok(out)
}

fn rel_str(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// `sophia graph backup <graph> --out <file.tar.gz>`.
pub async fn backup(a: &super::GraphBackupArgs) -> anyhow::Result<Outcome> {
    let name = a.out.to_string_lossy();
    if !(name.ends_with(".tar.gz") || name.ends_with(".tgz")) {
        return Err(Coded::new(
            2,
            format!(
                "--out {}: the archive is a gzipped tar; name it .tar.gz (zstd is not offered)",
                a.out.display()
            ),
        )
        .into());
    }
    if !valid_id(&a.graph) {
        bail!("{:?} is not a graph id", a.graph);
    }
    let (home, live) = local_home_live(&a.door, "backup")?;
    let mut gdir = home.join("graphs").join(&a.graph);
    let record: Value = fs::read(gdir.join("graph.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or_else(|| {
            anyhow!(
                "no graph {:?} in {} (no graphs/{}/graph.json)",
                a.graph,
                home.display(),
                a.graph
            )
        })?;
    if record["graphId"] != json!(a.graph) {
        bail!("graphs/{}/graph.json names the graph {}: the folder is not consistent; not backing it up", a.graph, record["graphId"]);
    }
    if record["status"] == "deleted" {
        bail!(
            "the graph {} is deleted (a tombstone); nothing to back up",
            a.graph
        );
    }
    if a.out.exists() {
        bail!(
            "{} exists; choose another --out (an archive is never overwritten)",
            a.out.display()
        );
    }
    // A running engine copies the folder itself, at one point in time;
    // a stopped one leaves it still, and it is read as it is.
    let parent = a
        .out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent_abs = fs::canonicalize(parent)
        .with_context(|| format!("the folder of --out, {}", parent.display()))?;
    let _tmp;
    let mut via = json!({"copy": "the graph's folder, read with the engine stopped"});
    if let Some(r) = &live {
        let t = parent_abs.join(format!(
            ".sophia-backup-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&t)?;
        _tmp = TempDir(t.clone());
        let (path, sc) = engine_copy(&a.door, &home, &a.graph, &t, r.pid).await?;
        gdir = path;
        via = json!({"copy": "the running engine's backup_graph (one point in time)",
                     "storeCheckpoint": sc["storeCheckpoint"], "pathsNormalised": sc["pathsNormalised"],
                     "writesHeldMs": sc["writesHeldMs"]});
    }
    let files = files_of(&gdir)?;
    let mut listed = Vec::new();
    let mut total = 0u64;
    for f in &files {
        let bytes = fs::read(gdir.join(f))?;
        total += bytes.len() as u64;
        listed.push(json!({"path": rel_str(f), "bytes": bytes.len(), "sha256": hex(&Sha256::digest(&bytes))}));
    }
    let rec = sophia_home::read_record(&home).ok().flatten();
    // The record says which engine last ran the home; else the engine
    // binary this command would run (`gardend --version --json`).
    let bin_version = || {
        crate::backend::local::locate_gardend(a.door.engine.garden_bin.as_deref()).and_then(|b| {
            let out = std::process::Command::new(b)
                .args(["--version", "--json"])
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            serde_json::from_slice::<Value>(&out.stdout).ok()?["version"]
                .as_str()
                .map(str::to_string)
        })
    };
    let version = rec
        .as_ref()
        .and_then(|r| r.engine_version.clone())
        .or_else(bin_version);
    let format = crate::cli_state::home_storage_format(
        crate::cli_state::data_dir_for_process().as_deref(),
        &home,
    )
    .map(|(f, _)| f);
    let manifest = json!({
        "schema": SCHEMA,
        "graphId": a.graph,
        "title": record["title"],
        "createdAt": record["createdAt"],
        "incarnationId": record["incarnationId"],
        "engine": {
            "version": version,
            "commit": rec.as_ref().and_then(|r| r.engine_commit.clone()),
            "storageFormat": format,
        },
        "backedUpAt": std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0),
        "excluded": ["lock files (.graph-record-lock/, .history-locks/, store.oxigraph/LOCK)", "the store's info logs (store.oxigraph/LOG, LOG.old.*)"],
        "files": listed,
    });
    if format.is_none() {
        bail!("cannot tell the storage format of {}: run `sophia up` once (the engine records it), then `sophia down` and back up again", home.display());
    }
    // Write next to the destination, then rename: no partial archive at --out.
    let parent = a
        .out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let tmp = parent.join(format!(
        ".{}.partial-{}",
        a.out
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        std::process::id()
    ));
    let result = (|| -> anyhow::Result<()> {
        let f = fs::File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let gz = flate2::write::GzEncoder::new(f, flate2::Compression::default());
        let mut tar = tar::Builder::new(gz);
        let m = serde_json::to_vec_pretty(&manifest)?;
        let mut h = tar::Header::new_gnu();
        h.set_size(m.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, MANIFEST, &m[..])?;
        for f in &files {
            let mut file = fs::File::open(gdir.join(f))?;
            tar.append_file(format!("{}/{}", a.graph, rel_str(f)), &mut file)?;
        }
        let gz = tar.into_inner()?;
        let f = gz.finish()?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e.context("writing the archive; nothing was left at --out"));
    }
    let sha = hex(&Sha256::digest(fs::read(&tmp)?));
    let size = fs::metadata(&tmp)?.len();
    fs::rename(&tmp, &a.out).with_context(|| format!("moving into {}", a.out.display()))?;
    Ok(Outcome::ok(
        json!({"graph": a.graph, "home": home.display().to_string(), "file": a.out.display().to_string(),
               "bytes": size, "sha256": sha, "files": files.len(), "folderBytes": total, "via": via,
               "storageFormat": format, "engineVersion": manifest["engine"]["version"]}),
        format!(
            "Backed up {} ({} files, {} bytes) to {} ({} bytes).\nsha256 {sha}",
            a.graph,
            files.len(),
            total,
            a.out.display(),
            size
        ),
    ))
}

/// A relative archive path with no `..`, root or prefix.
fn safe(p: &Path) -> bool {
    p.components().all(|c| matches!(c, Component::Normal(_)))
}

/// `sophia graph restore <file>`.
/// What `place` put where.
struct Placed {
    id: String,
    files: usize,
    sha: String,
    format: Option<u64>,
    manifest: Value,
}

/// `sophia graph restore <file> [--as <id>]`.
pub async fn restore(a: &super::GraphRestoreArgs) -> anyhow::Result<Outcome> {
    if let Some(new) = a.as_graph.as_deref() {
        return restore_as(a, new).await;
    }
    let home = local_home(&a.door, "restore")?;
    let p = place(a, &home, None)?;
    Ok(Outcome::ok(
        json!({"graph": p.id, "home": home.display().to_string(), "file": a.file.display().to_string(),
               "sha256": p.sha, "files": p.files, "storageFormat": p.format,
               "from": p.manifest["engine"], "backedUpAt": p.manifest["backedUpAt"]}),
        format!(
            "Restored the graph {} ({} files) into {}; `sophia up` serves it.\nsha256 {}",
            p.id,
            p.files,
            home.display(),
            p.sha
        ),
    ))
}

/// `restore --as <new>`. An engine that can copy a graph from a folder
/// (`duplicate_graph_from_folder`, on its control plane) gets the archive
/// extracted into a temporary folder outside the home, removed afterwards
/// whatever happens: nothing is placed under the archive's own id, nothing
/// has to be deleted, and it works whether or not that id is taken here.
/// An older engine falls back to placing under the archive's own id
/// (`rename_through_engine`), which needs that id free and the engine
/// stopped. The engine is started for this if it was not running, and then
/// stopped again.
async fn restore_as(a: &super::GraphRestoreArgs, new: &str) -> anyhow::Result<Outcome> {
    let (home, live) = local_home_live(&a.door, "restore")?;
    if !valid_id(new) {
        bail!("--as {new:?} is not a graph id");
    }
    if home.join("graphs").join(new).exists() {
        bail!("{} already has a graph {new} (graphs/{new} exists, perhaps as a deleted tombstone): nothing restored", home.display());
    }
    if crate::backend::local::locate_gardend(a.door.engine.garden_bin.as_deref()).is_none()
        && live.is_none()
    {
        bail!("--as {new}: the engine copies the graph to its new id, and no gardend was found (pass --garden-bin, or run `sophia up` once to fetch one); nothing restored");
    }
    let dir = doors::config_dir_for_process()?;
    let mut d = doors::resolve(Some("local"), &sophia_home::process_env, &dir)?;
    d.stored_token = None;
    let c = doors::connect(d, &a.door.engine, &home).await?;
    let started_here = live.is_none();
    let from_folder = c.grammar()
        && c.control_tools()
            .await?
            .iter()
            .any(|t| t == "duplicate_graph_from_folder");
    if !from_folder {
        if !started_here {
            bail!("the engine for {} is running and is too old to copy a graph from a folder: stop it with `sophia down` and restore again (or upgrade the engine)", home.display());
        }
        stop_engine(&home).await;
        let p = place(a, &home, None)?;
        return rename_through_engine(a, &home, &p, new).await;
    }
    let tmp_root = std::env::temp_dir().join(format!(
        "sophia-restore-{}-{}",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    if tmp_root.starts_with(&home) {
        bail!(
            "the temporary folder {} would be inside the home; set TMPDIR elsewhere",
            tmp_root.display()
        );
    }
    fs::create_dir_all(&tmp_root)?;
    let _tmp = TempDir(tmp_root.clone());
    let result = async {
        let p = place(a, &home, Some(&tmp_root))?;
        let folder = tmp_root.join(&p.id);
        let r = c
            .control()?
            .call_tool(json!({"name": "duplicate_graph_from_folder", "arguments": {
                "folder": folder.display().to_string(), "newGraphId": new, "preserveCreatedAt": true}}))
            .await
            .context("the engine's copy from the folder (duplicate_graph_from_folder)")?;
        if r["isError"] == json!(true) {
            bail!("duplicate_graph_from_folder failed: {}", r["content"][0]["text"].as_str().unwrap_or(""));
        }
        let sc = if r["structuredContent"].is_object() {
            r["structuredContent"].clone()
        } else {
            r["content"][0]["text"].as_str().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null)
        };
        anyhow::Ok((p, sc))
    }
    .await;
    drop(_tmp);
    let stopped = if started_here {
        stop_engine(&home).await
    } else {
        true
    };
    let (p, sc) = result.map_err(|e| {
        e.context(format!(
            "nothing restored as {new}; the temporary copy is removed"
        ))
    })?;
    let count = |k: &str| sc.get(k).cloned().unwrap_or(Value::Null);
    Ok(Outcome::ok(
        json!({"graph": new, "from": p.id, "home": home.display().to_string(), "file": a.file.display().to_string(),
               "sha256": p.sha, "files": p.files, "storageFormat": p.format,
               "route": "duplicate_graph_from_folder (a temporary folder outside the home, removed)",
               "documentCount": count("documentCount"), "restorePointCount": count("restorePointCount"),
               "createdAt": count("createdAt"), "engineStoppedAgain": stopped,
               "backedUpAt": p.manifest["backedUpAt"]}),
        format!(
            "Restored the graph {} as {new} into {} ({} documents, {} restore point(s)); the archive's own id was not touched.\nsha256 {}",
            p.id,
            home.display(),
            count("documentCount"),
            count("restorePointCount"),
            p.sha
        ),
    ))
}

/// The route for `--as` while the archive's own id is free in this home:
/// the folder is placed under its own id (done by `place`), the engine
/// copies it (`duplicate_graph`, keeping restore points and `createdAt`),
/// and the placed original is purged. The engine is started for this and
/// stopped again. The other case (the archive's id is taken here) needs
/// an engine copy whose source is a folder: `RenameRoute::FromFolder`,
/// refused in `place` until the engine offers it.
async fn rename_through_engine(
    a: &super::GraphRestoreArgs,
    home: &Path,
    p: &Placed,
    new: &str,
) -> anyhow::Result<Outcome> {
    let id = &p.id;
    let left = |what: &str| {
        format!(
            "{what}. What is left in {}: the archive's graph under its own id {id} (graphs/{id}); remove it with `sophia call manage_graph '{{\"graph_id\":\"{id}\",\"action\":\"delete\",\"hard\":true}}'` or keep it",
            home.display()
        )
    };
    let dir = doors::config_dir_for_process()?;
    let mut d = doors::resolve(Some("local"), &sophia_home::process_env, &dir)?;
    d.stored_token = None;
    let c = match doors::connect(d, &a.door.engine, home).await {
        Ok(c) => c,
        Err(e) => bail!(left(&format!(
            "the engine did not start to copy it as {new} ({e:#})"
        ))),
    };
    // Graph-to-graph tools take the engine's unbound address (`/mcp`): a
    // graph's own address refuses a call that reaches another graph.
    let engine = c.direct()?;
    let call = |name: &'static str, args: Value| {
        let engine = &engine;
        async move {
            let r = engine
                .call_tool(json!({"name": name, "arguments": args}))
                .await
                .with_context(|| format!("tool {name}"))?;
            if r["isError"] == json!(true) {
                bail!(
                    "{name} failed: {}",
                    r["content"][0]["text"].as_str().unwrap_or("")
                );
            }
            anyhow::Ok(r)
        }
    };
    let dup = call(
        "duplicate_graph",
        json!({"source_graph_id": id, "new_graph_id": new, "preserveCreatedAt": true, "preserve_created_at": true}),
    )
    .await;
    let dup = match dup {
        Ok(r) => r["structuredContent"].clone(),
        Err(e) => {
            stop_engine(home).await;
            bail!(left(&format!(
                "the engine could not copy {id} as {new} ({e:#}); no graph {new} was made"
            )));
        }
    };
    let purge = call(
        "manage_graph",
        json!({"graph_id": id, "action": "delete", "hard": true}),
    )
    .await;
    let stopped = stop_engine(home).await;
    if let Err(e) = purge {
        bail!(
            "restored as {new} (with {} restore point(s)), but the placed original {id} could not be removed ({e:#}): both are in {} now; remove {id} with `sophia call manage_graph '{{\"graph_id\":\"{id}\",\"action\":\"delete\",\"hard\":true}}'`",
            dup["restorePointCount"],
            home.display()
        );
    }
    Ok(Outcome::ok(
        json!({"graph": new, "from": id, "home": home.display().to_string(), "file": a.file.display().to_string(),
               "sha256": p.sha, "files": p.files, "storageFormat": p.format,
               "route": "placed under its own id, duplicate_graph (restore points and createdAt kept), original purged",
               "restorePointCount": dup["restorePointCount"], "createdAt": dup["createdAt"],
               "documentCount": dup["documentCount"], "engineStoppedAgain": stopped,
               "backedUpAt": p.manifest["backedUpAt"]}),
        format!(
            "Restored the graph {id} as {new} into {} ({} documents, {} restore point(s), created {}); `sophia up` serves it.\nsha256 {}",
            home.display(),
            dup["documentCount"],
            dup["restorePointCount"],
            dup["createdAt"]
                .as_str()
                .and_then(|t| t.parse::<i64>().ok())
                .map(super::history::rfc3339)
                .unwrap_or_else(|| dup["createdAt"].to_string()),
            p.sha
        ),
    ))
}

/// Stop this home's engine (started for the copy); true when it stopped.
async fn stop_engine(home: &Path) -> bool {
    match sophia_home::live_record(home) {
        Some(r) => matches!(
            super::down::stop(home, &r).await,
            Ok(super::down::Stop::Stopped(_))
        ),
        None => true,
    }
}

/// How a restore under another id gets there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RenameRoute {
    /// The archive's own id is free here: place, duplicate, purge.
    ViaOwnId,
    /// The archive's own id is taken here: the engine must copy from a
    /// folder (not offered yet: refused).
    FromFolder,
}

/// Place the archive's folder under its own id (checked, atomic).
/// With `outside`: extract the archive (checked the same way) into
/// `<outside>/<id>`, a folder outside the home, and place nothing.
fn place(
    a: &super::GraphRestoreArgs,
    home: &Path,
    outside: Option<&Path>,
) -> anyhow::Result<Placed> {
    let home = home.to_path_buf();

    let bytes = fs::read(&a.file).with_context(|| format!("reading {}", a.file.display()))?;
    let sha = hex(&Sha256::digest(&bytes));
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let mut entries = tar.entries().context("reading the archive")?;
    // The manifest comes first.
    let manifest: Value = {
        let mut first = entries
            .next()
            .ok_or_else(|| anyhow!("{} is empty", a.file.display()))?
            .context("reading the archive")?;
        if first.path()?.as_ref() != Path::new(MANIFEST) {
            bail!(
                "{} is not a sophia graph backup (its first entry is not {MANIFEST})",
                a.file.display()
            );
        }
        let mut s = Vec::new();
        first.read_to_end(&mut s)?;
        serde_json::from_slice(&s).context("reading the backup's manifest")?
    };
    if manifest["schema"] != SCHEMA {
        bail!(
            "the backup's manifest is {} ; this sophia reads {SCHEMA}",
            manifest["schema"]
        );
    }
    let id = manifest["graphId"].as_str().unwrap_or_default().to_string();
    if !valid_id(&id) {
        bail!(
            "the backup names no valid graph id ({:?})",
            manifest["graphId"]
        );
    }
    let theirs = manifest["engine"]["storageFormat"].as_u64();
    let data = crate::cli_state::data_dir_for_process();
    let ours = crate::cli_state::home_storage_format(data.as_deref(), &home)
        .map(|(f, _)| u64::from(f))
        .or_else(|| {
            crate::backend::local::locate_gardend(a.door.engine.garden_bin.as_deref())
                .and_then(|b| crate::cli_state::engine_storage_format(&b))
                .map(u64::from)
        });
    match (theirs, ours) {
        (Some(t), Some(o)) if t > o => bail!(
            "the backup was written with storage format {t}, newer than this home's {o}: refusing (an older engine cannot read it). Use an engine with storage format {t}"
        ),
        (None, _) => bail!("the backup names no storage format: refusing"),
        (_, None) => bail!("cannot tell this home's storage format: run `sophia up` once, then `sophia down`, and restore again"),
        _ => {}
    }
    let graphs = home.join("graphs");
    let target = graphs.join(&id);
    if let Some(new) = a.as_graph.as_deref() {
        if !valid_id(new) {
            bail!("--as {new:?} is not a graph id");
        }
        if new == id {
            bail!("--as {new} is the archive's own id: drop --as");
        }
        if graphs.join(new).exists() {
            bail!("{} already has a graph {new} (graphs/{new} exists, perhaps as a deleted tombstone): nothing restored", home.display());
        }
    }
    if let (Some(new), None) = (a.as_graph.as_deref(), outside) {
        let route = if target.exists() {
            RenameRoute::FromFolder
        } else {
            RenameRoute::ViaOwnId
        };
        if route == RenameRoute::ViaOwnId
            && crate::backend::local::locate_gardend(a.door.engine.garden_bin.as_deref()).is_none()
        {
            bail!("--as {new}: the engine copies the graph to its new id, and no gardend was found (pass --garden-bin, or run `sophia up` once to fetch one); nothing restored");
        }
        if route == RenameRoute::FromFolder {
            return Err(Coded::new(
                EXIT_NOT_OFFERED,
                format!(
                    "--as {new}: this home already has a graph {id}, the archive's own id, and this engine is too old to copy a graph from a folder (it has no duplicate_graph_from_folder); nothing changed. Upgrade the engine, or restore it as {new} in a home where {id} is free (`sophia graph restore <file> --as {new} --profile-dir <another home>`)"
                ),
            )
            .into());
        }
    }
    if outside.is_none() && target.exists() {
        bail!("{} already has a graph {id} (graphs/{id} exists, perhaps as a deleted tombstone): nothing restored. Restoring over a graph is not offered", home.display());
    }
    let mut expected: std::collections::BTreeMap<String, (u64, String)> =
        std::collections::BTreeMap::new();
    for f in manifest["files"].as_array().cloned().unwrap_or_default() {
        expected.insert(
            f["path"].as_str().unwrap_or_default().to_string(),
            (
                f["bytes"].as_u64().unwrap_or(0),
                f["sha256"].as_str().unwrap_or_default().to_string(),
            ),
        );
    }
    let staging = match outside {
        Some(d) => d.to_path_buf(),
        None => home.join(".graph-staging").join(format!(
            "sophia-restore-{}-{}",
            id,
            std::process::id()
        )),
    };
    fs::create_dir_all(&staging)?;
    let staged = staging.join(&id);
    let result = (|| -> anyhow::Result<usize> {
        let mut seen = 0usize;
        for e in entries {
            let mut e = e.context("reading the archive")?;
            if !e.header().entry_type().is_file() {
                bail!(
                    "the archive holds a non-file entry {}: refusing",
                    e.path()?.display()
                );
            }
            let p = e.path()?.into_owned();
            if !safe(&p) {
                bail!("the archive holds an unsafe path {}: refusing", p.display());
            }
            let rel = p
                .strip_prefix(&id)
                .map_err(|_| {
                    anyhow!(
                        "the archive holds {} outside the graph's folder {id}/: refusing",
                        p.display()
                    )
                })?
                .to_path_buf();
            let key = rel_str(&rel);
            let Some((size, want)) = expected.remove(&key) else {
                bail!("the archive holds {key}, which its manifest does not list: refusing");
            };
            let mut buf = Vec::new();
            e.read_to_end(&mut buf)?;
            let got = hex(&Sha256::digest(&buf));
            if got != want || buf.len() as u64 != size {
                bail!("{key} does not match the manifest (sha256 {got}, expected {want}): the archive is damaged; nothing restored");
            }
            let dest = staged.join(&rel);
            fs::create_dir_all(dest.parent().unwrap_or(&staged))?;
            let mut f = fs::File::create(&dest)?;
            f.write_all(&buf)?;
            f.sync_all()?;
            seen += 1;
        }
        if let Some((missing, _)) = expected.iter().next() {
            bail!("the archive lacks {missing} (and {} more) that its manifest lists: nothing restored", expected.len() - 1);
        }
        let rec: Value = serde_json::from_slice(
            &fs::read(staged.join("graph.json")).context("the archive has no graph.json")?,
        )?;
        if rec["graphId"] != json!(id) {
            bail!(
                "the archive's graph.json names {}, its manifest {id}: refusing",
                rec["graphId"]
            );
        }
        if outside.is_some() {
            return Ok(seen);
        }
        fs::create_dir_all(&graphs)?;
        if target.exists() {
            bail!("graphs/{id} appeared while restoring: nothing restored");
        }
        fs::rename(&staged, &target)
            .with_context(|| format!("moving the graph into {}", target.display()))?;
        Ok(seen)
    })();
    if outside.is_none() {
        let _ = fs::remove_dir_all(&staging);
        // Leave no empty `.graph-staging` behind (the engine's own, with its
        // locks, is not empty and stays).
        let _ = fs::remove_dir(home.join(".graph-staging"));
    }
    let n = result?;
    Ok(Placed {
        id,
        files: n,
        sha,
        format: theirs,
        manifest,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locks_and_info_logs_stay_home_and_data_travels() {
        for p in [
            ".graph-record-lock/.lock",
            ".history-locks/d1/.lock",
            "store.oxigraph/LOCK",
            "store.oxigraph/LOG",
            "store.oxigraph/LOG.old.17958",
        ] {
            assert!(excluded(Path::new(p)), "{p}");
        }
        for p in [
            "graph.json",
            "store.oxigraph/000020.log",
            "store.oxigraph/CURRENT",
            "documents/d1/history/history.json",
            "restore-points/index.json",
        ] {
            assert!(!excluded(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn archive_paths_must_be_plain() {
        assert!(safe(Path::new("travel/graph.json")));
        assert!(!safe(Path::new("../etc/passwd")));
        assert!(!safe(Path::new("/etc/passwd")));
        assert!(!valid_id("../x") && !valid_id(".hidden") && valid_id("travel-2"));
    }
}
