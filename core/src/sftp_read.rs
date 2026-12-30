//! Interaktive Inhaltslesewege; ausdrücklich kein Sync-VFS.
//!
//! SFTP v3 kann den ersten OPEN nicht atomar unter einen Root binden. Wir halten
//! deshalb Sitzung und Datei-Handle, prüfen alle beobachtbaren Pfadbelege und lesen
//! Größe und Attribute nach dem Streaming. Ein unbemerkter Austausch mit identischen
//! Attributen zwischen diesen Requests bleibt das sichtbar erklärte Restrisiko.

use super::*;
use crate::error::{coded_error, ErrorCode};
use crate::i18n::tr;
use crate::vfs::PreviewRanges;
use crate::Cancel;
use russh_sftp::protocol::{OpenFlags, Packet};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

#[path = "sftp_tree.rs"]
mod tree;
use tree::DirectoryProof;

const READ_CHUNK: u32 = 64 * 1024;
pub const SFTP_CONTENT_READ_LIMITATION: &str = "SFTP-Inhalte · Best Effort: Hostkey, Sitzung, Pfadkomponenten, READDIR bis EOF, Datei-Handle, Größe und Attribute werden geprüft; BLAKE3 entsteht während des Transfers. SFTP v3 bindet OPENDIR und OPEN nicht atomar an den Pane-Root; ein unbemerkter Pfadtausch oder eine Änderung mit identischen Attributen bleibt möglich. Vollständiger Inhaltsreadback ist optional. Puffer und gleichzeitig offene Handles sind begrenzt, der vollständige Baumbeleg braucht Speicher proportional zum Bestand. Symlinks und nicht belegbare Inhalte werden sichtbar ausgelassen; keine Ersetzung oder Quellentfernung.";

pub fn sftp_content_read_limitation() -> &'static str {
    tr(SFTP_CONTENT_READ_LIMITATION, "SFTP content · Best effort: the host key, session, path components, READDIR through EOF, file handle, size and attributes are verified. BLAKE3 is calculated during the transfer. SFTP v3 does not atomically bind OPENDIR and OPEN to the pane root, so a path could be swapped or changed without detection if its attributes remain identical. Full content readback is optional. Buffers and concurrently open handles are limited. Memory for the complete tree proof scales with the number of entries. Symbolic links and unverifiable content are reported and skipped. No replacement or source removal.")
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub(super) struct Attributes {
    size: Option<u64>,
    mtime: Option<u32>,
    permissions: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
}
impl From<&FileAttributes> for Attributes {
    fn from(value: &FileAttributes) -> Self {
        Self {
            size: value.size,
            mtime: value.mtime,
            permissions: value.permissions,
            uid: value.uid,
            gid: value.gid,
        }
    }
}

impl Attributes {
    fn agrees_with(&self, fresh: &Self) -> bool {
        self.size.is_none_or(|value| Some(value) == fresh.size)
            && self.mtime.is_none_or(|value| Some(value) == fresh.mtime)
            && self
                .permissions
                .is_none_or(|value| Some(value) == fresh.permissions)
            && self.uid.is_none_or(|value| Some(value) == fresh.uid)
            && self.gid.is_none_or(|value| Some(value) == fresh.gid)
    }
}

#[derive(Clone)]
struct FileProof {
    path: PathBuf,
    remote: String,
    chain: Vec<(String, Attributes)>,
    attributes: Attributes,
    entry: Entry,
}

/// Der Typ ist privat und besitzt weder Root-Identitäten noch vollständige
/// Verzeichnislisten. Selbst eine versehentliche Weitergabe an den Planner kann
/// deshalb keine strikten Sync-/Mirrorbelege oder Schreibrechte erzeugen.
#[derive(Clone)]
struct InteractiveFiles {
    provider: Arc<SftpVfs>,
    identity: SftpServerIdentity,
    generation: u64,
    files: Arc<BTreeMap<String, FileProof>>,
    directories: Arc<BTreeMap<String, DirectoryProof>>,
    omitted_selections: Arc<BTreeMap<String, FileProof>>,
    omission_directories: Arc<Vec<String>>,
    tree: Option<crate::vfs::InteractiveSourceTree>,
    cancel: Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadPurpose {
    Contents,
    Metadata,
}

impl ReadPurpose {
    fn unsupported_message(self, language: crate::i18n::UiLang) -> &'static str {
        use crate::i18n::UiLang;
        match (self, language) {
            (Self::Contents, UiLang::De) => "SFTP-Inhalt benötigt eine reguläre Datei mit Typ, Größe und Änderungszeit oder einen belegten echten Ordner; Symlinks und Spezialdateien werden nicht übertragen",
            (Self::Metadata, UiLang::De) => "SFTP-Größenbeobachtung benötigt belegten Dateityp und Dateigröße; Symlinks, Spezialdateien und nicht belegbare Größen werden ausgelassen",
            (Self::Contents, UiLang::En) => "SFTP requires a regular file with known type, size and modification time or a verified directory. Symbolic links and special files are skipped.",
            (Self::Metadata, UiLang::En) => "SFTP size calculation requires a verified file type and size. Symbolic links, special files and unverifiable sizes are skipped.",
        }
    }
}

