//! `sophia find` and `sophia query`.
//!
//! `find <text>` is the engine's `search_blocks` over document text, mode
//! `lexical` by default (no embedding service needed). `--semantic` asks for
//! mode `hybrid`, which adds the engine's prepared semantic index when the
//! embedding service has built one; the output says whether it was used.
//!
//! `query` passes the SPARQL to the engine's `sparql_query` as given,
//! unwrapped and unrewritten. The engine keeps each graph's data in named
//! graphs, so a pattern outside `GRAPH ?g { ... }` matches nothing; when a
//! SELECT returns no rows and the query has no GRAPH clause, a one-line
//! hint goes to stderr.

use anyhow::Context;
use serde_json::{json, Value};

use super::doors;
use super::{FindArgs, Outcome, QueryArgs};

async fn target(g: &super::GraphArgs) -> anyhow::Result<(doors::Connected, doors::GraphTarget)> {
    let home = g.door.common.resolved()?;
    let dir = doors::config_dir_for_process()?;
    let d = doors::resolve(g.door.door.as_deref(), &sophia_home::process_env, &dir)?;
    let c = doors::connect(d, &g.door.engine, &home.dir).await?;
    let graph = doors::choose_graph(&c, g.graph.as_deref()).await?;
    let t = c.target(&graph).await?;
    Ok((c, t))
}

