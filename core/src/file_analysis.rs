//! Lokale Dateianalyse. Derselbe gehaltene, begrenzte Baumscan liefert die
//! Größenbilanz und die Kandidaten für den lesenden Inhaltsvergleich.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use crate::i18n::tr;
use crate::local_fs::{list_analysis_entries, open_analysis_file, stat_beneath, RootHandle};
use crate::os_io::{file_version_stamp, FileVersionStamp};
use crate::vfs::LocalObjectId;
use crate::{coded_error, error_code, Cancel, Entry, ErrorCode};

const MAX_DIRECTORIES: u64 = 25_000;
const MAX_DEPTH: usize = 256;
const MAX_PATH_BYTES: usize = 16 * 1024 * 1024;
const MAX_ISSUES: usize = 32;
const TOP_ITEMS: usize = 50;
const MAX_DUPLICATE_MEMBERS: usize = 1_000;

#[derive(Clone, Copy)]
struct Limits {
    entries: u64,
    read_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            entries: 100_000,
            read_bytes: 64 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(serde::Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum AnalysisRequest {
    Checksum { files: [FileSelection; 2] },
    Duplicates { root: PathBuf },
    Space { root: PathBuf },
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileSelection {
    parent: PathBuf,
    name: String,
}

#[derive(Clone, Copy, Default, serde::Serialize)]
pub struct AnalysisStats {
    entries: u64,
    directories: u64,
    bytes_read: u64,
    issues: u64,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Status {
    Complete,
    Partial,
    Limited,
}

#[derive(Clone, Copy, serde::Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
enum Limit {
    Entries,
    Directories,
    Depth,
    Paths,
    Content,
    Results,
}

#[derive(serde::Serialize)]
struct Issue {
    path: PathBuf,
    code: ErrorCode,
    message: String,
}

#[derive(serde::Serialize)]
pub struct Report {
    status: Status,
    stats: AnalysisStats,
    limit: Option<Limit>,
    issues: Vec<Issue>,
}

#[derive(serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AnalysisResult {
    Checksum {
        files: [Checksum; 2],
        equal: bool,
    },
    Duplicates {
        root: PathBuf,
        groups: Vec<DuplicateGroup>,
        report: Report,
    },
    Space {
        root: PathBuf,
        bytes: u64,
        files: Vec<SpaceItem>,
        folders: Vec<SpaceItem>,
        report: Report,
    },
}

#[derive(Debug, serde::Serialize)]
pub struct Checksum {
    path: PathBuf,
    bytes: u64,
    digest: String,
}

#[derive(serde::Serialize)]
pub struct DuplicateGroup {
    bytes: u64,
    files: Vec<ObservedFile>,
}

#[derive(serde::Serialize)]
pub struct ObservedFile {
    #[serde(flatten)]
    item: SpaceItem,
    mtime: Option<i64>,
    hard_links: Option<u64>,
    device: u64,
    inode: u64,
    inode_high: Option<u64>,
    version: Option<String>,
}

#[derive(serde::Serialize)]
pub struct SpaceItem {
    path: PathBuf,
    name: String,
    parent: PathBuf,
    bytes: u64,
}

impl SpaceItem {
    fn new(parent: &Path, name: String, bytes: u64) -> Self {
        Self {
            path: parent.join(&name),
            parent: parent.to_owned(),
            name,
            bytes,
        }
    }
}

impl ObservedFile {
    fn from_entry(parent: &Path, entry: Entry) -> Option<Self> {
        Some(Self {
            device: entry.device?,
            inode: entry.inode?,
            inode_high: entry.inode_high,
            version: None,
            item: SpaceItem::new(parent, entry.name, entry.size),
            mtime: entry.mtime,
            hard_links: entry.hard_links,
        })
    }

    fn identity(&self) -> LocalObjectId {
        LocalObjectId {
            device: self.device,
            inode: self.inode,
            inode_high: self.inode_high.unwrap_or_default(),
        }
    }
}

struct Directory {
    path: PathBuf,
    depth: usize,
    parent: Option<usize>,
    id: LocalObjectId,
    bytes: u64,
}

struct Inventory {
    files: Vec<ObservedFile>,
    directories: Vec<Directory>,
}

struct Scan<'a> {
    cancel: &'a Cancel,
    limits: Limits,
    stats: AnalysisStats,
    limit: Option<Limit>,
    issues: Vec<Issue>,
    progress: &'a mut dyn FnMut(AnalysisStats),
}

impl Scan<'_> {
    fn check_cancel(&self) -> io::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::Interrupted,
                tr("Dateianalyse abgebrochen", "File analysis canceled"),
            ));
        }
        Ok(())
    }

    fn issue(&mut self, path: &Path, error: io::Error) {
        self.stats.issues += 1;
        if self.issues.len() < MAX_ISSUES {
            self.issues.push(Issue {
                path: path.to_owned(),
                code: error_code(&error),
                message: error.to_string(),
            });
        }
    }

    fn report(self) -> Report {
        let status = if self.limit.is_some() {
            Status::Limited
        } else if self.stats.issues > 0 {
            Status::Partial
        } else {
            Status::Complete
        };
        Report {
            status,
            stats: self.stats,
            limit: self.limit,
            issues: self.issues,
        }
    }
}

