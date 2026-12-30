//! Lesende rekursive Namenssuche mit sichtbarer Teilbilanz und begrenztem Aufwand.
//!
//! Ein Reader darf keine beobachteten Symlinks betreten. Treffer sind beobachtete
//! Namen, keine dauerhaften Identitätsbelege für spätere Dateiaktionen. Die
//! optionale Inhaltssuche liest reguläre Dateien mit eigenem Lesebudget.

mod content;

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::i18n::{is_en, tr};
use crate::sync::exclude::wildcard_component_matches;
use crate::vfs::CompleteDirectoryListing;
use crate::{coded_error, error_code, Cancel, Entry, ErrorCode, SftpVfs, Vfs};
pub use content::{ContentSearchReader, NameSearchContentSource};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSearchKind {
    #[default]
    Any,
    File,
    Folder,
    Link,
    Other,
}

impl NameSearchKind {
    fn of(entry: &Entry) -> Self {
        if entry.is_symlink {
            Self::Link
        } else if entry.is_dir {
            Self::Folder
        } else if entry.is_file {
            Self::File
        } else {
            Self::Other
        }
    }
}

#[derive(Clone, Debug, Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NameSearchOptions {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub wildcard: bool,
    #[serde(default)]
    pub case_sensitive: bool,
    #[serde(default)]
    pub include_hidden: bool,
    #[serde(default)]
    pub kind: NameSearchKind,
    pub min_bytes: Option<u64>,
    pub max_bytes: Option<u64>,
    pub modified_from: Option<i64>,
    /// Exklusive obere Grenze, damit der letzte gewählte Tag vollständig zählt.
    pub modified_before: Option<i64>,
    pub content: Option<String>,
}

impl NameSearchOptions {
    pub fn validate(&self) -> io::Result<()> {
        let content_valid = self.content.as_deref().is_none_or(|value| {
            !value.trim().is_empty() && value.len() <= 1024 && !value.contains('\0')
        });
        let has_size = self.min_bytes.is_some() || self.max_bytes.is_some();
        let has_date = self.modified_from.is_some() || self.modified_before.is_some();
        if self.query.len() > 1024 || self.query.contains('\0') || !content_valid {
            return Err(coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Suchtext darf höchstens 1024 Bytes und kein NUL-Zeichen enthalten",
                    "Search text must be at most 1024 bytes and contain no NUL characters",
                ),
            ));
        }
        if self.query.trim().is_empty()
            && self.kind == NameSearchKind::Any
            && !has_size
            && !has_date
            && self.content.is_none()
        {
            return Err(invalid_filter(tr(
                "Mindestens ein Suchkriterium ist erforderlich",
                "Enter at least one search criterion",
            )));
        }
        if self
            .min_bytes
            .zip(self.max_bytes)
            .is_some_and(|(min, max)| min > max)
            || self
                .modified_from
                .zip(self.modified_before)
                .is_some_and(|(from, before)| from >= before)
        {
            return Err(invalid_filter(tr(
                "Die Untergrenze der Suche liegt über der Obergrenze",
                "The lower search bound is above the upper bound",
            )));
        }
        if (has_size || self.content.is_some())
            && !matches!(self.kind, NameSearchKind::Any | NameSearchKind::File)
        {
            return Err(invalid_filter(tr(
                "Größen- und Inhaltsfilter gelten für reguläre Dateien",
                "Size and content filters apply to regular files",
            )));
        }
        Ok(())
    }
}

fn invalid_filter(message: &str) -> io::Error {
    coded_error(
        io::ErrorKind::InvalidInput,
        ErrorCode::InvalidInput,
        message,
    )
}

/// Feste technische Grenzen des ersten Schnitts. Jedes Erreichen beendet den Lauf
/// mit `limited`, niemals mit einer behaupteten vollständigen Suche.
#[derive(Clone, Copy, Debug)]
pub struct NameSearchLimits {
    pub entries: u64,
    pub directories: u64,
    pub hits: u64,
    pub pending_directories: usize,
    pub depth: usize,
    pub issues: usize,
    pub path_bytes: usize,
}

