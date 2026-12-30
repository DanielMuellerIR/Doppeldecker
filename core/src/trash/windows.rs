//! Windows-Papierkorb-Übergang (Produktentscheidung A3/D3).
//!
//! - In der Test-Sandbox (`sandbox: Some(root)`) wird niemals der echte
//!   Windows-Papierkorb berührt. Ausgewählte Einträge werden handle-relativ und
//!   kollisionsfrei in `<Sandbox>\.doppeldecker-test-trash\` verschoben.
//! - Außerhalb der Sandbox verschiebt Doppeldecker Einträge über COM `IFileOperation`
//!   mit `FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE | FOF_SILENT | FOF_NOCONFIRMATION |
//!   FOF_NOERRORUI | FOFX_EARLYFAILURE` in den echten Windows-Papierkorb.
//!   `FOFX_RECYCLEONDELETE` verhindert ausdrücklich jedes stille Ausweichen auf
//!   endgültiges Löschen (z. B. bei deaktiviertem Papierkorb oder zu großer Datei).
//! - Jeder Eintrag wird vorab handle-relativ über seine 128-Bit-Identität geprüft
//!   und nach `PerformOperations` erneut zurückgelesen. Da `IFileOperation` pfadbasiert
//!   arbeitet, ist der Windows-Papierkorb ehrlich als Best-Effort-Weg bilanziert;
//!   UNC-/Netzlaufwerke werden klar abgelehnt statt endgültig gelöscht.

use super::{RecoveryStats, TrashJournalReview, TrashManualReview, TrashStats};
use crate::i18n::{is_en, tr};
use crate::local_fs::{self, RootHandle};
use crate::path::{is_filesystem_root, strip_windows_verbatim_prefix};
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf, Prefix};

use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, FOFX_EARLYFAILURE,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
};

use super::windows_journal::{
    failure_text, WindowsTrashEntry, WindowsTrashJournal, MAX_JOURNAL_BYTES,
    WINDOWS_JOURNAL_VERSION,
};

fn validate_batch(items: &[PathBuf]) -> io::Result<Vec<PathBuf>> {
    if items.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Papierkorb-Stapel darf nicht leer sein",
                "The Recycle Bin batch cannot be empty",
            ),
        ));
    }
    let mut normalized = Vec::with_capacity(items.len());
    let mut seen = HashSet::new();
    for item in items {
        let clean = strip_windows_verbatim_prefix(item);
        if !clean.is_absolute() || is_filesystem_root(&clean) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!("Invalid Recycle Bin path: {}", item.display())
                } else {
                    format!("Ungültiger Papierkorb-Pfad: {}", item.display())
                },
            ));
        }
        if clean
            .components()
            .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!(
                        "Relative parent component in the Recycle Bin path: {}",
                        item.display()
                    )
                } else {
                    format!(
                        "Relativer Elternsprung im Papierkorb-Pfad: {}",
                        item.display()
                    )
                },
            ));
        }
        let key = clean.to_string_lossy().to_lowercase();
        if !seen.insert(key) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Papierkorb-Stapel enthält doppelte Einträge",
                    "The Recycle Bin batch contains duplicate entries",
                ),
            ));
        }
        normalized.push(clean);
    }
    // Verschachtelte Eltern-/Kindpfade im selben Stapel ablehnen.
    for (i, a) in normalized.iter().enumerate() {
        for (j, b) in normalized.iter().enumerate() {
            if i != j && b.starts_with(a) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Papierkorb-Stapel enthält ineinander verschachtelte Pfade",
                        "The Recycle Bin batch contains nested paths",
                    ),
                ));
            }
        }
    }
    Ok(normalized)
}

fn is_unc_or_network_drive(path: &Path) -> bool {
    if matches!(
        path.components().next(),
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::UNC(_, _) | Prefix::VerbatimUNC(_, _))
    ) {
        return true;
    }
    let clean = strip_windows_verbatim_prefix(path);
    let text = clean.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        let root: Vec<u16> = format!("{}:\\", bytes[0] as char)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        const DRIVE_REMOTE: u32 = 4;
        // SAFETY: root ist nullterminiertes UTF-16 (`X:\`).
        let kind = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
        return kind == DRIVE_REMOTE;
    }
    false
}