fn invalid_selection() -> io::Error {
    coded_error(io::ErrorKind::InvalidInput, ErrorCode::InvalidInput, tr(
        "Dateianalyse benötigt einen lokalen Ordner oder reguläre Dateien mit eindeutigen Namen",
        "File analysis requires a local folder or regular files with unambiguous names",
    ))
}

fn drift() -> io::Error {
    coded_error(
        io::ErrorKind::Interrupted,
        ErrorCode::PlanDrift,
        tr(
            "Eintrag oder Ordner änderte sich während der Dateianalyse",
            "An item or folder changed during file analysis",
        ),
    )
}

fn root_handle(path: &Path, sandbox: Option<&Path>) -> io::Result<RootHandle> {
    if !path.is_absolute()
        || path
            .components()
            .any(|part| matches!(part, Component::ParentDir))
    {
        return Err(invalid_selection());
    }
    if let Some(sandbox) = sandbox {
        RootHandle::open_beneath_same_mount(&RootHandle::open_nofollow(sandbox)?, path)
    } else {
        RootHandle::open_nofollow(path)
    }
}

fn safe_name(name: &str) -> bool {
    !name.contains(['\0', '/'])
        && matches!(Path::new(name).components().next(), Some(Component::Normal(part)) if part == name)
        && (!cfg!(windows) || crate::path::validate_windows_file_name(name).is_ok())
}

fn list_inventory(root: &RootHandle, scan: &mut Scan<'_>) -> io::Result<Inventory> {
    let mut files = Vec::new();
    let mut directories = vec![Directory {
        path: root.path().to_owned(),
        depth: 0,
        parent: None,
        id: root.bound_identity().object_id(),
        bytes: 0,
    }];
    let mut path_bytes = root.path().as_os_str().len();
    let mut pending = vec![0];
    'walk: while let Some(index) = pending.pop() {
        scan.check_cancel()?;
        if scan.stats.directories == MAX_DIRECTORIES {
            scan.limit = Some(Limit::Directories);
            break;
        }
        let path = directories[index].path.clone();
        let depth = directories[index].depth;
        scan.stats.directories += 1;
        (scan.progress)(scan.stats);
        let remaining = (scan.limits.entries - scan.stats.entries) as usize;
        let listing = (|| {
            let directory = RootHandle::open_beneath_same_mount(root, &path)?;
            if directory.bound_identity().object_id() != directories[index].id {
                return Err(drift());
            }
            // Ein zusätzlicher Eintrag unterscheidet ein genau gefülltes Budget
            // von einer abgeschnittenen Auflistung. Die native Liste bleibt begrenzt.
            let entries = list_analysis_entries(&directory, &path, scan.cancel, remaining + 1)?;
            if !directory.is_current()? {
                return Err(drift());
            }
            Ok(entries)
        })();
        let entries = match listing {
            Ok(entries) => entries,
            Err(error) => {
                scan.check_cancel()?;
                scan.issue(&path, error);
                continue;
            }
        };
        for item in entries {
            scan.check_cancel()?;
            if scan.stats.entries == scan.limits.entries {
                scan.limit = Some(Limit::Entries);
                break 'walk;
            }
            scan.stats.entries += 1;
            (scan.progress)(scan.stats);
            let entry = item.entry;
            if !item.safely_decoded || !safe_name(&entry.name) {
                scan.issue(
                    &path,
                    io::Error::new(
                        io::ErrorKind::InvalidData,
                        tr(
                            "Ein nicht eindeutig adressierbarer Name wurde ausgelassen",
                            "An item with an unaddressable name was skipped",
                        ),
                    ),
                );
                continue;
            }
            let child = path.join(&entry.name);
            if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
                scan.issue(
                    &child,
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        tr(
                            "Symlink oder Spezialdatei wurde ausgelassen",
                            "A symlink or special file was skipped",
                        ),
                    ),
                );
                continue;
            }
            // Dateien halten Elternpfad und vollständigen Pfad für die spätere Navigation.
            path_bytes += child.as_os_str().len()
                + if entry.is_file {
                    child.as_os_str().len()
                } else {
                    0
                };
            if path_bytes > MAX_PATH_BYTES {
                scan.limit = Some(Limit::Paths);
                break 'walk;
            }
            if entry.is_dir {
                if depth == MAX_DEPTH {
                    scan.limit = Some(Limit::Depth);
                    continue;
                }
                if let Some(id) = entry.object_id() {
                    pending.push(directories.len());
                    directories.push(Directory {
                        path: child,
                        depth: depth + 1,
                        parent: Some(index),
                        id,
                        bytes: 0,
                    });
                } else {
                    scan.issue(&child, invalid_selection());
                }
                continue;
            }
            if let Some(file) = ObservedFile::from_entry(&path, entry) {
                directories[index].bytes = sum_bytes(directories[index].bytes, file.item.bytes)?;
                files.push(file);
            } else {
                scan.issue(&child, invalid_selection());
            }
        }
    }
    scan.check_cancel()?;
    if !root.is_current()? {
        return Err(drift());
    }
    Ok(Inventory { files, directories })
}

