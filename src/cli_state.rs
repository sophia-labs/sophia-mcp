//! What sophia keeps for itself, outside every Sophia home: the data
//! directory `<data dir>/sophia-cli/` holding fetched engines (`engines/`),
//! the detached engines' logs (`logs/`), and `homes.json`, a small note per
//! home of the storage format its engine last used and the pid of an engine
//! sophia started. Nothing here is ever written into a home.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// `<data dir>/sophia-cli`: `$XDG_DATA_HOME` or `~/.local/share` (Linux and
/// other Unix), `~/Library/Application Support` (macOS), `%LOCALAPPDATA%`
/// (Windows).
pub fn data_dir(os: &str, env: sophia_home::Env, home: Option<&Path>) -> Option<PathBuf> {
    let data = match os {
        "macos" => home?.join("Library").join("Application Support"),
        "windows" => PathBuf::from(env("LOCALAPPDATA")?),
        _ => match env("XDG_DATA_HOME") {
            Some(dir) => PathBuf::from(dir),
            None => home?.join(".local").join("share"),
        },
    };
    Some(data.join("sophia-cli"))
}

/// [`data_dir`] for this process.
pub fn data_dir_for_process() -> Option<PathBuf> {
    let os = std::env::consts::OS;
    let home = sophia_home::home_dir_from(os, &sophia_home::process_env);
    data_dir(os, &sophia_home::process_env, home.as_deref())
}

/// What sophia remembers about one home.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HomeNote {
    /// The storage format of the engine that last served this home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_format: Option<u32>,
    /// The pid of the engine sophia last started for this home.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_pid: Option<u32>,
    /// The reply `sophia grapevine setup` last published (`program` or
    /// `agent`), for `grapevine status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grapevine_reply: Option<String>,
    /// The chat client port `sophia grapevine setup --client-port` set (the
    /// engine lists settings by name only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grapevine_client_port: Option<u16>,
}

fn notes_path(data: &Path) -> PathBuf {
    data.join("homes.json")
}

fn key(home: &Path) -> String {
    std::fs::canonicalize(home)
        .unwrap_or_else(|_| home.to_path_buf())
        .display()
        .to_string()
}

fn read_notes(data: &Path) -> BTreeMap<String, HomeNote> {
    std::fs::read(notes_path(data))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// The note for `home`, if any.
pub fn note(data: &Path, home: &Path) -> Option<HomeNote> {
    read_notes(data).remove(&key(home))
}

/// Update the note for `home` (best effort: a failure only loses the note).
pub fn update_note(data: &Path, home: &Path, f: impl FnOnce(&mut HomeNote)) {
    let mut notes = read_notes(data);
    f(notes.entry(key(home)).or_default());
    let Ok(text) = serde_json::to_vec_pretty(&notes) else {
        return;
    };
    if std::fs::create_dir_all(data).is_err() {
        return;
    }
    let tmp = data.join(format!(".homes.json.{}", std::process::id()));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, notes_path(data));
    }
}

/// The log file a detached engine for `home` writes to:
/// `<data>/logs/<hash of the home path>.log`.
pub fn log_path(data: &Path, home: &Path) -> PathBuf {
    let digest = Sha256::digest(key(home).as_bytes());
    let short: String = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
    data.join("logs").join(format!("engine-{short}.log"))
}

/// Logs bigger than this are moved to `<name>.1` when an engine starts.
pub const LOG_ROTATE_BYTES: u64 = 5 << 20;

/// Open the log for appending (owner-only), rotating a big one first.
pub fn open_log(path: &Path) -> std::io::Result<std::fs::File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).map(|m| m.len()).unwrap_or(0) > LOG_ROTATE_BYTES {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(path)?;
    let _ = writeln!(f, "--- sophia started an engine for {}", path.display());
    Ok(f)
}