fn random_hex_16() -> io::Result<String> {
    let mut bytes = [0u8; 8];
    getrandom::fill(&mut bytes).map_err(|err| io::Error::other(err.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn write_journal(journal_dir: &Path, name: &str, journal: &WindowsTrashJournal) -> io::Result<()> {
    crate::os_io::create_dir_all_private(journal_dir)?;
    let root = RootHandle::open_nofollow(journal_dir)?;
    let payload = journal.payload()?;
    let temp = format!(".{name}.tmp");
    let mut file = root.open_child_write_trunc_private(OsStr::new(&temp))?;
    file.write_all(&payload)?;
    file.sync_all()?;
    drop(file);
    root.rename_child_to(OsStr::new(&temp), &root, OsStr::new(name), false)
}

fn remove_journal(journal_dir: &Path, name: &str) -> io::Result<()> {
    let root = RootHandle::open_nofollow(journal_dir)?;
    match root.unlink_child(OsStr::new(name)) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

struct ComGuard(bool);
impl ComGuard {
    fn init() -> io::Result<Self> {
        // SAFETY: Initialisiert COM-Apartment für diesen Thread. RPC_E_CHANGED_MODE
        // bedeutet, dass COM in diesem Thread bereits initialisiert ist (z. B. Tauri/WebView2).
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
        if hr.is_ok() {
            Ok(Self(true))
        } else if hr.0 == RPC_E_CHANGED_MODE {
            Ok(Self(false))
        } else {
            Err(io::Error::other(if is_en() {
                format!("COM initialization for the Windows Recycle Bin failed: {hr}")
            } else {
                format!("COM-Initialisierung für Windows-Papierkorb fehlgeschlagen: {hr}")
            }))
        }
    }
}
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: Entspricht erfolgreichem CoInitializeEx in demselben Thread.
            unsafe { CoUninitialize() };
        }
    }
}

fn encode_wide_nul(path: &Path) -> Vec<u16> {
    path.as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn recycle_single_via_com(path: &Path) -> io::Result<()> {
    let _com = ComGuard::init()?;
    let wide = encode_wide_nul(path);
    // SAFETY: COM ist initialisiert, wide ist NUL-terminiertes UTF-16.
    let operation: IFileOperation = unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) }
        .map_err(|err| {
        io::Error::other(if is_en() {
            format!("Could not create IFileOperation: {err}")
        } else {
            format!("IFileOperation konnte nicht erstellt werden: {err}")
        })
    })?;
    // FOFX_RECYCLEONDELETE erzwingt Papierkorb statt stillem endgültigem Löschen.
    let flags = FOF_ALLOWUNDO
        | FOFX_RECYCLEONDELETE
        | FOF_SILENT
        | FOF_NOCONFIRMATION
        | FOF_NOERRORUI
        | FOFX_EARLYFAILURE;
    // SAFETY: operation ist ein gültiges COM-IFileOperation-Objekt im initialisierten STA.
    unsafe { operation.SetOperationFlags(flags) }.map_err(|err| {
        io::Error::other(if is_en() {
            format!("Could not set IFileOperation flags: {err}")
        } else {
            format!("IFileOperation-Flags konnten nicht gesetzt werden: {err}")
        })
    })?;
    // SAFETY: wide ist nullterminiertes UTF-16 und bleibt für die Dauer des Aufrufs gültig.
    let item: IShellItem = unsafe { SHCreateItemFromParsingName(PCWSTR(wide.as_ptr()), None) }
        .map_err(|err| {
            io::Error::other(if is_en() {
                format!(
                    "Could not resolve the Shell item for the Recycle Bin ({}): {err}",
                    path.display()
                )
            } else {
                format!(
                    "Shell-Eintrag für Papierkorb nicht auflösbar ({}): {err}",
                    path.display()
                )
            })
        })?;
    // SAFETY: operation und item sind gültige COM-Schnittstellen im selben STA.
    unsafe { operation.DeleteItem(&item, None) }.map_err(|err| {
        io::Error::other(if is_en() {
            format!("Could not queue the Recycle Bin operation: {err}")
        } else {
            format!("Papierkorb-Auftrag konnte nicht eingereiht werden: {err}")
        })
    })?;
    // SAFETY: Führt den zuvor eingereihten Papierkorb-Auftrag synchron im STA aus.
    unsafe { operation.PerformOperations() }.map_err(|err| {
        io::Error::other(if is_en() { format!("Windows Recycle Bin rejected the move; permanent deletion was not attempted: {err}") } else { format!("Windows-Papierkorb hat das Verschieben abgelehnt (kein stilles endgültiges Löschen): {err}") })
    })?;
    // SAFETY: Liest das Abbruchflag des ausgeführten IFileOperation-Objekts.
    let aborted = unsafe { operation.GetAnyOperationsAborted() }.map_err(|err| {
        io::Error::other(if is_en() {
            format!("Could not read the Windows Recycle Bin cancellation status: {err}")
        } else {
            format!("Abbruchstatus des Windows-Papierkorbs unlesbar: {err}")
        })
    })?;
    if aborted.as_bool() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Windows-Papierkorb-Vorgang wurde abgebrochen",
                "Windows Recycle Bin operation was cancelled",
            ),
        ));
    }
    Ok(())
}

