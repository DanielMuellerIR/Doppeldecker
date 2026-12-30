//! FTP und explizites FTPS mit vollständigem MLSD.
//!
//! Der Transport kann bewusst Klartext oder TLS (`AUTH TLS`, `PROT P`) verwenden.
//! Das sichtbare Profil benennt, ob die TLS-Identität öffentlich, extern oder nicht
//! geprüft wurde. Unabhängig davon bleiben UTF-8, vollständiges `MLSD` und alle
//! Schreibfähigkeiten an getrennte STOU-/Rename-/Readback-Proben gebunden; ein
//! gewöhnliches `STOR` darf nie als exklusives Create gelten.

#[cfg(test)]
#[path = "ftps_transport_tests.rs"]
mod transport_tests;

#[path = "ftps_read.rs"]
mod content_read;
pub(crate) use content_read::ftp_content_read_limitation;
#[path = "ftps_preview.rs"]
mod preview;
#[path = "ftps_resume.rs"]
pub(crate) mod resume;

use crate::i18n::{is_en, tr};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Component, Path};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::client::WebPkiServerVerifier;
use rustls::crypto::{verify_tls12_signature, verify_tls13_signature, WebPkiSupportedAlgorithms};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, RootCertStore, SignatureScheme};
use sha2::{Digest, Sha256};
use suppaftp::types::{FileType, Mode};
use suppaftp::{FtpError, RustlsConnector, RustlsFtpStream, Status};

use crate::error::{capability_probe_required, coded_error, ErrorCode};
use crate::metadata::{AclModel, Capability, MetadataCapabilities};
use crate::remote::{
    validate_host, FtpSecurityStatus, FtpTransportSecurity, FtpsCertificatePin,
    FtpsCertificatePolicy, FtpsConnectionConfig, FtpsRootIdentity, FtpsServerIdentity,
    RemoteCapabilities,
};
use crate::sftp::{SecretResolver, SecretString};
use crate::vfs::{entry_extension, CompleteDirectoryListing, Entry, ProofListEntry, Vfs};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_MLSD_BYTES: usize = 64 * 1024 * 1024;
const MAX_WELCOME_BYTES: usize = 64 * 1024;
const REQUIRED_MLST_FACTS: &str = "Type;Size;Modify;";

struct FtpsSession {
    stream: RustlsFtpStream,
    identity: FtpsServerIdentity,
    data_tls: Option<Arc<rustls::ClientConfig>>,
    rest_stream_supported: bool,
    resume_supported: bool,
    read_mlst_facts: Option<String>,
    mode_facts_selected: bool,
}

struct ProviderState {
    session: FtpsSession,
    generation: u64,
    capabilities: RemoteCapabilities,
    probe_revisions: [u64; 3],
    active_probes: BTreeMap<(usize, u64), ActiveProbe>,
    rename_contradictions: BTreeMap<(bool, String), u64>,
}

struct ActiveProbe {
    operation: Weak<FtpsOperation>,
    root: String,
    superseded: bool,
}

/// An einen kanonischen Server-Root gebundenes FTPS-Dateisystem. Virtuelle Pfade
/// beginnen immer bei `/`; `..`, Präfixe und NUL werden vor dem Netzwerk abgelehnt.
#[derive(Clone)]
pub struct FtpsVfs {
    config: FtpsConnectionConfig,
    secrets: Arc<dyn SecretResolver>,
    state: Arc<Mutex<ProviderState>>,
    reconnect: Arc<Mutex<()>>,
    /// Nur Namen, die diese Prozessinstanz nach abgeschlossenem STOU selbst sichtbar
    /// gemacht hat. Cleanup darf niemals allein anhand eines Temp-Präfixes löschen.
    owned_files: Arc<Mutex<BTreeSet<String>>>,
    operation: Option<Arc<FtpsOperation>>,
    ordinary_root: Option<std::path::PathBuf>,
    content_sync_metadata: bool,
    verify_ordinary_uploads: bool,
}

struct FtpsOperation {
    owner: crate::local_staging::StagingOwner,
    config: crate::local_fs::RootHandle,
    roots: Vec<FtpsRootIdentity>,
    account_digest: [u8; 32],
    _process_lock: Arc<crate::OperationQueueProcessLock>,
    intents: Mutex<Vec<Arc<crate::local_staging::RemoteTempIntent>>>,
    capabilities: Mutex<RemoteCapabilities>,
    rename_proofs: Mutex<[Option<RenameProof>; 2]>,
    /// Eine vollständig als inhaltsfrei geprüfte Auswahl darf keine spätere
    /// Dateiwirkung aus einem Typwechsel oder einem alten Probenflag ableiten.
    directories_only: AtomicBool,
    directory_proof: Mutex<Option<DirectoryProof>>,
    /// Stoppt neue Teilproben. Bereits begonnene Proben müssen ihren eigenen
    /// Transport und Cleanup weiter prüfen dürfen, sonst blieben nur neue Reste.
    preparation_cancel: Option<crate::Cancel>,
}

#[derive(Clone)]
struct RenameProof {
    root: String,
    revision: u64,
    no_replace: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct DirectoryProof {
    root: String,
    revision: u64,
}

pub use crate::vfs::RemoteInteractiveDirectoryListing as FtpsInteractiveDirectoryListing;

impl FtpsVfs {
    pub(crate) fn connection_config(&self) -> &FtpsConnectionConfig {
        &self.config
    }