const UNREPRESENTABLE_WINDOWS_NAME: &str =
    "Der SFTP-Name ist im lokalen Windows-Dateisystem nicht darstellbar";

pub(crate) fn display_tree_omission<'a>(path: &str, reason: &'a str) -> &'a str {
    use crate::i18n::UiLang;
    if reason == UNREPRESENTABLE_WINDOWS_NAME {
        return "The SFTP name cannot be represented in the local Windows file system";
    }
    let message = reason
        .strip_prefix("SFTP-Baum ")
        .and_then(|s| s.strip_prefix(path))
        .and_then(|s| s.strip_prefix(": "));
    for purpose in [ReadPurpose::Contents, ReadPurpose::Metadata] {
        if message == Some(purpose.unsupported_message(UiLang::De)) {
            return purpose.unsupported_message(UiLang::En);
        }
    }
    reason
}

pub(super) struct MetadataTreeSummary {
    pub bytes: u64,
    pub files: u64,
    pub directories: u64,
    pub omitted: Vec<crate::vfs::SourceReadOmission>,
}

impl SftpVfs {
    pub(crate) fn interactive_files(
        self: &Arc<Self>,
        root: &Path,
        items: &[PathBuf],
        cancel: &Cancel,
    ) -> io::Result<Arc<dyn Vfs>> {
        let (mut context, summary) =
            self.prepare_interactive_context(root, items, cancel, ReadPurpose::Contents)?;
        context.tree = summary
            .map(tree::TreeSummary::into_interactive)
            .transpose()?;
        Ok(Arc::new(context))
    }

    // Metadaten ohne Änderungszeit reichen nicht als Inhaltsbeleg. Dieser Kontext
    // bleibt deshalb privat und darf niemals als VFS-Kopierquelle herausgehen.
    pub(super) fn interactive_metadata_summary(
        self: &Arc<Self>,
        root: &Path,
        path: &Path,
        cancel: &Cancel,
    ) -> io::Result<MetadataTreeSummary> {
        let (context, summary) = self.prepare_interactive_context(
            root,
            &[path.to_path_buf()],
            cancel,
            ReadPurpose::Metadata,
        )?;
        if !context
            .directories
            .contains_key(path.to_str().unwrap_or_default())
        {
            return Err(coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Ordnergröße benötigt einen echten Ordner",
                    "Size calculation requires a real directory",
                ),
            ));
        }
        let entry = context.stat(path)?;
        if !entry.is_dir || entry.is_symlink {
            return Err(coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Ordnergröße benötigt einen echten Ordner",
                    "Size calculation requires a real directory",
                ),
            ));
        }
        let summary = summary.ok_or_else(|| {
            invalid(tr(
                "SFTP-Ordnerbeleg fehlt",
                "SFTP directory proof is missing",
            ))
        })?;
        context.check_session()?;
        Ok(MetadataTreeSummary {
            bytes: summary.bytes,
            files: summary.files,
            directories: summary.directories,
            omitted: summary.omitted,
        })
    }

    fn prepare_interactive_context(
        self: &Arc<Self>,
        root: &Path,
        items: &[PathBuf],
        cancel: &Cancel,
        purpose: ReadPurpose,
    ) -> io::Result<(InteractiveFiles, Option<tree::TreeSummary>)> {
        validate_interactive_content_selection(root, items)?;
        let root_components = virtual_components(root)?;
        check_cancel(cancel)?;
        // Ausschließlich ein neuer Leseversuch darf eine verlorene Sitzung neu
        // aufbauen. Ein bereits teilweise lokal schreibender Versuch wird niemals
        // wiederholt. Gleichzeitige neue Leser lösen höchstens einen Reconnect aus.
        let reconnect = self.reconnect_lost_interactive_read();
        check_cancel(cancel)?;
        reconnect?;
        let state = lock(&self.state);
        let identity = state.connection.identity.clone();
        let generation = state.generation;
        let session = state.connection.sftp.clone();
        let raw = state.connection.read_session.clone();
        drop(state);
        let mut result = InteractiveFiles {
            provider: self.clone(),
            identity,
            generation,
            files: Arc::new(BTreeMap::new()),
            directories: Arc::new(BTreeMap::new()),
            omitted_selections: Arc::new(BTreeMap::new()),
            omission_directories: Arc::new(Vec::new()),
            tree: None,
            cancel: cancel.clone(),
        };
        let preparation_cancel = cancel.clone();
        let prepared = self.runtime.block_on(async {
            verify_sftp_directory_chain(
                &session,
                &result.identity.canonical_root,
                &root_components,
                Some(&preparation_cancel),
            )
            .await?;
            tree::prepare(
                &result,
                &session,
                &raw,
                root,
                items,
                &preparation_cancel,
                purpose,
            )
            .await
        });
        // Auch ein Ausfall vor dem ersten OPEN gehört zum gescheiterten Versuch.
        // Ein sekundärer CLOSE-Verlust wird am gehaltenen Kontext separat erfasst.
        let (files, directories, omitted_selections, tree) = result.record_failure(prepared)?;
        // Nur bereits betretene Eltern mit tatsächlichen Auslassungen beobachten.
        // Direkte ausgelassene Auswahlordner bleiben außerhalb der Verzeichnis-
        // map: Ihre Teilbäume dürfen auch bei späteren Prüfungen nicht betreten werden.
        result.omission_directories = Arc::new(
            tree.as_ref()
                .into_iter()
                .flat_map(|summary| &summary.omitted)
                .filter_map(|omission| virtual_parent_name(Path::new(&omission.path)))
                .filter_map(|(parent, _)| parent.to_str())
                .filter(|parent| directories.contains_key(*parent))
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .map(str::to_owned)
                .collect(),
        );
        result.files = Arc::new(files);
        result.directories = Arc::new(directories);
        result.omitted_selections = Arc::new(omitted_selections);
        result.check_session()?;
        Ok((result, tree))
    }
}

