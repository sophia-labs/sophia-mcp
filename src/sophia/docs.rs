//! `sophia doc ls|read|write|append|rm`: documents through a door, one
//! engine tool each.
//!
//! | verb | engine tool |
//! |---|---|
//! | `doc ls` | `list_documents` (`--folder`: `get_workspace` with `folderId`) |
//! | `doc read` | `read_document` (paged with `offset` until `complete`) |
//! | `doc write` | `read_document` (does it exist?), then `write_document` |
//! | `doc append` | `insert_blocks` (no reference block: appended at the end) |
//! | `doc rm` | `delete_document` |
//! | `doc history`, `doc read --at`, `doc restore` | see `history.rs` |
//!
//! Bodies come from stdin or `--file`: text only (no NUL bytes, valid
//! UTF-8), at most [`MAX_INPUT`] bytes. `doc read` prints the document and
//! nothing else, so `doc read a | doc write b` copies a document.

use std::io::Read;

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};

use super::doors::{self, GraphTarget};
use super::{DocVerb, Outcome};

/// The largest body `doc write` / `doc append` take.
pub const MAX_INPUT: usize = 8 << 20;

async fn target(g: &super::GraphArgs) -> anyhow::Result<(doors::Connected, GraphTarget)> {
    let home = g.door.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(g.door.door.as_deref(), &sophia_home::process_env, &dir)?;
    let c = doors::connect(d, &g.door.engine, &home.dir).await?;
    let graph = doors::choose_graph(&c, g.graph.as_deref()).await?;
    let t = c.target(&graph).await?;
    Ok((c, t))
}

/// Read a body: `--file`, else stdin. Refuses binary and oversized input.
pub fn read_body(file: Option<&std::path::Path>) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    let limit = MAX_INPUT as u64 + 1;
    match file {
        Some(p) => {
            std::fs::File::open(p)
                .with_context(|| format!("reading {}", p.display()))?
                .take(limit)
                .read_to_end(&mut bytes)?;
        }
        None => {
            std::io::stdin().take(limit).read_to_end(&mut bytes)?;
        }
    }
    check_body(bytes)
}

pub fn check_body(bytes: Vec<u8>) -> anyhow::Result<String> {
    if bytes.len() > MAX_INPUT {
        bail!(
            "the input is larger than the {} MiB limit; nothing was written",
            MAX_INPUT >> 20
        );
    }
    if bytes.contains(&0) {
        bail!("the input is not text (it holds NUL bytes); a document body is markdown or xml text. Nothing was written");
    }
    let mut text = String::from_utf8(bytes).map_err(|_| {
        anyhow!("the input is not UTF-8 text; a document body is markdown or xml text. Nothing was written")
    })?;
    // One trailing newline is the line end `doc read` adds; it is not content.
    if text.ends_with('\n') {
        text.pop();
        if text.ends_with('\r') {
            text.pop();
        }
    }
    Ok(text)
}

/// Read a whole document, following `nextCursor` pages (a decimal offset).
async fn read_all(t: &GraphTarget, id: &str, format: &str) -> anyhow::Result<(String, Value)> {
    let mut content = String::new();
    let mut offset = 0u64;
    let mut first = Value::Null;
    for _ in 0..10_000 {
        let r = t
            .call(
                "read_document",
                json!({"documentId": id, "format": format, "offset": offset}),
            )
            .await?;
        let sc = r["structuredContent"].clone();
        content.push_str(sc["content"].as_str().unwrap_or(""));
        if first.is_null() {
            first = sc.clone();
        }
        match (
            sc["complete"].as_bool(),
            sc["nextCursor"].as_str().and_then(|s| s.parse::<u64>().ok()),
        ) {
            (Some(false), Some(next)) if next > offset => offset = next,
            _ => return Ok((content, first)),
        }
    }
    bail!("the document {id} did not finish after 10000 pages")
}

/// Does the document exist? (`read_document` answers "document not found".)
async fn exists(t: &GraphTarget, id: &str) -> anyhow::Result<bool> {
    match t
        .call("read_document", json!({"documentId": id, "maxChars": 1}))
        .await
    {
        Ok(_) => Ok(true),
        Err(e) if format!("{e:#}").contains("not found") => Ok(false),
        Err(e) => Err(e),
    }
}