    pub(crate) fn batch_rename_source(
        &self,
        path: &Path,
        cancel: &crate::Cancel,
    ) -> io::Result<(Entry, [u8; 32])> {
        if cancel.is_cancelled() {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::Interrupted,
                tr("FTP-Stapel abgebrochen", "FTP batch canceled"),
            ));
        }
        let entry = self.stat(path)?;
        let digest = blake3::hash(&serde_json::to_vec(&entry).map_err(io::Error::other)?);
        if cancel.is_cancelled() {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::Interrupted,
                tr("FTP-Stapel abgebrochen", "FTP batch canceled"),
            ));
        }
        Ok((entry, *digest.as_bytes()))
    }

    pub(crate) fn batch_rename_parents(
        &self,
        root: &Path,
        cancel: &crate::Cancel,
    ) -> io::Result<crate::remote_batch_rename::ParentProof> {
        let root = normalize_virtual_path(root)?;
        let mut current = std::path::PathBuf::from("/");
        let mut entries = Vec::new();
        let paths = std::iter::once(None).chain(
            Path::new(&root)
                .components()
                .filter(|component| matches!(component, Component::Normal(_)))
                .map(Some),
        );
        for component in paths {
            if let Some(component) = component {
                current.push(component.as_os_str());
            }
            let (entry, full) = self.batch_rename_source(&current, cancel)?;
            if !entry.is_dir || entry.is_symlink {
                return Err(crate::real_mode::plan_drift(tr(
                    "FTP-Stapeleltern sind kein regulärer Ordner",
                    "The FTP batch parent is not a regular directory",
                )));
            }
            // Nur erwartbare Größe/Zeit des selbst umbenannten Paneordners dürfen
            // nach einem belegten Erfolg nachgeführt werden; andere Fakten bleiben.
            let stable = blake3::hash(
                &serde_json::to_vec(&(
                    &entry.name,
                    entry.is_dir,
                    entry.is_file,
                    entry.is_symlink,
                    entry.created,
                    &entry.owner,
                    &entry.group,
                    entry.mode,
                ))
                .map_err(io::Error::other)?,
            );
            entries.push((
                current.to_string_lossy().into_owned(),
                full,
                *stable.as_bytes(),
            ));
        }
        Ok(crate::remote_batch_rename::ParentProof { entries, root })
    }

    /// Eigene gewöhnliche Sicht: echte Tempwirkung statt künstlicher Probe.
    /// Globale und strikte Syncfähigkeiten werden dadurch nicht verändert.
    pub(crate) fn ordinary_mutations(&self, root: &Path) -> io::Result<Arc<dyn Vfs>> {
        let mut value = self.clone();
        value.ordinary_root = Some(Path::new(&normalize_virtual_path(root)?).to_path_buf());
        value.check_ordinary_path(root, false)?;
        Ok(Arc::new(value))
    }

    pub(crate) fn verify_ordinary_uploads(&mut self) {
        self.verify_ordinary_uploads = true;
    }

    /// Nur gewöhnlicher Inhaltssync versucht MFMT und SITE CHMOD am echten Ziel.
    /// FEAT ist kein Wirkungsbeleg; die jeweilige Metadatenklasse zählt erst nach
    /// exaktem Readback. Globale und strikte Providerfähigkeiten bleiben unverändert.
    pub(crate) fn content_sync_mutations(&self, root: &Path) -> io::Result<Arc<dyn Vfs>> {
        let mut value = self.clone();
        value.ordinary_root = Some(Path::new(&normalize_virtual_path(root)?).to_path_buf());
        value.content_sync_metadata = true;
        value.check_ordinary_path(root, false)?;
        Ok(Arc::new(value))
    }

    pub(crate) fn ordinary_preparation_ready(&self) -> io::Result<()> {
        if self.operation.is_some() {
            self.check_preparation_cancel()?;
        }
        Ok(())
    }

    fn check_ordinary_path(&self, path: &Path, mutation: bool) -> io::Result<()> {
        let Some(root) = &self.ordinary_root else {
            return Ok(());
        };
        let normalized = normalize_virtual_path(path)?;
        let path = Path::new(&normalized);
        if !path.starts_with(root) || (mutation && path == root) {
            return Err(invalid(tr(
                "FTP-/FTPS-Wirkung liegt außerhalb des gewählten Roots",
                "The FTP/FTPS operation goes outside the selected root",
            )));
        }
        if mutation {
            self.operation()?;
        }
        let parent = if mutation {
            path.parent().unwrap_or(root)
        } else {
            path
        };
        let mut current = root.clone();
        for component in
            std::iter::once(None).chain(parent.strip_prefix(root).unwrap().components().map(Some))
        {
            if let Some(component) = component {
                current.push(component.as_os_str());
            }
            let entry = self.stat(&current)?;
            if !entry.is_dir || entry.is_symlink {
                return Err(crate::real_mode::plan_drift(tr(
                    "FTP-/FTPS-Elternpfad ist kein echter Ordner mehr",
                    "The FTP/FTPS parent path is no longer a real directory",
                )));
            }
        }
        if mutation {
            self.operation().map(|_| ())
        } else {
            Ok(())
        }
    }

    pub fn connect(
        config: FtpsConnectionConfig,
        secrets: Arc<dyn SecretResolver>,
    ) -> io::Result<Self> {
        config.validate()?;
        let session = connect_once(&config, secrets.as_ref())?;
        Ok(Self {
            config,
            secrets,
            state: Arc::new(Mutex::new(ProviderState {
                session,
                generation: 1,
                capabilities: RemoteCapabilities {
                    complete_listing: true,
                    ..RemoteCapabilities::default()
                },
                probe_revisions: [0; 3],
                active_probes: BTreeMap::new(),
                rename_contradictions: BTreeMap::new(),
            })),
            reconnect: Arc::new(Mutex::new(())),
            owned_files: Arc::new(Mutex::new(BTreeSet::new())),
            operation: None,
            ordinary_root: None,
            content_sync_metadata: false,
            verify_ordinary_uploads: false,
        })
    }

    /// Eine konkrete Vorbereitung erhält eine eigene unveränderliche Besitzsicht.
    /// Der Verbindungspool und die Fensterjournale werden dabei nicht verschmolzen.
    pub fn for_queue_preparation(
        &self,
        queue: &crate::OperationQueue,
        root: &Path,
    ) -> io::Result<Self> {
        self.for_queue_operation(queue, None, root, &[])
    }

    pub(crate) fn for_queue_operation(
        &self,
        queue: &crate::OperationQueue,
        operation: Option<&str>,
        root: &Path,
        additional_roots: &[&Path],
    ) -> io::Result<Self> {
        self.for_queue_operation_with_cancel(queue, operation, root, additional_roots, None)
    }

    pub(crate) fn for_queue_operation_with_cancel(
        &self,
        queue: &crate::OperationQueue,
        operation: Option<&str>,
        root: &Path,
        additional_roots: &[&Path],
        cancel: Option<&crate::Cancel>,
    ) -> io::Result<Self> {
        let (owner, process_lock, config) = queue.ftps_owner(operation)?;
        let mut roots = Vec::new();
        for root in std::iter::once(root).chain(additional_roots.iter().copied()) {
            self.remote_path(root)?;
            let identity = FtpsRootIdentity {
                server: self.identity(),
                virtual_root: normalize_virtual_path(root)?,
                session_generation: self.session_generation(),
            };
            if !roots.contains(&identity) {
                roots.push(identity);
            }
        }
        if roots.len() > 2 {
            return Err(invalid(tr(
                "FTPS-Operation besitzt mehr als zwei Pane-Roots",
                "The FTPS operation has more than two pane roots",
            )));
        }
        let mut value = self.clone();
        value.operation = Some(Arc::new(FtpsOperation {
            owner,
            config,
            roots,
            account_digest: self.account_digest(),
            _process_lock: process_lock,
            intents: Mutex::new(Vec::new()),
            capabilities: Mutex::new(RemoteCapabilities {
                complete_listing: true,
                ..RemoteCapabilities::default()
            }),
            rename_proofs: Mutex::new([None, None]),
            directories_only: AtomicBool::new(false),
            directory_proof: Mutex::new(None),
            preparation_cancel: cancel.cloned(),
        }));
        Ok(value)
    }

    fn operation(&self) -> io::Result<&FtpsOperation> {
        self.operation_in_state(&lock(&self.state))
    }

    pub(crate) fn staging_owner_context(&self) -> io::Result<crate::local_staging::StagingOwner> {
        Ok(self.operation()?.owner.clone())
    }

    pub(crate) fn require_mutation_owner(&self) -> io::Result<()> {
        self.operation().map(|_| ())
    }

    pub(crate) fn shares_connection_mapping(&self, other: &Self) -> bool {
        self.config == other.config && self.identity() == other.identity()
    }

    pub(crate) fn adopt_rename_proofs(&self, target: &Self) -> io::Result<()> {
        let source_owner = self.operation()?;
        let target_owner = target.operation()?;
        if source_owner.owner.queue != target_owner.owner.queue
            || source_owner.owner.operation != target_owner.owner.operation
        {
            // Die Vorschau besitzt getrennte Vorbereitungs-IDs und führt nichts
            // aus. Erst der gemeinsame aktive Queueeintrag darf Belege weitergeben.
            return Ok(());
        }
        if !Arc::ptr_eq(&self.state, &target.state) || self.config != target.config {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Move-Belege stammen nicht aus derselben gebundenen Sitzung",
                "The FTPS move proofs are not from the same bound session",
            )));
        }
        let state = lock(&self.state);
        let source_owner = self.operation_in_state(&state)?;
        let target_owner = target.operation_in_state(&state)?;
        let proofs = lock(&target_owner.rename_proofs).clone();
        for (directory, proof) in proofs
            .iter()
            .enumerate()
            .filter_map(|(index, proof)| proof.as_ref().map(|proof| (index == 1, proof)))
        {
            if !source_owner.roots.iter().any(|root| {
                Path::new(&proof.root).starts_with(
                    Path::new(&root.server.canonical_root)
                        .join(root.virtual_root.trim_start_matches('/')),
                )
            }) {
                return Err(crate::real_mode::plan_drift(tr(
                    "FTPS-Move-Zielbeleg liegt außerhalb der gebundenen Pane-Roots",
                    "The FTPS move destination proof is outside the bound pane roots",
                )));
            }
            if proof.no_replace {
                self.validate_rename_proof(&state, directory, proof)?;
            }
        }
        *lock(&source_owner.rename_proofs) = proofs;
        let observed = *lock(&target_owner.capabilities);
        let mut capabilities = lock(&source_owner.capabilities);
        copy_probe_capabilities(&mut capabilities, ProbeKind::File, observed);
        Ok(())
    }

    fn operation_in_state(&self, state: &ProviderState) -> io::Result<&FtpsOperation> {
        let operation = self.operation.as_deref().ok_or_else(|| {
            capability_probe_required(tr(
                "FTPS-Wirkung benötigt vor dem ersten Befehl einen dauerhaften Queueowner",
                "The FTPS operation requires a persistent queue owner before the first command",
            ))
        })?;
        if !operation.config.is_current()? {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Queueordner wurde ausgetauscht",
                "The FTPS queue directory was replaced",
            )));
        }
        if !operation.config.has_exclusive_namespace()? {
            return Err(coded_error(io::ErrorKind::PermissionDenied, ErrorCode::PermissionDenied,
                tr("FTPS-Proben und Schreibwirkungen benötigen einen gegen fremdes Schreiben geschützten Queueordner", "FTPS probes and writes require a queue directory protected against writes by others")));
        }
        if operation.roots.iter().any(|root| {
            root.server != state.session.identity || root.session_generation != state.generation
        }) {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Intentbindung änderte sich vor der Wirkung",
                "The FTPS intent binding changed before the operation",
            )));
        }
        Ok(operation)
    }

    fn intent(
        &self,
        target: &str,
        phase: &str,
        paths: &[&str],
    ) -> io::Result<Arc<crate::local_staging::RemoteTempIntent>> {
        let operation = self.operation()?;
        let intent = crate::local_staging::RemoteTempIntent::create_ftps(
            &operation.owner,
            &operation.config,
            Path::new(target),
            crate::local_staging::FtpsIntentBinding {
                roots: operation.roots.clone(),
                account_digest: operation.account_digest,
                phase: phase.into(),
                stou_name_unknown: phase == "stou",
                paths: paths.iter().map(Path::new).map(Path::to_path_buf).collect(),
            },
        )?;
        // Nach dem dauerhaften Write nochmals die laufende Bindung prüfen.
        self.operation()?;
        Ok(Arc::new(intent))
    }

    fn track_intent(&self, intent: Arc<crate::local_staging::RemoteTempIntent>) -> io::Result<()> {
        lock(&self.operation()?.intents).push(intent);
        Ok(())
    }

    fn effect<T>(&self, effect: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
        let state = lock(&self.state);
        self.operation_in_state(&state)?;
        effect()
    }

    pub(crate) fn finish_operation_intents(&self) -> io::Result<()> {
        let operation = self.operation.as_deref().ok_or_else(|| {
            capability_probe_required(tr(
                "FTPS-Intentowner fehlt",
                "The FTPS intent owner is missing",
            ))
        })?;
        let mut intents = lock(&operation.intents);
        while let Some(intent) = intents.last() {
            intent
                .finish()
                .map_err(|error| intent_unclear(intent, error))?;
            intents.pop();
        }
        Ok(())
    }

    fn operation_error(&self, error: io::Error) -> io::Error {
        let Some(operation) = &self.operation else {
            return error;
        };
        let paths = lock(&operation.intents)
            .iter()
            .flat_map(|intent| intent.ftps_recovery().0)
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return error;
        }
        let mut all_paths = crate::error::recovery_paths(&error);
        all_paths.extend(paths);
        crate::error::with_recovery_paths(
            coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!("Open FTPS operation intents were kept for manual review: {error}")
                } else {
                    format!(
                    "Offene FTPS-Wirkungsintents bleiben zur manuellen Prüfung erhalten: {error}"
                )
                },
            ),
            &all_paths,
        )
    }

    pub(crate) fn finish_sync_result<T>(
        &self,
        result: io::Result<T>,
        stats: impl FnOnce(&T) -> &crate::SyncStats,
    ) -> io::Result<T> {
        let value = result.map_err(|error| self.operation_error(error))?;
        if self.operation.is_some() {
            let stats = stats(&value);
            if stats.cancelled || !stats.temp_recovery_paths.is_empty() {
                let error = self.operation_error(coded_error(
                    io::ErrorKind::Interrupted,
                    ErrorCode::Interrupted,
                    tr(
                        "FTPS-Lauf endete mit Abbruch oder erhaltenen Zwischenständen",
                        "The FTPS run was canceled or left intermediate results in place",
                    ),
                ));
                if crate::error_code(&error) == ErrorCode::OutcomeUnclear {
                    return Err(error);
                }
            } else {
                self.finish_operation_intents()?;
            }
        }
        Ok(value)
    }

    pub fn identity(&self) -> FtpsServerIdentity {
        lock(&self.state).session.identity.clone()
    }

    pub fn security_status(&self) -> FtpSecurityStatus {
        self.config.security_status()
    }

    /// Dauerhafte Kontobindung ohne Benutzername oder Secret im Paarmanifest.
    pub fn account_digest(&self) -> [u8; 32] {
        *blake3::hash(self.config.username.as_bytes()).as_bytes()
    }

    pub fn capabilities(&self) -> RemoteCapabilities {
        if self.ordinary_root.is_some() {
            return RemoteCapabilities {
                complete_listing: true,
                best_effort_rename: true,
                best_effort_file_commit: true,
                best_effort_file_replace: true,
                permanent_delete: true,
                ..RemoteCapabilities::default()
            };
        }
        let state = lock(&self.state);
        match self.operation.as_deref() {
            Some(operation)
                if operation.roots.iter().all(|root| {
                    root.session_generation == state.generation
                        && root.server == state.session.identity
                }) =>
            {
                *lock(&operation.capabilities)
            }
            Some(_) => RemoteCapabilities {
                complete_listing: true,
                ..RemoteCapabilities::default()
            },
            None => state.capabilities,
        }
    }

    fn publish_operation_capabilities(
        &self,
        kind: ProbeKind,
        observed: RemoteCapabilities,
    ) -> RemoteCapabilities {
        let mut capabilities = self.bound_capabilities();
        copy_probe_capabilities(&mut capabilities, kind, observed);
        *capabilities
    }

    fn bound_capabilities(&self) -> MutexGuard<'_, RemoteCapabilities> {
        lock(
            &self
                .operation
                .as_deref()
                .expect("The probe is bound to an owner")
                .capabilities,
        )
    }

    pub fn session_generation(&self) -> u64 {
        lock(&self.state).generation
    }

    pub(crate) fn mark_quarantine_verified(
        &self,
        expected_generation: u64,
    ) -> io::Result<RemoteCapabilities> {
        let mut state = lock(&self.state);
        if state.generation != expected_generation {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "FTPS-Sitzung wechselte während der Quarantäneprobe",
                    "The FTPS session changed during the quarantine probe",
                ),
            ));
        }
        if !state.capabilities.permits_add_only()
            || !state.capabilities.permits_directory_create()
            || !state.capabilities.atomic_noreplace_rename
            || !state.capabilities.atomic_replace_rename
        {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "FTPS-Quarantäne benötigt zusätzlich atomare Manifest-Ersetzungen",
                    "FTPS quarantine also requires atomic manifest replacement",
                ),
            ));
        }
        state.capabilities.quarantine = true;
        Ok(state.capabilities)
    }

    pub fn reconnect(&self) -> io::Result<()> {
        let _claim = lock(&self.reconnect);
        let expected = self.identity();
        let session = connect_once(&self.config, self.secrets.as_ref())?;
        if session.identity != expected {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "FTPS-Identität änderte sich beim Reconnect",
                    "The FTPS identity changed on reconnect",
                ),
            ));
        }
        let mut state = lock(&self.state);
        state.session = session;
        state.generation = state.generation.saturating_add(1);
        state.active_probes.clear();
        state.rename_contradictions.clear();
        state.capabilities = RemoteCapabilities {
            complete_listing: true,
            ..RemoteCapabilities::default()
        };
        Ok(())
    }

    /// Prüft MKD unabhängig von STOU, RNTO und dem Datei-Commit-Vertrag.
    ///
    /// Manche FTP-Server beantworten ein zweites `MKD` für ein bereits vorhandenes
    /// Verzeichnis erneut mit Erfolg. Das ist für diese reine AddOnly-Wirkung kein
    /// Sicherheitsproblem: Vor dem echten Anlegen prüft `create_dir` den vollständigen
    /// Elternbestand, und ein gleichnamiger Ordner kann auch bei einer späten Kollision
    /// keine Datei und keinen vorhandenen Verzeichnisinhalt ersetzen.
    pub fn probe_directory_create_capability(&self) -> io::Result<RemoteCapabilities> {
        self.probe_directory_create_capability_at(Path::new("/"))
    }

    /// Führt die künstliche MKD-Probe ausschließlich unter dem gebundenen Pane-Root
    /// aus. Dadurch liegen selbst kurzlebige Testnamen nie neben fremden Profilinhalten.
    pub fn probe_directory_create_capability_at(
        &self,
        probe_root: &Path,
    ) -> io::Result<RemoteCapabilities> {
        let proof = self.begin_probe(ProbeKind::Directory, probe_root)?;
        let root = self.remote_path(probe_root)?;
        let base = join_server_path(
            &root,
            &format!(".doppeldecker-mkdir-probe-{}", random_hex()?),
        );
        let mut session = self.fresh_session()?;
        match stat_remote(&mut session.stream, &base) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    tr(
                        "Zufälliger FTPS-MKD-Probename existiert bereits",
                        "The randomly generated FTPS MKD probe name already exists",
                    ),
                ))
            }
            Err(error) => return Err(error),
        }
        let intent = self.intent(&base, "probe", &[&base])?;
        self.create_probe_directory(&mut session, &root, &base, &intent)?;
        let result = (|| {
            let entry = stat_remote(&mut session.stream, &base)?;
            if !entry.is_dir || entry.is_symlink {
                return Err(invalid(tr(
                    "FTPS-MKD-Readback meldet kein echtes Verzeichnis",
                    "FTPS MKD readback did not report a real directory",
                )));
            }
            Ok(())
        })();
        let cleanup = session.stream.rmdir(&base).map_err(ftp_error);
        self.finish_probe(
            &session,
            "FTPS-MKD",
            &root,
            &base,
            &intent,
            ProbeOutcome { result, cleanup },
        )?;
        let mut state = lock(&self.state);
        if !proof.matches(&state) || state.session.identity != session.identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "FTPS-Sitzung oder Probenrevision wechselte während der mkdir-Probe",
                    "The FTPS session or probe revision changed during the mkdir probe",
                ),
            ));
        }
        let mut observed = *self.bound_capabilities();
        observed.exclusive_directory_create = true;
        *lock(&self.operation_in_state(&state)?.directory_proof) = Some(DirectoryProof {
            root: root.clone(),
            revision: proof.revision,
        });
        Ok(self.publish_probe_capabilities(&mut state, &proof, ProbeKind::Directory, observed))
    }

    /// Prüft RNFR/RNTO unabhängig von STOU und Datei-Commit — zweistufig:
    ///
    /// 1. Funktioniert ein gewöhnliches Rename samt Readback überhaupt? Das trägt
    ///    die interaktive Best-Effort-Umbenennung (`best_effort_rename`).
    /// 2. Weigert sich RNTO zusätzlich, ein vorhandenes Ziel zu ersetzen? Nur dann
    ///    ist der Rename auch als atomarer No-Replace-Commit für unbeaufsichtigte
    ///    Läufe beweisbar (`atomic_noreplace_rename`).
    ///
    /// Ein Server mit überschreibendem RNTO besteht Stufe 1 und fällt bei Stufe 2
    /// sichtbar zurück — die Probe scheitert dann nicht mehr, sondern liefert die
    /// ehrliche schwächere Fähigkeit.
    pub fn probe_rename_capability(&self) -> io::Result<RemoteCapabilities> {
        self.probe_rename_capability_at(Path::new("/"))
    }

    pub fn probe_rename_capability_at(&self, probe_root: &Path) -> io::Result<RemoteCapabilities> {
        let proof = self.begin_probe(ProbeKind::Rename, probe_root)?;
        let root = self.remote_path(probe_root)?;
        let base = join_server_path(
            &root,
            &format!(".doppeldecker-rename-probe-{}", random_hex()?),
        );
        let first = join_server_path(&base, "first");
        let renamed = join_server_path(&base, "renamed");
        let source = join_server_path(&base, "source");
        let collision = join_server_path(&base, "collision");
        let mut session = self.fresh_session()?;
        let intent = self.intent(&base, "probe", &[&base])?;
        self.create_probe_directory(&mut session, &root, &base, &intent)?;
        // `Ok(no_replace)` beschreibt das Ergebnis der Kollisionsstufe; ein `Err`
        // bedeutet, dass schon das gewöhnliche Rename oder sein Readback scheiterte.
        let result: io::Result<bool> = (|| {
            session.stream.mkdir(&first).map_err(ftp_error)?;
            session.stream.rename(&first, &renamed).map_err(ftp_error)?;
            if !stat_remote(&mut session.stream, &renamed)?.is_dir
                || !matches!(
                    stat_remote(&mut session.stream, &first),
                    Err(error) if error.kind() == io::ErrorKind::NotFound
                )
            {
                return Err(invalid(tr(
                    "FTPS-Rename-Readback ist unvollständig",
                    "FTPS rename readback is incomplete",
                )));
            }
            session.stream.mkdir(&source).map_err(ftp_error)?;
            session.stream.mkdir(&collision).map_err(ftp_error)?;
            if session.stream.rename(&source, &collision).is_ok() {
                // Der Server ersetzte den vorhandenen Probeeintrag: kein No-Replace,
                // aber das gewöhnliche Rename selbst ist bewiesen. Manche Server
                // ersetzen dabei nicht, sondern verschieben die Quelle IN das
                // vorhandene Zielverzeichnis — dieser verschachtelte eigene
                // Probeordner muss hier weg, sonst scheitert unten das flache
                // Cleanup und der Basisordner bliebe als Rest unter dem Pane-Root.
                let nested = join_server_path(&collision, "source");
                if stat_remote(&mut session.stream, &nested).is_ok() {
                    session.stream.rmdir(&nested).map_err(ftp_error)?;
                }
                return Ok(false);
            }
            if !stat_remote(&mut session.stream, &source)?.is_dir
                || !stat_remote(&mut session.stream, &collision)?.is_dir
            {
                return Err(invalid(tr(
                    "FTPS-Rename-Kollision veränderte den Bestand",
                    "The FTPS rename collision changed the directory contents",
                )));
            }
            Ok(true)
        })();
        let cleanup = (|| -> io::Result<()> {
            for path in [&first, &renamed, &source, &collision] {
                if stat_remote(&mut session.stream, path).is_ok() {
                    session.stream.rmdir(path).map_err(ftp_error)?;
                }
            }
            session.stream.rmdir(&base).map_err(ftp_error)
        })();
        let no_replace = self.finish_probe(
            &session,
            "FTPS-Rename",
            &root,
            &base,
            &intent,
            ProbeOutcome { result, cleanup },
        )?;
        let mut state = lock(&self.state);
        if !proof.matches(&state) || state.session.identity != session.identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "FTPS-Sitzung oder Probenrevision wechselte während der Rename-Probe",
                    "The FTPS session or probe revision changed during the rename probe",
                ),
            ));
        }
        let mut observed = *self.bound_capabilities();
        observed.best_effort_rename = true;
        // Eine Ordnerprobe kann keine Datei-No-Replace-Garantie vergeben oder
        // reparieren. Ihr eigener Beleg bleibt nach Typ und Zielroot getrennt.
        self.record_rename_evidence(&mut state, &root, &proof, true, no_replace);
        Ok(self.publish_probe_capabilities(&mut state, &proof, ProbeKind::Rename, observed))
    }

    /// Prüft ausschließlich an selbst erzeugten Einträgen, dass `DELE` und `RMD`
    /// die benannten Objekte entfernen und der Readback das bestätigt. Daraus folgt
    /// keine Quarantäne- oder tokengebundene Dauerlöschgarantie. Die interaktive
    /// Schicht nutzt den Beleg nur für begrenzte Best-Effort-Move-Quellentfernung;
    /// der eigenständige DELETE-Befehl bleibt ohne atomare Tokenbindung gesperrt.
    pub fn probe_permanent_delete_capability(&self) -> io::Result<RemoteCapabilities> {
        self.probe_permanent_delete_capability_at(Path::new("/"))
    }

    pub fn probe_permanent_delete_capability_at(
        &self,
        probe_root: &Path,
    ) -> io::Result<RemoteCapabilities> {
        let proof = self.begin_probe(ProbeKind::Delete, probe_root)?;
        let root = self.remote_path(probe_root)?;
        let base_name = format!(".doppeldecker-delete-probe-{}", random_hex()?);
        let base = join_server_path(&root, &base_name);
        let mut session = self.fresh_session()?;
        let intent = self.intent(&base, "probe", &[&base])?;
        self.create_probe_directory(&mut session, &root, &base, &intent)?;
        let mut owned = BTreeMap::new();
        let mut directories = BTreeSet::new();
        let result = (|| {
            session.stream.cwd(&base).map_err(ftp_error)?;
            let file = store_unique_bytes(
                &mut session.stream,
                b"delete-probe",
                &mut owned,
                Some((&intent, &base)),
            )?;
            require_names(&mut session.stream, ".", &[&file], &[])?;
            if read_remote_hash(&mut session.stream, &file)? != blake3::hash(b"delete-probe") {
                return Err(probe_cleanup_recovery(
                    &join_server_path(&base, &file),
                    tr(
                        "Löschprobe erhielt nicht ihren eigenen vollständigen Inhalt",
                        "The deletion probe did not receive its own complete contents",
                    ),
                ));
            }
            session.stream.rm(&file).map_err(ftp_error)?;
            require_names(&mut session.stream, ".", &[], &[&file])?;
            owned.remove(&file);
            session.stream.mkdir("empty").map_err(ftp_error)?;
            directories.insert("empty".to_owned());
            require_names(&mut session.stream, ".", &["empty"], &[])?;
            session.stream.rmdir("empty").map_err(ftp_error)?;
            require_names(&mut session.stream, ".", &[], &["empty"])?;
            directories.remove("empty");
            Ok(())
        })();
        let cleanup =
            cleanup_probe_entries(&mut session.stream, &root, &base, &owned, &directories);
        self.finish_probe(
            &session,
            tr("FTPS-Löschprobe", "FTPS deletion probe"),
            &root,
            &base,
            &intent,
            ProbeOutcome { result, cleanup },
        )?;
        let mut state = lock(&self.state);
        if !proof.matches(&state) || state.session.identity != session.identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "FTPS-Sitzung oder Probenrevision wechselte während der Löschprobe",
                    "The FTPS session or probe revision changed during the deletion probe",
                ),
            ));
        }
        let mut observed = *self.bound_capabilities();
        observed.permanent_delete = true;
        Ok(self.publish_probe_capabilities(&mut state, &proof, ProbeKind::Delete, observed))
    }

    fn canonical_root(&self) -> String {
        self.identity().canonical_root
    }

    fn remote_path(&self, path: &Path) -> io::Result<String> {
        map_virtual_path(&self.canonical_root(), path)
    }

    /// Öffnet eine zusätzliche Verbindung für Datenströme und Capability-Proben und
    /// verlangt von ihr dieselbe Serveridentität wie von der gehaltenen Sitzung.
    ///
    /// Bewusste Reichweite dieser Prüfung: `FtpsServerIdentity` bindet Host, Port,
    /// Zertifikat, kanonischen Root, FEAT-Antwort und Banner — also den Server, wie
    /// er sich meldet, nicht die konkrete Adresse oder die einzelne Verbindung.
    /// Steht hinter einem Hostnamen ein Verbund mehrerer gleich konfigurierter
    /// Knoten (Multi-Node-FTPS), akzeptiert die Prüfung deshalb auch einen anderen
    /// Knoten als den, auf dem eine frühere Probe lief. Die Folgen dieser Grenze
    /// stehen bei `probe_add_only_capabilities_at`.
    fn fresh_session(&self) -> io::Result<FtpsSession> {
        let mut session = connect_once(&self.config, self.secrets.as_ref())?;
        if session.identity != self.identity() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "FTPS-Identität änderte sich für den Datenstrom",
                    "The FTPS identity changed for the data stream",
                ),
            ));
        }
        if self.content_sync_metadata {
            select_mode_facts(&mut session)?;
        }
        Ok(session)
    }

    /// Listing **und** die Generation, unter der es entstanden ist, aus demselben
    /// gehaltenen Zustand.
    ///
    /// Beides getrennt zu lesen wäre ein Rennen: Die Verbindungen sind prozessweit
    /// geteilt, und ein Reconnect aus einem anderen Fenster zählt die Generation
    /// zwischen beiden Zugriffen hoch. Die Einträge der alten Sitzung trügen dann
    /// das Etikett der neuen — und genau daran hängt die Driftbindung von Pane,
    /// Ordnergrösse und Folgeoperation.
    fn complete_list(&self, path: &Path) -> io::Result<(Vec<ProofListEntry>, u64)> {
        let remote = self.remote_path(path)?;
        let mut state = lock(&self.state);
        if self.content_sync_metadata {
            select_mode_facts(&mut state.session)?;
        }
        let generation = state.generation;
        let entries = list_remote_directory(&mut state.session.stream, &remote)?;
        Ok((entries, generation))
    }

    /// Interaktives Pane-Listing samt gebundener Generation.
    pub fn list_interactive(&self, path: &Path) -> io::Result<FtpsInteractiveDirectoryListing> {
        let (entries, session_generation) = self.complete_list(path)?;
        Ok(FtpsInteractiveDirectoryListing {
            entries: entries.into_iter().map(|item| item.entry).collect(),
            session_generation,
        })
    }

    /// Beweist alle für AddOnly nötigen Eigenschaften mit ausschließlich künstlichen
    /// Einträgen. STOU muss einen serverseitig eindeutigen Namen liefern, RNTO darf
    /// eine Kollision nicht ersetzen und jeder Schritt wird über MLSD/RETR rückgelesen.
    pub fn probe_add_only_capabilities(&self) -> io::Result<RemoteCapabilities> {
        self.probe_add_only_capabilities_at(Path::new("/"))
    }

    /// Dokumentierte Einschränkung des Beweises (Entscheidung 2026-08-03):
    ///
    /// Die Probe läuft über `fresh_session()` auf einer eigenen frischen Verbindung
    /// und schreibt ihr Ergebnis anschließend in den gehaltenen Zustand. Die spätere
    /// Mutation — etwa der STOU-Commit in `Vfs::open_write_new` — öffnet erneut eine
    /// eigene frische Verbindung. Beide müssen dieselbe `FtpsServerIdentity` melden,
    /// aber diese Identität beschreibt den Server und nicht die einzelne Verbindung.
    /// Hinter einem Hostnamen mit mehreren gleich konfigurierten Knoten kann deshalb
    /// Knoten A das No-Replace-Verhalten belegen, während Knoten B beim Commit
    /// ersetzt. Der gleiche Vorbehalt gilt für die drei anderen FTPS-Proben
    /// (Ordner anlegen, Umbenennen, interne Löschprimitive).
    ///
    /// Bewusst nicht abgesichert: Eine erneute Probe je Mutationssitzung kostet bei
    /// jedem Upload zusätzliche Umläufe, und Probe samt Mutation an genau dieselbe
    /// Verbindung zu binden wäre ein Umbau des Sitzungsmodells. Beides lohnt erst,
    /// wenn Multi-Node-FTPS real eingesetzt wird; bis dahin bleibt es bei dieser
    /// dokumentierten Einschränkung (siehe `docs/remote-providers-design.md`).
    pub fn probe_add_only_capabilities_at(
        &self,
        probe_root: &Path,
    ) -> io::Result<RemoteCapabilities> {
        let proof = self.begin_probe(ProbeKind::File, probe_root)?;
        let nonce = random_hex()?;
        let base_name = format!(".doppeldecker-probe-{nonce}");
        let root = self.remote_path(probe_root)?;
        let base = join_server_path(&root, &base_name);
        let mut session = self.fresh_session()?;
        let intent = self.intent(&base, "probe", &[&base])?;
        self.create_probe_directory(&mut session, &root, &base, &intent)?;
        // `Ok(no_replace)` beschreibt die Kollisionsstufe: STOU-Eindeutigkeit,
        // Inhalts-Readback und gewöhnliches Rename sind dann bereits bewiesen.
        // Ein `Err` bedeutet, dass schon diese Grundlage scheiterte.
        let mut owned = BTreeMap::new();
        let result: io::Result<bool> = (|| {
            session.stream.cwd(&base).map_err(ftp_error)?;
            let first = store_unique_bytes(
                &mut session.stream,
                b"eins",
                &mut owned,
                Some((&intent, &base)),
            )?;
            let first_hash = read_remote_hash(&mut session.stream, &first)?;
            if first_hash != blake3::hash(b"eins") {
                return Err(invalid(tr(
                    "FTPS-STOU-Readback stimmt nicht mit den Schreibdaten überein",
                    "FTPS STOU readback does not match the written data",
                )));
            }
            session
                .stream
                .rename(first.as_str(), "renamed")
                .map_err(ftp_error)?;
            owned.remove(&first);
            owned.insert("renamed".to_owned(), blake3::hash(b"eins"));
            require_names(&mut session.stream, ".", &["renamed"], &[&first])?;

            let collision = store_unique_bytes(
                &mut session.stream,
                b"ziel",
                &mut owned,
                Some((&intent, &base)),
            )?;
            session
                .stream
                .rename(collision.as_str(), "collision")
                .map_err(ftp_error)?;
            owned.remove(&collision);
            owned.insert("collision".to_owned(), blake3::hash(b"ziel"));
            let source = store_unique_bytes(
                &mut session.stream,
                b"quelle",
                &mut owned,
                Some((&intent, &base)),
            )?;
            if session.stream.rename(source.as_str(), "collision").is_ok() {
                owned.remove(&source);
                owned.insert("collision".to_owned(), blake3::hash(b"quelle"));
                // Der Server ersetzte das vorhandene Ziel: kein No-Replace-Beweis.
                // STOU, Readback und Rename selbst sind trotzdem belegt — daraus
                // entsteht die schwächere Best-Effort-Commit-Fähigkeit.
                require_names(&mut session.stream, ".", &["collision"], &[&source])?;
                if read_remote_hash(&mut session.stream, "collision")? != blake3::hash(b"quelle") {
                    return Err(invalid(tr(
                        "FTPS-Kollisionsprobe hinterließ einen unerwarteten Inhalt",
                        "The FTPS collision probe left unexpected contents",
                    )));
                }
                // Genau diese Probe belegt zugleich, dass eine ausdrücklich
                // bestätigte vorhandene Datei fachlich ersetzt werden kann. Eine
                // Altversion stellt FTPS dabei nicht bereit.
                return Ok(false);
            }
            require_names(&mut session.stream, ".", &[&source, "collision"], &[])?;
            if read_remote_hash(&mut session.stream, "collision")? != blake3::hash(b"ziel") {
                return Err(invalid(tr(
                    "FTPS-Kollisionsprobe veränderte das vorhandene Ziel",
                    "The FTPS collision probe changed the existing destination",
                )));
            }
            Ok(true)
        })();
        // Die Registry liegt außerhalb der Probe-Closure, damit auch ein Teilfehler
        // nur konkret erzeugte Namen und deren erwarteten Inhalt bereinigen kann.
        let cleanup = cleanup_probe(&mut session.stream, &root, &base, &owned);
        let no_replace = self.finish_probe(
            &session,
            "FTPS-AddOnly",
            &root,
            &base,
            &intent,
            ProbeOutcome { result, cleanup },
        )?;
        let mut state = lock(&self.state);
        if !proof.matches(&state) || state.session.identity != session.identity {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "FTPS-Sitzung oder Probenrevision wechselte während der Capability-Probe",
                    "The FTPS session or probe revision changed during the capability probe",
                ),
            ));
        }
        let mut observed = *self.bound_capabilities();
        observed.exclusive_directory_create = true;
        // Das gewöhnliche Rename samt Listing-Readback ist in beiden Stufen belegt.
        observed.best_effort_rename = true;
        observed.best_effort_file_commit = true;
        observed.exclusive_create = no_replace;
        observed.atomic_noreplace_rename = no_replace;
        observed.verified_file_commit = no_replace;
        observed.best_effort_file_replace = !no_replace;
        self.record_rename_evidence(&mut state, &root, &proof, false, no_replace);
        Ok(self.publish_probe_capabilities(&mut state, &proof, ProbeKind::File, observed))
    }

    /// Schreibgate für neue Dateien: entweder der vollständige AddOnly-Beweis oder
    /// der ausdrücklich schwächere Best-Effort-Commit (STOU + Inhalts-Readback +
    /// gewöhnliches Rename bewiesen). Sync-Modi bleiben davon unberührt — sie
    /// prüfen weiterhin ausschließlich `permits_add_only()` über die Sync-Matrix.
    fn require_file_write(&self, path: &Path) -> io::Result<RenameProof> {
        if let Some(root) = &self.ordinary_root {
            self.check_ordinary_path(path, true)?;
            return Ok(RenameProof {
                root: self.remote_path(root)?,
                revision: 0,
                no_replace: false,
            });
        }
        let capabilities = self.capabilities();
        if capabilities.permits_add_only()
            || (capabilities.complete_listing && capabilities.best_effort_file_commit)
        {
            let target = self.remote_path(path)?;
            let state = lock(&self.state);
            let operation = self.operation_in_state(&state)?;
            let proof = lock(&operation.rename_proofs)[0].clone().ok_or_else(|| {
                capability_probe_required(tr(
                    "FTPS-Dateiwirkung besitzt keinen eigenen Dateibeleg",
                    "The FTPS file operation has no file proof of its own",
                ))
            })?;
            self.validate_file_proof(&state, &proof, &target)?;
            Ok(proof)
        } else {
            Err(capability_probe_required(tr(
                "FTPS-Datei-Commit wurde für diese Sitzung nicht geprüft",
                "FTPS file commit was not verified for this session",
            )))
        }
    }

    fn require_directory_create(&self) -> io::Result<()> {
        if self.ordinary_root.is_some() {
            return self.operation().map(|_| ());
        }
        if self.capabilities().permits_directory_create() {
            Ok(())
        } else {
            Err(capability_probe_required(tr(
                "FTPS-MKD wurde für diese Sitzung noch nicht sicher geprüft",
                "FTPS MKD has not yet been verified safely for this session",
            )))
        }
    }

    pub(crate) fn restrict_to_directories(&self) -> io::Result<()> {
        let operation = self.operation()?;
        operation.directories_only.store(true, Ordering::SeqCst);
        revoke_probe_capabilities(&mut lock(&operation.capabilities), ProbeKind::File);
        revoke_probe_capabilities(&mut lock(&operation.capabilities), ProbeKind::Delete);
        *lock(&operation.rename_proofs) = [None, None];
        Ok(())
    }

    pub(crate) fn directories_only(&self) -> bool {
        self.operation
            .as_ref()
            .is_some_and(|owner| owner.directories_only.load(Ordering::SeqCst))
    }

    pub(crate) fn check_preparation_cancel(&self) -> io::Result<()> {
        if self
            .operation()?
            .preparation_cancel
            .as_ref()
            .is_some_and(crate::Cancel::is_cancelled)
        {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::Interrupted,
                tr(
                    "FTP-/FTPS-Vorbereitung wurde abgebrochen",
                    "FTP/FTPS preparation was canceled",
                ),
            ));
        }
        Ok(())
    }

    fn require_directory_proof(&self, path: &Path) -> io::Result<DirectoryProof> {
        if let Some(root) = &self.ordinary_root {
            self.check_ordinary_path(path, true)?;
            return Ok(DirectoryProof {
                root: self.remote_path(root)?,
                revision: 0,
            });
        }
        let remote = self.remote_path(path)?;
        let state = lock(&self.state);
        let operation = self.operation_in_state(&state)?;
        let proof = lock(&operation.directory_proof).clone().ok_or_else(|| {
            capability_probe_required(tr(
                "FTPS-Ordnerwirkung benötigt einen eigenen MKD-/RMD-Beleg",
                "The FTPS directory operation requires its own MKD/RMD proof",
            ))
        })?;
        if remote == proof.root || !Path::new(&remote).starts_with(&proof.root) {
            return Err(capability_probe_required(tr(
                "FTPS-Ordnerbeleg gilt nicht für diesen Root",
                "The FTPS directory proof does not apply to this root",
            )));
        }
        Ok(proof)
    }

    fn reject_directory_content(&self) -> io::Result<()> {
        if self.directories_only() {
            return Err(crate::real_mode::plan_drift(
                tr("Die vorbereitete FTP-/FTPS-Auswahl erlaubt nur Ordner; Dateiinhalt benötigt eine neue Vorbereitung", "The prepared FTP/FTPS selection allows only directories. Prepare again to transfer file contents")));
        }
        Ok(())
    }

    fn require_permanent_delete(&self) -> io::Result<()> {
        if self.capabilities().complete_listing && self.capabilities().permanent_delete {
            Ok(())
        } else {
            Err(capability_probe_required(tr(
                "FTPS-Dauerlöschen wurde für diese Sitzung nicht geprüft",
                "FTPS permanent deletion was not verified for this session",
            )))
        }
    }

    fn require_rename(&self, from: &Path, to: &Path) -> io::Result<(bool, RenameProof)> {
        self.reject_directory_content()?;
        let entry = self.stat(from)?;
        if entry.is_symlink || (!entry.is_file && !entry.is_dir) {
            return Err(read_only());
        }
        let target = self.remote_path(to)?;
        let proof = self.require_rename_in_state(&lock(&self.state), entry.is_dir, &target)?;
        Ok((entry.is_dir, proof))
    }

    fn require_rename_in_state(
        &self,
        state: &ProviderState,
        directory: bool,
        target: &str,
    ) -> io::Result<RenameProof> {
        let operation = self.operation_in_state(state)?;
        let proofs = lock(&operation.rename_proofs);
        let proof = proofs[usize::from(directory)].as_ref().ok_or_else(|| {
            capability_probe_required(tr(
                "FTPS-No-Replace benötigt einen Beleg für den tatsächlichen Eintragstyp",
                "FTPS no-replace requires proof for the actual entry type",
            ))
        })?;
        if !proof.no_replace
            || !Path::new(target)
                .parent()
                .is_some_and(|parent| parent.starts_with(&proof.root))
        {
            return Err(capability_probe_required(tr(
                "FTPS-No-Replace ist für diesen Eintragstyp und Zielroot nicht bewiesen",
                "FTPS no-replace was not proven for this entry type and destination root",
            )));
        }
        self.validate_rename_proof(state, directory, proof)?;
        Ok(proof.clone())
    }

    fn validate_file_proof(
        &self,
        state: &ProviderState,
        proof: &RenameProof,
        target: &str,
    ) -> io::Result<()> {
        self.operation_in_state(state)?;
        if !Path::new(target)
            .parent()
            .is_some_and(|parent| parent.starts_with(&proof.root))
        {
            return Err(capability_probe_required(tr(
                "FTPS-Dateibeleg gilt nicht für diesen Zielroot",
                "The FTPS file proof does not apply to this destination root",
            )));
        }
        if proof.no_replace {
            self.validate_rename_proof(state, false, proof)?;
        }
        Ok(())
    }

    fn validate_rename_proof(
        &self,
        state: &ProviderState,
        directory: bool,
        proof: &RenameProof,
    ) -> io::Result<()> {
        if state
            .rename_contradictions
            .iter()
            .any(|((kind, root), revision)| {
                *kind == directory
                    && *revision > proof.revision
                    && (Path::new(root).starts_with(&proof.root)
                        || Path::new(&proof.root).starts_with(root))
            })
        {
            return Err(crate::real_mode::plan_drift(tr(
                "Frischer FTPS-Gegenbeleg widerspricht dem bestätigten No-Replace-Vertrag",
                "Fresh FTPS evidence contradicts the confirmed no-replace contract",
            )));
        }
        Ok(())
    }

    fn require_plain_rename(&self) -> io::Result<()> {
        // Das gewöhnliche Rename genügt sich selbst nicht: Es läuft nur nach der
        // Verhaltensprobe, die RNFR/RNTO samt Readback an dieser Sitzung belegt hat.
        let capabilities = self.capabilities();
        if capabilities.best_effort_rename || capabilities.atomic_noreplace_rename {
            Ok(())
        } else {
            Err(capability_probe_required(tr(
                "FTPS-Rename wurde für diese Sitzung noch nicht geprüft",
                "FTPS rename has not yet been verified for this session",
            )))
        }
    }

    fn require_file_replace(&self) -> io::Result<()> {
        if self.capabilities().best_effort_file_replace {
            Ok(())
        } else {
            Err(capability_probe_required(tr(
                "FTPS-Ersetzen wurde für diese Sitzung nicht geprüft",
                "FTPS replacement was not verified for this session",
            )))
        }
    }
}

