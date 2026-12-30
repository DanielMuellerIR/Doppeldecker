//! Reflinks ausschließlich für bestätigte Ersetzungen im privaten Staging.

use super::{entry_from_stat, mount_identity_from_fd, open_final_from};
use crate::i18n::tr;
use crate::local_staging::LocalStaging;
use crate::sync::SyncTargetProof;
use crate::vfs::Vfs;
use rustix::fs::{fstat, seek, Mode, OFlags, SeekFrom, Stat};
use std::fs::File;
use std::io;
use std::os::fd::OwnedFd;
use std::path::Path;

pub(crate) fn open_sync_delta_temp(
    vfs: &dyn Vfs,
    stage: &LocalStaging,
    target: &Path,
    candidate: &Path,
    expected: &SyncTargetProof,
) -> io::Result<Option<File>> {
    if candidate.parent() != Some(stage.directory.path()) || !stage.directory.is_private()? {
        return Ok(None);
    }
    stage.verify_parent()?;
    if !stage.directory.is_current()? {
        return Err(crate::real_mode::plan_drift(tr(
            "Privates Staging vor Delta-Übertragung ausgetauscht",
            "Private staging was replaced before delta transfer",
        )));
    }
    let mount = stage.directory.current_mount_identity()?;
    #[cfg(target_os = "macos")]
    let supported = mount.fs_type == "apfs";
    #[cfg(target_os = "linux")]
    let supported = matches!(mount.fs_type.as_str(), "0x9123683e" | "0x58465342"); // Btrfs, XFS
    if !supported {
        return Ok(None);
    }

    // Das bisherige Ziel wird ausschließlich lesend geöffnet. Der Beleg wird am
    // gehaltenen Objekt geprüft, damit ein Namenstausch keine andere Klonbasis lädt.
    let basis = match open_final_from(Some(&stage.parent), target, OFlags::RDONLY, Mode::empty()) {
        Ok(basis) => basis,
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
        Err(error) => return Err(error),
    };
    let stat = fstat(&basis)?;
    let entry = entry_from_stat(String::new(), &stat, None);
    if !entry.is_file || !expected.matches_identity(&entry) {
        return Err(crate::real_mode::plan_drift(tr(
            "Zieldatei vor Delta-Übertragung verändert",
            "Target file changed before delta transfer",
        )));
    }
    if stat.st_nlink != 1 || mount_identity_from_fd(&basis)? != mount {
        return Ok(None);
    }
    // Eine reguläre Portable-Vollkopie schreibt dicht. Der Klon darf deshalb
    // keine Löcher des alten Ziels übernehmen.
    if !seek(&basis, SeekFrom::Hole(0)).is_ok_and(|hole| hole == entry.size) {
        return Ok(None);
    }

    clone_temp(vfs, stage, candidate, &basis, &stat)
}

