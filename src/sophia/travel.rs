//! `sophia graph export` and `sophia graph import`, v0: the engine's own
//! routes, its bytes passed through untouched.
//!
//! v0 is NOT the plan's travelling archive (a content-addressed checkpoint
//! format, not written yet). It adds no format, manifest or version of its
//! own:
//!
//! - **export** runs the engine's `POST /graphs/{id}/export` (scopes
//!   `graphs.export` + `rdf.dump`), a job whose result is
//!   `{format: "TriG", mediaType, data, quadCount}`: an RDF dump of every
//!   named graph of that graph (the user RDF and the engine's projections of
//!   its documents and workspace). The file written is `data`, byte for byte.
//! - **import**: a gzip tar (the engine's "mnemosyne-graph-export" archive,
//!   as the hosted Sophia wrote them) goes to `POST /graphs/import` (a job;
//!   sophia waits). An export (TriG) cannot go to any engine import route:
//!   they refuse the engine's own projection graphs. So it is read and given
//!   back through the engine's own tools: `create_graph`; per document,
//!   `write_document` with the `tiptapXml` the engine projected (format
//!   `xml`, which keeps block ids and structure) and the title from the
//!   workspace projection; `rdf_load` for the graph's own RDF (`user:rdf`).
//!   The engine rebuilds its projections from those. Not carried: document
//!   history, restore points, artifacts (the export refuses them),
//!   comments, timestamps, workspace order, and quads in other named graphs
//!   (counted in the output). An existing graph is refused; no overwrite.

use std::io::Read;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::doors::{self, Connected};
use super::{Coded, GraphExportArgs, GraphImportArgs, Outcome, EXIT_NOT_OFFERED, EXIT_REFUSED};
use crate::backend::Backend;

const JOB_WAIT: Duration = Duration::from_secs(600);

async fn reach(door: &super::DoorArgs) -> anyhow::Result<Connected> {
    let home = door.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(door.door.as_deref(), &sophia_home::process_env, &dir)?;
    doors::connect(d, &door.engine, &home.dir).await
}

