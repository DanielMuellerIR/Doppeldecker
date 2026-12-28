//! Plattformübergreifende Datei-, Handle- und Identitätshelfer für Core, App und CLI.
//!
//! Kapselt `O_NOFOLLOW`/`O_NONBLOCK`/`0o600`/`0o700`, positioniertes Lesen (`read_at` /
//! `seek_read`) sowie vollständige Objektidentitäten (Unix `(dev, ino)` vs. Windows
//! `(volume_serial, 128-Bit FileId)`), damit Aufrufer außerhalb von `local_fs` keine
//! `std::os::unix`- oder `libc`-Abhängigkeiten mehr direkt einbinden müssen.

use crate::i18n::tr;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

/// Vollständige, handle-gebundene Objektidentität ohne stilles Abschneiden von
/// 128-Bit-NTFS-/ReFS-Datei-IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileHandleIdentity {
    pub volume: u64,
    pub file_id_lo: u64,
    /// None kennzeichnet einen 64-Bit-Index, Some(0) eine vollständige 128-Bit-ID.
    pub file_id_hi: Option<u64>,
    pub nlink: u64,
}

impl FileHandleIdentity {
    pub fn file_id_u128(self) -> u128 {
        u128::from(self.file_id_lo) | (u128::from(self.file_id_hi.unwrap_or_default()) << 64)
    }

    pub fn same_object(self, other: Self) -> bool {
        self.volume == other.volume
            && self.file_id_lo == other.file_id_lo
            && self.file_id_hi == other.file_id_hi
    }
}

/// Liest die Objektidentität am bereits geöffneten `File`-Handle.
#[cfg(unix)]
pub fn file_handle_identity(file: &File) -> io::Result<FileHandleIdentity> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileHandleIdentity {
        volume: meta.dev(),
        file_id_lo: meta.ino(),
        file_id_hi: None,
        nlink: meta.nlink(),
    })
}

/// Liest die vollständige 128-Bit-NTFS-/ReFS-Identität (mit Fallback auf
/// `BY_HANDLE_FILE_INFORMATION` für ältere Dateisysteme wie FAT32/exFAT) am
/// bereits geöffneten `File`-Handle.
#[cfg(windows)]
pub fn file_handle_identity(file: &File) -> io::Result<FileHandleIdentity> {
    windows_handle_identity(file).map(|(identity, _)| identity)
}

#[cfg(windows)]
pub(crate) fn windows_handle_identity(
    file: &impl std::os::windows::io::AsRawHandle,
) -> io::Result<(
    FileHandleIdentity,
    windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION,
)> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO,
    };

    let raw = file.as_raw_handle() as HANDLE;
    // SAFETY: BY_HANDLE_FILE_INFORMATION besteht nur aus Ganzzahlen/FILETIME.
    let mut basic: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: raw ist ein gültiges offenes Dateihandle und basic eine gültige Ausgabestruktur.
    let basic_ok = unsafe { GetFileInformationByHandle(raw, &mut basic) };
    if basic_ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let nlink = u64::from(basic.nNumberOfLinks);

    // SAFETY: FILE_ID_INFO besteht aus u64 VolumeSerialNumber + [u8; 16] FileId.
    let mut id_info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: raw ist ein gültiges Dateihandle und id_info ist korrekt dimensioniert.
    let id_ok = unsafe {
        GetFileInformationByHandleEx(
            raw,
            FileIdInfo,
            (&mut id_info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if id_ok != 0 {
        let full = u128::from_le_bytes(id_info.FileId.Identifier);
        return Ok((
            FileHandleIdentity {
                volume: id_info.VolumeSerialNumber,
                file_id_lo: full as u64,
                file_id_hi: Some((full >> 64) as u64),
                nlink,
            },
            basic,
        ));
    }
    let id_err = io::Error::last_os_error();
    if !matches!(
        id_err.raw_os_error(),
        Some(1) | Some(50) | Some(87) /* INVALID_FUNCTION / NOT_SUPPORTED / INVALID_PARAMETER */
    ) {
        return Err(id_err);
    }
    let lo = (u64::from(basic.nFileIndexHigh) << 32) | u64::from(basic.nFileIndexLow);
    Ok((
        FileHandleIdentity {
            volume: u64::from(basic.dwVolumeSerialNumber),
            file_id_lo: lo,
            file_id_hi: None,
            nlink,
        },
        basic,
    ))
}

/// Liest die Zeit- und Identitätsfassung einer geöffneten Datei (für Remote-Edit-
/// Änderungsprüfung ohne Unix-only `MetadataExt`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileVersionStamp {
    pub identity: FileHandleIdentity,
    pub len: u64,
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub change_time_100ns: i64,
}

#[cfg(unix)]
pub fn file_version_stamp(file: &File) -> io::Result<FileVersionStamp> {
    use std::os::unix::fs::MetadataExt;
    let meta = file.metadata()?;
    Ok(FileVersionStamp {
        identity: file_handle_identity(file)?,
        len: meta.len(),
        mtime_secs: meta.mtime(),
        mtime_nanos: u32::try_from(meta.mtime_nsec()).unwrap_or(0),
        change_time_100ns: meta
            .ctime()
            .saturating_mul(10_000_000)
            .saturating_add(meta.ctime_nsec() / 100),
    })
}

#[cfg(windows)]
pub fn file_version_stamp(file: &File) -> io::Result<FileVersionStamp> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::{
        FileBasicInfo, GetFileInformationByHandleEx, FILE_BASIC_INFO,
    };

    const WINDOWS_EPOCH_DIFF_100NS: i64 = 116_444_736_000_000_000;
    let identity = file_handle_identity(file)?;
    let meta = file.metadata()?;
    // SAFETY: FILE_BASIC_INFO besteht nur aus i64/u32 Feldern.
    let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: file liefert ein gültiges Handle und basic ist korrekt dimensioniert.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileBasicInfo,
            (&mut basic as *mut FILE_BASIC_INFO).cast(),
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    let unix_100ns = basic.LastWriteTime - WINDOWS_EPOCH_DIFF_100NS;
    let mtime_secs = unix_100ns.div_euclid(10_000_000);
    let mtime_nanos = (unix_100ns.rem_euclid(10_000_000) as u32) * 100;
    Ok(FileVersionStamp {
        identity,
        len: meta.len(),
        mtime_secs,
        mtime_nanos,
        change_time_100ns: basic.ChangeTime,
    })
}