impl Default for NameSearchLimits {
    fn default() -> Self {
        Self {
            entries: 250_000,
            directories: 25_000,
            hits: 5_000,
            pending_directories: 25_000,
            depth: 512,
            issues: 100,
            path_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameSearchStatus {
    Running,
    Complete,
    Partial,
    Cancelled,
    Limited,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct NameSearchStats {
    pub entries: u64,
    pub directories: u64,
    pub hits: u64,
    pub skipped: u64,
    pub issues: u64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct NameSearchHit {
    pub is_hidden: bool,
    pub name: String,
    pub parent: PathBuf,
    pub relative_path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub observation: NameSearchObservation,
}

/// Vergleichsmerkmale aus dem Listing, einschließlich lokal beobachteter
/// Identität. IDs reisen als Text, weil JavaScript große Dateisystem-IDs rundet.
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub struct NameSearchObservation {
    pub kind: NameSearchKind,
    pub size: Option<String>,
    pub mtime: Option<i64>,
    device: Option<String>,
    inode: Option<String>,
    inode_high: Option<String>,
    provider_version: Option<String>,
}

impl NameSearchObservation {
    fn from_entry(entry: &Entry, size_known: bool, provider_token: Option<&[u8]>) -> Self {
        let kind = NameSearchKind::of(entry);
        Self {
            kind,
            size: (kind == NameSearchKind::File && size_known).then(|| entry.size.to_string()),
            mtime: entry.mtime,
            device: entry.device.map(|value| value.to_string()),
            inode: entry.inode.map(|value| value.to_string()),
            inode_high: entry.inode_high.map(|value| value.to_string()),
            provider_version: provider_token.map(|token| blake3::hash(token).to_hex().to_string()),
        }
    }
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct NameSearchIssue {
    pub path: PathBuf,
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct NameSearchUpdate {
    pub status: NameSearchStatus,
    pub stats: NameSearchStats,
    /// Nur die seit dem vorigen Callback neu gefundenen Treffer und Fehler.
    pub hits: Vec<NameSearchHit>,
    pub issues: Vec<NameSearchIssue>,
    pub limit: Option<String>,
}

#[derive(Clone)]
pub struct NameSearchListing {
    pub entries: Vec<NameSearchListedEntry>,
    pub complete: bool,
    pub omissions: Vec<String>,
}

#[derive(Clone)]
pub struct NameSearchListedEntry {
    pub entry: Entry,
    pub safely_decoded: bool,
    pub size_known: bool,
    pub provider_token: Option<Vec<u8>>,
}

impl From<CompleteDirectoryListing> for NameSearchListing {
    fn from(listing: CompleteDirectoryListing) -> Self {
        Self {
            entries: listing
                .entries
                .into_iter()
                .map(|item| NameSearchListedEntry {
                    entry: item.entry,
                    safely_decoded: item.safely_decoded,
                    size_known: true,
                    provider_token: item.provider_token,
                })
                .collect(),
            complete: listing.complete,
            omissions: Vec::new(),
        }
    }
}

pub trait NameSearchReader {
    fn entry_is_hidden(&self, _path: &Path, entry: &Entry) -> io::Result<bool> {
        Ok(entry.name.starts_with('.'))
    }
    /// Ein Listing ist eine einzelne blockierende Provideranfrage. Abbruch wird
    /// mindestens davor/danach geprüft; er beendet keinen fremden Netzwerkaufruf.
    fn read_directory(&self, path: &Path, cancel: &Cancel) -> io::Result<NameSearchListing>;

    fn read_file(
        &self,
        _path: &Path,
        _entry: &Entry,
        _provider_token: Option<&[u8]>,
        _cancel: &Cancel,
    ) -> io::Result<Vec<u8>> {
        Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Der Provider bietet keine gebundene Inhaltslesung",
                "This provider cannot open a bound content reader",
            ),
        ))
    }
}

pub struct VfsNameSearchReader<'a>(pub &'a dyn Vfs);
impl NameSearchReader for VfsNameSearchReader<'_> {
    fn entry_is_hidden(&self, path: &Path, entry: &Entry) -> io::Result<bool> {
        self.0.entry_is_hidden(path, entry)
    }
    fn read_directory(&self, path: &Path, _cancel: &Cancel) -> io::Result<NameSearchListing> {
        self.0.list_complete(path).map(Into::into)
    }
}

/// Die typisierte SFTP-Anzeigeklasse bleibt ausdrücklich vom strikten VFS getrennt.
/// Jeder Aufruf prüft den Elternpfad ohne beobachtete Symlinks und besitzt die
/// bestehende 60-Sekunden-Lesefrist. Abbruch wartet höchstens auf diesen Aufruf.
pub struct SftpNameSearchReader<'a> {
    provider: &'a SftpVfs,
    generation: u64,
}
impl<'a> SftpNameSearchReader<'a> {
    pub fn new(provider: &'a SftpVfs) -> Self {
        Self {
            provider,
            generation: provider.session_generation(),
        }
    }
}
impl NameSearchReader for SftpNameSearchReader<'_> {
    fn read_directory(&self, path: &Path, _cancel: &Cancel) -> io::Result<NameSearchListing> {
        let check = || {
            if self.provider.session_generation() == self.generation {
                Ok(())
            } else {
                Err(coded_error(
                    io::ErrorKind::Interrupted,
                    ErrorCode::PlanDrift,
                    tr(
                        "SFTP-Sitzung wechselte während der Namenssuche",
                        "SFTP session changed during name search",
                    ),
                ))
            }
        };
        check()?;
        let listing = self.provider.list_interactive_best_effort(path)?;
        check()?;
        Ok(NameSearchListing {
            entries: listing
                .entries
                .into_iter()
                .map(|item| NameSearchListedEntry {
                    entry: item.entry,
                    safely_decoded: item.safely_decoded,
                    size_known: item.size_known,
                    provider_token: None,
                })
                .collect(),
            complete: true,
            omissions: listing
                .omitted
                .into_iter()
                .map(|item| format!("{}: {}", item.display_name, item.reason))
                .collect(),
        })
    }
}

fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\0')
        && !name.contains('/')
        && !matches!(name, "." | "..")
        && Path::new(name).components().count() == 1
}

fn comparable_name(name: &str, case_sensitive: bool) -> String {
    // macOS liefert häufig zerlegte Zeichen, die Eingabe dagegen zusammengesetzte.
    // Nur den Vergleich vereinheitlichen; Treffer und spätere Aktionen behalten den Rohnamen.
    let normalized: String = name.nfc().collect();
    if case_sensitive {
        normalized
    } else {
        normalized.to_lowercase()
    }
}

#[derive(serde::Deserialize)]
pub struct NameSearchSelection {
    pub parent: PathBuf,
    pub name: String,
    pub observation: NameSearchObservation,
}

