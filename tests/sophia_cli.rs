//! The `sophia` binary. The engine-backed lifecycle test needs a prebuilt
//! `gardend` with the `serve` verb in SOPHIA_TEST_GARDEND and is skipped
//! without it; the others need no engine. Every test uses its own temporary
//! HOME (so the home resolves to `<tmp>/sophia`) and explicit free ports.
#![cfg(target_os = "linux")]

use std::io::Write;
use std::path::{Path, PathBuf};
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
        self.cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }

    /// `program` with this HOME and every Sophia variable cleared.
    fn cmd(&self, program: &str) -> Command {
        let mut c = Command::new(program);
        c.env("HOME", &self.0)
            .env("SOPHIA_MCP_NO_UPDATE_CHECK", "1")
            .env("NO_COLOR", "1")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .env_remove("SOPHIA_HOME")
            .env_remove("SOPHIA_DOOR")
            .env_remove("SOPHIA_TOKEN")
            .env_remove("SOPHIA_MCP_PROFILE_DIR")
            .env_remove("SOPHIA_MCP_BACKEND")
            .env_remove("SOPHIA_MCP_TOKEN")
            .env_remove("SOPHIA_MCP_GARDEN_BIN")
            .env_remove("SOPHIA_MCP_LOCAL_PORT")
            .env_remove("GARDEN_PROFILE_DIR")
            .env_remove("GARDEN_LOOPBACK_TOKEN");
        c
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

/// Findings are the verb's result: in text mode they go to stdout, with exit
/// 1, and nothing to stderr (piped, as a script reads them).
#[test]
fn doctor_findings_go_to_stdout_with_exit_1() {
    let u = UserHome::new("doctor-stdout");
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["doctor", "--garden-bin", "/nonexistent/gardend"])
        .env("PATH", "/nonexistent")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("error:"), "stdout: {stdout:?}");
    assert!(
        out.stderr.is_empty(),
        "stderr: {:?}",
        String::from_utf8_lossy(&out.stderr)
    );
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
    // Not a terminal: the link comes without its key.
    assert_eq!(up["url"], json!(format!("http://127.0.0.1:{port}/")));
    assert_eq!(up["keyWithheld"], true);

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

fn engine_args(bin: &str, port: u16) -> Vec<String> {
    vec![
        "--garden-bin".into(),
        bin.into(),
        "--local-port".into(),
        port.to_string(),
    ]
}

fn run_json(u: &UserHome, verb: &[&str], extra: &[String]) -> (i32, Value) {
    let mut args: Vec<&str> = verb.to_vec();
    args.extend(extra.iter().map(String::as_str));
    u.json(&args)
}

#[test]
fn take_home_archive_round_trip_through_a_real_engine() {
    let Some(bin) = gardend("take_home_archive_round_trip_through_a_real_engine") else {
        return;
    };
    let bin = bin.display().to_string();
    // 1. A real profile: a graph with one document, then a clean stop.
    let src = UserHome::new("takehome-src");
    let e = engine_args(&bin, free_port());
    assert_eq!(run_json(&src, &["up", "--json"], &e).0, 0);
    let (code, v) = run_json(
        &src,
        &[
            "call",
            "create_graph",
            r#"{"graph_id":"takehome","title":"Take home"}"#,
            "--json",
        ],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    let (code, v) = run_json(
        &src,
        &[
            "call",
            "write_document",
            r#"{"graph_id":"takehome","document_id":"note-1","title":"Note","content":"The marker is PELICAN-42.","format":"markdown","await_durable":true}"#,
            "--json",
        ],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    let (code, v) = src.json(&["down", "--json"]);
    assert_eq!((code, &v["stopped"]), (0, &json!(true)), "{v}");

    // 2. The take-home archive: README.md and graphs/, nothing else.
    let tar_path = src.0.join("garden.tar");
    {
        let mut b = tar::Builder::new(std::fs::File::create(&tar_path).unwrap());
        let readme = b"A garden to take home.\n";
        let mut h = tar::Header::new_gnu();
        h.set_size(readme.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        b.append_data(&mut h, "README.md", &readme[..]).unwrap();
        b.append_dir_all("graphs", src.sophia_home().join("graphs"))
            .unwrap();
        b.finish().unwrap();
    }

    // 3. A fresh home filled from it, then the document read back.
    let dst = UserHome::new("takehome-dst");
    assert!(!dst.sophia_home().exists());
    let tar_s = tar_path.display().to_string();
    let e2 = engine_args(&bin, free_port());
    let (code, up) = run_json(&dst, &["up", "--json", "--from", &tar_s], &e2);
    assert_eq!(code, 0, "{up}");
    assert_eq!(up["unpacked"]["graphs"], json!(["takehome"]));
    assert_eq!(up["started"], true);
    let (code, doc) = run_json(
        &dst,
        &[
            "call",
            "read_document",
            r#"{"graph_id":"takehome","document_id":"note-1","format":"markdown"}"#,
            "--json",
        ],
        &e2,
    );
    assert_eq!(code, 0, "{doc}");
    assert_eq!(
        doc["structuredContent"]["content"],
        "The marker is PELICAN-42."
    );

    // 4. Never over an existing garden.
    let (code, v) = run_json(&dst, &["up", "--json", "--from", &tar_s], &e2);
    assert_eq!(code, 1, "{v}");
    let (code, _) = dst.json(&["down", "--json"]);
    assert_eq!(code, 0);
    let (code, v) = run_json(&dst, &["up", "--json", "--from", &tar_s], &e2);
    assert_eq!(code, 1);
    assert!(
        v["error"].as_str().unwrap().contains("already has graphs/"),
        "{v}"
    );
}

/// Run the `sophia` server entry of a `.mcp.json` exactly as written, ask
/// for `list_graphs`, and return the JSON-RPC response to it.
fn list_graphs_via(u: &UserHome, mcp_json: &Path) -> Value {
    let doc: Value = serde_json::from_slice(&std::fs::read(mcp_json).unwrap()).unwrap();
    let entry = &doc["mcpServers"]["sophia"];
    let mut c = u.cmd(entry["command"].as_str().unwrap());
    for a in entry["args"].as_array().unwrap() {
        c.arg(a.as_str().unwrap());
    }
    for (k, v) in entry["env"].as_object().unwrap() {
        c.env(k, v.as_str().unwrap());
    }
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    {
        let mut stdin = child.stdin.take().unwrap();
        for msg in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"list_graphs","arguments":{}}}),
        ] {
            writeln!(stdin, "{msg}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v["id"] == 2)
        .unwrap_or(Value::Null)
}

#[test]
fn tokens_and_connect_claude_survive_an_engine_restart_on_another_port() {
    let Some(bin) = gardend("tokens_and_connect_claude_survive_an_engine_restart_on_another_port")
    else {
        return;
    };
    let bin = bin.display().to_string();
    let u = UserHome::new("connect");
    let e = engine_args(&bin, free_port());
    assert_eq!(run_json(&u, &["up", "--json"], &e).0, 0);
    let g = vec!["--garden-bin".to_string(), bin.clone()];

    // token new / ls / revoke, and the viewer warning.
    let out = u.sophia(&[
        "token",
        "new",
        "--label",
        "look",
        "--json",
        "--garden-bin",
        &bin,
    ]);
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8_lossy(&out.stderr).contains("mcp.tools.call"));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&v["role"], &v["grant"]),
        (&json!("viewer"), &json!("read-only"))
    );
    let viewer_id = v["record"]["tokenId"].as_str().unwrap().to_string();
    let (code, ls) = run_json(&u, &["token", "ls", "--json"], &g);
    assert_eq!(code, 0);
    assert!(!ls.to_string().contains("sophia-lb-"), "ls shows no secret");
    assert_eq!(ls["tokens"][0]["tokenId"], json!(viewer_id));
    let (code, _) = run_json(&u, &["token", "revoke", &viewer_id, "--json"], &g);
    assert_eq!(code, 0);
    let (_, ls) = run_json(&u, &["token", "ls", "--json"], &g);
    assert_eq!(ls["tokens"][0]["active"], false);

    // connect claude: writes .mcp.json, keeps other servers, owner-only.
    let proj = u.0.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let mcp = proj.join(".mcp.json");
    std::fs::write(&mcp, r#"{"mcpServers":{"other":{"command":"x"}}}"#).unwrap();
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["connect", "claude", "--json", "--garden-bin", &bin])
        .current_dir(&proj)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("sophia-lb-"),
        "--json never repeats the token: {stdout}"
    );
    let report: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(report["written"], json!(mcp.display().to_string()));
    assert_eq!(
        (&report["role"], &report["grant"]),
        (&json!("editor"), &json!("member"))
    );
    let token_id = report["tokenId"].as_str().unwrap().to_string();
    let doc: Value = serde_json::from_slice(&std::fs::read(&mcp).unwrap()).unwrap();
    assert_eq!(doc["mcpServers"]["other"], json!({"command": "x"}));
    assert_eq!(doc["mcpServers"]["sophia"]["args"], json!(["mcp"]));
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&mcp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    // The entry works, through the agent's own token (not the owner key)...
    let r = list_graphs_via(&u, &mcp);
    assert_eq!(r["result"]["structuredContent"]["count"], 0, "{r}");
    // ...still after the engine restarts on another port...
    assert_eq!(u.json(&["down", "--json"]).0, 0);
    let e2 = engine_args(&bin, free_port());
    let (code, up2) = run_json(&u, &["up", "--json"], &e2);
    assert_eq!(code, 0);
    assert_ne!(up2["engine"]["port"], json!(e[3].parse::<u16>().unwrap()));
    let r = list_graphs_via(&u, &mcp);
    assert_eq!(r["result"]["structuredContent"]["count"], 0, "{r}");
    // ...and stops working once its token is revoked: it was that token.
    assert_eq!(
        run_json(&u, &["token", "revoke", &token_id, "--json"], &g).0,
        0
    );
    let r = list_graphs_via(&u, &mcp);
    assert!(r["result"].is_null() && r["error"].is_object(), "{r}");

    // --print writes nothing and prints the same shape.
    let before = std::fs::read(&mcp).unwrap();
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["connect", "cursor", "--print", "--garden-bin", &bin])
        .current_dir(&proj)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(printed["mcpServers"]["sophia"]["args"], json!(["mcp"]));
    assert_eq!(std::fs::read(&mcp).unwrap(), before);
    // A harness other than claude without --print is refused.
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["connect", "cursor", "--garden-bin", &bin])
        .current_dir(&proj)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));

    // up without a terminal withholds the key; --show-key prints it.
    let (_, v) = run_json(&u, &["up", "--json"], &e2);
    assert_eq!(v["keyWithheld"], true);
    assert!(!v["url"].as_str().unwrap().contains("#key="));
    let (_, v) = run_json(&u, &["up", "--json", "--show-key"], &e2);
    assert_eq!(v["keyWithheld"], false);
    assert!(v["url"].as_str().unwrap().contains("#key=sophia-key-"));
    let out = u.sophia(&["status"]);
    assert!(!String::from_utf8_lossy(&out.stdout).contains("#key="));
}

