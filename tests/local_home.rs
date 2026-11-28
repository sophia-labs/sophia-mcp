//! `--backend local` against the REAL engine: one engine per home, attach
//! before start, and the client never writes or removes the discovery record.
//!
//! Needs a prebuilt `gardend` (one with the `serve` verb): set
//! `SOPHIA_TEST_GARDEND=/path/to/gardend`. Without it every test here prints a
//! skip line and passes. Each test uses its own temporary home and a free
//! port, and stops every engine it finds for that home when it ends.
//!
//! Linux only: engines are counted by reading `/proc`.
#![cfg(target_os = "linux")]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

const BOOT: Duration = Duration::from_secs(90);

fn gardend(test: &str) -> Option<PathBuf> {
    match std::env::var_os("SOPHIA_TEST_GARDEND").filter(|v| !v.is_empty()) {
        Some(path) => Some(PathBuf::from(path)),
        None => {
            // Straight to stderr, not `eprintln!`, so the line shows even
            // though the test harness captures output of passing tests.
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

/// A temporary home (and a fake user HOME beside it), with every engine
/// serving it stopped on drop.
struct TestHome {
    root: PathBuf,
    home: PathBuf,
    bin: PathBuf,
}

impl TestHome {
    fn new(tag: &str, bin: PathBuf) -> Self {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "sophia-mcp-local-home-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("user")).unwrap();
        // The home itself is left for the engine to create (owner-only).
        let home = root.join("home");
        TestHome { root, home, bin }
    }

    fn record_bytes(&self) -> Option<Vec<u8>> {
        std::fs::read(self.home.join(sophia_home::RECORD_FILE)).ok()
    }

    fn wait_live(&self) -> sophia_home::Record {
        let deadline = Instant::now() + BOOT;
        loop {
            if let Some(record) = sophia_home::live_record(&self.home) {
                return record;
            }
            assert!(Instant::now() < deadline, "no live engine for the home");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// `gardend serve` started by hand, detached, as a user would.
    fn serve(&self, port: u16) -> Child {
        Command::new(&self.bin)
            .args(["serve", "--profile"])
            .arg(&self.home)
            .args(["--port", &port.to_string()])
            .env_remove("GARDEN_LOOPBACK_TOKEN")
            .env_remove("GARDEN_PROFILE_DIR")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .unwrap()
    }

    /// Engine processes for this home: the gardend binary with the home on
    /// its command line (`serve --profile <home>`) or in its
    /// `GARDEN_PROFILE_DIR` (an `--ephemeral` engine). Zombies excluded.
    fn engines(&self) -> Vec<u32> {
        let bin = std::fs::canonicalize(&self.bin).unwrap();
        let home = self.home.as_os_str().as_encoded_bytes().to_vec();
        let mut env_needle = b"GARDEN_PROFILE_DIR=".to_vec();
        env_needle.extend_from_slice(&home);
        let mut out = Vec::new();
        for entry in std::fs::read_dir("/proc").unwrap().flatten() {
            let Some(pid) = entry
                .file_name()
                .to_str()
                .and_then(|s| s.parse::<u32>().ok())
            else {
                continue;
            };
            let dir = entry.path();
            if std::fs::canonicalize(dir.join("exe")).ok().as_deref() != Some(bin.as_path()) {
                continue;
            }
            if !sophia_home::pid_alive(pid) {
                continue;
            }
            let cmdline = std::fs::read(dir.join("cmdline")).unwrap_or_default();
            let environ = std::fs::read(dir.join("environ")).unwrap_or_default();
            let in_args = cmdline.split(|b| *b == 0).any(|a| a == home.as_slice());
            let in_env = environ
                .split(|b| *b == 0)
                .any(|e| e == env_needle.as_slice());
            if in_args || in_env {
                out.push(pid);
            }
        }
        out.sort();
        out
    }

    /// Poll until exactly `n` engines serve the home (a start that lost a
    /// race takes a moment to exit), or the deadline passes. Returns the last
    /// observation.
    fn settle_engines(&self, n: usize) -> Vec<u32> {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let engines = self.engines();
            if engines.len() == n || Instant::now() >= deadline {
                return engines;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn client(&self, port: u16, extra: &[&str]) -> Client {
        Client::spawn(self, port, extra)
    }

    fn url(&self) -> (ExitStatus, String) {
        let out = Command::new(&self.bin)
            .args(["url", "--profile"])
            .arg(&self.home)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (
            out.status,
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        let engines = self.engines();
        for pid in &engines {
            unsafe { libc::kill(*pid as libc::pid_t, libc::SIGTERM) };
        }
        let deadline = Instant::now() + Duration::from_secs(15);
        while !self.engines().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(100));
        }
        for pid in self.engines() {
            unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) };
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A `sophia-mcp --backend local` process driven over stdio.
struct Client {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: mpsc::Receiver<String>,
    stderr_path: PathBuf,
    next_id: u64,
}

impl Client {
    fn spawn(home: &TestHome, port: u16, extra: &[&str]) -> Client {
        static N: AtomicU64 = AtomicU64::new(0);
        let stderr_path = home.root.join(format!(
            "client-{}.stderr",
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let mut child = Command::new(env!("CARGO_BIN_EXE_sophia-mcp"))
            .args(["--backend", "local", "--profile-dir"])
            .arg(&home.home)
            .arg("--garden-bin")
            .arg(&home.bin)
            .args(["--local-port", &port.to_string()])
            .args(["--local-health-timeout", "90"])
            .args(extra)
            .env("HOME", home.root.join("user"))
            .env("SOPHIA_MCP_NO_UPDATE_CHECK", "1")
            .env("SOPHIA_MCP_LOG", "info")
            .env("NO_COLOR", "1")
            .env_remove("SOPHIA_HOME")
            .env_remove("XDG_DATA_HOME")
            .env_remove("SOPHIA_DOOR")
            .env_remove("SOPHIA_TOKEN")
            .env_remove("SOPHIA_MCP_BACKEND")
            .env_remove("SOPHIA_MCP_PROFILE_DIR")
            .env_remove("GARDEN_PROFILE_DIR")
            .env_remove("GARDEN_LOOPBACK_TOKEN")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(std::fs::File::create(&stderr_path).unwrap())
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let stdin = child.stdin.take();
        Client {
            child,
            stdin,
            lines,
            stderr_path,
            next_id: 1,
        }
    }

    fn stderr(&self) -> String {
        std::fs::read_to_string(&self.stderr_path).unwrap_or_default()
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let stdin = self.stdin.as_mut().expect("stdin open");
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let deadline = Instant::now() + BOOT + Duration::from_secs(30);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|e| {
                panic!(
                    "no answer to {method} ({e}); client stderr:\n{}",
                    self.stderr()
                )
            });
            let value: Value = serde_json::from_str(&line).unwrap();
            if value.get("id") == Some(&json!(id)) {
                assert!(
                    value.get("error").is_none(),
                    "{method} failed: {value}; stderr:\n{}",
                    self.stderr()
                );
                return value["result"].clone();
            }
        }
    }

    /// `initialize` and `tools/list`: proves the client reached an engine
    /// and is authenticated to it.
    fn handshake(&mut self) {
        let init = self.request(
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "local-home-test", "version": "0"}}),
        );
        assert!(init.get("serverInfo").is_some(), "{init}");
        let tools = self.request("tools/list", json!({}));
        let n = tools["tools"].as_array().map(Vec::len).unwrap_or(0);
        assert!(n > 0, "the engine's tool catalog is empty: {tools}");
    }

    fn wait_exit(&mut self) -> ExitStatus {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "client did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Close stdin (the MCP client went away) and wait for the exit.
    fn close(mut self) -> ExitStatus {
        drop(self.stdin.take());
        self.wait_exit()
    }

    /// SIGTERM (how MCP hosts usually stop a stdio server) and wait.
    fn terminate(mut self) -> ExitStatus {
        unsafe { libc::kill(self.child.id() as libc::pid_t, libc::SIGTERM) };
        self.wait_exit()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// Stop an engine this test started by hand: SIGTERM, then reap it.
fn stop(mut child: Child) {
    unsafe { libc::kill(child.id() as libc::pid_t, libc::SIGTERM) };
    child.wait().unwrap();
}

/// A pid that belonged to a process that has exited.
fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    child.wait().unwrap();
    pid
}

// (a) A user's `gardend serve` is running: the client attaches; the record
// is still there afterwards and `gardend url` still works.
#[test]
fn attaches_to_a_running_serve_and_leaves_its_record() {
    let Some(bin) = gardend("attaches_to_a_running_serve_and_leaves_its_record") else {
        return;
    };
    let t = TestHome::new("attach", bin);
    let port = free_port();
    let mut serve = t.serve(port);
    let record = t.wait_live();
    assert_eq!(record.pid, Some(serve.id()));
    let before = t.record_bytes().unwrap();

    // A different --local-port on the client: attaching must ignore it.
    let mut client = t.client(free_port(), &[]);
    client.handshake();
    let stderr = client.stderr();
    assert!(client.close().success());

    assert!(
        stderr.contains("attaching to the engine serving this home"),
        "{stderr}"
    );
    assert_eq!(
        t.record_bytes().as_deref(),
        Some(before.as_slice()),
        "the record must still exist, unchanged"
    );
    assert_eq!(
        t.engines(),
        vec![serve.id()],
        "still exactly the user's engine"
    );
    assert!(
        serve.try_wait().unwrap().is_none(),
        "the user's engine kept running"
    );
    let (status, url) = t.url();
    assert!(status.success(), "gardend url failed");
    assert!(
        url.contains(&format!("http://127.0.0.1:{port}/#key=")),
        "gardend url printed: {url}"
    );
    stop(serve);
}

// (b) Two clients at once, no engine yet: exactly one engine for the home,
// and both clients work.
#[test]
fn two_clients_at_once_make_exactly_one_engine() {
    let Some(bin) = gardend("two_clients_at_once_make_exactly_one_engine") else {
        return;
    };
    let t = TestHome::new("race", bin);
    let port = free_port();
    let mut a = t.client(port, &[]);
    let mut b = t.client(port, &[]);
    a.handshake();
    b.handshake();

    let engines = t.settle_engines(1);
    assert_eq!(engines.len(), 1, "engines for the home: {engines:?}");
    let record = sophia_home::live_record(&t.home).expect("live record");
    assert_eq!(record.pid, Some(engines[0]));

    let (sa, sb) = (a.stderr(), b.stderr());
    let started = [&sa, &sb]
        .iter()
        .filter(|s| s.contains("Started { pid"))
        .count();
    assert_eq!(
        started, 1,
        "exactly one client started the engine\na:\n{sa}\nb:\n{sb}"
    );
    assert!(a.close().success());
    assert!(b.close().success());
    // The shared engine is left running when its clients exit.
    assert_eq!(t.engines(), engines, "a:\n{sa}\nb:\n{sb}");
    assert!(sophia_home::live_record(&t.home).is_some());
}

// (c) No engine: the first client starts one, the second attaches to it.
#[test]
fn first_client_starts_the_engine_and_the_second_attaches() {
    let Some(bin) = gardend("first_client_starts_the_engine_and_the_second_attaches") else {
        return;
    };
    let t = TestHome::new("first-second", bin);
    assert!(t.engines().is_empty());
    let port = free_port();

    let mut first = t.client(port, &[]);
    first.handshake();
    let engines = t.settle_engines(1);
    assert_eq!(engines.len(), 1, "{engines:?}");
    let record = sophia_home::live_record(&t.home).expect("live record");
    assert_eq!(record.pid, Some(engines[0]));
    assert_eq!(record.port, port);
    assert!(first.stderr().contains("Started"), "{}", first.stderr());
    let before = t.record_bytes().unwrap();

    let mut second = t.client(free_port(), &[]);
    second.handshake();
    assert!(
        second
            .stderr()
            .contains("attaching to the engine serving this home"),
        "{}",
        second.stderr()
    );
    assert_eq!(
        t.engines(),
        engines,
        "the second client must not start another"
    );
    assert_eq!(t.record_bytes().unwrap(), before);

    // The first client leaving does not take the engine from the second.
    assert!(first.close().success());
    second.request("tools/list", json!({}));
    assert!(second.close().success());
    assert_eq!(t.engines(), engines, "shared engine left running");
}

// (d) A stale record (dead pid) is replaced by the new engine's; a live
// record is byte-identical before and after a client runs.
#[test]
fn stale_record_is_replaced_and_live_record_is_untouched() {
    let Some(bin) = gardend("stale_record_is_replaced_and_live_record_is_untouched") else {
        return;
    };
    let t = TestHome::new("stale", bin);
    // Make the home with a real engine run, then leave a stale record whose
    // pid is dead and whose port is closed.
    let mut first = t.serve(free_port());
    t.wait_live();
    unsafe { libc::kill(first.id() as libc::pid_t, libc::SIGTERM) };
    first.wait().unwrap();
    let dead = dead_pid();
    let closed = free_port();
    let stale = format!(
        r#"{{"port":{closed},"apiUrl":"http://127.0.0.1:{closed}","mcpUrl":"http://127.0.0.1:{closed}/mcp","token":"stale","pid":{dead}}}"#
    );
    std::fs::write(t.home.join(sophia_home::RECORD_FILE), &stale).unwrap();
    assert!(sophia_home::live_record(&t.home).is_none());

    let port = free_port();
    let mut client = t.client(port, &[]);
    client.handshake();
    let record = sophia_home::live_record(&t.home).expect("a live record replaced the stale one");
    assert_ne!(record.pid, Some(dead));
    assert_eq!(record.port, port);
    assert_eq!(t.settle_engines(1), vec![record.pid.unwrap()]);
    assert!(client.close().success());

    // Live record: byte-identical across a client's whole run.
    let before = t.record_bytes().unwrap();
    let mut again = t.client(free_port(), &[]);
    again.handshake();
    assert_eq!(t.record_bytes().unwrap(), before, "during the run");
    assert!(again.terminate().success());
    assert_eq!(t.record_bytes().unwrap(), before, "after the run");
    assert_eq!(t.engines(), vec![record.pid.unwrap()]);
}

fn assert_gone(pid: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Path::new(&format!("/proc/{pid}")).exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !Path::new(&format!("/proc/{pid}")).exists(),
        "engine pid {pid} is still there"
    );
}

// (e) --ephemeral leaves no process behind, whether the MCP host closes
// stdin or sends SIGTERM.
#[test]
fn ephemeral_leaves_no_process_behind() {
    let Some(bin) = gardend("ephemeral_leaves_no_process_behind") else {
        return;
    };
    let t = TestHome::new("ephemeral", bin);
    for how in ["close-stdin", "sigterm"] {
        let mut client = t.client(free_port(), &["--ephemeral"]);
        client.handshake();
        let engines = t.engines();
        assert_eq!(engines.len(), 1, "{how}: {engines:?}");
        let record = sophia_home::live_record(&t.home).expect("live record");
        assert_eq!(record.pid, Some(engines[0]));
        let stderr_path = client.stderr_path.clone();
        let status = match how {
            "close-stdin" => client.close(),
            _ => client.terminate(),
        };
        assert!(status.success(), "{how}: client exit {status}");
        assert_gone(engines[0]);
        assert!(t.engines().is_empty(), "{how}: {:?}", t.engines());
        let stderr = std::fs::read_to_string(stderr_path).unwrap();
        assert!(stderr.contains("private engine stopped"), "{how}: {stderr}");
    }
}

// --ephemeral refuses a home a live engine serves (one engine per home), and
// leaves that engine and its record alone.
#[test]
fn ephemeral_refuses_a_served_home() {
    let Some(bin) = gardend("ephemeral_refuses_a_served_home") else {
        return;
    };
    let t = TestHome::new("ephemeral-refuses", bin);
    let serve = t.serve(free_port());
    let serve_pid = serve.id();
    t.wait_live();
    let before = t.record_bytes().unwrap();
    let mut client = t.client(free_port(), &["--ephemeral"]);
    let status = client.wait_exit();
    assert!(!status.success());
    assert!(
        client.stderr().contains("one engine per home"),
        "{}",
        client.stderr()
    );
    assert_eq!(t.record_bytes().unwrap(), before);
    assert_eq!(t.engines(), vec![serve_pid]);
    stop(serve);
}