/// `gardend --version --json` -> its `storageFormat`, if it reports one.
pub fn engine_storage_format(bin: &Path) -> Option<u32> {
    let out = std::process::Command::new(bin)
        .args(["--version", "--json"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
    v.get("storageFormat")?
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
}

/// The storage format `home` was written with, where that can be known:
/// the discovery record's `storageFormat` (also a stale record's), else what
/// sophia noted the last time it ran an engine on it. With the source.
pub fn home_storage_format(data: Option<&Path>, home: &Path) -> Option<(u32, &'static str)> {
    if let Some(f) = sophia_home::read_record(home)
        .ok()
        .flatten()
        .and_then(|r| r.storage_format)
    {
        return Some((f, "its discovery record"));
    }
    data.and_then(|d| note(d, home))
        .and_then(|n| n.storage_format)
        .map(|f| (f, "the engine sophia last ran on it"))
}

/// Refuse an engine whose storage format differs from the home's. Unknown
/// on either side: allowed (nothing to compare).
pub fn storage_check(
    engine: Option<u32>,
    home: Option<(u32, &'static str)>,
    bin: &Path,
    home_dir: &Path,
) -> Result<(), String> {
    match (engine, home) {
        (Some(e), Some((h, source))) if e != h => Err(format!(
            "refusing to start {}: it uses storage format {e}, but {} was written with format {h} (from {source}). Use an engine with storage format {h} (pass --garden-bin), or back up the home and read the engine's release notes before moving it to format {e}.",
            bin.display(),
            home_dir.display()
        )),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_per_os() {
        let env = |k: &str| (k == "XDG_DATA_HOME").then(|| "/x".to_string());
        let none = |_: &str| None;
        let h = Path::new("/home/ana");
        assert_eq!(
            data_dir("linux", &env, Some(h)).unwrap(),
            PathBuf::from("/x/sophia-cli")
        );
        assert_eq!(
            data_dir("linux", &none, Some(h)).unwrap(),
            PathBuf::from("/home/ana/.local/share/sophia-cli")
        );
        assert_eq!(
            data_dir("macos", &none, Some(h)).unwrap(),
            PathBuf::from("/home/ana/Library/Application Support/sophia-cli")
        );
    }

    #[test]
    fn storage_check_refuses_only_a_known_mismatch() {
        let (b, h) = (Path::new("/e/gardend"), Path::new("/h"));
        assert!(storage_check(Some(2), Some((1, "its discovery record")), b, h).is_err());
        let msg = storage_check(Some(2), Some((1, "its discovery record")), b, h).unwrap_err();
        assert!(
            msg.contains("format 2")
                && msg.contains("format 1")
                && msg.contains("discovery record"),
            "{msg}"
        );
        assert!(storage_check(Some(1), Some((1, "x")), b, h).is_ok());
        assert!(storage_check(None, Some((1, "x")), b, h).is_ok());
        assert!(storage_check(Some(2), None, b, h).is_ok());
    }

    #[test]
    fn notes_round_trip_and_home_format_prefers_the_record() {
        let d = std::env::temp_dir().join(format!("sophia-cli-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let home = d.join("home");
        std::fs::create_dir_all(&home).unwrap();
        let data = d.join("data");
        assert_eq!(home_storage_format(Some(&data), &home), None);
        update_note(&data, &home, |n| {
            n.storage_format = Some(1);
            n.started_pid = Some(42);
        });
        assert_eq!(note(&data, &home).unwrap().started_pid, Some(42));
        assert_eq!(home_storage_format(Some(&data), &home).unwrap().0, 1);
        std::fs::write(
            home.join(sophia_home::RECORD_FILE),
            br#"{"port":1,"storageFormat":3}"#,
        )
        .unwrap();
        assert_eq!(
            home_storage_format(Some(&data), &home),
            Some((3, "its discovery record"))
        );
        let log = log_path(&data, &home);
        assert!(log.starts_with(data.join("logs")));
        assert!(!log.starts_with(&home));
        let _ = std::fs::remove_dir_all(&d);
    }
}