#[derive(Clone, Copy)]
enum ProbeKind {
    Directory,
    Rename,
    File,
    Delete,
}

struct ProbeOutcome<T> {
    result: io::Result<T>,
    cleanup: io::Result<()>,
}

struct ProbeTicket {
    state: Arc<Mutex<ProviderState>>,
    generation: u64,
    family: usize,
    revision: u64,
}

impl ProbeTicket {
    fn matches(&self, state: &ProviderState) -> bool {
        state.generation == self.generation
            && state
                .active_probes
                .get(&(self.family, self.revision))
                .is_some_and(|probe| !probe.superseded)
    }
}

impl Drop for ProbeTicket {
    fn drop(&mut self) {
        lock(&self.state)
            .active_probes
            .remove(&(self.family, self.revision));
    }
}

impl FtpsVfs {
    fn record_rename_evidence(
        &self,
        state: &mut ProviderState,
        root: &str,
        proof: &ProbeTicket,
        directory: bool,
        no_replace: bool,
    ) {
        let operation = self
            .operation
            .as_deref()
            .expect("The owner was verified before the probe");
        lock(&operation.rename_proofs)[usize::from(directory)] = Some(RenameProof {
            root: root.into(),
            revision: proof.revision,
            no_replace,
        });
        if !no_replace {
            let revision = state
                .rename_contradictions
                .entry((directory, root.into()))
                .or_default();
            *revision = (*revision).max(proof.revision);
        }
    }

    fn publish_probe_capabilities(
        &self,
        state: &mut ProviderState,
        proof: &ProbeTicket,
        kind: ProbeKind,
        observed: RemoteCapabilities,
    ) -> RemoteCapabilities {
        // Ein unabhängiger Root darf später fertig werden. Seine eigene Klasse
        // bleibt gültig, der gemeinsame Anzeigecache erhält dagegen niemals das
        // ältere Ergebnis über die neueste begonnene Probe hinweg.
        if state.probe_revisions[proof.family] == proof.revision {
            copy_probe_capabilities(&mut state.capabilities, kind, observed);
        }
        self.publish_operation_capabilities(kind, observed)
    }

    fn begin_probe(&self, kind: ProbeKind, root: &Path) -> io::Result<ProbeTicket> {
        self.check_preparation_cancel()?;
        if self.directories_only() && !matches!(kind, ProbeKind::Directory) {
            return Err(crate::real_mode::plan_drift(tr(
                "Die reine FTPS-Ordnerwirkung benötigt für andere Proben eine neue Vorbereitung",
                "This FTPS directory-only operation requires a new preparation for other probes",
            )));
        }
        let root = self.remote_path(root)?;
        let mut state = lock(&self.state);
        self.operation_in_state(&state)?;
        let family = match kind {
            ProbeKind::Directory => 0,
            ProbeKind::Rename | ProbeKind::File => 1,
            ProbeKind::Delete => 2,
        };
        state.probe_revisions[family] =
            state.probe_revisions[family]
                .checked_add(1)
                .ok_or_else(|| {
                    io::Error::other(tr(
                        "FTPS-Probenrevision ist erschöpft",
                        "The FTPS probe revision reached its limit",
                    ))
                })?;
        let proof = ProbeTicket {
            state: self.state.clone(),
            generation: state.generation,
            family,
            revision: state.probe_revisions[family],
        };
        // Nur gleichzeitig offene Tickets benötigen eine Rootzuordnung. Eine
        // neuere überlappende Probe oder eine Neuprobe derselben Operationssicht
        // verdrängt das ältere Ticket dauerhaft, auch wenn sie selbst scheitert.
        // Getrennte Vorbereitungen verschiedener Pane-Roots bleiben unabhängig.
        let operation = Arc::downgrade(
            self.operation
                .as_ref()
                .expect("The owner was verified before the probe"),
        );
        for ((active_family, _), probe) in &mut state.active_probes {
            if *active_family == family
                && (probe.operation.ptr_eq(&operation)
                    || Path::new(&root).starts_with(&probe.root)
                    || Path::new(&probe.root).starts_with(&root))
            {
                probe.superseded = true;
            }
        }
        state.active_probes.insert(
            (family, proof.revision),
            ActiveProbe {
                operation,
                root,
                superseded: false,
            },
        );
        // Globale Beobachtung und diese konkrete Vorbereitung verlieren nur ihre
        // eigenen alten Belege. Bereits laufende andere Fenster behalten ihre
        // erfolgreich gebundene Klasse bis zum Abschluss derselben Operation.
        revoke_probe_capabilities(&mut state.capabilities, kind);
        let operation = self
            .operation
            .as_deref()
            .expect("The owner was verified before the probe");
        match kind {
            ProbeKind::Directory => *lock(&operation.directory_proof) = None,
            ProbeKind::Rename => lock(&operation.rename_proofs)[1] = None,
            ProbeKind::File => lock(&operation.rename_proofs)[0] = None,
            _ => {}
        }
        revoke_probe_capabilities(&mut lock(&operation.capabilities), kind);
        if lock(&operation.rename_proofs).iter().any(Option::is_some) {
            lock(&operation.capabilities).best_effort_rename = true;
        }
        Ok(proof)
    }
}

fn copy_probe_capabilities(
    target: &mut RemoteCapabilities,
    kind: ProbeKind,
    observed: RemoteCapabilities,
) {
    match kind {
        ProbeKind::Directory => {
            target.exclusive_directory_create = observed.exclusive_directory_create
        }
        ProbeKind::Delete => target.permanent_delete = observed.permanent_delete,
        ProbeKind::Rename => target.best_effort_rename = observed.best_effort_rename,
        ProbeKind::File => {
            target.best_effort_rename = observed.best_effort_rename;
            target.atomic_noreplace_rename = observed.atomic_noreplace_rename;
            target.exclusive_create = observed.exclusive_create;
            target.verified_file_commit = observed.verified_file_commit;
            target.best_effort_file_commit = observed.best_effort_file_commit;
            target.best_effort_file_replace = observed.best_effort_file_replace;
            if matches!(kind, ProbeKind::File) {
                target.exclusive_directory_create = observed.exclusive_directory_create;
            }
        }
    }
}

fn revoke_probe_capabilities(capabilities: &mut RemoteCapabilities, kind: ProbeKind) {
    capabilities.quarantine = false;
    match kind {
        ProbeKind::Directory => capabilities.exclusive_directory_create = false,
        ProbeKind::Delete => capabilities.permanent_delete = false,
        ProbeKind::Rename => capabilities.best_effort_rename = false,
        ProbeKind::File => {
            capabilities.best_effort_rename = false;
            capabilities.atomic_noreplace_rename = false;
            capabilities.exclusive_create = false;
            capabilities.verified_file_commit = false;
            capabilities.best_effort_file_commit = false;
            capabilities.best_effort_file_replace = false;
        }
    }
}

impl Vfs for FtpsVfs {
    fn preview_ranges(
        self: Arc<Self>,
        path: &Path,
        expected: &Entry,
        cancel: &crate::Cancel,
    ) -> io::Result<Arc<dyn crate::vfs::PreviewRanges>> {
        preview::bind(self, path, expected, None, cancel)
    }

    fn preview_stat(
        &self,
        path: &Path,
        cancel: &crate::Cancel,
    ) -> io::Result<(Entry, Option<Vec<u8>>)> {
        preview::observe_entry(self, path, cancel)
            .map(|(entry, stamp)| (entry, Some(stamp.to_vec())))
    }

    fn preview_ranges_bound(
        self: Arc<Self>,
        path: &Path,
        expected: &Entry,
        version: Option<&[u8]>,
        cancel: &crate::Cancel,
    ) -> io::Result<Arc<dyn crate::vfs::PreviewRanges>> {
        preview::bind(self, path, expected, version, cancel)
    }

    fn interactive_write_limitations(&self) -> Vec<String> {
        if self.content_sync_metadata {
            vec![tr("FTP/FTPS versucht normale rwx-Rechte mit SITE CHMOD zu setzen und über unix.mode exakt zurückzulesen. Konkrete Serverablehnung oder fehlender/abweichender Modusreadback wird je Eintrag als Metadatenauslassung bilanziert; Sonderbits besitzen einen getrennten Vertrag.", "FTP/FTPS tries to set ordinary rwx permissions with SITE CHMOD and read them back exactly through unix.mode. A server rejection, missing mode or mismatched mode is reported as a metadata omission for that entry. Special bits have a separate contract.").into(), tr("FTP/FTPS versucht Dateizeiten am eigenen Uploadtemp und an bestätigten neuen oder vorhandenen Ordnern mit MFMT zu setzen und exakt zurückzulesen. Nur tatsächlich bestätigte Zeitwerte gelten als übertragen; konkrete Serverablehnung oder Zeitrundung wird je Eintrag als Metadatenauslassung bilanziert.", "FTP/FTPS tries to set file times with MFMT on its temporary upload and on confirmed new or existing directories, then reads them back exactly. Only verified times count as transferred. Server rejection or time rounding is reported as a metadata omission for that entry.").into()]
        } else {
            Vec::new()
        }
    }

    fn safety_capabilities_digest(&self) -> io::Result<Option<[u8; 32]>> {
        crate::remote::capabilities_digest(self.capabilities()).map(Some)
    }

    fn reclaim_verification_session(&self) -> io::Result<()> {
        // Identitätsgeprüfter Neuaufbau derselben Verbindung; setzt die
        // verhaltensgeprüften Fähigkeiten zurück. Nur für lesende Zustandsklärung.
        self.reconnect()
    }

    fn file_commit_class(&self) -> crate::vfs::FileCommitClass {
        if self.directories_only() {
            return crate::vfs::FileCommitClass::BestEffort;
        }
        // Die Klasse folgt den verhaltensgeprüften Fähigkeiten dieser Sitzung:
        // bewiesenes No-Replace bleibt abgesichert; sonst trägt der schwächere
        // Best-Effort-Beweis den sichtbaren Commit mit frischer Bestandsprüfung.
        let capabilities = self.capabilities();
        if capabilities.atomic_noreplace_rename {
            crate::vfs::FileCommitClass::Assured
        } else if capabilities.best_effort_file_commit {
            crate::vfs::FileCommitClass::BestEffort
        } else {
            // Ohne jeden Beweis sperrt `require_file_write` das Schreiben ohnehin;
            // die Klasse bleibt dann bedeutungslos konservativ.
            crate::vfs::FileCommitClass::Assured
        }
    }

    fn file_flush_guarantees_at(&self, _: &Path) -> io::Result<(bool, bool)> {
        Ok((false, false))
    }

    fn file_replace_class(&self) -> crate::vfs::FileReplaceClass {
        if self.capabilities().best_effort_file_replace {
            crate::vfs::FileReplaceClass::BestEffort
        } else {
            crate::vfs::FileReplaceClass::Assured
        }
    }

    fn supports_best_effort_permanent_delete(&self) -> bool {
        self.ordinary_root.is_some()
    }

    fn verify_copied_content(&self) -> bool {
        self.ordinary_root.is_none() || self.verify_ordinary_uploads
    }

    fn supports_mode_write(&self) -> bool {
        self.content_sync_metadata && self.ordinary_root.is_some()
    }

    fn supports_mtime_write(&self) -> bool {
        self.content_sync_metadata && self.ordinary_root.is_some()
    }

    fn list(&self, path: &Path) -> io::Result<Vec<Entry>> {
        Ok(self
            .complete_list(path)?
            .0
            .into_iter()
            .map(|item| item.entry)
            .collect())
    }

    fn list_complete(&self, path: &Path) -> io::Result<CompleteDirectoryListing> {
        let (entries, generation) = self.complete_list(path)?;
        Ok(CompleteDirectoryListing {
            provider_token: Some(listing_token(&entries, generation)?),
            entries,
            complete: true,
        })
    }

