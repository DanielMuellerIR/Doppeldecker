//! Flüchtiger Rückweg für ein erfolgreich umbenanntes oder auf demselben
//! Dateisystem verschobenes Objekt. Die Oberfläche bekommt nie einen frei
//! wählbaren Rückweg. Der ursprüngliche Name muss beim Rückweg noch frei sein.
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::tr;
#[cfg(not(windows))]
use crate::local_fs::LocalRenameMode;
use crate::local_fs::{self, RootHandle};
use crate::{Entry, LocalRootIdentity};

pub struct NameChange {
    original: PathBuf,
    current: PathBuf,
    before: Entry,
    source_parent: LocalRootIdentity,
    target_parent: LocalRootIdentity,
}

pub struct UndoNameChange(NameChange, #[cfg(windows)] crate::os_io::FileVersionStamp);

pub(crate) fn changed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        tr(
            "Der Eintrag oder sein Ordner hat sich geändert. Der Rückweg wurde verworfen.",
            "The item or its parent has changed. This undo action was discarded.",
        ),
    )
}

pub(crate) fn matches(entry: &Entry, before: &Entry) -> bool {
    !entry.is_symlink
        && entry.object_id().is_some()
        && entry.object_id() == before.object_id()
        && entry.is_file == before.is_file
        && entry.is_dir == before.is_dir
        && entry.size == before.size
        && entry.mtime == before.mtime
        && entry.created == before.created
}

fn absent(root: &RootHandle, path: &Path) -> bool {
    matches!(local_fs::stat_beneath(root, path), Err(e) if e.kind() == io::ErrorKind::NotFound)
}

impl NameChange {
    /// Fehlende Belege schließen nur den Rückweg aus. Der ursprüngliche Vorgang
    /// folgt unverändert seinen eigenen Prüfungen. Kein Handle über die Lebensdauer
    /// des Verlaufs halten, damit z.B. eine externe Platte auswerfbar bleibt.
    pub fn capture(original: &Path, current: &Path, sandbox: &Option<PathBuf>) -> Option<Self> {
        for path in [original, current] {
            if crate::validate_file_operation_root(path).ok()?.as_os_str() != path.as_os_str() {
                return None;
            }
            crate::fileops::guard(sandbox, path).ok()?;
        }
        let source = RootHandle::open_nofollow(original.parent()?).ok()?;
        let target = RootHandle::open_nofollow(current.parent()?).ok()?;
        let before = local_fs::stat_beneath(&source, original).ok()?;
        if before.is_symlink
            || !(before.is_file || before.is_dir)
            || before.object_id().is_none()
            || source.bound_identity().mount != target.bound_identity().mount
            || !absent(&target, current)
        {
            return None;
        }
        Some(Self {
            original: original.into(),
            current: current.into(),
            before,
            source_parent: source.bound_identity(),
            target_parent: target.bound_identity(),
        })
    }

    fn verify(&self) -> io::Result<(RootHandle, RootHandle)> {
        let source = RootHandle::open_nofollow(self.original.parent().ok_or_else(changed)?)?;
        let target = RootHandle::open_nofollow(self.current.parent().ok_or_else(changed)?)?;
        if source.bound_identity() != self.source_parent
            || target.bound_identity() != self.target_parent
            || !absent(&source, &self.original)
            || !matches(
                &local_fs::stat_beneath(&target, &self.current)?,
                &self.before,
            )
        {
            return Err(changed());
        }
        Ok((source, target))
    }

    pub fn confirmed(self) -> Option<UndoNameChange> {
        let (_source, _target) = self.verify().ok()?;
        #[cfg(not(windows))]
        return Some(UndoNameChange(self));
        #[cfg(windows)]
        {
            let stamp =
                local_fs::history_entry_version(&_target, &self.current, &self.before).ok()?;
            Some(UndoNameChange(self, stamp))
        }
    }
}

impl UndoNameChange {
    pub fn original(&self) -> &Path {
        &self.0.original
    }
    pub fn current(&self) -> &Path {
        &self.0.current
    }

