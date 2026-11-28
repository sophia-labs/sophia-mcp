//! Is the process a record names really this home's engine?
//!
//! A record's pid can be reused after the engine dies, and its port can be
//! taken by another program, so `down` (and `doctor`) ask the engine itself:
//!
//! 1. the pid is alive;
//! 2. the port answers `GET /health` with a 2xx;
//! 3. with the home's owner key, `GET /manifest` answers, and reports the
//!    same `startedAt` and port as the record: the server on that port wrote
//!    this record, so the record's pid is its pid. A server that rejects the
//!    key is not serving this home.
//! 4. on Linux, as an extra veto, the pid must hold `<home>/.lock`; with no
//!    owner key to ask, holding the lock is what confirms it.
//!
//! `engineVersion`, where the record has one, is reported but cannot be
//! compared: these engines serve no version over HTTP.

use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use sophia_home::Record;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Identity {
    /// It is this home's engine; how we know.
    Confirmed(String),
    /// It is not (or no longer) this home's engine; why.
    NotEngine(String),
    /// Cannot tell; why.
    Unknown(String),
}

impl Identity {
    pub fn reason(&self) -> &str {
        match self {
            Identity::Confirmed(r) | Identity::NotEngine(r) | Identity::Unknown(r) => r,
        }
    }
}

pub async fn verify(home: &Path, record: &Record) -> Identity {
    let lock = record
        .pid
        .and_then(|pid| sophia_home::holds_lock(pid, home));
    let key = sophia_home::read_owner_key(home).ok().flatten();
    verify_with(record, lock, key.as_deref()).await
}

/// [`verify`] with the lock answer and the owner key passed in.
pub async fn verify_with(record: &Record, lock: Option<bool>, key: Option<&str>) -> Identity {
    let Some(pid) = record.pid else {
        return Identity::NotEngine("the record names no pid".into());
    };
    if !sophia_home::pid_alive(pid) {
        return Identity::NotEngine(format!("pid {pid} is not running"));
    }
    let base = format!("http://127.0.0.1:{}", record.port);
    let client = match reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
    {
        Ok(c) => c,
        Err(e) => return Identity::Unknown(format!("no HTTP client: {e}")),
    };
    match client.get(format!("{base}/health")).send().await {
        Ok(r) if r.status().is_success() => {}
        Ok(r) => {
            return Identity::NotEngine(format!(
                "port {} answers /health with HTTP {}",
                record.port,
                r.status()
            ))
        }
        Err(_) => {
            return Identity::NotEngine(format!("port {} does not answer /health", record.port))
        }
    }
    if lock == Some(false) {
        return Identity::NotEngine(format!("pid {pid} does not hold the home's .lock"));
    }
    let version = record
        .engine_version
        .as_deref()
        .map(|v| format!(" (engine {v})"))
        .unwrap_or_default();
    let Some(key) = key else {
        return if lock == Some(true) {
            Identity::Confirmed(format!("pid {pid} holds the home's .lock{version}"))
        } else {
            Identity::Unknown("no owner key to ask the engine with".into())
        };
    };
    let resp = client
        .get(format!("{base}/manifest"))
        .bearer_auth(key)
        .header("Origin", "http://127.0.0.1")
        .send()
        .await;
    let resp = match resp {
        Ok(r) => r,
        Err(e) => return Identity::Unknown(format!("GET /manifest: {e}")),
    };
    let status = resp.status();
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        return Identity::NotEngine(format!(
            "the server on port {} rejects this home's key (HTTP {status})",
            record.port
        ));
    }
    if !status.is_success() {
        return Identity::Unknown(format!("GET /manifest: HTTP {status}"));
    }
    let manifest: Value = match resp.json().await {
        Ok(v) => v,
        Err(e) => return Identity::Unknown(format!("GET /manifest: {e}")),
    };
    compare_manifest(record, &manifest, &version)
}

/// The engine's own manifest against the record.
pub fn compare_manifest(record: &Record, manifest: &Value, version: &str) -> Identity {
    let pid = record.pid.unwrap_or_default();
    let port = manifest.get("port").and_then(Value::as_u64);
    if port != Some(u64::from(record.port)) {
        return Identity::NotEngine(format!(
            "the engine on port {} reports port {port:?}",
            record.port
        ));
    }
    match (
        manifest.get("startedAt").and_then(Value::as_str),
        record.started_at.as_deref(),
    ) {
        (Some(theirs), Some(ours)) if theirs == ours => Identity::Confirmed(format!(
            "the engine on port {} accepts this home's key and reports the record's start time, so pid {pid} is it{version}",
            record.port
        )),
        (Some(theirs), Some(ours)) => Identity::NotEngine(format!(
            "the engine on port {} started at {theirs}, the record says {ours}",
            record.port
        )),
        _ => Identity::Confirmed(format!(
            "the engine on port {} accepts this home's key (no start time to compare){version}",
            record.port
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn rec(port: u16, started: Option<&str>) -> Record {
        Record {
            port,
            pid: Some(1),
            started_at: started.map(str::to_string),
            ..Default::default()
        }
    }

    #[test]
    fn same_start_time_confirms_a_different_one_refutes() {
        let m = json!({"port": 5, "startedAt": "100"});
        assert!(matches!(
            compare_manifest(&rec(5, Some("100")), &m, ""),
            Identity::Confirmed(_)
        ));
        assert!(matches!(
            compare_manifest(&rec(5, Some("99")), &m, ""),
            Identity::NotEngine(_)
        ));
        assert!(matches!(
            compare_manifest(&rec(6, Some("100")), &m, ""),
            Identity::NotEngine(_)
        ));
        assert!(matches!(
            compare_manifest(&rec(5, None), &m, ""),
            Identity::Confirmed(_)
        ));
    }

    #[tokio::test]
    async fn a_dead_pid_or_a_port_without_health_is_not_the_engine() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let dead = child.id();
        child.wait().unwrap();
        let r = Record {
            port: 1,
            pid: Some(dead),
            ..Default::default()
        };
        assert!(matches!(
            verify_with(&r, None, None).await,
            Identity::NotEngine(_)
        ));
        #[cfg(unix)]
        {
            // A live pid (our parent) on a port that answers TCP but not HTTP.
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                for s in l.incoming().flatten() {
                    drop(s);
                }
            });
            let r = Record {
                port,
                pid: Some(std::os::unix::process::parent_id()),
                ..Default::default()
            };
            assert!(matches!(
                verify_with(&r, None, Some("k")).await,
                Identity::NotEngine(_)
            ));
        }
    }
}