    fn stat(&self, path: &Path) -> io::Result<Entry> {
        let normalized = normalize_virtual_path(path)?;
        if normalized == "/" {
            return Ok(Entry {
                name: "/".into(),
                is_dir: true,
                is_file: false,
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
            });
        }
        let parent = Path::new(&normalized).parent().ok_or_else(|| {
            invalid(tr(
                "FTPS-Pfad besitzt keinen Elternpfad",
                "The FTPS path has no parent",
            ))
        })?;
        let name = Path::new(&normalized)
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                invalid(tr(
                    "FTPS-Pfadname ist nicht UTF-8",
                    "The FTPS path name is not UTF-8",
                ))
            })?;
        self.complete_list(parent)?
            .0
            .into_iter()
            .find(|item| item.entry.name == name)
            .map(|item| item.entry)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    tr("FTPS-Pfad fehlt", "The FTPS path is missing"),
                )
            })
    }

    fn exists(&self, path: &Path) -> bool {
        self.stat(path).is_ok()
    }

    fn create_dir_all(&self, path: &Path) -> io::Result<()> {
        let mut current = String::from("/");
        for part in virtual_components(path)? {
            current = if current == "/" {
                format!("/{part}")
            } else {
                format!("{current}/{part}")
            };
            match self.stat(Path::new(&current)) {
                Ok(entry) if entry.is_dir && !entry.is_symlink => {}
                Ok(_) => {
                    return Err(invalid(tr(
                        "FTPS-Pfadkomponente ist kein echtes Verzeichnis",
                        "The FTPS path component is not a real directory",
                    )))
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    self.create_dir(Path::new(&current))?;
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn create_dir(&self, path: &Path) -> io::Result<()> {
        self.check_ordinary_path(path, true)?;
        self.require_directory_create()?;
        let directory_proof = self
            .directories_only()
            .then(|| self.require_directory_proof(path))
            .transpose()?;
        let remote = self.remote_path(path)?;
        let mut state = lock(&self.state);
        match stat_remote(&mut state.session.stream, &remote) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    tr(
                        "FTPS-Zielname existiert bereits",
                        "The FTPS destination name already exists",
                    ),
                ))
            }
            Err(error) => return Err(error),
        }
        drop(state);
        let intent = self.intent(&remote, "mkdir", &[&remote])?;
        self.track_intent(intent.clone())?;
        let mut state = lock(&self.state);
        let operation = self.operation_in_state(&state)?;
        if self.ordinary_root.is_none()
            && directory_proof
                .as_ref()
                .is_some_and(|proof| lock(&operation.directory_proof).as_ref() != Some(proof))
        {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Ordnerbeleg wechselte vor MKD",
                "The FTPS directory proof changed before MKD",
            )));
        }
        state
            .session
            .stream
            .mkdir(&remote)
            .map_err(ftp_error)
            .map_err(|error| intent_unclear(&intent, error))?;
        drop(state);
        let entry = self
            .stat(path)
            .map_err(|error| intent_unclear(&intent, error))?;
        if entry.is_dir && !entry.is_symlink {
            // MKD samt eindeutigem Readback ist abgeschlossen. Nur dieser Intent
            // darf vor einem späteren unabhängigen Sync aus der Registry fallen.
            intent
                .finish()
                .map_err(|error| intent_unclear(&intent, error))?;
            lock(&self.operation()?.intents).retain(|tracked| !Arc::ptr_eq(tracked, &intent));
            Ok(())
        } else {
            Err(intent_unclear(
                &intent,
                invalid(tr(
                    "FTPS-MKD-Readback meldet kein echtes Verzeichnis",
                    "FTPS MKD readback did not report a real directory",
                )),
            ))
        }
    }

    fn open_read(&self, path: &Path) -> io::Result<Box<dyn Read + Send>> {
        self.reject_directory_content()?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let stream = session.stream.retr_as_stream(remote).map_err(ftp_error)?;
        Ok(Box::new(FtpsRead {
            session: Some(session.stream),
            data: Some(Box::new(stream)),
            finished: false,
        }))
    }

    fn open_write(&self, _path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        Err(read_only())
    }

    fn open_write_new(&self, path: &Path) -> io::Result<Box<dyn io::Write + Send>> {
        self.reject_directory_content()?;
        let file_proof = self.require_file_write(path)?;
        let remote = self.remote_path(path)?;
        let (parent, target) = split_server_path(&remote)?;
        let mut session = self.fresh_session()?;
        // Ohne No-Replace-Beweis würde schon das interne STOU→Zielnamen-Rename in
        // `finish` einen gleichnamigen Bestandseintrag still ersetzen. Deshalb wird
        // der Name hier vorab geprüft: Ein Treffer liefert `AlreadyExists`, worauf
        // der Temp-Namensgenerator des Aufrufers den nächsten Kandidaten wählt.
        // Das kleine Restfenster bis zum Rename trifft praktisch nur eigene, mit
        // PID und Zähler gebildete Doppeldecker-Tempnamen.
        if !file_proof.no_replace {
            match stat_remote(&mut session.stream, &remote) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        tr(
                            "FTPS-Zielname für den neuen Datenstrom ist bereits belegt",
                            "The FTPS destination name for the new data stream is already in use",
                        ),
                    ))
                }
                Err(error) => return Err(error),
            }
            session.stream.cwd(&parent).map_err(ftp_error)?;
        } else {
            session.stream.cwd(&parent).map_err(ftp_error)?;
        }
        let intent = self.intent(&remote, "stou", &[&remote])?;
        self.track_intent(intent.clone())?;
        let (unique, data) = match self.effect(|| start_stou(&mut session.stream)) {
            Ok(value) => value,
            Err(error) if crate::error_code(&error) == ErrorCode::Unsupported => {
                // Eine eindeutige 5xx-Befehlsablehnung hat keinen Datenstrom
                // begonnen. Ihr eigener Intent kann ohne Remote-Cleanup enden.
                intent
                    .finish()
                    .map_err(|failure| intent_unclear(&intent, failure))?;
                lock(&self.operation()?.intents).retain(|known| !Arc::ptr_eq(known, &intent));
                return Err(error);
            }
            Err(error) => return Err(intent_unclear(&intent, error)),
        };
        intent
            .ftps_stou_name(Path::new(&join_server_path(&parent, &unique)))
            .map_err(|error| intent_unclear(&intent, error))?;
        Ok(Box::new(FtpsWrite {
            session: Some(session.stream),
            data: Some(data),
            unique,
            target,
            owned_path: remote,
            owned_files: self.owned_files.clone(),
            finished: false,
            failed: false,
            intent: Some(intent),
            binding: Some(self.clone()),
            file_proof: Some(file_proof),
        }))
    }

    fn sync_file(&self, path: &Path) -> io::Result<()> {
        self.reject_directory_content()?;
        self.require_file_write(path)?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let entry = stat_remote(&mut session.stream, &remote)?;
        if !entry.is_file || entry.is_symlink {
            return Err(invalid(tr(
                "FTPS-Datei-Readback meldet keine reguläre Datei",
                "FTPS file readback did not report a regular file",
            )));
        }
        // FTP kann kein fsync zusagen. In der gewöhnlichen Sicht bestätigt der
        // Writer den Datenkanal bereits beim Flush. Ein weiterer RETR an eine
        // Senke bestätigt keine Dauerhaftigkeit oder Inhaltsgleichheit.
        if self.ordinary_root.is_some() {
            return Ok(());
        }
        let mut stream = session.stream.retr_as_stream(&remote).map_err(ftp_error)?;
        io::copy(&mut stream, &mut io::sink())?;
        session
            .stream
            .finalize_retr_stream(stream)
            .map_err(ftp_error)
    }

    fn sync_dir(&self, path: &Path) -> io::Result<()> {
        let entry = self.stat(path)?;
        if entry.is_dir && !entry.is_symlink {
            Ok(())
        } else {
            Err(invalid(tr(
                "FTPS-Namespace-Readback benötigt ein Verzeichnis",
                "FTPS namespace readback requires a directory",
            )))
        }
    }

    fn set_mtime(&self, path: &Path, mtime: i64) -> io::Result<()> {
        if !self.supports_mtime_write() {
            return Err(read_only());
        }
        self.check_ordinary_path(path, true)?;
        let remote = self.remote_path(path)?;
        let timestamp = mfmt_timestamp(mtime)?;
        let mut session = self.fresh_session()?;
        let before = stat_remote(&mut session.stream, &remote)?;
        if before.is_symlink || (!before.is_file && !before.is_dir) {
            return Err(invalid(tr(
                "FTP-Dateizeit benötigt eine reguläre Datei oder einen Ordner",
                "Setting FTP file times requires a regular file or directory",
            )));
        }
        if before.is_file && !lock(&self.owned_files).contains(&remote) {
            return Err(invalid(
                tr("FTP-Dateizeit regulärer Dateien darf nur am eigenen Uploadtemp geändert werden", "FTP file times for regular files can only be changed on the temporary upload created by this operation"),
            ));
        }
        // MFMT setzt UTC nach dem MFxx-Vertrag (u. a. ProFTPD mod_facts).
        // MDTM nach RFC 3659 bleibt eine reine Abfrage und ist kein Setterfallback.
        // Genau ein mutierender Versuch. Auch bei verlorener Antwort wird MFMT
        // niemals auf einer neuen Verbindung wiederholt; der vorhandene Temp-
        // oder bestätigte Ordnerkontext bleibt für die Zustandsklärung gebunden.
        let result = self.effect(|| {
            session
                .stream
                .custom_command(format!("MFMT {timestamp} {remote}"), &[Status::File])
                .map(|_| ())
                .map_err(mfmt_error)
        });
        if let Err(error) = result {
            if error.kind() == io::ErrorKind::Unsupported
                || crate::error_code(&error) == ErrorCode::PlanDrift
            {
                return Err(error);
            }
            return Err(mfmt_unclear(error, &remote));
        }
        let after = stat_remote(&mut session.stream, &remote)
            .map_err(|error| mfmt_unclear(error, &remote))?;
        if after.is_symlink
            || after.is_file != before.is_file
            || after.is_dir != before.is_dir
            || after.size != before.size
        {
            return Err(mfmt_unclear(
                invalid(tr(
                    "FTP-Zeitreadback meldet einen geänderten Eintrag",
                    "FTP time readback reported a changed entry",
                )),
                &remote,
            ));
        }
        if after.mtime != Some(mtime) {
            return Err(crate::content_sync::mtime_omission(if is_en() {
                format!("FTP/FTPS accepted MFMT for the requested file time {mtime} but returned {:?} on readback. The server cannot represent this time exactly", after.mtime)
            } else {
                format!("FTP/FTPS akzeptierte MFMT, liest die angeforderte Dateizeit {mtime} aber als {:?} zurück; der Server stellt diesen Zeitwert nicht exakt dar", after.mtime)
            }));
        }
        Ok(())
    }

    fn set_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        if !self.supports_mode_write() {
            return Err(read_only());
        }
        if mode & !0o777 != 0 {
            return Err(crate::content_sync::normal_mode_omission(tr("SITE CHMOD überträgt hier ausschließlich normale rwx-Rechte; setuid, setgid und sticky benötigen ihren getrennten Sonderbitvertrag", "SITE CHMOD sets only ordinary rwx permissions here. Setuid, setgid and sticky bits require their separate contract")));
        }
        self.check_ordinary_path(path, true)?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let before = stat_remote(&mut session.stream, &remote)?;
        if before.is_symlink || (!before.is_file && !before.is_dir) {
            return Err(invalid(tr(
                "FTP-Rechte benötigen eine reguläre Datei oder einen Ordner",
                "Setting FTP permissions requires a regular file or directory",
            )));
        }
        // Neue Dateien sind eigene Temps, neue Ordner werden postorder gesetzt.
        // Bestehende Ziele erreichen diesen privaten Setter nur über SetMode mit
        // bestätigtem Plan und unmittelbar frischen Inhalts-/Mode-/Elternbelegen.
        let result = self.effect(|| {
            session
                .stream
                .site(format!("CHMOD {mode:03o} {remote}"))
                .map(|_| ())
                .map_err(chmod_error)
        });
        if let Err(error) = result {
            if crate::content_sync::normal_mode_omission_reason(&error).is_some()
                || crate::error_code(&error) == ErrorCode::PlanDrift
            {
                return Err(error);
            }
            return Err(chmod_unclear(error, &remote));
        }
        let after = stat_remote(&mut session.stream, &remote)
            .map_err(|error| chmod_unclear(error, &remote))?;
        if after.is_symlink
            || after.is_file != before.is_file
            || after.is_dir != before.is_dir
            || after.size != before.size
        {
            return Err(chmod_unclear(
                invalid(tr(
                    "FTP-Rechtereadback meldet einen geänderten Eintrag",
                    "FTP permission readback reported a changed entry",
                )),
                &remote,
            ));
        }
        if after.mode != Some(mode) {
            return Err(crate::content_sync::normal_mode_omission(match after.mode {
                None => tr("FTP/FTPS bestätigte SITE CHMOD, liefert aber kein unix.mode im vollständigen MLSD-Readback; normale Rechte sind nicht exakt überprüfbar", "FTP/FTPS confirmed SITE CHMOD but did not return unix.mode in the complete MLSD readback. Ordinary permissions cannot be verified exactly").into(),
                Some(actual) => if is_en() { format!("FTP/FTPS confirmed SITE CHMOD {mode:03o} but returned unix.mode={actual:03o} on readback. The server cannot represent the requested ordinary permissions exactly") } else { format!("FTP/FTPS bestätigte SITE CHMOD {mode:03o}, liest aber unix.mode={actual:03o} zurück; der Server stellt die angeforderten normalen Rechte nicht exakt dar") },
            }));
        }
        Ok(())
    }

    fn set_metadata_normal_mode(&self, path: &Path, mode: u32) -> io::Result<()> {
        self.set_mode(path, mode)
    }

    fn set_interactive_mode(&self, path: &Path, expected: &Entry, mode: u32) -> io::Result<Entry> {
        if !self.supports_mode_write() || mode & !0o777 != 0 {
            return Err(invalid(tr(
                "Ungültige gewöhnliche FTP-/FTPS-Rechteänderung",
                "Invalid interactive FTP/FTPS permission change",
            )));
        }
        self.check_ordinary_path(path, true)?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let (before, full_mode) = stat_remote_full_mode(&mut session.stream, &remote)?;
        if before.is_symlink
            || (!before.is_file && !before.is_dir)
            || !crate::file_properties::same_observation(expected, &before)
        {
            return Err(crate::real_mode::plan_drift(tr(
                "FTP-Objekt änderte sich vor SITE CHMOD",
                "The FTP object changed before SITE CHMOD",
            )));
        }
        let requested = full_mode & 0o7000 | mode;
        let attempted = requested != full_mode;
        if attempted {
            self.check_preparation_cancel()?;
            let result = self.effect(|| {
                session
                    .stream
                    .site(format!("CHMOD {requested:04o} {remote}"))
                    .map(|_| ())
                    .map_err(chmod_error)
            });
            if let Err(error) = result {
                if crate::content_sync::normal_mode_omission_reason(&error).is_some()
                    || crate::error_code(&error) == ErrorCode::PlanDrift
                {
                    return Err(error);
                }
                return Err(chmod_unclear(error, &remote));
            }
        }
        let checked = (|| {
            self.check_ordinary_path(path, true)?;
            let (actual, actual_mode) = stat_remote_full_mode(&mut session.stream, &remote)?;
            let mut changed = expected.clone();
            changed.mode = Some(mode);
            if actual_mode != requested
                || !crate::file_properties::same_observation(&changed, &actual)
            {
                return Err(crate::real_mode::plan_drift(tr(
                    "FTP-Rechte oder Objektfakten nach SITE CHMOD abweichend",
                    "FTP permissions or object facts differ after SITE CHMOD",
                )));
            }
            Ok(actual)
        })();
        checked.map_err(|error| {
            if attempted {
                chmod_unclear(error, &remote)
            } else {
                error
            }
        })
    }

    fn remove_file(&self, path: &Path) -> io::Result<()> {
        self.reject_directory_content()?;
        self.operation()?;
        self.check_ordinary_path(path, true)?;
        if self.capabilities().permanent_delete {
            let remote = self.remote_path(path)?;
            let mut session = self.fresh_session()?;
            let intent = self.intent(&remote, "delete", &[&remote])?;
            self.track_intent(intent.clone())?;
            self.effect(|| session.stream.rm(&remote).map_err(ftp_error))
                .map_err(|error| intent_unclear(&intent, error))?;
            return require_absent_after_delete(&mut session.stream, &remote)
                .map_err(|error| intent_unclear(&intent, error));
        }
        let remote = self.remote_path(path)?;
        if !lock(&self.owned_files).contains(&remote) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "FTPS-Cleanup darf nur eine in diesem Prozess angelegte Temp-Datei entfernen",
                    "FTPS cleanup may only remove a temporary file created by this process",
                ),
            ));
        }
        let mut session = self.fresh_session()?;
        let intent = self.intent(&remote, "delete", &[&remote])?;
        self.track_intent(intent.clone())?;
        self.effect(|| session.stream.rm(&remote).map_err(ftp_error))
            .map_err(|error| intent_unclear(&intent, error))?;
        require_absent_after_delete(&mut session.stream, &remote)
            .map_err(|error| intent_unclear(&intent, error))?;
        lock(&self.owned_files).remove(&remote);
        Ok(())
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        self.reject_directory_content()?;
        self.operation()?;
        self.require_permanent_delete()?;
        for listed in self.list_complete(path)?.entries {
            let child = path.join(&listed.entry.name);
            if listed.entry.is_dir && !listed.entry.is_symlink {
                self.remove_dir_all(&child)?;
            } else if listed.entry.is_file && !listed.entry.is_symlink {
                self.remove_file(&child)?;
            } else {
                return Err(invalid(tr(
                    "FTPS-Dauerlöschen traf einen Symlink oder Spezialeintrag",
                    "FTPS permanent deletion encountered a symbolic link or special entry",
                )));
            }
        }
        self.remove_dir(path)
    }

    fn remove_dir(&self, path: &Path) -> io::Result<()> {
        self.check_ordinary_path(path, true)?;
        self.require_permanent_delete()?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let intent = self.intent(&remote, "delete", &[&remote])?;
        self.track_intent(intent.clone())?;
        self.effect(|| session.stream.rmdir(&remote).map_err(ftp_error))
            .map_err(|error| intent_unclear(&intent, error))?;
        require_absent_after_delete(&mut session.stream, &remote)
            .map_err(|error| intent_unclear(&intent, error))
    }

    fn remove_move_empty_dir_best_effort(&self, path: &Path) -> io::Result<()> {
        if self.ordinary_root.is_some() || !self.directories_only() {
            return self.remove_dir(path);
        }
        let proof = self.require_directory_proof(path)?;
        let remote = self.remote_path(path)?;
        let mut session = self.fresh_session()?;
        let entry = stat_remote(&mut session.stream, &remote)?;
        if !entry.is_dir || entry.is_symlink {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Move-Quelle ist kein echter Ordner mehr",
                "The FTPS move source is no longer a real directory",
            )));
        }
        if !list_remote_directory(&mut session.stream, &remote)?.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::DirectoryNotEmpty,
                tr(
                    "FTPS-Move-Quellordner ist nicht mehr leer",
                    "The FTPS move source directory is no longer empty",
                ),
            ));
        }
        let intent = self.intent(&remote, "delete", &[&remote])?;
        self.track_intent(intent.clone())?;
        let state = lock(&self.state);
        let operation = self.operation_in_state(&state)?;
        if lock(&operation.directory_proof).as_ref() != Some(&proof) {
            return Err(crate::real_mode::plan_drift(tr(
                "FTPS-Ordnerbeleg wechselte vor RMD",
                "The FTPS directory proof changed before RMD",
            )));
        }
        session
            .stream
            .rmdir(&remote)
            .map_err(ftp_error)
            .map_err(|error| intent_unclear(&intent, error))?;
        drop(state);
        require_absent_after_delete(&mut session.stream, &remote)
            .map_err(|error| intent_unclear(&intent, error))
    }

    fn rename(&self, _from: &Path, _to: &Path) -> io::Result<()> {
        Err(read_only())
    }

    fn rename_noreplace(&self, from: &Path, to: &Path) -> io::Result<()> {
        let (directory, proof) = self.require_rename(from, to)?;
        let from = self.remote_path(from)?;
        let to = self.remote_path(to)?;
        let intent = self.intent(&to, "rename", &[&from, &to])?;
        self.track_intent(intent.clone())?;
        let mut state = lock(&self.state);
        self.operation_in_state(&state)?;
        self.validate_rename_proof(&state, directory, &proof)?;
        if let Err(error) = state.session.stream.rename(&from, &to) {
            // Der Aufrufer unterscheidet eine späte Kollision an `AlreadyExists` und
            // bietet dann den Kollisionsdialog an. FTP hat dafür keinen eigenen Code:
            // Ein abgelehntes RNTO kommt als 550 oder 553 zurück und würde sonst als
            // unspezifische Pfadablehnung erscheinen. Ein frisches Elternlisting
            // klärt den Unterschied positiv, statt ihn aus einem Fehlertext zu raten.
            let error = ftp_error(error);
            if collision_at(&mut state.session.stream, &to).unwrap_or(false) {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    tr(
                        "FTPS-Zielname entstand zwischen Vorschau und Umbenennung",
                        "The FTPS destination name appeared between preview and rename",
                    ),
                ));
            }
            return Err(error);
        }
        let mut owned = lock(&self.owned_files);
        if owned.remove(&from) {
            owned.insert(to);
        }
        Ok(())
    }

    fn rename_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.check_ordinary_path(from, true)?;
        self.check_ordinary_path(to, true)?;
        if self.ordinary_root.is_none() {
            self.reject_directory_content()?;
        }
        // Best-Effort-Umbenennung: exakt ein RNFR/RNTO auf der gehaltenen Sitzung.
        // Die Kollisionsprüfung (frisches Elternlisting) und der Readback liegen
        // beim Aufrufer; hier gibt es bewusst weder Wiederholung noch Fallback.
        self.require_plain_rename()?;
        let expected = if self.ordinary_root.is_some() {
            Some(self.stat(from)?)
        } else {
            None
        };
        let source_path = from.to_path_buf();
        let target_path = to.to_path_buf();
        let from = self.remote_path(from)?;
        let to = self.remote_path(to)?;
        let intent = self.intent(&to, "rename", &[&from, &to])?;
        self.track_intent(intent.clone())?;
        let mut state = lock(&self.state);
        self.operation_in_state(&state)?;
        state
            .session
            .stream
            .rename(&from, &to)
            .map_err(ftp_error)
            .map_err(|error| {
                crate::error::with_recovery_paths(
                    error,
                    &[
                        from.clone(),
                        to.clone(),
                        intent.path().to_string_lossy().into_owned(),
                    ],
                )
            })?;
        drop(state);
        if let Some(expected) = expected {
            let readback = (|| -> io::Result<()> {
                self.check_ordinary_path(&target_path, true)?;
                match self.stat(&source_path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Ok(_) => {
                        return Err(invalid(tr(
                            "FTP-Movequelle ist nach Rename noch sichtbar",
                            "The FTP move source is still visible after rename",
                        )))
                    }
                    Err(error) => return Err(error),
                }
                let actual = self.stat(&target_path)?;
                if actual.is_symlink
                    || actual.is_dir != expected.is_dir
                    || actual.is_file != expected.is_file
                    || (actual.is_file && actual.size != expected.size)
                    || (self.content_sync_metadata
                        && (actual.mtime != expected.mtime || actual.mode != expected.mode))
                {
                    return Err(invalid(tr(
                        "FTP-Moveziel stimmt nicht mit dem Quellbeleg überein",
                        "The FTP move destination does not match the source proof",
                    )));
                }
                Ok(())
            })();
            readback.map_err(|error| intent_unclear(&intent, error))?;
        }
        let mut owned = lock(&self.owned_files);
        if owned.remove(&from) {
            owned.insert(to);
        }
        Ok(())
    }

    fn rename_replace_plain_once(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.check_ordinary_path(from, true)?;
        self.check_ordinary_path(to, true)?;
        self.require_file_replace()?;
        let expected_mtime = if self.content_sync_metadata {
            Some({
                let entry = self.stat(from)?;
                (entry.mtime, entry.mode)
            })
        } else {
            None
        };
        let target = to.to_path_buf();
        let from = self.remote_path(from)?;
        let to = self.remote_path(to)?;
        let intent = self.intent(&to, "rename", &[&from, &to])?;
        self.track_intent(intent.clone())?;
        let mut state = lock(&self.state);
        self.operation_in_state(&state)?;
        state
            .session
            .stream
            .rename(&from, &to)
            .map_err(ftp_error)
            .map_err(|error| intent_unclear(&intent, error))?;
        drop(state);
        if let Some(expected) = expected_mtime {
            let actual = self
                .stat(&target)
                .map_err(|error| intent_unclear(&intent, error))?;
            if (actual.mtime, actual.mode) != expected {
                return Err(intent_unclear(
                    &intent,
                    invalid(tr(
                        "FTP-Zeitwert oder Rechte änderten sich beim abschließenden Rename",
                        "The FTP time or permissions changed during the final rename",
                    )),
                ));
            }
        }
        let mut owned = lock(&self.owned_files);
        owned.remove(&from);
        Ok(())
    }

    fn metadata_manifest(&self, path: &Path) -> io::Result<crate::metadata::MetadataManifest> {
        let entry = self.stat(path)?;
        crate::metadata::MetadataManifest::new(
            None,
            entry.mode.unwrap_or_default() & 0o7777,
            None,
            vec![],
            None,
            None,
            None,
        )
    }
    fn metadata_capabilities(&self, _root: &Path) -> io::Result<MetadataCapabilities> {
        Ok(MetadataCapabilities {
            owner: Capability::Unsupported,
            special_mode_bits: Capability::Unsupported,
            acl_model: AclModel::Unsupported,
            acl: crate::metadata::Capability::Unknown,
            xattrs: Capability::Unsupported,
            resource_fork: Capability::Unsupported,
            named_streams: Capability::Unsupported,
            sparse_extents: Capability::Unsupported,
            hardlinks: Capability::Unsupported,
        })
    }

    fn root_identity(&self, path: &Path) -> io::Result<crate::real_mode::RootIdentity> {
        let entry = self.stat(path)?;
        if !entry.is_dir || entry.is_symlink {
            return Err(invalid(tr(
                "FTPS-Root-Identität benötigt ein Verzeichnis",
                "The FTPS root identity requires a directory",
            )));
        }
        Ok(crate::real_mode::RootIdentity::Ftps(FtpsRootIdentity {
            server: self.identity(),
            virtual_root: normalize_virtual_path(path)?,
            session_generation: self.session_generation(),
        }))
    }
}

