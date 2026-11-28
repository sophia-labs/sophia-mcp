//! Fetching an engine when none is installed, against a real local HTTP
//! server serving a release exactly as GitHub Releases lays it out:
//! `releases/latest/download/release.json`, and under
//! `releases/download/v<version>/` the tarball and its `SHA256SUMS`. The
//! tarball holds a tiny fake `gardend` (a shell script) with `ui/` and
//! `services/` beside it. The real engine is never downloaded.
//!
//! The last test also needs SOPHIA_TEST_GARDEND: its fake `gardend` script
//! hands every call to the real engine, so `sophia up` fetches, starts and
//! attaches end to end.
#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use sha2::{Digest, Sha256};
use sophia_mcp::{engines, update};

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
        "sophia-engine-fetch-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

enum Tamper {
    None,
    Checksum,
    Traversal,
}

/// Publish engine release `version` under `root` whose `gardend` is `script`.
fn publish(root: &Path, version: &str, script: &str, tamper: Tamper) {
    let target = update::current_target().expect("test platform has release builds");
    let top = format!("gardend-v{version}-{target}");
    let asset = format!("{top}.tar.gz");
    let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
        Vec::new(),
        flate2::Compression::default(),
    ));
    let mut add = |name: &str, data: &[u8], mode: u32| {
        let mut h = tar::Header::new_gnu();
        {
            let raw = &mut h.as_old_mut().name;
            raw[..name.len()].copy_from_slice(name.as_bytes());
        }
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(data.len() as u64);
        h.set_mode(mode);
        h.set_cksum();
        tar.append(&h, data).unwrap();
    };
    add(&format!("{top}/gardend"), script.as_bytes(), 0o755);
    add(
        &format!("{top}/ui/index.html"),
        b"<html>sophia</html>",
        0o644,
    );
    add(
        &format!("{top}/services/vehicle/service.json"),
        b"{}",
        0o644,
    );
    if let Tamper::Traversal = tamper {
        add(&format!("{top}/../escaped"), b"x", 0o644);
    }
    let tarball = tar.into_inner().unwrap().finish().unwrap();
    let mut digest: String = Sha256::digest(&tarball)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if let Tamper::Checksum = tamper {
        digest = "0".repeat(64);
    }
    let dir = root.join(format!("releases/download/v{version}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(&asset), &tarball).unwrap();
    std::fs::write(dir.join("SHA256SUMS"), format!("{digest}  {asset}\n")).unwrap();
    let manifest = serde_json::json!({
        "name": "gardend", "version": version, "storageFormat": 1, "assets": { target: asset }
    });
    let latest = root.join("releases/latest/download");
    std::fs::create_dir_all(&latest).unwrap();
    std::fs::write(latest.join("release.json"), manifest.to_string()).unwrap();
}

const FAKE: &str = "#!/bin/sh\necho 'gardend fake'\n";

#[tokio::test]
async fn fetch_installs_the_verified_engine_with_its_ui_and_services() {
    let root = tempdir("release");
    let _cleanup_root = Cleanup(root.clone());
    publish(&root, "0.9.1", FAKE, Tamper::None);
    let base = serve(root);
    let dir = tempdir("engines");
    let _cleanup_dir = Cleanup(dir.clone());
    let target = update::current_target().unwrap();

    let got = engines::fetch(&base, target, &dir).await.unwrap();
    assert!(got.fetched);
    assert_eq!(got.version, "0.9.1");
    assert_eq!(got.bin, dir.join("0.9.1/gardend"));
    let out = Command::new(&got.bin).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "gardend fake");
    assert!(dir.join("0.9.1/ui/index.html").is_file());
    assert!(dir.join("0.9.1/services/vehicle/service.json").is_file());
    assert_eq!(engines::newest_installed(&dir), Some(got.bin.clone()));

    // A second fetch of the same version reuses it.
    let again = engines::fetch(&base, target, &dir).await.unwrap();
    assert!(!again.fetched);
    // No staging debris.
    let names: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert_eq!(names, vec!["0.9.1".to_string()]);
}

#[tokio::test]
async fn a_tampered_checksum_is_refused_and_nothing_is_installed() {
    let root = tempdir("tampered");
    let _cleanup_root = Cleanup(root.clone());
    publish(&root, "0.9.2", FAKE, Tamper::Checksum);
    let base = serve(root);
    let dir = tempdir("engines-tampered");
    let _cleanup_dir = Cleanup(dir.clone());
    let err = engines::fetch(&base, update::current_target().unwrap(), &dir)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("checksum mismatch"), "{err:#}");
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        0,
        "nothing unpacked"
    );
}