pub fn trash_items(
    items: &[PathBuf],
    sandbox: &Option<PathBuf>,
    journal_dir: &Path,
) -> io::Result<TrashStats> {
    let normalized = validate_batch(items)?;
    let sandbox_root = sandbox
        .as_ref()
        .map(|p| RootHandle::open_nofollow(p))
        .transpose()?;

    // Vorprüfung aller Einträge (handle-relativ, ohne Reparse-Point-Verfolgung).
    struct Prepared {
        path: PathBuf,
        parent: RootHandle,
        entry: crate::vfs::Entry,
    }
    let clean_journal_dir = strip_windows_verbatim_prefix(journal_dir);
    let mut prepared = Vec::with_capacity(normalized.len());
    for path in &normalized {
        if let Some(sb) = &sandbox_root {
            let clean_sb = strip_windows_verbatim_prefix(sb.path());
            if !path.starts_with(&clean_sb) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Pfad liegt außerhalb der Test-Sandbox",
                        "Path is outside the test sandbox",
                    ),
                ));
            }
            let trash_dir = clean_sb.join(".doppeldecker-test-trash");
            if trash_dir.starts_with(path) || clean_journal_dir.starts_with(path) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Papierkorb oder Journal liegt im ausgewählten Teilbaum",
                        "Recycle Bin or journal is inside the selected subtree",
                    ),
                ));
            }
        } else {
            if is_unc_or_network_drive(path) {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    tr(
                        "Windows-Papierkorb unterstützt keine UNC-/Netzlaufwerke (kein stilles endgültiges Löschen)",
                        "Windows Recycle Bin does not support UNC paths or network drives; permanent deletion was not attempted",
                    ),
                ));
            }
            if clean_journal_dir.starts_with(path) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Papierkorb-Journal liegt im ausgewählten Teilbaum",
                        "Recycle Bin journal is inside the selected subtree",
                    ),
                ));
            }
        }
        let parent_path = path.parent().ok_or_else(|| local_fs::invalid_path(path))?;
        let parent = match &sandbox_root {
            Some(sb) => RootHandle::open_beneath(sb, parent_path)?,
            None => RootHandle::open_nofollow(parent_path)?,
        };
        let entry = local_fs::stat_beneath(&parent, path)?;
        prepared.push(Prepared {
            path: path.clone(),
            parent,
            entry,
        });
    }

    let batch_id = random_hex_16()?;
    let sandbox_trash = if let Some(sb) = &sandbox_root {
        let dir = sb.path().join(".doppeldecker-test-trash");
        local_fs::create_dir_all_beneath(sb, &dir)?;
        Some(RootHandle::open_beneath(sb, &dir)?)
    } else {
        None
    };

    let mut planned_targets: Vec<Option<PathBuf>> = Vec::with_capacity(prepared.len());
    for (idx, item) in prepared.iter().enumerate() {
        let dest = if let Some(sb_trash) = &sandbox_trash {
            let base = item
                .path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("eintrag");
            let nonce = random_hex_16()?;
            Some(
                strip_windows_verbatim_prefix(sb_trash.path())
                    .join(format!("{batch_id}-{idx}-{nonce}-{base}")),
            )
        } else {
            None
        };
        planned_targets.push(dest);
    }

    let journal = WindowsTrashJournal {
        version: WINDOWS_JOURNAL_VERSION,
        batch_id: batch_id.clone(),
        sandbox_mode: sandbox_root.is_some(),
        entries: prepared
            .iter()
            .zip(planned_targets.iter())
            .map(|(item, dest)| WindowsTrashEntry {
                original: item.path.clone(),
                sandbox_target: dest.clone(),
                device: item.entry.device,
                inode: item.entry.inode,
                inode_high: item.entry.inode_high,
                is_dir: item.entry.is_dir,
                status: "planned".into(),
                failure: None,
            })
            .collect(),
    };
    let mut parts = journal.parts()?;
    // Alle Pläne vor der ersten Wirkung ablegen. Ein nie begonnener Teil
    // enthält nur „planned“ und darf beim Neustart ohne Dateiaktion enden.
    let mut names = Vec::new();
    for (index, part) in parts.iter().enumerate() {
        let name = format!("trash-{batch_id}-{index}.json");
        write_journal(journal_dir, &name, part)?;
        names.push(name);
    }
    let mut stats = TrashStats::default();
    let mut offset = 0;
    for (journal, journal_name) in parts.iter_mut().zip(names) {
        let before = stats.unclear;
        let end = offset + journal.entries.len();
        for (idx, item) in prepared[offset..end].iter().enumerate() {
            // Frische Identitäts- und Sichtbarkeitsprüfung unmittelbar vor der Wirkung.
            let parent_still_current = item.parent.is_current().unwrap_or(false);
            if !parent_still_current {
                let msg = if is_en() {
                    format!(
                        "{}: Parent directory binding changed before the move to the Recycle Bin",
                        item.path.display()
                    )
                } else {
                    format!(
                    "{}: Elternordner änderte seine Zuordnung vor dem Verschieben in den Papierkorb",
                    item.path.display()
                )
                };
                stats.failed += 1;
                stats.errors.push(msg.clone());
                journal.entries[idx].status = "failed".into();
                journal.entries[idx].failure = Some(failure_text(&msg));
                continue;
            }
            let current = match local_fs::stat_beneath(&item.parent, &item.path) {
                Ok(entry) => entry,
                Err(err) => {
                    stats.failed += 1;
                    stats.errors.push(format!("{}: {err}", item.path.display()));
                    journal.entries[idx].status = "failed".into();
                    journal.entries[idx].failure = Some(failure_text(&err.to_string()));
                    continue;
                }
            };
            if current.device != item.entry.device
                || current.inode != item.entry.inode
                || current.inode_high != item.entry.inode_high
                || current.is_dir != item.entry.is_dir
            {
                let msg = if is_en() {
                    format!(
                        "{}: Object identity changed before the move to the Recycle Bin",
                        item.path.display()
                    )
                } else {
                    format!(
                        "{}: Objektidentität änderte sich vor dem Verschieben in den Papierkorb",
                        item.path.display()
                    )
                };
                stats.failed += 1;
                stats.errors.push(msg.clone());
                journal.entries[idx].status = "failed".into();
                journal.entries[idx].failure = Some(failure_text(&msg));
                continue;
            }

            // Phase vor der eigentlichen Mutation dauerhaft ins Journal schreiben.
            journal.entries[idx].status = "executing".into();
            if let Err(error) = write_journal(journal_dir, &journal_name, journal) {
                return Ok(journal_interrupted(
                    stats,
                    prepared.len(),
                    journal_dir,
                    &journal_name,
                    error,
                ));
            }

            let op_result = if let (Some(sb_trash), Some(dest)) =
                (&sandbox_trash, &planned_targets[offset + idx])
            {
                local_fs::rename_between(
                    Some(&item.parent),
                    &item.path,
                    Some(sb_trash),
                    dest,
                    local_fs::LocalRenameMode::NoReplace,
                )
            } else {
                recycle_single_via_com(&item.path)
            };

            // Nachprüfung am ursprünglichen gehaltenen Elternhandle sowie dessen sichtbarer Zuordnung.
            let parent_after_ok = item.parent.is_current().unwrap_or(false);
            let after = local_fs::stat_beneath(&item.parent, &item.path);
            let sandbox_dest_ok = match (&sandbox_trash, &planned_targets[offset + idx]) {
                (Some(sb_trash), Some(dest)) => {
                    local_fs::stat_beneath(sb_trash, dest).is_ok_and(|moved| {
                        moved.device == item.entry.device
                            && moved.inode == item.entry.inode
                            && moved.inode_high == item.entry.inode_high
                    })
                }
                _ => true,
            };
            match (op_result, after, parent_after_ok, sandbox_dest_ok) {
                (Ok(()), Err(err), true, true) if err.kind() == io::ErrorKind::NotFound => {
                    stats.trashed += 1;
                    journal.entries[idx].status = "trashed".into();
                }
                (Err(err), Ok(still), _, _)
                    if still.device == item.entry.device
                        && still.inode == item.entry.inode
                        && still.inode_high == item.entry.inode_high =>
                {
                    stats.failed += 1;
                    let msg = format!("{}: {err}", item.path.display());
                    stats.errors.push(msg.clone());
                    journal.entries[idx].status = "failed".into();
                    journal.entries[idx].failure = Some(failure_text(&msg));
                }
                (res, after_res, parent_ok, dest_ok) => {
                    stats.unclear += 1;
                    stats
                        .recovery_paths
                        .push(item.path.to_string_lossy().into_owned());
                    if let Some(dest) = &planned_targets[offset + idx] {
                        stats
                            .recovery_paths
                            .push(dest.to_string_lossy().into_owned());
                    }
                    let detail = match (res, after_res, parent_ok, dest_ok) {
                    (Ok(()), _, false, _) => {
                        tr("Elternordner änderte sich während des Papierkorb-Vorgangs; Wirkung ungeklärt", "Parent directory changed during the Recycle Bin operation; the outcome is unclear")
                            .into()
                    }
                    (Ok(()), _, _, false) => {
                        tr("Sandbox-Papierkorb-Ziel konnte nicht mit passender Identität bestätigt werden", "Could not confirm the sandbox Recycle Bin target with a matching identity")
                            .into()
                    }
                    (Ok(()), Ok(_), _, _) => {
                        tr("Eintrag ist nach Papierkorb-Aufruf weiterhin sichtbar", "Entry is still visible after the Recycle Bin request").into()
                    }
                    (Err(err), Err(stat_err), _, _) => {
                        if is_en() { format!("The Recycle Bin reported an error ({err}) and verification returned: {stat_err}") } else { format!("Papierkorb meldete Fehler ({err}) und Nachprüfung ergab: {stat_err}") }
                    }
                    (Ok(()), Err(stat_err), _, _) => {
                        if is_en() { format!("Verification failed: {stat_err}") } else { format!("Nachprüfung fehlgeschlagen: {stat_err}") }
                    }
                    (Err(err), Ok(_), _, _) => {
                        if is_en() { format!("The Recycle Bin reported an error ({err}) and the object identity changed") } else { format!("Papierkorb meldete Fehler ({err}) und Objektidentität hat sich verändert") }
                    }
                };
                    stats
                        .errors
                        .push(format!("{}: {detail}", item.path.display()));
                    journal.entries[idx].status = "unclear".into();
                    journal.entries[idx].failure = Some(failure_text(&detail));
                }
            }
            if let Err(error) = write_journal(journal_dir, &journal_name, journal) {
                return Ok(journal_interrupted(
                    stats,
                    prepared.len(),
                    journal_dir,
                    &journal_name,
                    error,
                ));
            }
        }
        if stats.unclear == before {
            if let Err(error) = remove_journal(journal_dir, &journal_name) {
                return Ok(journal_interrupted(
                    stats,
                    prepared.len(),
                    journal_dir,
                    &journal_name,
                    error,
                ));
            }
        }
        offset = end;
    }
    Ok(stats)
}

