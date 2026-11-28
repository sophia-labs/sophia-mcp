//! Self-update against a real local HTTP server serving a real release: a
//! gzipped tarball, a SHA256SUMS file, and a release.json — the same static
//! layout GitHub Releases serves. Also proves the startup check never touches
//! stdout (the MCP JSON-RPC channel).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use sha2::{Digest, Sha256};
use sophia_mcp::update::{self, UpdateOutcome};

/// A minimal static file server: GET serves files under `root`; POST /mcp
/// answers JSON-RPC `initialize` like a Garden backend would.
fn serve(root: PathBuf) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let root = root.clone();
            std::thread::spawn(move || handle(stream, &root));
        }
    });
    format!("http://{addr}")
}

fn handle(mut stream: TcpStream, root: &Path) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() {
        return;
    }
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_length = v.trim().parse().unwrap_or(0);
            }
        }
    }
    let mut body = vec![0u8; content_length];
    let _ = reader.read_exact(&mut body);
    let mut parts = request_line.split_whitespace();
    let (method, path) = (parts.next().unwrap_or(""), parts.next().unwrap_or("/"));
    let (status, payload, ctype) = if method == "POST" && path == "/mcp" {
        let req: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        let reply = serde_json::json!({"jsonrpc":"2.0","id":req["id"],"result":{"capabilities":{"tools":{}}}});
        ("200 OK", reply.to_string().into_bytes(), "application/json")
    } else {
        match std::fs::read(root.join(path.trim_start_matches('/'))) {
            Ok(bytes) if !path.contains("..") => ("200 OK", bytes, "application/octet-stream"),
            _ => ("404 Not Found", b"not found".to_vec(), "text/plain"),
        }
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nContent-Type: {ctype}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&payload);
}

