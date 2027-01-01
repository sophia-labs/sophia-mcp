//! Document history: `sophia doc history`, `doc read --at`, `doc restore`,
//! and `sophia doctor --wiped`.
//!
//! | verb | engine tools |
//! |---|---|
//! | `doc history` | `get_document_history`, then `read_document_at_snapshot` per snapshot (to measure it) |
//! | `doc read --at` | `read_document_at_snapshot` (markdown, or its `tiptapXml` with `--format xml`) |
//! | `doc restore` | `read_document_at_snapshot`, `read_document`, (`delete_blocks` on an empty note, xml route), then `write_document` (xml or markdown, `expectedRevision`) |
//! | `doctor --wiped` | `list_documents`, `read_document`, the history tools (and with `--ledger`, `source_pull`'s receipts) |
//!
//! What the engine gives and what it does not:
//! - `get_document_history` gives per snapshot an id, a time, a tier and the
//!   characters and blocks added and removed against the snapshot before it;
//!   it gives no revision number and no total size. The size shown here is
//!   the measured length of the snapshot's markdown.
//! - A snapshot of an empty document reads as its title alone: the engine
//!   keeps the title in the document's root block and renders it. So a
//!   snapshot is *empty* when its markdown is nothing but the title.
//! - A *wipe* is an empty snapshot right after one that was not empty.
//! - A snapshot comes back as markdown and, from r7f, also as the stored
//!   document's TipTap XML (`tiptapXml`). A restore writes the XML through
//!   `write_document` format xml when it is there, so block ids and
//!   formatting survive; else markdown: block ids are new, and formatting
//!   markdown cannot carry (comments' anchors, colours, some marks) may
//!   change. The output's `route` says which. It never rewrites history: the restore is a new revision, and the wipe and
//!   everything before it stay in the history.
//!
//! The doctor's signals that a wipe was the 0.1.4 defect, not a person:
//! - by default, history alone: the emptying revision is the create's own
//!   empty write, so the note reads as its title alone; `write_document`
//!   with empty content leaves nothing at all. Seen on 0.1.4 and r6d; how an
//!   emptying from the app's editor looks was not checked.
//! - with `--ledger`, also the graph's receipt ledger (`source_pull`'s
//!   `receipts`): a lifecycle `create` for that document that the engine
//!   did not apply (status other than `applied`, or an `effectError`), or
//!   applied by adopting the client's identity (`outcome.adoptedIdentity`,
//!   a repairing engine's record that the create had been stuck; from
//!   6e71e7e it carries `atMs`, and an emptying after the repair is not the
//!   stuck create's: not flagged unless the history signal says so). That
//!   is the engine's own record, but on the 0.1.4 engine a `source_pull`
//!   re-runs the stuck create's empty write and wipes the note again, so it
//!   is opt-in and wrong on 0.1.4.

use anyhow::{bail, Context};
use serde_json::{json, Value};

use super::doors::{self, Connected, GraphTarget};
use super::{Coded, Outcome, EXIT_NOT_OFFERED};

pub const HISTORY_TOOLS: [&str; 2] = ["get_document_history", "read_document_at_snapshot"];

pub const DURABILITY: &str = "on the released 0.1.4 engine the wipe comes back: its next source_pull (every app sync) re-runs the stuck create's empty write. Upgrade the engine first, then restore";

pub const ROUTE_XML: &str =
    "write_document (xml: the snapshot's stored document, block ids and formatting kept)";
pub const ROUTE_MARKDOWN: &str = "write_document (markdown)";

pub const FIDELITY: &str = "this engine gives the snapshot only as markdown, so the restore writes markdown: block ids are new, and formatting markdown cannot carry may change";

/// Milliseconds since the epoch as RFC 3339 UTC (no dependency for one line).
pub fn rfc3339(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        sod % 3600 / 60,
        sod % 60
    )
}

/// An engine timestamp (ISO 8601 UTC, `2026-12-11T10:21:18.223Z`) as epoch ms.
fn iso_ms(v: &Value) -> Option<i64> {
    let s = v.as_str()?;
    let (date, time) = s.split_once('T')?;
    let mut d = date.splitn(3, '-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    let time = time.trim_end_matches('Z');
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut t = hms.splitn(3, ':');
    let (hh, mm, ss): (i64, i64, i64) = (
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
        t.next()?.parse().ok()?,
    );
    let millis: i64 = format!("{:0<3}", frac).get(..3)?.parse().ok()?;
    // Howard Hinnant's days_from_civil.
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000) + millis)
}

