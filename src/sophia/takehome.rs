//! `sophia up --from <garden.tar>`: unpack a take-home archive into a home
//! that has no graphs yet.
//!
//! A take-home archive is a tar (gzip is accepted too) whose top level is
//! `README.md` and `graphs/<graph-id>/...`; it unpacks as a profile
//! directory, and the engine reads the graphs from it on start. Refused:
//! a home that already has `graphs/`; an archive with no `graphs/`; any entry
//! outside `README.md` and `graphs/` (so an archive cannot plant a key, a
//! token store or a discovery record); any entry that is not a plain file or
//! folder (links); any name that is absolute or climbs with `..`. Every
//! entry is checked before anything is written, and the files are unpacked
//! into a staging folder that is moved into place only when complete.

use std::collections::BTreeSet;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context};

/// What was unpacked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unpacked {
    pub graphs: Vec<String>,
    pub files: usize,
}

fn open(archive: &Path) -> anyhow::Result<tar::Archive<Box<dyn Read>>> {
    let mut file =
        std::fs::File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let mut magic = [0u8; 2];
    let gz = file.read(&mut magic).unwrap_or(0) == 2 && magic == [0x1f, 0x8b];
    let file = std::fs::File::open(archive)?;
    let reader: Box<dyn Read> = if gz {
        Box::new(flate2::read::GzDecoder::new(file))
    } else {
        Box::new(file)
    };
    Ok(tar::Archive::new(reader))
}

/// The entry's name as plain components, a leading `./` dropped.
fn clean(path: &Path) -> anyhow::Result<PathBuf> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::Normal(p) => out.push(p),
            Component::CurDir => {}
            _ => bail!(
                "refusing archive entry {:?}: not a plain relative name",
                path
            ),
        }
    }
    Ok(out)
}

/// Check every entry; return the graph ids. Writes nothing.
pub fn check(archive: &Path) -> anyhow::Result<Vec<String>> {
    let mut graphs = BTreeSet::new();
    let mut saw_graphs = false;
    let mut ar = open(archive)?;
    for entry in ar.entries().context("reading the archive")? {
        let entry = entry.context("reading the archive")?;
        let raw = entry.path()?.into_owned();
        let path = clean(&raw)?;
        let kind = entry.header().entry_type();
        if !(kind.is_file() || kind.is_dir()) {
            bail!(
                "refusing archive entry {}: not a plain file or folder",
                raw.display()
            );
        }
        let mut parts = path.iter();
        match parts.next().and_then(|p| p.to_str()) {
            None => continue, // "./"
            Some("README.md") if kind.is_file() && parts.next().is_none() => {}
            Some("graphs") => {
                saw_graphs = true;
                if let Some(id) = parts.next().and_then(|p| p.to_str()) {
                    graphs.insert(id.to_string());
                }
            }
            Some(other) => bail!(
                "refusing archive entry {}: a take-home archive holds only README.md and graphs/ (found {other:?})",
                raw.display()
            ),
        }
    }
    if !saw_graphs || graphs.is_empty() {
        bail!("{} holds no graphs/<graph-id>/", archive.display());
    }
    Ok(graphs.into_iter().collect())
}

/// Unpack `archive` into `home`, which must not have `graphs/` yet.
pub fn unpack(archive: &Path, home: &Path) -> anyhow::Result<Unpacked> {
    if home.join("graphs").exists() {
        bail!(
            "{} already has graphs/; --from only fills a new home. Pick another home (--profile-dir) or move that one aside.",
            home.display()
        );
    }
    let graphs = check(archive)?;
    let parent = home.parent().context("the home has no parent directory")?;
    std::fs::create_dir_all(parent)?;
    let name = home.file_name().and_then(|n| n.to_str()).unwrap_or("home");
    let staging = parent.join(format!(".{name}.unpack-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let result = extract(archive, &staging).and_then(|files| {
        place(&staging, home)?;
        Ok(files)
    });
    let _ = std::fs::remove_dir_all(&staging);
    Ok(Unpacked {
        graphs,
        files: result?,
    })
}

fn owner_only_dir(dir: &Path) -> anyhow::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
        .with_context(|| format!("creating {}", dir.display()))
}

