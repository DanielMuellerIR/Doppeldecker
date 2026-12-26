//! Lokale Dateisystemschicht mit strikt getrennten Plattform-Backends:
//! - `unix`: descriptor-relative POSIX-Implementierung (`openat`/`renameat`/`unlinkat`)
//!   für macOS und Linux (unverändert erhalten).
//! - `windows`: handle-relative Win32-/NT-Implementierung (`NtCreateFile` + `RootDirectory`
//!   + `FILE_OPEN_REPARSE_POINT`, 128-Bit `FILE_ID_INFO`, `NtSetInformationFile(65/72)`).

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LocalRenameMode {
    Replace,
    NoReplace,
    Exchange,
}

pub(crate) struct FileCapabilities {
    pub commit_class: crate::vfs::FileCommitClass,
    pub mode_write: bool,
    pub file_flush: bool,
    pub directory_flush: bool,
}

pub(crate) mod list_icons;

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub(crate) use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) use windows::*;

/// Akzeptiert gemäß Produktentscheidung A2/D1 ausschließlich unter Windows ein
/// `io::ErrorKind::Unsupported` beim Verzeichnis-Flush (NTFS bietet kein
/// unprivilegiertes `fsync(dirfd)`). Alle anderen Fehler sowie jeder Fehler auf
/// macOS/Linux bleiben unverändert erhalten.
#[inline]
pub(crate) fn accept_windows_dir_sync_gap(result: std::io::Result<()>) -> std::io::Result<()> {
    #[cfg(target_os = "windows")]
    if let Err(ref error) = result {
        if error.kind() == std::io::ErrorKind::Unsupported {
            return Ok(());
        }
    }
    result
}