static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Removes a temporary directory when the test ends.
struct Cleanup(PathBuf);
impl Drop for Cleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sophia-mcp-update-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Publish a fake-but-real release `version` under `root` whose binary is a
/// shell script printing `sophia-mcp <version>`. `corrupt` publishes a wrong checksum.
fn publish_release(root: &Path, version: &str, corrupt: bool) {
    let target = update::current_target().expect("test platform has release builds");
    let asset = format!("sophia-mcp-v{version}-{target}.tar.gz");
    let script = format!("#!/bin/sh\necho 'sophia-mcp {version}'\n");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut header = tar::Header::new_gnu();
    header.set_size(script.len() as u64);
    header.set_mode(0o755);
    header.set_cksum();
    tar.append_data(
        &mut header,
        format!("sophia-mcp-v{version}-{target}/sophia-mcp"),
        script.as_bytes(),
    )
    .unwrap();
    let tarball = tar.into_inner().unwrap().finish().unwrap();
    let mut digest: String = Sha256::digest(&tarball)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if corrupt {
        digest = "0".repeat(64);
    }
    let dir = root.join(format!("releases/download/v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&asset), &tarball).unwrap();
    std::fs::write(dir.join("SHA256SUMS"), format!("{digest}  {asset}\n")).unwrap();
    let manifest = serde_json::json!({
        "name": "sophia-mcp", "version": version, "assets": { target: asset }
    });
    let latest = root.join("releases/latest/download");
    std::fs::create_dir_all(&latest).unwrap();
    std::fs::write(latest.join("release.json"), manifest.to_string()).unwrap();
}

fn fake_installed_exe(dir: &Path) -> PathBuf {
    let exe = dir.join("sophia-mcp");
    std::fs::write(&exe, "#!/bin/sh\necho 'sophia-mcp 0.0.1'\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    exe
}

#[cfg(unix)]
#[tokio::test]
async fn check_then_install_replaces_the_binary_after_verifying_its_checksum() {
    let root = tempdir("release");
    let _cleanup_root = Cleanup(root.clone());
    publish_release(&root, "9.9.9", false);
    let base = serve(root);
    let install = tempdir("install");
    let _cleanup_install = Cleanup(install.clone());
    let exe = fake_installed_exe(&install);

    let checked = update::run_update(&base, &exe, "0.5.0", true)
        .await
        .unwrap();
    assert_eq!(
        checked,
        UpdateOutcome::Available {
            latest: "9.9.9".into()
        }
    );
    assert!(std::fs::read_to_string(&exe).unwrap().contains("0.0.1"));

    let installed = update::run_update(&base, &exe, "0.5.0", false)
        .await
        .unwrap();
    assert!(matches!(installed, UpdateOutcome::Installed { ref latest, .. } if latest == "9.9.9"));
    let out = Command::new(&exe).output().unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        "sophia-mcp 9.9.9"
    );

    let again = update::run_update(&base, &exe, "9.9.9", false)
        .await
        .unwrap();
    assert_eq!(
        again,
        UpdateOutcome::UpToDate {
            latest: "9.9.9".into()
        }
    );
    // No staging debris left next to the binary.
    assert_eq!(std::fs::read_dir(&install).unwrap().count(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn checksum_mismatch_refuses_and_leaves_the_binary_alone() {
    let root = tempdir("corrupt");
    let _cleanup_root = Cleanup(root.clone());
    publish_release(&root, "9.9.9", true);
    let base = serve(root);
    let install = tempdir("install-corrupt");
    let _cleanup_install = Cleanup(install.clone());
    let exe = fake_installed_exe(&install);
    let err = update::run_update(&base, &exe, "0.5.0", false)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("checksum mismatch"), "{err:#}");
    assert!(std::fs::read_to_string(&exe).unwrap().contains("0.0.1"));
    assert_eq!(std::fs::read_dir(&install).unwrap().count(), 1);
}

#[test]
fn update_check_subcommand_reports_a_newer_release() {
    let root = tempdir("cli");
    let _cleanup_root = Cleanup(root.clone());
    publish_release(&root, "9.9.9", false);
    let base = serve(root);
    let out = Command::new(env!("CARGO_BIN_EXE_sophia-mcp"))
        .args(["update", "--check"])
        .env("SOPHIA_MCP_UPDATE_URL", &base)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("sophia-mcp 9.9.9 available"),
        "stdout: {stdout}"
    );
}

/// The startup notice goes to stderr; stdout carries only JSON-RPC; the check
/// runs at most once per day (a second start with the same cache is silent).
#[test]
fn startup_check_writes_only_to_stderr_and_only_once_a_day() {
    let root = tempdir("stdout");
    let _cleanup_root = Cleanup(root.clone());
    publish_release(&root, "9.9.9", false);
    let base = serve(root);
    let cache = tempdir("cache");
    let _cleanup_cache = Cleanup(cache.clone());

    let run = |expect_notice: bool| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_sophia-mcp"))
            .args(["--backend", &format!("{base}/mcp")])
            .env("SOPHIA_MCP_UPDATE_URL", &base)
            .env("SOPHIA_MCP_CACHE_DIR", &cache)
            .env_remove("SOPHIA_MCP_NO_UPDATE_CHECK")
            .env_remove("CI")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin
            .write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{}}\n")
            .unwrap();
        // Keep stdin open until the check has had its chance to speak.
        let stderr = child.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = String::new();
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if line.contains("available (you have") {
                    let _ = tx.send(());
                }
                all.push_str(&line);
                all.push('\n');
            }
            all
        });
        let saw_notice = rx.recv_timeout(Duration::from_secs(if expect_notice { 15 } else { 3 }));
        assert_eq!(saw_notice.is_ok(), expect_notice);
        drop(stdin);
        let mut stdout = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        child.wait().unwrap();
        assert!(!stdout.trim().is_empty(), "initialize must be answered");
        for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
            let v: serde_json::Value = serde_json::from_str(line)
                .unwrap_or_else(|e| panic!("non-JSON on stdout ({e}): {line:?}"));
            assert_eq!(v["jsonrpc"], "2.0", "stdout line is not JSON-RPC: {line}");
        }
        assert!(!stdout.contains("available"));
    };
    run(true);
    assert!(cache.join("update-check.json").exists());
    run(false);
}

