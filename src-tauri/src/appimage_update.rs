//! Atomarer AppImage-Wechsel mit einem Rückweg aus der zuletzt laufenden Fassung.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    ffi::{CStr, CString},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    os::fd::AsRawFd,
    os::unix::ffi::OsStrExt,
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct ImageIdentity {
    device: u64,
    inode: u64,
    size: u64,
    modified: (i64, i64),
}

impl From<&Metadata> for ImageIdentity {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            size: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct UpdateReceipt {
    active_version: String,
    active: ImageIdentity,
    active_sha256: String,
    backup_version: String,
    backup: ImageIdentity,
    backup_sha256: String,
    // Belege aus älteren Ständen unterschieden vorhandene Hardlinks nicht.
    #[serde(default)]
    backup_owned: bool,
}

fn backup_path(directory: &Path, version: &str) -> Option<PathBuf> {
    (!version.is_empty()
        && version.len() <= 80
        && version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'+')))
    .then(|| directory.join(format!("Doppeldecker-{version}.previous.AppImage")))
}

fn image_digest(path: &Path, expected: &ImageIdentity) -> io::Result<String> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || ImageIdentity::from(&metadata) != *expected {
        return Err(io::Error::other("AppImage-Datei hat sich geändert"));
    }
    let mut sha256 = Sha256::new();
    io::copy(&mut file, &mut sha256)?;
    let path_metadata = fs::symlink_metadata(path)?;
    if !path_metadata.is_file() || ImageIdentity::from(&path_metadata) != *expected {
        return Err(io::Error::other("AppImage-Datei hat sich geändert"));
    }
    Ok(format!("{:x}", sha256.finalize()))
}

fn read_receipt(path: &Path, uid: u32) -> io::Result<Option<UpdateReceipt>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != uid
        || metadata.mode() & 0o077 != 0
        || metadata.len() > 4096
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Ungültiger AppImage-Beleg",
        ));
    }
    Ok(Some(serde_json::from_reader(file.take(4096))?))
}

fn write_receipt(directory: &Path, path: &Path, receipt: &UpdateReceipt) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer(&mut staged, receipt)?;
    staged.as_file().sync_all()?;
    staged.persist(path).map_err(|error| error.error)?;
    Ok(())
}