fn sum_bytes(left: u64, right: u64) -> io::Result<u64> {
    left.checked_add(right).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Dateigrößen überschreiten den darstellbaren Bereich",
                "File sizes exceed the representable range",
            ),
        )
    })
}

fn collect_space(
    root: &RootHandle,
    inventory: Inventory,
    scan: Scan<'_>,
) -> io::Result<AnalysisResult> {
    let Inventory {
        files,
        mut directories,
    } = inventory;
    let mut folders = Vec::new();
    for index in (1..directories.len()).rev() {
        let directory = &directories[index];
        let parent = directory
            .parent
            .expect("Nur der Ausgangsordner hat keinen Elternordner");
        let bytes = directory.bytes;
        let name = directory
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(invalid_selection)?;
        folders.push(SpaceItem::new(
            &directories[parent].path,
            name.to_owned(),
            bytes,
        ));
        directories[parent].bytes = sum_bytes(directories[parent].bytes, bytes)?;
    }
    Ok(AnalysisResult::Space {
        root: root.path().to_owned(),
        bytes: directories[0].bytes,
        files: largest(files.into_iter().map(|file| file.item).collect()),
        folders: largest(folders),
        report: scan.report(),
    })
}

fn largest(mut items: Vec<SpaceItem>) -> Vec<SpaceItem> {
    items.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.path.cmp(&b.path)));
    items.truncate(TOP_ITEMS);
    items
}

fn open_observed(
    parent: &RootHandle,
    expected: &ObservedFile,
) -> io::Result<(File, FileVersionStamp)> {
    let file = open_analysis_file(parent, &expected.item.path)?;
    let stamp = file_version_stamp(&file)?;
    if !file.metadata()?.is_file()
        || stamp.identity.volume != expected.device
        || stamp.identity.file_id_lo != expected.inode
        || stamp.identity.file_id_hi != expected.inode_high
        || stamp.len != expected.item.bytes
        || expected
            .mtime
            .is_some_and(|mtime| stamp.mtime_secs != mtime)
    {
        return Err(drift());
    }
    Ok((file, stamp))
}

fn checksum(
    root: &RootHandle,
    expected: &ObservedFile,
    scan: &mut Scan<'_>,
) -> io::Result<(blake3::Hash, FileVersionStamp)> {
    scan.check_cancel()?;
    let parent = RootHandle::open_beneath_same_mount(root, &expected.item.parent)?;
    let (mut file, stamp) = open_observed(&parent, expected)?;
    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut remaining = stamp.len;
    while remaining > 0 {
        scan.check_cancel()?;
        let count = remaining.min(buffer.len() as u64) as usize;
        let count = file.read(&mut buffer[..count])?;
        if count == 0 {
            return Err(drift());
        }
        remaining -= count as u64;
        scan.stats.bytes_read += count as u64;
        hash.update(&buffer[..count]);
        (scan.progress)(scan.stats);
    }
    scan.check_cancel()?;
    // Dieselbe Dateifassung muss am lesenden Deskriptor und am frisch geöffneten Namen
    // vorliegen. Eine gekürzte, gewachsene oder ausgetauschte Datei ist kein Treffer.
    if file.read(&mut buffer[..1])? != 0
        || file_version_stamp(&file)? != stamp
        || !parent.is_current()?
        || open_observed(&parent, expected)?.1 != stamp
    {
        return Err(drift());
    }
    Ok((hash.finalize(), stamp))
}