fn ms_of(v: &Value) -> Option<i64> {
    v.as_i64()
        .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
}

/// Is this snapshot markdown empty: nothing, or only the document's title?
pub fn is_empty_snapshot(markdown: &str, title: Option<&str>) -> bool {
    let body = markdown.trim();
    if body.is_empty() {
        return true;
    }
    match title.map(str::trim) {
        Some(t) if !t.is_empty() => body.trim_start_matches('#').trim() == t,
        _ => false,
    }
}

/// The tools a graph's address offers, by name, with their schemas.
async fn tools(t: &GraphTarget) -> anyhow::Result<Vec<Value>> {
    t.list_tools().await
}

/// Exit 3 unless the door offers every one of `needed`.
pub async fn require(t: &GraphTarget, door: &str, needed: &[&str]) -> anyhow::Result<Vec<Value>> {
    let list = tools(t).await?;
    let missing: Vec<&str> = needed
        .iter()
        .copied()
        .filter(|n| !list.iter().any(|x| x["name"] == json!(n)))
        .collect();
    if !missing.is_empty() {
        return Err(Coded::new(
            EXIT_NOT_OFFERED,
            format!(
                "the door {door} does not offer {} (this engine keeps no document history the CLI can reach)",
                missing.join(" or ")
            ),
        )
        .into());
    }
    Ok(list)
}

pub async fn snapshot_markdown(t: &GraphTarget, id: &str, snap: &str) -> anyhow::Result<String> {
    Ok(snapshot(t, id, snap).await?.0)
}

/// A snapshot as the engine gives it: (markdown, the stored document's
/// TipTap XML when the engine sends it). Engines from r7f answer
/// `tiptapXml` (absent for snapshots stored without XML, and on older
/// engines: 0.1.4, r7e and before).
pub async fn snapshot(
    t: &GraphTarget,
    id: &str,
    snap: &str,
) -> anyhow::Result<(String, Option<String>)> {
    let r = t
        .call(
            "read_document_at_snapshot",
            json!({"documentId": id, "snapshotId": snap}),
        )
        .await?;
    let sc = &r["structuredContent"];
    Ok((
        sc["content"].as_str().unwrap_or("").to_string(),
        sc["tiptapXml"]
            .as_str()
            .filter(|x| !x.trim().is_empty())
            .map(str::to_string),
    ))
}

/// The live document: (markdown, title, revision).
pub async fn live(t: &GraphTarget, id: &str) -> anyhow::Result<(String, Option<String>, Value)> {
    let mut content = String::new();
    let mut offset = 0u64;
    let mut title = None;
    let mut revision = Value::Null;
    for _ in 0..10_000 {
        let r = t
            .call(
                "read_document",
                json!({"documentId": id, "format": "markdown", "offset": offset}),
            )
            .await?;
        let sc = &r["structuredContent"];
        content.push_str(sc["content"].as_str().unwrap_or(""));
        if title.is_none() {
            title = sc["title"].as_str().map(str::to_string);
            revision = sc["revision"].clone();
        }
        match (
            sc["complete"].as_bool(),
            sc["nextCursor"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok()),
        ) {
            (Some(false), Some(next)) if next > offset => offset = next,
            _ => return Ok((content, title, revision)),
        }
    }
    bail!("the document {id} did not finish after 10000 pages")
}