struct FtpsRead {
    session: Option<RustlsFtpStream>,
    data: Option<Box<dyn Read + Send>>,
    finished: bool,
}

impl FtpsRead {
    fn finish(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        let data = self.data.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr("FTPS-Datenstrom fehlt", "The FTPS data stream is missing"),
            )
        })?;
        let session = self.session.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr(
                    "FTPS-Kontrollsitzung fehlt",
                    "The FTPS control session is missing",
                ),
            )
        })?;
        session.finalize_retr_stream(data).map_err(ftp_error)?;
        self.finished = true;
        Ok(())
    }
}

impl Read for FtpsRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.finished {
            return Ok(0);
        }
        let count = self
            .data
            .as_mut()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    tr("FTPS-Datenstrom fehlt", "The FTPS data stream is missing"),
                )
            })?
            .read(buffer)?;
        if count == 0 {
            self.finish()?;
        }
        Ok(count)
    }
}

impl Drop for FtpsRead {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

struct FtpsWrite {
    session: Option<RustlsFtpStream>,
    data: Option<Box<dyn FtpsDataStream>>,
    unique: String,
    target: String,
    owned_path: String,
    owned_files: Arc<Mutex<BTreeSet<String>>>,
    finished: bool,
    failed: bool,
    intent: Option<Arc<crate::local_staging::RemoteTempIntent>>,
    binding: Option<FtpsVfs>,
    file_proof: Option<RenameProof>,
}

impl FtpsWrite {
    fn unclear(&self, error: io::Error) -> io::Error {
        let parent = Path::new(&self.owned_path)
            .parent()
            .expect("Verified destination path");
        let unique = parent.join(&self.unique).to_string_lossy().into_owned();
        let mut paths = vec![unique.clone(), self.owned_path.clone()];
        if let Some(intent) = &self.intent {
            paths.push(intent.path().to_string_lossy().into_owned());
        }
        crate::error::with_recovery_paths(
            coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                "FTPS upload completion was not confirmed; remaining STOU entry {unique}, requested name {}: {error}",
                self.owned_path
            )
                } else {
                    format!(
                "FTPS-Uploadabschluss nicht bestätigt; STOU-Rest {unique}, angeforderter Name {}: {error}",
                self.owned_path
            )
                },
            ),
            &paths,
        )
    }

    fn finish(&mut self) -> io::Result<()> {
        if self.finished {
            return Ok(());
        }
        let data = self.data.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr("FTPS-Datenstrom fehlt", "The FTPS data stream is missing"),
            )
        })?;
        let session = self.session.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr(
                    "FTPS-Kontrollsitzung fehlt",
                    "The FTPS control session is missing",
                ),
            )
        })?;
        if let Err(error) = finish_put(session, data) {
            return Err(self.unclear(error));
        }
        let session = self
            .session
            .as_mut()
            .expect("The control session was checked above");
        // Erst nach abgeschlossenem Datenkanal wird der serverseitig eindeutige
        // STOU-Name an den angeforderten Namen gehängt. Bei bewiesenem No-Replace
        // kann dieses RNTO nichts ersetzen; auf Best-Effort-Servern hat
        // `open_write_new` den angeforderten Namen unmittelbar vorher als frei
        // geprüft, und der Aufrufer trägt den eigentlichen Ziel-Commit getrennt
        // über den Best-Effort-Weg mit frischem Listing und Readback.
        let rename = if let Some(binding) = &self.binding {
            let state = lock(&binding.state);
            binding.operation_in_state(&state).and_then(|_| {
                let proof = self.file_proof.as_ref().ok_or_else(|| {
                    capability_probe_required(tr(
                        "FTPS-Datenstrom verlor seinen Dateibeleg",
                        "The FTPS data stream lost its file proof",
                    ))
                })?;
                binding.validate_file_proof(&state, proof, &self.owned_path)?;
                session
                    .rename(&self.unique, &self.target)
                    .map_err(ftp_error)
            })
        } else {
            session
                .rename(&self.unique, &self.target)
                .map_err(ftp_error)
        };
        if let Err(error) = rename {
            // Eine verlorene RNTO-Antwort kann bereits den Zielnamen erzeugt
            // haben. Weder ihn noch einen inzwischen fremden STOU-Namen löschen.
            return Err(self.unclear(error));
        }
        lock(&self.owned_files).insert(self.owned_path.clone());
        self.finished = true;
        Ok(())
    }
}

impl Write for FtpsWrite {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        if self.failed {
            return Err(self.unclear(io::Error::other(tr(
                "Schreibstrom hatte bereits einen Fehler",
                "The write stream had already failed",
            ))));
        }
        if self.finished {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                tr(
                    "FTPS-Schreibstrom ist bereits abgeschlossen",
                    "The FTPS write stream has already finished",
                ),
            ));
        }
        let result = self
            .data
            .as_mut()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::BrokenPipe,
                    tr("FTPS-Datenstrom fehlt", "The FTPS data stream is missing"),
                )
            })?
            .write(buffer);
        match result {
            Ok(count) => Ok(count),
            Err(error) => {
                self.failed = true;
                Err(self.unclear(error))
            }
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.failed {
            return Err(self.unclear(io::Error::other(tr(
                "Schreibstrom hatte bereits einen Fehler",
                "The write stream had already failed",
            ))));
        }
        let result = self.finish();
        self.failed |= result.is_err();
        result
    }
}

impl Drop for FtpsWrite {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        // ABOR darf einen begonnenen Stream beenden, gibt aber kein Löschrecht
        // für einen anschließend möglicherweise ausgetauschten STOU-Namen.
        // Unvollständige Inhalte bleiben für die Recovery erhalten.
        if let (Some(session), Some(data)) = (self.session.as_mut(), self.data.take()) {
            let _ = session.abort(data);
        }
    }
}

trait FtpsDataStream: Read + Write + Send {
    fn shutdown_write(&mut self) -> io::Result<()>;

    #[cfg(test)]
    fn socket(&self) -> &TcpStream;
}

impl<T> FtpsDataStream for suppaftp::DataStream<T>
where
    T: suppaftp::TlsStream<InnerStream = rustls::StreamOwned<rustls::ClientConnection, TcpStream>>
        + Send,
{
    fn shutdown_write(&mut self) -> io::Result<()> {
        self.flush()?;
        if let suppaftp::DataStream::Ssl(tls) = self {
            let stream = tls.mut_ref();
            stream.conn.send_close_notify();
            while stream.conn.wants_write() {
                if stream.conn.write_tls(&mut stream.sock)? == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
            }
            stream.sock.flush()?;
        }
        self.get_ref().shutdown(std::net::Shutdown::Write)
    }

    #[cfg(test)]
    fn socket(&self) -> &TcpStream {
        self.get_ref()
    }
}

/// Ermittelt ausschließlich das öffentliche Zertifikat des expliziten TLS-Kanals.
/// Es folgen weder Anmeldung noch Dateibefehl. Der Aufrufer muss den Fingerabdruck
/// außerhalb dieser Verbindung prüfen, bevor er ihn in ein Profil übernimmt.
pub fn discover_ftps_certificate(host: &str, port: u16) -> io::Result<FtpsCertificatePin> {
    inspect_ftps_certificate(host, port, false)
}

/// Prüft öffentliche Kette, Gültigkeit und Hostnamen ohne Anmeldung oder Dateibefehl.
pub fn verify_ftps_certificate(host: &str, port: u16) -> io::Result<FtpsCertificatePin> {
    inspect_ftps_certificate(host, port, true)
}

fn inspect_ftps_certificate(
    host: &str,
    port: u16,
    verify_public: bool,
) -> io::Result<FtpsCertificatePin> {
    validate_endpoint(host, port)?;
    let observed = Arc::new(Mutex::new(None));
    let mut verifier = PinnedCertificateVerifier::discovery(observed.clone());
    if verify_public {
        verifier.webpki = Some(public_certificate_verifier()?);
    }
    let verifier = Arc::new(verifier);
    let config = tls_config(verifier.clone())?;
    let (plain, _welcome) = connect_plain(std::iter::once(host), port)?;
    let mut secured = plain
        .into_secure(RustlsConnector::from(config), host)
        .map_err(|error| certificate_handshake_error(error, &verifier))?;
    secured.noop().map_err(ftp_error)?;
    let digest = lock(&observed).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr("FTPS-Zertifikat fehlt", "The FTPS certificate is missing"),
        )
    })?;
    Ok(FtpsCertificatePin { sha256: digest })
}

fn connect_once(
    config: &FtpsConnectionConfig,
    secrets: &dyn SecretResolver,
) -> io::Result<FtpsSession> {
    config.validate()?;
    let (plain, welcome) = connect_plain(config.candidate_hosts(), config.port)?;
    let (mut stream, certificate, data_tls) = match config.transport_security {
        FtpTransportSecurity::Plaintext => (plain, None, None),
        FtpTransportSecurity::ExplicitTls => {
            let policy = config.certificate_policy.ok_or_else(|| {
                invalid(tr(
                    "FTPS-Zertifikatsrichtlinie fehlt",
                    "The FTPS certificate policy is missing",
                ))
            })?;
            let verifier = Arc::new(if policy == FtpsCertificatePolicy::WebPki {
                PinnedCertificateVerifier::public()?
            } else {
                let certificate = config.certificate.as_ref().ok_or_else(|| {
                    invalid(tr(
                        "FTPS-Zertifikat fehlt",
                        "The FTPS certificate is missing",
                    ))
                })?;
                PinnedCertificateVerifier::new(certificate.sha256, policy)?
            });
            let tls = tls_config(verifier.clone())?;
            let stream = plain
                .into_secure(RustlsConnector::from(tls.clone()), &config.host)
                .map_err(|error| certificate_handshake_error(error, &verifier))?;
            // Ein Profilpin ist Vertrauenskonfiguration. Laufende Pläne und
            // Reconnects binden dagegen das tatsächlich geprüfte Zertifikat.
            let sha256 = lock(&verifier.observed).ok_or_else(|| {
                invalid(tr(
                    "FTPS-Zertifikat fehlt nach TLS-Handshake",
                    "The FTPS certificate is missing after the TLS handshake",
                ))
            })?;
            (stream, Some(FtpsCertificatePin { sha256 }), Some(tls))
        }
    };
    let password: SecretString = secrets.resolve(&config.password_reference)?;
    stream
        .login(config.username.as_str(), password.expose())
        .map_err(ftp_error)?;
    stream.set_mode(Mode::ExtendedPassive);
    stream.transfer_type(FileType::Binary).map_err(ftp_error)?;
    let features = stream.feat().map_err(ftp_error)?;
    if !features.contains_key("MLST") || !features.contains_key("UTF8") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "FTPS-Server muss MLST/MLSD und UTF8 über FEAT ausweisen",
                "The FTPS server must advertise MLST/MLSD and UTF8 through FEAT",
            ),
        ));
    }
    // RFC 2640 weist UTF-8 über FEAT aus. Server mit bereits aktivem UTF-8
    // können den zusätzlichen Kompatibilitätsbefehl ablehnen. Namen werden
    // weiterhin strikt als UTF-8 gelesen und vollständig geprüft.
    if let Err(error) = stream.opts("UTF8", Some("ON")) {
        if !optional_opts_rejection(&error) {
            return Err(ftp_error(error));
        }
    }
    // RFC 3659 garantiert nicht, dass alle angebotenen MLST-Fakten standardmäßig
    // aktiv sind. Ohne diese Auswahl liefern manche korrekten Server nur Namen,
    // obwohl sie Typ, Größe und Änderungszeit unterstützen. Server ohne Faktenliste
    // (darunter libunftp) liefern dagegen bereits vollständige Standardwerte, kennen
    // OPTS MLST aber nicht. Deshalb senden wir die Auswahl nur, wenn FEAT alle
    // benötigten Fakten ausdrücklich anbietet und mindestens eine davon deaktiviert.
    // `OPTS MLST` bleibt dabei ein optionaler Befehl: Eine reine Protokollablehnung
    // (z. B. 500/502 „not implemented") darf den Verbindungsaufbau nicht scheitern
    // lassen — der strenge MLSD-Parser erzwingt Typ, Größe und Modify weiterhin
    // fail-closed je Zeile, fehlende Fakten scheitern also sichtbar beim ersten
    // Listing. Nur Transport-/Verbindungsfehler bleiben harte Fehler.
    if mlst_facts_need_selection(&features) {
        if let Err(error) = stream.opts("MLST", Some(REQUIRED_MLST_FACTS)) {
            if !optional_opts_rejection(&error) {
                return Err(ftp_error(error));
            }
        }
    }
    stream.cwd(&config.requested_root).map_err(ftp_error)?;
    let canonical_root = normalize_server_root(&stream.pwd().map_err(ftp_error)?)?;
    let identity = FtpsServerIdentity {
        host: config.normalized_host(),
        port: config.port,
        transport_security: config.transport_security,
        certificate,
        canonical_root,
        features_digest: features_digest(&features)?,
        welcome_digest: welcome_identity_digest(&welcome),
        legacy_welcome_digest: legacy_welcome_identity_digest(&welcome),
    };
    identity.validate()?;
    let read_mlst_facts = content_read::mlst_read_facts(&features);
    Ok(FtpsSession {
        stream,
        identity,
        data_tls,
        rest_stream_supported: resume::supports_rest_stream(&features),
        resume_supported: resume::supports_resume(&features),
        read_mlst_facts,
        mode_facts_selected: false,
    })
}

fn connect_plain<'host>(
    hosts: impl IntoIterator<Item = &'host str>,
    port: u16,
) -> io::Result<(RustlsFtpStream, Vec<u8>)> {
    let mut last = None;
    for host in hosts {
        validate_endpoint(host, port)?;
        let addresses = match (host, port).to_socket_addrs() {
            Ok(addresses) => addresses,
            Err(error) => {
                last = Some(error);
                continue;
            }
        };
        for address in addresses {
            match TcpStream::connect_timeout(&address, CONNECT_TIMEOUT) {
                Ok(tcp) => {
                    tcp.set_read_timeout(Some(IO_TIMEOUT))?;
                    tcp.set_write_timeout(Some(IO_TIMEOUT))?;
                    // `suppaftp` speichert den Willkommenstext nur als UTF-8-
                    // `String`. RFC-konformes obs-text würde dort zu `None` und
                    // damit früher zum Digest der leeren Eingabe. `peek` liest die
                    // vollständige Antwort dagegen roh und ohne sie dem eigentlichen
                    // FTP-Parser wegzunehmen.
                    let welcome = peek_welcome_response(&tcp)?;
                    let stream = RustlsFtpStream::connect_with_stream(tcp).map_err(ftp_error)?;
                    return Ok((stream, welcome));
                }
                Err(error) => last = Some(error),
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            tr("FTPS-Host fehlt", "The FTPS host is missing"),
        )
    }))
}

/// Liest die erste vollständige FTP-Antwort mit `MSG_PEEK`, also ohne Bytes aus
/// dem Kontrollstrom zu verbrauchen. Einzeilige und mehrzeilige RFC-959-Antworten
/// werden begrenzt; unvollständige oder übergroße Banner stoppen vor der Anmeldung.
fn peek_welcome_response(stream: &TcpStream) -> io::Result<Vec<u8>> {
    let deadline = Instant::now() + IO_TIMEOUT;
    let mut buffer = vec![0_u8; MAX_WELCOME_BYTES];
    loop {
        let read = stream.peek(&mut buffer)?;
        if read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                tr(
                    "FTP-Server schloss die Verbindung vor dem Willkommenstext",
                    "The FTP server closed the connection before sending its welcome message",
                ),
            ));
        }
        if let Some(end) = ftp_response_end(&buffer[..read]) {
            return Ok(buffer[..end].to_vec());
        }
        if read == buffer.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "FTP-Willkommenstext überschreitet die Größenbegrenzung",
                    "The FTP welcome message exceeds the size limit",
                ),
            ));
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                tr(
                    "FTP-Willkommenstext blieb unvollständig",
                    "The FTP welcome message was incomplete",
                ),
            ));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn ftp_response_end(bytes: &[u8]) -> Option<usize> {
    let first_end = bytes.iter().position(|byte| *byte == b'\n')? + 1;
    if bytes.len() < 4 || !bytes[..3].iter().all(u8::is_ascii_digit) || bytes[3] != b'-' {
        return Some(first_end);
    }
    let status = &bytes[..3];
    let mut start = first_end;
    while start < bytes.len() {
        let end = start + bytes[start..].iter().position(|byte| *byte == b'\n')? + 1;
        if end - start >= 4 && &bytes[start..start + 3] == status && bytes[start + 3] == b' ' {
            return Some(end);
        }
        start = end;
    }
    None
}

fn welcome_identity_digest(raw: &[u8]) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"doppeldecker:ftp-welcome:v2\0");
    hasher.update(&(raw.len() as u64).to_le_bytes());
    hasher.update(raw);
    *hasher.finalize().as_bytes()
}

fn legacy_welcome_identity_digest(raw: &[u8]) -> [u8; 32] {
    // Bis Schema 1 verwendete `suppaftp` den als UTF-8 gelesenen, am Ende
    // getrimmten vollständigen Antworttext; ungültiges UTF-8 fiel auf den leeren
    // Text zurück. Der Beleg wird nur zur Migration bereits authentisierter alter
    // Bindungen berechnet, nie als aktuelle Serveridentität.
    let legacy = std::str::from_utf8(raw)
        .map(str::trim_end)
        .unwrap_or_default();
    *blake3::hash(legacy.as_bytes()).as_bytes()
}