// Beim ersten Schreibfehler anhalten. Die letzte Operation ist bereits
// bilanziert, alle nicht begonnenen Einträge sind unverändert geblieben.
fn journal_interrupted(
    mut stats: TrashStats,
    total: usize,
    directory: &Path,
    name: &str,
    error: io::Error,
) -> TrashStats {
    stats.failed = total - stats.trashed - stats.unclear;
    stats
        .recovery_paths
        .push(directory.join(name).to_string_lossy().into_owned());
    stats.errors.push(if is_en() {
        format!("Stopped after a Recycle Bin journal error: {error}")
    } else {
        format!("Nach einem Fehler im Papierkorb-Journal angehalten: {error}")
    });
    stats
}

fn list_journal_names(journal_dir: &Path) -> io::Result<Vec<String>> {
    match std::fs::symlink_metadata(journal_dir) {
        Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Papierkorb-Journalpfad ist kein symlinkfreier Ordner",
                    "Recycle Bin journal path does not refer to a directory free of symlinks",
                ),
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err),
    }
    let root = RootHandle::open_nofollow(journal_dir)?;
    let mut names = Vec::new();
    for entry in local_fs::list_beneath(&root, root.path())? {
        if entry.is_file && entry.name.starts_with("trash-") && entry.name.ends_with(".json") {
            names.push(entry.name);
        }
    }
    names.sort();
    Ok(names)
}

