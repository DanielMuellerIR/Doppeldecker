//! Gebundener lokaler Dateizugriff und private Eingaben für Vorschau-Helfer.

use crate::i18n::tr;
use crate::local_fs::{self, RootHandle};
use crate::local_read::FileVersion;
use crate::{os_io, Cancel};
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Lesender Zugriff auf eine konkrete lokale Dateiversion. Root, Eltern und
/// Quelldatei bleiben geöffnet. Die Bindung wird vor und nach jedem Read geprüft.
pub struct LocalPreview {
    directories: Vec<RootHandle>,
    path: PathBuf,
    file: File,
    version: FileVersion,
    size: u64,
    #[cfg(windows)]
    position_lock: std::sync::Mutex<()>,
}

impl LocalPreview {
    /// `source` ist ein absoluter Pfad unter dem absoluten Pane-Root.
    pub fn open(root: &Path, source: &Path) -> io::Result<Self> {
        let root = crate::path::strip_windows_verbatim_prefix(root);
        let path = crate::path::strip_windows_verbatim_prefix(source);
        let relative = path.strip_prefix(&root).map_err(|_| invalid_scope())?;
        let relative_parent = relative.parent().ok_or_else(invalid_scope)?;
        if !root.is_absolute()
            || crate::validate_file_operation_root(&root)?.as_os_str() != root.as_os_str()
            || crate::validate_file_operation_root(&path)?.as_os_str() != path.as_os_str()
        {
            return Err(invalid_scope());
        }

        let mut current = RootHandle::open_nofollow(&root)?;
        let mut directories = Vec::new();
        for component in relative_parent.components() {
            let next =
                RootHandle::open_beneath(&current, &current.path().join(component.as_os_str()))?;
            directories.push(current);
            current = next;
        }
        let file = open_regular(&current, &path)?;
        let version = FileVersion::from_file(&file)?;
        let size = file.metadata()?.len();
        directories.push(current);
        let preview = Self {
            directories,
            path,
            file,
            version,
            size,
            #[cfg(windows)]
            position_lock: std::sync::Mutex::new(()),
        };
        preview.verify()?;
        Ok(preview)
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// Liest ab `offset` bis zu `buf.len()` Bytes. Am oder hinter dem Dateiende
    /// werden null Bytes geliefert. Nach Fehlern ist der Puffer zu verwerfen.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.verify()?;
        let remaining = usize::try_from(self.size.saturating_sub(offset)).unwrap_or(usize::MAX);
        let wanted = remaining.min(buf.len());
        if wanted == 0 {
            return Ok(0);
        }
        // Windows `seek_read` verändert auch den gemeinsamen File Cursor.
        #[cfg(windows)]
        let _position = self.position_lock.lock().unwrap_or_else(|e| e.into_inner());
        let read = os_io::read_at(&self.file, &mut buf[..wanted], offset);
        self.verify()?;
        match read? {
            0 => Err(drift()),
            n => Ok(n),
        }
    }

    /// Öffnet einen unabhängigen, rein lesenden Deskriptor für einen Renderer.
    /// Nach dessen Arbeit muss der Aufrufer vor der Verwendung des Ergebnisses
    /// erneut [`Self::verify`] ausführen.
    pub fn try_clone_file(&self) -> io::Result<File> {
        self.verify()?;
        let file = open_regular(self.parent(), &self.path).map_err(binding_error)?;
        if FileVersion::from_file(&file)? != self.version {
            return Err(drift());
        }
        self.verify()?;
        Ok(file)
    }

    /// Prüft den sichtbaren Pfad und die vollständige Version des gehaltenen FDs.
    pub fn verify(&self) -> io::Result<()> {
        let mut directories = self.directories.iter();
        let root = directories.next().expect("Vorschau hält ihren Root");
        if !root.is_current().map_err(binding_error)? {
            return Err(drift());
        }
        let mut parent = root;
        for expected in directories {
            let visible =
                RootHandle::open_beneath(parent, expected.path()).map_err(binding_error)?;
            if visible.bound_identity() != expected.bound_identity() {
                return Err(drift());
            }
            parent = expected;
        }
        let visible = open_regular(parent, &self.path).map_err(binding_error)?;
        if FileVersion::from_file(&visible)? != self.version
            || FileVersion::from_file(&self.file)? != self.version
        {
            return Err(drift());
        }
        Ok(())
    }

    fn parent(&self) -> &RootHandle {
        self.directories.last().expect("Vorschau hält ihren Root")
    }
}