pub async fn find(a: &FindArgs) -> anyhow::Result<Outcome> {
    let (c, t) = target(&a.graph).await?;
    let mode = if a.semantic { "hybrid" } else { "lexical" };
    let r = t
        .call(
            "search_blocks",
            json!({"query": a.text, "mode": mode, "limit": a.limit}),
        )
        .await?;
    let sc = &r["structuredContent"];
    let hits: Vec<Value> = sc["results"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .iter()
        .map(|h| {
            json!({
                "documentId": h["documentId"],
                "title": h["documentTitle"],
                "blockId": h["blockId"],
                "text": h["content"],
                "score": h["score"],
                "matchedBy": h["matchSource"],
            })
        })
        .collect();
    let semantic_used = hits.iter().any(|h| {
        h["matchedBy"]
            .as_str()
            .is_some_and(|m| m.contains("semantic"))
    });
    let semantic_note = match (a.semantic, sc["semanticError"].as_str()) {
        (false, _) => "lexical only (pass --semantic to add the semantic index)".to_string(),
        (true, Some(e)) => format!("semantic index unavailable: {e}; lexical hits only"),
        (true, None) if semantic_used => "lexical and semantic".to_string(),
        (true, None) => "lexical; the semantic index added no hits".to_string(),
    };
    let mut text = hits
        .iter()
        .map(|h| {
            format!(
                "{}  {}: {}",
                h["documentId"].as_str().unwrap_or("?"),
                h["title"].as_str().unwrap_or(""),
                h["text"].as_str().unwrap_or("").replace('\n', " ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if hits.is_empty() {
        text = format!("No matches for {:?} in {}.", a.text, t.graph);
    }
    eprintln!("({semantic_note})");
    Ok(Outcome::ok(
        json!({"door": c.door.name, "graph": t.graph, "query": a.text, "mode": mode,
               "semantic": semantic_note, "hits": hits}),
        text,
    ))
}

/// Does the query name a GRAPH (case-insensitively, as a keyword)?
pub fn has_graph_clause(q: &str) -> bool {
    let upper = q.to_ascii_uppercase();
    upper.match_indices("GRAPH").any(|(i, _)| {
        let before = upper[..i].chars().last();
        let after = upper[i + 5..].chars().next();
        !before.is_some_and(|c| c.is_ascii_alphanumeric() || "_:?$".contains(c))
            && !after.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// A term as the engine prints it, shortened for a table.
fn cell(v: &Value) -> String {
    // A W3C JSON binding: {"type": "uri"|"literal"|"bnode"|"triple", "value": ...}
    if let Some(value) = v["value"].as_str() {
        return match v["type"].as_str() {
            Some("uri") => format!("<{value}>"),
            Some("bnode") => format!("_:{value}"),
            _ => value.to_string(),
        };
    }
    let s = match v {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    // "3"^^<http://www.w3.org/2001/XMLSchema#integer> -> 3
    if let Some(rest) = s.strip_prefix('"') {
        if let Some(end) = rest.rfind('"') {
            let tail = &rest[end + 1..];
            if tail.is_empty() || tail.starts_with("^^") || tail.starts_with('@') {
                return rest[..end].to_string();
            }
        }
    }
    s
}

pub async fn query(a: &QueryArgs) -> anyhow::Result<Outcome> {
    let q = match (&a.sparql, &a.file) {
        (_, Some(f)) => {
            std::fs::read_to_string(f).with_context(|| format!("reading {}", f.display()))?
        }
        (Some(q), None) => q.clone(),
        (None, None) => {
            return Err(
                super::Coded::new(2, "give the SPARQL as an argument or with --file").into(),
            )
        }
    };
    let (_, t) = target(&a.graph).await?;
    let r = t.call("sparql_query", json!({"query": q})).await?;
    let sc = r["structuredContent"].clone();
    let vars: Vec<String> = sc["head"]["vars"]
        .as_array()
        .map(|v| {
            v.iter()
                .filter_map(|x| x.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let rows = sc["results"]["bindings"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let select = sc["resultType"] == "solutions";
    if select && rows.is_empty() && !has_graph_clause(&q) {
        eprintln!("hint: no rows, and the query has no GRAPH clause; this engine keeps a graph's data in named graphs, so wrap the pattern in GRAPH ?g {{ ... }}");
    }
    let text = if select {
        let mut table: Vec<Vec<String>> = vec![vars.clone()];
        for row in &rows {
            table.push(vars.iter().map(|v| cell(&row[v])).collect());
        }
        let widths: Vec<usize> = (0..vars.len())
            .map(|i| {
                table
                    .iter()
                    .map(|r| r[i].chars().count())
                    .max()
                    .unwrap_or(0)
                    .min(60)
            })
            .collect();
        let mut lines: Vec<String> = table
            .iter()
            .map(|r| {
                r.iter()
                    .zip(&widths)
                    .map(|(c, w)| format!("{c:<w$}", w = *w))
                    .collect::<Vec<_>>()
                    .join("  ")
                    .trim_end()
                    .to_string()
            })
            .collect();
        lines.insert(
            1,
            widths
                .iter()
                .map(|w| "-".repeat(*w))
                .collect::<Vec<_>>()
                .join("  "),
        );
        lines.push(format!(
            "({} row{})",
            rows.len(),
            if rows.len() == 1 { "" } else { "s" }
        ));
        lines.join("\n")
    } else if let Some(b) = sc["boolean"].as_bool() {
        b.to_string()
    } else {
        sc["graph"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| sc.to_string())
    };
    // --json is the engine's own answer, untouched.
    Ok(Outcome::ok(sc, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graph_clauses_are_seen_as_keywords_only() {
        assert!(has_graph_clause("SELECT * WHERE { GRAPH ?g { ?s ?p ?o } }"));
        assert!(has_graph_clause(
            "select * where { graph <urn:x> { ?s ?p ?o } }"
        ));
        assert!(!has_graph_clause("SELECT * WHERE { ?s ?p ?o }"));
        assert!(!has_graph_clause("SELECT * WHERE { ?s ex:graphName ?o }"));
        assert!(!has_graph_clause("SELECT ?graph WHERE { ?s ?p ?graph }"));
    }

    #[test]
    fn cells_drop_the_datatype_for_display() {
        assert_eq!(
            cell(&json!("\"3\"^^<http://www.w3.org/2001/XMLSchema#integer>")),
            "3"
        );
        assert_eq!(cell(&json!("\"hi\"@en")), "hi");
        assert_eq!(cell(&json!("<http://e/a>")), "<http://e/a>");
        assert_eq!(
            cell(&json!({"type":"uri","value":"http://e/a"})),
            "<http://e/a>"
        );
        assert_eq!(
            cell(
                &json!({"type":"literal","value":"3","datatype":"http://www.w3.org/2001/XMLSchema#integer"})
            ),
            "3"
        );
        assert_eq!(cell(&json!({"type":"bnode","value":"b0"})), "_:b0");
    }
}