fn read_journal_file(root: &RootHandle, name: &str) -> io::Result<WindowsTrashJournal> {
    let file = local_fs::open_read_beneath(root, &root.path().join(name))?;
    parse_journal(&file)
}

fn parse_journal(file: &File) -> io::Result<WindowsTrashJournal> {
    let mut buf = Vec::new();
    // Ältere Versionen schrieben ungeteilte Stapel. Für deren Prüfung
    // bleibt ein begrenztes Lesefenster über dem heutigen Schreiblimit.
    let read_limit = MAX_JOURNAL_BYTES * 16;
    file.take(read_limit + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > read_limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Papierkorb-Journal überschreitet Größenbegrenzung",
                "Recycle Bin journal exceeds the size limit",
            ),
        ));
    }
    let journal: WindowsTrashJournal = serde_json::from_slice(&buf).map_err(io::Error::other)?;
    if journal.version != WINDOWS_JOURNAL_VERSION
        || journal.entries.is_empty()
        || journal.entries.iter().any(|entry| {
            !entry.original.is_absolute()
                || entry.sandbox_target.is_some() != journal.sandbox_mode
                || !matches!(
                    entry.status.as_str(),
                    "planned" | "executing" | "unclear" | "failed" | "trashed"
                )
        })
    {
        return Err(io::Error::other(tr(
            "Ungültiges Papierkorb-Journal",
            "Invalid Recycle Bin journal",
        )));
    }
    Ok(journal)
}