pub fn validate_interactive_content_selection(root: &Path, items: &[PathBuf]) -> io::Result<()> {
    validate_content_path(root)?;
    if !crate::path::is_remote_absolute(root) || items.is_empty() {
        return Err(invalid(
            tr("SFTP-Inhaltsauswahl benötigt einen absoluten Pane-Root und mindestens einen direkten Eintrag", "The SFTP content selection requires an absolute pane root and at least one direct entry"),
        ));
    }
    let mut seen = std::collections::BTreeSet::new();
    for path in items {
        validate_content_path(path)?;
        if !crate::path::is_remote_absolute(path)
            || virtual_parent_name(path).is_none_or(|(parent, name)| {
                matches!(name, "." | "..") || parent.as_os_str() != root.as_os_str()
            })
            || !seen.insert(path.as_os_str())
        {
            return Err(invalid(tr(
                "SFTP-Inhalte benötigen eindeutige direkte Einträge des gewählten Pane-Roots",
                "SFTP content reads require unique direct entries of the selected pane root",
            )));
        }
    }
    Ok(())
}

fn validate_content_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().len() > 4096 {
        return Err(invalid(tr(
            "SFTP-Inhaltspfad überschreitet 4096 Bytes",
            "The SFTP content path exceeds 4096 bytes",
        )));
    }
    virtual_components(path)?;
    Ok(())
}

async fn capture_file(
    session: &SftpSession,
    canonical_root: &str,
    path: &Path,
    cancel: &Cancel,
) -> io::Result<FileProof> {
    capture_node(session, canonical_root, path, cancel, false).await
}

async fn capture_node(
    session: &SftpSession,
    canonical_root: &str,
    path: &Path,
    cancel: &Cancel,
    allow_directory: bool,
) -> io::Result<FileProof> {
    capture_node_for(
        session,
        canonical_root,
        path,
        cancel,
        allow_directory,
        ReadPurpose::Contents,
        crate::i18n::active_language(),
    )
    .await
}

async fn capture_node_for(
    session: &SftpSession,
    canonical_root: &str,
    path: &Path,
    cancel: &Cancel,
    allow_directory: bool,
    purpose: ReadPurpose,
    message_language: crate::i18n::UiLang,
) -> io::Result<FileProof> {
    let components = virtual_components(path)?;
    let (name, parents) = components
        .split_last()
        .ok_or_else(|| invalid(tr("SFTP-Dateiname fehlt", "The SFTP file name is missing")))?;
    let parent =
        verify_sftp_directory_chain(session, canonical_root, parents, Some(cancel)).await?;
    let mut chain = Vec::new();
    let mut current = canonical_root.to_owned();
    chain.push((
        current.clone(),
        Attributes::from(
            &session
                .symlink_metadata(current.clone())
                .await
                .map_err(sftp_error)?,
        ),
    ));
    check_cancel(cancel)?;
    for component in parents {
        check_cancel(cancel)?;
        current = append_sftp_component(&current, component);
        chain.push((
            current.clone(),
            Attributes::from(
                &session
                    .symlink_metadata(current.clone())
                    .await
                    .map_err(sftp_error)?,
            ),
        ));
    }
    check_cancel(cancel)?;
    let remote = append_sftp_component(&parent, name);
    let attrs = session
        .symlink_metadata(remote.clone())
        .await
        .map_err(sftp_error)?;
    check_cancel(cancel)?;
    if !(attrs.is_regular() || (allow_directory && attrs.is_dir()))
        || attrs.is_symlink()
        || attrs.permissions.is_none()
        || (attrs.is_regular()
            && (attrs.size.is_none()
                || (purpose == ReadPurpose::Contents && attrs.mtime.is_none())))
    {
        let message = purpose.unsupported_message(message_language);
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            message,
        ));
    }
    if session
        .canonicalize(remote.clone())
        .await
        .map_err(sftp_error)?
        != remote
    {
        return Err(drift(tr(
            "SFTP-Dateipfad wechselte seine REALPATH-Bindung",
            "The SFTP file path's REALPATH binding changed",
        )));
    }
    check_cancel(cancel)?;
    let mut entry = entry_from_attributes((*name).to_owned(), &attrs)?;
    // Darstellbare Rechte gehören zur Quelle; private Snapshots bestimmen ihren
    // eigenen Modus unabhängig davon. Set-ID- und Sticky-Bits werden nicht erfunden.
    entry.mode = attrs.permissions.map(|mode| mode & 0o777);
    Ok(FileProof {
        path: path.to_path_buf(),
        remote,
        chain,
        attributes: Attributes::from(&attrs),
        entry,
    })
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    check_sftp_cancel(Some(cancel))
}