fn start_stou(stream: &mut RustlsFtpStream) -> io::Result<(String, Box<dyn FtpsDataStream>)> {
    let (response, data) = stream
        .custom_data_command("STOU", &[Status::AboutToSend, Status::AlreadyOpen])
        .map_err(|error| match error {
            FtpError::UnexpectedResponse(ref response)
                if matches!(response.status.code(), 500 | 501 | 502 | 504) =>
            {
                coded_error(
                    io::ErrorKind::Unsupported,
                    ErrorCode::Unsupported,
                    tr(
                        "FTP-/FTPS-Server lehnte STOU vor der Datenwirkung ab",
                        "The FTP/FTPS server rejected STOU before any data was written",
                    ),
                )
            }
            other => ftp_error(other),
        })?;
    let body = std::str::from_utf8(&response.body)
        .map_err(|_| {
            invalid(tr(
                "FTPS-STOU-Antwort ist nicht UTF-8",
                "The FTPS STOU response is not UTF-8",
            ))
        })?
        .trim();
    // Manche Server liefern im Response-Body zusätzlich den dreistelligen FTP-
    // Statuscode. Er gehört nicht zum ausgehandelten eindeutigen Dateinamen.
    let body = body
        .split_once(' ')
        .filter(|(prefix, _)| prefix.len() == 3 && prefix.bytes().all(|byte| byte.is_ascii_digit()))
        .map_or(body, |(_, remainder)| remainder.trim());
    let body = body
        .strip_prefix("FILE:")
        .or_else(|| body.strip_prefix("File:"))
        .unwrap_or(body)
        .trim();
    let name = body
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .unwrap_or(body);
    validate_name(name)?;
    Ok((name.to_owned(), Box::new(data)))
}

fn finish_put(stream: &mut RustlsFtpStream, mut data: Box<dyn FtpsDataStream>) -> io::Result<()> {
    // Ein Drop mit ungelesenen TLS-Sessiontickets kann TCP-RST senden und dabei
    // sogar das schon geschriebene close_notify verwerfen. Erst das Schreibende
    // ausdrücklich melden, dann die Kontrollantwort bei gehaltenem Lesekanal
    // abwarten. finalize_put_stream darf hier nur die Leihgabe verwerfen: Der
    // Datenstrom bleibt bis zur Antwort erhalten, ohne einen Upload zu wiederholen.
    data.shutdown_write()?;
    stream.finalize_put_stream(&mut data).map_err(ftp_error)
}

fn store_unique_bytes(
    stream: &mut RustlsFtpStream,
    bytes: &[u8],
    owned: &mut BTreeMap<String, blake3::Hash>,
    intent: Option<(&crate::local_staging::RemoteTempIntent, &str)>,
) -> io::Result<String> {
    if let Some((intent, _)) = intent {
        intent.ftps_stou_pending()?;
    }
    let (name, data) = start_stou(stream)?;
    // Der bestätigte eindeutige Name wird vor dem ersten Inhaltsbyte vermerkt.
    // Auch ein Teiltransfer darf nur bei exakt passendem vollständigem Hash
    // bereinigt werden; ein verlorener STOU-Name erzeugt kein Löschrecht.
    owned.insert(name.clone(), blake3::hash(bytes));
    if let Some((intent, base)) = intent {
        intent
            .ftps_stou_name(Path::new(&join_server_path(base, &name)))
            .map_err(|error| intent_unclear(intent, error))?;
    }
    write_unique_contents(stream, &name, data, bytes)?;
    Ok(name)
}

fn write_unique_contents(
    stream: &mut RustlsFtpStream,
    name: &str,
    mut data: Box<dyn FtpsDataStream>,
    bytes: &[u8],
) -> io::Result<()> {
    let write = data.write_all(bytes).and_then(|_| data.flush());
    let close = finish_put(stream, data);
    let errors = [
        (tr("Schreiben/Flush", "write/flush"), write),
        (tr("Abschluss", "completion"), close),
    ]
    .into_iter()
    .filter_map(|(phase, result)| {
        result.err().map(|error| {
            coded_error(
                error.kind(),
                crate::error_code(&error),
                if is_en() {
                    format!("FTPS STOU {phase}, recovery name {name}: {error}")
                } else {
                    format!("FTPS-STOU {phase}, Recoveryname {name}: {error}")
                },
            )
        })
    })
    .collect();
    crate::remote::fold_cleanup_errors(errors)
}

fn read_remote_hash(stream: &mut RustlsFtpStream, path: &str) -> io::Result<blake3::Hash> {
    let mut data = stream.retr_as_stream(path).map_err(ftp_error)?;
    let mut hasher = blake3::Hasher::new();
    let read = io::copy(&mut data, &mut hasher_writer(&mut hasher));
    let close = stream.finalize_retr_stream(data).map_err(ftp_error);
    let errors = [
        (tr("Inhalt", "content"), read.map(|_| ())),
        (tr("Abschluss", "completion"), close),
    ]
    .into_iter()
    .filter_map(|(phase, result)| {
        result.err().map(|error| {
            coded_error(
                error.kind(),
                crate::error_code(&error),
                if is_en() {
                    format!("FTPS RETR {phase}, path {path}: {error}")
                } else {
                    format!("FTPS-RETR {phase}, Pfad {path}: {error}")
                },
            )
        })
    })
    .collect();
    crate::remote::fold_cleanup_errors(errors)?;
    Ok(hasher.finalize())
}

fn hasher_writer(hasher: &mut blake3::Hasher) -> impl Write + '_ {
    struct Writer<'a>(&'a mut blake3::Hasher);
    impl Write for Writer<'_> {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.0.update(buffer);
            Ok(buffer.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    Writer(hasher)
}

fn require_names(
    stream: &mut RustlsFtpStream,
    path: &str,
    present: &[&str],
    absent: &[&str],
) -> io::Result<()> {
    let names = list_remote_directory(stream, path)?
        .into_iter()
        .map(|item| item.entry.name)
        .collect::<BTreeSet<_>>();
    if present.iter().any(|name| !names.contains(*name))
        || absent.iter().any(|name| names.contains(*name))
    {
        return Err(invalid(if is_en() {
            format!(
            "FTPS namespace readback contradicts the expected result (present: {present:?}, absent: {absent:?}, read back: {names:?})"
        )
        } else {
            format!(
                "FTPS-Namespace-Readback widerspricht dem erwarteten Ergebnis \
             (vorhanden: {present:?}, abwesend: {absent:?}, gelesen: {names:?})"
            )
        }));
    }
    Ok(())
}

fn probe_cleanup_recovery(path: &str, error: impl std::fmt::Display) -> io::Error {
    crate::error::with_recovery_paths(
        coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!("FTPS probe cleanup could not confirm the contents belonged to this operation; recovery path {path}: {error}")
            } else {
                format!("FTPS-Probe-Cleanup erhält nicht eindeutig eigenen Bestand; Recoverypfad {path}: {error}")
            },
        ),
        &[path.to_owned()],
    )
}

fn intent_unclear(intent: &crate::local_staging::RemoteTempIntent, error: io::Error) -> io::Error {
    let mut paths = crate::error::recovery_paths(&error);
    let (intent_paths, unknown) = intent.ftps_recovery();
    paths.extend(intent_paths);
    crate::error::with_recovery_paths(
        coded_error(
            error.kind(),
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                    "The FTPS operation or intent completion was not confirmed{}: {error}",
                    if unknown { " (STOU name unknown)" } else { "" }
                )
            } else {
                format!(
                    "FTPS-Wirkung oder Intentabschluss nicht bestätigt{}: {error}",
                    if unknown { "; STOU-Name unbekannt" } else { "" }
                )
            },
        ),
        &paths,
    )
}

fn plan_probe_cleanup(
    entries: Vec<ProofListEntry>,
    owned: &BTreeMap<String, blake3::Hash>,
    base: &str,
) -> io::Result<Vec<ProofListEntry>> {
    for item in &entries {
        if !item.entry.is_file || item.entry.is_symlink || !owned.contains_key(&item.entry.name) {
            return Err(probe_cleanup_recovery(
                &join_server_path(base, &item.entry.name),
                tr(
                    "Unerwarteter Name oder Typ wurde nicht entfernt",
                    "An unexpected name or type was left in place",
                ),
            ));
        }
    }
    Ok(entries)
}

impl FtpsVfs {
    /// Eine verlorene MKD-Antwort kann schon Zustand hinterlassen haben. Ohne
    /// bestätigte Anlage entfernen wir nichts, lesen aber beide Wurzeln zurück.
    fn create_probe_directory(
        &self,
        session: &mut FtpsSession,
        root: &str,
        base: &str,
        intent: &crate::local_staging::RemoteTempIntent,
    ) -> io::Result<()> {
        match session.stream.mkdir(base).map_err(ftp_error) {
            Ok(()) => Ok(()),
            Err(error) => self.finish_probe(
                session,
                "FTPS-MKD",
                root,
                base,
                intent,
                ProbeOutcome {
                    result: Err(error),
                    cleanup: Ok(()),
                },
            ),
        }
    }

    /// Der Readback läuft auch nach Probe-/Cleanup-Fehlern. Fähigkeiten werden erst
    /// anschließend veröffentlicht; ein Fehler in der Profilwurzel darf den schon
    /// erfolgreichen Test im gewählten Ordner nicht als vollständig erscheinen lassen.
    fn finish_probe<T>(
        &self,
        session: &FtpsSession,
        provider: &str,
        root: &str,
        base: &str,
        intent: &crate::local_staging::RemoteTempIntent,
        outcome: ProbeOutcome<T>,
    ) -> io::Result<T> {
        let ProbeOutcome { result, cleanup } = outcome;
        let cleanup_succeeded = cleanup.is_ok();
        let result = crate::remote::combine_probe_outcome(provider, result, cleanup, base);
        let readback = self.verify_probe_absence(root, &session.identity, base);
        let cleared = cleanup_succeeded && readback.is_ok();
        let result = crate::remote::combine_probe_outcome(provider, result, readback, base);
        if cleared {
            let finish = intent
                .finish()
                .map_err(|error| intent_unclear(intent, error));
            let retired = finish.is_ok();
            let result = crate::remote::combine_probe_outcome(provider, result, finish, base);
            if retired {
                return result;
            }
            return result.map_err(|error| intent_unclear(intent, error));
        }
        result.map_err(|error| intent_unclear(intent, error))
    }

    fn verify_probe_absence(
        &self,
        root: &str,
        identity: &FtpsServerIdentity,
        base: &str,
    ) -> io::Result<()> {
        let profile_root = identity.canonical_root.as_str();
        let name = base.rsplit('/').next().unwrap_or(base);
        let mut errors = Vec::new();
        // Beide Listings werden unabhängig versucht. Ein Stat-/Listingfehler ist
        // kein Abwesenheitsbeweis, und Reste im Profilroot werden niemals blind gelöscht.
        for (label, path) in [
            (tr("gewählter Root", "selected root"), root),
            (tr("Profilroot", "profile root"), profile_root),
        ] {
            // Eine abgelehnte Datenverbindung kann den alten Kontrollkanal versetzen.
            // Jede Wurzel erhält deshalb eine eigene identitätsgebundene Lesesitzung.
            let listing = (|| {
                let mut readback = self.fresh_session()?;
                if readback.identity != *identity {
                    return Err(io::Error::new(
                        io::ErrorKind::Interrupted,
                        tr(
                            "FTPS-Identität wechselte vor der Restprüfung",
                            "The FTPS identity changed before the check for leftovers",
                        ),
                    ));
                }
                list_remote_directory(&mut readback.stream, path)
            })();
            match listing {
                Ok(entries) if entries.iter().any(|item| item.entry.name == name) => {
                    errors.push(coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                                "An FTPS probe entry remains in the {label}: {}",
                                join_server_path(path, name)
                            )
                        } else {
                            format!(
                                "FTPS-Probenrest im {label}: {}",
                                join_server_path(path, name)
                            )
                        },
                    ));
                }
                Ok(_) => {}
                Err(error) => errors.push(coded_error(
                    error.kind(),
                    crate::error_code(&error),
                    format!("{label} {path}: {error}"),
                )),
            }
        }
        crate::remote::fold_cleanup_errors(errors)
    }
}

fn cleanup_probe(
    stream: &mut RustlsFtpStream,
    root: &str,
    base: &str,
    owned: &BTreeMap<String, blake3::Hash>,
) -> io::Result<()> {
    cleanup_probe_entries(stream, root, base, owned, &BTreeSet::new())
}

fn cleanup_probe_entries(
    stream: &mut RustlsFtpStream,
    root: &str,
    base: &str,
    owned: &BTreeMap<String, blake3::Hash>,
    directories: &BTreeSet<String>,
) -> io::Result<()> {
    stream.cwd(base).map_err(ftp_error)?;
    let (owned_directories, files): (Vec<_>, Vec<_>) =
        raw_mlsd_current(stream)?.into_iter().partition(|item| {
            item.entry.is_dir && !item.entry.is_symlink && directories.contains(&item.entry.name)
        });
    let entries = plan_probe_cleanup(files, owned, base)?;
    // Auch bekannte Namen müssen noch den eigenen Probeinhalt tragen. Sämtliche
    // Prüfungen laufen vor dem ersten DELETE; ein fremder Eintrag bleibt erhalten.
    for item in &entries {
        let actual = read_remote_hash(stream, &item.entry.name)?;
        if Some(&actual) != owned.get(&item.entry.name) {
            return Err(probe_cleanup_recovery(
                &join_server_path(base, &item.entry.name),
                tr(
                    "Probeinhalt wurde ausgetauscht; nichts entfernt",
                    "The probe contents were replaced. Nothing was removed",
                ),
            ));
        }
    }
    for item in &owned_directories {
        let path = join_server_path(base, &item.entry.name);
        if !list_remote_directory(stream, &path)?.is_empty() {
            return Err(probe_cleanup_recovery(
                &path,
                tr(
                    "Probeordner enthält fremden Bestand",
                    "The probe directory contains entries created by another operation",
                ),
            ));
        }
    }
    stream.cwd(base).map_err(ftp_error)?;
    for item in entries {
        stream.rm(&item.entry.name).map_err(|error| {
            probe_cleanup_recovery(&join_server_path(base, &item.entry.name), ftp_error(error))
        })?;
    }
    for item in owned_directories {
        stream.rmdir(&item.entry.name).map_err(|error| {
            probe_cleanup_recovery(&join_server_path(base, &item.entry.name), ftp_error(error))
        })?;
    }
    stream.cwd(root).map_err(ftp_error)?;
    stream
        .rmdir(base)
        .map_err(|error| probe_cleanup_recovery(base, ftp_error(error)))
}

fn stat_remote(stream: &mut RustlsFtpStream, path: &str) -> io::Result<Entry> {
    let (parent, name) = split_server_path(path)?;
    list_remote_directory(stream, &parent)?
        .into_iter()
        .find(|item| item.entry.name == name)
        .map(|item| item.entry)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr("FTPS-Pfad fehlt", "The FTPS path is missing"),
            )
        })
}

fn stat_remote_full_mode(stream: &mut RustlsFtpStream, path: &str) -> io::Result<(Entry, u32)> {
    let (parent, name) = split_server_path(path)?;
    stream.cwd(&parent).map_err(ftp_error)?;
    let item = raw_mlsd_current_for(stream, true)?
        .into_iter()
        .find(|item| item.entry.name == name)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr(
                    "FTP-Rechteziel fehlt",
                    "The FTP permissions target is missing",
                ),
            )
        })?;
    let facts: BTreeMap<String, String> =
        serde_json::from_slice(item.provider_token.as_deref().ok_or_else(|| {
            invalid(tr(
                "FTP-Rechtefakten fehlen",
                "The FTP permission facts are missing",
            ))
        })?)
        .map_err(io::Error::other)?;
    let full_mode = facts
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("unix.mode"))
        .and_then(|(_, value)| u32::from_str_radix(value, 8).ok())
        .filter(|mode| mode & !0o7777 == 0)
        .ok_or_else(|| {
            invalid(tr(
                "FTP-Server meldet keine vollständigen Unix-Rechte; noch keine Änderung begonnen",
                "The FTP server does not report complete Unix permissions. No change was started",
            ))
        })?;
    Ok((item.entry, full_mode))
}

fn split_server_path(path: &str) -> io::Result<(String, String)> {
    let path = Path::new(path);
    let parent = path.parent().and_then(Path::to_str).ok_or_else(|| {
        invalid(tr(
            "FTPS-Pfad besitzt keinen Elternpfad",
            "The FTPS path has no parent",
        ))
    })?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| {
            invalid(tr(
                "FTPS-Pfad besitzt keinen UTF-8-Namen",
                "The FTPS path has no UTF-8 name",
            ))
        })?;
    validate_name(name)?;
    Ok((
        if parent.is_empty() { "/" } else { parent }.into(),
        name.into(),
    ))
}

/// Liegt am Zielnamen inzwischen wirklich ein Eintrag?
///
/// Nur ein vollständiges Elternlisting beantwortet das. Ein Fehler beim Listen
/// beantwortet es gar nicht — dann bleibt der ursprüngliche Fehler stehen.
fn collision_at(stream: &mut RustlsFtpStream, remote: &str) -> io::Result<bool> {
    let trimmed = remote.trim_end_matches('/');
    let (parent, name) = match trimmed.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((parent, name)) => (parent, name),
        None => ("/", trimmed),
    };
    Ok(list_remote_directory(stream, parent)?
        .into_iter()
        .any(|item| item.entry.name == name))
}

/// Beweist die Abwesenheit eines Namens **positiv** über das vollständige Listing
/// seines Elternordners.
///
/// Ein Statfehler taugt dafür nicht: FTP beantwortet mit 550 sowohl „gibt es nicht"
/// als auch „darf ich nicht" (RFC 959 §4.2.1). Ein Konto, das im Elternordner löschen,
/// ihn aber nicht listen darf — eine verbreitete ACL für Ablageordner —, hätte die
/// Löschung sonst als geprüft gemeldet, ohne dass je ein Listing gesehen wurde.
fn require_absent_after_delete(stream: &mut RustlsFtpStream, remote: &str) -> io::Result<()> {
    let trimmed = remote.trim_end_matches('/');
    let (parent, name) = match trimmed.rsplit_once('/') {
        Some(("", name)) => ("/", name),
        Some((parent, name)) => (parent, name),
        None => ("/", trimmed),
    };
    if name.is_empty() {
        return Err(invalid(tr(
            "FTPS-Abwesenheitsbeweis braucht einen Namen",
            "FTPS proof of absence requires a name",
        )));
    }
    require_names(stream, parent, &[], &[name])
}

fn join_server_path(parent: &str, name: &str) -> String {
    if parent == "/" {
        format!("/{name}")
    } else {
        format!("{}/{name}", parent.trim_end_matches('/'))
    }
}

fn random_hex() -> io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

/// Wählt das Verzeichnis zuerst per `CWD` und listet danach ohne MLSD-Argument.
/// Nur die argumentlose Form für das aktuelle Verzeichnis ist nach RFC 3659
/// überall definiert; `MLSD .` oder ein absoluter Pfad sind Servererweiterungen.
fn list_remote_directory(
    stream: &mut RustlsFtpStream,
    path: &str,
) -> io::Result<Vec<ProofListEntry>> {
    stream.cwd(path).map_err(ftp_error)?;
    raw_mlsd_current(stream)
}

fn raw_mlsd_current(stream: &mut RustlsFtpStream) -> io::Result<Vec<ProofListEntry>> {
    raw_mlsd_current_for(stream, false)
}

fn raw_mlsd_current_for(
    stream: &mut RustlsFtpStream,
    bind_facts: bool,
) -> io::Result<Vec<ProofListEntry>> {
    raw_mlsd_current_checked(stream, bind_facts, None, || Ok(()))
}

fn raw_mlsd_current_checked(
    stream: &mut RustlsFtpStream,
    bind_facts: bool,
    preview_deadline: Option<Instant>,
    check: impl Fn() -> io::Result<()>,
) -> io::Result<Vec<ProofListEntry>> {
    check()?;
    let (_, data) = stream
        .custom_data_command("MLSD", &[Status::AboutToSend, Status::AlreadyOpen])
        .map_err(ftp_error)?;
    if preview_deadline.is_some() {
        data.get_ref()
            .set_read_timeout(Some(Duration::from_millis(250)))?;
    }
    let mut data = data.take((MAX_MLSD_BYTES + 1) as u64);
    let mut bytes = Vec::new();
    let mut chunk = [0; 64 * 1024];
    loop {
        // Im Abbruchfall gehört diese separate Sitzung allein der Vorschau.
        // Die Datenverbindung fällt hier weg, ohne auf eine FTP-Abschlussantwort zu warten.
        check()?;
        match data.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => bytes.extend_from_slice(&chunk[..count]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error)
                if preview_deadline.is_some()
                    && matches!(
                        error.kind(),
                        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                    ) =>
            {
                continue
            }
            Err(error) => {
                let _ = stream.close_data_connection(data.into_inner());
                return Err(error);
            }
        }
    }
    check()?;
    if let Some(deadline) = preview_deadline {
        stream.get_ref().set_read_timeout(Some(
            deadline
                .saturating_duration_since(Instant::now())
                .max(Duration::from_millis(1)),
        ))?;
    }
    stream
        .close_data_connection(data.into_inner())
        .map_err(ftp_error)?;
    if bytes.len() > MAX_MLSD_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "FTPS-MLSD überschreitet die Größenbegrenzung",
                "The FTPS MLSD listing exceeds the size limit",
            ),
        ));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "FTPS-MLSD enthält trotz UTF8-Aushandlung ungültige Bytes",
                "The FTPS MLSD listing contains invalid bytes despite UTF8 negotiation",
            ),
        )
    })?;
    let mut names = BTreeSet::new();
    let mut result = Vec::new();
    for raw_line in text.split_terminator('\n') {
        check()?;
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        let (name, entry) = mlsd_line_entry(line)?;
        if !names.insert(name) {
            return Err(invalid(tr(
                "FTPS-MLSD enthält einen doppelten Namen",
                "The FTPS MLSD listing contains a duplicate name",
            )));
        }
        if let Some(mut entry) = entry {
            if bind_facts {
                let (facts, name) = line
                    .split_once(' ')
                    .expect("The MLSD listing was already validated");
                // Private Inhaltsbelege behalten insbesondere unique und die
                // volle modify-Präzision; der allgemeine Sync-Token bleibt gleich.
                entry.provider_token = Some(
                    serde_json::to_vec(&validate_mlsd_facts(facts, name)?)
                        .map_err(io::Error::other)?,
                );
            }
            result.push(entry);
        }
    }
    Ok(result)
}