fn has_content_budget(scan: &Scan<'_>, bytes: u64) -> bool {
    bytes <= scan.limits.read_bytes - scan.stats.bytes_read
}

fn version_key(stamp: FileVersionStamp) -> String {
    format!(
        "{:016x}:{:032x}:{}:{}:{}:{}",
        stamp.identity.volume,
        (u128::from(stamp.identity.file_id_hi.unwrap_or(0)) << 64)
            | u128::from(stamp.identity.file_id_lo),
        stamp.len,
        stamp.mtime_secs,
        stamp.mtime_nanos,
        stamp.change_time_100ns
    )
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateHandoff {
    selected: Vec<DuplicateVersion>,
    retained: Vec<DuplicateVersion>,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct DuplicateVersion {
    path: PathBuf,
    version: String,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DuplicateHandoffRequest {
    root: PathBuf,
    groups: Vec<DuplicateHandoff>,
}

pub fn verify_duplicate_handoff(
    request: DuplicateHandoffRequest,
    sandbox: Option<&Path>,
    cancel: &Cancel,
) -> io::Result<Vec<(PathBuf, LocalObjectId)>> {
    let root = root_handle(&request.root, sandbox)?;
    verify_duplicates(&root, request.groups, cancel)
}

fn verify_duplicates(
    root: &RootHandle,
    groups: Vec<DuplicateHandoff>,
    cancel: &Cancel,
) -> io::Result<Vec<(PathBuf, LocalObjectId)>> {
    let count = groups
        .iter()
        .map(|group| group.selected.len().saturating_add(group.retained.len()))
        .fold(0usize, usize::saturating_add);
    if count > MAX_DUPLICATE_MEMBERS || groups.len() > MAX_DUPLICATE_MEMBERS {
        return Err(invalid_selection());
    }
    let mut paths = Vec::new();
    let check = |file: &DuplicateVersion| -> io::Result<Option<LocalObjectId>> {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if file.version.len() > 160 || !file.path.starts_with(root.path()) {
            return Ok(None);
        }
        let Some(parent) = file.path.parent() else {
            return Ok(None);
        };
        let observed = (|| {
            let parent = RootHandle::open_beneath_same_mount(root, parent)?;
            let stamp = file_version_stamp(&open_analysis_file(&parent, &file.path)?)?;
            Ok::<_, io::Error>(
                (version_key(stamp) == file.version && parent.is_current()?).then_some(
                    LocalObjectId {
                        device: stamp.identity.volume,
                        inode: stamp.identity.file_id_lo,
                        inode_high: stamp.identity.file_id_hi.unwrap_or(0),
                    },
                ),
            )
        })();
        Ok(observed.unwrap_or(None))
    };
    for group in groups {
        let mut accepted = Vec::new();
        for selected in group.selected {
            if let Some(identity) = check(&selected)? {
                accepted.push((selected.path, identity));
            }
        }
        // Ohne wenigstens eine frisch nachgewiesene verbleibende Kopie
        // darf keine Datei dieser Gruppe zur Aufräumauswahl werden.
        for retained in group.retained {
            if let Some(identity) = check(&retained)? {
                if accepted
                    .iter()
                    .all(|(path, selected)| path != &retained.path && *selected != identity)
                {
                    paths.extend(accepted);
                    break;
                }
            }
        }
    }
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if !root.is_current()? {
        return Err(drift());
    }
    Ok(paths)
}

fn duplicates(
    root: &RootHandle,
    files: Vec<ObservedFile>,
    mut scan: Scan<'_>,
) -> io::Result<AnalysisResult> {
    let mut sizes: BTreeMap<u64, Vec<ObservedFile>> = BTreeMap::new();
    let mut identities = HashSet::new();
    let mut files = files;
    files.sort_unstable_by(|a, b| a.item.path.cmp(&b.item.path));
    for file in files {
        if identities.insert(file.identity()) {
            sizes.entry(file.item.bytes).or_default().push(file);
        }
    }
    let mut groups = Vec::new();
    let mut members = 0;
    // Große Dubletten zuerst ausgeben, auch wenn ein späteres Budget erreicht wird.
    'sizes: for (bytes, same_size) in sizes.into_iter().rev().filter(|(_, group)| group.len() > 1) {
        if !has_content_budget(&scan, bytes.saturating_mul(2)) {
            scan.limit = Some(Limit::Content);
            continue;
        }
        let mut contents: BTreeMap<[u8; 32], Vec<(ObservedFile, FileVersionStamp)>> =
            BTreeMap::new();
        for mut file in same_size {
            scan.check_cancel()?;
            if !has_content_budget(&scan, bytes) {
                scan.limit = Some(Limit::Content);
                break;
            }
            match checksum(root, &file, &mut scan) {
                Ok((hash, stamp)) => {
                    file.version = Some(version_key(stamp));
                    contents
                        .entry(*hash.as_bytes())
                        .or_default()
                        .push((file, stamp));
                }
                Err(error) => {
                    scan.check_cancel()?;
                    scan.issue(&file.item.path, error);
                }
            }
        }
        for mut files in contents.into_values().filter(|group| group.len() > 1) {
            let remaining = MAX_DUPLICATE_MEMBERS - members;
            if files.len() > remaining {
                scan.limit = Some(Limit::Results);
                if remaining > 1 {
                    files.truncate(remaining);
                    groups.push((bytes, files));
                }
                break 'sizes;
            }
            members += files.len();
            groups.push((bytes, files));
        }
    }
    let mut verified_groups = Vec::with_capacity(groups.len());
    for (bytes, files) in groups {
        let mut verified = Vec::with_capacity(files.len());
        for (file, stamp) in files {
            scan.check_cancel()?;
            let current =
                RootHandle::open_beneath_same_mount(root, &file.item.parent).and_then(|parent| {
                    if parent.is_current()? && open_observed(&parent, &file)?.1 == stamp {
                        Ok(())
                    } else {
                        Err(drift())
                    }
                });
            match current {
                Ok(()) => verified.push(file),
                Err(error) => scan.issue(&file.item.path, error),
            }
        }
        if verified.len() > 1 {
            verified_groups.push(DuplicateGroup {
                bytes,
                files: verified,
            });
        }
    }
    scan.check_cancel()?;
    if !root.is_current()? {
        return Err(drift());
    }
    Ok(AnalysisResult::Duplicates {
        root: root.path().to_owned(),
        groups: verified_groups,
        report: scan.report(),
    })
}

fn compare(
    files: [FileSelection; 2],
    sandbox: Option<&Path>,
    mut scan: Scan<'_>,
) -> io::Result<AnalysisResult> {
    let mut digests = Vec::with_capacity(2);
    let mut read_versions = Vec::with_capacity(2);
    for selection in files {
        scan.check_cancel()?;
        if !safe_name(&selection.name) {
            return Err(invalid_selection());
        }
        let parent = root_handle(&selection.parent, sandbox)?;
        let path = parent.path().join(&selection.name);
        let entry = stat_beneath(&parent, &path)?;
        if !entry.is_file || entry.is_symlink {
            return Err(invalid_selection());
        }
        let observed =
            ObservedFile::from_entry(parent.path(), entry).ok_or_else(invalid_selection)?;
        if !has_content_budget(&scan, observed.item.bytes) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Die beiden Dateien überschreiten das Lesebudget von 64 GiB",
                    "The two files exceed the 64 GiB reading limit",
                ),
            ));
        }
        let (digest, stamp) = checksum(&parent, &observed, &mut scan)?;
        scan.stats.entries += 1;
        (scan.progress)(scan.stats);
        digests.push(Checksum {
            path,
            bytes: observed.item.bytes,
            digest: digest.to_hex().to_string(),
        });
        read_versions.push((parent, observed, stamp));
    }
    for (parent, observed, stamp) in read_versions {
        scan.check_cancel()?;
        if !parent.is_current()? || open_observed(&parent, &observed)?.1 != stamp {
            return Err(drift());
        }
    }
    let files: [Checksum; 2] = digests
        .try_into()
        .expect("Zwei Auswahldateien ergeben zwei Prüfsummen");
    let equal = files[0].bytes == files[1].bytes && files[0].digest == files[1].digest;
    Ok(AnalysisResult::Checksum { files, equal })
}