#[cfg(target_os = "macos")]
fn clone_temp(
    vfs: &dyn Vfs,
    stage: &LocalStaging,
    candidate: &Path,
    basis: &OwnedFd,
    stat: &Stat,
) -> io::Result<Option<File>> {
    use rustix::fs::{fchmod, fclonefileat, CloneFlags};

    // APFS übernimmt Flags und xattrs einschließlich Resource Forks. Zulässig
    // ist nur der vom Kernel vergebene Zustand einer frischen Datei in diesem
    // Staging. Die regulär angelegte, gehaltene Lease dient als Referenz.
    if stat.st_flags != 0 || creation_attributes(basis).is_none() {
        return Ok(None);
    }
    let reference = rustix::io::dup(stage.creation_reference())?;
    let Some(fresh_attributes) = creation_attributes(&reference) else {
        return Ok(None);
    };
    let started = std::time::SystemTime::now();
    let name = candidate
        .file_name()
        .ok_or_else(|| super::invalid_path(candidate))?;
    // Ohne CLONE_ACL erbt der Klon die ACL des privaten Ordners. Der übliche
    // Staging-Helfer wendet später die Vererbung des echten Zielordners an.
    match fclonefileat(basis, stage.directory.fd(), name, CloneFlags::NOOWNERCOPY) {
        Ok(()) => {}
        Err(error) if unsupported_clone(&error.into()) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    finish_created_temp(vfs, stage, candidate, || {
        let fd = match open_final_from(
            Some(&stage.directory),
            candidate,
            OFlags::RDWR,
            Mode::empty(),
        ) {
            Ok(fd) => fd,
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return Ok(None),
            Err(error) => return Err(error),
        };
        let cloned = fstat(&fd)?;
        if cloned.st_flags != 0 || creation_attributes(&fd).as_ref() != Some(&fresh_attributes) {
            return Ok(None);
        }
        if cloned.st_nlink != 1 || cloned.st_ino == stat.st_ino || cloned.st_size != stat.st_size {
            return Err(crate::real_mode::plan_drift(tr(
                "APFS meldet keinen unabhängigen Klon in der erwarteten Größe",
                "APFS did not return an independent clone of the expected size",
            )));
        }
        // Bis zur regulären Modusübernahme ist die Datei nur dem Besitzer
        // zugänglich. Clonefile übernimmt alte Zeitstempel, daher frisch setzen.
        fchmod(&fd, Mode::RUSR | Mode::WUSR)?;
        let since_epoch = started
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let file = File::from(fd);
        file.set_times(
            std::fs::FileTimes::new()
                .set_accessed(started)
                .set_modified(started),
        )?;
        super::set_copy_creation_time(
            Some(&stage.directory),
            candidate,
            crate::vfs::FileCreationTime {
                seconds: i64::try_from(since_epoch.as_secs()).map_err(io::Error::other)?,
                nanoseconds: since_epoch.subsec_nanos(),
            },
        )?;
        Ok(Some(file))
    })
}

#[cfg(target_os = "macos")]
fn creation_attributes(fd: &OwnedFd) -> Option<Vec<crate::metadata::XattrValue>> {
    use std::os::fd::AsRawFd;

    const PROVENANCE: &[u8] = b"com.apple.provenance";
    // SAFETY: Der gehaltene FD bleibt offen. Ein Nullpuffer mit Länge null fragt
    // ausschließlich die Länge der Namensliste inklusive Kompressionsattributen ab.
    let bytes = unsafe {
        libc::flistxattr(
            fd.as_raw_fd(),
            std::ptr::null_mut(),
            0,
            libc::XATTR_SHOWCOMPRESSION,
        )
    };
    if bytes == 0 {
        return Some(Vec::new());
    }
    if bytes != (PROVENANCE.len() + 1) as isize {
        return None;
    }
    let attributes = super::read_xattrs_from_fd(fd).ok()?;
    // Die geschützte Herkunftsmarkierung wird weder entfernt noch umgeschrieben.
    matches!(attributes.as_slice(), [item] if item.name == PROVENANCE).then_some(attributes)
}

#[cfg(target_os = "linux")]
fn clone_temp(
    vfs: &dyn Vfs,
    stage: &LocalStaging,
    candidate: &Path,
    basis: &OwnedFd,
    stat: &Stat,
) -> io::Result<Option<File>> {
    let fd = open_final_from(
        Some(&stage.directory),
        candidate,
        OFlags::RDWR | OFlags::CREATE | OFlags::EXCL,
        super::FILE_MODE,
    )?;
    finish_created_temp(vfs, stage, candidate, || {
        // FICLONE teilt ausschließlich Datenextents. Rechte, Eigentümer, Zeiten
        // und xattrs bleiben die der regulär und exklusiv angelegten Tempdatei.
        match rustix::fs::ioctl_ficlone(&fd, basis) {
            Ok(()) => {
                if fstat(&fd)?.st_size != stat.st_size {
                    return Err(crate::real_mode::plan_drift(tr(
                        "Zielgröße während der Delta-Übertragung verändert",
                        "Target size changed during delta transfer",
                    )));
                }
                Ok(Some(File::from(fd)))
            }
            Err(error) if unsupported_clone(&error.into()) => Ok(None),
            Err(error) => Err(error.into()),
        }
    })
}

fn unsupported_clone(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(
            libc::ENOTSUP
                | libc::ENOTTY
                | libc::EINVAL
                | libc::EXDEV
                | libc::EACCES
                | libc::EPERM
                | libc::ENOSYS
        )
    )
}

fn finish_created_temp(
    vfs: &dyn Vfs,
    stage: &LocalStaging,
    candidate: &Path,
    prepare: impl FnOnce() -> io::Result<Option<File>>,
) -> io::Result<Option<File>> {
    let prepared = (|| {
        stage.record("created", candidate, None)?;
        if let Some(file) = prepare()? {
            stage.inherit_file(&file)?;
            return Ok(Some(file));
        }
        Ok(None)
    })();
    if prepared.as_ref().is_ok_and(Option::is_some) {
        return prepared;
    }
    // Nur ein nachweislich entfernter eigener Klon erlaubt den Vollkopiepfad.
    let cleanup = vfs.cleanup_owned_temp(candidate).and_then(|removed| {
        if removed {
            Ok(())
        } else {
            Err(io::Error::other(tr(
                "Eigener Delta-Temp konnte nicht gebunden werden",
                "Could not bind the owned delta temp",
            )))
        }
    });
    if let Err(cleanup) = cleanup {
        let error = prepared.err().unwrap_or_else(|| {
            io::Error::other(tr(
                "Delta-Klon wird verworfen",
                "Discarding the delta clone",
            ))
        });
        return Err(crate::error::with_recovery_path(error, candidate, &cleanup));
    }
    prepared
}
