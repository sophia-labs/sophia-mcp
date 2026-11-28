//! The `sophia` binary. The engine-backed lifecycle test needs a prebuilt
//! `gardend` with the `serve` verb in SOPHIA_TEST_GARDEND and is skipped
//! without it; the others need no engine. Every test uses its own temporary
//! HOME (so the home resolves to `<tmp>/sophia`) and explicit free ports.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{json, Value};

fn gardend(test: &str) -> Option<PathBuf> {
    match std::env::var_os("SOPHIA_TEST_GARDEND").filter(|v| !v.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            let _ = writeln!(
                std::io::stderr(),
                "SKIPPED {test}: set SOPHIA_TEST_GARDEND to a prebuilt gardend binary to run it"
            );
            None
        }
    }
}

fn free_port() -> u16 {
    loop {
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        if port != 7674 {
            return port;
        }
    }
}

/// A temporary user HOME; the Sophia home is `<HOME>/sophia`. On drop, the
/// engine named by a live record there (if it holds the home's lock) is
/// stopped, and the directory removed.
struct UserHome(PathBuf);

impl UserHome {
    fn new(tag: &str) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "sophia-cli-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        UserHome(dir)
    }

    fn sophia_home(&self) -> PathBuf {
        self.0.join("sophia")
    }

    fn sophia(&self, args: &[&str]) -> Output {
        let out = Command::new(env!("CARGO_BIN_EXE_sophia"))
            .args(args)
            .env("HOME", &self.0)
            .env("SOPHIA_MCP_NO_UPDATE_CHECK", "1")
            .env("NO_COLOR", "1")
            .env_remove("XDG_DATA_HOME")
            .env_remove("SOPHIA_HOME")
            .env_remove("SOPHIA_DOOR")
            .env_remove("SOPHIA_TOKEN")
            .env_remove("SOPHIA_MCP_PROFILE_DIR")
            .env_remove("SOPHIA_MCP_BACKEND")
            .env_remove("SOPHIA_MCP_TOKEN")
            .env_remove("SOPHIA_MCP_GARDEN_BIN")
            .env_remove("SOPHIA_MCP_LOCAL_PORT")
            .env_remove("GARDEN_PROFILE_DIR")
            .env_remove("GARDEN_LOOPBACK_TOKEN")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        out
    }

    fn json(&self, args: &[&str]) -> (i32, Value) {
        let out = self.sophia(args);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let value = serde_json::from_str(stdout.trim()).unwrap_or_else(|e| {
            panic!(
                "{args:?}: stdout is not JSON ({e}): {stdout}\nstderr: {}",
                String::from_utf8_lossy(&out.stderr)
            )
        });
        (out.status.code().unwrap_or(-1), value)
    }
}