fn drift(message: &str) -> io::Error {
    coded_error(io::ErrorKind::InvalidData, ErrorCode::PlanDrift, message)
}
fn read_only<T>() -> io::Result<T> {
    Err(io::Error::new(io::ErrorKind::Unsupported, tr("Die begrenzte SFTP-Inhaltsklasse ist ausschließlich eine additive Lesequelle; strikte Listings und Remote-Mutationen bleiben gesperrt", "This limited SFTP content mode supports only additive reads. Strict listings and remote changes remain blocked")))
}

impl InteractiveFiles {
    fn record_failure<T>(&self, result: io::Result<T>) -> io::Result<T> {
        self.provider
            .record_interactive_read_failure(self.generation, result)
    }

    fn proof(&self, path: &Path) -> io::Result<&FileProof> {
        check_cancel(&self.cancel)?;
        self.files
            .get(path.to_str().unwrap_or_default())
            .ok_or_else(|| {
                invalid(tr(
                    "Pfad gehört nicht zur gehaltenen SFTP-Inhaltsauswahl",
                    "The path is outside the bound SFTP content selection",
                ))
            })
    }
    fn check_session(&self) -> io::Result<()> {
        check_cancel(&self.cancel)?;
        let state = lock(&self.provider.state);
        if state.generation != self.generation || state.connection.identity != self.identity {
            return Err(drift(tr(
                "SFTP-Sitzung oder Serveridentität änderte sich; Inhalt frisch vorbereiten",
                "The SFTP session or server identity changed. Prepare the content again",
            )));
        }
        Ok(())
    }
    async fn verify_omissions(&self, session: &SftpSession) -> io::Result<()> {
        self.check_session()?;
        for proof in self.omitted_selections.values() {
            check_cancel(&self.cancel)?;
            let fresh = capture_node(
                session,
                &self.identity.canonical_root,
                &proof.path,
                &self.cancel,
                true,
            )
            .await?;
            if fresh.chain != proof.chain
                || fresh.attributes != proof.attributes
                || fresh.remote != proof.remote
            {
                return Err(drift(tr(
                    "Ausgelassene direkte SFTP-Auswahl änderte ihren Pfad- oder Attributbeleg",
                    "An omitted direct SFTP selection changed its path or attribute proof",
                )));
            }
        }
        if !self.omission_directories.is_empty() {
            let raw = lock(&self.provider.state).connection.read_session.clone();
            for path in self.omission_directories.iter() {
                check_cancel(&self.cancel)?;
                // Kindattribute können sich ohne Änderung der Elternattribute
                // ändern. Deshalb den gespeicherten vollständigen READDIR-Beleg
                // an den Datei-Grenzen prüfen, nicht für jeden gelesenen Block.
                tree::verify_directory(self, &self.directories[path], session, &raw).await?;
            }
        }
        self.check_session()
    }
    fn verify_omissions_now(&self) -> io::Result<()> {
        if self.omitted_selections.is_empty() && self.omission_directories.is_empty() {
            return self.check_session();
        }
        let session = lock(&self.provider.state).connection.sftp.clone();
        self.record_failure(
            self.provider
                .runtime
                .block_on(self.verify_omissions(&session)),
        )
    }
    async fn verify(&self, proof: &FileProof, session: &SftpSession) -> io::Result<()> {
        self.verify_omissions(session).await?;
        let fresh = capture_file(
            session,
            &self.identity.canonical_root,
            &proof.path,
            &self.cancel,
        )
        .await?;
        if fresh.chain != proof.chain
            || fresh.attributes != proof.attributes
            || fresh.remote != proof.remote
        {
            return Err(drift(tr("SFTP-Root, Elternordner oder Dateiattribute änderten sich während des Inhaltslesens", "The SFTP root, parent directory or file attributes changed while reading the content")));
        }
        self.check_session()
    }
}

