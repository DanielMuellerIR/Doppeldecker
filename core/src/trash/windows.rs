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

use super::{RecoveryStats, TrashJournalReview, TrashStats};
use crate::i18n::{is_en, tr};
use crate::local_fs::{self, RootHandle};
use crate::path::{is_filesystem_root, strip_windows_verbatim_prefix};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf, Prefix};

use windows::core::PCWSTR;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    FileOperation, IFileOperation, IShellItem, SHCreateItemFromParsingName, FOFX_EARLYFAILURE,
    FOFX_RECYCLEONDELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_NOERRORUI, FOF_SILENT,
};

const MAX_JOURNAL_BYTES: u64 = 4 * 1024 * 1024;
const WINDOWS_JOURNAL_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WindowsTrashEntry {
    original: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sandbox_target: Option<PathBuf>,
    device: Option<u64>,
    inode: Option<u64>,
    inode_high: Option<u64>,
    is_dir: bool,
    status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    failure: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct WindowsTrashJournal {
    version: u32,
    batch_id: String,
    sandbox_mode: bool,
    entries: Vec<WindowsTrashEntry>,
}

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
    let temp = format!(".{name}.tmp");
    let mut file = root.open_child_write_trunc_private(OsStr::new(&temp))?;
    let payload = serde_json::to_vec_pretty(journal).map_err(io::Error::other)?;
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
    let journal_name = format!("trash-{batch_id}.json");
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

    let mut journal = WindowsTrashJournal {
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
    write_journal(journal_dir, &journal_name, &journal)?;

    let mut stats = TrashStats::default();
    for (idx, item) in prepared.iter().enumerate() {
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
            journal.entries[idx].failure = Some(msg);
            write_journal(journal_dir, &journal_name, &journal)?;
            continue;
        }
        let current = match local_fs::stat_beneath(&item.parent, &item.path) {
            Ok(entry) => entry,
            Err(err) => {
                stats.failed += 1;
                stats.errors.push(format!("{}: {err}", item.path.display()));
                journal.entries[idx].status = "failed".into();
                journal.entries[idx].failure = Some(err.to_string());
                write_journal(journal_dir, &journal_name, &journal)?;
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
            journal.entries[idx].failure = Some(msg);
            write_journal(journal_dir, &journal_name, &journal)?;
            continue;
        }

        // Phase vor der eigentlichen Mutation dauerhaft ins Journal schreiben.
        journal.entries[idx].status = "executing".into();
        write_journal(journal_dir, &journal_name, &journal)?;

        let op_result =
            if let (Some(sb_trash), Some(dest)) = (&sandbox_trash, &planned_targets[idx]) {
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
        let sandbox_dest_ok = match (&sandbox_trash, &planned_targets[idx]) {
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
                journal.entries[idx].failure = Some(msg);
            }
            (res, after_res, parent_ok, dest_ok) => {
                stats.unclear += 1;
                stats
                    .recovery_paths
                    .push(item.path.to_string_lossy().into_owned());
                if let Some(dest) = &planned_targets[idx] {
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
                journal.entries[idx].failure = Some(detail);
            }
        }
        if let Err(j_err) = write_journal(journal_dir, &journal_name, &journal) {
            stats.unclear += 1;
            stats.recovery_paths.push(
                journal_dir
                    .join(&journal_name)
                    .to_string_lossy()
                    .into_owned(),
            );
            stats.errors.push(if is_en() {
                format!("Could not update the Recycle Bin journal: {j_err}")
            } else {
                format!("Papierkorb-Journal konnte nicht fortgeschrieben werden: {j_err}")
            });
        }
    }

    if stats.unclear == 0 {
        remove_journal(journal_dir, &journal_name)?;
    }
    Ok(stats)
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
    let file: File = local_fs::open_read_beneath(root, &root.path().join(name))?;
    let mut buf = Vec::new();
    file.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Papierkorb-Journal überschreitet Größenbegrenzung",
                "Recycle Bin journal exceeds the size limit",
            ),
        ));
    }
    serde_json::from_slice(&buf).map_err(io::Error::other)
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
                    .any(|e| matches!(e.status.as_str(), "unclear" | "planned" | "executing"));
                reviews.push(TrashJournalReview {
                    name,
                    entry_count: Some(journal.entries.len()),
                    effects_unclear: unclear,
                    error: None,
                });
            }
            Err(err) => reviews.push(TrashJournalReview {
                name,
                entry_count: None,
                effects_unclear: true,
                error: Some(err.to_string()),
            }),
        }
    }
    Ok(reviews)
}

pub fn recover_trash_journals(journal_dir: &Path) -> io::Result<RecoveryStats> {
    let names = list_journal_names(journal_dir)?;
    let mut stats = RecoveryStats::default();
    if names.is_empty() {
        return Ok(stats);
    }
    let root = RootHandle::open_nofollow(journal_dir)?;
    for name in names {
        match read_journal_file(&root, &name) {
            Ok(journal) => {
                let mut all_resolved = true;
                for entry in &journal.entries {
                    match entry.status.as_str() {
                        "trashed" => stats.completed += 1,
                        "failed" => stats.drifted += 1,
                        _ => {
                            // Ungeklärter Eintrag: niemals allein aus Abwesenheit am Ursprung auf Erfolg
                            // schließen. Nur ein positiv bestätigtes Sandbox-Ziel mit passender Identität
                            // oder der unverändert erhaltene Ursprung löst das Journal auf.
                            let orig_stat = local_fs::stat(&entry.original);
                            let dest_confirmed =
                                entry.sandbox_target.as_ref().is_some_and(|dest| {
                                    local_fs::stat(dest).is_ok_and(|moved| {
                                        moved.device == entry.device
                                            && moved.inode == entry.inode
                                            && moved.inode_high == entry.inode_high
                                    })
                                });
                            match orig_stat {
                                Ok(cur)
                                    if cur.device == entry.device
                                        && cur.inode == entry.inode
                                        && cur.inode_high == entry.inode_high
                                        && !dest_confirmed =>
                                {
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
                    let _ = root.unlink_child(OsStr::new(&name));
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