impl Drop for UserHome {
    fn drop(&mut self) {
        let home = self.sophia_home();
        if let Some(pid) = sophia_home::live_record(&home).and_then(|r| r.pid) {
            if sophia_home::holds_lock(pid, &home) == Some(true) {
                unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
                for _ in 0..200 {
                    if !sophia_home::pid_alive(pid) {
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn usage_errors_exit_2() {
    let u = UserHome::new("usage");
    assert_eq!(u.sophia(&["frobnicate"]).status.code(), Some(2));
    assert_eq!(u.sophia(&["call"]).status.code(), Some(2));
    assert_eq!(u.sophia(&["--help"]).status.code(), Some(0));
}

#[test]
fn home_and_status_without_an_engine() {
    let u = UserHome::new("home");
    let (code, home) = u.json(&["home", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(home["rule"], "default:~/sophia");
    assert_eq!(home["home"], json!(u.sophia_home().display().to_string()));
    let (code, status) = u.json(&["status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(status["live"], false);
    assert_eq!(status["record"], "none");
    assert!(!u.sophia_home().exists(), "status must create nothing");
    let (code, down) = u.json(&["down", "--json"]);
    assert_eq!((code, &down["wasRunning"]), (0, &json!(false)));
}

#[test]
fn doctor_reports_a_missing_gardend_as_an_error() {
    let u = UserHome::new("doctor");
    let out = Command::new(env!("CARGO_BIN_EXE_sophia"))
        .args(["doctor", "--json", "--garden-bin", "/nonexistent/gardend"])
        .env("HOME", &u.0)
        .env("PATH", "/nonexistent")
        .env_remove("XDG_DATA_HOME")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let codes: Vec<&str> = v["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["code"].as_str().unwrap())
        .collect();
    assert!(codes.contains(&"no-gardend"), "{v}");
    // With PATH emptied, Node cannot be found either: a warning only.
    assert!(codes.contains(&"no-node"), "{v}");
}

/// `down` signals only a process that holds the home's lock. Here the record
/// is live (this test process, a port it listens on) but no lock is held, so
/// `down` refuses, and this process is still here to see it.
#[test]
fn down_never_signals_a_process_that_does_not_hold_the_home() {
    let u = UserHome::new("down-refuses");
    let home = u.sophia_home();
    std::fs::create_dir_all(&home).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // A live pid that is not the `sophia` process itself: this test. Had
    // `down` signalled it, this test would not get to its asserts.
    let pid = std::process::id();
    std::fs::write(
        home.join(sophia_home::RECORD_FILE),
        format!(r#"{{"port":{port},"pid":{pid}}}"#),
    )
    .unwrap();
    let (code, v) = u.json(&["down", "--json"]);
    assert_eq!(code, 1, "{v}");
    assert_eq!(
        (&v["wasRunning"], &v["stopped"]),
        (&json!(true), &json!(false))
    );
    drop(listener);
    // Remove the fake record so Drop does not consider it.
    std::fs::remove_file(home.join(sophia_home::RECORD_FILE)).unwrap();
}

#[test]
fn up_status_call_up_down_against_a_real_engine() {
    let Some(bin) = gardend("up_status_call_up_down_against_a_real_engine") else {
        return;
    };
    let bin = bin.display().to_string();
    let u = UserHome::new("lifecycle");
    let port = free_port();
    let port_s = port.to_string();
    let engine = [
        "--garden-bin",
        bin.as_str(),
        "--local-port",
        port_s.as_str(),
    ];
    let with = |verb: &[&str]| -> Vec<String> {
        verb.iter()
            .chain(engine.iter())
            .map(|s| s.to_string())
            .collect()
    };
    let run = |args: Vec<String>| {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        u.json(&refs)
    };

    let (code, up) = run(with(&["up", "--json"]));
    assert_eq!(code, 0, "{up}");
    assert_eq!(up["started"], true);
    assert_eq!(up["engine"]["port"], port);
    let pid = up["engine"]["pid"].as_u64().unwrap();
    assert!(up["url"]
        .as_str()
        .unwrap()
        .starts_with(&format!("http://127.0.0.1:{port}/#key=")));

    let (code, st) = u.json(&["status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(
        (st["live"].clone(), st["graphs"].clone()),
        (json!(true), json!(0))
    );
    assert_eq!(st["engine"]["pid"], pid);

    let (code, created) = run(with(&[
        "call",
        "create_graph",
        r#"{"graph_id":"lifecycle","title":"Lifecycle"}"#,
        "--json",
    ]));
    assert_eq!(code, 0, "{created}");
    let (code, listed) = run(with(&["call", "list_graphs", "{}", "--json"]));
    assert_eq!(code, 0);
    assert_eq!(listed["structuredContent"]["count"], 1, "{listed}");

    // A tool error exits 1.
    let out = u.sophia(&["call", "no_such_tool", "{}"]);
    assert_eq!(out.status.code(), Some(1));
    // Arguments that are not a JSON object exit 1, before any call.
    assert_eq!(
        u.sophia(&["call", "list_graphs", "[1]"]).status.code(),
        Some(1)
    );

    // A second `up` attaches to the same engine, whatever port it is given.
    let (code, again) = u.json(&[
        "up",
        "--json",
        "--garden-bin",
        &bin,
        "--local-port",
        &free_port().to_string(),
    ]);
    assert_eq!(code, 0);
    assert_eq!(again["started"], false);
    assert_eq!(again["engine"]["pid"], pid);

    let text = stdout(&u.sophia(&["status"]));
    assert!(text.contains("graphs  1"), "{text}");

    let (code, down) = u.json(&["down", "--json"]);
    assert_eq!(code, 0, "{down}");
    assert_eq!(down["stopped"], true);
    assert!(!sophia_home::pid_alive(pid as u32));
    let (code, st) = u.json(&["status", "--json"]);
    assert_eq!(code, 0);
    assert_eq!(st["live"], false);
}