fn claim_and_remove_backup(
    directory: &File,
    name: &CStr,
    receipt: &UpdateReceipt,
) -> io::Result<()> {
    // Die Umbenennungen beziehen sich auf das gesperrte Eltern-Handle.
    // Auf dem öffentlichen Namen findet nach der Prüfung kein unlink statt.
    let pinned = PathBuf::from(format!("/proc/self/fd/{}", directory.as_raw_fd()));
    let visible = pinned.join(std::ffi::OsStr::from_bytes(name.to_bytes()));
    if !image_digest(&visible, &receipt.backup).is_ok_and(|hash| hash == receipt.backup_sha256) {
        return Ok(());
    }
    let private = tempfile::Builder::new()
        .prefix(".doppeldecker-retired-")
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&pinned)?
        .keep();
    let result = (|| {
        let held = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
            .open(&private)?;
        // SAFETY: gültige Verzeichnis-Handles und NUL-terminierte einzelne Namen.
        if unsafe {
            libc::renameat2(
                directory.as_raw_fd(),
                name.as_ptr(),
                held.as_raw_fd(),
                c"backup".as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        let candidate = PathBuf::from(format!("/proc/self/fd/{}/backup", held.as_raw_fd()));
        if image_digest(&candidate, &receipt.backup).is_ok_and(|hash| hash == receipt.backup_sha256)
        {
            return fs::remove_file(candidate);
        }
        // SAFETY: wie beim Claim. Der ursprüngliche Name kann inzwischen
        // neu belegt sein und darf in diesem Fall nicht überschrieben werden.
        if unsafe {
            libc::renameat2(
                held.as_raw_fd(),
                c"backup".as_ptr(),
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    })();
    if let Err(cleanup) = fs::remove_dir(&private) {
        eprintln!(
            "{} {} ({cleanup})",
            doppeldecker_core::i18n::tr(
                "AppImage-Sicherung konnte nicht automatisch bereinigt werden.",
                "AppImage backup could not be cleaned up automatically.",
            ),
            private.canonicalize().unwrap_or(private).display()
        );
    }
    result
}

fn retire_backup(
    directory: &Path,
    directory_handle: &File,
    previous: &Path,
    next: &UpdateReceipt,
    receipt: Option<UpdateReceipt>,
) {
    let Some(receipt) = receipt else { return };
    // Der laufende Stand muss nach Version, Dateiidentität und Inhalt mit dem
    // zuvor installierten Image übereinstimmen, bevor sein Rückweg weichen darf.
    if !receipt.backup_owned
        || receipt.active_version != next.backup_version
        || receipt.active != next.backup
        || receipt.active_sha256 != next.backup_sha256
    {
        return;
    }
    let Some(older) = backup_path(directory, &receipt.backup_version) else {
        return;
    };
    if older != previous {
        if let Some(name) = older
            .file_name()
            .and_then(|name| CString::new(name.as_encoded_bytes()).ok())
        {
            if let Err(error) = claim_and_remove_backup(directory_handle, &name, &receipt) {
                eprintln!(
                    "{} {error}",
                    doppeldecker_core::i18n::tr(
                        "Ältere AppImage-Sicherung blieb erhalten.",
                        "The older AppImage backup was retained.",
                    )
                );
            }
        }
    }
}

pub(crate) fn replace_appimage(
    current: &Path,
    version: &str,
    next_version: &str,
    bytes: &[u8],
) -> io::Result<()> {
    if !bytes.starts_with(b"\x7fELF") || bytes.get(8..11) != Some(&b"AI\x02"[..]) {
        return Err(io::Error::other(doppeldecker_core::i18n::tr(
            "Die signierte Nutzlast ist kein AppImage",
            "The signed payload is not an AppImage",
        )));
    }
    let filename = current
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    // SAFETY: geteuid liest die effektive Benutzer-ID ohne Argumente oder Zeiger.
    let uid = unsafe { libc::geteuid() };
    if !current.is_absolute() || filename.ends_with(".previous.AppImage") {
        return Err(io::Error::other(doppeldecker_core::i18n::tr(
            "Die aktive AppImage-Datei gehört keinem aktualisierbaren Benutzerpaket",
            "The active AppImage file does not belong to an updatable user package",
        )));
    }
    let directory = current.parent().ok_or_else(|| {
        io::Error::other(doppeldecker_core::i18n::tr(
            "AppImage-Ordner fehlt",
            "AppImage folder is missing",
        ))
    })?;
    // Nur ein ausschließlich vom Benutzer beschreibbarer Ordner darf alte
    // Sicherungen verwalten. Die Verzeichnissperre serialisiert eigene Updater
    // auch dann, wenn das aktive Image während des Updates umbenannt wird.
    let directory_handle = File::open(directory)?;
    directory_handle.try_lock().map_err(io::Error::from)?;
    let directory_meta = directory_handle.metadata()?;
    let active = fs::symlink_metadata(current)?;
    if !active.is_file() || active.uid() != uid {
        return Err(io::Error::other(doppeldecker_core::i18n::tr(
            "Die aktive AppImage-Datei gehört keinem aktualisierbaren Benutzerpaket",
            "The active AppImage file does not belong to an updatable user package",
        )));
    }

    let receipt_path = current.with_file_name(format!(".{filename}.rollback.json"));
    let can_record_rollback = directory_meta.uid() == uid && directory_meta.mode() & 0o022 == 0;
    let receipt = can_record_rollback
        .then(|| read_receipt(&receipt_path, uid).ok())
        .flatten();
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(bytes)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(active.mode() & 0o777))?;
    staged.as_file().sync_all()?;

    let previous = backup_path(directory, version)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "Ungültige AppImage-Version"))?;
    let created_backup = match fs::hard_link(current, &previous) {
        Ok(()) => true,
        Err(error) => {
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
            let saved = fs::symlink_metadata(&previous)?;
            if !saved.is_file() || saved.dev() != active.dev() || saved.ino() != active.ino() {
                return Err(error);
            }
            false
        }
    };
    let staged_identity = ImageIdentity::from(&staged.as_file().metadata()?);
    let active_identity = ImageIdentity::from(&active);
    let next = receipt.as_ref().and_then(|_| {
        let backup_sha256 = image_digest(&previous, &active_identity).ok()?;
        let backup_owned = created_backup
            || receipt
                .as_ref()
                .and_then(Option::as_ref)
                .is_some_and(|prior| {
                    prior.backup_owned
                        && prior.backup_version == version
                        && prior.backup == active_identity
                        && prior.backup_sha256 == backup_sha256
                });
        Some(UpdateReceipt {
            active_version: next_version.to_owned(),
            active: staged_identity,
            active_sha256: format!("{:x}", Sha256::digest(bytes)),
            backup_version: version.to_owned(),
            backup: active_identity,
            backup_sha256,
            backup_owned,
        })
    });
    // Erst wenn die vorige Fassung erreichbar ist, wird der aktive Dateiname
    // in einem atomaren Schritt auf das fertig geschriebene Paket umgelegt.
    staged.persist(current).map_err(|error| error.error)?;
    // Das aktive Image und sein Rückweg müssen dauerhaft erreichbar sein.
    // Ein fehlgeschlagener Sync lässt den bereits vollzogenen Wechsel bestehen,
    // verhindert aber jede Löschung der älteren Sicherung.
    let durable = directory_handle.sync_all().is_ok();
    if let Some(next) = next.filter(|next| {
        durable
            && write_receipt(directory, &receipt_path, next).is_ok()
            && directory_handle.sync_all().is_ok()
    }) {
        retire_backup(
            directory,
            &directory_handle,
            &previous,
            &next,
            receipt.flatten(),
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    const FIRST: &[u8] = b"\x7fELF\x00\x00\x00\x00AI\x02first";
    const SECOND: &[u8] = b"\x7fELF\x00\x00\x00\x00AI\x02second";
    const THIRD: &[u8] = b"\x7fELF\x00\x00\x00\x00AI\x02third";

    fn private_directory() -> tempfile::TempDir {
        let work = tempfile::tempdir().unwrap();
        // Auf Rechnern mit umask 0002 wäre der Temp-Ordner sonst gruppenbeschreibbar.
        fs::set_permissions(work.path(), fs::Permissions::from_mode(0o700)).unwrap();
        work
    }

    #[test]
    fn atomic_appimage_install_retains_original_and_rejects_bad_payloads() {
        let work = private_directory();
        let current = work.path().join("Doppeldecker.AppImage");
        let previous = work.path().join("Doppeldecker-1.0.3.previous.AppImage");
        fs::write(&current, FIRST).unwrap();
        assert!(replace_appimage(&current, "1.0.3", "1.0.4", b"invalid").is_err());
        assert_eq!(fs::read(&current).unwrap(), FIRST);
        assert!(!previous.exists());
        replace_appimage(&current, "1.0.3", "1.0.4", SECOND).unwrap();
        assert_eq!(fs::read(&previous).unwrap(), FIRST);
        assert_eq!(fs::read(&current).unwrap(), SECOND);
        assert!(replace_appimage(&current, "1.0.3", "1.0.4", SECOND).is_err());
        assert_eq!(fs::read(&current).unwrap(), SECOND);
        assert_eq!(fs::read(&previous).unwrap(), FIRST);
    }

    #[test]
    fn activated_version_retires_only_its_recorded_predecessor_after_next_install() {
        let work = private_directory();
        let current = work.path().join("Doppeldecker.AppImage");
        let legacy = work.path().join("Doppeldecker-0.9.9.previous.AppImage");
        let older = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
        let previous = work.path().join("Doppeldecker-1.0.1.previous.AppImage");
        fs::write(&current, FIRST).unwrap();
        fs::write(&legacy, b"manuell behalten").unwrap();

        replace_appimage(&current, "1.0.0", "1.0.1", SECOND).unwrap();
        assert_eq!(fs::read(&older).unwrap(), FIRST);
        assert!(replace_appimage(&current, "1.0.1", "1.0.2", b"invalid").is_err());
        assert_eq!(fs::read(&older).unwrap(), FIRST);

        replace_appimage(&current, "1.0.1", "1.0.2", THIRD).unwrap();
        assert!(!older.exists());
        assert_eq!(fs::read(&previous).unwrap(), SECOND);
        assert_eq!(fs::read(&current).unwrap(), THIRD);
        assert_eq!(fs::read(legacy).unwrap(), b"manuell behalten");
    }

    #[test]
    fn foreign_backup_never_leaves_its_name() {
        let work = private_directory();
        let current = work.path().join("Doppeldecker.AppImage");
        let older = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
        fs::write(&current, FIRST).unwrap();
        replace_appimage(&current, "1.0.0", "1.0.1", SECOND).unwrap();
        fs::remove_file(&older).unwrap();
        fs::write(&older, b"fremd").unwrap();
        replace_appimage(&current, "1.0.1", "1.0.2", THIRD).unwrap();
        assert_eq!(fs::read(older).unwrap(), b"fremd");
    }

    #[test]
    fn preexisting_backup_hardlink_is_not_a_managed_backup() {
        let work = private_directory();
        let current = work.path().join("Doppeldecker.AppImage");
        let user_link = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
        fs::write(&current, FIRST).unwrap();
        fs::hard_link(&current, &user_link).unwrap();
        replace_appimage(&current, "1.0.0", "1.0.1", SECOND).unwrap();
        replace_appimage(&current, "1.0.1", "1.0.2", THIRD).unwrap();
        assert_eq!(fs::read(user_link).unwrap(), FIRST);
    }

    #[test]
    fn changed_bytes_with_same_length_and_mtime_prevent_retention_cleanup() {
        for modify_backup in [false, true] {
            let work = private_directory();
            let current = work.path().join("Doppeldecker.AppImage");
            let older = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
            fs::write(&current, FIRST).unwrap();
            replace_appimage(&current, "1.0.0", "1.0.1", SECOND).unwrap();

            let changed_path = if modify_backup { &older } else { &current };
            let old_meta = fs::metadata(changed_path).unwrap();
            let mut changed = fs::read(changed_path).unwrap();
            *changed.last_mut().unwrap() = b'w';
            fs::write(changed_path, &changed).unwrap();
            File::open(changed_path)
                .unwrap()
                .set_modified(old_meta.modified().unwrap())
                .unwrap();
            assert!(
                ImageIdentity::from(&fs::metadata(changed_path).unwrap())
                    == ImageIdentity::from(&old_meta)
            );
            replace_appimage(&current, "1.0.1", "1.0.2", THIRD).unwrap();
            assert_eq!(
                fs::read(older).unwrap(),
                if modify_backup { &changed } else { FIRST }
            );
        }
    }

    #[test]
    fn busy_directory_prevents_a_concurrent_update() {
        let work = private_directory();
        let current = work.path().join("Doppeldecker.AppImage");
        let backup = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
        fs::write(&current, FIRST).unwrap();
        let lock = File::open(work.path()).unwrap();
        lock.try_lock().unwrap();
        assert!(replace_appimage(&current, "1.0.0", "1.0.1", SECOND).is_err());
        assert_eq!(fs::read(current).unwrap(), FIRST);
        assert!(!backup.exists());
    }

    #[test]
    fn foreign_replacement_and_mismatched_activation_are_retained() {
        for replaced_backup in [false, true] {
            let work = private_directory();
            let current = work.path().join("Doppeldecker.AppImage");
            let older = work.path().join("Doppeldecker-1.0.0.previous.AppImage");
            fs::write(&current, FIRST).unwrap();
            replace_appimage(&current, "1.0.0", "1.0.1", SECOND).unwrap();

            let installed_version = if replaced_backup {
                fs::remove_file(&older).unwrap();
                symlink(&current, &older).unwrap();
                "1.0.1"
            } else {
                "1.0.2"
            };
            replace_appimage(&current, installed_version, "1.0.3", THIRD).unwrap();
            assert!(fs::symlink_metadata(older).is_ok());
            assert_eq!(fs::read(&current).unwrap(), THIRD);
        }
    }
}