struct ContentReader {
    files: Arc<InteractiveFiles>,
    proof: FileProof,
    session: Arc<SftpSession>,
    raw: Arc<RawSftpSession>,
    handle: String,
    offset: u64,
    verified: bool,
    failed: bool,
    close_in_background: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SftpFileVersion {
    pub(crate) size: u64,
    pub(crate) mtime: Option<i64>,
    pub(crate) sha256: [u8; 32],
}

pub(crate) struct BoundSftpResume(ContentReader);

impl BoundSftpResume {
    pub(crate) fn open_at(mut self, offset: u64) -> io::Result<Box<dyn Read + Send>> {
        if offset > self.0.proof.entry.size {
            return Err(drift(tr(
                "SFTP-Startposition liegt hinter der gebundenen Datei.",
                "The SFTP start offset is past the end of the bound file.",
            )));
        }
        self.0.offset = offset;
        Ok(Box::new(self.0))
    }
}

impl SftpVfs {
    pub(crate) fn bind_resume_file(
        self: &Arc<Self>,
        path: &Path,
        cancel: &Cancel,
    ) -> io::Result<(SftpFileVersion, BoundSftpResume)> {
        let (root, _) = virtual_parent_name(path).ok_or_else(|| {
            invalid(tr(
                "SFTP-Quellordner fehlt",
                "The SFTP source directory is missing",
            ))
        })?;
        let (context, _) = self.prepare_interactive_context(
            root,
            &[path.to_path_buf()],
            cancel,
            ReadPurpose::Contents,
        )?;
        let reader = context.open_bound_reader(path)?;
        let sha256 = context.record_failure(self.runtime.block_on(reader.sha256()))?;
        context.record_failure(self.runtime.block_on(reader.finish()))?;
        let version = SftpFileVersion {
            size: reader.proof.entry.size,
            mtime: reader.proof.entry.mtime,
            sha256,
        };
        Ok((version, BoundSftpResume(reader)))
    }
}

fn parse_check_file_sha256(reply: &[u8]) -> io::Result<[u8; 32]> {
    const ALGORITHM: &[u8] = b"\0\0\0\x06sha256";
    const MARKER: &[u8] = b"\0\0\0\x0acheck-file";
    let reply = reply.strip_prefix(MARKER).unwrap_or(reply);
    reply
        .strip_prefix(ALGORITHM)
        .and_then(|digest| digest.try_into().ok())
        .ok_or_else(|| {
            drift(tr(
                "SFTP-Server lieferte keinen vollständigen SHA-256-Dateibeleg.",
                "The SFTP server did not return a complete SHA-256 file proof.",
            ))
        })
}

#[cfg(test)]
#[test]
fn check_file_sha256_requires_one_complete_digest() {
    let mut actual = b"\0\0\0\x06sha256".to_vec();
    actual.extend_from_slice(&[0x4b; 32]);
    assert_eq!(parse_check_file_sha256(&actual).unwrap(), [0x4b; 32]);
    let mut with_marker = b"\0\0\0\x0acheck-file".to_vec();
    with_marker.extend_from_slice(&actual);
    assert_eq!(parse_check_file_sha256(&with_marker).unwrap(), [0x4b; 32]);
    assert!(parse_check_file_sha256(&actual[..actual.len() - 1]).is_err());
    actual[8] = b'1';
    assert!(parse_check_file_sha256(&actual).is_err());
}

pub(crate) fn ensure_resume_profile_current(
    queue: &Path,
    bindings: &[crate::RemoteProfileBinding],
    config: &SftpConnectionConfig,
) -> io::Result<()> {
    crate::connections::ensure_bound_profile_current(
        queue,
        bindings,
        crate::RemoteProfileProtocol::Sftp,
        "SFTP",
        crate::load_sftp_profiles_versioned,
        |profile| &profile.connection == config,
    )
}

impl ContentReader {
    async fn sha256(&self) -> io::Result<[u8; 32]> {
        check_cancel(&self.files.cancel)?;
        // Offset, Länge und Blockgröße 0 fordern genau einen Hash bis EOF an.
        // ProFTPD antwortet auch bei SFTP v3 ohne Erweiterungsanzeige im VERSION-Paket.
        let mut data = Vec::with_capacity(self.handle.len() + 34);
        data.extend_from_slice(&(self.handle.len() as u32).to_be_bytes());
        data.extend_from_slice(self.handle.as_bytes());
        data.extend_from_slice(b"\0\0\0\x06sha256");
        data.extend_from_slice(&[0; 20]);
        match self.raw.extended("check-file-handle", data).await.map_err(sftp_error)? {
            Packet::ExtendedReply(reply) => parse_check_file_sha256(&reply.data),
            Packet::Status(status) if status.status_code == StatusCode::OpUnsupported => {
                Err(io::Error::new(io::ErrorKind::Unsupported,
                    tr("SFTP-Server liefert keinen SHA-256-Beleg für offene Dateien. Regulär kopieren bleibt verfügbar.", "The SFTP server does not provide SHA-256 proofs for open files. Regular copying is still available.")))
            }
            _ => Err(drift(tr("SFTP-Server konnte den vollständigen SHA-256-Dateibeleg nicht liefern. Regulär kopieren bleibt verfügbar.", "The SFTP server could not provide the complete SHA-256 file proof. Regular copying is still available."))),
        }
    }
    async fn verify_handle(&self, handle: &str) -> io::Result<()> {
        let attrs = self.raw.fstat(handle).await.map_err(sftp_error)?.attrs;
        if Attributes::from(&attrs) != self.proof.attributes {
            return Err(drift(tr(
                "SFTP-Datei-Handle stimmt nicht mit den gebundenen Attributen überein",
                "The SFTP file handle does not match the bound attributes",
            )));
        }
        Ok(())
    }
    async fn read_at(&self, handle: &str, offset: u64, length: u32) -> io::Result<Vec<u8>> {
        check_cancel(&self.files.cancel)?;
        match self.raw.read(handle, offset, length).await {
            Ok(data) if !data.data.is_empty() && data.data.len() <= length as usize => {
                Ok(data.data)
            }
            Ok(_) => Err(drift(tr(
                "SFTP-READ lieferte eine leere oder zu große Datenantwort",
                "SFTP READ returned an empty or oversized data response",
            ))),
            Err(russh_sftp::client::error::Error::Status(status))
                if status.status_code == StatusCode::Eof =>
            {
                Ok(Vec::new())
            }
            Err(russh_sftp::client::error::Error::Status(status))
                if status.status_code == StatusCode::OpUnsupported =>
            {
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    tr(
                        "SFTP-Server unterstützt den angeforderten Lesezugriff nicht.",
                        "The SFTP server does not support the requested read.",
                    ),
                ))
            }
            Err(error) => Err(sftp_error(error)),
        }
    }
    async fn finish(&self) -> io::Result<()> {
        self.files.verify(&self.proof, &self.session).await?;
        self.verify_handle(&self.handle).await?;
        self.files.check_session()
    }
}
impl Read for ContentReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        if self.failed {
            return Err(drift(tr(
                "SFTP-Inhaltsstrom ist nach einem Fehler nicht wiederverwendbar",
                "The SFTP content stream cannot be reused after an error",
            )));
        }
        if self.verified {
            return Ok(0);
        }
        let result = (|| {
            self.files.check_session()?;
            let remaining = self.proof.entry.size.saturating_sub(self.offset);
            let length = (buffer.len() as u64)
                .min(u64::from(READ_CHUNK))
                .min(remaining.saturating_add(1)) as u32;
            let data = self.files.provider.runtime.block_on(self.read_at(
                &self.handle,
                self.offset,
                length,
            ))?;
            if data.is_empty() {
                if self.offset != self.proof.entry.size {
                    return Err(drift(tr(
                        "SFTP-Inhalt wurde vor der erwarteten Größe abgeschnitten",
                        "The SFTP content ended before reaching the expected size",
                    )));
                }
                self.files.provider.runtime.block_on(self.finish())?;
                let handle = std::mem::take(&mut self.handle);
                self.files
                    .provider
                    .runtime
                    .block_on(self.raw.close(handle))
                    .map_err(sftp_error)?;
                self.verified = true;
                return Ok(0);
            }
            if self.offset + data.len() as u64 > self.proof.entry.size {
                return Err(drift(tr(
                    "SFTP-Inhalt überschreitet die gebundene Größe",
                    "The SFTP content exceeds the bound size",
                )));
            }
            buffer[..data.len()].copy_from_slice(&data);
            self.offset += data.len() as u64;
            Ok(data.len())
        })();
        let result = self.files.record_failure(result);
        if result.is_err() {
            self.failed = true;
        }
        result
    }
}
impl Drop for ContentReader {
    fn drop(&mut self) {
        if !self.handle.is_empty() {
            let handle = std::mem::take(&mut self.handle);
            if self.close_in_background {
                // Das Schließen der Vorschau darf keinen GUI-Thread auf eine
                // Netzwerkantwort warten lassen. Die Sitzung verarbeitet CLOSE
                // unabhängig vom letzten Besitzer der Vorschau.
                let raw = self.raw.clone();
                drop(self.files.provider.runtime.spawn(async move {
                    let _ = raw.close(handle).await;
                }));
                return;
            }
            let result = self
                .files
                .provider
                .runtime
                .block_on(self.raw.close(handle))
                .map_err(sftp_error);
            let _ = self.files.record_failure(result);
        }
    }
}