fn manual_review(journal: &WindowsTrashJournal) -> io::Result<Option<TrashManualReview>> {
    if journal.sandbox_mode {
        return Ok(None);
    }
    let originals: Vec<_> = journal
        .entries
        .iter()
        .filter(|entry| matches!(entry.status.as_str(), "executing" | "unclear"))
        .map(|entry| entry.original.to_string_lossy().into_owned())
        .collect();
    if originals.is_empty() {
        return Ok(None);
    }
    let bytes = serde_json::to_vec(journal).map_err(io::Error::other)?;
    Ok(Some(TrashManualReview {
        digest: blake3::hash(&bytes).to_hex().to_string(),
        originals,
    }))
}

/// Nur den zuvor angezeigten Stand archivieren. Weder Dateiaktionen ausführen
/// noch den ungeklärten Vorgang nachträglich als erfolgreich verbuchen.
pub fn acknowledge_trash_journal(directory: &Path, name: &str, digest: &str) -> io::Result<()> {
    let drift = || {
        io::Error::other(tr(
            "Papierkorb-Journal geändert. Erneut prüfen.",
            "Recycle Bin journal changed. Review it again.",
        ))
    };
    if !list_journal_names(directory)?
        .iter()
        .any(|entry| entry == name)
    {
        return Err(drift());
    }
    let root = RootHandle::open_nofollow(directory)?;
    let name_on_disk = OsStr::new(name);
    let file = root.open_child_review_nofollow(name_on_disk, true)?;
    let journal = parse_journal(&file)?;
    if manual_review(&journal)?.is_none_or(|review| review.digest != digest)
        || !root.is_current()?
    {
        return Err(drift());
    }
    let archive = format!("reviewed-{name}");
    root.archive_reviewed_child(name_on_disk, file, OsStr::new(&archive))
}