fn write_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// An engine whose storage format differs from the home's is never started.
#[test]
fn an_engine_with_another_storage_format_is_refused() {
    let u = UserHome::new("storage-guard");
    let home = u.sophia_home();
    std::fs::create_dir_all(&home).unwrap();
    let mark = u.0.join("serve-was-called");
    let fake = u.0.join("gardend");
    write_script(
        &fake,
        &format!(
            "if [ \"$1\" = --version ]; then echo '{{\"name\":\"gardend\",\"version\":\"9.0.0\",\"storageFormat\":2}}'; exit 0; fi\n\
             if [ \"$1\" = serve ]; then touch '{}'; exit 1; fi\nexit 1\n",
            mark.display()
        ),
    );
    let mut child = Command::new("true").spawn().unwrap();
    let dead = child.id();
    child.wait().unwrap();
    let record = |fmt: u32| {
        std::fs::write(
            home.join(sophia_home::RECORD_FILE),
            format!(r#"{{"port":1,"pid":{dead},"storageFormat":{fmt}}}"#),
        )
        .unwrap();
    };
    let fake_s = fake.display().to_string();
    let port = free_port().to_string();
    let args = [
        "up",
        "--json",
        "--garden-bin",
        &fake_s,
        "--local-port",
        &port,
        "--local-health-timeout",
        "3",
    ];

    record(1);
    let (code, v) = u.json(&args);
    assert_eq!(code, 1);
    let err = v["error"].as_str().unwrap();
    assert!(
        err.contains("storage format 2")
            && err.contains("format 1")
            && err.contains("discovery record"),
        "{err}"
    );
    assert!(!mark.exists(), "the engine must not have been started");

    // Same format: it is started (this fake then exits, so `up` fails later).
    record(2);
    let (code, _) = u.json(&args);
    assert_eq!(code, 1);
    assert!(mark.exists(), "a matching format is started");
}

#[test]
fn logs_open_connect_replace_and_uninstall_against_a_real_engine() {
    let Some(bin) = gardend("logs_open_connect_replace_and_uninstall_against_a_real_engine") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("lifecycle-2");
    let e = engine_args(&bin_s, free_port());
    let g = vec!["--garden-bin".to_string(), bin_s.clone()];
    let (code, up) = run_json(&u, &["up", "--json"], &e);
    assert_eq!(code, 0, "{up}");
    let pid = up["engine"]["pid"].as_u64().unwrap() as u32;

    // logs: the detached engine's output, outside the home, keys masked.
    let (code, logs) = u.json(&["logs", "--json"]);
    assert_eq!(code, 0);
    let log = logs["log"].as_str().unwrap();
    assert!(
        log.starts_with(
            &u.0.join(".local/share/sophia-cli/logs")
                .display()
                .to_string()
        ),
        "{log}"
    );
    let lines = logs["lines"].to_string();
    assert!(lines.contains("Sophia is ready"), "{lines}");
    assert!(
        !lines.contains("sophia-key-") || lines.contains("sophia-key-…"),
        "{lines}"
    );

    // open, no display: prints the link without the key.
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["open", "--json"])
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&v["opened"], &v["keyWithheld"]),
        (&json!(false), &json!(true)),
        "{v}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("#key="));

    // open with a display: the browser (a stand-in xdg-open) gets the whole
    // link; stdout still does not.
    let fakebin = u.0.join("fakebin");
    std::fs::create_dir_all(&fakebin).unwrap();
    let got = u.0.join("xdg-open-got");
    write_script(
        &fakebin.join("xdg-open"),
        &format!("echo \"$1\" > '{}'\n", got.display()),
    );
    let out = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["open", "--json"])
        .env("DISPLAY", ":99")
        .env(
            "PATH",
            format!(
                "{}:{}",
                fakebin.display(),
                std::env::var("PATH").unwrap_or_default()
            ),
        )
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["opened"], true, "{v}");
    assert!(std::fs::read_to_string(&got)
        .unwrap()
        .contains("#key=sophia-key-"));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("#key="));

    // connect twice in a git checkout: .gitignore once, old token revoked.
    let proj = u.0.join("proj");
    std::fs::create_dir_all(proj.join(".git")).unwrap();
    let connect = || {
        let out = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(["connect", "claude", "--json", "--garden-bin", &bin_s])
            .current_dir(&proj)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let first = connect();
    assert_eq!(
        first["gitignore"],
        json!(proj.join(".gitignore").display().to_string())
    );
    let second = connect();
    assert_eq!(second["replaced"], true);
    assert_eq!(second["revokedOld"], first["tokenId"], "{second}");
    let (_, ls) = run_json(&u, &["token", "ls", "--json"], &g);
    let active = |id: &Value| {
        ls["tokens"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| &t["tokenId"] == id)
            .map(|t| t["active"].clone())
    };
    assert_eq!(active(&first["tokenId"]), Some(json!(false)));
    assert_eq!(active(&second["tokenId"]), Some(json!(true)));
    let gi = std::fs::read_to_string(proj.join(".gitignore")).unwrap();
    assert_eq!(gi.lines().filter(|l| *l == ".mcp.json").count(), 1, "{gi}");

    // uninstall: stops the engine sophia started, removes its data, keeps the home.
    let data = u.0.join(".local/share/sophia-cli");
    assert!(data.is_dir());
    // What sophia-mcp's update check and `sophia door`/`login` leave.
    let cache = u.0.join(".cache/sophia-mcp");
    std::fs::create_dir_all(&cache).unwrap();
    std::fs::write(cache.join("update-check.json"), "{}").unwrap();
    assert_eq!(
        u.json(&["door", "add", "far", "https://far.example", "--json"])
            .0,
        0
    );
    let out = with_stdin(&u, &["login", "far", "--json"], "sophia-lb-far\n");
    assert_eq!(out.status.code(), Some(0));
    let config = u.0.join(".config/sophia");
    assert!(config.join("credentials/far.token").is_file());
    let (code, v) = u.json(&["uninstall", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["stoppedEngine"], pid);
    assert!(!sophia_home::pid_alive(pid));
    assert!(!data.exists());
    assert!(!cache.exists(), "update-check cache left");
    assert!(!config.exists(), "doors and credentials left");
    let removed: Vec<&str> = v["removed"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["what"].as_str().unwrap())
        .collect();
    assert_eq!(
        removed,
        vec![
            "fetched engines, logs, notes",
            "the update-check cache",
            "doors and stored tokens"
        ]
    );
    assert!(u.sophia_home().join("graphs").is_dir() || u.sophia_home().is_dir());
    assert_eq!(v["purgedHome"], Value::Null);

    // --purge with an engine sophia did not start: refused, nothing removed.
    let home = u.sophia_home();
    let mut foreign = Command::new(&bin)
        .args(["serve", "--profile"])
        .arg(&home)
        .args(["--port", &free_port().to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..300 {
        if sophia_home::live_record(&home).is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let (code, v) = u.json(&["uninstall", "--purge", "--yes", "--json"]);
    assert_eq!(code, 1, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("did not start"),
        "{v}"
    );
    assert!(home.is_dir());
    assert!(foreign.try_wait().unwrap().is_none(), "left running");
    unsafe { libc::kill(foreign.id() as libc::pid_t, libc::SIGTERM) };
    foreign.wait().unwrap();

    // --purge --yes with nothing running: the home goes.
    let (code, v) = u.json(&["uninstall", "--purge", "--yes", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["purgedHome"], json!(home.display().to_string()));
    assert!(!home.exists());
}

fn with_stdin(u: &UserHome, args: &[&str], input: &str) -> Output {
    let mut child = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

/// Doors and logins, no engine needed.
#[test]
fn doors_are_stored_owner_only_and_tokens_never_come_from_arguments() {
    let u = UserHome::new("doors");
    let cfg = u.0.join(".config/sophia");
    let (code, v) = u.json(&["door", "add", "here", "http://127.0.0.1:9", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(u.json(&["door", "add", "Bad", "http://x", "--json"]).0, 1);
    assert_eq!(u.json(&["door", "add", "local", "http://x", "--json"]).0, 1);
    assert_eq!(u.json(&["door", "add", "x", "ftp://x", "--json"]).0, 1);
    // A token as an argument is a usage error.
    assert_eq!(
        u.sophia(&["login", "here", "sophia-lb-secret"])
            .status
            .code(),
        Some(2)
    );
    let out = with_stdin(&u, &["login", "here", "--json"], "sophia-lb-from-stdin\n");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stored"], "file", "no secret-service in this test");
    let cred = cfg.join("credentials/here.token");
    assert_eq!(
        std::fs::read_to_string(&cred).unwrap(),
        "sophia-lb-from-stdin"
    );
    {
        use std::os::unix::fs::PermissionsExt;
        for p in [&cred, &cfg.join("doors.toml")] {
            let mode = std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "{}", p.display());
        }
    }
    let toml = std::fs::read_to_string(cfg.join("doors.toml")).unwrap();
    assert!(!toml.contains("from-stdin"), "{toml}");
    let tf = u.0.join("tok.txt");
    std::fs::write(&tf, "sophia-lb-from-file\n").unwrap();
    let (code, _) = u.json(&[
        "login",
        "here",
        "--token-file",
        tf.to_str().unwrap(),
        "--json",
    ]);
    assert_eq!(code, 0);
    assert_eq!(
        std::fs::read_to_string(&cred).unwrap(),
        "sophia-lb-from-file"
    );

    let (_, ls) = u.json(&["door", "ls", "--json"]);
    assert_eq!(ls["default"], "local");
    assert_eq!(ls["doors"][1]["credential"], "file");
    assert_eq!(u.json(&["door", "use", "here", "--json"]).0, 0);
    assert_eq!(u.json(&["door", "ls", "--json"]).1["default"], "here");
    assert_eq!(u.json(&["door", "use", "nope", "--json"]).0, 1);
    let (code, v) = u.json(&["logout", "here", "--json"]);
    assert_eq!((code, &v["forgotten"]), (0, &json!(true)));
    assert!(!cred.exists());
    let (code, v) = u.json(&["door", "rm", "here", "--json"]);
    assert_eq!(code, 0, "{v}");
    assert_eq!(u.json(&["door", "ls", "--json"]).1["default"], "local");
    assert_eq!(u.json(&["graph", "ls", "--door", "nope", "--json"]).0, 1);
}

/// The door session against a real engine: the grammar path when the
/// engine speaks it, the `/mcp` path when it does not.
#[test]
fn graph_verbs_and_calls_through_a_door() {
    let Some(bin) = gardend("graph_verbs_and_calls_through_a_door") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("door-session");
    let port = free_port();
    let e = engine_args(&bin_s, port);
    assert_eq!(run_json(&u, &["up", "--json"], &e).0, 0);
    let url = format!("http://127.0.0.1:{port}");
    assert_eq!(u.json(&["door", "add", "here", &url, "--json"]).0, 0);
    let g = vec!["--garden-bin".to_string(), bin_s.clone()];
    let (_, t) = run_json(
        &u,
        &[
            "token", "new", "--label", "bot", "--role", "editor", "--json",
        ],
        &g,
    );
    let token = t["token"].as_str().unwrap().to_string();
    let out = with_stdin(&u, &["login", "here", "--json"], &token);
    assert_eq!(out.status.code(), Some(0));

    let (code, ls) = run_json(&u, &["graph", "ls", "--door", "here", "--json"], &e);
    assert_eq!(code, 0, "{ls}");
    let grammar = ls["grammar"] == json!(true);
    let (code, v) = run_json(
        &u,
        &["graph", "new", "notes", "--title", "Notes", "--json"],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    let (code, v) = run_json(
        &u,
        &["graph", "new", "other", "--door", "here", "--json"],
        &e,
    );
    if grammar {
        // 3: this door's control plane offers no create. 4: it does, and the
        // door's stored token (an editor) lacks graphs.write.
        assert!(
            code == 3 || code == 4,
            "not offered by this door, or refused to an editor: {code} {v}"
        );
        assert_eq!(run_json(&u, &["graph", "new", "other", "--json"], &e).0, 0);
    } else {
        // The engine's own tool at /mcp; an editor (member) token lacks
        // graphs.write: refused by its role.
        assert_eq!(code, 4, "{v}");
        assert_eq!(run_json(&u, &["graph", "new", "other", "--json"], &e).0, 0);
    }
    let (code, info) = run_json(
        &u,
        &["graph", "info", "notes", "--door", "here", "--json"],
        &e,
    );
    assert_eq!(code, 0);
    assert_eq!(info["graph"]["title"], "Notes");
    assert_eq!(info["address"].is_string(), grammar);

    let (code, v) = run_json(
        &u,
        &[
            "call",
            "write_document",
            "--door",
            "here",
            "--graph",
            "notes",
            r#"{"document_id":"d1","title":"D","content":"door marker 9","format":"markdown"}"#,
            "--json",
        ],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    let (code, v) = run_json(
        &u,
        &[
            "call",
            "read_document",
            "--door",
            "here",
            "--graph",
            "notes",
            r#"{"document_id":"d1","format":"markdown"}"#,
            "--json",
        ],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    assert_eq!(v["structuredContent"]["content"], "door marker 9");
    if grammar {
        // `sophia mcp --backend <door>` with no --owner: the owner comes from
        // the door's /me/capabilities, and the stored login is the token.
        let mut child = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(["mcp", "--backend", "here", "--graph", "notes"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        {
            let mut stdin = child.stdin.take().unwrap();
            for msg in [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"read_document","arguments":{"document_id":"d1","format":"markdown"}}}),
            ] {
                writeln!(stdin, "{msg}").unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let reply = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|v| v["id"] == 2)
            .unwrap_or(Value::Null);
        assert_eq!(
            reply["result"]["structuredContent"]["content"], "door marker 9",
            "{reply}\n{stderr}"
        );
        assert!(
            stderr.contains("owner from the door's /me/capabilities"),
            "{stderr}"
        );
    }
    let (code, v) = run_json(
        &u,
        &[
            "call",
            "read_document",
            "--door",
            "here",
            "--graph",
            "notes",
            r#"{"graph_id":"other","document_id":"d1"}"#,
            "--json",
        ],
        &e,
    );
    if grammar {
        assert_eq!(code, 4, "refused by the binding: {v}");
    } else {
        assert_ne!(code, 4, "{v}");
    }
    let (code, ls) = run_json(&u, &["graph", "ls", "--json"], &e);
    assert_eq!(code, 0);
    let mut ids: Vec<String> = ls["graphs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|g| g["graphId"].as_str().unwrap().to_string())
        .collect();
    ids.sort();
    assert_eq!(ids, vec!["notes", "other"]);
    // A closed pipe is not a panic.
    let child = u
        .cmd(env!("CARGO_BIN_EXE_sophia"))
        .args(["call", "list_graphs", "{}"])
        .args(&e)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut child = child;
    drop(child.stdout.take());
    let out = child.wait_with_output().unwrap();
    assert!(
        !String::from_utf8_lossy(&out.stderr).contains("panicked"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_ne!(out.status.code(), Some(101));
}

/// `graph export` / `graph import`, v0, against a real engine: the file is
/// the engine's export byte for byte with a correct sha256; an existing
/// graph is refused; whatever the engine does with its own export, nothing
/// half-made is left behind.
#[test]
fn graph_export_and_import_v0() {
    let Some(bin) = gardend("graph_export_and_import_v0") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("travel");
    let e = engine_args(&bin_s, free_port());
    assert_eq!(run_json(&u, &["up", "--json"], &e).0, 0);
    assert_eq!(run_json(&u, &["graph", "new", "trip", "--json"], &e).0, 0);
    let (code, _) = run_json(
        &u,
        &[
            "call",
            "write_document",
            "--graph",
            "trip",
            r#"{"document_id":"d1","title":"One","content":"ALPHA-1","format":"markdown"}"#,
            "--json",
        ],
        &e,
    );
    assert_eq!(code, 0);
    let out = u.0.join("trip.trig");
    let out_s = out.display().to_string();
    let (code, v) = run_json(
        &u,
        &["graph", "export", "trip", "--out", &out_s, "--json"],
        &e,
    );
    assert_eq!(code, 0, "{v}");
    let bytes = std::fs::read(&out).unwrap();
    use sha2::Digest;
    let sha: String = sha2::Sha256::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(v["sha256"], json!(sha));
    assert_eq!(v["bytes"], json!(bytes.len()));
    assert!(String::from_utf8_lossy(&bytes).contains("ALPHA-1"));
    // No temporary file left beside it.
    let partial = std::fs::read_dir(&u.0)
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains(".partial-"));
    assert!(!partial);

    // The existing id is refused, plainly, before anything is sent.
    let (code, v) = run_json(&u, &["graph", "import", &out_s, "--json"], &e);
    assert_eq!(code, 1, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("already exists"),
        "{v}"
    );

    // Under a new id: the engine imports it or refuses it; either way no
    // empty graph is left when it refuses.
    let (code, v) = run_json(
        &u,
        &["graph", "import", &out_s, "--as", "copy", "--json"],
        &e,
    );
    let (_, ls) = run_json(&u, &["graph", "ls", "--json"], &e);
    let has_copy = ls["graphs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["graphId"] == "copy");
    if code == 0 {
        assert!(has_copy, "{v}");
    } else {
        assert_eq!(code, 1, "{v}");
        assert!(!has_copy, "a refused import left the graph behind: {ls}");
    }
}

/// The daily verbs against a real engine: no graph chosen is exit 2 with
/// the graphs listed; write creates then replaces; read prints the
/// document and nothing else; append adds; find and query see it.
#[test]
fn daily_verbs_write_read_append_find_query() {
    let Some(bin) = gardend("daily_verbs_write_read_append_find_query") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("daily");
    let e = engine_args(&bin_s, free_port());
    assert_eq!(run_json(&u, &["up", "--json"], &e).0, 0);
    assert_eq!(run_json(&u, &["graph", "new", "notes", "--json"], &e).0, 0);
    let (code, v) = run_json(&u, &["doc", "ls", "--json"], &e);
    assert_eq!(code, 2, "{v}");
    assert!(v["error"].as_str().unwrap().contains("notes"), "{v}");
    assert_eq!(run_json(&u, &["graph", "use", "notes", "--json"], &e).0, 0);
    let write = |args: &[&str], body: &str| {
        let mut a: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        a.extend(e.iter().cloned());
        let refs: Vec<&str> = a.iter().map(String::as_str).collect();
        let out = with_stdin(&u, &refs, body);
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).to_string(),
        )
    };
    let (c, o) = write(
        &["doc", "write", "d1", "--title", "Heron", "--json"],
        "# Heron\n\nAt dawn.\n",
    );
    assert_eq!(c, Some(0), "{o}");
    assert_eq!(
        serde_json::from_str::<Value>(&o).unwrap()["result"],
        "created"
    );
    let (_, o) = write(&["doc", "write", "d1", "--json"], "# Heron\n\nAt dusk.\n");
    assert_eq!(
        serde_json::from_str::<Value>(&o).unwrap()["result"],
        "replaced"
    );
    let (c, _) = write(&["doc", "append", "d1"], "An OSPREY.\n");
    assert_eq!(c, Some(0));
    let mut args = vec!["doc".to_string(), "read".into(), "d1".into()];
    args.extend(e.iter().cloned());
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = u.sophia(&refs);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "# Heron\n\nAt dusk.\n\nAn OSPREY.\n"
    );
    let (code, f) = run_json(&u, &["find", "osprey", "--json"], &e);
    assert_eq!(code, 0);
    assert_eq!(f["hits"][0]["documentId"], "d1");
    let (code, q) = run_json(
        &u,
        &["query", "SELECT ?t WHERE { GRAPH ?g { <urn:mnemosyne:local:document:d1> <http://purl.org/dc/terms/title> ?t } }", "--json"],
        &e,
    );
    assert_eq!(code, 0);
    assert_eq!(q["results"]["bindings"].as_array().unwrap().len(), 1, "{q}");
    let (c, _) = write(&["doc", "write", "bin"], "a\u{0}b");
    assert_eq!(c, Some(1));
}

/// No vehicle anywhere: `sophia chat` and `sophia ride` exit 3 with one line.
#[test]
fn chat_and_ride_without_vehicle_exit_3() {
    let u = UserHome::new("no-vehicle");
    for verb in ["chat", "ride"] {
        let out = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args([verb, "sessions"])
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(3), "{verb}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("`vehicle` is not installed"), "{err}");
        assert_eq!(err.trim().lines().count(), 1, "{err}");
    }
}

/// `sophia mcp --tools daily|read` against a real engine: the list shrinks
/// to the profile, and a call outside it is refused naming the profile.
#[test]
fn mcp_tool_profiles_against_a_real_engine() {
    let Some(bin) = gardend("mcp_tool_profiles_against_a_real_engine") else {
        return;
    };
    let u = UserHome::new("profiles");
    let port = free_port().to_string();
    let bin_s = bin.display().to_string();
    let mut counts = Vec::new();
    for profile in ["all", "daily", "read"] {
        let out = with_stdin(
            &u,
            &["mcp", "--garden-bin", &bin_s, "--local-port", &port, "--tools", profile],
            &[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"t","version":"0"}}}).to_string(),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}).to_string(),
                json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"whiteboard_apply","arguments":{}}}).to_string(),
            ]
            .join("\n"),
        );
        let lines: Vec<Value> = String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        let list = lines.iter().find(|v| v["id"] == 2).unwrap();
        let names: Vec<String> = list["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect();
        counts.push(names.len());
        let call = lines.iter().find(|v| v["id"] == 3).unwrap();
        if profile == "all" {
            assert!(names.len() > 50, "{}", names.len());
        } else {
            assert!(
                names
                    .iter()
                    .all(|n| sophia_mcp::backend::profile::DAILY.contains(&n.as_str())),
                "{names:?}"
            );
            assert!(names.contains(&"read_document".to_string()));
            assert_eq!(
                names.contains(&"write_document".to_string()),
                profile == "daily"
            );
            let msg = call["error"]["message"].as_str().unwrap();
            assert!(
                msg.contains(profile) && msg.contains("--tools all"),
                "{msg}"
            );
            assert_eq!(call["error"]["code"], -32601);
        }
    }
    assert!(counts[0] > counts[1] && counts[1] > counts[2], "{counts:?}");
}

/// connect --skill --tools daily writes both, idempotently; doctor calls it
/// the recommended setup; --remove undoes each.
#[test]
fn connect_skill_and_tools_and_remove() {
    let Some(bin) = gardend("connect_skill_and_tools_and_remove") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("connect-skill");
    let e = engine_args(&bin_s, free_port());
    assert_eq!(run_json(&u, &["up", "--json"], &e).0, 0);
    let proj = u.0.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let go = |args: &[&str]| {
        let out = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(args)
            .args(["--garden-bin", &bin_s])
            .current_dir(&proj)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            out.status.code(),
            serde_json::from_slice::<Value>(&out.stdout).unwrap_or(Value::Null),
        )
    };
    let (c, v) = go(&["connect", "claude", "--skill", "--tools", "daily", "--json"]);
    assert_eq!(c, Some(0), "{v}");
    let skill = proj.join(".claude/skills/sophia/SKILL.md");
    assert_eq!(v["skill"]["written"], true);
    assert!(std::fs::read_to_string(&skill)
        .unwrap()
        .starts_with("---\nname: sophia\n"));
    let mcp: Value =
        serde_json::from_slice(&std::fs::read(proj.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(
        mcp["mcpServers"]["sophia"]["args"],
        json!(["mcp", "--tools", "daily"])
    );
    let (_, again) = go(&["connect", "claude", "--skill", "--tools", "daily", "--json"]);
    assert_eq!(
        again["skill"]["written"], false,
        "the same skill is not rewritten"
    );
    let (_, d) = go(&["doctor", "--json"]);
    assert_eq!(d["setup"]["recommended"], true, "{d}");
    let (c, _) = go(&["connect", "claude", "--remove", "--tools", "--json"]);
    assert_eq!(c, Some(0));
    let mcp: Value =
        serde_json::from_slice(&std::fs::read(proj.join(".mcp.json")).unwrap()).unwrap();
    assert_eq!(mcp["mcpServers"]["sophia"]["args"], json!(["mcp"]));
    let (c, _) = go(&["connect", "claude", "--remove", "--skill", "--json"]);
    assert_eq!(c, Some(0));
    assert!(!skill.exists());
    let (c, v) = go(&["connect", "claude", "--remove", "--json"]);
    assert_eq!(c, Some(0), "{v}");
    let mcp: Value =
        serde_json::from_slice(&std::fs::read(proj.join(".mcp.json")).unwrap()).unwrap();
    assert!(mcp["mcpServers"].get("sophia").is_none());
    let (_, d) = go(&["doctor", "--json"]);
    assert_eq!(d["setup"]["mcpEntry"], false);
}

/// Tokens limited to graphs and a lifetime, and the token verbs through a
/// door's /me/api-keys, on whatever engine SOPHIA_TEST_GARDEND names: an
/// engine whose `token create` shows --graph and --expires takes them (else
/// exit 3), and a door that answers /me/api-keys mints, lists without
/// secrets and revokes there (else exit 3). graph new through the door goes
/// through the control plane when it offers create_graph (owner 0, editor 4)
/// and is exit 3 at a grammar door whose control plane does not.
#[test]
fn token_limits_and_door_api_keys_and_graph_new_through_the_door() {
    let Some(bin) = gardend("token_limits_and_door_api_keys_and_graph_new_through_the_door") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("token-door");
    let port = free_port();
    assert_eq!(
        run_json(&u, &["up", "--json"], &engine_args(&bin_s, port)).0,
        0
    );
    let go = |token: Option<&str>, args: &[&str]| -> (i32, Value, String) {
        let mut c = u.cmd(env!("CARGO_BIN_EXE_sophia"));
        c.args(args).stdin(Stdio::null());
        if matches!(args[0], "token" | "graph") {
            c.args(["--garden-bin", &bin_s]);
        }
        if let Some(t) = token {
            c.env("SOPHIA_TOKEN", t);
        }
        let out = c.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).to_string();
        (
            out.status.code().unwrap_or(-1),
            serde_json::from_str(text.trim()).unwrap_or(Value::Null),
            text,
        )
    };
    let url = format!("http://127.0.0.1:{port}");
    assert_eq!(go(None, &["door", "add", "here", &url, "--json"]).0, 0);
    let (_, v, _) = go(
        None,
        &["token", "new", "--label", "ow", "--role", "owner", "--json"],
    );
    let owner = v["token"].as_str().unwrap().to_string();
    let (_, v, _) = go(
        None,
        &[
            "token", "new", "--label", "ed", "--role", "editor", "--json",
        ],
    );
    let editor = v["token"].as_str().unwrap().to_string();
    assert_eq!(go(None, &["graph", "new", "notes", "--json"]).0, 0);

    let help = Command::new(&bin)
        .args(["token", "create", "--help"])
        .output()
        .unwrap();
    let help = format!(
        "{}{}",
        String::from_utf8_lossy(&help.stdout),
        String::from_utf8_lossy(&help.stderr)
    );
    let limits = help.contains("[--graph <id>]") && help.contains("--expires <");
    let (c, v, _) = go(
        None,
        &[
            "token",
            "new",
            "--label",
            "lim",
            "--role",
            "editor",
            "--graph",
            "notes",
            "--expires",
            "10m",
            "--json",
        ],
    );
    if limits {
        assert_eq!(c, 0, "{v}");
        assert_eq!(v["record"]["graphs"], json!(["notes"]));
        let created: u64 = v["record"]["createdAt"].as_str().unwrap().parse().unwrap();
        let expires: u64 = v["record"]["expiresAt"].as_str().unwrap().parse().unwrap();
        assert_eq!(expires - created, 600_000, "10m is 600 s");
        let lim = v["token"].as_str().unwrap();
        let (_, g, _) = go(Some(lim), &["graph", "ls", "--door", "here", "--json"]);
        let ids: Vec<&str> = g["graphs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["graphId"].as_str())
            .collect();
        assert_eq!(ids, ["notes"], "{g}");
    } else {
        assert_eq!(c, 3, "an engine that cannot limit a token: {v}");
    }

    let (c, v, text) = go(Some(&owner), &["token", "ls", "--door", "here", "--json"]);
    let api_keys = c == 0;
    if api_keys {
        assert!(!text.contains("\"secret\""), "{text}");
        assert!(v["tokens"].as_array().unwrap().len() >= 2, "{v}");
        let (c, v, _) = go(
            Some(&owner),
            &[
                "token",
                "new",
                "--door",
                "here",
                "--label",
                "via-door",
                "--role",
                "editor",
                "--graph",
                "notes",
                "--expires",
                "12h",
                "--json",
            ],
        );
        assert_eq!(c, 0, "{v}");
        assert!(v["token"].as_str().is_some_and(|t| !t.is_empty()));
        assert_eq!(v["record"]["graphs"], json!(["notes"]));
        let id = v["record"]["tokenId"].as_str().unwrap().to_string();
        let (c, v, _) = go(
            Some(&owner),
            &["token", "revoke", &id[..8], "--door", "here", "--json"],
        );
        assert_eq!(c, 0, "{v}");
        assert_eq!(v["revoked"], json!(id));
        assert_eq!(v["record"]["active"], false);
        let (c, _, _) = go(Some(&editor), &["token", "ls", "--door", "here", "--json"]);
        assert_eq!(c, 4, "an editor token may not list the owner's keys");
    } else {
        assert_eq!(c, 3, "a door with no /me/api-keys: {v}");
    }
    // Local still works whatever the door offers.
    let (c, v, _) = go(None, &["token", "ls", "--json"]);
    assert_eq!(c, 0, "{v}");

    let (_, g, _) = go(Some(&owner), &["graph", "ls", "--door", "here", "--json"]);
    let grammar = g["grammar"] == json!(true);
    let (c, v, _) = go(
        Some(&owner),
        &["graph", "new", "owg", "--door", "here", "--json"],
    );
    let (ce, ve, _) = go(
        Some(&editor),
        &["graph", "new", "edg", "--door", "here", "--json"],
    );
    if !grammar || v["via"] == json!("control plane") {
        assert_eq!(c, 0, "{v}");
        assert_eq!(ce, 4, "an editor holds no graphs.write: {ve}");
    } else {
        assert_eq!((c, ce), (3, 3), "no create in this control plane: {v} {ve}");
    }
    let (c, v, _) = go(
        Some(&owner),
        &["graph", "info", "notes", "--door", "here", "--json"],
    );
    assert_eq!(c, 0, "{v}");
    assert_eq!(v["graph"]["graphId"], "notes");
    assert_eq!(v["graph"]["state"], "active");
    assert_eq!(go(None, &["down", "--json"]).0, 0);
}

/// History verbs on any engine with document history: a note emptied with
/// `doc write` shows its emptying marked in `doc history`; `doc read --at`
/// prints the earlier text; `doc restore` without --yes prints its preview
/// on stdout and exits 2 (and writes nothing); with --yes it restores; the
/// doctor does not flag a note emptied by an ordinary write, and says so on
/// stdout. (A note wiped by 0.1.4 needs that engine:
/// scripts/sophia-recovery-session.sh.)
#[test]
fn history_read_at_restore_and_doctor_wiped_on_stdout() {
    let Some(bin) = gardend("history_read_at_restore_and_doctor_wiped_on_stdout") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("history");
    assert_eq!(
        run_json(&u, &["up", "--json"], &engine_args(&bin_s, free_port())).0,
        0
    );
    let go = |args: &[&str], stdin: &str| {
        use std::io::Write as _;
        let mut child = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(args)
            .args(["--garden-bin", &bin_s])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    assert_eq!(go(&["graph", "new", "garden", "--json"], "").0, 0);
    let g = ["--graph", "garden"];
    let with =
        |a: &[&str]| -> Vec<String> { a.iter().chain(g.iter()).map(|s| s.to_string()).collect() };
    let run = |a: &[&str], stdin: &str| {
        let v = with(a);
        let r: Vec<&str> = v.iter().map(String::as_str).collect();
        go(&r, stdin)
    };
    assert_eq!(run(&["doc", "write", "n1"], "Buy bread and apples.\n").0, 0);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    assert_eq!(run(&["doc", "write", "n1"], "").0, 0);
    let (c, out, _) = run(&["doc", "history", "n1", "--json"], "");
    assert_eq!(c, 0, "{out}");
    let h: Value = serde_json::from_str(out.trim()).unwrap();
    let rows = h["snapshots"].as_array().unwrap();
    assert_eq!(rows[0]["wipe"], true, "{h}");
    let snap = rows
        .iter()
        .find(|r| r["empty"] == false)
        .and_then(|r| r["snapshotId"].as_str())
        .unwrap()
        .to_string();
    let (c, out, _) = run(&["doc", "read", "n1", "--at", &snap], "");
    assert_eq!((c, out.trim()), (0, "Buy bread and apples."));
    let (c, out, err) = run(&["doc", "restore", "n1", "--at", &snap], "");
    assert_eq!(c, 2, "{out}{err}");
    assert!(
        out.contains("would replace an empty document"),
        "stdout: {out:?}"
    );
    assert!(out.contains("Buy bread and apples."), "{out}");
    assert!(err.is_empty(), "stderr: {err:?}");
    assert_eq!(
        run(&["doc", "read", "n1"], "").1.trim(),
        "",
        "no write without --yes"
    );
    let (c, out, err) = run(&["doctor", "--wiped"], "");
    assert_eq!(c, 0, "{out}{err}");
    assert!(out.contains("not flagged: garden / n1"), "stdout: {out:?}");
    // Preview, then an edit, then the preview's command: refused, kept.
    let (_, out, _) = run(&["doc", "restore", "n1", "--at", &snap, "--json"], "");
    let seen = serde_json::from_str::<Value>(out.trim()).unwrap()["replaces"]["revision"]
        .as_u64()
        .unwrap()
        .to_string();
    assert_eq!(
        run(&["doc", "write", "n1"], "An edit after the preview.\n").0,
        0
    );
    let (c, out, err) = run(
        &[
            "doc",
            "restore",
            "n1",
            "--at",
            &snap,
            "--yes",
            "--revision",
            &seen,
        ],
        "",
    );
    assert_eq!(c, 1, "{out}{err}");
    assert!(err.contains("refused, nothing written"), "{err}");
    let (c, _, err) = run(&["doc", "restore", "n1", "--at", &snap, "--yes"], "");
    assert_eq!(c, 1, "--yes alone on a note with content: {err}");
    assert_eq!(
        run(&["doc", "read", "n1"], "").1.trim(),
        "An edit after the preview."
    );
    // Empty it again: --yes alone replaces an empty note.
    assert_eq!(run(&["doc", "write", "n1"], "").0, 0);
    let (c, out, _) = run(
        &["doc", "restore", "n1", "--at", &snap, "--yes", "--json"],
        "",
    );
    assert_eq!(c, 0, "{out}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!(v["applied"], true);
    assert_eq!(
        run(&["doc", "read", "n1"], "").1.trim(),
        "Buy bread and apples."
    );
    // Where the engine gives the snapshot's stored document (tiptapXml),
    // the restore writes it: a rich note's block ids come back equal.
    let ids = |xml: &str| -> Vec<String> {
        xml.split("data-block-id=\"")
            .skip(1)
            .filter_map(|p| p.split('"').next().map(str::to_string))
            .collect()
    };
    let rich = "# Heading\n\nSome **bold** and *italic* and `code` here.\n\n- one\n- two\n";
    assert_eq!(run(&["doc", "write", "rich"], rich).0, 0);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let before = run(&["doc", "read", "rich", "--format", "xml"], "").1;
    assert_eq!(run(&["doc", "write", "rich"], "").0, 0);
    let (_, out, _) = run(&["doc", "history", "rich", "--json"], "");
    let h: Value = serde_json::from_str(out.trim()).unwrap();
    let full = h["snapshots"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["empty"] == false)
        .and_then(|r| r["snapshotId"].as_str())
        .unwrap()
        .to_string();
    let (c, at_xml, _) = run(
        &["doc", "read", "rich", "--at", &full, "--format", "xml"],
        "",
    );
    let (c2, out, err) = run(
        &["doc", "restore", "rich", "--at", &full, "--yes", "--json"],
        "",
    );
    assert_eq!(c2, 0, "{out}{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    let after = run(&["doc", "read", "rich", "--format", "xml"], "").1;
    if c == 0 {
        assert_eq!(
            ids(&at_xml),
            ids(&before),
            "the snapshot's xml is the stored document"
        );
        assert!(v["route"].as_str().unwrap().contains("xml"), "{v}");
        assert_eq!(
            ids(&after),
            ids(&before),
            "block ids survive: {before} -> {after}"
        );
    } else {
        assert_eq!(c, 3, "no tiptapXml: --format xml is exit 3");
        assert!(v["route"].as_str().unwrap().contains("markdown"), "{v}");
        assert!(v["fidelity"].is_string(), "{v}");
    }
    let text = run(&["doc", "read", "rich"], "").1;
    if c == 0 {
        assert!(
            text.contains("**bold**") && text.contains("`code`"),
            "{text}"
        );
    } else {
        // The markdown route: the words come back, the marks may not (the
        // fidelity note says so).
        assert!(text.contains("bold") && text.contains("two"), "{text}");
    }
    assert_eq!(run_json(&u, &["down", "--json"], &[]).0, 0);
}

/// `graph backup` and `graph restore` carry a local graph's whole folder:
/// a folder and a note in it, document history, a restore point and the
/// creation times arrive in a second home. Refused: a running engine, an
/// existing graph, `--as` (exit 3), a damaged archive, a newer storage
/// format, a door that is not local (exit 3).
#[test]
fn graph_backup_and_restore_carry_the_whole_folder() {
    let Some(bin) = gardend("graph_backup_and_restore_carry_the_whole_folder") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let a = UserHome::new("backup-a");
    let b = UserHome::new("backup-b");
    let call = |u: &UserHome, tool: &str, args: Value| -> Value {
        let (c, v) = run_json(
            u,
            &["call", tool, &args.to_string(), "--json"],
            &["--garden-bin".to_string(), bin_s.clone()],
        );
        assert_eq!(c, 0, "{tool}: {v}");
        v["structuredContent"].clone()
    };
    let up = |u: &UserHome| {
        assert_eq!(
            run_json(u, &["up", "--json"], &engine_args(&bin_s, free_port())).0,
            0
        )
    };
    let down = |u: &UserHome| assert_eq!(u.json(&["down", "--json"]).0, 0);
    up(&a);
    call(
        &a,
        "create_graph",
        json!({"graph_id": "trip", "title": "Trip"}),
    );
    for i in 1..=3 {
        call(
            &a,
            "write_document",
            json!({"graphId": "trip", "documentId": "plan", "title": "Plan", "content": format!("Version {i}."), "format": "markdown"}),
        );
    }
    let f = call(
        &a,
        "create_folder",
        json!({"graphId": "trip", "name": "Days"}),
    );
    let folder = f["folderId"]
        .as_str()
        .or(f["id"].as_str())
        .unwrap()
        .to_string();
    call(
        &a,
        "move_documents",
        json!({"graphId": "trip", "documentIds": ["plan"], "parentId": folder}),
    );
    call(
        &a,
        "create_restore_point",
        json!({"graphId": "trip", "label": "before"}),
    );
    let created = call(
        &a,
        "read_document",
        json!({"graphId": "trip", "documentId": "plan"}),
    )["created_at"]
        .clone();
    let snaps = call(
        &a,
        "get_document_history",
        json!({"graphId": "trip", "documentId": "plan"}),
    )["snapshotCount"]
        .clone();
    let out = a.0.join("trip.tar.gz");
    let out_s = out.display().to_string();
    // While the engine runs: an engine with backup_graph copies it (tested
    // in graph_backup_while_the_engine_runs_restores_whole); an older one
    // is refused, and the message says upgrading removes the need to stop.
    let (c, v) = a.json(&["graph", "backup", "trip", "--out", &out_s, "--json"]);
    if c == 0 {
        assert!(
            v["via"]["copy"].as_str().unwrap().contains("backup_graph"),
            "{v}"
        );
        std::fs::remove_file(&out).unwrap();
    } else {
        assert_eq!(c, 1, "{v}");
        assert!(
            v["error"].as_str().unwrap().contains("upgrade the engine"),
            "{v}"
        );
        assert!(!out.exists());
    }
    down(&a);
    let (c, v) = a.json(&["graph", "backup", "trip", "--out", &out_s, "--json"]);
    assert_eq!(c, 0, "{v}");
    let bytes = std::fs::read(&out).unwrap();
    let sha: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    assert_eq!(v["sha256"], json!(sha));

    // A second home, stopped.
    up(&b);
    down(&b);
    let b_out = |args: &[&str]| b.json(args);
    // --as needs an engine to make the copy; none is found here (the test
    // HOME has none on PATH): refused before anything is placed.
    let (c, v) = b_out(&["graph", "restore", &out_s, "--as", "other", "--json"]);
    assert_eq!(c, 1, "{v}");
    assert!(
        !b.sophia_home().join("graphs/trip").exists()
            && !b.sophia_home().join("graphs/other").exists()
    );
    assert_eq!(
        b_out(&[
            "graph",
            "restore",
            &out_s,
            "--door",
            "https://example.invalid",
            "--json"
        ])
        .0,
        3
    );
    // A damaged copy and a newer storage format are refused, nothing placed.
    let tamper = |edit: &dyn Fn(&str, Vec<u8>) -> Vec<u8>, name: &str| -> String {
        let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
        let p = b.0.join(name);
        let gz = flate2::write::GzEncoder::new(
            std::fs::File::create(&p).unwrap(),
            flate2::Compression::fast(),
        );
        let mut w = tar::Builder::new(gz);
        for e in ar.entries().unwrap() {
            let mut e = e.unwrap();
            let path = e.path().unwrap().to_string_lossy().to_string();
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut e, &mut data).unwrap();
            let data = edit(&path, data);
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            w.append_data(&mut h, &path, &data[..]).unwrap();
        }
        w.into_inner().unwrap().finish().unwrap();
        p.display().to_string()
    };
    let damaged = tamper(
        &|p, d| {
            if p == "trip/graph.json" {
                [d, b" ".to_vec()].concat()
            } else {
                d
            }
        },
        "damaged.tar.gz",
    );
    let (c, v) = b_out(&["graph", "restore", &damaged, "--json"]);
    assert_eq!(c, 1, "{v}");
    assert!(
        v["error"]
            .as_str()
            .unwrap()
            .contains("does not match the manifest"),
        "{v}"
    );
    let newer = tamper(
        &|p, d| {
            if p == "sophia-backup.json" {
                let mut m: Value = serde_json::from_slice(&d).unwrap();
                m["engine"]["storageFormat"] = json!(99);
                serde_json::to_vec(&m).unwrap()
            } else {
                d
            }
        },
        "newer.tar.gz",
    );
    let (c, v) = b_out(&["graph", "restore", &newer, "--json"]);
    assert_eq!(c, 1, "{v}");
    assert!(
        v["error"].as_str().unwrap().contains("storage format 99"),
        "{v}"
    );
    assert!(!b.sophia_home().join("graphs/trip").exists());
    let staging = b.sophia_home().join(".graph-staging");
    assert!(
        !staging.exists() || std::fs::read_dir(&staging).unwrap().next().is_some(),
        "a refused restore leaves no empty .graph-staging"
    );

    let (c, v) = b_out(&["graph", "restore", &out_s, "--json"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!(v["sha256"], json!(sha));
    assert_eq!(
        b_out(&["graph", "restore", &out_s, "--json"]).0,
        1,
        "an existing graph is refused"
    );
    up(&b);
    let ws = call(&b, "get_workspace", json!({"graphId": "trip", "depth": 3}));
    assert!(
        ws["documents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["documentId"] == "plan" && d["parentId"] == json!(folder)),
        "{ws}"
    );
    assert_eq!(
        call(
            &b,
            "get_document_history",
            json!({"graphId": "trip", "documentId": "plan"})
        )["snapshotCount"],
        snaps
    );
    let rps = call(&b, "list_restore_points", json!({"graphId": "trip"}));
    assert!(
        rps["restorePoints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["label"] == "before"),
        "{rps}"
    );
    assert_eq!(
        call(
            &b,
            "read_document",
            json!({"graphId": "trip", "documentId": "plan"})
        )["created_at"],
        created
    );
    down(&b);
}

/// A write that names a block id twice, or an append that names an id the
/// document holds, warns on stderr and keeps its exit code (where the
/// engine reports it: `warnings` from c2e51a7; `existing_block_ids`).
#[test]
fn colliding_block_ids_warn_on_stderr() {
    let Some(bin) = gardend("colliding_block_ids_warn_on_stderr") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let u = UserHome::new("dup-ids");
    assert_eq!(
        run_json(&u, &["up", "--json"], &engine_args(&bin_s, free_port())).0,
        0
    );
    let go = |args: &[&str], stdin: &str| {
        let mut child = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(args)
            .args(["--garden-bin", &bin_s])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    assert_eq!(go(&["graph", "new", "g", "--json"], "").0, 0);
    let dup = r#"<paragraph data-block-id="block-same">a</paragraph><paragraph data-block-id="block-same">b</paragraph>"#;
    let (c, out, err) = go(
        &[
            "doc", "write", "d", "--graph", "g", "--format", "xml", "--json",
        ],
        dup,
    );
    assert_eq!(c, 0, "{out}{err}");
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    if v["warnings"].as_array().is_some_and(|w| !w.is_empty()) {
        assert!(
            err.contains("warning:") && err.contains("block-same"),
            "{err}"
        );
    }
    let (c, out, err) = go(
        &[
            "doc", "append", "d", "--graph", "g", "--format", "xml", "--json",
        ],
        r#"<paragraph data-block-id="block-same">c</paragraph>"#,
    );
    // Engines differ on an id the document already holds with other text.
    // Older ones skip the block silently (the CLI then warns itself); from
    // gardend 24701eb the engine refuses and names the id. Either way the
    // text is not added and the person is told which id collided.
    if c == 0 {
        let v: Value = serde_json::from_str(out.trim()).unwrap();
        if v["blocksInserted"] == 0 {
            assert!(
                err.contains("not inserted") && err.contains("block-same"),
                "{err}"
            );
        }
    } else {
        assert_eq!(c, 1, "{out}{err}");
        let said = format!("{out}{err}");
        assert!(
            said.contains("block-same") && said.contains("nothing was inserted"),
            "{said}"
        );
    }
    assert_eq!(run_json(&u, &["down", "--json"], &[]).0, 0);
}

/// A backup taken while the engine runs and a writer is writing is one point
/// in time: restored into a second home, every note the archive lists reads
/// back, they are a prefix of the writer's order, the restore point is
/// there, and a write lands. The archive names no source machine path, and
/// the temporary copy is gone. Skips on an engine without backup_graph.
#[test]
fn graph_backup_while_the_engine_runs_restores_whole() {
    let Some(bin) = gardend("graph_backup_while_the_engine_runs_restores_whole") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let a = UserHome::new("live-backup-a");
    let b = UserHome::new("live-backup-b");
    let eng = |_u: &UserHome| engine_args(&bin_s, free_port());
    assert_eq!(run_json(&a, &["up", "--json"], &eng(&a)).0, 0);
    let call = |u: &UserHome, tool: &str, args: Value| -> Value {
        let (c, v) = run_json(u, &["call", tool, &args.to_string(), "--json"], &[]);
        assert_eq!(c, 0, "{tool}: {v}");
        v["structuredContent"].clone()
    };
    call(
        &a,
        "create_graph",
        json!({"graph_id": "trip", "title": "Trip"}),
    );
    let write = |u: &UserHome, i: usize| {
        call(
            u,
            "write_document",
            json!({"graphId": "trip", "documentId": format!("n{i:03}"), "title": format!("n{i:03}"), "content": format!("Note {i}."), "format": "markdown"}),
        );
    };
    for i in 0..20 {
        write(&a, i);
    }
    call(
        &a,
        "create_restore_point",
        json!({"graphId": "trip", "label": "before"}),
    );
    let dir = a.0.join("out");
    std::fs::create_dir_all(&dir).unwrap();
    let out = dir.join("trip.tar.gz");
    let out_s = out.display().to_string();
    let backup = std::thread::scope(|sc| {
        let writer = sc.spawn(|| {
            for i in 20..60 {
                write(&a, i);
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(300));
        let r = a.json(&["graph", "backup", "trip", "--out", &out_s, "--json"]);
        writer.join().unwrap();
        r
    });
    let (c, v) = backup;
    if c != 0 && v["error"].as_str().is_some_and(|e| e.contains("too old")) {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this engine has no backup_graph"
        );
        return;
    }
    assert_eq!(c, 0, "{v}");
    assert!(
        v["via"]["copy"].as_str().unwrap().contains("backup_graph"),
        "{v}"
    );
    let left: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .collect();
    assert_eq!(
        left.len(),
        1,
        "only the archive is left beside it: {left:?}"
    );
    // No machine path of the source in any file of the archive.
    let bytes = std::fs::read(&out).unwrap();
    let mut ar = tar::Archive::new(flate2::read::GzDecoder::new(&bytes[..]));
    let src = a.0.display().to_string();
    let mut docs = Vec::new();
    for e in ar.entries().unwrap() {
        let mut e = e.unwrap();
        let p = e.path().unwrap().to_string_lossy().to_string();
        let mut data = Vec::new();
        std::io::Read::read_to_end(&mut e, &mut data).unwrap();
        assert!(
            !String::from_utf8_lossy(&data).contains(&src),
            "{p} names the source home"
        );
        if let Some(d) = p
            .strip_prefix("trip/documents/")
            .and_then(|r| r.strip_suffix("/document.json"))
        {
            docs.push(d.to_string());
        }
    }
    docs.sort();
    assert!(docs.len() >= 20, "{docs:?}");
    let expect: Vec<String> = (0..docs.len()).map(|i| format!("n{i:03}")).collect();
    assert_eq!(
        docs, expect,
        "one point in time: a prefix of the writer's order"
    );
    assert_eq!(a.json(&["down", "--json"]).0, 0);

    assert_eq!(run_json(&b, &["up", "--json"], &eng(&b)).0, 0);
    assert_eq!(b.json(&["down", "--json"]).0, 0);
    let (c, v) = b.json(&["graph", "restore", &out_s, "--json"]);
    assert_eq!(c, 0, "{v}");
    assert_eq!(run_json(&b, &["up", "--json"], &eng(&b)).0, 0);
    for d in &docs {
        let r = call(
            &b,
            "read_document",
            json!({"graphId": "trip", "documentId": d, "format": "markdown"}),
        );
        let n: usize = d[1..].parse().unwrap();
        assert_eq!(
            r["content"].as_str().unwrap().trim(),
            format!("Note {n}."),
            "{d}"
        );
    }
    let rps = call(&b, "list_restore_points", json!({"graphId": "trip"}));
    assert!(
        rps["restorePoints"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["label"] == "before"),
        "{rps}"
    );
    write(&b, 999);
    let r = call(
        &b,
        "read_document",
        json!({"graphId": "trip", "documentId": "n999", "format": "markdown"}),
    );
    assert_eq!(r["content"].as_str().unwrap().trim(), "Note 999.");
    assert_eq!(b.json(&["down", "--json"]).0, 0);
}

/// `graph restore --as <new>` while the archive's own id is free in the
/// home: every note, the restore point (and restoring to it works) and the
/// graph's creation time arrive under the new id, the original id is not
/// left behind, and the engine started for the copy is stopped again.
/// While the archive's own id is taken: exit 3 and nothing changes. Skips on
/// an engine whose duplicate_graph keeps no restore points.
#[test]
fn graph_restore_as_a_new_id() {
    let Some(bin) = gardend("graph_restore_as_a_new_id") else {
        return;
    };
    let bin_s = bin.display().to_string();
    let a = UserHome::new("as-a");
    let b = UserHome::new("as-b");
    let eng = || engine_args(&bin_s, free_port());
    let call = |u: &UserHome, tool: &str, args: Value| -> Value {
        let (c, v) = run_json(u, &["call", tool, &args.to_string(), "--json"], &[]);
        assert_eq!(c, 0, "{tool}: {v}");
        v["structuredContent"].clone()
    };
    assert_eq!(run_json(&a, &["up", "--json"], &eng()).0, 0);
    call(
        &a,
        "create_graph",
        json!({"graph_id": "trip", "title": "Trip"}),
    );
    for i in 1..=3 {
        call(
            &a,
            "write_document",
            json!({"graphId": "trip", "documentId": format!("n{i}"), "title": format!("n{i}"), "content": format!("Note {i}."), "format": "markdown"}),
        );
    }
    call(
        &a,
        "create_restore_point",
        json!({"graphId": "trip", "label": "before"}),
    );
    let created = call(&a, "list_graphs", json!({}))["graphs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["graph_id"] == "trip")
        .unwrap()["created_at"]
        .clone();
    assert_eq!(a.json(&["down", "--json"]).0, 0);
    let out = a.0.join("trip.tar.gz");
    let out_s = out.display().to_string();
    assert_eq!(
        run_json(
            &a,
            &["graph", "backup", "trip", "--out", &out_s, "--json"],
            &["--garden-bin".into(), bin_s.clone()]
        )
        .0,
        0
    );

    assert_eq!(run_json(&b, &["up", "--json"], &eng()).0, 0);
    assert_eq!(b.json(&["down", "--json"]).0, 0);
    let ga = ["--garden-bin".to_string(), bin_s.clone()];
    let (c, v) = run_json(
        &b,
        &["graph", "restore", &out_s, "--as", "journey", "--json"],
        &ga,
    );
    assert_eq!(c, 0, "{v}");
    if v["restorePointCount"] == 0 {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this engine's duplicate_graph keeps no restore points"
        );
        return;
    }
    assert!(
        sophia_home::live_record(&b.sophia_home()).is_none(),
        "the engine is stopped again"
    );
    let graphs = b.sophia_home().join("graphs");
    assert!(!graphs.join("trip").exists() && graphs.join("journey").exists());
    assert_eq!(run_json(&b, &["up", "--json"], &eng()).0, 0);
    for i in 1..=3 {
        let r = call(
            &b,
            "read_document",
            json!({"graphId": "journey", "documentId": format!("n{i}"), "format": "markdown"}),
        );
        assert_eq!(r["content"].as_str().unwrap().trim(), format!("Note {i}."));
    }
    let g = call(&b, "list_graphs", json!({}));
    assert_eq!(
        g["graphs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["graph_id"] == "journey")
            .unwrap()["created_at"],
        created
    );
    let rps = call(&b, "list_restore_points", json!({"graphId": "journey"}));
    let rp = rps["restorePoints"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["label"] == "before")
        .unwrap()["restorePointId"]
        .clone();
    let op = call(
        &b,
        "restore_to_restore_point",
        json!({"graphId": "journey", "restorePointId": rp}),
    )["operationId"]
        .clone();
    let mut phase = Value::Null;
    for _ in 0..100 {
        phase = call(
            &b,
            "get_restore_operation",
            json!({"graphId": "journey", "operationId": op}),
        )["phase"]
            .clone();
        if phase == "succeeded" || phase == "failed" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    assert_eq!(phase, "succeeded");
    assert_eq!(b.json(&["down", "--json"]).0, 0);

    // The archive's own id taken here: exit 3, nothing changes.
    assert_eq!(
        run_json(&b, &["graph", "restore", &out_s, "--json"], &ga).0,
        0
    );
    let snapshot = |d: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        let mut all = Vec::new();
        let mut stack = vec![d.to_path_buf()];
        while let Some(p) = stack.pop() {
            for e in std::fs::read_dir(&p).unwrap() {
                let e = e.unwrap();
                if e.file_type().unwrap().is_dir() {
                    stack.push(e.path());
                } else {
                    all.push((e.path(), std::fs::read(e.path()).unwrap()));
                }
            }
        }
        all.sort();
        all
    };
    // Lock files and the store's info logs are the engine's while it runs.
    let live_files = |d: &Path| -> Vec<(PathBuf, Vec<u8>)> {
        snapshot(d)
            .into_iter()
            .filter(|(p, _)| {
                let n = p.file_name().unwrap().to_string_lossy();
                !(n == "LOCK" || n == "LOG" || n.starts_with("LOG.old.") || n == ".lock")
            })
            .collect()
    };
    let before = live_files(&graphs.join("trip"));
    let tmp_before: Vec<_> = std::fs::read_dir(std::env::temp_dir())
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name())
        .filter(|n| n.to_string_lossy().starts_with("sophia-restore-"))
        .collect();
    let (c, v) = run_json(
        &b,
        &["graph", "restore", &out_s, "--as", "other", "--json"],
        &ga,
    );
    if c == 0 {
        // An engine that copies from a folder: beside the graph it came
        // from, which is unchanged; the copy reads; nothing temporary left.
        assert!(
            v["route"]
                .as_str()
                .unwrap()
                .contains("duplicate_graph_from_folder"),
            "{v}"
        );
        assert_eq!(v["restorePointCount"], 1, "{v}");
        assert_eq!(
            live_files(&graphs.join("trip")),
            before,
            "the live graph's files are unchanged"
        );
        assert!(
            sophia_home::live_record(&b.sophia_home()).is_none(),
            "the engine is stopped again"
        );
        let tmp_after: Vec<_> = std::fs::read_dir(std::env::temp_dir())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name())
            .filter(|n| n.to_string_lossy().starts_with("sophia-restore-"))
            .collect();
        assert_eq!(
            tmp_after.len(),
            tmp_before.len(),
            "no temporary folder left"
        );
        assert_eq!(run_json(&b, &["up", "--json"], &eng()).0, 0);
        let r = call(
            &b,
            "read_document",
            json!({"graphId": "other", "documentId": "n1", "format": "markdown"}),
        );
        assert_eq!(r["content"].as_str().unwrap().trim(), "Note 1.");
        let g = call(&b, "list_graphs", json!({}));
        assert_eq!(
            g["graphs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|g| g["graph_id"] == "other")
                .unwrap()["created_at"],
            created
        );
        assert_eq!(b.json(&["down", "--json"]).0, 0);
    } else {
        // An older engine: the archive's own id taken is exit 3, nothing changes.
        assert_eq!(c, 3, "{v}");
        assert!(
            v["error"].as_str().unwrap().contains("nothing changed"),
            "{v}"
        );
        assert_eq!(live_files(&graphs.join("trip")), before);
        assert!(!graphs.join("other").exists());
    }
}

/// `grapevine setup` asks for consent in words before anything starts:
/// without a terminal and without --allow-grapevine/--no-grapevine it
/// prints the question and exits 2, and no home is touched.
#[test]
fn grapevine_setup_asks_for_consent_before_anything() {
    let u = UserHome::new("grapevine-consent");
    let out = u.sophia(&["grapevine", "setup"]);
    assert_eq!(out.status.code(), Some(2));
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("Grapevine will write the chat into the graph `grapevine`"),
        "{text}"
    );
    assert!(text.contains("--allow-grapevine"), "{text}");
    assert!(!u.sophia_home().exists(), "nothing was started or written");
}

/// Without the chat services' folders, every grapevine verb says so plainly
/// and stops (exit 3). Skips when the engine under test carries them.
#[test]
fn grapevine_without_the_chat_services_exits_3() {
    let Some(bin) = gardend("grapevine_without_the_chat_services_exits_3") else {
        return;
    };
    if bin
        .parent()
        .is_some_and(|d| d.join("services/matrix/service.json").exists())
    {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED: this engine carries the chat services"
        );
        return;
    }
    let bin_s = bin.display().to_string();
    let u = UserHome::new("grapevine-none");
    let empty = u.0.join("no-services");
    std::fs::create_dir_all(&empty).unwrap();
    let e = engine_args(&bin_s, free_port());
    for verb in [
        &["grapevine", "setup", "--allow-grapevine"][..],
        &["grapevine", "status"],
        &["grapevine", "off"],
    ] {
        let mut args: Vec<&str> = verb.to_vec();
        args.push("--json");
        args.extend(e.iter().map(String::as_str));
        let out = u
            .cmd(env!("CARGO_BIN_EXE_sophia"))
            .args(&args)
            .env("GARDEN_SERVICES_DIR", &empty)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(3), "{verb:?}: {v}");
        assert!(
            v["error"].as_str().unwrap().contains("not installed"),
            "{v}"
        );
    }
    assert!(!u.sophia_home().join("services/matrix.autostart").exists());
    assert_eq!(u.json(&["down", "--json"]).0, 0);
}
