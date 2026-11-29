//! Engines fetched by `sophia up` when no `gardend` is found anywhere.
//!
//! The release protocol is the engine's own self-update protocol (and the
//! one `crate::update` uses for sophia-mcp): `release.json` names one asset
//! per target, `SHA256SUMS` carries its checksum, and the asset is a tar.gz
//! holding `gardend` with `ui/` and `services/` beside it. The archive is
//! verified against `SHA256SUMS` before anything is unpacked; a mismatch is
//! refused.
//!
//! Engines are installed outside every Sophia home, one directory per
//! version: `<data dir>/sophia-cli/engines/<version>/gardend`, where the
//! data dir is `$XDG_DATA_HOME` or `~/.local/share` (Linux and other Unix),
//! `~/Library/Application Support` (macOS) or `%LOCALAPPDATA%` (Windows).

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use anyhow::{anyhow, bail, Context};
use sha2::Digest;

use crate::update::{self, ReleaseManifest};

/// Where engine releases come from, unless `SOPHIA_ENGINE_URL` says otherwise.
pub const DEFAULT_ENGINE_BASE: &str = "https://github.com/sophia-labs/gardend";
pub const ENGINE_URL_ENV: &str = "SOPHIA_ENGINE_URL";
const BIN: &str = "gardend";

/// The release base: `SOPHIA_ENGINE_URL`, else [`DEFAULT_ENGINE_BASE`].
pub fn engine_base(env: sophia_home::Env) -> String {
    env(ENGINE_URL_ENV)
        .map(|v| v.trim().trim_end_matches('/').to_string())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| DEFAULT_ENGINE_BASE.to_string())
}

/// `<data dir>/sophia-cli/engines`.
pub fn engines_dir(os: &str, env: sophia_home::Env, home: Option<&Path>) -> Option<PathBuf> {
    crate::cli_state::data_dir(os, env, home).map(|d| d.join("engines"))
}

/// The engines directory for this process.
pub fn engines_dir_for_process() -> Option<PathBuf> {
    let os = std::env::consts::OS;
    let home = sophia_home::home_dir_from(os, &sophia_home::process_env);
    engines_dir(os, &sophia_home::process_env, home.as_deref())
}

fn bin_name() -> &'static str {
    if cfg!(windows) {
        "gardend.exe"
    } else {
        BIN
    }
}

/// The newest installed engine under `dir`: `<dir>/<version>/gardend` for the
/// highest version that has one.
pub fn newest_installed(dir: &Path) -> Option<PathBuf> {
    let mut best: Option<((u64, u64, u64), PathBuf)> = None;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let name = entry.file_name();
        let Some(version) = name.to_str().and_then(update::parse_version) else {
            continue;
        };
        let bin = entry.path().join(bin_name());
        if bin.is_file() && best.as_ref().is_none_or(|(v, _)| version > *v) {
            best = Some((version, bin));
        }
    }
    best.map(|(_, bin)| bin)
}

/// What [`fetch`] installed.
#[derive(Debug, Clone)]
pub struct Installed {
    pub version: String,
    pub bin: PathBuf,
    /// `false` when that version was already installed.
    pub fetched: bool,
    /// The archive's SHA-256, checked against the release's SHA256SUMS
    /// (only when it was downloaded now).
    pub sha256: Option<String>,
    /// The archive's file name in the release.
    pub asset: Option<String>,
}

/// Fetch the newest engine release for `target` from `base` and install it
/// under `dir`; reuse an already-installed copy of that version.
pub async fn fetch(base: &str, target: &str, dir: &Path) -> anyhow::Result<Installed> {
    let manifest = update::fetch_latest(base, Duration::from_secs(30))
        .await
        .with_context(|| format!("reading the newest engine release from {base}"))?;
    install(base, &manifest, target, dir).await
}

/// Install `manifest`'s build for `target` under `dir/<version>/`.
pub async fn install(
    base: &str,
    manifest: &ReleaseManifest,
    target: &str,
    dir: &Path,
) -> anyhow::Result<Installed> {
    let version = &manifest.version;
    if update::parse_version(version).is_none() {
        bail!("engine release has an unusable version {version:?}");
    }
    let dest = dir.join(version);
    if dest.join(bin_name()).is_file() {
        return Ok(Installed {
            version: version.clone(),
            bin: dest.join(bin_name()),
            fetched: false,
            sha256: None,
            asset: None,
        });
    }
    // Verified before it is unpacked: a checksum mismatch errors here.
    let tarball =
        update::download_verified_archive(base, manifest, target, Duration::from_secs(900))
            .await
            .context("downloading the engine")?;
    let sha256: String = sha2::Sha256::digest(&tarball)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let asset = manifest.assets.get(target).cloned();
    tracing::info!(asset = ?asset, %sha256, "engine archive verified against SHA256SUMS");
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let staging = dir.join(format!(".unpack-{version}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let result = unpack_engine(&tarball, &staging).and_then(|()| {
        std::fs::rename(&staging, &dest)
            .with_context(|| format!("moving the engine into {}", dest.display()))
    });
    if let Err(e) = result {
        let _ = std::fs::remove_dir_all(&staging);
        // Another process may have installed the same version meanwhile.
        if dest.join(bin_name()).is_file() {
            return Ok(Installed {
                version: version.clone(),
                bin: dest.join(bin_name()),
                fetched: false,
                sha256: None,
                asset: None,
            });
        }
        return Err(e);
    }
    Ok(Installed {
        version: version.clone(),
        bin: dest.join(bin_name()),
        fetched: true,
        sha256: Some(sha256),
        asset,
    })
}