#[tokio::test]
async fn an_entry_that_climbs_out_is_refused() {
    let root = tempdir("traversal");
    let _cleanup_root = Cleanup(root.clone());
    publish(&root, "0.9.3", FAKE, Tamper::Traversal);
    let base = serve(root);
    let dir = tempdir("engines-traversal");
    let _cleanup_dir = Cleanup(dir.clone());
    let err = engines::fetch(&base, update::current_target().unwrap(), &dir)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("refusing"), "{err:#}");
    assert!(engines::newest_installed(&dir).is_none());
    assert!(!dir.join("escaped").exists() && !dir.parent().unwrap().join("escaped").exists());
}

/// A `sophia` run with no gardend anywhere: a temp HOME (engines land in
/// `$HOME/.local/share/sophia-cli/engines`), a PATH without gardend, and a
/// working directory with no sibling checkout.
fn sophia(home: &Path, base: &str, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_sophia"))
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("SOPHIA_ENGINE_URL", base)
        .env("SOPHIA_MCP_NO_UPDATE_CHECK", "1")
        .env_remove("XDG_DATA_HOME")
        .env_remove("SOPHIA_HOME")
        .env_remove("SOPHIA_MCP_GARDEN_BIN")
        .env_remove("SOPHIA_MCP_PROFILE_DIR")
        .env_remove("GARDEN_PROFILE_DIR")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

#[test]
fn up_with_no_engine_and_a_tampered_release_fails_and_installs_nothing() {
    if Command::new("sh")
        .args(["-c", "PATH=/usr/bin:/bin command -v gardend"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        let _ = writeln!(std::io::stderr(), "SKIPPED: a gardend is on /usr/bin:/bin");
        return;
    }
    let root = tempdir("cli-tampered");
    let _cleanup_root = Cleanup(root.clone());
    publish(&root, "0.9.4", FAKE, Tamper::Checksum);
    let base = serve(root);
    let home = tempdir("cli-home-tampered");
    let _cleanup_home = Cleanup(home.clone());
    let out = sophia(&home, &base, &["up", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["error"].as_str().unwrap().contains("checksum mismatch"),
        "{v}"
    );
    assert!(!home.join(".local/share/sophia-cli/engines/0.9.4").exists());
    assert!(
        !home.join("sophia").exists(),
        "no home made for an engine that never ran"
    );
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn up_with_no_engine_fetches_one_and_runs_it() {
    let Some(real) = std::env::var_os("SOPHIA_TEST_GARDEND").filter(|v| !v.is_empty()) else {
        let _ = writeln!(
            std::io::stderr(),
            "SKIPPED up_with_no_engine_fetches_one_and_runs_it: set SOPHIA_TEST_GARDEND to a prebuilt gardend binary to run it"
        );
        return;
    };
    let real = PathBuf::from(real);
    let root = tempdir("cli-ok");
    let _cleanup_root = Cleanup(root.clone());
    let script = format!("#!/bin/sh\nexec '{}' \"$@\"\n", real.display());
    publish(&root, "0.9.5", &script, Tamper::None);
    let base = serve(root);
    let home = tempdir("cli-home-ok");
    let _cleanup_home = Cleanup(home.clone());
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let out = sophia(
        &home,
        &base,
        &["up", "--json", "--local-port", &port.to_string()],
    );
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{stdout}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let installed = home.join(".local/share/sophia-cli/engines/0.9.5/gardend");
    assert_eq!(v["fetchedEngine"]["path"], installed.display().to_string());
    assert_eq!(v["fetchedEngine"]["downloaded"], true);
    assert_eq!(v["started"], true);
    assert_eq!(v["engine"]["port"], port);
    assert_eq!(v["keyWithheld"], true);
    assert!(!v["url"].as_str().unwrap().contains("#key="));
    // The next run finds the installed engine and fetches nothing.
    let again = sophia(&home, "http://127.0.0.1:1", &["status", "--json"]);
    let s: serde_json::Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(s["live"], true);
    let down = sophia(&home, "http://127.0.0.1:1", &["down", "--json"]);
    let d: serde_json::Value = serde_json::from_slice(&down.stdout).unwrap();
    assert_eq!(d["stopped"], true, "{d}");
    let _ = std::fs::remove_dir_all(&home);
}

/// Trust roots. A release served over HTTPS by a server whose certificate
/// comes from a private CA (as a TLS-inspecting proxy's does): with
/// SSL_CERT_FILE naming that CA, both the engine fetch and `sophia-mcp
/// update --check` reach it; without, the TLS handshake is refused (the CA
/// is in neither the compiled-in roots nor the system store). Needs the
/// `openssl` command (certificates and `s_server -WWW`); skipped without it.
#[test]
fn https_releases_are_trusted_through_ssl_cert_file() {
    if Command::new("openssl").arg("version").output().is_err() {
        let _ = writeln!(std::io::stderr(), "SKIPPED: no openssl command");
        return;
    }
    let pki = tempdir("pki");
    let _cleanup_pki = Cleanup(pki.clone());
    let run = |args: &[&str]| {
        let out = Command::new("openssl")
            .args(args)
            .current_dir(&pki)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "openssl {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "ca.key",
        "-out",
        "ca.pem",
        "-days",
        "2",
        "-subj",
        "/CN=sophia test CA",
        "-addext",
        "basicConstraints=critical,CA:TRUE",
        "-addext",
        "keyUsage=critical,keyCertSign",
    ]);
    run(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        "srv.key",
        "-out",
        "srv.csr",
        "-subj",
        "/CN=localhost",
    ]);
    std::fs::write(
        pki.join("ext"),
        "subjectAltName=DNS:localhost,IP:127.0.0.1\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n",
    )
    .unwrap();
    run(&[
        "x509",
        "-req",
        "-in",
        "srv.csr",
        "-CA",
        "ca.pem",
        "-CAkey",
        "ca.key",
        "-CAcreateserial",
        "-out",
        "srv.pem",
        "-days",
        "2",
        "-extfile",
        "ext",
    ]);
    // A tampered release, so a fetch that gets through TLS stops at the
    // checksum: proof the HTTPS request itself succeeded.
    let www = pki.join("www");
    publish(&www, "0.9.6", FAKE, Tamper::Checksum);
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut server = Command::new("openssl")
        .args(["s_server", "-quiet", "-WWW", "-accept", &port.to_string()])
        .args(["-cert", "../srv.pem", "-key", "../srv.key"])
        .current_dir(&www)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..100 {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let base = format!("https://localhost:{port}");
    let home = tempdir("tls-home");
    let _cleanup_home = Cleanup(home.clone());
    let ca = pki.join("ca.pem");

    let up = |cert: Option<&Path>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sophia"));
        c.args(["up", "--json"])
            .current_dir(&home)
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("SOPHIA_ENGINE_URL", &base)
            .env("NO_PROXY", "localhost,127.0.0.1")
            .env("no_proxy", "localhost,127.0.0.1")
            .env_remove("SSL_CERT_DIR")
            .env_remove("XDG_DATA_HOME")
            .env_remove("SOPHIA_MCP_GARDEN_BIN")
            .stdin(Stdio::null());
        match cert {
            Some(p) => c.env("SSL_CERT_FILE", p),
            None => c.env_remove("SSL_CERT_FILE"),
        };
        let out = c.output().unwrap();
        serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap()["error"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    };
    let trusted = up(Some(&ca));
    let untrusted = up(None);
    let update = |cert: Option<&Path>| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_sophia-mcp"));
        c.args(["update", "--check"])
            .env("SOPHIA_MCP_UPDATE_URL", &base)
            .env("NO_PROXY", "localhost,127.0.0.1")
            .env("no_proxy", "localhost,127.0.0.1")
            .env_remove("SSL_CERT_DIR")
            .stdin(Stdio::null());
        match cert {
            Some(p) => c.env("SSL_CERT_FILE", p),
            None => c.env_remove("SSL_CERT_FILE"),
        };
        c.output().unwrap()
    };
    let update_trusted = update(Some(&ca));
    let update_untrusted = update(None);
    let _ = server.kill();
    let _ = server.wait();

    assert!(
        trusted.contains("checksum mismatch"),
        "with the CA: {trusted}"
    );
    assert!(
        !untrusted.contains("checksum mismatch") && untrusted.contains("error sending request"),
        "without the CA: {untrusted}"
    );
    assert!(
        update_trusted.status.success(),
        "update with the CA: {}",
        String::from_utf8_lossy(&update_trusted.stderr)
    );
    assert!(String::from_utf8_lossy(&update_trusted.stdout).contains("0.9.6"));
    assert!(!update_untrusted.status.success());
}