/// A release carrying both binaries (`names` -> what each one's `--version`
/// prints), like the release workflow writes.
fn publish_pair(root: &Path, version: &str, prints: &[(&str, &str)]) {
    let target = update::current_target().unwrap();
    let top = format!("sophia-mcp-v{version}-{target}");
    let asset = format!("{top}.tar.gz");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for (name, says) in prints {
        let script = format!("#!/bin/sh\necho '{says}'\n");
        let mut h = tar::Header::new_gnu();
        h.set_size(script.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        tar.append_data(&mut h, format!("{top}/{name}"), script.as_bytes())
            .unwrap();
    }
    let tarball = tar.into_inner().unwrap().finish().unwrap();
    let digest: String = Sha256::digest(&tarball)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let dir = root.join(format!("releases/download/v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&asset), &tarball).unwrap();
    std::fs::write(dir.join("SHA256SUMS"), format!("{digest}  {asset}\n")).unwrap();
    let latest = root.join("releases/latest/download");
    std::fs::create_dir_all(&latest).unwrap();
    std::fs::write(
        latest.join("release.json"),
        serde_json::json!({"name": "sophia-mcp", "version": version, "assets": {target: asset}})
            .to_string(),
    )
    .unwrap();
}

#[cfg(unix)]
fn installed(dir: &Path, name: &str, says: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\necho '{says}'\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[cfg(unix)]
fn says(p: &Path) -> String {
    String::from_utf8_lossy(&Command::new(p).output().unwrap().stdout)
        .trim()
        .to_string()
}

/// `sophia mcp update` run from `sophia` replaces both binaries side by
/// side, each with its own bytes; from either one the result is the same.
#[cfg(unix)]
#[tokio::test]
async fn an_update_replaces_each_binary_of_the_pair_with_its_own() {
    for runner in ["sophia", "sophia-mcp"] {
        let root = tempdir("pair");
        let _c = Cleanup(root.clone());
        publish_pair(
            &root,
            "9.9.9",
            &[
                ("sophia-mcp", "sophia-mcp 9.9.9"),
                ("sophia", "sophia 9.9.9"),
            ],
        );
        let base = serve(root.clone());
        let install = tempdir("pair-install");
        let _c2 = Cleanup(install.clone());
        let s = installed(&install, "sophia", "sophia 0.7.0");
        let m = installed(&install, "sophia-mcp", "sophia-mcp 0.7.0");
        let exe = if runner == "sophia" { &s } else { &m };
        let out = update::run_update(&base, exe, "0.7.0", false)
            .await
            .unwrap();
        let UpdateOutcome::Installed {
            replaced, skipped, ..
        } = out
        else {
            panic!("{out:?}")
        };
        assert_eq!(replaced.len(), 2, "{replaced:?}");
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(says(&s), "sophia 9.9.9", "run from {runner}");
        assert_eq!(says(&m), "sophia-mcp 9.9.9", "run from {runner}");
        assert_eq!(
            std::fs::read_dir(&install).unwrap().count(),
            2,
            "no staging or backup left"
        );
    }
}

/// Only one of the two installed: it alone is replaced and the other is
/// named as skipped. A stage that reports the wrong name: nothing changes.
#[cfg(unix)]
#[tokio::test]
async fn a_lone_binary_is_updated_alone_and_a_bad_stage_changes_nothing() {
    let root = tempdir("lone");
    let _c = Cleanup(root.clone());
    publish_pair(
        &root,
        "9.9.9",
        &[
            ("sophia-mcp", "sophia-mcp 9.9.9"),
            ("sophia", "sophia 9.9.9"),
        ],
    );
    let base = serve(root.clone());
    let install = tempdir("lone-install");
    let _c2 = Cleanup(install.clone());
    let s = installed(&install, "sophia", "sophia 0.7.0");
    let out = update::run_update(&base, &s, "0.7.0", false).await.unwrap();
    let UpdateOutcome::Installed {
        replaced, skipped, ..
    } = out
    else {
        panic!()
    };
    assert_eq!(
        replaced.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(),
        vec!["sophia"]
    );
    assert!(
        skipped[0].starts_with("sophia-mcp: not beside"),
        "{skipped:?}"
    );
    assert!(!install.join("sophia-mcp").exists());
    assert_eq!(says(&s), "sophia 9.9.9");

    // The release's sophia claims to be sophia-mcp: refused before any rename.
    let bad = tempdir("bad");
    let _c3 = Cleanup(bad.clone());
    publish_pair(
        &bad,
        "9.9.8",
        &[
            ("sophia-mcp", "sophia-mcp 9.9.8"),
            ("sophia", "sophia-mcp 9.9.8"),
        ],
    );
    let base = serve(bad.clone());
    let dir = tempdir("bad-install");
    let _c4 = Cleanup(dir.clone());
    let s = installed(&dir, "sophia", "sophia 0.7.0");
    let m = installed(&dir, "sophia-mcp", "sophia-mcp 0.7.0");
    let err = update::run_update(&base, &m, "0.7.0", false)
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("nothing was replaced"),
        "{err:#}"
    );
    assert_eq!(says(&s), "sophia 0.7.0");
    assert_eq!(says(&m), "sophia-mcp 0.7.0");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "no stage left");
}