/// Wertet eine MLSD-Zeile vollständig aus eigenen, streng validierten Fakten aus.
/// Rückgabe: der Name (für die Duplikatprüfung, auch für `.`/`..`) und der fertige
/// Eintrag (`None` für `.`/`..`).
///
/// Bewusst KEIN Fremdparser mehr: suppaftps `ListParser::parse_mlsd` lehnte reale
/// Serverzeilen ab (z. B. ProFTPD/Plesk mit `UNIX.mode=01777`, fünfstellig wegen
/// Sticky-/Setuid-Bits) und war zugleich nachgiebiger als unsere Prüfungen.
fn mlsd_line_entry(line: &str) -> io::Result<(String, Option<ProofListEntry>)> {
    let (facts, name) = line.split_once(' ').ok_or_else(|| {
        invalid(tr(
            "FTPS-MLSD-Zeile trennt Fakten und Namen nicht",
            "The FTPS MLSD line does not separate facts from the name",
        ))
    })?;
    let values = validate_mlsd_facts(facts, name)?;
    let kind = mlsd_entry_kind(values["type"])?;
    // RFC 3659 erlaubt für cdir/pdir echte Pfadnamen statt nur `.` und `..`.
    // Diese beiden Zeilen beschreiben das gelistete Verzeichnis beziehungsweise
    // dessen Elternverzeichnis und sind keine Kindeinträge der Pane.
    if matches!(
        kind,
        MlsdEntryKind::CurrentDirectory | MlsdEntryKind::ParentDirectory
    ) {
        return Ok((name.to_owned(), None));
    }
    validate_name(name)?;
    // validate_mlsd_facts hat Typ, Größe und Zeit bereits erzwungen.
    let is_dir = kind == MlsdEntryKind::Directory;
    let is_file = kind == MlsdEntryKind::File;
    let is_symlink = kind == MlsdEntryKind::Symlink;
    let size = if is_file {
        let raw = values["size"];
        if raw.is_empty() || !raw.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(invalid(tr(
                "FTPS-Dateigröße ist nicht darstellbar",
                "The FTPS file size cannot be represented",
            )));
        }
        raw.parse::<u64>().map_err(|_| {
            invalid(tr(
                "FTPS-Dateigröße ist nicht darstellbar",
                "The FTPS file size cannot be represented",
            ))
        })?
    } else {
        0
    };
    let mtime = Some(mlsd_epoch_seconds(values["modify"])?);
    let created = values
        .get("create")
        .map(|value| mlsd_epoch_seconds(value))
        .transpose()?;
    let owner = mlsd_principal(&values, "unix.ownername", "unix.owner");
    let group = mlsd_principal(&values, "unix.groupname", "unix.group");
    Ok((
        name.to_owned(),
        Some(ProofListEntry {
            raw_name: name.as_bytes().to_vec(),
            safely_decoded: true,
            provider_token: None,
            entry: Entry {
                extension: entry_extension(name, is_file),
                name: name.to_owned(),
                is_dir,
                is_file,
                is_symlink,
                size,
                mtime,
                created,
                owner,
                group,
                mode: mlsd_mode(facts),
                device: None,
                inode: None,
                inode_high: None,
                hard_links: None,
            },
        }),
    ))
}

fn mlsd_principal(
    values: &BTreeMap<String, &str>,
    preferred: &str,
    fallback: &str,
) -> Option<String> {
    values
        .get(preferred)
        .or_else(|| values.get(fallback))
        .copied()
        .filter(|value| {
            !value.is_empty()
                && value.len() <= 256
                && !value.chars().any(|character| character.is_control())
        })
        .map(str::to_owned)
}

fn validate_mlsd_facts<'line>(
    facts: &'line str,
    name: &str,
) -> io::Result<BTreeMap<String, &'line str>> {
    if name.is_empty() {
        return Err(invalid(tr(
            "FTPS-MLSD enthält einen leeren Namen",
            "The FTPS MLSD listing contains an empty name",
        )));
    }
    let mut values = BTreeMap::new();
    for fact in facts.split(';').filter(|fact| !fact.is_empty()) {
        let (key, value) = fact.split_once('=').ok_or_else(|| {
            invalid(tr(
                "FTPS-MLSD-Fakt besitzt kein Gleichheitszeichen",
                "The FTPS MLSD fact has no equals sign",
            ))
        })?;
        let key = key.to_ascii_lowercase();
        if values.insert(key, value).is_some() {
            return Err(invalid(tr(
                "FTPS-MLSD enthält einen doppelten Fakt",
                "The FTPS MLSD listing contains a duplicate fact",
            )));
        }
    }
    let raw_kind = values.get("type").ok_or_else(|| {
        invalid(tr(
            "FTPS-MLSD enthält keinen Typ",
            "The FTPS MLSD listing has no type",
        ))
    })?;
    let kind = mlsd_entry_kind(raw_kind)?;
    if kind == MlsdEntryKind::File && !values.contains_key("size") {
        return Err(invalid(tr(
            "FTPS-MLSD-Datei enthält keine Größe",
            "The FTPS MLSD file entry has no size",
        )));
    }
    let modified = values.get("modify").ok_or_else(|| {
        invalid(tr(
            "FTPS-MLSD enthält keine Änderungszeit",
            "The FTPS MLSD listing has no modification time",
        ))
    })?;
    if modified.len() < 14 || !modified.as_bytes()[..14].iter().all(u8::is_ascii_digit) {
        return Err(invalid(tr(
            "FTPS-MLSD-Änderungszeit ist ungültig",
            "The FTPS MLSD modification time is invalid",
        )));
    }
    Ok(values)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MlsdEntryKind {
    File,
    Directory,
    CurrentDirectory,
    ParentDirectory,
    Symlink,
    Special,
}

/// Ordnet den case-insensitiven RFC-3659-Typ ein. Neben den vier Basistypen
/// erlaubt der Standard `OS.name=type`; solche Einträge müssen als sichtbare
/// Spezialdateien bilanziert werden, statt das vollständige Listing zu verwerfen.
/// Den im RFC selbst gezeigten Unix-Typ `slink[:Ziel]` erkennen wir als Symlink,
/// verwenden sein ungebundenes Ziel aber bewusst nie für Navigation oder Wirkung.
fn mlsd_entry_kind(raw: &str) -> io::Result<MlsdEntryKind> {
    let normalized = raw.to_ascii_lowercase();
    match normalized.as_str() {
        "file" => return Ok(MlsdEntryKind::File),
        "dir" => return Ok(MlsdEntryKind::Directory),
        "cdir" => return Ok(MlsdEntryKind::CurrentDirectory),
        "pdir" => return Ok(MlsdEntryKind::ParentDirectory),
        // Einige verbreitete Server liefern noch den Typ früherer MLST-Entwürfe.
        // Er bleibt sicher darstellbar, solange wir das Ziel niemals verfolgen.
        "link" => return Ok(MlsdEntryKind::Symlink),
        _ => {}
    }

    let Some(os_type) = normalized.strip_prefix("os.") else {
        return Err(invalid(tr(
            "FTPS-MLSD enthält einen unbekannten Typ",
            "The FTPS MLSD listing contains an unknown type",
        )));
    };
    let Some((os_name, os_kind)) = os_type.split_once('=') else {
        return Err(invalid(tr(
            "FTPS-MLSD enthält einen unbekannten Typ",
            "The FTPS MLSD listing contains an unknown type",
        )));
    };
    if !mlsd_token(os_name) || !mlsd_token(os_kind) {
        return Err(invalid(tr(
            "FTPS-MLSD enthält einen unbekannten Typ",
            "The FTPS MLSD listing contains an unknown type",
        )));
    }
    if os_name.eq_ignore_ascii_case("unix")
        && (os_kind.eq_ignore_ascii_case("slink")
            || os_kind
                .get(..6)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("slink:")))
    {
        Ok(MlsdEntryKind::Symlink)
    } else {
        Ok(MlsdEntryKind::Special)
    }
}

/// `token = 1*RCHAR` aus RFC 3659 Abschnitt 2.1. Insbesondere sind Leerraum,
/// Semikolon und Gleichheitszeichen ausgeschlossen; so kann ein OS-Typ nicht in
/// weitere Fakten oder den Dateinamen hineinreichen.
fn mlsd_token(value: &str) -> bool {
    !value.is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b",.:!@#$%^&()-_+?/\\'\"".contains(&byte))
}

/// Rechnet eine MLSD-`modify`-Zeit (`YYYYMMDDHHMMSS`, optional `.Sekundenbruch`)
/// streng validiert in UTC-Epochensekunden um. Kalenderfehler (Monat 13,
/// 30. Februar, Stunde 24 …) sind fail-closed ein Fehler statt einer stillen
/// Näherung; der optionale Sekundenbruch wird verworfen.
fn mlsd_epoch_seconds(modify: &str) -> io::Result<i64> {
    let error = || {
        invalid(tr(
            "FTPS-MLSD-Zeit ist ungültig",
            "The FTPS MLSD time is invalid",
        ))
    };
    // `modify` wird bereits im Pflichtfeld-Parser geprüft. `create` ist dagegen
    // optional und erreicht diese gemeinsame Funktion direkt; sie muss deshalb
    // selbst gegen kurze oder nicht-ASCII-kodierte Providerwerte abgesichert sein.
    if modify.len() < 14
        || !modify.is_ascii()
        || !modify.as_bytes()[..14].iter().all(u8::is_ascii_digit)
    {
        return Err(error());
    }
    let (stamp, fraction) = modify.split_at(14);
    if !fraction.is_empty() {
        let digits = fraction.strip_prefix('.').ok_or_else(error)?;
        if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
            return Err(error());
        }
    }
    let number = |range: std::ops::Range<usize>| -> i64 {
        stamp[range].parse::<i64>().expect("ASCII digits only")
    };
    let (year, month, day) = (number(0..4), number(4..6), number(6..8));
    let (hour, minute, second) = (number(8..10), number(10..12), number(12..14));
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return Err(error()),
    };
    if day < 1 || day > days_in_month || hour > 23 || minute > 59 || second > 59 {
        return Err(error());
    }
    // Tage seit 1970-01-01 über den proleptischen gregorianischen Kalender
    // (Algorithmus „days_from_civil", Howard Hinnant) — bewusst ohne Zeitzonen,
    // MLSD-Zeiten sind laut RFC 3659 immer UTC.
    let shifted_year = if month <= 2 { year - 1 } else { year };
    let era = shifted_year.div_euclid(400);
    let year_of_era = shifted_year - era * 400;
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days_since_epoch = era * 146_097 + day_of_era - 719_468;
    Ok(days_since_epoch * 86_400 + hour * 3_600 + minute * 60 + second)
}

fn mlsd_mode(facts: &str) -> Option<u32> {
    facts
        .split(';')
        .filter_map(|fact| fact.split_once('='))
        .find(|(key, _)| key.eq_ignore_ascii_case("unix.mode"))
        .and_then(|(_, value)| u32::from_str_radix(value, 8).ok())
        .map(|mode| mode & 0o777)
}

/// Bindet ein vollständiges Listing an einen Token dieser Sitzung.
///
/// Der Digest muss berechenbar sein: Ein Rückfall auf einen festen Ersatzwert
/// würde zwei verschiedene Listings gleich aussehen lassen und damit die
/// Identitätsbindung stillschweigend aufheben. Deshalb wird ein
/// Serialisierungsfehler gemeldet statt ersetzt.
fn listing_token(entries: &[ProofListEntry], generation: u64) -> io::Result<Vec<u8>> {
    let mut rows = entries
        .iter()
        .map(|item| {
            let entry = &item.entry;
            (
                item.raw_name.clone(),
                entry.is_dir,
                entry.is_file,
                entry.is_symlink,
                entry.size,
                entry.mtime,
                entry.mode,
            )
        })
        .collect::<Vec<_>>();
    rows.sort();
    let payload = serde_json::to_vec(&(1u32, generation, rows)).map_err(|error| {
        invalid(if is_en() {
            format!("The FTPS listing token could not be calculated: {error}")
        } else {
            format!("FTPS-Listingtoken ist nicht bildbar: {error}")
        })
    })?;
    Ok(blake3::hash(&payload).as_bytes().to_vec())
}

/// Bindet die gemeldeten Serverfähigkeiten an einen Digest der Serveridentität.
///
/// Wie beim Listingtoken darf ein Serialisierungsfehler hier keinen festen
/// Ersatzwert erzeugen: Zwei verschiedene Server bekämen sonst denselben Digest
/// und ein Reconnect würde einen Wechsel nicht mehr bemerken.
fn features_digest(features: &suppaftp::types::Features) -> io::Result<[u8; 32]> {
    let mut rows = features
        .iter()
        .map(|(key, value)| (key.to_ascii_uppercase(), value.clone()))
        .collect::<Vec<_>>();
    rows.sort();
    let payload = serde_json::to_vec(&rows).map_err(|error| {
        invalid(if is_en() {
            format!("The FTP capability digest could not be calculated: {error}")
        } else {
            format!("FTP-Fähigkeitsdigest ist nicht bildbar: {error}")
        })
    })?;
    Ok(*blake3::hash(&payload).as_bytes())
}

/// True, wenn die Ablehnung eines optionalen `OPTS` toleriert werden darf.
/// Toleriert werden ausschließlich echte Protokollantworten des Servers (etwa
/// 500/501/502 „Befehl nicht implementiert"). Verbindungs- und Datenkanalabbrüche
/// (421/425/426) sowie Transportfehler (EOF, I/O) bleiben harte Fehler, weil dort
/// gar keine belastbare Serverentscheidung vorliegt.
fn optional_opts_rejection(error: &FtpError) -> bool {
    matches!(error, FtpError::UnexpectedResponse(response)
        if matches!(response.status.code(), 500 | 501 | 502 | 504))
}

fn mlst_facts_need_selection(features: &suppaftp::types::Features) -> bool {
    let Some(Some(raw)) = features.get("MLST") else {
        return false;
    };
    let facts = raw
        .split(';')
        .filter(|fact| !fact.is_empty())
        .map(|fact| {
            let enabled = fact.ends_with('*');
            (fact.trim_end_matches('*').to_ascii_lowercase(), enabled)
        })
        .collect::<BTreeMap<_, _>>();
    ["type", "size", "modify"]
        .iter()
        .all(|fact| facts.contains_key(*fact))
        && ["type", "size", "modify"]
            .iter()
            .any(|fact| facts.get(*fact) == Some(&false))
}

fn normalize_server_root(raw: &str) -> io::Result<String> {
    let path = normalize_virtual_path(Path::new(raw))?;
    if !path.starts_with('/') {
        return Err(invalid(tr(
            "FTPS-PWD ist nicht absolut",
            "The FTPS PWD path is not absolute",
        )));
    }
    Ok(path)
}

fn normalize_virtual_path(path: &Path) -> io::Result<String> {
    if !crate::path::is_remote_absolute(path) {
        return Err(invalid(tr(
            "FTPS-Pfad muss absolut sein",
            "The FTPS path must be absolute",
        )));
    }
    let components = virtual_components(path)?;
    if components.is_empty() {
        Ok("/".into())
    } else {
        Ok(format!("/{}", components.join("/")))
    }
}

fn virtual_components(path: &Path) -> io::Result<Vec<&str>> {
    let mut result = Vec::new();
    for component in path.components() {
        match component {
            Component::RootDir => {}
            Component::Normal(value) => {
                let value = value.to_str().ok_or_else(|| {
                    invalid(tr(
                        "FTPS-Pfad ist nicht UTF-8",
                        "The FTPS path is not UTF-8",
                    ))
                })?;
                validate_name(value)?;
                result.push(value);
            }
            _ => {
                return Err(invalid(tr(
                    "FTPS-Pfad enthält Traversal oder Präfix",
                    "The FTPS path contains traversal or a prefix",
                )))
            }
        }
    }
    Ok(result)
}

pub(crate) fn map_virtual_path(root: &str, path: &Path) -> io::Result<String> {
    let virtual_path = normalize_virtual_path(path)?;
    if virtual_path == "/" {
        Ok(root.to_owned())
    } else if root == "/" {
        Ok(virtual_path)
    } else {
        Ok(format!("{root}{virtual_path}"))
    }
}

fn validate_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.chars().any(char::is_control)
    {
        return Err(invalid(tr(
            "FTPS-Name ist ungültig",
            "The FTPS name is invalid",
        )));
    }
    Ok(())
}

fn validate_endpoint(host: &str, port: u16) -> io::Result<()> {
    validate_host(host)?;
    if port == 0 {
        return Err(invalid(tr(
            "FTPS-Endpunkt ist ungültig",
            "The FTPS endpoint is invalid",
        )));
    }
    Ok(())
}

fn read_only() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        tr(
            "Diese FTPS-VFS-Operation ist nicht verfügbar",
            "This FTPS VFS operation is unavailable",
        ),
    )
}

fn select_mode_facts(session: &mut FtpsSession) -> io::Result<()> {
    if session.mode_facts_selected {
        return Ok(());
    }
    if let Some(facts) = session.read_mlst_facts.as_deref().filter(|facts| {
        facts
            .split(';')
            .any(|fact| fact.eq_ignore_ascii_case("unix.mode"))
    }) {
        // Optionale Unix-Fakten müssen auf jeder neuen Verbindung angefordert
        // werden. Ein abgelehntes OPTS ist kein Schreibverbot: der echte Readback
        // entscheidet später über diese einzelne Metadatenklasse.
        if let Err(error) = session.stream.opts("MLST", Some(facts)) {
            if !optional_opts_rejection(&error) {
                return Err(ftp_error(error));
            }
        }
    }
    session.mode_facts_selected = true;
    Ok(())
}

fn chmod_error(error: FtpError) -> io::Error {
    match error {
        FtpError::UnexpectedResponse(response)
            if matches!(response.status.code(), 500 | 501 | 502 | 504 | 550 | 553) =>
        {
            crate::content_sync::normal_mode_omission(if is_en() {
                format!("FTP/FTPS refused SITE CHMOD for this entry (response code {}). Ordinary permissions are skipped",response.status.code())
            } else {
                format!("FTP/FTPS verweigert SITE CHMOD für diesen Eintrag (Antwortcode {}); normale Rechte werden ausgelassen",response.status.code())
            })
        }
        other => ftp_error(other),
    }
}
fn chmod_unclear(error: io::Error, path: &str) -> io::Error {
    crate::error::with_recovery_paths(
        coded_error(
            error.kind(),
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!("The FTP/FTPS permission change was not confirmed: {error}")
            } else {
                format!("FTP/FTPS-Rechtewirkung ist nicht bestätigt: {error}")
            },
        ),
        &[path.to_owned()],
    )
}

fn mfmt_timestamp(mtime: i64) -> io::Result<String> {
    let time = time::OffsetDateTime::from_unix_timestamp(mtime).map_err(|_| {
        crate::content_sync::mtime_omission(tr(
            "FTP-Dateizeit liegt außerhalb des darstellbaren Zeitbereichs von MFMT",
            "The FTP file time is outside the range MFMT can represent",
        ))
    })?;
    if !(1..=9999).contains(&time.year()) {
        return Err(crate::content_sync::mtime_omission(tr(
            "FTP-Dateizeit ist mit dem vierstelligen Jahr von MFMT nicht darstellbar",
            "The FTP file time cannot be represented by the four-digit MFMT year",
        )));
    }
    Ok(format!(
        "{:04}{:02}{:02}{:02}{:02}{:02}",
        time.year(),
        u8::from(time.month()),
        time.day(),
        time.hour(),
        time.minute(),
        time.second()
    ))
}

fn mfmt_error(error: FtpError) -> io::Error {
    match error {
        FtpError::UnexpectedResponse(response)
            if matches!(response.status.code(), 500 | 501 | 502 | 504 | 550 | 553) =>
        {
            crate::content_sync::mtime_omission(if is_en() {
                format!("FTP/FTPS refused MFMT for this time or entry (response code {}). The file time is skipped", response.status.code())
            } else {
                format!("FTP/FTPS verweigert MFMT für diesen Zeitwert oder Eintrag (Antwortcode {}); die Dateizeit wird ausgelassen", response.status.code())
            })
        }
        other => ftp_error(other),
    }
}