    pub fn restore(self, sandbox: &Option<PathBuf>) -> io::Result<()> {
        let job = self.0;
        crate::fileops::guard(sandbox, &job.original)?;
        crate::fileops::guard(sandbox, &job.current)?;
        let (source, target) = job.verify()?;
        // Kein Ersetzen und kein Copy/Delete-Fallback. Unix kann die letzte
        // Namensprüfung nicht atomar mit renameat verbinden. Ein fehlgeschlagener
        // Nachweis nach dem Versuch erlaubt deshalb keinen automatischen Retry.
        #[cfg(windows)]
        local_fs::rename_history_entry(
            &target,
            &job.current,
            &source,
            &job.original,
            &job.before,
            self.1,
        )?;
        #[cfg(not(windows))]
        local_fs::rename_between(
            Some(&target),
            &job.current,
            Some(&source),
            &job.original,
            LocalRenameMode::NoReplace,
        )?;
        let verify = || -> io::Result<()> {
            // Windows kann Ordner ohne erhöhte Rechte nicht flushen. Nur
            // diese bekannte Grenze akzeptieren, alle Nachprüfungen beibehalten.
            local_fs::accept_windows_dir_sync_gap(source.sync())?;
            if job.source_parent != job.target_parent {
                local_fs::accept_windows_dir_sync_gap(target.sync())?;
            }
            if !matches(
                &local_fs::stat_beneath(&source, &job.original)?,
                &job.before,
            ) || !absent(&target, &job.current)
                || !source.is_current()?
                || !target.is_current()?
            {
                return Err(changed());
            }
            Ok(())
        };
        verify().map_err(|error| {
            crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                format!(
                    "{} {} → {} ({error})",
                    tr(
                        "Rückweg nicht bestätigt. Bitte beide Namen prüfen.",
                        "Undo could not be verified. Check both names."
                    ),
                    job.current.display(),
                    job.original.display()
                ),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[cfg(unix)]
    #[test]
    fn history_rejects_replaced_parent_even_if_link_points_to_original_directory() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let folder = base.join("folder");
        let moved = base.join("moved");
        fs::create_dir(&folder).unwrap();
        let original = folder.join("first");
        let current = folder.join("second");
        fs::write(&original, b"preserve").unwrap();
        let change = NameChange::capture(&original, &current, &None).unwrap();
        fs::rename(&original, &current).unwrap();
        let undo = change.confirmed().unwrap();
        fs::rename(&folder, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, &folder).unwrap();
        assert!(undo.restore(&None).is_err());
        assert_eq!(fs::read(moved.join("second")).unwrap(), b"preserve");
        assert_eq!(
            fs::symlink_metadata(moved.join("first"))
                .unwrap_err()
                .kind(),
            io::ErrorKind::NotFound
        );
    }

    #[test]
    fn history_undo_no_replace_and_drift() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let other = base.join("elsewhere");
        fs::create_dir(&other).unwrap();
        let a = base.join("old");
        let b = other.join("new");
        let sandbox = Some(base.clone());
        fs::write(&a, b"first").unwrap();
        let make = || {
            let change = NameChange::capture(&a, &b, &sandbox).unwrap();
            fs::rename(&a, &b).unwrap();
            change.confirmed().unwrap()
        };
        make().restore(&sandbox).unwrap();
        assert_eq!(fs::read(&a).unwrap(), b"first");
        let undo = make();
        fs::write(&a, b"other").unwrap();
        assert!(undo.restore(&sandbox).is_err());
        assert_eq!(fs::read(&a).unwrap(), b"other");
        assert_eq!(fs::read(&b).unwrap(), b"first");
        fs::remove_file(&b).unwrap();
        let undo = make();
        fs::rename(&b, other.join("parked")).unwrap();
        fs::write(&b, b"other").unwrap();
        assert!(undo.restore(&sandbox).is_err());
        assert!(a.symlink_metadata().is_err());
        assert_eq!(fs::read(&b).unwrap(), b"other");
    }
}