fn open_regular(parent: &RootHandle, path: &Path) -> io::Result<File> {
    // lstat vor der Datenöffnung hält insbesondere Spezialdateien fern. Der
    // Daten-Open folgt auch bei einem später eingesetzten Symlink keinem Ziel.
    let entry = local_fs::stat_beneath(parent, path)?;
    if !entry.is_file || entry.is_symlink {
        return Err(not_regular());
    }
    let file = local_fs::open_analysis_file(parent, path)?;
    let identity = os_io::file_handle_identity(&file)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || entry.size != metadata.len()
        || entry.device != Some(identity.volume)
        || entry.inode != Some(identity.file_id_lo)
        || entry.inode_high != identity.file_id_hi
    {
        return Err(drift());
    }
    Ok(file)
}

fn invalid_scope() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        tr(
            "Vorschaudatei muss innerhalb des gebundenen Pane-Roots liegen",
            "Preview file must lie inside the bound pane root",
        ),
    )
}

fn not_regular() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        tr(
            "Vorschau benötigt eine reguläre Datei ohne Symlink",
            "Preview requires a regular file without symbolic links",
        ),
    )
}

fn drift() -> io::Error {
    crate::real_mode::plan_drift(tr(
        "Identität oder Version der lokalen Vorschaudatei änderte sich",
        "The local preview file changed its identity or version",
    ))
}

fn binding_error(error: io::Error) -> io::Error {
    #[cfg(unix)]
    if error.raw_os_error() == Some(libc::ELOOP) {
        return drift();
    }
    match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::InvalidInput
        | io::ErrorKind::Unsupported => drift(),
        _ => error,
    }
}

/// Stellt die geprüfte Quellversion als private reguläre Datei für lokale
/// Vorschau-Helfer bereit. Der Aufrufer besitzt und entfernt den frisch
/// angelegten privaten Arbeitsordner. `allow_copy` erlaubt eine blockweise
/// Vollkopie, wenn der native Klon für diese Quelle nicht verfügbar ist.
pub fn stage_local(
    root: &Path,
    source: &Path,
    work: &Path,
    allow_copy: bool,
    cancel: &Cancel,
) -> io::Result<PathBuf> {
    check_cancel(cancel)?;
    let preview = LocalPreview::open(root, source)?;
    let work = RootHandle::open_nofollow(work)?;
    check_private(&work)?;
    let name = input_name(source);
    let name = OsStr::new(&name);
    let path = work.path().join(name);

    preview.verify()?;
    check_cancel(cancel)?;
    let file = match try_clone_to(&preview, &work, name)? {
        Some(file) => file,
        None if allow_copy => copy_to(&preview, &work, name, cancel)?,
        None => {
            check_cancel(cancel)?;
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Für diese Vorschau ist eine lokale Kopie erforderlich",
                    "This preview requires a local copy",
                ),
            ));
        }
    };

    let verified = (|| {
        check_cancel(cancel)?;
        check_private(&work)?;
        let visible = open_regular(&work, &path).map_err(binding_error)?;
        let identity = os_io::file_handle_identity(&file)?;
        if !file.metadata()?.is_file()
            || file.metadata()?.len() != preview.size()
            || identity.nlink != 1
            || identity.same_object(os_io::file_handle_identity(&preview.file)?)
            || FileVersion::from_file(&visible)? != FileVersion::from_file(&file)?
        {
            return Err(drift());
        }
        preview.verify()?;
        check_cancel(cancel)?;
        Ok(path)
    })();
    drop(file);
    cleanup_on_error(&work, name, verified)
}

fn input_name(source: &Path) -> String {
    let extension = source.extension().and_then(OsStr::to_str).filter(|ext| {
        (1..=24).contains(&ext.len()) && ext.bytes().all(|byte| byte.is_ascii_alphanumeric())
    });
    extension.map_or_else(|| "input".to_owned(), |ext| format!("input.{ext}"))
}

fn check_private(work: &RootHandle) -> io::Result<()> {
    if !work.is_current().map_err(binding_error)? {
        return Err(drift());
    }
    if !work.is_private()? {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Vorschau benötigt einen privaten Arbeitsordner",
                "Preview requires a private working folder",
            ),
        ));
    }
    Ok(())
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr("Vorschau wurde abgebrochen", "Preview was cancelled"),
        ));
    }
    Ok(())
}