#[derive(Clone)]
struct SftpPreviewRanges {
    reader: Arc<ContentReader>,
    cancel: Cancel,
    drifted: Arc<AtomicBool>,
}

impl SftpPreviewRanges {
    fn check(&self) -> io::Result<()> {
        if self.cancel.is_cancelled() {
            return Err(preview_cancelled());
        }
        if self.drifted.load(Ordering::Acquire) {
            return Err(drift(tr(
                "Die SFTP-Datei hat sich während der Vorschau geändert.",
                "The SFTP file changed during preview.",
            )));
        }
        self.reader
            .files
            .check_session()
            .map_err(preview_read_error)
    }

    fn verify(&self) -> io::Result<()> {
        self.check()?;
        let reader = &self.reader;
        self.record(
            reader
                .files
                .record_failure(reader.files.provider.runtime.block_on(reader.finish()))
                .map_err(preview_read_error),
        )?;
        self.check()
    }

    fn record<T>(&self, result: io::Result<T>) -> io::Result<T> {
        if result.as_ref().is_err_and(|error| {
            matches!(
                crate::error_code(error),
                ErrorCode::PlanDrift | ErrorCode::NotFound
            )
        }) {
            self.drifted.store(true, Ordering::Release);
        }
        result
    }
}

impl PreviewRanges for SftpPreviewRanges {
    fn open(&self, offset: u64, length: u64) -> io::Result<Box<dyn Read + Send>> {
        let end = offset
            .checked_add(length)
            .filter(|&end| length > 0 && end <= self.reader.proof.entry.size)
            .ok_or_else(|| {
                invalid(tr(
                    "SFTP-Vorschauabschnitt liegt außerhalb der Datei.",
                    "The SFTP preview range is outside the file.",
                ))
            })?;
        self.verify()?;
        Ok(Box::new(SftpPreviewRange {
            file: self.clone(),
            offset,
            end,
            next_check: offset,
            failed: false,
        }))
    }
}