/// The document's snapshots, newest first, each measured and marked.
pub async fn history(
    t: &GraphTarget,
    id: &str,
    title: Option<&str>,
    limit: u32,
) -> anyhow::Result<Vec<Value>> {
    let r = t
        .call(
            "get_document_history",
            // One more than asked, so the oldest row shown can still be
            // marked a wipe against the snapshot before it.
            json!({"documentId": id, "limit": limit.clamp(1, 200) + 1}),
        )
        .await?;
    let snaps = r["structuredContent"]["snapshots"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut rows = Vec::new();
    for s in &snaps {
        let sid = s["snapshotId"].as_str().unwrap_or_default().to_string();
        let md = snapshot_markdown(t, id, &sid).await?;
        let created = iso_ms(&s["createdAt"]);
        rows.push(json!({
            "snapshotId": sid,
            "createdAt": s["createdAt"],
            "at": created.map(rfc3339),
            "tier": s["tier"],
            "revision": s.get("documentRevision").cloned().unwrap_or(Value::Null),
            "charsAdded": s["charsAdded"],
            "charsRemoved": s["charsRemoved"],
            "blocksAdded": s["blocksAdded"],
            "blocksRemoved": s["blocksRemoved"],
            "isManual": s["isManual"],
            "label": s["label"],
            "chars": md.chars().count(),
            "empty": is_empty_snapshot(&md, title),
        }));
    }
    // Newest first, as the engine sorts them; mark each empty snapshot that
    // follows (is older-adjacent to) one with content.
    let n = rows.len();
    for i in 0..n {
        let wipe =
            rows[i]["empty"] == json!(true) && i + 1 < n && rows[i + 1]["empty"] == json!(false);
        rows[i]["wipe"] = json!(wipe);
    }
    rows.truncate(limit.clamp(1, 200) as usize);
    Ok(rows)
}

fn history_text(id: &str, rows: &[Value]) -> String {
    if rows.is_empty() {
        return format!("No history for {id}.");
    }
    let mut out = Vec::new();
    for r in rows {
        out.push(format!(
            "{}  {}  {:>6} chars  +{} -{}{}",
            r["snapshotId"].as_str().unwrap_or("?"),
            r["at"].as_str().unwrap_or("?"),
            r["chars"],
            r["charsAdded"],
            r["charsRemoved"],
            if r["wipe"] == json!(true) {
                "  WIPE: removed the whole content"
            } else if r["empty"] == json!(true) {
                "  (empty)"
            } else {
                ""
            }
        ));
    }
    out.join("\n")
}

pub async fn run_history(
    c: &Connected,
    t: &GraphTarget,
    id: &str,
    limit: u32,
) -> anyhow::Result<Outcome> {
    require(t, &c.door.name, &HISTORY_TOOLS).await?;
    let (_, title, revision) = live(t, id).await?;
    let rows = history(t, id, title.as_deref(), limit).await?;
    Ok(Outcome::ok(
        json!({"door": c.door.name, "graph": t.graph, "documentId": id, "title": title,
               "revision": revision, "snapshots": rows,
               "note": "newest first; the engine reports no revision per snapshot, so `revision` is null unless it does; `chars` is the snapshot's markdown measured here"}),
        history_text(id, &rows),
    ))
}

pub async fn run_read_at(
    c: &Connected,
    t: &GraphTarget,
    id: &str,
    snap: &str,
    format: &str,
) -> anyhow::Result<Outcome> {
    require(t, &c.door.name, &HISTORY_TOOLS[1..]).await?;
    let (markdown, xml) = snapshot(t, id, snap).await?;
    let content = if format == "xml" {
        xml.ok_or_else(|| {
            Coded::new(
                EXIT_NOT_OFFERED,
                "this engine gives this snapshot only as markdown (its read_document_at_snapshot sends no tiptapXml); drop --format",
            )
        })?
    } else {
        markdown
    };
    Ok(Outcome::ok(
        json!({"door": c.door.name, "graph": t.graph, "documentId": id, "snapshotId": snap,
               "format": format, "content": content}),
        content,
    ))
}

/// Does this address's `tool` take the argument `arg` (its input schema)?
async fn list_has_arg(t: &GraphTarget, tool: &str, arg: &str) -> anyhow::Result<bool> {
    Ok(t.list_tools()
        .await?
        .iter()
        .find(|x| x["name"] == json!(tool))
        .is_some_and(|x| x["inputSchema"]["properties"].get(arg).is_some()))
}

/// The confirming command, pinned to the revision a preview saw.
pub fn restore_command(
    c: &Connected,
    graph: &str,
    id: &str,
    snap: &str,
    revision: &Value,
) -> String {
    format!(
        "sophia doc restore {id} --at {snap} --graph {graph}{} --yes --revision {revision}",
        if c.local {
            String::new()
        } else {
            format!(" --door {}", c.door.name)
        }
    )
}

fn excerpt(s: &str) -> String {
    let t: String = s.trim().chars().take(60).collect();
    if s.trim().chars().count() > 60 {
        format!("{t:?}...")
    } else {
        format!("{t:?}")
    }
}

/// `doc restore`. Without --yes: a preview that names the revision it saw
/// and the command that confirms it (exit 2). With `--yes --revision <n>`:
/// written only while the note is still at revision n. With --yes alone:
/// written only while the note is empty, since then nothing can be lost;
/// a note with content is refused with the pinned command. Either way the
/// write carries `expectedRevision`, so an edit between the read and the
/// write is refused by the engine too.
pub async fn run_restore(
    c: &Connected,
    t: &GraphTarget,
    id: &str,
    snap: &str,
    yes: bool,
    pinned: Option<u64>,
) -> anyhow::Result<Outcome> {
    require(t, &c.door.name, &HISTORY_TOOLS).await?;
    let (wanted, xml) = snapshot(t, id, snap).await?;
    let (current, title, revision) = live(t, id).await?;
    if is_empty_snapshot(&wanted, title.as_deref()) {
        bail!("the snapshot {snap} of {id} is itself empty: restoring it would restore nothing; `sophia doc history {id}` shows the snapshots with content");
    }
    let confirm = restore_command(c, &t.graph, id, snap, &revision);
    let mut out = json!({
        "door": c.door.name, "graph": t.graph, "documentId": id, "snapshotId": snap,
        "replaces": {"revision": revision, "chars": current.chars().count(), "content": current},
        "restores": {"chars": wanted.chars().count(), "content": wanted},
        "confirm": confirm,
        "route": if xml.is_some() { ROUTE_XML } else { ROUTE_MARKDOWN },
        "fidelity": if xml.is_some() { Value::Null } else { json!(FIDELITY) },
        "durability": DURABILITY,
    });
    let how = if xml.is_some() {
        format!("Route: {ROUTE_XML}.")
    } else {
        format!("Route: {ROUTE_MARKDOWN}. Note: {FIDELITY}.")
    };
    let empty_now = current.trim().is_empty();
    let replaced = if empty_now {
        "an empty document".to_string()
    } else {
        format!("{} characters", current.chars().count())
    };
    if !yes {
        out["applied"] = json!(false);
        return Ok(Outcome::result(
            2,
            out,
            format!(
                "`sophia doc restore {id} --at {snap}` would replace {replaced} (revision {revision}) with the snapshot's {} characters:\n\n{wanted}\n\n{how}\nNote: {DURABILITY}.\nTo write it as a new revision (history is kept), while the note is still at revision {revision}:\n  {confirm}",
                wanted.chars().count()
            ),
        ));
    }
    match pinned {
        Some(p) if revision.as_u64() != Some(p) => {
            bail!(
                "refused, nothing written: the preview saw {id} at revision {p}, and it is now at revision {revision} ({}: {}). Someone has edited it since; preview again: sophia doc restore {id} --at {snap} --graph {}",
                replaced,
                excerpt(&current),
                t.graph
            );
        }
        None if !empty_now => {
            bail!(
                "refused, nothing written: {id} is not empty now (revision {revision}, {replaced}: {}), and --yes without --revision only replaces an empty note. To replace what is there now with the snapshot, run:\n  {confirm}",
                excerpt(&current)
            );
        }
        _ => {}
    }
    let mut expected = revision.clone();
    // Engines from ee7fa71 up to c2e51a7 keep an empty note's one empty
    // block after an xml write (a duplicate id when the snapshot names it,
    // as a wiped note's does). c2e51a7 fixed that in the same change that
    // gave delete_blocks `expectedRevision`, so that schema field tells the
    // two apart: with it, the restore is one write with the pinned revision.
    let replaces_exactly = list_has_arg(t, "delete_blocks", "expectedRevision").await?;
    if xml.is_some() && empty_now && !replaces_exactly {
        // On an empty note the engine keeps its one empty block when xml is
        // written, after the content (a duplicate block id when the
        // snapshot holds that id too, as a wiped note's does). Remove the
        // empty blocks first; then the note must still be empty and at the
        // revision the removal left (one more, or the same), or someone
        // wrote in between: refused.
        let ids = t
            .call(
                "read_document",
                json!({"documentId": id, "format": "ids_only"}),
            )
            .await?["structuredContent"]["blockIds"]
            .clone();
        if ids.as_array().is_some_and(|a| !a.is_empty()) {
            t.call("delete_blocks", json!({"documentId": id, "blockIds": ids}))
                .await
                .context("clearing the empty note's blocks before the restore")?;
            let (now, _, after) = live(t, id).await?;
            // The removal moves the revision by one, or not at all (an
            // engine may count clearing an empty note as no change).
            let r = revision.as_u64();
            let moved_ok =
                matches!((r, after.as_u64()), (Some(r), Some(a)) if a == r || a == r + 1);
            if !moved_ok || !now.trim().is_empty() {
                bail!("refused: {id} changed while the restore cleared it (revision {revision} -> {after}); nothing of the snapshot was written. Preview again: sophia doc restore {id} --at {snap} --graph {}", t.graph);
            }
            expected = after;
        }
    }
    let mut args = match &xml {
        Some(x) => json!({"documentId": id, "content": x, "format": "xml"}),
        None => json!({"documentId": id, "content": wanted, "format": "markdown"}),
    };
    if expected.is_u64() {
        args["expectedRevision"] = expected.clone();
    }
    let r = t
        .call("write_document", args)
        .await
        .context("writing the snapshot back (refused if someone edited it since this read; nothing was written)")?;
    let new_rev = r["structuredContent"]["revision"].clone();
    out["applied"] = json!(true);
    out["revision"] = new_rev.clone();
    Ok(Outcome::ok(
        out,
        format!(
            "Restored {id} from {snap}: replaced {replaced} (revision {revision}); now revision {new_rev}.\n{how}\nNote: {DURABILITY}."
        ),
    ))
}

/// Every document of the graph, by id and title.
async fn documents(t: &GraphTarget) -> anyhow::Result<Vec<(String, Option<String>)>> {
    let mut all = Vec::new();
    let mut cursor: Option<Value> = None;
    loop {
        let mut args = json!({"limit": 500});
        if let Some(cur) = &cursor {
            args["cursor"] = cur.clone();
        }
        let r = t.call("list_documents", args).await?;
        let sc = &r["structuredContent"];
        for d in sc["documents"].as_array().cloned().unwrap_or_default() {
            if let Some(id) = d
                .get("documentId")
                .or_else(|| d.get("id"))
                .and_then(Value::as_str)
            {
                all.push((id.to_string(), d["title"].as_str().map(str::to_string)));
            }
        }
        match sc["nextCursor"].clone() {
            Value::Null => break,
            next => cursor = Some(next),
        }
    }
    Ok(all)
}

/// The documents with a stuck create in the graph's receipt ledger, or None
/// when the door offers no `source_pull`.
async fn stuck_creates(
    t: &GraphTarget,
    list: &[Value],
) -> anyhow::Result<Option<Vec<(String, String, Option<i64>)>>> {
    if !list.iter().any(|x| x["name"] == "source_pull") {
        return Ok(None);
    }
    let r = t.call("source_pull", json!({})).await?;
    let mut out = Vec::new();
    for rc in r["structuredContent"]["receipts"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let o = &rc["outcome"];
        if o["action"] != "create" && o["action"] != "recreate" {
            continue;
        }
        // Not applied, or failed, or applied only by adopting the client's
        // identity over one a reader minted (a repairing engine records
        // `outcome.adoptedIdentity.replaced`): each is the stuck create.
        let adopted = o["adoptedIdentity"]["replaced"].as_str();
        let stuck = rc["status"] != "applied" || rc["effectError"].is_string() || adopted.is_some();
        if let (true, Some(doc)) = (stuck, o["documentId"].as_str()) {
            let why = format!(
                "a {} receipt {} with status {}{}",
                o["action"].as_str().unwrap_or("create"),
                rc["operationId"].as_str().unwrap_or("?"),
                rc["status"].as_str().unwrap_or("?"),
                rc["effectError"]
                    .as_str()
                    .map(|e| format!(" ({})", e.chars().take(120).collect::<String>()))
                    .unwrap_or_default()
            ) + &adopted
                .map(|r| format!(", repaired by adopting the client's identity over {r}"))
                .unwrap_or_default();
            // When the repair happened (engines from 6e71e7e send it).
            let at = ms_of(&o["adoptedIdentity"]["atMs"]);
            out.push((doc.to_string(), why, at));
        }
    }
    Ok(Some(out))
}

/// `sophia doctor --wiped`: one graph, or every graph the door shows.
pub async fn run_wiped(
    c: &Connected,
    graph: Option<&str>,
    all: bool,
    ledger: bool,
) -> anyhow::Result<Outcome> {
    let graphs: Vec<String> = if all {
        c.list_graphs()
            .await?
            .iter()
            .filter_map(|g| g["graphId"].as_str().map(str::to_string))
            .collect()
    } else {
        vec![doors::choose_graph(c, graph).await?]
    };
    let mut wiped = Vec::new();
    let mut emptied = Vec::new();
    let mut checked = 0usize;
    let mut signals = Vec::new();
    for g in &graphs {
        let t = c.target(g).await?;
        let list = require(&t, &c.door.name, &HISTORY_TOOLS).await?;
        let mut candidates = Vec::new();
        for (id, title) in documents(&t).await? {
            checked += 1;
            let (current, live_title, live_rev) = live(&t, &id).await?;
            let title = live_title.or(title);
            if !current.trim().is_empty() {
                continue;
            }
            let rows = history(&t, &id, title.as_deref(), 50).await?;
            // The newest snapshot is empty, and an older one has content.
            if rows.first().map(|r| r["empty"] == json!(true)) != Some(true) {
                continue;
            }
            let Some(from) = rows.iter().find(|r| r["empty"] == json!(false)) else {
                continue;
            };
            let wipe = rows.iter().find(|r| r["wipe"] == json!(true)).cloned();
            // The 0.1.4 re-send re-runs the create's own empty write, which
            // leaves the root block holding the title: the emptying
            // snapshot reads as the title alone. write_document with empty
            // content leaves nothing at all (0 characters).
            let create_shaped = wipe
                .as_ref()
                .is_some_and(|w| w["chars"].as_u64().unwrap_or(0) > 0);
            candidates.push(json!({
                "createShaped": create_shaped,
                "graph": g, "documentId": id, "title": title,
                "wipe": wipe.as_ref().map(|w| json!({"snapshotId": w["snapshotId"], "at": w["at"]})),
                "wipeMs": wipe.as_ref().and_then(|w| iso_ms(&w["createdAt"])),
                "restoreFrom": {"snapshotId": from["snapshotId"], "at": from["at"], "chars": from["chars"]},
                // Pinned to the revision seen here: refused if the note moves on.
                "restore": restore_command(c, g, &id, from["snapshotId"].as_str().unwrap_or("?"), &live_rev),
                "read": format!("sophia doc read {id} --at {} --graph {g}", from["snapshotId"].as_str().unwrap_or("?")),
            }));
        }
        if candidates.is_empty() {
            continue;
        }
        // source_pull only when asked: on the 0.1.4 engine a pull re-runs
        // the stuck create's empty write, wiping a note again (seen here:
        // a note restored on 0.1.4 read empty after one source_pull).
        let stuck = if ledger {
            stuck_creates(&t, &list).await?
        } else {
            None
        };
        signals.push(json!({"graph": g, "receiptLedger": stuck.is_some()}));
        for mut cand in candidates {
            let id = cand["documentId"].as_str().unwrap_or_default().to_string();
            let in_ledger = stuck.as_ref().and_then(|s| {
                s.iter()
                    .find(|(d, _, _)| *d == id)
                    .map(|(_, why, at)| (why.clone(), *at))
            });
            let wiped_ms = cand["wipeMs"].as_i64();
            // With the repair's time: an emptying after it is not the stuck
            // create's (the repaired engine no longer re-runs it).
            let after_repair = match (&in_ledger, wiped_ms) {
                (Some((_, Some(at))), Some(w)) => (w > *at).then_some(*at),
                _ => None,
            };
            if let (Some((why, at)), None) = (&in_ledger, after_repair) {
                let when = match (at, wiped_ms) {
                    (Some(at), Some(w)) => format!(
                        "; the note was emptied at {}, before the repair at {}",
                        rfc3339(w),
                        rfc3339(*at)
                    ),
                    _ => String::new(),
                };
                cand["signal"] = json!(format!("the receipt ledger holds {why}{when}"));
                cand["reliability"] = json!("the engine's own record of the stuck create");
                wiped.push(cand);
            } else if let (Some(at), false) = (after_repair, cand["createShaped"] == json!(true)) {
                cand["signal"] = json!(format!(
                    "emptied at {}, after the engine repaired its create at {}: an ordinary emptying, likely on purpose",
                    rfc3339(wiped_ms.unwrap_or_default()),
                    rfc3339(at)
                ));
                emptied.push(cand);
            } else if cand["createShaped"] == json!(true) {
                cand["signal"] = json!("the emptying revision is the create's own empty write (the note reads as its title alone), which is what a re-sent stuck create leaves; an ordinary write that empties a note leaves nothing");
                cand["reliability"] = json!(if stuck.is_some() {
                    "history only (the ledger shows no stuck create for it)"
                } else {
                    "history only: --ledger also reads the receipt ledger (not on a 0.1.4 engine)"
                });
                wiped.push(cand);
            } else {
                cand["signal"] = json!("emptied by an ordinary write (the emptying revision leaves nothing, not the create's title), likely on purpose");
                emptied.push(cand);
            }
        }
    }
    let mut text = Vec::new();
    for w in &wiped {
        text.push(format!(
            "WIPED {} / {} ({}): content was lost at {}; the text is in snapshot {} ({} chars).\n  signal: {}\n  read:    {}\n  restore: {}",
            w["graph"].as_str().unwrap_or("?"),
            w["documentId"].as_str().unwrap_or("?"),
            w["title"].as_str().unwrap_or(""),
            w["wipe"]["at"].as_str().unwrap_or("?"),
            w["restoreFrom"]["snapshotId"].as_str().unwrap_or("?"),
            w["restoreFrom"]["chars"],
            w["signal"].as_str().unwrap_or(""),
            w["read"].as_str().unwrap_or(""),
            w["restore"].as_str().unwrap_or(""),
        ));
    }
    for e in &emptied {
        text.push(format!(
            "not flagged: {} / {} is empty with content in its history, but {} (restore anyway: {})",
            e["graph"].as_str().unwrap_or("?"),
            e["documentId"].as_str().unwrap_or("?"),
            e["signal"].as_str().unwrap_or(""),
            e["restore"].as_str().unwrap_or(""),
        ));
    }
    text.push(format!(
        "{} wiped document(s) among {checked} in {} graph(s).",
        wiped.len(),
        graphs.len()
    ));
    let out = json!({"door": c.door.name, "graphs": graphs, "checked": checked,
                     "wiped": wiped, "emptiedNotFlagged": emptied, "signals": signals});
    Ok(Outcome::result(
        if wiped.is_empty() { 0 } else { 1 },
        out,
        text.join("\n"),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_read_as_utc() {
        assert_eq!(rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(rfc3339(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(rfc3339(1_795_894_461_740), "2026-11-28T19:34:21Z");
        assert_eq!(
            iso_ms(&json!("2026-11-28T19:34:21.740Z")),
            Some(1_795_894_461_740)
        );
        assert_eq!(iso_ms(&json!("1970-01-01T00:00:00Z")), Some(0));
        assert_eq!(
            iso_ms(&json!("2000-02-29T00:00:00.5Z")),
            Some(951_782_400_500)
        );
    }

    #[test]
    fn an_empty_snapshot_is_nothing_or_the_title() {
        assert!(is_empty_snapshot("", Some("A note")));
        assert!(is_empty_snapshot("A note", Some("A note")));
        assert!(is_empty_snapshot("# A note\n", Some("A note")));
        assert!(!is_empty_snapshot("Remember the milk.", Some("A note")));
        assert!(!is_empty_snapshot("A note", None));
    }
}