fn copy_to(
    preview: &LocalPreview,
    work: &RootHandle,
    name: &OsStr,
    cancel: &Cancel,
) -> io::Result<File> {
    check_cancel(cancel)?;
    preview.verify()?;
    if local_fs::available_bytes_beneath(work, work.path())? < preview.size() {
        return Err(io::Error::new(
            io::ErrorKind::StorageFull,
            tr(
                "Nicht genügend lokaler Speicher für die Vorschaudatei",
                "Not enough local storage for the preview file",
            ),
        ));
    }
    let mut output = work.open_private_file_excl(name)?;
    let copied = (|| {
        let result = crate::atomic_file::copy_stream(
            &mut (&preview.file).take(preview.size()),
            &mut output,
            cancel,
            &mut |_| {},
        )?;
        check_cancel(cancel)?;
        if !result.complete || result.bytes != preview.size() {
            return Err(drift());
        }
        output.sync_all()?;
        Ok(output)
    })();
    cleanup_on_error(work, name, copied)
}

fn cleanup_on_error<T>(work: &RootHandle, name: &OsStr, result: io::Result<T>) -> io::Result<T> {
    result.map_err(|error| match remove_own_input(work, name) {
        Ok(()) => error,
        Err(cleanup) => crate::error::with_recovery_path(error, &work.path().join(name), &cleanup),
    })
}

fn remove_own_input(work: &RootHandle, name: &OsStr) -> io::Result<()> {
    // Der gehaltene Ordner kann inzwischen umbenannt worden sein. Ausschlaggebend
    // für das Aufräumen sind seine weiterhin privaten Rechte, nicht der Pfadname.
    if !work.is_private()? {
        return Err(drift());
    }
    work.unlink_child(name)
}

#[cfg(target_os = "macos")]
fn try_clone_to(
    preview: &LocalPreview,
    work: &RootHandle,
    name: &OsStr,
) -> io::Result<Option<File>> {
    use rustix::fs::{fchmod, fclonefileat, fstat, CloneFlags, Mode};

    let mount = work.current_mount_identity()?;
    if mount.fs_type != "apfs" || mount != preview.parent().current_mount_identity()? {
        return Ok(None);
    }
    // Darwin klont auch xattrs (etwa Finder-Tags und Quarantäne). Die Eingabe
    // bleibt im privaten Ordner. Veränderungs- oder Löschsperren und ausgelagerte
    // Dateien sollen dort nicht als geerbte Flags landen.
    const ORDINARY_FLAGS: u32 = libc::UF_NODUMP | libc::UF_HIDDEN | libc::UF_COMPRESSED;
    let stat = fstat(&preview.file)?;
    if stat.st_flags & !ORDINARY_FLAGS != 0 || stat.st_mode & 0o400 == 0 {
        return Ok(None);
    }
    // Kein CLONE_ACL: Der Klon erbt die ACL des privaten Ordners. Der Aufruf
    // verlangt einen neuen Namen und hält Quelle und Ziel-Eltern am Deskriptor.
    match fclonefileat(&preview.file, work.fd(), name, CloneFlags::NOOWNERCOPY) {
        Ok(()) => {}
        Err(error) if clone_unsupported(error.raw_os_error()) => return Ok(None),
        Err(error) => return Err(error.into()),
    }
    let prepared = (|| {
        let file = open_regular(work, &work.path().join(name))?;
        let identity = os_io::file_handle_identity(&file)?;
        if identity.nlink != 1
            || identity.same_object(os_io::file_handle_identity(&preview.file)?)
            || fstat(&file)?.st_flags & !ORDINARY_FLAGS != 0
        {
            return Err(drift());
        }
        fchmod(&file, Mode::RUSR | Mode::WUSR)?;
        Ok(Some(file))
    })();
    cleanup_on_error(work, name, prepared)
}

