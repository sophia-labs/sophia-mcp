//! `sophia logs`: the tail of the log a detached engine for this home writes
//! (stdout and stderr of the `gardend serve` sophia started). The log lives
//! under sophia's data directory (`<data dir>/sophia-cli/logs/`), never in
//! the home. Anything that looks like a key is masked before printing.

use std::io::{Read, Seek, SeekFrom};

use serde_json::json;

use super::{home_json, LogsArgs, Outcome};

/// At most this much of the end of the file is read.
const TAIL_BYTES: u64 = 1 << 20;

pub fn run(a: &LogsArgs) -> anyhow::Result<Outcome> {
    let home = a.common.resolved()?;
    let data = crate::cli_state::data_dir_for_process()
        .ok_or_else(|| anyhow::anyhow!("HOME is not set; no data directory"))?;
    let path = crate::cli_state::log_path(&data, &home.dir);
    let mut out = home_json(&home);
    out["log"] = json!(path.display().to_string());
    let Ok(mut f) = std::fs::File::open(&path) else {
        out["lines"] = json!([]);
        return Ok(Outcome::ok(
            out,
            format!(
                "No engine log yet for {} (sophia writes {} when it starts the engine).",
                home.dir.display(),
                path.display()
            ),
        ));
    };
    let len = f.metadata()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))?;
    let mut raw = Vec::new();
    f.read_to_end(&mut raw)?;
    let text = String::from_utf8_lossy(&raw);
    let all: Vec<&str> = text.lines().collect();
    let lines: Vec<String> = all[all.len().saturating_sub(a.lines)..]
        .iter()
        .map(|l| mask_keys(l))
        .collect();
    out["lines"] = json!(lines);
    Ok(Outcome::ok(out, lines.join("\n")))
}

/// Mask `#key=...`, `sophia-key-...` and `sophia-lb-...` secrets.
pub fn mask_keys(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    loop {
        let next = ["#key=", "sophia-key-", "sophia-lb-"]
            .iter()
            .filter_map(|m| rest.find(m).map(|i| (i, *m)))
            .min();
        let Some((i, marker)) = next else {
            out.push_str(rest);
            return out;
        };
        out.push_str(&rest[..i + marker.len()]);
        let tail = &rest[i + marker.len()..];
        let secret = tail
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-' || c == '_'))
            .unwrap_or(tail.len());
        if secret > 0 {
            out.push('…');
        }
        rest = &tail[secret..];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_masked() {
        assert_eq!(
            mask_keys("Open: http://127.0.0.1:5/#key=sophia-key-abc123 done"),
            "Open: http://127.0.0.1:5/#key=… done"
        );
        assert_eq!(
            mask_keys("token sophia-lb-9f8e, ok"),
            "token sophia-lb-…, ok"
        );
        assert_eq!(mask_keys("nothing here"), "nothing here");
    }
}