pub fn inspect_trash_journals(journal_dir: &Path) -> io::Result<Vec<TrashJournalReview>> {
    let names = list_journal_names(journal_dir)?;
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let root = RootHandle::open_nofollow(journal_dir)?;
    let mut reviews = Vec::with_capacity(names.len());
    for name in names {
        match read_journal_file(&root, &name) {
            Ok(journal) => {
                let unclear = journal
                    .entries
                    .iter()
                    .any(|e| matches!(e.status.as_str(), "unclear" | "executing"));
                reviews.push(TrashJournalReview {
                    manual_review: manual_review(&journal)?,
                    name,
                    entry_count: Some(journal.entries.len()),
                    effects_unclear: unclear,
                    error: None,
                });
            }
            Err(err) => reviews.push(TrashJournalReview {
                manual_review: None,
                name,
                entry_count: None,
                effects_unclear: true,
                error: Some(err.to_string()),
            }),
        }
    }
    Ok(reviews)
}

fn matches_entry(expected: &WindowsTrashEntry, actual: &crate::vfs::Entry) -> bool {
    expected.device.is_some()
        && expected.inode.is_some()
        && !actual.is_symlink
        && (actual.is_file || actual.is_dir)
        && actual.device == expected.device
        && actual.inode == expected.inode
        && actual.inode_high == expected.inode_high
        && actual.is_dir == expected.is_dir
}

fn native_target_confirmed(entry: &WindowsTrashEntry) -> io::Result<bool> {
    // Nur im persönlichen Papierkorb desselben lokalen Laufwerks suchen.
    // Andere Shell-Ablagen und unlesbare Papierkörbe bleiben manuell zu prüfen.
    let Some(Component::Prefix(prefix)) = entry.original.components().next() else {
        return Ok(false);
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return Ok(false);
    };
    let root = PathBuf::from(format!(r"{}:\$Recycle.Bin", letter as char))
        .join(local_fs::current_user_sid_string()?);
    let held = RootHandle::open_nofollow(&root)?;
    native_target_confirmed_in(entry, &held)
}

// Die belegte $I-Datei gehört zum gleichnamigen $R-Eintrag. Version 1
// benutzt ein UTF-16LE-Feld ab Byte 24, Version 2 setzt die Länge davor.
// Formatbeschreibung: libyal/dtformats, Windows Recycle.Bin file formats, § 1.1.
const MAX_RECYCLE_INDEX: usize = 28 + 2 * 32768;

fn recycle_original_path(bytes: &[u8]) -> Option<PathBuf> {
    if bytes.len() > MAX_RECYCLE_INDEX {
        return None;
    }
    let version = u64::from_le_bytes(bytes.get(..8)?.try_into().ok()?);
    let raw = match version {
        1 => bytes.get(24..)?,
        2 => {
            let count = u32::from_le_bytes(bytes.get(24..28)?.try_into().ok()?) as usize;
            let name = bytes.get(28..)?;
            if name.len() != count.checked_mul(2)? {
                return None;
            }
            name
        }
        _ => return None,
    };
    if raw.len() % 2 != 0 {
        return None;
    }
    let units: Vec<_> = raw
        .chunks_exact(2)
        .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
        .collect();
    let end = units.iter().position(|&unit| unit == 0)?;
    if end == 0 || version == 2 && end + 1 != units.len() {
        return None;
    }
    let path = PathBuf::from(OsString::from_wide(&units[..end]));
    path.is_absolute()
        .then(|| strip_windows_verbatim_prefix(&path))
}