#[cfg(target_os = "linux")]
fn try_clone_to(
    preview: &LocalPreview,
    work: &RootHandle,
    name: &OsStr,
) -> io::Result<Option<File>> {
    let mount = work.current_mount_identity()?;
    if mount != preview.parent().current_mount_identity()?
        || !matches!(
            mount.fs_type.as_str(),
            "0x9123683e" | "0x58465342" | "0x794c7630"
        )
    {
        return Ok(None);
    }
    let file = work.open_private_file_excl(name)?;
    // FICLONE übernimmt nur Datenextents in die bereits privat angelegte Datei.
    match rustix::fs::ioctl_ficlone(&file, &preview.file) {
        Ok(()) => Ok(Some(file)),
        Err(error) => {
            drop(file);
            if clone_unsupported(error.raw_os_error()) {
                remove_own_input(work, name)?;
                Ok(None)
            } else {
                cleanup_on_error(work, name, Err(error.into()))
            }
        }
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn try_clone_to(
    _preview: &LocalPreview,
    _work: &RootHandle,
    _name: &OsStr,
) -> io::Result<Option<File>> {
    Ok(None)
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn clone_unsupported(errno: i32) -> bool {
    matches!(
        errno,
        libc::ENOTSUP | libc::EXDEV | libc::ENOTTY | libc::EINVAL | libc::ENOSYS
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::io::{Seek, SeekFrom, Write};

    fn fixture() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let area = tempfile::tempdir().unwrap();
        let root = crate::path::strip_windows_verbatim_prefix(&area.path().canonicalize().unwrap());
        let parent = root.join("source");
        let work = root.join("work");
        fs::create_dir(&parent).unwrap();
        os_io::create_dir_private(&work).unwrap();
        #[cfg(windows)]
        local_fs::protect_private_directory(&work).unwrap();
        let file = parent.join("content.PdF");
        fs::write(&file, b"Anfang").unwrap();
        (area, root, file, work)
    }

    #[test]
    fn liest_grosse_datei_wahlfrei_und_parallel() {
        let (_area, root, path, _work) = fixture();
        #[cfg(unix)]
        let offset = 5 * 1024 * 1024 * 1024;
        #[cfg(windows)]
        let offset = 8 * 1024 * 1024;
        let mut writer = File::options().write(true).open(&path).unwrap();
        writer.seek(SeekFrom::Start(offset)).unwrap();
        writer.write_all(b"Ende").unwrap();
        drop(writer);
        let preview = LocalPreview::open(&root, &path).unwrap();
        assert_eq!(preview.size(), offset + 4);
        std::thread::scope(|scope| {
            let first = scope.spawn(|| {
                let mut buf = [0; 6];
                for _ in 0..5 {
                    assert_eq!(preview.read_at(0, &mut buf).unwrap(), 6);
                    assert_eq!(&buf, b"Anfang");
                }
            });
            let last = scope.spawn(|| {
                let mut buf = [0; 8];
                for _ in 0..5 {
                    assert_eq!(preview.read_at(offset, &mut buf).unwrap(), 4);
                    assert_eq!(&buf[..4], b"Ende");
                }
            });
            first.join().unwrap();
            last.join().unwrap();
        });
        let mut buf = [0; 4];
        assert_eq!(preview.read_at(u64::MAX, &mut buf).unwrap(), 0);
        let mut native = preview.try_clone_file().unwrap();
        native.seek(SeekFrom::Start(offset)).unwrap();
        native.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"Ende");
        let mut another = preview.try_clone_file().unwrap();
        another.read_exact(&mut buf).unwrap();
        assert_eq!(&buf, b"Anfa");
        preview.verify().unwrap();
    }

    #[test]
    fn erkennt_austausch_und_inhaltsaenderung_bei_zurueckgesetzter_mtime() {
        let (_area, root, path, _work) = fixture();
        let preview = LocalPreview::open(&root, &path).unwrap();
        let mtime = filetime::FileTime::from_last_modification_time(&fs::metadata(&path).unwrap());
        fs::write(&path, b"anders").unwrap();
        filetime::set_file_mtime(&path, mtime).unwrap();
        assert_eq!(
            crate::error_code(&preview.verify().unwrap_err()),
            crate::ErrorCode::PlanDrift
        );

        let current = LocalPreview::open(&root, &path).unwrap();
        fs::rename(&path, path.with_extension("alt")).unwrap();
        fs::write(&path, b"anders").unwrap();
        filetime::set_file_mtime(&path, mtime).unwrap();
        assert_eq!(
            crate::error_code(&current.read_at(0, &mut [0; 6]).unwrap_err()),
            crate::ErrorCode::PlanDrift
        );
        assert!(current.try_clone_file().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn folgt_keinen_symlinks_und_erkennt_neue_eltern_mit_selbem_datei_inode() {
        let (_area, root, path, _work) = fixture();
        let preview = LocalPreview::open(&root, &path).unwrap();
        let parent = path.parent().unwrap();
        let moved = root.join("moved");
        fs::rename(parent, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, parent).unwrap();
        assert!(LocalPreview::open(&root, &path).is_err());
        assert_eq!(
            crate::error_code(&preview.verify().unwrap_err()),
            crate::ErrorCode::PlanDrift
        );
        fs::remove_file(parent).unwrap();
        fs::create_dir(parent).unwrap();
        let old_path = moved.join(path.file_name().unwrap());
        let alias = root.join("alias.PdF");
        std::os::unix::fs::symlink(&old_path, &alias).unwrap();
        assert!(LocalPreview::open(&root, &alias).is_err());
        fs::hard_link(&old_path, &path).unwrap();
        assert_eq!(
            crate::error_code(&preview.verify().unwrap_err()),
            crate::ErrorCode::PlanDrift
        );
        assert!(LocalPreview::open(&moved, &path).is_err());
    }

    #[test]
    fn privater_schnappschuss_bleibt_vom_original_unabhaengig() {
        let (_area, root, path, work) = fixture();
        let output = stage_local(&root, &path, &work, true, &Cancel::new()).unwrap();
        assert_eq!(output, work.join("input.PdF"));
        let staged_id = os_io::file_handle_identity(&File::open(&output).unwrap()).unwrap();
        assert_eq!(staged_id.nlink, 1);
        assert!(!staged_id
            .same_object(os_io::file_handle_identity(&File::open(&path).unwrap()).unwrap()));
        fs::write(&path, b"Quelle geaendert").unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"Anfang");

        let error = stage_local(&root, &path, &work, true, &Cancel::new()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&output).unwrap(), b"Anfang");
    }

    #[test]
    fn abbruch_oeffnet_keine_helfereingabe() {
        let (_area, root, path, work) = fixture();
        let cancel = Cancel::new();
        cancel.cancel();
        assert_eq!(
            stage_local(&root, &path, &work, true, &cancel)
                .unwrap_err()
                .kind(),
            io::ErrorKind::Interrupted
        );
        assert_eq!(fs::read_dir(work).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[test]
    fn staging_lehnt_oeffentlichen_arbeitsordner_und_fertigen_symlink_ab() {
        use std::os::unix::fs::PermissionsExt;

        let (_area, root, path, work) = fixture();
        fs::set_permissions(&work, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            stage_local(&root, &path, &work, true, &Cancel::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::PermissionDenied
        );
        fs::set_permissions(&work, fs::Permissions::from_mode(0o700)).unwrap();
        let output = work.join("input.PdF");
        std::os::unix::fs::symlink(&path, &output).unwrap();
        assert_eq!(
            stage_local(&root, &path, &work, true, &Cancel::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_link(output).unwrap(), path);
        assert_eq!(fs::read(path).unwrap(), b"Anfang");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apfs_klont_getaggte_eingabe_privater_und_ohne_dateidaten_zu_kopieren() {
        use std::os::unix::fs::PermissionsExt;

        let (_area, root, path, work) = fixture();
        let fs_type = RootHandle::open_nofollow(&work)
            .unwrap()
            .current_mount_identity()
            .unwrap()
            .fs_type;
        if fs_type != "apfs" {
            eprintln!("APFS-Klonprüfung übersprungen (Dateisystem {fs_type})");
            return;
        }
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let original = File::open(&path).unwrap();
        rustix::fs::fsetxattr(
            &original,
            "com.example.dd-preview",
            b"Tag",
            rustix::fs::XattrFlags::empty(),
        )
        .unwrap();
        let output = stage_local(&root, &path, &work, false, &Cancel::new()).unwrap();
        assert_eq!(
            fs::metadata(&output).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );
        fs::write(&path, b"neue Bytes").unwrap();
        assert_eq!(fs::read(&output).unwrap(), b"Anfang");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_klonsperre_verlangt_freigabe_der_stromkopie() {
        use std::os::fd::AsRawFd;

        let (_area, root, path, work) = fixture();
        let file = File::open(&path).unwrap();
        let set_flags = |flags| {
            // SAFETY: Der Deskriptor gehört zur selbst angelegten Testdatei.
            assert_eq!(unsafe { libc::fchflags(file.as_raw_fd(), flags) }, 0);
        };
        set_flags(libc::UF_IMMUTABLE);
        let clone_only = stage_local(&root, &path, &work, false, &Cancel::new());
        let empty = fs::read_dir(&work).unwrap().count() == 0;
        let copied = stage_local(&root, &path, &work, true, &Cancel::new());
        set_flags(0);
        assert_eq!(clone_only.unwrap_err().kind(), io::ErrorKind::Unsupported);
        assert!(empty);
        assert_eq!(fs::read(copied.unwrap()).unwrap(), b"Anfang");
    }
}