/// Öffnet eine reguläre Datei rein lesend, ohne finalen Symlink oder Windows-
/// Reparse-Point (Junction/Symlink) zu verfolgen.
pub fn open_regular_read_nofollow(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    #[cfg(windows)]
    {
        // Mit FILE_FLAG_OPEN_REPARSE_POINT lässt sich ein Reparse-Point öffnen;
        // prüfen und ablehnen, damit Symlinks/Junctions wie ELOOP scheitern.
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Symlink oder Reparse-Point wird nicht verfolgt",
                    "Symlink or reparse point is not followed",
                ),
            ));
        }
    }
    if !file.metadata()?.file_type().is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Pfad ist keine reguläre Datei",
                "Path is not a regular file",
            ),
        ));
    }
    Ok(file)
}

/// Konfiguriert `OpenOptions` für sicheres privates Schreiben (`0o600` + `O_NOFOLLOW`
/// auf Unix; `FILE_FLAG_OPEN_REPARSE_POINT` + Share-Read/Write/Delete auf Windows).
pub fn configure_private_write_nofollow(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        };
        options
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE);
    }
}

/// Legt einen Ordner mit privaten Rechten (`0o700` auf Unix) an.
pub fn create_dir_private(path: &Path) -> io::Result<()> {
    #[allow(unused_mut)]
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Legt einen Ordner samt fehlenden Eltern mit privaten Rechten (`0o700` auf Unix) an.
pub fn create_dir_all_private(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

/// Plattformübergreifendes positioniertes Lesen ohne Seek-Rennen (Unix `pread` /
/// Windows `seek_read`).
pub fn read_at(file: &File, buf: &mut [u8], offset: u64) -> io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.read_at(buf, offset)
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        file.seek_read(buf, offset)
    }
}

/// Synchronisiert ein Verzeichnis auf Plattformen, die unprivilegierten Verzeichnis-
/// Flush unterstützen (Unix `fsync(dirfd)`). Auf Windows liefert `FlushFileBuffers`
/// auf einem Verzeichnishandle für normale Benutzer `ERROR_ACCESS_DENIED` (siehe
/// Windows-Persistenzvertrag D1); Aufrufer außerhalb von `Vfs` prüfen diese Grenze
/// explizit, statt blind `File::open(dir)?.sync_all()` zu rufen.
pub fn sync_dir_if_supported(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        dir.sync_all()
    }
    #[cfg(windows)]
    {
        // Verzeichnishandle öffnen und Existenz/Typ prüfen; unprivilegiertes
        // FlushFileBuffers auf Verzeichnissen wird von Windows nicht unterstützt.
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        if !dir.metadata()?.file_type().is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Pfad ist kein Verzeichnis", "Path is not a directory"),
            ));
        }
        Ok(())
    }
}