fn mfmt_unclear(error: io::Error, path: &str) -> io::Error {
    crate::error::with_recovery_paths(
        coded_error(
            error.kind(),
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!("The FTP/FTPS file time change was not confirmed: {error}")
            } else {
                format!("FTP/FTPS-Dateizeitwirkung ist nicht bestätigt: {error}")
            },
        ),
        &[path.to_owned()],
    )
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn ftp_error(error: FtpError) -> io::Error {
    match error {
        FtpError::ConnectionError(error) => error,
        // suppaftp meldet auch ein leeres EOF auf einer vom Server wegen Leerlauf
        // geschlossenen Kontrollsitzung als `BadResponse`. Als `UnexpectedEof`
        // erreicht der Fehler die bestehende einmalige Reconnect-Grenze der App.
        // Eine tatsächlich dauerhaft ungültige Antwort wird nach dem frischen Login
        // erneut abgelehnt; sie wird dadurch niemals als gültiges Listing behandelt.
        FtpError::BadResponse => io::Error::new(
            io::ErrorKind::UnexpectedEof,
            tr(
                "FTP-/FTPS-Kontrollsitzung lieferte keine vollständige Antwort",
                "The FTP/FTPS control session did not return a complete response",
            ),
        ),
        FtpError::UnexpectedResponse(response)
            if matches!(response.status.code(), 421 | 425 | 426) =>
        {
            io::Error::new(
                io::ErrorKind::ConnectionAborted,
                tr(
                    "FTP-/FTPS-Server beendete die Kontroll- oder Datenverbindung",
                    "The FTP/FTPS server closed the control or data connection",
                ),
            )
        }
        FtpError::UnexpectedResponse(response)
            if matches!(response.status.code(), 430 | 530 | 532) =>
        {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "FTP-/FTPS-Anmeldung wurde abgelehnt",
                    "FTP/FTPS login was rejected",
                ),
            )
        }
        // 450 heißt „Aktion nicht ausgeführt, Datei nicht verfügbar (z. B. belegt)"
        // (RFC 959 §4.2.1). Das ist ausdrücklich ein vorübergehender Zustand und
        // gerade keine Abwesenheit; als `NotFound` hätte ein Abwesenheits-Readback
        // ihn als Löschbeweis gewertet.
        FtpError::UnexpectedResponse(response) if response.status.code() == 450 => {
            io::Error::other(tr(
                "FTP-/FTPS-Aktion wurde abgelehnt; das Objekt ist vorübergehend nicht verfügbar",
                "The FTP/FTPS operation was rejected. The object is temporarily unavailable",
            ))
        }
        // 550 benutzen Server sowohl für „gibt es nicht" als auch für „darf ich
        // nicht". Der Stat-Weg braucht das `NotFound`, deshalb bleibt die Zuordnung —
        // ein Abwesenheitsbeweis darf sich aber nie darauf stützen, sondern nur auf
        // ein vollständiges Elternlisting (siehe `require_absent_after_delete`).
        FtpError::UnexpectedResponse(response) if response.status.code() == 550 => io::Error::new(
            io::ErrorKind::NotFound,
            tr(
                "FTP-/FTPS-Pfad oder Aktion wurde abgelehnt",
                "The FTP/FTPS path or operation was rejected",
            ),
        ),
        other => io::Error::other(other.to_string()),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) struct PinnedCertificateVerifier {
    expected: Option<[u8; 32]>,
    observed: Arc<Mutex<Option<[u8; 32]>>>,
    webpki: Option<Arc<WebPkiServerVerifier>>,
    public_identity_rejected: AtomicBool,
    algorithms: WebPkiSupportedAlgorithms,
}

impl fmt::Debug for PinnedCertificateVerifier {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PinnedCertificateVerifier")
            .field("expected", &self.expected.map(|_| "[PIN]"))
            .field("webpki", &self.webpki.is_some())
            .field(
                "public_identity_rejected",
                &self.public_identity_rejected.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl PinnedCertificateVerifier {
    fn public() -> io::Result<Self> {
        let mut verifier = Self::discovery(Arc::new(Mutex::new(None)));
        verifier.webpki = Some(public_certificate_verifier()?);
        Ok(verifier)
    }

    pub(crate) fn discovery(observed: Arc<Mutex<Option<[u8; 32]>>>) -> Self {
        let algorithms = rustls::crypto::ring::default_provider().signature_verification_algorithms;
        Self {
            expected: None,
            observed,
            webpki: None,
            public_identity_rejected: AtomicBool::new(false),
            algorithms,
        }
    }

    pub(crate) fn new(expected: [u8; 32], policy: FtpsCertificatePolicy) -> io::Result<Self> {
        if policy == FtpsCertificatePolicy::WebPki {
            return Self::public();
        }
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let webpki = if policy == FtpsCertificatePolicy::WebPkiAndPin {
            Some(public_certificate_verifier()?)
        } else {
            None
        };
        Ok(Self {
            expected: Some(expected),
            observed: Arc::new(Mutex::new(None)),
            webpki,
            public_identity_rejected: AtomicBool::new(false),
            algorithms: provider.signature_verification_algorithms,
        })
    }

    fn public_identity_rejected(&self) -> bool {
        self.public_identity_rejected.load(Ordering::Relaxed)
    }
}

fn public_certificate_verifier() -> io::Result<Arc<WebPkiServerVerifier>> {
    let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    WebPkiServerVerifier::builder_with_provider(
        Arc::new(roots),
        Arc::new(rustls::crypto::ring::default_provider()),
    )
    .build()
    .map_err(|error| io::Error::other(error.to_string()))
}

fn certificate_handshake_error(error: FtpError, verifier: &PinnedCertificateVerifier) -> io::Error {
    if verifier.public_identity_rejected() {
        coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::TlsIdentityUnverified,
            tr("FTPS-Zertifikat ist für diesen Servernamen nicht öffentlich gültig (Name, Gültigkeitszeit oder Zertifikatskette)", "The FTPS certificate is not publicly valid for this server name (name, validity period or certificate chain)"),
        )
    } else {
        ftp_error(error)
    }
}

impl ServerCertVerifier for PinnedCertificateVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let digest: [u8; 32] = Sha256::digest(end_entity.as_ref()).into();
        *lock(&self.observed) = Some(digest);
        if self.expected.is_some_and(|expected| expected != digest) {
            return Err(rustls::Error::General(
                tr(
                    "FTPS-Serverzertifikat stimmt nicht mit dem Pin überein",
                    "The FTPS server certificate does not match the pin",
                )
                .into(),
            ));
        }
        if let Some(webpki) = &self.webpki {
            match webpki.verify_server_cert(
                end_entity,
                intermediates,
                server_name,
                ocsp_response,
                now,
            ) {
                Ok(verified) => Ok(verified),
                Err(error) => {
                    self.public_identity_rejected.store(true, Ordering::Relaxed);
                    Err(error)
                }
            }
        } else {
            Ok(ServerCertVerified::assertion())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(message, cert, dss, &self.algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(message, cert, dss, &self.algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.algorithms.supported_schemes()
    }
}

pub(crate) fn tls_config(
    verifier: Arc<dyn ServerCertVerifier>,
) -> io::Result<Arc<rustls::ClientConfig>> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|error| io::Error::other(error.to_string()))?;
    Ok(Arc::new(
        builder
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    ))
}

#[cfg(test)]
#[path = "ftps_certificate_tests.rs"]
mod certificate_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ftp_probe_cleanup_sendet_fuer_fremden_bestand_keinen_delete() {
        use std::io::BufRead;
        for kind in ["file", "dir"] {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let (mut control, _) = listener.accept().unwrap();
                control
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = std::io::BufReader::new(control.try_clone().unwrap());
                control.write_all(b"220 Cleanup test\r\n").unwrap();
                let mut data_listener = None;
                let mut mutations = Vec::new();
                loop {
                    let mut command = String::new();
                    if reader.read_line(&mut command).unwrap() == 0 {
                        break;
                    }
                    let command = command.trim_end_matches(['\r', '\n']);
                    match command {
                        "CWD /probe" => control.write_all(b"250 Directory changed\r\n").unwrap(),
                        "EPSV" => {
                            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
                            let port = listener.local_addr().unwrap().port();
                            control
                                .write_all(
                                    format!("229 Extended passive (|||{port}|)\r\n").as_bytes(),
                                )
                                .unwrap();
                            data_listener = Some(listener);
                        }
                        "MLSD" => {
                            control
                                .write_all(b"150 Opening data connection\r\n")
                                .unwrap();
                            let (mut data, _) = data_listener.take().unwrap().accept().unwrap();
                            data.write_all(format!("Type=file;Size=4;Modify=20260728060000; own\r\nType={kind};Size=4;Modify=20260728060000; behalten\r\n").as_bytes()).unwrap();
                            drop(data);
                            control.write_all(b"226 Transfer complete\r\n").unwrap();
                        }
                        other => {
                            mutations.push(other.to_owned());
                            control.write_all(b"250 Command accepted\r\n").unwrap();
                        }
                    }
                }
                mutations
            });
            let tcp = TcpStream::connect(address).unwrap();
            tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut stream = RustlsFtpStream::connect_with_stream(tcp).unwrap();
            stream.set_mode(Mode::ExtendedPassive);
            let owned = BTreeMap::from([("own".to_owned(), blake3::hash(b"eins"))]);
            let error = cleanup_probe(&mut stream, "/", "/probe", &owned).unwrap_err();
            assert_eq!(crate::error_code(&error), ErrorCode::OutcomeUnclear);
            assert!(error.to_string().contains("/probe/behalten"));
            drop(stream);
            assert!(
                server.join().unwrap().is_empty(),
                "Fremdbestand darf keinen DELETE auslösen"
            );
        }
    }

    #[test]
    fn probe_cleanup_erhaelt_unbekannte_blaetter_und_ordner() {
        let owned = BTreeMap::from([("own".to_owned(), blake3::hash(b"eins"))]);
        for kind in ["file", "dir"] {
            let line = format!("Type={kind};Size=4;Modify=20260728060000; behalten");
            let foreign = mlsd_line_entry(&line).unwrap().1.unwrap();
            let error = plan_probe_cleanup(vec![foreign], &owned, "/probe").unwrap_err();
            assert_eq!(crate::error_code(&error), ErrorCode::OutcomeUnclear);
            assert!(error.to_string().contains("/probe/behalten"));
        }
        let own = mlsd_line_entry("Type=file;Size=4;Modify=20260728060000; own")
            .unwrap()
            .1
            .unwrap();
        assert_eq!(
            plan_probe_cleanup(vec![own], &owned, "/probe")
                .unwrap()
                .len(),
            1
        );
    }

    /// 450 ist laut RFC 959 §4.2.1 ein vorübergehender Zustand („file busy"), keine
    /// Abwesenheit. Als `NotFound` hätte ein Abwesenheits-Readback ihn als
    /// Löschbeweis gewertet.
    #[test]
    fn temporaere_ablehnung_ist_keine_abwesenheit() {
        let temporaer = ftp_error(FtpError::UnexpectedResponse(
            suppaftp::types::Response::new(
                suppaftp::Status::RequestFileActionIgnored,
                b"450 file busy".to_vec(),
            ),
        ));
        assert_ne!(temporaer.kind(), io::ErrorKind::NotFound);

        let abgelehnt = ftp_error(FtpError::UnexpectedResponse(
            suppaftp::types::Response::new(
                suppaftp::Status::FileUnavailable,
                b"550 no such file".to_vec(),
            ),
        ));
        assert_eq!(abgelehnt.kind(), io::ErrorKind::NotFound);
    }

    use std::net::TcpListener;

    #[test]
    fn virtuelle_pfade_bleiben_im_kanonischen_root() {
        assert_eq!(
            map_virtual_path("/srv/daten", Path::new("/ordner/datei")).unwrap(),
            "/srv/daten/ordner/datei"
        );
        assert!(map_virtual_path("/srv/daten", Path::new("/../ausbruch")).is_err());
        assert!(map_virtual_path("/srv/daten", Path::new("relativ")).is_err());
    }

    #[test]
    fn willkommenstext_bindet_rohbytes_auch_ohne_utf8() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.write_all(b"220 Gruss-\xff\r\n").unwrap();
        });

        let (stream, raw) = connect_plain(std::iter::once("127.0.0.1"), port).unwrap();
        server.join().unwrap();

        assert_eq!(raw, b"220 Gruss-\xff\r\n");
        assert!(
            stream.get_welcome_msg().is_none(),
            "die Bibliothek verwirft den nicht als UTF-8 dekodierbaren Text"
        );
        assert_ne!(welcome_identity_digest(&raw), *blake3::hash(&[]).as_bytes());
        assert_ne!(
            welcome_identity_digest(b"220 Gruss-\xfe\r\n"),
            welcome_identity_digest(&raw),
            "verschiedene Rohbanner müssen verschiedene Identitäten bilden"
        );
    }

    #[test]
    fn mehrzeiliger_willkommenstext_endet_erst_an_der_statuszeile() {
        let raw = b"220-erste Zeile\r\nZwischenzeile\r\n220 fertig\r\nREST";
        assert_eq!(
            ftp_response_end(raw),
            Some(b"220-erste Zeile\r\nZwischenzeile\r\n220 fertig\r\n".len())
        );
    }

    #[test]
    fn ftps_namen_mit_steuerzeichen_bleiben_aus_listing_und_befehlen() {
        for name in ["zeile\nneu", "spalte\tneu", "escape\u{1b}name"] {
            let error = validate_name(name)
                .expect_err("Steuerzeichen dürfen keinen FTP-/FTPS-Namen bilden");
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        }
    }

    #[test]
    fn optionale_opts_ablehnung_ist_tolerierbar_transportfehler_nicht() {
        for code in [500_u32, 501, 502, 504] {
            assert!(optional_opts_rejection(&FtpError::UnexpectedResponse(
                suppaftp::types::Response {
                    status: suppaftp::Status::from(code),
                    body: Vec::new(),
                }
            )));
        }
        // Verbindungs-/Datenkanalabbrüche und Transportfehler bleiben hart.
        for code in [421_u32, 425, 426] {
            assert!(!optional_opts_rejection(&FtpError::UnexpectedResponse(
                suppaftp::types::Response {
                    status: suppaftp::Status::from(code),
                    body: Vec::new(),
                }
            )));
        }
        for code in [430_u32, 450, 451, 530, 532, 550, 553] {
            assert!(!optional_opts_rejection(&FtpError::UnexpectedResponse(
                suppaftp::types::Response {
                    status: suppaftp::Status::from(code),
                    body: Vec::new(),
                }
            )));
        }
        assert!(!optional_opts_rejection(&FtpError::BadResponse));
    }

    #[test]
    fn mlsd_nullmodus_bleibt_von_fehlender_modusangabe_unterscheidbar() {
        let (_, entry) =
            mlsd_line_entry("type=file;size=1;modify=20260716213817;UNIX.mode=0000; leer").unwrap();
        assert_eq!(entry.unwrap().entry.mode, Some(0));
    }

    #[test]
    fn mlsd_verlangt_typ_groesse_zeit_und_eindeutige_fakten() {
        assert!(
            validate_mlsd_facts("type=file;size=12;modify=20260712220000;", "datei.txt").is_ok()
        );
        assert!(validate_mlsd_facts("type=file;modify=20260712220000;", "x").is_err());
        assert!(
            validate_mlsd_facts("type=file;type=dir;size=1;modify=20260712220000;", "x").is_err()
        );
    }

    #[test]
    fn mlsd_unicode_in_zeitangabe_liefert_fehler_statt_panic() {
        for modified in ["2026091012345é", "202609101234é5", "20260910123456.é"] {
            let line = format!("type=file;size=1;modify={modified}; datei.txt");
            assert!(mlsd_line_entry(&line).is_err(), "{modified}");
        }
    }

    #[test]
    fn mlst_faktenauswahl_erfolgt_nur_fuer_angebotene_inaktive_pflichtfakten() {
        let mut features = suppaftp::types::Features::new();
        features.insert("MLST".into(), Some("Type;Size;Modify;UNIX.mode;".into()));
        assert!(mlst_facts_need_selection(&features));

        features.insert("MLST".into(), Some("Type*;Size*;Modify*;".into()));
        assert!(!mlst_facts_need_selection(&features));

        features.insert("MLST".into(), None);
        assert!(!mlst_facts_need_selection(&features));

        features.insert("MLST".into(), Some("Type;Size;".into()));
        assert!(!mlst_facts_need_selection(&features));
    }

    #[test]
    fn unvollstaendige_kontrollantwort_aktiviert_reconnect() {
        let error = ftp_error(FtpError::BadResponse);
        assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
        assert!(!error.to_string().contains("Syntax"));
    }

    /// Regression: Verbreitete FTPS-Server (ProFTPD/Plesk) liefern für Sticky-/
    /// Setuid-Verzeichnisse einen fünfstelligen Modus (`UNIX.mode=01777`). Der
    /// frühere Fremdparser lehnte die ganze Zeile als „Syntax error: invalid line"
    /// ab. Zeile einem realen Serverlisting nachgebildet.
    #[test]
    fn mlsd_akzeptiert_fuenfstelligen_sticky_modus() {
        let line =
            "create=19700101000000;modify=20251007064848;perm=flcdmpe;type=dir;unique=803U5C30E4;\
                    UNIX.group=0;UNIX.groupname=users;UNIX.mode=01777;UNIX.owner=0;\
                    UNIX.ownername=user; tmp";
        let (name, entry) = mlsd_line_entry(line).unwrap();
        let entry = entry.unwrap();
        assert_eq!(name, "tmp");
        assert!(entry.entry.is_dir);
        // mlsd_mode blendet Sonderbits bewusst aus (Anzeige-Modus, & 0o777).
        assert_eq!(entry.entry.mode, Some(0o777));
        assert_eq!(entry.entry.created, Some(0));
        assert_eq!(entry.entry.owner.as_deref(), Some("user"));
        assert_eq!(entry.entry.group.as_deref(), Some("users"));
        assert_eq!(entry.entry.extension, None);
    }

    #[test]
    fn mlsd_zeile_liefert_typ_groesse_zeit_und_ueberspringt_punktordner() {
        let (_, file) =
            mlsd_line_entry("type=file;size=42;modify=20260716213817.123; bericht.txt").unwrap();
        let file = file.unwrap();
        assert!(file.entry.is_file && !file.entry.is_dir && !file.entry.is_symlink);
        assert_eq!(file.entry.size, 42);
        assert_eq!(file.entry.mtime, Some(1_784_237_897));
        assert_eq!(file.entry.extension.as_deref(), Some("txt"));

        let (_, link) = mlsd_line_entry("type=link;modify=19700101000000; verweis").unwrap();
        assert!(link.unwrap().entry.is_symlink);

        let (dot, skipped) = mlsd_line_entry("type=cdir;modify=20260716213817; .").unwrap();
        assert_eq!(dot, ".");
        assert!(skipped.is_none());
    }

    #[test]
    fn mlsd_bilanziert_rfc_os_typen_und_ueberspringt_cdir_pdir_nach_typ() {
        let (_, link) =
            mlsd_line_entry("Type=OS.Unix=SLINK:/nicht-folgen;Modify=20260716213817; verweis")
                .unwrap();
        let link = link.unwrap().entry;
        assert!(link.is_symlink);
        assert!(!link.is_file && !link.is_dir);

        let (_, special) =
            mlsd_line_entry("type=OS.unix=chr-13/29;modify=20260716213817; geraet").unwrap();
        let special = special.unwrap().entry;
        assert!(!special.is_symlink && !special.is_file && !special.is_dir);

        assert!(mlsd_line_entry("type=cdir;modify=20260716213817; /wurzel")
            .unwrap()
            .1
            .is_none());
        assert!(mlsd_line_entry("type=pdir;modify=20260716213817; eltern")
            .unwrap()
            .1
            .is_none());
    }

    #[test]
    fn mlsd_os_typ_bleibt_syntaktisch_streng() {
        for invalid_type in ["OS.=slink", "OS.unix=", "OS.unix=slink;boese", "unbekannt"] {
            let line = format!("type={invalid_type};modify=20260716213817; eintrag");
            assert!(mlsd_line_entry(&line).is_err(), "{invalid_type}");
        }
    }

    /// Kalender- und Formatfehler bleiben fail-closed Fehler statt stiller Näherung.
    #[test]
    fn mlsd_zeit_und_groesse_bleiben_streng() {
        assert_eq!(mlsd_epoch_seconds("19700101000000").unwrap(), 0);
        assert_eq!(mlsd_epoch_seconds("20000229120000").unwrap(), 951_825_600);
        // Kein Schaltjahr, Monat 13, Stunde 24, kaputter Sekundenbruch.
        assert!(mlsd_epoch_seconds("20250229120000").is_err());
        assert!(mlsd_epoch_seconds("20251301120000").is_err());
        assert!(mlsd_epoch_seconds("20250101240000").is_err());
        assert!(mlsd_epoch_seconds("20250101120000x").is_err());
        assert!(mlsd_epoch_seconds("20250101120000.").is_err());
        assert!(mlsd_epoch_seconds("kurz").is_err());
        assert!(
            mlsd_line_entry("type=file;size=1;modify=20250101120000;create=kurz; datei").is_err()
        );
        // Größen sind reine Ziffern.
        assert!(mlsd_line_entry("type=file;size=1x;modify=20250101120000; datei").is_err());
    }

    #[test]
    fn mfmt_formatiert_utc_kalender_ohne_locale_oder_zeitzonenrundung() {
        for (epoch, expected) in [
            (0, "19700101000000"),
            (-1, "19691231235959"),
            (951_825_600, "20000229120000"),
            (1_700_000_013, "20231114221333"),
        ] {
            assert_eq!(mfmt_timestamp(epoch).unwrap(), expected);
            assert_eq!(mlsd_epoch_seconds(expected).unwrap(), epoch);
        }
        assert!(mfmt_timestamp(i64::MIN).is_err());
        assert!(mfmt_timestamp(i64::MAX).is_err());
    }

    #[test]
    fn zertifikats_pin_ist_sha256_und_debug_bleibt_knapp() {
        let verifier =
            PinnedCertificateVerifier::new([7; 32], FtpsCertificatePolicy::PinnedCertificate)
                .unwrap();
        let debug = format!("{verifier:?}");
        assert!(debug.contains("[PIN]"));
        assert!(!debug.contains("070707"));
    }
}