/// Unpack the folder that holds `gardend` in the archive (with its `ui/`
/// and `services/`) into `dest`. Only regular files and directories under
/// plain relative names are taken; anything else in that folder is refused.
fn unpack_engine(tarball: &[u8], dest: &Path) -> anyhow::Result<()> {
    let root = engine_root(tarball)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    std::fs::create_dir_all(dest)?;
    for entry in archive.entries().context("reading the engine archive")? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let Ok(rel) = path.strip_prefix(&root) else {
            continue;
        };
        if rel.as_os_str().is_empty() {
            continue;
        }
        if !plain_relative(rel) {
            bail!("refusing archive entry {}", path.display());
        }
        let kind = entry.header().entry_type();
        let out = dest.join(rel);
        if kind.is_dir() {
            std::fs::create_dir_all(&out)?;
        } else if kind.is_file() {
            if let Some(parent) = out.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes)?;
            std::fs::write(&out, &bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
                std::fs::set_permissions(&out, std::fs::Permissions::from_mode(mode))?;
            }
        } else {
            bail!(
                "refusing archive entry {} (not a plain file or folder)",
                path.display()
            );
        }
    }
    let bin = dest.join(bin_name());
    if !bin.is_file() {
        bail!("the engine archive has no {}", bin_name());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(&bin)?.permissions();
        perms.set_mode(perms.mode() | 0o755);
        std::fs::set_permissions(&bin, perms)?;
    }
    Ok(())
}

/// The folder in the archive that holds the `gardend` file.
fn engine_root(tarball: &[u8]) -> anyhow::Result<PathBuf> {
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(tarball));
    for entry in archive.entries().context("reading the engine archive")? {
        let entry = entry?;
        let path = entry.path()?.into_owned();
        if entry.header().entry_type().is_file()
            && path.file_name().and_then(|n| n.to_str()) == Some(bin_name())
        {
            if !plain_relative(&path) {
                bail!("refusing archive entry {}", path.display());
            }
            return Ok(path.parent().map(Path::to_path_buf).unwrap_or_default());
        }
    }
    Err(anyhow!("the engine archive has no {}", bin_name()))
}

/// Only `Normal` components (no `/`, `..`, `.`, drive prefixes).
pub fn plain_relative(path: &Path) -> bool {
    path.components().all(|c| matches!(c, Component::Normal(_)))
        && path.components().next().is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let t: BTreeMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |k: &str| t.get(k).cloned()
    }

    #[test]
    fn engines_dir_per_os_is_outside_every_home() {
        let h = Path::new("/home/ana");
        assert_eq!(
            engines_dir("linux", &env_of(&[]), Some(h)).unwrap(),
            PathBuf::from("/home/ana/.local/share/sophia-cli/engines")
        );
        assert_eq!(
            engines_dir("linux", &env_of(&[("XDG_DATA_HOME", "/x")]), Some(h)).unwrap(),
            PathBuf::from("/x/sophia-cli/engines")
        );
        assert_eq!(
            engines_dir("macos", &env_of(&[]), Some(h)).unwrap(),
            PathBuf::from("/home/ana/Library/Application Support/sophia-cli/engines")
        );
        assert_eq!(engines_dir("windows", &env_of(&[]), Some(h)), None);
    }

    #[test]
    fn engine_base_from_env() {
        assert_eq!(engine_base(&env_of(&[])), DEFAULT_ENGINE_BASE);
        assert_eq!(
            engine_base(&env_of(&[(ENGINE_URL_ENV, "http://127.0.0.1:9/")])),
            "http://127.0.0.1:9"
        );
    }

    #[test]
    fn plain_relative_paths_only() {
        assert!(plain_relative(Path::new("a/b")));
        assert!(!plain_relative(Path::new("../a")));
        assert!(!plain_relative(Path::new("/a")));
        assert!(!plain_relative(Path::new("a/../b")));
        assert!(!plain_relative(Path::new("")));
    }

    #[test]
    fn newest_installed_picks_the_highest_version_with_a_binary() {
        let dir = std::env::temp_dir().join(format!("sophia-engines-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (v, with_bin) in [
            ("0.1.4", true),
            ("0.10.0", true),
            ("0.11.0", false),
            ("junk", true),
        ] {
            std::fs::create_dir_all(dir.join(v)).unwrap();
            if with_bin {
                std::fs::write(dir.join(v).join(bin_name()), b"").unwrap();
            }
        }
        assert_eq!(
            newest_installed(&dir),
            Some(dir.join("0.10.0").join(bin_name()))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