fn extract(archive: &Path, staging: &Path) -> anyhow::Result<usize> {
    owner_only_dir(staging)?;
    let mut files = 0;
    let mut ar = open(archive)?;
    for entry in ar.entries()? {
        let mut entry = entry?;
        let path = clean(&entry.path()?)?;
        if path.as_os_str().is_empty() {
            continue;
        }
        let out = staging.join(&path);
        if entry.header().entry_type().is_dir() {
            std::fs::create_dir_all(&out)?;
        } else {
            if let Some(p) = out.parent() {
                std::fs::create_dir_all(p)?;
            }
            let mut f = std::fs::File::create(&out)?;
            std::io::copy(&mut entry, &mut f)?;
            files += 1;
        }
    }
    Ok(files)
}

/// Move the staged tree into `home`: the whole folder when `home` does not
/// exist (owner-only, as the engine makes it), else its entries one by one.
fn place(staging: &Path, home: &Path) -> anyhow::Result<()> {
    if !home.exists() {
        std::fs::rename(staging, home)
            .with_context(|| format!("moving the unpacked garden to {}", home.display()))?;
        return Ok(());
    }
    for entry in std::fs::read_dir(staging)? {
        let entry = entry?;
        let dest = home.join(entry.file_name());
        if dest.exists() {
            // README.md is the only top-level file an archive may carry; an
            // existing one is kept.
            continue;
        }
        std::fs::rename(entry.path(), &dest)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn scratch(tag: &str) -> PathBuf {
        static N: AtomicU64 = AtomicU64::new(0);
        let d = std::env::temp_dir().join(format!(
            "sophia-takehome-{tag}-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A tar with raw entry names (the tar crate refuses `..` through its
    /// safe API, so names are written into the header bytes directly).
    fn tar_of(path: &Path, entries: &[(&str, &[u8], tar::EntryType)]) {
        let mut b = tar::Builder::new(std::fs::File::create(path).unwrap());
        for (name, data, kind) in entries {
            let mut h = tar::Header::new_gnu();
            {
                let raw = &mut h.as_old_mut().name;
                raw[..name.len()].copy_from_slice(name.as_bytes());
            }
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.finish().unwrap();
    }

    const F: tar::EntryType = tar::EntryType::Regular;
    const D: tar::EntryType = tar::EntryType::Directory;

    #[test]
    fn unpacks_into_a_new_home() {
        let s = scratch("ok");
        let a = s.join("g.tar");
        tar_of(
            &a,
            &[
                ("README.md", b"hi", F),
                ("graphs/", b"", D),
                ("graphs/g1/", b"", D),
                ("graphs/g1/graph.json", b"{}", F),
            ],
        );
        let home = s.join("home");
        let u = unpack(&a, &home).unwrap();
        assert_eq!(
            u,
            Unpacked {
                graphs: vec!["g1".into()],
                files: 2
            }
        );
        assert_eq!(
            std::fs::read(home.join("graphs/g1/graph.json")).unwrap(),
            b"{}"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&home).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        // A second time: the home has graphs/ now.
        let e = unpack(&a, &home).unwrap_err();
        assert!(format!("{e}").contains("already has graphs/"), "{e}");
        let _ = std::fs::remove_dir_all(&s);
    }

    #[test]
    fn refuses_traversal_absolute_links_and_foreign_entries() {
        let s = scratch("bad");
        let home = s.join("home");
        type Entries<'a> = Vec<(&'a str, &'a [u8], tar::EntryType)>;
        let cases: Vec<(&str, Entries)> = vec![
            ("dotdot", vec![("graphs/g1/../../evil", b"x", F)]),
            ("absolute", vec![("/tmp/evil", b"x", F)]),
            (
                "symlink",
                vec![("graphs/g1/link", b"", tar::EntryType::Symlink)],
            ),
            (
                "foreign",
                vec![("graphs/g1/a", b"x", F), ("selfhost-key.json", b"{}", F)],
            ),
            ("no-graphs", vec![("README.md", b"x", F)]),
        ];
        for (name, entries) in cases {
            let a = s.join(format!("{name}.tar"));
            tar_of(&a, &entries);
            assert!(unpack(&a, &home).is_err(), "{name} was accepted");
            assert!(!home.exists(), "{name} wrote the home");
            assert!(!s.join("evil").exists() && !Path::new("/tmp/evil").exists());
        }
        let _ = std::fs::remove_dir_all(&s);
    }
}
