//! `sophia call <tool> '<json arguments>'`: one MCP `tools/call` against the
//! home's engine (attached, or started and left running). A tool error, or a
//! result marked `isError`, exits 1.

use anyhow::{anyhow, Context};
use serde_json::{json, Value};

use super::{CallArgs, Outcome};
use crate::backend::local::LocalGarden;
use crate::backend::Backend;

pub async fn run(a: &CallArgs) -> anyhow::Result<Outcome> {
    let arguments = parse_arguments(a.arguments.as_deref())?;
    let home = a.common.resolved()?;
    let local = LocalGarden::start(a.engine.options(home.dir.clone()))
        .await
        .context("reaching the engine")?;
    let result = local
        .call_tool(json!({"name": a.tool, "arguments": arguments}))
        .await
        .with_context(|| format!("tool {}", a.tool))?;
    let text = result_text(&result);
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return Ok(Outcome::failed(
            result,
            format!("{} failed: {text}", a.tool),
        ));
    }
    Ok(Outcome::ok(result, text))
}

/// The arguments must be a JSON object; absent means `{}`.
pub fn parse_arguments(raw: Option<&str>) -> anyhow::Result<Value> {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(json!({}));
    };
    let value: Value = serde_json::from_str(raw).context("the arguments are not valid JSON")?;
    if !value.is_object() {
        return Err(anyhow!("the arguments must be a JSON object, like '{{}}'"));
    }
    Ok(value)
}

/// The result's text content, one block per line; else its
/// `structuredContent`; else the whole result.
fn result_text(result: &Value) -> String {
    let texts: Vec<&str> = result
        .get("content")
        .and_then(Value::as_array)
        .map(|blocks| {
            blocks
                .iter()
                .filter_map(|b| b.get("text").and_then(Value::as_str))
                .collect()
        })
        .unwrap_or_default();
    if !texts.is_empty() {
        return texts.join("\n");
    }
    result
        .get("structuredContent")
        .unwrap_or(result)
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_must_be_an_object() {
        assert_eq!(parse_arguments(None).unwrap(), json!({}));
        assert_eq!(parse_arguments(Some("  ")).unwrap(), json!({}));
        assert_eq!(
            parse_arguments(Some(r#"{"a":1}"#)).unwrap(),
            json!({"a": 1})
        );
        assert!(parse_arguments(Some("[1]")).is_err());
        assert!(parse_arguments(Some("{nope")).is_err());
    }

    #[test]
    fn text_prefers_text_blocks() {
        let r = json!({"content": [{"type": "text", "text": "a"}, {"type": "text", "text": "b"}],
                       "structuredContent": {"x": 1}});
        assert_eq!(result_text(&r), "a\nb");
        assert_eq!(
            result_text(&json!({"structuredContent": {"x": 1}})),
            r#"{"x":1}"#
        );
    }
}
