//! Speicherbilanz vorhandener Momentaufnahmen. Ein Bestandsabruf öffnet
//! Metadaten und Manifeste, führt aber keinen Inhaltscheck oder Schreibzugriff aus.

use std::{io, path::Path, time::SystemTime};

use crate::local_fs::{self, RootHandle};

use super::{
    cleanup_bound_snapshots, open_sized_snapshot, read_bound_manifest, snapshot_cutoff,
    snapshot_drift, snapshot_id, SnapshotLease, SnapshotManifest, MANIFEST, SNAPSHOT_RETENTION,
};

const INVENTORY_LIMIT: usize = 2_000;

#[derive(Default, Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotCacheUsage {
    snapshots: u64,
    bytes: u64,
    expired: u64,
    unclassified: u64,
    truncated: bool,
}

fn open_existing_cache(path: &Path, sandbox: Option<&Path>) -> io::Result<Option<RootHandle>> {
    let opened = match sandbox {
        Some(anchor) => {
            let root = RootHandle::open_nofollow(anchor)?;
            RootHandle::open_beneath_same_mount(&root, path)
        }
        None => RootHandle::open_nofollow(path),
    };
    match opened {
        Ok(cache) => Ok(Some(cache)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn inspect_snapshot(cache: &RootHandle, child: std::fs::DirEntry) -> io::Result<SnapshotManifest> {
    let name = child.file_name();
    if !name
        .to_str()
        .is_some_and(|name| snapshot_id(name) || name.starts_with(".retired-"))
        || !child.file_type()?.is_dir()
    {
        return Err(snapshot_drift());
    }
    let directory = RootHandle::open_beneath_same_mount(cache, &child.path())?;
    if let Some(name) = name
        .to_str()
        .and_then(|name| name.strip_prefix(".retired-"))
    {
        let legacy = name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit());
        if !legacy && !super::retired_name_matches(&child.file_name().to_string_lossy(), &directory)
        {
            return Err(snapshot_drift());
        }
    }
    let manifest_file = local_fs::open_read_beneath(&directory, &directory.path().join(MANIFEST))?;
    if !crate::os_lock::try_lock_shared(&manifest_file)? {
        return Err(snapshot_drift());
    }
    let (manifest, manifest_version) = read_bound_manifest(&directory, &manifest_file)?;
    if manifest.blake3.len() != 64
        || !manifest.blake3.bytes().all(|byte| byte.is_ascii_hexdigit())
        || local_fs::list_beneath(&directory, directory.path())?.len() != 2
    {
        return Err(snapshot_drift());
    }
    let (snapshot, snapshot_version) = open_sized_snapshot(&directory, &manifest_file, &manifest)?;
    let lease = SnapshotLease {
        manifest: manifest_file,
        manifest_version,
        snapshot,
        snapshot_version,
        file_name: manifest.file_name.clone(),
        directory,
        cache: Some(cache.clone()),
    };
    lease.ensure_current()?;
    Ok(manifest)
}

/// Nennt nachvollziehbare logische Nutzdaten. Gesperrte oder unvollständige
/// Bestände werden als ungeklärt bilanziert. Erst die Bereinigung prüft Inhalte.
pub fn inspect_snapshot_cache(
    path: &Path,
    sandbox: Option<&Path>,
    now: SystemTime,
) -> io::Result<SnapshotCacheUsage> {
    let mut usage = SnapshotCacheUsage::default();
    let Some(cache) = open_existing_cache(path, sandbox)? else {
        return Ok(usage);
    };
    let cutoff = snapshot_cutoff(now, SNAPSHOT_RETENTION)?;
    for (index, child) in std::fs::read_dir(cache.path())?.enumerate() {
        if index == INVENTORY_LIMIT {
            usage.truncated = true;
            break;
        }
        match child.and_then(|child| inspect_snapshot(&cache, child)) {
            Ok(manifest) => {
                usage.snapshots += 1;
                usage.bytes = usage.bytes.saturating_add(manifest.bytes);
                if u128::from(manifest.created_unix_ms) <= cutoff {
                    usage.expired += 1;
                }
            }
            Err(_) => usage.unclassified += 1,
        }
    }
    if !cache.is_current()? {
        return Err(snapshot_drift());
    }
    Ok(usage)
}

/// Verwendet dieselbe dateigebundene Alters- und Inhaltsprüfung wie die
/// reguläre Snapshot-Bereinigung. Eine fehlende Ablage wird nicht angelegt.
pub fn cleanup_snapshot_cache(
    path: &Path,
    sandbox: Option<&Path>,
    now: SystemTime,
) -> io::Result<u64> {
    let Some(cache) = open_existing_cache(path, sandbox)? else {
        return Ok(0);
    };
    cleanup_bound_snapshots(&cache, now, SNAPSHOT_RETENTION)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::{download_remote_snapshot, Cancel, LocalVfs};

    use super::super::SNAPSHOT_PREFIX;
    use super::*;

    #[test]
    fn bereinigung_erkennt_vollstaendige_und_teilweise_retired_kopien() {
        let area = tempfile::tempdir().unwrap();
        let base = area.path().canonicalize().unwrap();
        let cache = base.join("cache");
        let source = base.join("known.txt");
        std::fs::write(&source, b"known").unwrap();
        let future = SystemTime::now() + SNAPSHOT_RETENTION + Duration::from_secs(60);
        for remove_payload in [false, true] {
            let snapshot =
                download_remote_snapshot(&LocalVfs::new(), &source, &cache, &Cancel::new())
                    .unwrap();
            let path = Path::new(&snapshot.path);
            let dir = path.parent().unwrap();
            let anchor = RootHandle::open_nofollow(dir).unwrap();
            let claim = format!(
                ".retired-{}{}",
                dir.file_name().unwrap().to_string_lossy(),
                super::super::retired_suffix(&anchor)
            );
            let retired = cache.join(claim);
            std::fs::rename(dir, &retired).unwrap();
            if remove_payload {
                std::fs::remove_file(retired.join(path.file_name().unwrap())).unwrap();
            } else {
                let usage = inspect_snapshot_cache(&cache, Some(&base), future).unwrap();
                assert_eq!(usage.snapshots, 1);
                assert_eq!(usage.bytes, 5);
            }
            assert_eq!(
                cleanup_snapshot_cache(&cache, Some(&base), future).unwrap(),
                1
            );
            assert!(!retired.exists());
        }
    }

    #[test]
    fn speicherbilanz_und_bereinigung_erhalten_fremde_teilweise_und_gesperrte_kopien() {
        let area = tempfile::tempdir().unwrap();
        let base = area.path().canonicalize().unwrap();
        let cache = base.join("cache");
        let source = base.join("known.txt");
        std::fs::write(&source, b"known").unwrap();
        let unused = base.join("unused");
        let future = SystemTime::now() + SNAPSHOT_RETENTION + Duration::from_secs(60);
        let empty = inspect_snapshot_cache(&unused, Some(&base), future).unwrap();
        assert_eq!(empty.snapshots, 0);
        assert!(!unused.exists());

        let snapshot =
            download_remote_snapshot(&LocalVfs::new(), &source, &cache, &Cancel::new()).unwrap();
        let lease = snapshot.lease(&Cancel::new()).unwrap();
        let changed =
            download_remote_snapshot(&LocalVfs::new(), &source, &cache, &Cancel::new()).unwrap();
        std::fs::write(&changed.path, b"other").unwrap();
        let partial = cache.join(format!("{SNAPSHOT_PREFIX}{}", "a".repeat(32)));
        std::fs::create_dir(&partial).unwrap();
        std::fs::write(partial.join("fragment"), b"partial").unwrap();
        let unrelated = cache.join("unrelated");
        std::fs::write(&unrelated, b"foreign").unwrap();

        let checked = inspect_snapshot_cache(&cache, Some(&base), future).unwrap();
        assert_eq!(
            (
                checked.snapshots,
                checked.bytes,
                checked.expired,
                checked.unclassified
            ),
            (2, 10, 2, 2)
        );
        assert_eq!(
            cleanup_snapshot_cache(&cache, Some(&base), future).unwrap(),
            0
        );
        drop(lease);
        assert_eq!(
            cleanup_snapshot_cache(&cache, Some(&base), SystemTime::now()).unwrap(),
            0
        );
        assert_eq!(
            cleanup_snapshot_cache(&cache, Some(&base), future).unwrap(),
            1
        );
        assert!(!Path::new(&snapshot.path).exists());
        assert_eq!(std::fs::read(changed.path).unwrap(), b"other");
        assert_eq!(std::fs::read(unrelated).unwrap(), b"foreign");
        assert_eq!(std::fs::read(partial.join("fragment")).unwrap(), b"partial");
    }

    #[cfg(unix)]
    #[test]
    fn speicherverwaltung_verfolgt_keine_verlinkte_sandbox_ablage() {
        let area = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let base = area.path().canonicalize().unwrap();
        let linked = base.join("cache");
        std::os::unix::fs::symlink(outside.path(), &linked).unwrap();
        assert!(inspect_snapshot_cache(&linked, Some(&base), SystemTime::now()).is_err());
        assert!(cleanup_snapshot_cache(&linked, Some(&base), SystemTime::now()).is_err());
    }
}