/// The engine's write receipts (`warnings`: a block id named twice is given
/// a fresh one, and says so), plus `extra`, each printed on stderr as a
/// warning; the exit code stays what the write made it.
fn warn(sc: &Value, extra: &[String]) -> Vec<String> {
    let mut all: Vec<String> = sc["warnings"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    all.extend(extra.iter().cloned());
    for w in &all {
        eprintln!("warning: {w}");
    }
    all
}

pub async fn run(v: &DocVerb) -> anyhow::Result<Outcome> {
    match v {
        DocVerb::Ls(a) => {
            let (c, t) = target(&a.graph).await?;
            let docs: Vec<Value> = match &a.folder {
                Some(f) => {
                    let r = t
                        .call("get_workspace", json!({"folderId": f, "depth": 1}))
                        .await?;
                    r["structuredContent"]["documents"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default()
                }
                None => {
                    let mut all = Vec::new();
                    let mut cursor: Option<Value> = None;
                    loop {
                        let mut args = json!({"limit": 500});
                        if let Some(cur) = &cursor {
                            args["cursor"] = cur.clone();
                        }
                        let r = t.call("list_documents", args).await?;
                        let sc = &r["structuredContent"];
                        all.extend(sc["documents"].as_array().cloned().unwrap_or_default());
                        match sc["nextCursor"].clone() {
                            Value::Null => break,
                            next => cursor = Some(next),
                        }
                    }
                    all
                }
            };
            let rows: Vec<Value> = docs
                .iter()
                .map(|d| {
                    json!({
                        "documentId": d.get("documentId").or_else(|| d.get("id")),
                        "title": d["title"],
                        "blockCount": d["blockCount"],
                        "updatedAt": d["updatedAt"],
                    })
                })
                .collect();
            let text = if rows.is_empty() {
                format!("No documents in {}.", t.graph)
            } else {
                rows.iter()
                    .map(|r| {
                        format!(
                            "{:<28} {}",
                            r["documentId"].as_str().unwrap_or("?"),
                            r["title"].as_str().unwrap_or("")
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            Ok(Outcome::ok(
                json!({"door": c.door.name, "graph": t.graph, "folder": a.folder, "documents": rows}),
                text,
            ))
        }
        DocVerb::Read(a) => {
            let (c, t) = target(&a.graph).await?;
            if let Some(snap) = &a.at {
                return super::history::run_read_at(&c, &t, &a.id, snap, a.format.name()).await;
            }
            let (content, meta) = read_all(&t, &a.id, a.format.name()).await?;
            let mut text = content.clone();
            if text.ends_with('\n') {
                text.pop();
            }
            Ok(Outcome::ok(
                json!({"door": c.door.name, "graph": t.graph, "documentId": a.id,
                       "title": meta["title"], "format": a.format.name(),
                       "revision": meta["revision"], "content": content}),
                text,
            ))
        }
        DocVerb::Write(a) => {
            let body = read_body(a.file.as_deref())?;
            let (c, t) = target(&a.graph).await?;
            let existed = exists(&t, &a.id).await?;
            let mut args = json!({"documentId": a.id, "content": body, "format": a.format.name()});
            if let Some(title) = &a.title {
                args["title"] = json!(title);
            } else if !existed {
                args["title"] = json!(a.id);
            }
            let r = t.call("write_document", args).await?;
            let sc = &r["structuredContent"];
            let what = if existed { "replaced" } else { "created" };
            let warnings = warn(sc, &[]);
            Ok(Outcome::ok(
                json!({"door": c.door.name, "graph": t.graph, "documentId": a.id,
                       "result": what, "revision": sc["revision"], "bytes": body.len(),
                       "warnings": warnings}),
                format!(
                    "{} {} in {} (revision {}).",
                    if existed { "Replaced" } else { "Created" },
                    a.id,
                    t.graph,
                    sc["revision"]
                ),
            ))
        }
        DocVerb::Append(a) => {
            let body = read_body(a.file.as_deref())?;
            let (c, t) = target(&a.graph).await?;
            if !exists(&t, &a.id).await? {
                bail!(
                    "no document {} in {}; `sophia doc write {}` creates one",
                    a.id,
                    t.graph,
                    a.id
                );
            }
            let r = t
                .call(
                    "insert_blocks",
                    json!({"documentId": a.id, "content": body, "format": a.format.name()}),
                )
                .await?;
            let sc = &r["structuredContent"];
            // An id the document already holds is not inserted (the engine
            // keeps the existing block): say so, or the text is silently gone.
            let mut extra = Vec::new();
            if let Some(ids) = sc["existingBlockIds"]
                .as_array()
                .filter(|a| !a.is_empty())
            {
                let ids: Vec<&str> = ids.iter().filter_map(Value::as_str).collect();
                extra.push(format!(
                    "{} block(s) not inserted: the document already holds the id(s) {}; leave data-block-id out to get fresh ones",
                    ids.len(),
                    ids.join(", ")
                ));
            }
            let warnings = warn(sc, &extra);
            Ok(Outcome::ok(
                json!({"door": c.door.name, "graph": t.graph, "documentId": a.id,
                       "blocksInserted": sc["blocksInserted"], "blockIds": sc["blockIds"],
                       "warnings": warnings}),
                format!("Appended {} block(s) to {}.", sc["blocksInserted"], a.id),
            ))
        }
        DocVerb::History(a) => {
            let (c, t) = target(&a.graph).await?;
            super::history::run_history(&c, &t, &a.id, a.limit).await
        }
        DocVerb::Restore(a) => {
            let (c, t) = target(&a.graph).await?;
            super::history::run_restore(&c, &t, &a.id, &a.at, a.yes, a.revision).await
        }
        DocVerb::Rm(a) => {
            if !a.yes {
                return Err(super::Coded::new(
                    2,
                    format!("`sophia doc rm {}` deletes the document: add --yes", a.id),
                )
                .into());
            }
            let (c, t) = target(&a.graph).await?;
            t.call("delete_document", json!({"documentId": a.id}))
                .await?;
            Ok(Outcome::ok(
                json!({"door": c.door.name, "graph": t.graph, "deleted": a.id}),
                format!("Deleted {} from {}.", a.id, t.graph),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bodies_are_text_within_the_limit() {
        assert_eq!(check_body(b"hello\n".to_vec()).unwrap(), "hello");
        assert_eq!(check_body(b"a\r\n".to_vec()).unwrap(), "a");
        assert_eq!(check_body(b"two\n\n".to_vec()).unwrap(), "two\n");
        let e = check_body(vec![b'a', 0, b'b']).unwrap_err().to_string();
        assert!(e.contains("not text"), "{e}");
        let e = check_body(vec![0xff, 0xfe]).unwrap_err().to_string();
        assert!(e.contains("not UTF-8"), "{e}");
        let e = check_body(vec![b'x'; MAX_INPUT + 1])
            .unwrap_err()
            .to_string();
        assert!(e.contains("8 MiB limit"), "{e}");
        assert!(check_body(vec![b'x'; MAX_INPUT]).is_ok());
    }
}