/// Prüft ausgewählte Treffer gegen neue vollständige Elternlistings. Die
/// anschließende Dateioperation muss ihre eigenen Quellen- und Konfliktbelege binden.
pub fn verify_search_hits(
    reader: &dyn NameSearchReader,
    root: &Path,
    hits: &[NameSearchSelection],
    cancel: &Cancel,
) -> io::Result<()> {
    let limits = NameSearchLimits::default();
    if hits.is_empty()
        || hits.len() as u64 > limits.hits
        || hits
            .iter()
            .map(|hit| hit.parent.as_os_str().len().saturating_add(hit.name.len()))
            .fold(0usize, usize::saturating_add)
            > limits.path_bytes
    {
        return Err(invalid_filter(tr(
            "Ungültige Anzahl oder Länge der Suchpfade",
            "Invalid number or length of search result paths",
        )));
    }
    let mut groups = BTreeMap::<&Path, BTreeMap<&str, &NameSearchObservation>>::new();
    for hit in hits {
        if !safe_name(&hit.name)
            || hit.parent.strip_prefix(root).is_err()
            || hit
                .parent
                .components()
                .any(|part| matches!(part, Component::ParentDir))
        {
            return Err(invalid_filter(tr(
                "Trefferpfad liegt außerhalb des Suchorts",
                "Search result path is outside the search root",
            )));
        }
        let group = groups.entry(&hit.parent).or_default();
        if group.insert(&hit.name, &hit.observation).is_some() {
            return Err(invalid_filter(tr(
                "Suchtreffer mehrfach ausgewählt",
                "Search result selected more than once",
            )));
        }
    }
    let check_cancel = || {
        if cancel.is_cancelled() {
            Err(io::Error::from(io::ErrorKind::Interrupted))
        } else {
            Ok(())
        }
    };
    for (parent, expected) in groups {
        check_cancel()?;
        let listing = reader.read_directory(parent, cancel)?;
        check_cancel()?;
        let mut verified = BTreeSet::new();
        for NameSearchListedEntry {
            entry,
            safely_decoded,
            size_known,
            provider_token,
        } in listing.entries
        {
            let Some(observation) = expected.get(entry.name.as_str()) else {
                continue;
            };
            if !safely_decoded
                || !listing.complete
                || &NameSearchObservation::from_entry(&entry, size_known, provider_token.as_deref())
                    != *observation
                || !verified.insert(entry.name.clone())
            {
                return Err(stale_hit(&parent.join(&entry.name)));
            }
        }
        if let Some(name) = expected.keys().find(|name| !verified.contains(**name)) {
            return Err(stale_hit(&parent.join(name)));
        }
    }
    Ok(())
}

fn stale_hit(path: &Path) -> io::Error {
    let message = if is_en() {
        format!(
            "Search result changed or is no longer available: {}",
            path.display()
        )
    } else {
        format!(
            "Suchtreffer hat sich geändert oder ist nicht mehr verfügbar: {}",
            path.display()
        )
    };
    coded_error(io::ErrorKind::Interrupted, ErrorCode::PlanDrift, message)
}