struct SftpPreviewRange {
    file: SftpPreviewRanges,
    offset: u64,
    end: u64,
    next_check: u64,
    failed: bool,
}

fn preview_cancelled() -> io::Error {
    // Read::read_exact und read_to_end wiederholen Interrupted automatisch.
    coded_error(
        io::ErrorKind::Other,
        ErrorCode::Interrupted,
        tr("SFTP-Vorschau abgebrochen.", "SFTP preview canceled."),
    )
}

fn preview_read_error(error: io::Error) -> io::Error {
    if crate::error_code(&error) == ErrorCode::Interrupted {
        preview_cancelled()
    } else {
        error
    }
}

impl Read for SftpPreviewRange {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(drift(tr(
                "Der SFTP-Vorschauabschnitt ist nach einem Fehler beendet.",
                "The SFTP preview range ended after an error.",
            )));
        }
        if buffer.is_empty() || self.offset == self.end {
            return Ok(0);
        }
        let result = (|| {
            self.file.check()?;
            let reader = &self.file.reader;
            let length = (self.end - self.offset)
                .min(buffer.len() as u64)
                .min(u64::from(READ_CHUNK)) as u32;
            let runtime = &reader.files.provider.runtime;
            // Jedes READ trägt seine eigene Byteposition. Gleichzeitige Bereiche
            // teilen nur den geprüften Handle, keinen veränderlichen Dateizeiger.
            let data = reader
                .files
                .record_failure(runtime.block_on(reader.read_at(
                    &reader.handle,
                    self.offset,
                    length,
                )))?;
            if data.is_empty() {
                return Err(drift(tr(
                    "SFTP-Vorschau erreichte vorzeitig das Dateiende.",
                    "The SFTP preview reached the end of the file early.",
                )));
            }
            let next_offset = self.offset + data.len() as u64;
            if next_offset == self.end {
                self.file.verify()?;
            } else if next_offset >= self.next_check {
                // FSTAT beim ersten Block und danach regelmäßig. Die
                // Bereichsgrenzen prüfen den Pfad, der Stream nutzt den Handle.
                reader
                    .files
                    .record_failure(runtime.block_on(reader.verify_handle(&reader.handle)))?;
                self.next_check = next_offset.saturating_add(1024 * 1024);
            }
            self.file.check()?;
            buffer[..data.len()].copy_from_slice(&data);
            self.offset = next_offset;
            Ok(data.len())
        })()
        .map_err(preview_read_error);
        self.failed = result.is_err();
        self.file.record(result)
    }
}

impl InteractiveFiles {
    fn open_bound_reader(&self, path: &Path) -> io::Result<ContentReader> {
        let proof = self.proof(path)?.clone();
        self.check_session()?;
        let (session, raw) = {
            let state = lock(&self.provider.state);
            (
                state.connection.sftp.clone(),
                state.connection.read_session.clone(),
            )
        };
        self.record_failure(
            self.provider
                .runtime
                .block_on(self.verify(&proof, &session)),
        )?;
        let opened = self
            .provider
            .runtime
            .block_on(raw.open(&proof.remote, OpenFlags::READ, FileAttributes::empty()))
            .map_err(sftp_error);
        let handle = self.record_failure(opened)?.handle;
        let reader = ContentReader {
            files: Arc::new(self.clone()),
            proof,
            session,
            raw,
            handle,
            offset: 0,
            verified: false,
            failed: false,
            close_in_background: false,
        };
        self.record_failure(
            self.provider
                .runtime
                .block_on(reader.verify_handle(&reader.handle)),
        )?;
        self.record_failure(
            self.provider
                .runtime
                .block_on(self.verify(&reader.proof, &reader.session)),
        )?;
        Ok(reader)
    }
}