pub fn analyze_files(
    request: AnalysisRequest,
    sandbox: Option<&Path>,
    cancel: &Cancel,
    progress: &mut dyn FnMut(AnalysisStats),
) -> io::Result<AnalysisResult> {
    analyze_with_limits(request, sandbox, cancel, progress, Limits::default())
}

fn analyze_with_limits(
    request: AnalysisRequest,
    sandbox: Option<&Path>,
    cancel: &Cancel,
    progress: &mut dyn FnMut(AnalysisStats),
    limits: Limits,
) -> io::Result<AnalysisResult> {
    let mut scan = Scan {
        cancel,
        limits,
        stats: AnalysisStats::default(),
        limit: None,
        issues: Vec::new(),
        progress,
    };
    scan.check_cancel()?;
    (scan.progress)(scan.stats);
    match request {
        AnalysisRequest::Checksum { files } => compare(files, sandbox, scan),
        AnalysisRequest::Duplicates { root } => {
            let root = root_handle(&root, sandbox)?;
            let inventory = list_inventory(&root, &mut scan)?;
            duplicates(&root, inventory.files, scan)
        }
        AnalysisRequest::Space { root } => {
            let root = root_handle(&root, sandbox)?;
            let inventory = list_inventory(&root, &mut scan)?;
            collect_space(&root, inventory, scan)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn fixture() -> (tempfile::TempDir, PathBuf) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        (temp, root)
    }

    fn selection(parent: &Path, name: &str) -> FileSelection {
        FileSelection {
            parent: parent.to_owned(),
            name: name.into(),
        }
    }

    #[test]
    fn blake3_vergleicht_zwei_dateiinhalte_auch_bei_gleicher_laenge() {
        let (_temp, root) = fixture();
        fs::write(root.join("a"), b"gleich").unwrap();
        fs::write(root.join("b"), b"gleich").unwrap();
        let compare = || {
            analyze_files(
                AnalysisRequest::Checksum {
                    files: [selection(&root, "a"), selection(&root, "b")],
                },
                Some(&root),
                &Cancel::new(),
                &mut |_| {},
            )
            .unwrap()
        };
        let AnalysisResult::Checksum { equal, files } = compare() else {
            panic!()
        };
        assert!(equal);
        assert_eq!(files[0].digest, blake3::hash(b"gleich").to_hex().as_str());
        fs::write(root.join("b"), b"anders").unwrap();
        assert!(matches!(
            compare(),
            AnalysisResult::Checksum { equal: false, .. }
        ));
    }

    #[test]
    fn dateitausch_und_abbruch_waehrend_hash_liefern_keine_pruefsumme() {
        let (_temp, root) = fixture();
        let file = root.join("a");
        fs::write(&file, vec![1; 256 * 1024]).unwrap();
        fs::write(root.join("b"), b"zweite Datei").unwrap();
        let request = || AnalysisRequest::Checksum {
            files: [selection(&root, "a"), selection(&root, "b")],
        };
        let mut replaced = false;
        let result = analyze_files(request(), Some(&root), &Cancel::new(), &mut |stats| {
            if stats.bytes_read > 0 && !replaced {
                fs::rename(&file, root.join("alt")).unwrap();
                fs::write(&file, vec![2; 256 * 1024]).unwrap();
                replaced = true;
            }
        });
        assert_eq!(error_code(&result.err().unwrap()), ErrorCode::PlanDrift);
        let cancel = Cancel::new();
        let result = analyze_files(request(), Some(&root), &cancel, &mut |stats| {
            if stats.bytes_read > 0 {
                cancel.cancel();
            }
        });
        assert_eq!(error_code(&result.err().unwrap()), ErrorCode::Interrupted);
    }

    #[test]
    fn dupes_gruppieren_nach_inhalt_und_fassen_hardlinks_zusammen() {
        let (_temp, root) = fixture();
        fs::create_dir(root.join("z")).unwrap();
        fs::write(root.join("a"), b"Inhalt").unwrap();
        fs::hard_link(root.join("a"), root.join("b-link")).unwrap();
        fs::write(root.join("c"), b"anders").unwrap();
        fs::write(root.join("z/d"), b"Inhalt").unwrap();
        fs::write(root.join("anderes").with_extension("txt"), b"Langer Inhalt").unwrap();
        let result = analyze_files(
            AnalysisRequest::Duplicates { root: root.clone() },
            Some(&root),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let AnalysisResult::Duplicates { groups, report, .. } = result else {
            panic!()
        };
        assert_eq!(report.status, Status::Complete);
        assert_eq!(report.stats.bytes_read, 18);
        assert_eq!(groups.len(), 1);
        assert_eq!(
            groups[0]
                .files
                .iter()
                .map(|file| file.item.name.as_str())
                .collect::<Vec<_>>(),
            ["a", "d"]
        );
        assert_eq!(groups[0].files[0].hard_links, Some(2));
    }

    #[test]
    fn platzanalyse_sortiert_dateien_und_rechnet_unterordner_hoch() {
        let (_temp, root) = fixture();
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/b/tief"), [0; 20]).unwrap();
        fs::write(root.join("a/nah"), [0; 10]).unwrap();
        fs::write(root.join("oben"), [0; 5]).unwrap();
        let result = analyze_files(
            AnalysisRequest::Space { root: root.clone() },
            Some(&root),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let AnalysisResult::Space {
            bytes,
            files,
            folders,
            report,
            ..
        } = result
        else {
            panic!()
        };
        assert_eq!(report.status, Status::Complete);
        assert_eq!(report.stats.bytes_read, 0);
        assert_eq!(bytes, 35);
        assert_eq!(
            files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>(),
            ["tief", "nah", "oben"]
        );
        assert_eq!(
            folders
                .iter()
                .map(|folder| (folder.name.as_str(), folder.bytes))
                .collect::<Vec<_>>(),
            [("a", 30), ("b", 20)]
        );
    }

    #[test]
    fn scan_grenzen_sind_sichtbar_und_eintraege_werden_exakt_gezaehlt() {
        let (_temp, root) = fixture();
        for name in ["a", "b"] {
            fs::write(root.join(name), b"x").unwrap();
        }
        let limits = Limits {
            entries: 1,
            read_bytes: 32,
        };
        let result = analyze_with_limits(
            AnalysisRequest::Space { root: root.clone() },
            Some(&root),
            &Cancel::new(),
            &mut |_| {},
            limits,
        )
        .unwrap();
        let AnalysisResult::Space { bytes, report, .. } = result else {
            panic!()
        };
        assert_eq!(bytes, 1);
        assert_eq!(report.stats.entries, 1);
        assert_eq!(report.limit, Some(Limit::Entries));
        assert_eq!(report.status, Status::Limited);
    }

    #[cfg(unix)]
    #[test]
    fn lokale_analyse_folgt_keinen_symlinks_oder_escape_pfadhops() {
        let (_temp, root) = fixture();
        let (_outside_temp, outside) = fixture();
        fs::write(outside.join("fremd"), [0; 64]).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("umleitung")).unwrap();
        std::os::unix::fs::symlink(outside.join("fremd"), root.join("link")).unwrap();
        fs::write(root.join("eigen"), [0; 8]).unwrap();
        let result = analyze_files(
            AnalysisRequest::Space { root: root.clone() },
            Some(&root),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        let AnalysisResult::Space { bytes, report, .. } = result else {
            panic!()
        };
        assert_eq!(bytes, 8);
        assert_eq!(report.stats.issues, 2);
        assert_eq!(report.status, Status::Partial);
        for path in [root.join("umleitung"), root.join("../"), outside] {
            assert!(analyze_files(
                AnalysisRequest::Space { root: path },
                Some(&root),
                &Cancel::new(),
                &mut |_| {}
            )
            .is_err());
        }
        assert!(analyze_files(
            AnalysisRequest::Checksum {
                files: [selection(&root, "link"), selection(&root, "eigen")]
            },
            Some(&root),
            &Cancel::new(),
            &mut |_| {}
        )
        .is_err());
    }

    #[test]
    fn wire_akzeptiert_genau_zwei_direkte_auswahleintraege() {
        let valid = serde_json::json!({"mode": "checksum", "files": [
            {"parent": "/mock/a", "name": "a.txt"}, {"parent": "/mock/b", "name": "b.txt"},
        ]});
        assert!(serde_json::from_value::<AnalysisRequest>(valid.clone()).is_ok());
        let mut invalid = valid;
        invalid["files"].as_array_mut().unwrap().pop();
        assert!(serde_json::from_value::<AnalysisRequest>(invalid).is_err());
    }
}