fn native_target_confirmed_in(entry: &WindowsTrashEntry, held: &RootHandle) -> io::Result<bool> {
    for item in local_fs::list_beneath(held, held.path())? {
        let Some(suffix) = item
            .name
            .strip_prefix("$R")
            .filter(|suffix| !suffix.is_empty())
        else {
            continue;
        };
        if !matches_entry(entry, &item) {
            continue;
        }
        let index_name = format!("$I{suffix}");
        let Ok(index) = held.open_child_review_nofollow(OsStr::new(&index_name), false) else {
            continue;
        };
        let mut bytes = Vec::new();
        (&index)
            .take(MAX_RECYCLE_INDEX as u64 + 1)
            .read_to_end(&mut bytes)?;
        if recycle_original_path(&bytes)
            .is_none_or(|path| path.as_os_str() != entry.original.as_os_str())
        {
            continue;
        }
        let actual = local_fs::stat_beneath(held, &held.path().join(item.name))?;
        if matches_entry(entry, &actual)
            && (actual.is_dir || actual.hard_links == Some(1))
            && held.is_current()?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub fn recover_trash_journals(journal_dir: &Path) -> io::Result<RecoveryStats> {
    let names = list_journal_names(journal_dir)?;
    let mut stats = RecoveryStats::default();
    if names.is_empty() {
        return Ok(stats);
    }
    let root = RootHandle::open_nofollow(journal_dir)?;
    for name in names {
        let read = (|| -> io::Result<_> {
            let file = local_fs::open_read_beneath(&root, &journal_dir.join(&name))?;
            let version = crate::local_read::FileVersion::from_file(&file)?;
            let journal = parse_journal(&file)?;
            Ok((journal, version, file))
        })();
        match read {
            Ok((journal, version, _held)) => {
                let mut all_resolved = true;
                for entry in &journal.entries {
                    match entry.status.as_str() {
                        "trashed" => stats.completed += 1,
                        "failed" | "planned" => stats.drifted += 1,
                        _ => {
                            // Abwesenheit allein belegt keine Papierkorbwirkung. Nur
                            // eine passende Objektidentität am Ziel bestätigt sie.
                            let orig_stat = local_fs::stat(&entry.original);
                            let dest_confirmed = match &entry.sandbox_target {
                                Some(dest) => local_fs::stat(dest)
                                    .is_ok_and(|moved| matches_entry(entry, &moved)),
                                None if orig_stat
                                    .as_ref()
                                    .is_err_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                                {
                                    native_target_confirmed(entry).unwrap_or(false)
                                }
                                None => false,
                            };
                            match orig_stat {
                                Ok(cur) if matches_entry(entry, &cur) && !dest_confirmed => {
                                    stats.restored += 1;
                                }
                                Err(err)
                                    if err.kind() == io::ErrorKind::NotFound && dest_confirmed =>
                                {
                                    stats.completed += 1;
                                }
                                _ => {
                                    all_resolved = false;
                                    stats
                                        .recovery_paths
                                        .push(entry.original.to_string_lossy().into_owned());
                                    if let Some(dest) = &entry.sandbox_target {
                                        stats
                                            .recovery_paths
                                            .push(dest.to_string_lossy().into_owned());
                                    }
                                    stats.errors.push(if is_en() { format!("{}: State after interruption is unclear because the target was not verified; the journal was kept",
                                        entry.original.display()) } else { format!("{}: Zustand nach Abbruch ohne positiven Zielnachweis ungeklärt (Journal bleibt erhalten)",
                                        entry.original.display()) });
                                }
                            }
                        }
                    }
                }
                if all_resolved {
                    root.unlink_child_version(OsStr::new(&name), &version)?;
                }
            }
            Err(err) => {
                stats.errors.push(format!("{name}: {err}"));
                stats
                    .recovery_paths
                    .push(journal_dir.join(&name).to_string_lossy().into_owned());
            }
        }
    }
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_index(path: &Path, original: &Path) {
        let name: Vec<_> = original.as_os_str().encode_wide().chain([0]).collect();
        let mut bytes = vec![0; 24];
        bytes[0] = 2;
        bytes.extend((name.len() as u32).to_le_bytes());
        bytes.extend(name.into_iter().flat_map(u16::to_le_bytes));
        std::fs::write(path, bytes).unwrap();
    }

    #[test]
    fn recovery_needs_the_original_path_even_when_a_hardlink_matches() {
        let temp = tempfile::tempdir().unwrap();
        let root = strip_windows_verbatim_prefix(&temp.path().canonicalize().unwrap());
        let original = root.join("original.txt");
        std::fs::write(&original, b"file").unwrap();
        let selected = local_fs::stat(&original).unwrap();
        let bin = root.join("test-bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::hard_link(&original, bin.join("$Rfixture.txt")).unwrap();
        std::fs::remove_file(&original).unwrap();
        let entry = WindowsTrashEntry {
            original: original.clone(),
            sandbox_target: None,
            device: selected.device,
            inode: selected.inode,
            inode_high: selected.inode_high,
            is_dir: false,
            status: "executing".into(),
            failure: None,
        };
        let held = RootHandle::open_nofollow(&bin).unwrap();
        let index = bin.join("$Ifixture.txt");
        assert!(!native_target_confirmed_in(&entry, &held).unwrap());
        write_index(&index, &root.join("other-hardlink.txt"));
        assert!(!native_target_confirmed_in(&entry, &held).unwrap());
        write_index(&index, &original);
        assert!(native_target_confirmed_in(&entry, &held).unwrap());
    }
}
