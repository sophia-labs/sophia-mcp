//! `scripts/install.sh` against a local static server serving a fake
//! release laid out as GitHub Releases does (release.json, SHA256SUMS, one
//! tar.gz per target holding `sophia` and `sophia-mcp`). The fake binaries
//! are shell scripts; nothing real is downloaded.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use sha2::{Digest, Sha256};
use sophia_mcp::update;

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
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
            break;
        }
    }
    let path = request_line.split_whitespace().nth(1).unwrap_or("/");
    let (status, payload) = match std::fs::read(root.join(path.trim_start_matches('/'))) {
        Ok(bytes) if !path.contains("..") => ("200 OK", bytes),
        _ => ("404 Not Found", b"not found".to_vec()),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        payload.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(&payload);
}

struct Temp(PathBuf);
impl Temp {
    fn new(tag: &str) -> Self {
        static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "sophia-install-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Temp(d)
    }
}
impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Publish sophia `version` under `root`; `tamper` publishes a wrong checksum.
fn publish(root: &Path, version: &str, tamper: bool) {
    let target = update::current_target().unwrap();
    let top = format!("sophia-mcp-v{version}-{target}");
    let asset = format!("{top}.tar.gz");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    for name in ["sophia", "sophia-mcp"] {
        let script = format!("#!/bin/sh\necho '{name} {version}'\n");
        let mut h = tar::Header::new_gnu();
        h.set_size(script.len() as u64);
        h.set_mode(0o755);
        h.set_cksum();
        tar.append_data(&mut h, format!("{top}/{name}"), script.as_bytes())
            .unwrap();
    }
    let tarball = tar.into_inner().unwrap().finish().unwrap();
    let digest: String = if tamper {
        "0".repeat(64)
    } else {
        Sha256::digest(&tarball)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    };
    let dir = root.join(format!("releases/download/v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&asset), &tarball).unwrap();
    std::fs::write(dir.join("SHA256SUMS"), format!("{digest}  {asset}\n")).unwrap();
    // Pretty-printed, as `jq` writes it in the release workflow.
    let manifest = serde_json::json!({
        "name": "sophia-mcp", "version": version, "assets": { target: asset }
    });
    let latest = root.join("releases/latest/download");
    std::fs::create_dir_all(&latest).unwrap();
    std::fs::write(
        latest.join("release.json"),
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .unwrap();
}

fn script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/install.sh")
}

fn install(home: &Path, base: &str, dir: Option<&Path>, path: &str) -> Output {
    let mut c = Command::new("/bin/sh");
    c.arg(script())
        .env_clear()
        .env("HOME", home)
        .env("PATH", path)
        .env("TMPDIR", home)
        .env("SOPHIA_MCP_UPDATE_URL", base)
        .env("NO_PROXY", "127.0.0.1,localhost")
        .env("no_proxy", "127.0.0.1,localhost")
        .stdin(Stdio::null());
    if let Some(d) = dir {
        c.env("SOPHIA_INSTALL_DIR", d);
    }
    c.output().unwrap()
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn installs_verifies_is_idempotent_and_prints_the_path_line() {
    let root = Temp::new("release");
    publish(&root.0, "9.9.9", false);
    let base = serve(root.0.clone());
    let home = Temp::new("home");

    // Default directory: ~/.local/bin, which is not on PATH here.
    let out = install(&home.0, &base, None, "/usr/bin:/bin");
    assert!(out.status.success(), "{}", text(&out.stderr));
    let bin = home.0.join(".local/bin");
    for name in ["sophia", "sophia-mcp"] {
        let f = bin.join(name);
        let mode = std::fs::metadata(&f).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755, "{name}");
        let v = Command::new(&f).arg("--version").output().unwrap();
        assert_eq!(text(&v.stdout).trim(), format!("{name} 9.9.9"));
    }
    assert!(text(&out.stderr).contains("Installed sophia 9.9.9"));
    assert_eq!(
        text(&out.stdout).trim(),
        format!("export PATH=\"{}:$PATH\"", bin.display())
    );

    // Again: nothing changes.
    let before = std::fs::metadata(bin.join("sophia"))
        .unwrap()
        .modified()
        .unwrap();
    let out = install(&home.0, &base, None, "/usr/bin:/bin");
    assert!(out.status.success());
    assert!(
        text(&out.stderr).contains("already installed"),
        "{}",
        text(&out.stderr)
    );
    let after = std::fs::metadata(bin.join("sophia"))
        .unwrap()
        .modified()
        .unwrap();
    assert_eq!(before, after);
    // No staging files left beside the binaries.
    let mut names: Vec<String> = std::fs::read_dir(&bin)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, vec!["sophia", "sophia-mcp"]);

    // SOPHIA_INSTALL_DIR on PATH: installed there, no PATH line.
    let custom = home.0.join("tools");
    let path = format!("{}:/usr/bin:/bin", custom.display());
    let out = install(&home.0, &base, Some(&custom), &path);
    assert!(out.status.success(), "{}", text(&out.stderr));
    assert!(custom.join("sophia").is_file());
    assert_eq!(text(&out.stdout).trim(), "");
}

#[test]
fn a_checksum_mismatch_installs_nothing() {
    let root = Temp::new("tampered");
    publish(&root.0, "9.9.8", true);
    let base = serve(root.0.clone());
    let home = Temp::new("home-tampered");
    let out = install(&home.0, &base, None, "/usr/bin:/bin");
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stderr).contains("checksum mismatch"),
        "{}",
        text(&out.stderr)
    );
    assert!(!home.0.join(".local/bin/sophia").exists());
    // Its temporary directory is gone too.
    let left: Vec<_> = std::fs::read_dir(&home.0)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|n| n.to_string_lossy().starts_with("sophia-install."))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// With no `sha256sum`, the script checks with `shasum`.
#[test]
fn shasum_is_used_when_sha256sum_is_missing() {
    let Some(shasum) = ["/usr/bin/shasum", "/bin/shasum"]
        .iter()
        .find(|p| Path::new(p).exists())
    else {
        let _ = writeln!(std::io::stderr(), "SKIPPED: no shasum on this machine");
        return;
    };
    let root = Temp::new("shasum");
    publish(&root.0, "9.9.7", false);
    let base = serve(root.0.clone());
    let home = Temp::new("home-shasum");
    // A PATH of only the tools the script uses, without sha256sum.
    let tools = home.0.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    for t in [
        "sh", "uname", "curl", "mktemp", "tr", "sed", "awk", "cut", "tar", "gzip", "find", "head",
        "dirname", "mkdir", "cp", "chmod", "mv", "rm", "perl",
    ] {
        if let Some(p) = ["/usr/bin", "/bin"]
            .iter()
            .map(|d| Path::new(d).join(t))
            .find(|p| p.exists())
        {
            std::os::unix::fs::symlink(p, tools.join(t)).unwrap();
        }
    }
    std::os::unix::fs::symlink(shasum, tools.join("shasum")).unwrap();
    let out = install(&home.0, &base, None, &tools.display().to_string());
    assert!(out.status.success(), "{}", text(&out.stderr));
    let v = Command::new(home.0.join(".local/bin/sophia"))
        .output()
        .unwrap();
    assert_eq!(text(&v.stdout).trim(), "sophia 9.9.7");
}
