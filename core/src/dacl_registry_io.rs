//! Gebundene Dateizugriffe für die privaten DACL-Register.

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;

use crate::atomic_write::{atomic_write_vfs_with_mode, AtomicWriteMode};
use crate::i18n::tr;
use crate::local_fs::RootHandle;
use crate::{LocalVfs, Vfs};

const MAX_RECORD_BYTES: usize = 64 * 1024 * 1024;

pub(crate) struct WritePolicy {
    pub(crate) temp_prefix: &'static str,
    pub(crate) namespace_lost: &'static str,
    pub(crate) registry_replaced: &'static str,
    pub(crate) record_too_large: &'static str,
}

pub(crate) fn file_name(path: &Path) -> io::Result<&OsStr> {
    path.file_name().ok_or_else(|| {
        io::Error::other(tr(
            "Registrydatei hat keinen Dateinamen",
            "Registry file has no file name",
        ))
    })
}

pub(crate) fn utf8_file_name(path: &Path) -> io::Result<&str> {
    file_name(path)?.to_str().ok_or_else(|| {
        io::Error::other(tr(
            "Registryname ist kein UTF-8",
            "Registry name is not valid UTF-8",
        ))
    })
}

pub(crate) fn remove_exact(
    config: &RootHandle,
    path: &Path,
    outside_registry: &'static str,
) -> io::Result<()> {
    remove_exact_with_sync(config, path, outside_registry, |parent| {
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
            parent,
            parent.path(),
        ))
    })
}

fn remove_exact_with_sync(
    config: &RootHandle,
    path: &Path,
    outside_registry: &'static str,
    sync: impl FnOnce(&RootHandle) -> io::Result<()>,
) -> io::Result<()> {
    // Nur zuvor in unserem dauerhaft geschriebenen Commit benannte Metadaten.
    let parent = path
        .parent()
        .filter(|parent| parent.starts_with(config.path()))
        .ok_or_else(|| io::Error::other(outside_registry))?;
    let parent = RootHandle::open_beneath(config, parent)?;
    match crate::local_fs::remove_file_beneath(&parent, path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    // Ein früherer unlink kann sichtbar sein, bevor der Verzeichniseintrag
    // dauerhaft entfernt wurde. Auch die Wiederaufnahme muss denselben FD sichern.
    sync(&parent)
}

pub(crate) fn ensure_private_namespace(
    config: &RootHandle,
    namespace_lost: &'static str,
) -> io::Result<()> {
    if !config.is_current()? || !config.has_exclusive_namespace()? {
        return Err(io::Error::other(namespace_lost));
    }
    Ok(())
}

fn private_parent(
    config: &RootHandle,
    path: &Path,
    namespace_lost: &'static str,
) -> io::Result<()> {
    let relative = path
        .parent()
        .ok_or_else(|| {
            io::Error::other(tr(
                "Registrydatei hat keinen Elternordner",
                "Registry file has no parent directory",
            ))
        })?
        .strip_prefix(config.path())
        .map_err(io::Error::other)?;
    let mut held = RootHandle::open_nofollow(config.path())?;
    if held.identity() != config.identity() {
        return Err(io::Error::other(tr(
            "Registryordner wurde ausgetauscht",
            "Registry directory was replaced",
        )));
    }
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            return Err(io::Error::other(tr(
                "Ungültiger privater Registryordner",
                "Invalid private registry directory",
            )));
        };
        held.create_private_subdir(name)?;
        held = RootHandle::open_nofollow(&held.path().join(name))?;
        if !held.has_exclusive_namespace()? {
            return Err(io::Error::other(tr(
                "Registryunterordner verlor privaten Namensraum",
                "Registry subdirectory lost its private namespace",
            )));
        }
    }
    ensure_private_namespace(config, namespace_lost)
}

pub(crate) fn write_json(
    config: &RootHandle,
    path: &Path,
    value: &impl serde::Serialize,
    create: bool,
    policy: &WritePolicy,
) -> io::Result<()> {
    ensure_private_namespace(config, policy.namespace_lost)?;
    private_parent(config, path, policy.namespace_lost)?;
    let vfs = LocalVfs::rooted(config.path())?;
    if Vfs::anchored_identity(&vfs) != Some(config.identity()) {
        return Err(io::Error::other(policy.registry_replaced));
    }
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(io::Error::other(policy.record_too_large));
    }
    atomic_write_vfs_with_mode(
        &vfs,
        path,
        &bytes,
        policy.temp_prefix,
        if create {
            AtomicWriteMode::Create
        } else {
            AtomicWriteMode::Replace
        },
        Some(0o600),
    )
}

/// Register liegen direkt im gebundenen Konfigurationsordner. Nur ein
/// sichtbarer, unveränderter Stand darf nach dem Flush als dauerhaft gelten.
pub(crate) fn read_synced_ledger(config: &RootHandle, name: &str) -> io::Result<serde_json::Value> {
    let path = config.path().join(name);
    #[cfg(windows)]
    let file = config.open_child_rdwr_nofollow(std::ffi::OsStr::new(name))?;
    #[cfg(not(windows))]
    let file = crate::local_fs::open_read_beneath(config, &path)?;
    let read = |handle: &std::fs::File| -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        handle
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(io::Error::other(crate::i18n::tr(
                "Register zu groß",
                "Registry too large",
            )));
        }
        Ok(bytes)
    };
    let bytes = read(&file)?;
    let value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    file.sync_all()?;
    crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
        config,
        config.path(),
    ))?;
    let visible = crate::local_fs::open_read_beneath(config, &path).map_err(io::Error::other)?;
    if !config.is_current()?
        || !crate::os_io::file_handle_identity(&file)?
            .same_object(crate::os_io::file_handle_identity(&visible)?)
        || read(&visible)? != bytes
    {
        return Err(io::Error::other(crate::i18n::tr(
            "Register während der Prüfung geändert",
            "Registry changed during verification",
        )));
    }
    Ok(value)
}

pub(crate) fn read_json<T: serde::de::DeserializeOwned>(
    config: &RootHandle,
    path: &Path,
    record_too_large: &'static str,
) -> io::Result<T> {
    let mut bytes = Vec::new();
    crate::local_fs::open_read_beneath(config, path)?
        .take(MAX_RECORD_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > MAX_RECORD_BYTES {
        return Err(io::Error::other(record_too_large));
    }
    serde_json::from_slice(&bytes).map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removal_retry_syncs_the_bound_parent_after_unlink_already_succeeded() {
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        let records = root.join("records");
        std::fs::create_dir(&records).unwrap();
        let record = records.join("record.json");
        std::fs::write(&record, b"fixture").unwrap();
        let config = RootHandle::open_nofollow(&root).unwrap();
        let first = remove_exact_with_sync(&config, &record, "outside fixture", |parent| {
            assert_eq!(parent.path(), records);
            assert!(!record.exists());
            Err(io::Error::other("test fsync failure"))
        });
        assert!(first.is_err());
        let mut synced = false;
        remove_exact_with_sync(&config, &record, "outside fixture", |parent| {
            assert_eq!(parent.path(), records);
            synced = true;
            crate::local_fs::sync_dir_beneath(parent, parent.path())
        })
        .unwrap();
        assert!(synced);
    }
}