fn matches_metadata(
    entry: &Entry,
    size_known: bool,
    options: &NameSearchOptions,
) -> io::Result<bool> {
    let kind = NameSearchKind::of(entry);
    if options.kind != NameSearchKind::Any && options.kind != kind {
        return Ok(false);
    }
    if options.min_bytes.is_some() || options.max_bytes.is_some() || options.content.is_some() {
        if kind != NameSearchKind::File {
            return Ok(false);
        }
        if !size_known {
            return Err(coded_error(
                io::ErrorKind::Unsupported,
                ErrorCode::Unsupported,
                tr("Dateigröße fehlt", "File size is unavailable"),
            ));
        }
    }
    if options.min_bytes.is_some_and(|min| entry.size < min)
        || options.max_bytes.is_some_and(|max| entry.size > max)
    {
        return Ok(false);
    }
    if options.modified_from.is_some() || options.modified_before.is_some() {
        let mtime = entry.mtime.ok_or_else(|| {
            coded_error(
                io::ErrorKind::Unsupported,
                ErrorCode::Unsupported,
                tr("Änderungszeit fehlt", "Modification time is unavailable"),
            )
        })?;
        if options.modified_from.is_some_and(|from| mtime < from)
            || options
                .modified_before
                .is_some_and(|before| mtime >= before)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn matches_content(bytes: &[u8], needle: &str, case_sensitive: bool) -> io::Result<bool> {
    let text = std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
        .ok_or_else(|| {
            coded_error(
                io::ErrorKind::Unsupported,
                ErrorCode::Unsupported,
                tr("Datei ist kein UTF-8-Text", "File is not UTF-8 text"),
            )
        })?;
    Ok(comparable_name(text, case_sensitive).contains(needle))
}

pub const NAME_SEARCH_MAX_CONTENT_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_CONTENT_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CONTENT_FILES: u64 = 2_500;

/// Iterativer Tiefenscan; der Stack und die übertragenen Resultate sind begrenzt.
/// Der Reader liefert weiterhin jeweils ein ganzes Providerlisting. Dessen eigene
/// Parser-/Antwortgrenze bleibt zusätzlich wirksam. Es wird kein Gesamtbaum gehalten.
pub fn search_names(
    reader: &dyn NameSearchReader,
    root: &Path,
    options: &NameSearchOptions,
    limits: NameSearchLimits,
    cancel: &Cancel,
    on_update: &mut dyn FnMut(&NameSearchUpdate),
) -> io::Result<NameSearchStats> {
    options.validate()?;
    if !crate::path::is_local_or_remote_absolute(root)
        || root
            .components()
            .any(|part| matches!(part, Component::ParentDir))
        || limits.entries == 0
        || limits.directories == 0
        || limits.hits == 0
        || limits.pending_directories == 0
        || limits.depth == 0
        || limits.path_bytes == 0
    {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Ungültiger Suchroot oder ungültige Suchgrenze",
                "Invalid search root or search limit",
            ),
        ));
    }
    let needle = if options.query.trim().is_empty() {
        String::new()
    } else {
        comparable_name(&options.query, options.case_sensitive)
    };
    let content_needle = options
        .content
        .as_deref()
        .map(|value| comparable_name(value, options.case_sensitive));
    let mut content_bytes = 0;
    let mut content_files = 0;
    let mut pending = vec![(root.to_path_buf(), 0usize)];
    let mut pending_bytes = root.as_os_str().len();
    let mut hit_bytes = 0usize;
    let mut update = NameSearchUpdate {
        status: NameSearchStatus::Running,
        stats: NameSearchStats::default(),
        hits: Vec::new(),
        issues: Vec::new(),
        limit: None,
    };
    let mut reported_issues = 0usize;
    let mut limited = None;
    let mut fatal = false;
    while let Some((directory, depth)) = pending.pop() {
        pending_bytes = pending_bytes.saturating_sub(directory.as_os_str().len());
        if cancel.is_cancelled() {
            break;
        }
        if update.stats.directories >= limits.directories {
            limited = Some(if is_en() {
                format!(
                    "Request limit of {} directories reached",
                    limits.directories
                )
            } else {
                format!(
                    "Anfragegrenze von {} Verzeichnissen erreicht",
                    limits.directories
                )
            });
            break;
        }
        update.stats.directories += 1;
        match reader.read_directory(&directory, cancel) {
            Ok(listing) => {
                if cancel.is_cancelled() {
                    break;
                }
                if !listing.complete {
                    record_issue(
                        &mut update,
                        &mut reported_issues,
                        limits.issues,
                        &directory,
                        ErrorCode::InvalidData,
                        tr(
                            "Das Verzeichnislisting ist unvollständig",
                            "The directory listing is incomplete",
                        )
                        .into(),
                    );
                }
                for message in listing.omissions {
                    update.stats.skipped += 1;
                    record_issue(
                        &mut update,
                        &mut reported_issues,
                        limits.issues,
                        &directory,
                        ErrorCode::Unsupported,
                        message,
                    );
                }
                for NameSearchListedEntry {
                    entry,
                    safely_decoded,
                    size_known,
                    provider_token,
                } in listing.entries
                {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if update.stats.entries >= limits.entries {
                        limited = Some(if is_en() {
                            format!("Scan limit of {} entries reached", limits.entries)
                        } else {
                            format!("Scanbegrenzung von {} Einträgen erreicht", limits.entries)
                        });
                        break;
                    }
                    update.stats.entries += 1;
                    if !safely_decoded || !safe_name(&entry.name) {
                        update.stats.skipped += 1;
                        record_issue(
                            &mut update,
                            &mut reported_issues,
                            limits.issues,
                            &directory,
                            ErrorCode::InvalidData,
                            if is_en() {
                                format!("Not safely addressable name: {}", entry.name)
                            } else {
                                format!("Nicht sicher adressierbarer Name: {}", entry.name)
                            },
                        );
                        continue;
                    }
                    let path = directory.join(&entry.name);
                    let name_matches = if needle.is_empty() {
                        true
                    } else {
                        let candidate = comparable_name(&entry.name, options.case_sensitive);
                        if options.wildcard {
                            wildcard_component_matches(&needle, &candidate)
                        } else {
                            candidate.contains(&needle)
                        }
                    };
                    let is_hidden = if !options.include_hidden || name_matches {
                        match reader.entry_is_hidden(&path, &entry) {
                            Ok(value) => value,
                            Err(error) => {
                                update.stats.skipped += 1;
                                record_issue(
                                    &mut update,
                                    &mut reported_issues,
                                    limits.issues,
                                    &path,
                                    error_code(&error),
                                    error.to_string(),
                                );
                                continue;
                            }
                        }
                    } else {
                        false
                    };
                    if !options.include_hidden && is_hidden {
                        continue;
                    }
                    let mut matches = false;
                    if name_matches {
                        let check = matches_metadata(&entry, size_known, options);
                        let check = match (check, content_needle.as_deref()) {
                            (Ok(true), Some(needle)) => {
                                if entry.size > NAME_SEARCH_MAX_CONTENT_FILE_BYTES {
                                    Err(coded_error(
                                        io::ErrorKind::Unsupported,
                                        ErrorCode::Unsupported,
                                        tr(
                                            "Inhaltsprüfung auf 2 MiB je Datei begrenzt",
                                            "Content checks are limited to 2 MiB per file",
                                        ),
                                    ))
                                } else {
                                    // Der zusätzliche Byteversuch deckt ab, dass eine Datei
                                    // nach ihrem Listing wachsen oder der Provider mehr Daten melden kann.
                                    let read_budget = entry.size + 1;
                                    if content_files >= MAX_CONTENT_FILES
                                        || content_bytes + read_budget > MAX_CONTENT_BYTES
                                    {
                                        limited = Some(
                                            tr(
                                                "Lesebudget für die Inhaltssuche erreicht",
                                                "Content search read budget reached",
                                            )
                                            .into(),
                                        );
                                        break;
                                    }
                                    content_files += 1;
                                    content_bytes += read_budget;
                                    // Auch innerhalb eines großen Ordners prüft die Fensterbindung
                                    // zwischen Dateilesevorgängen, ob die Sitzung noch dieselbe ist.
                                    on_update(&update);
                                    update.hits.clear();
                                    update.issues.clear();
                                    if cancel.is_cancelled() {
                                        break;
                                    }
                                    let result = reader
                                        .read_file(&path, &entry, provider_token.as_deref(), cancel)
                                        .and_then(|bytes| {
                                            matches_content(&bytes, needle, options.case_sensitive)
                                        });
                                    if cancel.is_cancelled() {
                                        break;
                                    }
                                    result
                                }
                            }
                            (check, _) => check,
                        };
                        match check {
                            Ok(value) => matches = value,
                            Err(error) => {
                                update.stats.skipped += 1;
                                let code = error_code(&error);
                                record_issue(
                                    &mut update,
                                    &mut reported_issues,
                                    limits.issues,
                                    &path,
                                    code,
                                    error.to_string(),
                                );
                                if matches!(
                                    code,
                                    ErrorCode::ConnectionLost | ErrorCode::Interrupted
                                ) {
                                    fatal = true;
                                    break;
                                }
                            }
                        }
                    }
                    if matches {
                        let bytes = directory
                            .as_os_str()
                            .len()
                            .saturating_mul(2)
                            .saturating_add(entry.name.len().saturating_mul(2));
                        if hit_bytes.saturating_add(bytes) > limits.path_bytes {
                            limited = Some(
                                tr(
                                    "Pfadspeichergrenze für Suchtreffer erreicht",
                                    "Path memory limit for search hits reached",
                                )
                                .into(),
                            );
                            break;
                        }
                        hit_bytes += bytes;
                        update.stats.hits += 1;
                        update.hits.push(NameSearchHit {
                            is_hidden,
                            parent: directory.clone(),
                            relative_path: directory
                                .strip_prefix(root)
                                .expect("Suchpfad liegt unter Root")
                                .join(&entry.name),
                            name: entry.name.clone(),
                            is_dir: entry.is_dir,
                            is_symlink: entry.is_symlink,
                            observation: NameSearchObservation::from_entry(
                                &entry,
                                size_known,
                                provider_token.as_deref(),
                            ),
                        });
                        if update.stats.hits >= limits.hits {
                            limited = Some(if is_en() {
                                format!("Hit limit of {} matches reached", limits.hits)
                            } else {
                                format!("Treffergrenze von {} Treffern erreicht", limits.hits)
                            });
                            break;
                        }
                    }
                    if entry.is_dir && !entry.is_symlink {
                        let child = path;
                        let bytes = child.as_os_str().len();
                        if depth >= limits.depth
                            || pending.len() >= limits.pending_directories
                            || pending_bytes.saturating_add(bytes) > limits.path_bytes
                        {
                            limited = Some(
                                tr(
                                    "Speicher- oder Tiefengrenze der Suche erreicht",
                                    "Search memory or depth limit reached",
                                )
                                .into(),
                            );
                            break;
                        }
                        pending_bytes += bytes;
                        pending.push((child, depth + 1));
                    } else if !entry.is_file && !entry.is_symlink {
                        update.stats.skipped += 1;
                    }
                }
            }
            Err(error) => {
                let code = error_code(&error);
                record_issue(
                    &mut update,
                    &mut reported_issues,
                    limits.issues,
                    &directory,
                    code,
                    error.to_string(),
                );
                fatal = matches!(
                    code,
                    ErrorCode::PlanDrift | ErrorCode::ConnectionLost | ErrorCode::Interrupted
                );
            }
        }
        on_update(&update);
        update.hits.clear();
        update.issues.clear();
        if limited.is_some() || fatal {
            break;
        }
    }
    update.status = if cancel.is_cancelled() {
        NameSearchStatus::Cancelled
    } else if limited.is_some() {
        NameSearchStatus::Limited
    } else if update.stats.issues > 0 {
        NameSearchStatus::Partial
    } else {
        NameSearchStatus::Complete
    };
    update.limit = limited;
    on_update(&update);
    Ok(update.stats)
}