impl Vfs for InteractiveFiles {
    fn preview_ranges(
        self: Arc<Self>,
        path: &Path,
        expected: &Entry,
        cancel: &Cancel,
    ) -> io::Result<Arc<dyn PreviewRanges>> {
        if cancel.is_cancelled() {
            return Err(preview_cancelled());
        }
        let entry = &self.proof(path)?.entry;
        if !expected.is_file
            || expected.is_symlink
            || expected.name != entry.name
            || expected.size != entry.size
            || expected.mtime != entry.mtime
        {
            return Err(drift(tr(
                "Die gewählte SFTP-Datei hat sich vor der Vorschau geändert.",
                "The selected SFTP file changed before preview.",
            )));
        }
        let mut reader = self.open_bound_reader(path).map_err(preview_read_error)?;
        reader.close_in_background = true;
        let reader = Arc::new(reader);
        let ranges = SftpPreviewRanges {
            reader: reader.clone(),
            cancel: cancel.clone(),
            drifted: Arc::new(AtomicBool::new(false)),
        };
        ranges.check()?;
        // READ am belegten Dateiende muss EOF liefern. So wird ein Server
        // erkannt, der die Byteposition ignoriert und vom Anfang liefert.
        let probe = self.record_failure(self.provider.runtime.block_on(reader.read_at(
            &reader.handle,
            entry.size,
            1,
        )))?;
        ranges.verify()?;
        if !probe.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Der SFTP-Server hat die geprüfte Byteposition ignoriert.",
                    "The SFTP server ignored the verified byte offset.",
                ),
            ));
        }
        Ok(Arc::new(ranges))
    }

    fn interactive_additive_only(&self) -> bool {
        true
    }
    fn supports_mode_write(&self) -> bool {
        false
    }
    fn supports_mtime_write(&self) -> bool {
        false
    }
    fn file_flush_guarantees_at(&self, _: &Path) -> io::Result<(bool, bool)> {
        Ok((false, false))
    }
    fn interactive_regular_file_source(&self, path: &Path) -> io::Result<Option<Entry>> {
        self.stat(path).map(|entry| entry.is_file.then_some(entry))
    }
    fn interactive_copy_children(
        &self,
        path: &Path,
    ) -> io::Result<Option<Vec<crate::vfs::ProofListEntry>>> {
        self.verify_omissions_now()?;
        let Some(proof) = self.directories.get(path.to_str().unwrap_or_default()) else {
            return Ok(None);
        };
        let (session, raw) = {
            let state = lock(&self.provider.state);
            (
                state.connection.sftp.clone(),
                state.connection.read_session.clone(),
            )
        };
        self.record_failure(
            self.provider
                .runtime
                .block_on(tree::verify_directory(self, proof, &session, &raw)),
        )?;
        Ok(Some(
            proof
                .children
                .iter()
                .map(|path| {
                    let entry = self
                        .files
                        .get(path)
                        .map(|file| &file.entry)
                        .or_else(|| self.directories.get(path).map(|dir| &dir.node.entry))
                        .expect("Tree preparation binds every transferable child")
                        .clone();
                    crate::vfs::ProofListEntry {
                        raw_name: entry.name.as_bytes().to_vec(),
                        entry,
                        safely_decoded: true,
                        provider_token: None,
                    }
                })
                .collect(),
        ))
    }
    fn interactive_source_tree(&self) -> io::Result<Option<crate::vfs::InteractiveSourceTree>> {
        self.verify_omissions_now()?;
        Ok(self.tree.clone())
    }
    fn list(&self, _: &Path) -> io::Result<Vec<Entry>> {
        read_only()
    }
    fn stat(&self, path: &Path) -> io::Result<Entry> {
        if let Some(directory) = self.directories.get(path.to_str().unwrap_or_default()) {
            self.verify_omissions_now()?;
            let session = lock(&self.provider.state).connection.sftp.clone();
            let fresh = self.record_failure(self.provider.runtime.block_on(capture_node(
                &session,
                &self.identity.canonical_root,
                path,
                &self.cancel,
                true,
            )))?;
            if fresh.attributes != directory.node.attributes || fresh.chain != directory.node.chain
            {
                return Err(drift(tr(
                    "SFTP-Ordner oder Elternattribute änderten sich seit der Baumvorbereitung",
                    "The SFTP directory or parent attributes changed after tree preparation",
                )));
            }
            self.check_session()?;
            return Ok(directory.node.entry.clone());
        }
        let proof = self.proof(path)?;
        let session = lock(&self.provider.state).connection.sftp.clone();
        self.record_failure(self.provider.runtime.block_on(self.verify(proof, &session)))?;
        Ok(proof.entry.clone())
    }
    fn exists(&self, path: &Path) -> bool {
        self.stat(path).is_ok()
    }
    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(self.open_bound_reader(path)?))
    }
    fn verify_transferred_source(&self, path: &Path, _: &blake3::Hash) -> io::Result<()> {
        if self.omitted_selections.is_empty() && self.omission_directories.is_empty() {
            return Ok(());
        }
        self.stat(path).map(|_| ())
    }
    fn create_dir_all(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn create_dir(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn open_write(&self, _: &Path) -> io::Result<Box<dyn Write + Send>> {
        read_only()
    }
    fn open_write_new(&self, _: &Path) -> io::Result<Box<dyn Write + Send>> {
        read_only()
    }
    fn sync_file(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn set_mtime(&self, _: &Path, _: i64) -> io::Result<()> {
        read_only()
    }
    fn set_mode(&self, _: &Path, _: u32) -> io::Result<()> {
        read_only()
    }
    fn remove_file(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn remove_dir_all(&self, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        read_only()
    }
    fn rename_noreplace(&self, _: &Path, _: &Path) -> io::Result<()> {
        read_only()
    }
}