/// A non-2xx answer from a REST route, as a coded error: 404/405 means the
/// door does not offer the route (3); 403 a role refusal (4).
pub(super) async fn check(resp: reqwest::Response, what: &str) -> anyhow::Result<Value> {
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
    if status.is_success() {
        return Ok(parsed);
    }
    let msg = parsed["error"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_else(|| body.chars().take(300).collect());
    let code = match status.as_u16() {
        404 | 405 => EXIT_NOT_OFFERED,
        403 => EXIT_REFUSED,
        _ => 1,
    };
    let lead = match code {
        EXIT_NOT_OFFERED => format!("this door does not offer {what}"),
        EXIT_REFUSED => format!("{what} refused by this token's role"),
        _ => format!("{what} failed"),
    };
    let tail = if msg.trim().is_empty() {
        String::new()
    } else {
        format!(": {msg}")
    };
    Err(Coded::new(code, format!("{lead} (HTTP {status}){tail}")).into())
}

/// Wait for an engine job (`{job_id, status, links: {status, result}}`).
async fn wait_job(c: &Connected, prefix: &str, job: &Value, what: &str) -> anyhow::Result<Value> {
    let client = c.http_client(Duration::from_secs(60))?;
    let mut job = job.clone();
    let deadline = Instant::now() + JOB_WAIT;
    loop {
        match job["status"].as_str() {
            Some("succeeded") => return Ok(job),
            Some("failed") | Some("cancelled") => {
                let msg = job["detail"]["message"]
                    .as_str()
                    .or_else(|| job["error"].as_str())
                    .unwrap_or("no message");
                bail!("{what}: the engine's job failed: {msg}");
            }
            _ => {}
        }
        if Instant::now() >= deadline {
            bail!(
                "{what}: the engine's job did not finish in {} s",
                JOB_WAIT.as_secs()
            );
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let link = job["links"]["status"]
            .as_str()
            .or_else(|| job["detail"]["links"]["status"].as_str())
            .map(str::to_string)
            .ok_or_else(|| anyhow!("{what}: the engine's job has no status link"))?;
        let resp = client
            .get(format!("{prefix}{link}"))
            .bearer_auth(c.token())
            .send()
            .await?;
        job = check(resp, what).await?;
    }
}

/// The prefix a job's relative links hang from: the export/import URL with
/// its `/graphs/...` tail cut off.
fn prefix_of(url: &str) -> String {
    match url.find("/graphs/") {
        Some(i) => url[..i].to_string(),
        None => url.to_string(),
    }
}

pub async fn export(a: &GraphExportArgs) -> anyhow::Result<Outcome> {
    let c = reach(&a.door).await?;
    let url = c.rest_url(
        &a.graph,
        &format!("/graphs/{}/export", doors::segment(&a.graph)),
    )?;
    let client = c.http_client(Duration::from_secs(120))?;
    let resp = client
        .post(&url)
        .bearer_auth(c.token())
        .json(&json!({}))
        .send()
        .await
        .with_context(|| format!("POST {url}"))?;
    let job = check(resp, "graph export").await?;
    let prefix = prefix_of(&url);
    let done = wait_job(&c, &prefix, &job, "graph export").await?;
    let result = match done["detail"].get("result_inline") {
        Some(r) if r.get("data").is_some() => r.clone(),
        _ => {
            let link = done["detail"]["links"]["result"]
                .as_str()
                .or_else(|| done["links"]["result"].as_str())
                .ok_or_else(|| anyhow!("the export job has no result link"))?;
            let resp = client
                .get(format!("{prefix}{link}"))
                .bearer_auth(c.token())
                .send()
                .await?;
            check(resp, "graph export").await?
        }
    };
    let data = result["data"]
        .as_str()
        .ok_or_else(|| anyhow!("the export result carries no data"))?;
    let bytes = data.as_bytes();
    write_atomically(&a.out, bytes)?;
    let sha = hex(&Sha256::digest(bytes));
    let out = json!({
        "door": c.door.name,
        "graph": a.graph,
        "path": a.out.display().to_string(),
        "bytes": bytes.len(),
        "sha256": sha,
        "format": result["format"],
        "mediaType": result["mediaType"],
        "quadCount": result["quadCount"],
        "v0": "the engine's own export, passed through untouched; not the planned checkpoint format",
    });
    let text = format!(
        "Exported {} to {} ({} bytes, {}, {} quads)\n  sha256 {sha}\n  (v0: the engine's own export, untouched; not the planned checkpoint format)",
        a.graph,
        a.out.display(),
        bytes.len(),
        result["format"].as_str().unwrap_or("?"),
        result["quadCount"]
    );
    Ok(Outcome::ok(out, text))
}

fn write_atomically(path: &Path, bytes: &[u8]) -> anyhow::Result<()> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = path
        .file_name()
        .ok_or_else(|| anyhow!("--out needs a file name"))?
        .to_string_lossy();
    let tmp = dir.join(format!(".{name}.partial-{}", std::process::id()));
    {
        let mut f =
            std::fs::File::create(&tmp).with_context(|| format!("writing {}", tmp.display()))?;
        std::io::Write::write_all(&mut f, bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("moving into {}", path.display()))
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The graph id a file names: an archive's `manifest.json` `source_graph_id`;
/// an export's `urn:mnemosyne:local:graph:<id>` IRIs.
pub fn graph_id_in(bytes: &[u8], gzip: bool) -> Option<String> {
    if gzip {
        let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        for e in ar.entries().ok()? {
            let mut e = e.ok()?;
            if e.path().ok()?.to_str() == Some("manifest.json") {
                let mut s = String::new();
                e.read_to_string(&mut s).ok()?;
                let v: Value = serde_json::from_str(&s).ok()?;
                return v["source_graph_id"].as_str().map(str::to_string);
            }
        }
        return None;
    }
    let text = std::str::from_utf8(&bytes[..bytes.len().min(1 << 20)]).ok()?;
    let marker = "urn:mnemosyne:local:graph:";
    let i = text.find(marker)? + marker.len();
    let id: String = text[i..]
        .chars()
        .take_while(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_' || *ch == '.')
        .collect();
    (!id.is_empty()).then_some(id)
}

/// One form part: name, optional (filename, content type), bytes.
type Part<'a> = (&'a str, Option<(&'a str, &'a str)>, &'a [u8]);

/// A multipart/form-data body (reqwest's multipart feature is not built in).
fn multipart(parts: &[Part]) -> (String, Vec<u8>) {
    let boundary = format!("sophia-{}", uuid::Uuid::new_v4().simple());
    let mut body = Vec::new();
    for (name, file, data) in parts {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        match file {
            Some((filename, ctype)) => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\nContent-Type: {ctype}\r\n\r\n").as_bytes(),
            ),
            None => body.extend_from_slice(
                format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n").as_bytes(),
            ),
        }
        body.extend_from_slice(data);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    (format!("multipart/form-data; boundary={boundary}"), body)
}

/// What `import` rebuilds from an export.
#[derive(Debug, Default)]
pub struct Plan {
    pub title: Option<String>,
    pub documents: Vec<Doc>,
    /// The graph's own RDF (`…:user:rdf`) as N-Triples lines.
    pub user_rdf: Vec<String>,
    /// Quads in named graphs that are neither the projections nor user:rdf.
    pub other_quads: usize,
}

#[derive(Debug)]
pub struct Doc {
    pub id: String,
    pub title: String,
    pub xml: String,
}

const NS: &str = "https://mnemosyne.local/ns#";
const DC_TITLE: &str = "http://purl.org/dc/terms/title";

/// Read an export's quads: per document (from its projection graph) the
/// `tiptapXml` the engine projected, its title (from the workspace
/// projection), and the graph's own RDF.
pub fn rebuild_plan(quads: &[super::trig::Quad], source: Option<&str>) -> anyhow::Result<Plan> {
    let src = source.ok_or_else(|| anyhow!("the export names no source graph"))?;
    let base = format!("urn:mnemosyne:local:graph:{src}:");
    let doc_subject = "urn:mnemosyne:local:document:";
    let mut plan = Plan::default();
    let mut titles = std::collections::BTreeMap::new();
    let mut xml = std::collections::BTreeMap::new();
    for q in quads {
        let g = q.graph.as_ref().and_then(|g| g.iri()).unwrap_or("");
        let Some(local) = g.strip_prefix(&base) else {
            plan.other_quads += 1;
            continue;
        };
        if local == "user:rdf" {
            plan.user_rdf
                .push(format!("{} {} {} .", q.s.nt(), q.p.nt(), q.o.nt()));
        } else if local == "projection:graph" {
            if q.p.iri() == Some(DC_TITLE) {
                plan.title = q.o.lexical().map(str::to_string);
            }
        } else if local == "projection:workspace" {
            if let (Some(s), Some(DC_TITLE)) = (q.s.iri(), q.p.iri()) {
                if let (Some(id), Some(t)) = (s.strip_prefix(doc_subject), q.o.lexical()) {
                    titles.insert(id.to_string(), t.to_string());
                }
            }
        } else if let Some(id) = local.strip_prefix("projection:document:") {
            if q.p.iri() == Some(&format!("{NS}tiptapXml"))
                && q.s.iri() == Some(&format!("{doc_subject}{id}"))
            {
                if let Some(x) = q.o.lexical() {
                    xml.insert(id.to_string(), x.to_string());
                }
            }
        } else if !local.starts_with("projection:") {
            plan.other_quads += 1;
        }
    }
    for (id, x) in xml {
        let title = titles.get(&id).cloned().unwrap_or_else(|| id.clone());
        plan.documents.push(Doc { id, title, xml: x });
    }
    Ok(plan)
}

pub async fn import(a: &GraphImportArgs) -> anyhow::Result<Outcome> {
    let bytes = std::fs::read(&a.file).with_context(|| format!("reading {}", a.file.display()))?;
    let gzip = bytes.starts_with(&[0x1f, 0x8b]);
    let graph = match &a.as_graph {
        Some(g) => g.clone(),
        None => graph_id_in(&bytes, gzip)
            .ok_or_else(|| anyhow!("{} names no graph id; pass --as <graph>", a.file.display()))?,
    };
    let c = reach(&a.door).await?;
    if !(c.local || !c.grammar()) {
        return Err(Coded::new(
            EXIT_NOT_OFFERED,
            format!(
                "the door {} offers no graph import (v0 imports only into this machine's engine or a door without the grammar)",
                c.door.name
            ),
        )
        .into());
    }
    let existing = c.list_graphs().await?;
    if existing.iter().any(|g| g["graphId"] == json!(graph)) {
        bail!(
            "the graph {graph:?} already exists at {}; import never overwrites (choose another id with --as)",
            c.door.name
        );
    }
    let client = c.http_client(Duration::from_secs(600))?;
    let filename = a
        .file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "graph".into());
    let mut out = json!({
        "door": c.door.name,
        "graph": graph,
        "file": a.file.display().to_string(),
        "bytes": bytes.len(),
        "sha256": hex(&Sha256::digest(&bytes)),
        "v0": "the engine's own import routes; not the planned checkpoint format",
    });
    if gzip {
        let url = format!("{}/graphs/import", c.base);
        let (ctype, body) = multipart(&[
            ("file", Some((&filename, "application/gzip")), &bytes),
            ("newGraphId", None, graph.as_bytes()),
        ]);
        let resp = client
            .post(&url)
            .bearer_auth(c.token())
            .header("content-type", ctype)
            .body(body)
            .send()
            .await
            .with_context(|| format!("POST {url}"))?;
        let job = check(resp, "graph import").await?;
        if let Err(e) = wait_job(&c, &c.base, &job, "graph import").await {
            let now = c.list_graphs().await.unwrap_or_default();
            let left = now.iter().any(|g| g["graphId"] == json!(graph));
            bail!(
                "{e:#}{}",
                if left {
                    format!(" (the graph {graph:?} now exists: the engine committed part of the archive)")
                } else {
                    String::new()
                }
            );
        }
        out["via"] = json!("POST /graphs/import (archive)");
    } else {
        // The engine's own export: its import routes refuse it (the dump
        // names the engine's projection graphs), so the pieces go back
        // through the engine's own tools instead.
        let text =
            std::str::from_utf8(&bytes).context("the file is neither a .tar.gz nor text RDF")?;
        let quads = super::trig::parse(text).context("reading the export")?;
        let plan = rebuild_plan(&quads, graph_id_in(&bytes, false).as_deref())?;
        let mcp = c.direct()?;
        let title = plan.title.clone().unwrap_or_else(|| graph.clone());
        let created = mcp
            .call_tool(
                json!({"name": "create_graph", "arguments": {"graph_id": graph, "title": title}}),
            )
            .await
            .context("creating the graph for the import")?;
        if created["isError"] == json!(true) {
            bail!("creating the graph for the import failed: {created}");
        }
        let result = async {
            for d in &plan.documents {
                let r = mcp
                    .call_tool(json!({"name": "write_document", "arguments": {
                        "graph_id": graph, "document_id": d.id, "title": d.title,
                        "content": d.xml, "format": "xml"}}))
                    .await
                    .with_context(|| format!("writing the document {}", d.id))?;
                if r["isError"] == json!(true) {
                    bail!("writing the document {} failed: {r}", d.id);
                }
            }
            if !plan.user_rdf.is_empty() {
                let r = mcp
                    .call_tool(json!({"name": "rdf_load", "arguments": {
                        "graphId": graph, "format": "turtle", "data": plan.user_rdf.join("\n")}}))
                    .await
                    .context("loading the graph's own RDF")?;
                if r["isError"] == json!(true) {
                    bail!("loading the graph's own RDF failed: {r}");
                }
            }
            Ok(())
        }
        .await;
        if let Err(e) = result {
            // Leave nothing half-made: the graph was created for this import.
            let _ = client
                .delete(format!("{}/graphs/{}", c.base, doors::segment(&graph)))
                .bearer_auth(c.token())
                .send()
                .await;
            bail!("{e:#} (the graph {graph:?} made for the import was removed)");
        }
        out["via"] = json!("create_graph, then write_document (format xml) per document and rdf_load for the graph's own RDF");
        out["documents"] = json!(plan
            .documents
            .iter()
            .map(|d| d.id.clone())
            .collect::<Vec<_>>());
        out["rdfTriples"] = json!(plan.user_rdf.len());
        out["notCarried"] = json!({
            "otherNamedGraphQuads": plan.other_quads,
            "note": "the engine's projection graphs are rebuilt by the engine from the documents, not loaded; document history, restore points, artifacts, comments, timestamps and workspace order are not in the export"
        });
    }
    Ok(Outcome::ok(
        out,
        format!(
            "Imported {} as the graph {graph} at {} (v0: the engine's own import).",
            a.file.display(),
            c.door.name
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_ids_come_from_the_file() {
        let trig = b"<urn:mnemosyne:local:graph:trip:projection:seed> {\n}";
        assert_eq!(graph_id_in(trig, false).as_deref(), Some("trip"));
        assert_eq!(graph_id_in(b"@prefix ex: <http://e/> .", false), None);
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::default(),
        ));
        let m =
            br#"{"version":1,"format":"mnemosyne-graph-export","source_graph_id":"onboarding-v2"}"#;
        let mut h = tar::Header::new_gnu();
        h.set_size(m.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, "manifest.json", &m[..]).unwrap();
        let gz = tar.into_inner().unwrap().finish().unwrap();
        assert_eq!(graph_id_in(&gz, true).as_deref(), Some("onboarding-v2"));
    }

    #[test]
    fn job_links_hang_from_the_route_prefix() {
        assert_eq!(prefix_of("http://h:1/graphs/g/export"), "http://h:1");
        assert_eq!(
            prefix_of("https://h/o/user%3Aa/g/g/graphs/g/export"),
            "https://h/o/user%3Aa/g/g"
        );
    }

    #[test]
    fn multipart_bodies_frame_each_part() {
        let (ct, body) = multipart(&[
            ("file", Some(("a.trig", "application/trig")), b"DATA"),
            ("format", None, b"x"),
        ]);
        let b = String::from_utf8(body).unwrap();
        let boundary = ct.split("boundary=").nth(1).unwrap();
        assert!(b.starts_with(&format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.trig\""
        )));
        assert!(b.contains("\r\n\r\nDATA\r\n"));
        assert!(b.ends_with(&format!("--{boundary}--\r\n")));
    }
}