fn record_issue(
    update: &mut NameSearchUpdate,
    reported: &mut usize,
    maximum: usize,
    path: &Path,
    code: ErrorCode,
    message: String,
) {
    update.stats.issues += 1;
    if *reported < maximum {
        *reported += 1;
        update.issues.push(NameSearchIssue {
            path: path.to_path_buf(),
            code,
            message,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LocalVfs;
    use std::sync::Mutex;

    #[test]
    fn muster_groesse_datum_und_inhalt_werden_gemeinsam_gefiltert() {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path().canonicalize().unwrap();
        std::fs::create_dir(root.join("Unterordner")).unwrap();
        for (name, data, modified) in [
            ("Unterordner/AB1.TXT", "Café", 200),
            ("andere.txt", "Café", 200),
            ("AB2.txt", "Café, zu lang", 200),
            ("AB3.txt", "Café", 201),
            ("AB4.txt", "Mokka", 200),
        ] {
            std::fs::write(root.join(name), data).unwrap();
            filetime::set_file_mtime(
                root.join(name),
                filetime::FileTime::from_unix_time(modified, 0),
            )
            .unwrap();
        }
        std::fs::write(root.join("AB5.txt"), [0xff; 5]).unwrap();
        filetime::set_file_mtime(
            root.join("AB5.txt"),
            filetime::FileTime::from_unix_time(200, 0),
        )
        .unwrap();
        let vfs = LocalVfs::new();
        let listing = VfsNameSearchReader(&vfs);
        let reader = ContentSearchReader {
            listing: &listing,
            source: &NameSearchContentSource::Local,
        };
        let mut updates = Vec::new();
        search_names(
            &reader,
            &root,
            &NameSearchOptions {
                query: "ab?.txt".into(),
                wildcard: true,
                kind: NameSearchKind::File,
                min_bytes: Some(5),
                max_bytes: Some(5),
                modified_from: Some(200),
                modified_before: Some(201),
                content: Some("CAFE\u{301}".into()),
                ..Default::default()
            },
            NameSearchLimits::default(),
            &Cancel::new(),
            &mut |update| updates.push(update.clone()),
        )
        .unwrap();
        let hits: Vec<_> = updates.iter().flat_map(|update| &update.hits).collect();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].relative_path, Path::new("Unterordner/AB1.TXT"));
        assert_eq!(hits[0].observation.size.as_deref(), Some("5"));
        assert_eq!(updates.last().unwrap().status, NameSearchStatus::Partial);
        assert_eq!(updates.last().unwrap().stats.skipped, 1);
        assert!(updates
            .iter()
            .flat_map(|update| &update.issues)
            .any(|issue| issue.path.ends_with("AB5.txt") && issue.code == ErrorCode::Unsupported));
    }

    #[test]
    fn unbekannte_dateigroesse_zaehlt_nicht_als_null_byte() {
        let reader = ScriptedReader {
            entries: vec![NameSearchListedEntry {
                entry: entry("ohne-groesse.txt", false),
                safely_decoded: true,
                size_known: false,
                provider_token: None,
            }],
            complete: true,
            calls: Mutex::new(Vec::new()),
        };
        let mut updates = Vec::new();
        search_names(
            &reader,
            Path::new("/root"),
            &NameSearchOptions {
                max_bytes: Some(0),
                ..Default::default()
            },
            NameSearchLimits::default(),
            &Cancel::new(),
            &mut |update| updates.push(update.clone()),
        )
        .unwrap();
        let terminal = updates.last().unwrap();
        assert_eq!(terminal.status, NameSearchStatus::Partial);
        assert_eq!(terminal.stats.hits, 0);
        assert_eq!(terminal.stats.skipped, 1);
    }

    #[test]
    fn trefferpruefung_verwendet_provider_version_und_haelt_bei_abbruch_an() {
        let listing = entry("treffer.txt", false);
        let observation = NameSearchObservation::from_entry(&listing, true, Some(b"erste Version"));
        let reader = ScriptedReader {
            entries: vec![NameSearchListedEntry {
                entry: listing,
                safely_decoded: true,
                size_known: true,
                provider_token: Some(b"andere Version".to_vec()),
            }],
            complete: true,
            calls: Mutex::new(Vec::new()),
        };
        let root = Path::new("/root");
        let hit = NameSearchSelection {
            parent: root.to_path_buf(),
            name: "treffer.txt".into(),
            observation,
        };
        let cancel = Cancel::new();
        assert_eq!(
            error_code(
                &verify_search_hits(&reader, root, std::slice::from_ref(&hit), &cancel)
                    .unwrap_err()
            ),
            ErrorCode::PlanDrift
        );
        let requests = reader.calls.lock().unwrap().len();
        cancel.cancel();
        assert_eq!(
            error_code(&verify_search_hits(&reader, root, &[hit], &cancel).unwrap_err()),
            ErrorCode::Interrupted
        );
        assert_eq!(reader.calls.lock().unwrap().len(), requests);
    }

    #[test]
    fn trefferpruefung_verwirft_geaenderte_und_ausserhalb_liegende_dateien() {
        let tree = tempfile::tempdir().unwrap();
        let root = tree.path().canonicalize().unwrap();
        let path = root.join("treffer.txt");
        std::fs::write(&path, "vorher").unwrap();
        let vfs = LocalVfs::new();
        let reader = VfsNameSearchReader(&vfs);
        let mut selected = NameSearchSelection {
            parent: root.clone(),
            name: "treffer.txt".into(),
            observation: NameSearchObservation::from_entry(&vfs.stat(&path).unwrap(), true, None),
        };
        verify_search_hits(
            &reader,
            &root,
            std::slice::from_ref(&selected),
            &Cancel::new(),
        )
        .unwrap();
        std::fs::write(&path, "nachher").unwrap();
        let stale = verify_search_hits(
            &reader,
            &root,
            std::slice::from_ref(&selected),
            &Cancel::new(),
        )
        .unwrap_err();
        assert_eq!(error_code(&stale), ErrorCode::PlanDrift);
        selected.parent = root.join("..");
        let outside = verify_search_hits(
            &reader,
            &root,
            std::slice::from_ref(&selected),
            &Cancel::new(),
        )
        .unwrap_err();
        assert_eq!(error_code(&outside), ErrorCode::InvalidInput);
    }

    #[test]
    fn unicode_normalisierung_findet_den_unveraenderten_originalnamen() {
        let tree = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tree.path()).unwrap();
        std::fs::write(root.join("Cafe\u{301}.txt"), b"Inhalt").unwrap();
        let original = std::fs::read_dir(&root)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .file_name();
        for (query, case_sensitive) in [("Café", true), ("CAFÉ", false)] {
            let mut hits = Vec::new();
            search_names(
                &VfsNameSearchReader(&LocalVfs::new()),
                &root,
                &NameSearchOptions {
                    query: query.into(),
                    case_sensitive,
                    include_hidden: false,
                    ..Default::default()
                },
                NameSearchLimits::default(),
                &Cancel::new(),
                &mut |update| hits.extend(update.hits.clone()),
            )
            .unwrap();
            assert_eq!(hits.len(), 1, "Suchtext: {query}");
            assert_eq!(hits[0].name, original.to_str().unwrap());
            assert_eq!(hits[0].relative_path.as_os_str(), original);
        }
    }

    fn run(
        reader: &dyn NameSearchReader,
        root: &Path,
        query: &str,
        limits: NameSearchLimits,
        cancel: &Cancel,
    ) -> Vec<NameSearchUpdate> {
        let mut updates = Vec::new();
        search_names(
            reader,
            root,
            &NameSearchOptions {
                query: query.into(),
                case_sensitive: false,
                include_hidden: false,
                ..Default::default()
            },
            limits,
            cancel,
            &mut |update| updates.push(update.clone()),
        )
        .unwrap();
        updates
    }

    #[test]
    fn rekursiv_ohne_inhalte_oder_symlink_verfolgung() {
        let tree = tempfile::tempdir().unwrap();
        std::fs::create_dir(tree.path().join("Ordner")).unwrap();
        std::fs::write(tree.path().join("Ordner/TREFFER.txt"), "nicht durchsuchen").unwrap();
        std::fs::create_dir(tree.path().join(".versteckt")).unwrap();
        std::fs::write(tree.path().join(".versteckt/treffer.txt"), "").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tree.path(), tree.path().join("treffer-link")).unwrap();
        let updates = run(
            &VfsNameSearchReader(&LocalVfs::new()),
            &tree.path().canonicalize().unwrap(),
            "treffer",
            NameSearchLimits::default(),
            &Cancel::new(),
        );
        let hits: Vec<_> = updates.iter().flat_map(|update| &update.hits).collect();
        assert!(hits
            .iter()
            .any(|hit| hit.relative_path == Path::new("Ordner/TREFFER.txt")));
        assert!(!hits
            .iter()
            .any(|hit| hit.relative_path.starts_with(".versteckt")));
        assert_eq!(updates.last().unwrap().stats.directories, 2);
        assert_eq!(updates.last().unwrap().status, NameSearchStatus::Complete);
    }

    struct FakeReader {
        calls: Mutex<Vec<PathBuf>>,
        cancel_after_read: bool,
        cancel: Cancel,
    }
    impl NameSearchReader for FakeReader {
        fn read_directory(&self, path: &Path, _: &Cancel) -> io::Result<NameSearchListing> {
            self.calls.lock().unwrap().push(path.to_path_buf());
            if self.cancel_after_read {
                self.cancel.cancel();
            }
            Err(coded_error(
                io::ErrorKind::PermissionDenied,
                ErrorCode::PermissionDenied,
                "Kein Zugriff",
            ))
        }
    }

    #[test]
    fn listingfehler_und_abbruch_sind_keine_vollstaendige_suche() {
        for should_cancel in [false, true] {
            let cancel = Cancel::new();
            let reader = FakeReader {
                calls: Mutex::new(Vec::new()),
                cancel_after_read: should_cancel,
                cancel: cancel.clone(),
            };
            let updates = run(
                &reader,
                Path::new("/root"),
                "x",
                NameSearchLimits::default(),
                &cancel,
            );
            assert_eq!(
                updates.last().unwrap().status,
                if should_cancel {
                    NameSearchStatus::Cancelled
                } else {
                    NameSearchStatus::Partial
                }
            );
            assert_eq!(updates.last().unwrap().stats.issues, 1);
        }
    }

    #[test]
    fn frueher_abbruch_verhindert_providerzugriff() {
        let cancel = Cancel::new();
        cancel.cancel();
        let reader = FakeReader {
            calls: Mutex::new(Vec::new()),
            cancel_after_read: false,
            cancel: cancel.clone(),
        };
        let updates = run(
            &reader,
            Path::new("/root"),
            "x",
            NameSearchLimits::default(),
            &cancel,
        );
        assert!(reader.calls.lock().unwrap().is_empty());
        assert_eq!(updates.last().unwrap().status, NameSearchStatus::Cancelled);
    }

    #[test]
    fn treffergrenze_bleibt_sichtbare_teilbilanz() {
        let tree = tempfile::tempdir().unwrap();
        for name in ["x1", "x2", "x3"] {
            std::fs::write(tree.path().join(name), "").unwrap();
        }
        let updates = run(
            &VfsNameSearchReader(&LocalVfs::new()),
            &tree.path().canonicalize().unwrap(),
            "x",
            NameSearchLimits {
                hits: 2,
                ..Default::default()
            },
            &Cancel::new(),
        );
        assert_eq!(updates.last().unwrap().status, NameSearchStatus::Limited);
        assert_eq!(updates.last().unwrap().stats.hits, 2);
        assert!(updates.last().unwrap().limit.is_some());
        assert_eq!(
            updates
                .iter()
                .map(|update| update.hits.len())
                .sum::<usize>(),
            2
        );
    }

    #[test]
    fn ungueltige_optionen_und_roots_starten_keine_anfrage() {
        let cancel = Cancel::new();
        let reader = FakeReader {
            calls: Mutex::new(Vec::new()),
            cancel_after_read: false,
            cancel: cancel.clone(),
        };
        for (root, query) in [("/root", " "), ("/root/../outside", "x"), ("relative", "x")] {
            assert!(search_names(
                &reader,
                Path::new(root),
                &NameSearchOptions {
                    query: query.into(),
                    case_sensitive: false,
                    include_hidden: false,
                    ..Default::default()
                },
                NameSearchLimits::default(),
                &cancel,
                &mut |_| {}
            )
            .is_err());
        }
        assert!(reader.calls.lock().unwrap().is_empty());
    }
    struct ScriptedReader {
        entries: Vec<NameSearchListedEntry>,
        complete: bool,
        calls: Mutex<Vec<PathBuf>>,
    }
    impl NameSearchReader for ScriptedReader {
        fn read_directory(&self, path: &Path, _: &Cancel) -> io::Result<NameSearchListing> {
            self.calls.lock().unwrap().push(path.into());
            if path == Path::new("/root") {
                Ok(NameSearchListing {
                    entries: self.entries.clone(),
                    complete: self.complete,
                    omissions: vec![],
                })
            } else {
                Err(coded_error(
                    io::ErrorKind::PermissionDenied,
                    ErrorCode::PermissionDenied,
                    "Kein Zugriff",
                ))
            }
        }
    }
    fn listed(entry: Entry, safely_decoded: bool) -> NameSearchListedEntry {
        NameSearchListedEntry {
            entry,
            safely_decoded,
            size_known: true,
            provider_token: None,
        }
    }

    fn entry(name: &str, is_dir: bool) -> Entry {
        Entry {
            name: name.into(),
            is_dir,
            is_file: !is_dir,
            is_symlink: false,
            size: 0,
            mtime: None,
            created: None,
            owner: None,
            group: None,
            extension: None,
            mode: None,
            device: None,
            inode: None,
            inode_high: None,
            hard_links: None,
        }
    }
    #[test]
    fn unsichere_namen_und_listingluecken_bleiben_begrenzt_sichtbar() {
        let reader = ScriptedReader {
            entries: vec![
                listed(entry("../escape", true), true),
                listed(entry("nicht-dekodiert", true), false),
                listed(entry("sichtbar", true), true),
            ],
            complete: false,
            calls: Mutex::new(Vec::new()),
        };
        let updates = run(
            &reader,
            Path::new("/root"),
            "x",
            NameSearchLimits {
                issues: 1,
                ..Default::default()
            },
            &Cancel::new(),
        );
        assert_eq!(
            *reader.calls.lock().unwrap(),
            vec![PathBuf::from("/root"), PathBuf::from("/root/sichtbar")]
        );
        let terminal = updates.last().unwrap();
        assert_eq!(terminal.status, NameSearchStatus::Partial);
        assert_eq!(terminal.stats.issues, 4);
        assert_eq!(
            updates
                .iter()
                .map(|update| update.issues.len())
                .sum::<usize>(),
            1
        );
    }
    #[test]
    fn anfrage_stack_scan_und_pfadspeichergrenzen_sind_teilbilanzen() {
        for limits in [
            NameSearchLimits {
                directories: 1,
                ..Default::default()
            },
            NameSearchLimits {
                pending_directories: 1,
                ..Default::default()
            },
            NameSearchLimits {
                entries: 1,
                ..Default::default()
            },
            NameSearchLimits {
                path_bytes: 1,
                ..Default::default()
            },
        ] {
            let reader = ScriptedReader {
                entries: vec![
                    listed(entry("ordner1", true), true),
                    listed(entry("ordner2", true), true),
                ],
                complete: true,
                calls: Mutex::new(Vec::new()),
            };
            let updates = run(
                &reader,
                Path::new("/root"),
                "ordner",
                limits,
                &Cancel::new(),
            );
            assert_eq!(updates.last().unwrap().status, NameSearchStatus::Limited);
            assert!(updates.last().unwrap().limit.is_some());
        }
    }
    #[test]
    fn symlink_tausch_eines_geplanten_unterordners_wird_nicht_betreten() {
        #[cfg(unix)]
        {
            let tree = tempfile::tempdir().unwrap();
            let root = tree.path().canonicalize().unwrap();
            let outside = tempfile::tempdir().unwrap();
            std::fs::write(outside.path().join("treffer.txt"), "").unwrap();
            std::fs::create_dir(root.join("kind")).unwrap();
            struct SwapReader<'a> {
                root: &'a Path,
                outside: &'a Path,
            }
            impl NameSearchReader for SwapReader<'_> {
                fn read_directory(&self, path: &Path, _: &Cancel) -> io::Result<NameSearchListing> {
                    let listing = LocalVfs::new().list_complete(path)?;
                    if path == self.root {
                        std::fs::remove_dir(self.root.join("kind"))?;
                        std::os::unix::fs::symlink(self.outside, self.root.join("kind"))?;
                    }
                    Ok(listing.into())
                }
            }
            let updates = run(
                &SwapReader {
                    root: &root,
                    outside: outside.path(),
                },
                &root,
                "treffer",
                NameSearchLimits::default(),
                &Cancel::new(),
            );
            assert_eq!(updates.last().unwrap().status, NameSearchStatus::Partial);
            assert_eq!(updates.last().unwrap().stats.hits, 0);
        }
    }
    #[test]
    fn tiefe_begrenzt_auch_einen_zyklischen_providerbaum() {
        struct EndlessReader;
        impl NameSearchReader for EndlessReader {
            fn read_directory(&self, _: &Path, _: &Cancel) -> io::Result<NameSearchListing> {
                Ok(NameSearchListing {
                    entries: vec![listed(entry("kind", true), true)],
                    complete: true,
                    omissions: vec![],
                })
            }
        }
        let updates = run(
            &EndlessReader,
            Path::new("/root"),
            "x",
            NameSearchLimits {
                depth: 1,
                ..Default::default()
            },
            &Cancel::new(),
        );
        assert_eq!(updates.last().unwrap().status, NameSearchStatus::Limited);
        assert_eq!(updates.last().unwrap().stats.directories, 2);
    }
}
