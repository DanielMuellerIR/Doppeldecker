//! Persistente Zustandsmaschine für Datei- und Sync-Operationen.
//!
//! Die Queue speichert nur Absichten und bestätigte Pläne, niemals offene Handles,
//! Secrets oder kurzlebige Permits. Der App-Scheduler validiert jeden Claim erneut und
//! markiert ihn erst unmittelbar vor einer Mutation dauerhaft als `Running`.

use crate::i18n::{is_en, tr};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(test)]
use crate::atomic_write::atomic_write_local;
use crate::atomic_write::AtomicWriteMode;
use crate::fileops::{
    capture_file_conflict_proofs, validate_best_effort_file_replacements, FileConflictProof,
    FileOperationActuals,
};
use crate::quarantine::{
    complete_quarantine_run_if_matches, record_quarantine_intent_with_proof, QuarantineReason,
};
use crate::real_mode::reserve_quarantine_run_name;
use crate::vfs::{
    BoundContentDigest, BoundParentsRenameRequest, FileReplaceClass, MutationFailure,
};
use crate::{execute_remote_delete, RemoteDeleteMode, RemoteDeletePlan};
use crate::{
    find_recursive_conflicts, validate_local_sync_roots, Cancel, FileOperationRequest, LocalVfs,
    OpStats, OverwritePolicy, Progress, Safety, SyncOptions, SyncPlan, SyncStats, Vfs,
};
use crate::{
    ConflictResolution, LocalBidirectionalStats, PairId, PreparedLocalBidirectionalRun,
    ProviderEndpoint,
};
use crate::{
    FtpsConnectionConfig, FtpsVfs, PreparedSftpRealRun, SecretResolver, SftpConnectionConfig,
    SftpVfs, SmbConnectionConfig, SmbVfs, WebDavConnectionConfig, WebDavVfs,
};

#[path = "queue/forward.rs"]
mod forward;
pub use forward::*;

#[path = "queue/journal.rs"]
mod journal;
use journal::{read_snapshot_bound, read_snapshot_from_reader};

#[path = "queue/resume_progress.rs"]
mod resume_progress;

#[path = "queue/validation.rs"]
mod validation;
use validation::{
    classify_legacy_unbound_webdav_delete, has_legacy_unbound_webdav_delete,
    has_prior_execution_evidence, resolve_generated_operation_source,
    validate_bidirectional_endpoint, validate_enqueue_operation, validate_generated_entry,
    validate_operation, validate_persisted_entry_operation, validate_persisted_entry_state,
    validate_profile_bindings, validate_resumable_copy_profiles, LegacyUnboundWebDavDelete,
};

pub const QUEUE_JOURNAL_VERSION: u32 = 48;
const MAX_JOURNAL_BYTES: u64 = 64 * 1024 * 1024;
const LEGACY_UNBOUND_WEBDAV_ETAG: &str = "__doppeldecker_legacy_unbound__";
const LEGACY_WEBDAV_REPLAN_ERROR: &str = "Dieser ältere WebDAV-Löschplan besitzt keine eindeutig gebundene Server- oder Root-Identität. Er wurde nicht ausgeführt und darf nicht wiederholt werden; Zielzustand neu laden und die Auswahl neu bestätigen.";
/// Sichtbarer Grund eines ausdrücklich abgelehnten Bestätigungswunsches. Er
/// unterscheidet den Nutzerabbruch von einem Ausführungsfehler.
const DISCARDED_ATTENTION_ERROR: &str =
    "Die neu entdeckte Lage wurde nicht übernommen; die Operation wurde verworfen";
const LEGACY_WEBDAV_UNCLEAR_ERROR: &str = "Dieser ältere WebDAV-Löschplan besitzt keine eindeutig gebundene Server- oder Root-Identität und war beim letzten Prozess nicht mehr sicher mutationsfrei. Eine mögliche Teilwirkung muss manuell geprüft werden; der Eintrag darf weder wiederholt noch als neuer Plan behandelt werden.";
const LEGACY_WEBDAV_REVIEWED_SUFFIX: &str =
    " Manuelle Prüfung wurde bestätigt; der Altplan ist terminal geschlossen.";
const LEGACY_REMOTE_IDENTITY_REPLAN_ERROR: &str = "Dieser ältere FTPS-/WebDAV-Löschplan verwendet das frühere Serveridentitäts-Schema. Er war sicher noch nicht gestartet und muss mit einer neuen Vorschau ausdrücklich neu geplant werden.";
const LEGACY_REMOTE_IDENTITY_UNCLEAR_ERROR: &str = "Dieser ältere FTPS-/WebDAV-Löschplan verwendet das frühere Serveridentitäts-Schema und kann bereits eine Teilwirkung gehabt haben. Zielzustand und Recoverypfade müssen manuell geprüft werden; der alte Plan wird niemals wiederholt.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FileQueueKind {
    Copy,
    Move,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SftpQueueDirection {
    Upload,
    Download,
}

/// Geheimnisfrei persistierbarer Endpunkt eines bidirektionalen Queue-Laufs.
/// Remote-Konfigurationen enthalten ausschließlich öffentliche Pins und Referenzen
/// auf den System-Schlüsselbund beziehungsweise SSH-Agenten.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "provider")]
pub enum BidirectionalQueueEndpoint {
    Local {
        root: String,
    },
    Sftp {
        connection: Box<SftpConnectionConfig>,
        root: String,
    },
    Ftps {
        connection: Box<FtpsConnectionConfig>,
        root: String,
    },
    WebDav {
        connection: Box<WebDavConnectionConfig>,
        root: String,
    },
    Smb {
        connection: Box<SmbConnectionConfig>,
        root: String,
    },
}

impl BidirectionalQueueEndpoint {
    pub fn root(&self) -> &str {
        match self {
            Self::Local { root }
            | Self::Sftp { root, .. }
            | Self::Ftps { root, .. }
            | Self::WebDav { root, .. }
            | Self::Smb { root, .. } => root,
        }
    }

    /// Prüft Root und alle geheimnisfreien Verbindungsdaten, ohne ein Secret zu
    /// lesen oder eine Netzwerkverbindung aufzubauen. CLI-Aufrufer verwenden diese
    /// Grenze vor dem Öffnen des Queuejournals; `connect` prüft sie zur Sicherheit
    /// erneut.
    pub fn validate(&self) -> io::Result<()> {
        validate_bidirectional_endpoint(self)
    }

    pub fn connect(&self, secrets: Arc<dyn SecretResolver>) -> io::Result<ProviderEndpoint> {
        // Root und öffentliche Verbindungsdaten sind reine Eingaben. Sie müssen
        // scheitern können, bevor ein Secret gelesen oder ein Server angesprochen
        // wird; sonst hätte eine ungültige persistierte Operation bereits Wirkung.
        self.validate()?;
        let root = Path::new(self.root());
        match self {
            Self::Local { .. } => ProviderEndpoint::local(root),
            Self::Sftp { connection, .. } => ProviderEndpoint::sftp(
                Arc::new(SftpVfs::connect((**connection).clone(), secrets)?),
                root,
            ),
            Self::Ftps { connection, .. } => ProviderEndpoint::ftps(
                Arc::new(FtpsVfs::connect((**connection).clone(), secrets)?),
                root,
            ),
            Self::WebDav { connection, .. } => ProviderEndpoint::webdav(
                Arc::new(WebDavVfs::connect((**connection).clone(), secrets)?),
                root,
            ),
            Self::Smb { connection, .. } => ProviderEndpoint::smb(
                Arc::new(SmbVfs::connect((**connection).clone(), secrets)?),
                root,
            ),
        }
    }

    /// Nur Optimierung für eine bereits **zur Laufzeit** identitätsgeprüfte
    /// Namespace-Beziehung. Gleiche Konfiguration allein ist kein Namespacebeleg.
    pub fn shares_connection_definition(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Sftp {
                    connection: left, ..
                },
                Self::Sftp {
                    connection: right, ..
                },
            ) => left == right,
            (
                Self::Ftps {
                    connection: left, ..
                },
                Self::Ftps {
                    connection: right, ..
                },
            ) => left == right,
            (
                Self::WebDav {
                    connection: left, ..
                },
                Self::WebDav {
                    connection: right, ..
                },
            ) => left == right,
            (
                Self::Smb {
                    connection: left, ..
                },
                Self::Smb {
                    connection: right, ..
                },
            ) => left == right,
            _ => false,
        }
    }
}

/// Dauerhaft speicherbare Nutzerabsicht. `expected_*` ist genau die bereits sichtbare
/// und bestätigte Konflikt-/Planlage; Abweichungen werden nicht still übernommen.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum QueueOperation {
    ResumableCopy {
        plan: Box<crate::resumable_copy::ResumeCopyPlan>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint: Option<Box<crate::resumable_copy::CopyCheckpoint>>,
    },
    /// Rein manuelle Recovery eines entfernten Namenstauschs; nie ausführbar.
    RenameCycleRecovery {
        record: Box<crate::remote_rename_cycle::RenameCycleRecord>,
    },
    ArchiveUpload {
        generation: Box<crate::archive_upload::ArchiveGeneration>,
        workspace: crate::generated_source::GeneratedWorkspaceReference,
        target: Box<BidirectionalQueueEndpoint>,
    },
    ArchiveExtract {
        request: Box<crate::archive_extract::ArchiveExtractRequest>,
        expected: Box<crate::archive_extract::ArchiveExtractBinding>,
    },
    ArchivePack {
        request: Box<crate::archive_pack::ArchivePackRequest>,
        expected: Box<crate::archive_pack::ArchivePackBinding>,
    },
    /// Ausschließlich manuelle Prüfung eines dauerhaft erhaltenen FTPS-Intents.
    /// Dieser Eintrag besitzt keinen Executor und kann keine Mutation wiederholen.
    FtpsRecovery {
        identity: Box<crate::remote::FtpsRootIdentity>,
        account_digest: [u8; 32],
    },
    File {
        kind: FileQueueKind,
        items: Vec<String>,
        destination: String,
        overwrite: bool,
        expected_conflicts: Vec<String>,
        #[serde(default)]
        expected_conflict_proofs: Vec<FileConflictProof>,
        #[serde(default)]
        keep_both_targets: Vec<crate::fileops::FileKeepBothTarget>,
        /// Bindet, ob die Vorschau das lokale Ersetzen als Best Effort gezeigt
        /// und bestätigt hat. `None` kennzeichnet einen migrierten Alteintrag.
        #[serde(default)]
        local_replace_best_effort_expected: Option<bool>,
        /// Identität des Zielroots, für den der schwächere Neunamencommit bestätigt wurde.
        #[serde(default)]
        local_copy_new_best_effort_expected: Option<Box<crate::vfs::LocalRootIdentity>>,
    },
    /// Providerfähige interaktive Auswahloperation. Beide Endpunkte enthalten nur
    /// öffentliche Konfiguration und Secret-Referenzen; jeder Claim verbindet neu.
    ProviderFile {
        kind: FileQueueKind,
        source: Box<BidirectionalQueueEndpoint>,
        target: Box<BidirectionalQueueEndpoint>,
        items: Vec<String>,
        destination: String,
        overwrite: bool,
        expected_conflicts: Vec<String>,
        /// Öffentlicher Umfang der zuvor gezeigten interaktiven Baumquelle.
        /// Nach Neustart wird er frisch ermittelt; Handles bleiben ausschließlich RAM.
        #[serde(default)]
        source_tree_expected: Option<Box<crate::vfs::InteractiveSourceTree>>,
        #[serde(default)]
        expected_conflict_proofs: Vec<FileConflictProof>,
        #[serde(default)]
        keep_both_targets: Vec<crate::fileops::FileKeepBothTarget>,
        /// Ausschließlich für die Migration von Journalversion 12. Ein gemeinsames
        /// Feld kann bei gemischten Auswahlen nicht gleichzeitig neue Namen und
        /// Ersetzungen binden und wird in Version 13 nicht mehr geschrieben.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        best_effort_commit_expected: Option<bool>,
        /// Zusätzliche lokale Zielbindung, auch bei einer Remote-Quelle.
        #[serde(default)]
        local_copy_new_best_effort_expected: Option<Box<crate::vfs::LocalRootIdentity>>,
        /// Getrennte Vorschauerwartungen für den Commit eines neuen Namens und das
        /// Ersetzen eines vorhandenen Eintrags. `Some(true)` heißt: Best Effort war
        /// bereits sichtbar; `Some(false)`: abgesicherte Klasse war sichtbar;
        /// `None`: Alteintrag ohne belastbare Bindung.
        #[serde(default)]
        copy_new_best_effort_expected: Option<bool>,
        #[serde(default)]
        replace_best_effort_expected: Option<bool>,
        /// Bindet bei einem Cross-Namespace-Move die in der Vorschau sichtbare
        /// Quellentfernungsklasse. `None` kennzeichnet einen migrierten Alteintrag,
        /// der eine schwächere Wirkung vor der Mutation neu bestätigen muss.
        #[serde(default)]
        remove_source_best_effort_expected: Option<bool>,
    },
    /// Providerfähiges Löschen einer exakt gescannten Auswahl. Die irreversible
    /// Bestätigung erfolgt vor dem Enqueue; der Executor verbindet trotzdem frisch,
    /// wiederholt Capability-Probe und vollständigen Plan und stoppt bei Drift.
    ProviderDelete {
        endpoint: Box<BidirectionalQueueEndpoint>,
        mode: RemoteDeleteMode,
        expected_plan: Box<RemoteDeletePlan>,
    },
    Sync {
        source: String,
        target: String,
        /// `None` bedeutet dauerhaft Dry-Run. Ein gespeicherter Sandbox-Root muss bei
        /// Ausführung erneut exakt derselbe markierte Root sein.
        sandbox: Option<String>,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    /// Normale lokale Ausführung. Persistiert wird nur die Absicht; die gehaltenen
    /// Roots und die wirkungsbezogene Zustimmung bleiben ausschließlich im RAM.
    LocalSync {
        source: String,
        target: String,
        sandbox: Option<String>,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
        /// Ausschließlich Anzeige des letzten Backendprofils. Nach Neustart
        /// entsteht auch daraus weder Zustimmung noch ein Ausführungsrecht.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        execution_hint: Option<crate::real_mode::LocalSyncExecution>,
    },
    SftpSync {
        direction: SftpQueueDirection,
        connection: Box<SftpConnectionConfig>,
        local_root: String,
        remote_root: String,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    FtpsSync {
        direction: SftpQueueDirection,
        connection: Box<FtpsConnectionConfig>,
        local_root: String,
        remote_root: String,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    WebDavSync {
        direction: SftpQueueDirection,
        connection: Box<WebDavConnectionConfig>,
        local_root: String,
        remote_root: String,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    SmbSync {
        direction: SftpQueueDirection,
        connection: Box<SmbConnectionConfig>,
        local_root: String,
        remote_root: String,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    /// Beliebige providerübergreifende Richtung. Beide Endpunkte enthalten nur
    /// öffentliche Identität und Secret-Referenzen; Sitzungen entstehen pro Claim neu.
    ProviderSync {
        source: Box<BidirectionalQueueEndpoint>,
        target: Box<BidirectionalQueueEndpoint>,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
    },
    /// Gewöhnlicher Inhaltssync. Eine gespeicherte Absicht ersetzt niemals die
    /// frische, ausdrücklich bestätigte RAM-Vorbereitung dieser Ausführungsklasse.
    ContentSync {
        source: Box<BidirectionalQueueEndpoint>,
        target: Box<BidirectionalQueueEndpoint>,
        options: SyncOptions,
        expected_plan: Box<SyncPlan>,
        binding_digest: [u8; 32],
        /// Nur die gewählte Wirkung bleibt erhalten. Nach einem Neustart
        /// braucht auch dieser Auftrag eine neue Vorschau und Bestätigung.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        skip_local_backup: bool,
    },
    BidirectionalForward {
        pair_id: PairId,
        pair_name: String,
        left: Box<BidirectionalQueueEndpoint>,
        right: Box<BidirectionalQueueEndpoint>,
        baseline_path: String,
        resolutions: Vec<ConflictResolution>,
        expected_baseline_digest: Option<[u8; 32]>,
        expected_plan_digest: [u8; 32],
        expected_unresolved_digest: [u8; 32],
        expected_preview_digest: [u8; 32],
    },
    Bidirectional {
        pair_id: PairId,
        pair_name: String,
        left: Box<BidirectionalQueueEndpoint>,
        right: Box<BidirectionalQueueEndpoint>,
        baseline_path: String,
        resolutions: Vec<ConflictResolution>,
        expected_baseline_digest: Option<[u8; 32]>,
        expected_plan_digest: [u8; 32],
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum QueueState {
    Pending,
    Validating,
    Running,
    AwaitingConfirmation,
    Completed,
    Failed,
    Cancelled,
    Interrupted,
}

impl QueueState {
    fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// Neu entdeckte Lage, die vor einem weiteren Ausführungsversuch sichtbar bestätigt
/// werden muss. Der Scheduler kann daraus niemals selbst einen neuen Plan genehmigen.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "type")]
pub enum QueueAttention {
    ArchiveExtractChanged {
        reason: String,
        confirmation: String,
        current: Box<crate::archive_extract::ArchiveExtractBinding>,
    },
    ArchivePackChanged {
        reason: String,
        confirmation: String,
        current: Box<crate::archive_pack::ArchivePackBinding>,
    },
    SourceTreeChanged {
        reason: String,
        confirmation: String,
        current_tree: Option<Box<crate::vfs::InteractiveSourceTree>>,
    },
    PlanChanged {
        reason: String,
        confirmation: String,
        current_plan: Box<SyncPlan>,
    },
    ConflictsChanged {
        reason: String,
        confirmation: String,
        current_conflicts: Vec<String>,
        #[serde(default)]
        current_conflict_proofs: Vec<FileConflictProof>,
    },
    Manual {
        reason: String,
        confirmation: String,
    },
    /// Die lokale Best-Effort-Freigabe gilt für diesen Zielroot samt Inode und
    /// Mount; ein ausgetauschter Root verlangt neue Zustimmung.
    LocalFileCommit {
        reason: String,
        confirmation: String,
        target_identity: crate::vfs::LocalRootIdentity,
    },
    /// Das Ziel bewies bei der Ausführung nur noch einen Best-Effort-Commit,
    /// obwohl die Vorschau eine abgesicherte Ausführung zeigte. Die Bestätigung
    /// bindet die Erwartung des Eintrags atomar auf Best Effort um. Ein
    /// generisches `Manual` würde die Erwartung nicht ändern — derselbe Eintrag
    /// pausierte dann beim nächsten Claim erneut und wäre nie bestätigbar.
    BestEffortCommitDowngrade {
        reason: String,
        confirmation: String,
        #[serde(default)]
        copy_new_best_effort: bool,
        #[serde(default)]
        replace_best_effort: bool,
        #[serde(default)]
        remove_source_best_effort: bool,
    },
    /// Backend-RAM hält gleichzeitig die nicht serialisierbare Vorbereitung. Diese
    /// Phrase darf nicht über den allgemeinen Requeue-Pfad bestätigt werden.
    RemoteRun {
        reason: String,
        confirmation: String,
    },
    BidirectionalPlanChanged {
        reason: String,
        confirmation: String,
        current_baseline_digest: Option<[u8; 32]>,
        current_plan_digest: [u8; 32],
    },
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueueEntry {
    /// Versiegelte lokale Ergebnisquelle; Konfliktentscheidungen verändern sie nicht.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generated_source: Option<crate::generated_source::GeneratedSourceReference>,
    /// Bestätigte und unklare permanente Verzeichnisstreamwirkungen dieses Laufs.
    #[serde(
        default,
        skip_serializing_if = "crate::directory_streams::DirectoryStreamReport::is_empty"
    )]
    pub directory_stream_report: crate::directory_streams::DirectoryStreamReport,
    #[serde(
        default,
        skip_serializing_if = "crate::directory_dacl::DirectoryDaclReport::is_empty"
    )]
    pub directory_dacl_report: crate::directory_dacl::DirectoryDaclReport,
    #[serde(
        default,
        skip_serializing_if = "crate::file_dacl::FileDaclReport::is_empty"
    )]
    pub file_dacl_report: crate::file_dacl::FileDaclReport,
    #[serde(
        default,
        skip_serializing_if = "crate::created_directory_dacl::CreatedDirectoryDaclReport::is_empty"
    )]
    pub created_directory_dacl_report: crate::created_directory_dacl::CreatedDirectoryDaclReport,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub directory_dacl_recovery: bool,
    #[serde(default)]
    pub file_dacl_recovery: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub created_directory_dacl_recovery: bool,
    #[serde(default)]
    pub archive_extract_report: Option<crate::archive_extract::ArchiveExtractReport>,
    pub operation_id: String,
    pub operation: QueueOperation,
    /// Geheimnisfreie Profilstände, aus denen die persistierte Operation entstand.
    /// Alte CLI- und Journal-Einträge dürfen leer bleiben; GUI-Remoteoperationen
    /// binden jede beteiligte Profil-ID genau einmal.
    #[serde(default)]
    pub profile_bindings: Vec<crate::RemoteProfileBinding>,
    pub created_unix_ms: u128,
    pub state: QueueState,
    pub attempts: u32,
    pub progress: Progress,
    pub attention: Option<QueueAttention>,
    pub error: Option<String>,
    /// Maschinenlesbarer Code des sichtbaren Fehlers. Journalversion 18 ergänzt
    /// ihn, damit insbesondere ein unklarer Mutationsausgang nach einem Neustart
    /// nicht wieder wie ein gewöhnlicher, wiederholbarer I/O-Fehler aussieht.
    #[serde(default)]
    pub error_code: Option<crate::ErrorCode>,
    /// Sichtbare Prüfpfade eigener Tempdateien, deren Entfernung nach Abbruch
    /// nicht atomar an den ursprünglichen Eintrag gebunden werden konnte. Sie
    /// autorisieren niemals ein automatisches Löschen.
    #[serde(default)]
    pub temp_recovery_paths: Vec<String>,
    #[serde(default)]
    pub retained_backup_paths: Vec<String>,
    /// Terminale Dateioperation mit ausgelassenem Dateiinhalt; kein Wiederholauftrag.
    #[serde(default)]
    pub file_incomplete: bool,
    /// Nur `true`, wenn zu genau diesem bidirektionalen Eintrag ein persistentes
    /// Core-Laufjournal existiert. Die Oberfläche leitet Recovery nie aus Text oder
    /// Status allein ab.
    #[serde(default)]
    pub recovery_available: bool,
    /// Bestätigte Wirkungslosigkeit eines fehlgeschlagenen Auftrags.
    /// `Some(true)` bedeutet: über alle Phasen und Versuche hinweg wurde keine
    /// Dateiwirkung beobachtet; nur dann räumt ein Neustart einen `Failed`-Eintrag
    /// automatisch ab. `None` (Altjournale) und `Some(false)` bleiben konservativ offen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effect_free: Option<bool>,
    /// Die Datenwirkung ist erfolgreich abgeschlossen, ihr Core-Journal aber noch
    /// nicht abgebaut. Bei `Completed`/`Cancelled` bindet derselbe Queue-Commit den
    /// Marker; bei `Interrupted` muss dieser terminale Commit erst nachgeholt werden.
    /// In beiden Fällen ist ausschließlich Cleanup erlaubt, nie neue Dateiwirkung.
    #[serde(default)]
    pub bidirectional_completion_recovery: Option<BidirectionalCompletionRecovery>,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum QueueRecoveryReason {
    OutcomeUnclear,
    SettlementPending,
    DecisionRequired,
    Interrupted,
    Failed,
    Retained,
    Incomplete,
}

impl QueueEntry {
    /// Nur abgeschlossene Meldungen ohne weiteren Arbeits- oder Prüfauftrag
    /// gehören zur aktuellen Fenstersitzung. Spezielle Wiederaufnahmewege
    /// behalten ihren Eintrag unabhängig von dessen Alter.
    pub fn session_result(&self) -> bool {
        if !self.state.is_terminal()
            || self.attention.is_some()
            || self.recovery_available
            || self.bidirectional_completion_recovery.is_some()
            || !self.temp_recovery_paths.is_empty()
            || !self.retained_backup_paths.is_empty()
            || self.file_incomplete
            || self.directory_dacl_recovery
            || self.file_dacl_recovery
            || self.created_directory_dacl_recovery
            || !self.directory_stream_report.is_empty()
            || !self.directory_dacl_report.is_empty()
            || !self.file_dacl_report.is_empty()
            || !self.created_directory_dacl_report.is_empty()
            || !self.progress.directory_stream_report.is_empty()
            || !self.progress.directory_dacl_report.is_empty()
            || !self.progress.file_dacl_report.is_empty()
            || !self.progress.created_directory_dacl_report.is_empty()
            || matches!(
                self.error_code,
                Some(crate::ErrorCode::OutcomeUnclear | crate::ErrorCode::ReplanRequired)
            )
            || matches!(
                self.progress.phase.as_str(),
                "generated_cleanup"
                    | "resumable_discard"
                    | "resumable_outcome_check"
                    | "completion_unclear"
            )
            || has_legacy_unbound_webdav_delete(self)
            || (self.generated_source.is_some() && self.state != QueueState::Completed)
            || self.archive_extract_report.as_ref().is_some_and(|report| {
                !report.recovery_paths.is_empty()
                    || report.failed != 0
                    || report.unstarted != 0
                    || (report.has_effect && self.state != QueueState::Completed)
            })
        {
            return false;
        }
        match &self.operation {
            QueueOperation::File { .. }
            | QueueOperation::ProviderFile { .. }
            | QueueOperation::ProviderDelete { .. }
            | QueueOperation::Sync { .. }
            | QueueOperation::LocalSync { .. }
            | QueueOperation::SftpSync { .. }
            | QueueOperation::FtpsSync { .. }
            | QueueOperation::WebDavSync { .. }
            | QueueOperation::SmbSync { .. }
            | QueueOperation::ProviderSync { .. }
            | QueueOperation::ContentSync { .. }
            | QueueOperation::ArchivePack { .. } => true,
            QueueOperation::ResumableCopy { checkpoint, .. } => {
                checkpoint.is_none() && self.state != QueueState::Failed
            }
            QueueOperation::ArchiveExtract { .. }
            | QueueOperation::Bidirectional { .. }
            | QueueOperation::BidirectionalForward { .. } => self.state != QueueState::Failed,
            QueueOperation::ArchiveUpload { .. }
            | QueueOperation::FtpsRecovery { .. }
            | QueueOperation::RenameCycleRecovery { .. } => false,
        }
    }

    pub fn can_dismiss_failure(&self) -> bool {
        self.state == QueueState::Failed && self.session_result()
    }

    /// Anzeigegrund, ohne eine Freigabe für eine weitere Wirkung abzuleiten.
    pub fn recovery_reason(&self) -> Option<QueueRecoveryReason> {
        use QueueRecoveryReason as Reason;
        if self.error_code == Some(crate::ErrorCode::OutcomeUnclear) {
            return Some(Reason::OutcomeUnclear);
        }
        if self.bidirectional_completion_recovery.is_some() {
            return Some(Reason::SettlementPending);
        }
        match self.state {
            QueueState::AwaitingConfirmation => Some(Reason::DecisionRequired),
            QueueState::Interrupted => Some(Reason::Interrupted),
            QueueState::Failed => Some(Reason::Failed),
            QueueState::Completed | QueueState::Cancelled => {
                if !self.temp_recovery_paths.is_empty()
                    || !self.retained_backup_paths.is_empty()
                    || self.recovery_available
                    || (self.state == QueueState::Cancelled && self.generated_source.is_some())
                {
                    Some(Reason::Retained)
                } else if self.file_incomplete {
                    Some(Reason::Incomplete)
                } else {
                    None
                }
            }
            QueueState::Pending | QueueState::Validating | QueueState::Running => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidirectionalCompletionRecovery {
    Complete,
    RolledBack,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct QueueSnapshot {
    pub version: u32,
    /// Monotone Journalrevision für die Zusammenführung getrennter Event- und
    /// Command-Antwortwege im Frontend. Alte Journale beginnen sicher bei null.
    #[serde(default)]
    pub revision: u64,
    pub paused: bool,
    pub stop_on_error: bool,
    pub entries: Vec<QueueEntry>,
}

impl QueueSnapshot {
    /// Übersetzt historische Meldungen ausschließlich in einer Anzeigekopie.
    /// Die Originaltexte im Journal bleiben für Schemaerkennung und Recovery erhalten.
    pub fn localize_display_errors(&mut self) {
        if !is_en() {
            return;
        }
        for entry in &mut self.entries {
            let localize_tree = |tree: &mut crate::vfs::InteractiveSourceTree| {
                for item in &mut tree.omitted {
                    if item.display_reason() != item.reason {
                        item.reason = item.display_reason().to_owned();
                    }
                }
            };
            if let QueueOperation::ProviderFile {
                source_tree_expected: Some(tree),
                ..
            } = &mut entry.operation
            {
                localize_tree(tree);
            }
            if let Some(QueueAttention::SourceTreeChanged {
                current_tree: Some(tree),
                ..
            }) = &mut entry.attention
            {
                localize_tree(tree);
            }
            if let Some(message) = entry.error.as_deref().and_then(english_legacy_queue_error) {
                entry.error = Some(message);
            }
        }
    }
}

fn english_legacy_queue_error(message: &str) -> Option<String> {
    const WEBDAV_UNCLEAR_EN: &str = "This older WebDAV deletion plan lacks an unambiguously bound server or root identity, and the previous process may have made changes. Check for possible partial effects manually. Do not retry this entry or treat it as a new plan.";
    let translation = match message {
        LEGACY_WEBDAV_REPLAN_ERROR => "This older WebDAV deletion plan lacks an unambiguously bound server or root identity. It was never executed and must not be retried. Reload the destination and confirm the selection again.",
        LEGACY_WEBDAV_UNCLEAR_ERROR => WEBDAV_UNCLEAR_EN,
        LEGACY_REMOTE_IDENTITY_REPLAN_ERROR => "This older FTPS/WebDAV deletion plan uses the previous server identity format. It had not started. Explicitly replan the operation with a new preview.",
        LEGACY_REMOTE_IDENTITY_UNCLEAR_ERROR => "This older FTPS/WebDAV deletion plan uses the previous server identity format and may already have made partial changes. Check the destination and recovery paths manually. The old plan will never be retried.",
        DISCARDED_ATTENTION_ERROR => "The newly discovered changes were declined, and the operation was discarded",
        _ if message.strip_suffix(LEGACY_WEBDAV_REVIEWED_SUFFIX) == Some(LEGACY_WEBDAV_UNCLEAR_ERROR) => {
            return Some(format!("{WEBDAV_UNCLEAR_EN} Manual review was confirmed and the old plan is closed."));
        }
        _ => return None,
    };
    Some(translation.into())
}

impl Default for QueueSnapshot {
    fn default() -> Self {
        Self {
            version: QUEUE_JOURNAL_VERSION,
            revision: 0,
            paused: false,
            stop_on_error: false,
            entries: Vec::new(),
        }
    }
}

fn bidirectional_recovery_kind(
    operation: &QueueOperation,
) -> crate::bidirectional::BidirectionalRunRecovery {
    if let QueueOperation::BidirectionalForward { baseline_path, .. } = operation {
        return match crate::bidirectional::forward::forward_bidirectional_journal_status(Path::new(
            baseline_path,
        )) {
            Ok(None) => crate::bidirectional::BidirectionalRunRecovery::Absent,
            Ok(Some(status)) if status.baseline_completion_available => {
                crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup
            }
            Ok(Some(_)) | Err(_) => {
                crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback
            }
        };
    }
    let QueueOperation::Bidirectional { baseline_path, .. } = operation else {
        return crate::bidirectional::BidirectionalRunRecovery::Absent;
    };
    // Auch ein beschädigtes Journal ist ein erreichbarer Recoverybefund und darf
    // nicht als gewöhnlicher Retry ausgegeben werden. Nur `Ok(None)` beweist, dass
    // kein Laufjournal existiert.
    crate::bidirectional::classify_bidirectional_run_recovery(Path::new(baseline_path))
        .unwrap_or(crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback)
}

/// Thread-sicherer Queue-Speicher. Jede sichtbare Zustandsänderung wird unter demselben
/// Mutex atomar auf Platte geschrieben, bevor ein anderer Starter sie beobachten kann.
pub struct OperationQueue {
    path: PathBuf,
    journal: Mutex<QueueSnapshot>,
    // Immer unter der Journal-Sperre lesen und schreiben. Das Journal im RAM
    // bleibt eine exakte Kopie des Hauptjournals für dessen Fehler-Readback.
    resume_progress: Mutex<Option<resume_progress::CheckpointRecord>>,
    /// Ein nicht lesbarer oder unerwarteter Stand nach einem möglicherweise
    /// wirkenden atomaren Rename darf nie durch einen zweiten Schreibversuch
    /// überschrieben werden. Erst ein erneutes Öffnen klärt den Diskstand.
    journal_outcome_unclear: AtomicBool,
    #[cfg(test)]
    fail_terminal_progress_update: AtomicBool,
    #[cfg(test)]
    fail_nonterminal_progress_update_after: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    terminal_progress_update_attempts: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    fail_next_file_failure_commit: AtomicBool,
    #[cfg(test)]
    fail_next_file_completion_commit: AtomicBool,
    #[cfg(test)]
    fail_reconcile_sync: AtomicBool,
    /// Mehrere Fensterqueues desselben Prozesses teilen diesen Besitzer. Ein zweiter
    /// GUI-/CLI-Prozess bleibt durch denselben offenen Deskriptor ausgeschlossen.
    _process_lock: Arc<OperationQueueProcessLock>,
}

/// Nicht frei konstruierbarer Beleg dafür, welche bereits persistierte
/// Core-Wirkung die Queue nur noch terminal festschreiben darf.
#[derive(Clone, Copy)]
struct BidirectionalCompletionProof(BidirectionalCompletionRecovery);

/// Prozessbesitz über alle Queue-Journale eines Konfigurationsordners. Die App
/// erwirbt ihn einmal und reicht ihn an jede Fensterqueue weiter; die CLI nutzt über
/// [`OperationQueue::open`] weiterhin automatisch einen exklusiven Besitzer.
pub struct OperationQueueProcessLock {
    directory: PathBuf,
    root: crate::local_fs::RootHandle,
    file: File,
    lock_owner: u32,
}

impl Drop for OperationQueueProcessLock {
    fn drop(&mut self) {
        // close allein hält flock bis zum letzten geerbten FD. Nur der
        // ursprüngliche Besitzer darf beim Ende seiner letzten Fensterqueue
        // ausdrücklich freigeben; ein fork-Kind darf den Elternlock nicht lösen.
        if self.lock_owner == std::process::id() {
            let _ = crate::os_lock::unlock(&self.file);
        }
    }
}

/// Laufzeitkontext bleibt außerhalb des Journals. Insbesondere wird der aktuell
/// validierte Sandbox-Root erneut mit dem gespeicherten Ausführungsmodus verglichen.
pub struct LocalQueueExecution {
    pub sandbox: Option<PathBuf>,
    pub sync_quarantine: Option<PathBuf>,
    pub max_delete_entries: u64,
    pub max_delete_fraction: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueOperationClass {
    File,
    Sync,
}

#[derive(Debug)]
pub enum QueueExecutionResult {
    File(OpStats),
    Sync(SyncStats),
    Bidirectional(LocalBidirectionalStats),
    AwaitingConfirmation {
        class: QueueOperationClass,
        reason: String,
    },
}

/// Fehler eines Provider-Dateilaufs samt bis dahin sicher bekannten Wirkungen.
/// Der eigentliche `io::Error` bleibt unverändert, damit sein `ErrorCode` erhalten
/// bleibt; CLI und Audit können die Teilbilanz getrennt serialisieren.
#[derive(Debug)]
pub struct ProviderFileExecutionFailure {
    /// Fachlicher Executorfehler. Er bleibt auch dann unverändert erhalten, wenn
    /// der anschließende atomare Queueabschluss seinerseits scheitert.
    pub error: io::Error,
    /// Fehler der terminalen Journalisierung in zeitlicher Reihenfolge. Aufrufer
    /// dürfen den Abschluss mit denselben strukturierten Recoverypfaden erneut
    /// versuchen, den fachlichen Fehler aber niemals damit überschreiben.
    pub journal_errors: Vec<io::Error>,
    pub actuals: Box<FileOperationActuals>,
    /// Letzter vom Dateiexecutor gemeldeter Fortschritt. Er bleibt auch dann
    /// erhalten, wenn gerade dessen Queue-Commit scheitert.
    pub progress: Box<Progress>,
    /// Eine vollständig vollzogene Dateioperation, deren terminaler Queuecommit
    /// noch nicht sicher geschrieben werden konnte. Aufrufer dürfen ausschließlich
    /// diesen Abschluss erneut schreiben, niemals die Dateioperation wiederholen
    /// oder den Eintrag als gewöhnlich fehlgeschlagen markieren.
    pub pending_completion: Option<Box<PendingFileCompletion>>,
    /// Exakter Lauf, in dem bereits bestätigte Altziele geparkt wurden. Der Pfad
    /// ist nur bei einer Teilwirkung gesetzt und bleibt getrennt vom Fehlertext
    /// maschinenlesbar.
    pub recovery: Option<ProviderFileRecovery>,
}

#[derive(Clone, Debug)]
pub struct PendingFileCompletion {
    cancelled: bool,
    progress: Progress,
    temp_recovery_paths: Vec<String>,
    audit_operation: &'static str,
    audit_context: ProviderAuditContext,
    pub stats: OpStats,
}

impl ProviderFileExecutionFailure {
    pub fn into_io_error(self) -> io::Error {
        public_file_execution_error(self)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ProviderFileRecovery {
    /// Exakter aktuell maßgeblicher Recoverypfad. Während der Basisanlage ist das
    /// `.doppeldecker-quarantine`; unmittelbar vor der Laufanlage wird das Feld auf
    /// den reservierten Laufpfad fortgeschrieben. So existiert vor jeder Mutation
    /// bereits ein strukturierter Pfad, ohne einen noch nicht angelegten Lauf als
    /// sichtbar vorzutäuschen.
    pub quarantine_run: String,
    pub parked_entries: u64,
}

fn public_file_execution_error(failure: ProviderFileExecutionFailure) -> io::Error {
    let mut paths = crate::error::recovery_paths(&failure.error);
    for error in &failure.journal_errors {
        paths.extend(crate::error::recovery_paths(error));
    }
    paths.extend(failure.actuals.temp_recovery_paths.iter().cloned());
    paths.extend(failure.actuals.retained_backup_paths.iter().cloned());
    if let Some(recovery) = &failure.recovery {
        paths.push(recovery.quarantine_run.clone());
    }
    if let Some(completion) = &failure.pending_completion {
        paths.extend(completion.temp_recovery_paths.iter().cloned());
    }
    let execution_outcome_unclear = crate::error_code(&failure.error)
        == crate::ErrorCode::OutcomeUnclear
        || failure
            .journal_errors
            .iter()
            .any(|error| crate::error_code(error) == crate::ErrorCode::OutcomeUnclear);
    let primary = if crate::error_code(&failure.error) == crate::ErrorCode::OutcomeUnclear {
        &failure.error
    } else {
        failure.journal_errors.last().unwrap_or(&failure.error)
    };
    // Ein vorhandener Abschlussdatensatz bedeutet: Die Dateioperation ist bereits
    // vollständig vollzogen. Scheitert danach auch der erneute Journalcommit, ist
    // nicht die Dateiwirkung fehlgeschlagen, sondern ihr dauerhaft gespeicherter
    // Queuezustand unklar. Der konkrete Speicherfehler bleibt unten als Detail
    // erhalten, darf aber nicht als öffentlicher Hauptcode erscheinen.
    let completion_outcome_unclear =
        failure.pending_completion.is_some() && !failure.journal_errors.is_empty();
    let code = if completion_outcome_unclear || execution_outcome_unclear {
        crate::ErrorCode::OutcomeUnclear
    } else {
        crate::error_code(primary)
    };
    let kind = if completion_outcome_unclear || execution_outcome_unclear {
        io::ErrorKind::Other
    } else {
        primary.kind()
    };
    let actuals = serde_json::to_string(&failure.actuals)
        .unwrap_or_else(|_| "{\"actuals\":\"nicht_serialisierbar\"}".into());
    let recovery = serde_json::to_string(&failure.recovery)
        .unwrap_or_else(|_| "{\"recovery\":\"nicht_serialisierbar\"}".into());
    let progress = serde_json::to_string(&failure.progress)
        .unwrap_or_else(|_| "{\"progress\":\"nicht_serialisierbar\"}".into());
    let journal_errors = failure
        .journal_errors
        .iter()
        .map(|error| format!("{}: {error}", crate::error_code(error).as_str()))
        .collect::<Vec<_>>()
        .join("; ");
    let wrapped = crate::error::coded_error(
        kind,
        code,
        if is_en() {
            format!(
            "Execution error {}: {}; file operation took effect without durable queue completion: {}; queue journal errors: [{}]; last progress: {progress}; known file operation effects: {actuals}; recovery: {recovery}",
            crate::error_code(&failure.error).as_str(),
            failure.error,
            failure.pending_completion.is_some(),
            journal_errors,
        )
        } else {
            format!(
            "Ausführungsfehler {}: {}; terminale Dateiwirkung ohne dauerhaften Queueabschluss: {}; Queue-Journalfehler: [{}]; letzter Fortschritt: {progress}; bekannte Dateioperationswirkungen: {actuals}; Recovery: {recovery}",
            crate::error_code(&failure.error).as_str(),
            failure.error,
            failure.pending_completion.is_some(),
            journal_errors,
        )
        },
    );
    crate::error::with_recovery_paths(wrapped, &paths)
}

/// Wirkungsspezifische Klasse, die unmittelbar vor dem Mutationsbeginn aus den
/// frisch geprüften Providerfähigkeiten feststeht. Sie bleibt absichtlich intern:
/// Das Queue-Audit braucht nur den stabilen, pfadfreien Beleg und darf daraus kein
/// neues Ausführungsrecht ableiten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
enum ProviderAuditExecutionClass {
    Assured,
    BestEffort,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ProviderAuditContext {
    source_provider: Option<crate::ProviderKind>,
    target_provider: crate::ProviderKind,
    execution_class: ProviderAuditExecutionClass,
    source_removal_best_effort_expected: bool,
    target_copy_new_best_effort_expected: bool,
    target_replace_best_effort_expected: bool,
    source_removal_best_effort_actual: Option<bool>,
    target_copy_new_best_effort_actual: Option<bool>,
    target_replace_best_effort_actual: Option<bool>,
}

/// Hält die beiden ausschließlich für eine Wiederherstellung bestimmten
/// Auditfelder zusammen. Dadurch bleibt der Aufruf übersichtlich, obwohl ein
/// Providerlauf seine Quarantäne und ein lokaler Lauf liegen gebliebene
/// Temp-Dateien getrennt ausweisen kann.
struct FileRecoveryPaths<'a> {
    temporary: &'a [String],
    backups: &'a [String],
}

struct FileAuditRecovery<'a> {
    provider: Option<&'a ProviderFileRecovery>,
    temp_paths: &'a [String],
    retained_backups: &'a [String],
}

fn audit_context_with_actuals(
    context: ProviderAuditContext,
    actuals: &FileOperationActuals,
) -> ProviderAuditContext {
    ProviderAuditContext {
        source_removal_best_effort_actual: actuals.source_removal_best_effort,
        target_copy_new_best_effort_actual: actuals.target_copy_new_best_effort,
        target_replace_best_effort_actual: actuals.target_replace_best_effort,
        ..context
    }
}

fn provider_audit_label(kind: crate::ProviderKind) -> &'static str {
    match kind {
        crate::ProviderKind::Local => "local",
        crate::ProviderKind::Sftp => "sftp",
        crate::ProviderKind::Ftps => "ftps",
        crate::ProviderKind::WebDav => "webdav",
        crate::ProviderKind::Smb => "smb",
    }
}

fn provider_file_audit_class(
    target_capabilities: Option<&crate::ProviderFileCapabilities>,
    overwrite: bool,
    source_removal_best_effort: bool,
) -> ProviderAuditExecutionClass {
    let best_effort = source_removal_best_effort
        || target_capabilities.is_some_and(|capabilities| {
            (!capabilities.copy_new && capabilities.copy_new_best_effort)
                || (overwrite && !capabilities.replace && capabilities.replace_best_effort)
        });
    if best_effort {
        ProviderAuditExecutionClass::BestEffort
    } else {
        // Lokale Ziele und der separat geprüfte Rename-Schnellweg besitzen keinen
        // ProviderFileCapabilities-Wert; beide laufen ausschließlich abgesichert.
        ProviderAuditExecutionClass::Assured
    }
}

fn connect_queue_endpoint_with_credential_attention(
    queue: &OperationQueue,
    operation_id: &str,
    endpoint: &BidirectionalQueueEndpoint,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<Option<ProviderEndpoint>> {
    match endpoint.connect(secrets) {
        Ok(endpoint) => Ok(Some(endpoint)),
        Err(error)
            if !matches!(endpoint, BidirectionalQueueEndpoint::Local { .. })
                && matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                ) =>
        {
            let reason = tr(
                "Provider-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt",
                "Provider credentials are unavailable or were rejected",
            )
            .to_string();
            queue.require_confirmation(
                operation_id,
                QueueAttention::Manual {
                    reason,
                    confirmation: format!("SECRET {}", short_id(operation_id)),
                },
            )?;
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn provider_delete_audit_class(mode: RemoteDeleteMode) -> ProviderAuditExecutionClass {
    match mode {
        RemoteDeleteMode::Quarantine => ProviderAuditExecutionClass::Assured,
        // Ohne erreichbaren Restoreweg ist das ausdrücklich bestätigte dauerhafte
        // Löschen die vorgesehene Best-Effort-Wirkung.
        RemoteDeleteMode::Permanent => ProviderAuditExecutionClass::BestEffort,
    }
}

pub enum SftpQueuePreparation {
    Ready(Box<PreparedSftpQueueRun>),
    AwaitingConfirmation { reason: String },
}

pub enum BidirectionalQueuePreparation {
    Ready(Box<PreparedBidirectionalQueueRun>),
    AwaitingConfirmation { reason: String },
}

/// Nicht serialisierbare lokale Vorbereitung eines bidirektionalen Queue-Eintrags.
/// Root-Handles, Journal-Lock und Einmal-Permit bleiben ausschließlich im Backend-RAM.
pub struct PreparedBidirectionalQueueRun {
    operation_id: String,
    prepared: PreparedLocalBidirectionalRun,
}

impl PreparedBidirectionalQueueRun {
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn preview(&self) -> &crate::LocalBidirectionalPreview {
        self.prepared.preview()
    }
}

/// Kurzlebige Queue-Vorbereitung. Verbindung, Handles und Permit bleiben ausschließlich
/// im RAM und werden nie Teil von [`QueueSnapshot`].
pub struct PreparedSftpQueueRun {
    operation_id: String,
    prepared: PreparedSftpRealRun,
}

impl PreparedSftpQueueRun {
    pub fn operation_id(&self) -> &str {
        &self.operation_id
    }

    pub fn preview(&self) -> &crate::RealRunPreview {
        self.prepared.preview()
    }
}

impl OperationQueue {
    pub fn open(path: impl Into<PathBuf>) -> io::Result<Self> {
        let path = path.into();
        let process_lock = Arc::new(OperationQueueProcessLock::acquire(&path)?);
        Self::open_with_process_lock(path, process_lock)
    }

    pub fn open_with_process_lock(
        path: impl Into<PathBuf>,
        process_lock: Arc<OperationQueueProcessLock>,
    ) -> io::Result<Self> {
        Self::open_journal(path.into(), process_lock, false)
    }

    /// Die CLI liest auch abgeschlossene Einträge. Nur ein neues GUI-Fenster
    /// beginnt nach abgeschlossener Recovery ohne die Meldungen der Vorsitzung.
    pub fn open_for_window(
        path: impl Into<PathBuf>,
        process_lock: Arc<OperationQueueProcessLock>,
    ) -> io::Result<Self> {
        Self::open_journal(path.into(), process_lock, true)
    }

    fn open_journal(
        requested_path: PathBuf,
        process_lock: Arc<OperationQueueProcessLock>,
        new_session: bool,
    ) -> io::Result<Self> {
        let parent = queue_parent(&requested_path)?;
        if parent != process_lock.directory {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Queue-Journal und Prozesssperre gehören zu verschiedenen Konfigurationsordnern", "The queue journal and process lock belong to different configuration folders"),
            ));
        }
        let name = requested_path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Queue-Journal braucht einen Dateinamen",
                    "The queue journal requires a file name",
                ),
            )
        })?;
        // Der gemeinsame Prozesslock ist bereits an den kanonischen Elternordner
        // gebunden. Auch das Journal selbst verwendet fortan genau diesen Präfix;
        // dadurch kann der descriptor-relative Leser stabile Systemsymlinks wie
        // macOS `/var` zulassen, ohne später einem austauschbaren Pfad zu folgen.
        let path = parent.join(name);
        let (mut snapshot, journal_missing) = match read_snapshot_bound(&process_lock.root, &path) {
            Ok(snapshot) => (snapshot, false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                (QueueSnapshot::default(), true)
            }
            Err(error) => return Err(error),
        };
        // Bei der Wiederherstellung neu entstandene Fehler zuerst anzeigen.
        let mut previous_results: HashSet<_> = snapshot
            .entries
            .iter()
            .filter(|entry| new_session && entry.session_result())
            .map(|entry| entry.operation_id.clone())
            .collect();
        let source_version = snapshot.version;
        let migrated = journal::migrate_snapshot(&mut snapshot)?;
        // Seit Version 46 bleibt der separate Teilkopiebeleg unverändert.
        // Die Migration des Rückupload-Tags ändert diesen Beleg nicht.
        let mut recovered = source_version >= 46
            && snapshot.entries.iter().any(|entry| {
                entry.state == QueueState::Running
                    && matches!(entry.operation, QueueOperation::ResumableCopy { .. })
            })
            && resume_progress::recover(&process_lock.root, &path, &mut snapshot)?;
        for entry in &mut snapshot.entries {
            // Frühere Migrationen haben auch einen bereits versuchten Retry als
            // sicher ungestartet markiert. Die erhaltene Versuchszahl und
            // Recoverydaten korrigieren diesen Altstand vor der Validierung.
            if has_legacy_unbound_webdav_delete(entry)
                && entry.state == QueueState::Failed
                && entry.error_code == Some(crate::ErrorCode::PlanDrift)
                && entry.attention.is_none()
                && has_prior_execution_evidence(entry)
            {
                entry.state = QueueState::Interrupted;
                entry.progress.phase = "recovery".into();
                entry.progress.current.clear();
                entry.error = Some(LEGACY_WEBDAV_UNCLEAR_ERROR.into());
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                entry.recovery_available = false;
                entry.bidirectional_completion_recovery = None;
                recovered = true;
            }
        }
        let mut operation_ids = HashSet::with_capacity(snapshot.entries.len());
        for entry in &snapshot.entries {
            if entry.operation_id.is_empty() || !operation_ids.insert(entry.operation_id.as_str()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "Queue-Journal enthält eine leere oder mehrfach vergebene Operations-ID",
                        "The queue journal contains an empty or duplicate operation ID",
                    ),
                ));
            }
            validate_persisted_entry_state(entry, process_lock.root.path()).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    if is_en() {
                        format!(
                            "Queue entry {} has an invalid state record: {error}",
                            entry.operation_id
                        )
                    } else {
                        format!(
                            "Queue-Eintrag {} besitzt einen ungültigen Zustandsdatensatz: {error}",
                            entry.operation_id
                        )
                    },
                )
            })?;
            validate_persisted_entry_operation(entry).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    if is_en() {
                        format!("Queue entry {} is invalid: {error}", entry.operation_id)
                    } else {
                        format!("Queue-Eintrag {} ist ungültig: {error}", entry.operation_id)
                    },
                )
            })?;
            validate_profile_bindings(&entry.profile_bindings).map_err(|error| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    if is_en() {
                        format!(
                            "Queue entry {} has invalid profile bindings: {error}",
                            entry.operation_id
                        )
                    } else {
                        format!(
                            "Queue-Eintrag {} besitzt ungültige Profilbindungen: {error}",
                            entry.operation_id
                        )
                    },
                )
            })?;
        }
        let staging_recovery =
            crate::local_staging::recover_queue_beneath(&path, &process_lock.root)?;
        if source_version < 37
            && staging_recovery.iter().any(|recovery| {
                recovery.before_children_recovery
                    != crate::created_directory_dacl::BeforeChildrenRecovery::Absent
                    || before_children_report(&recovery.created_directory_dacl_report)
            })
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Altes Queuejournal kann keine V8-Recovery aufnehmen",
                    "The old queue journal cannot store V8 recovery",
                ),
            ));
        }
        for recovery in &staging_recovery {
            if recovery.before_children_recovery
                == crate::created_directory_dacl::BeforeChildrenRecovery::Pending
            {
                let matches_original = snapshot.entries.iter().any(|entry| {
                    entry.operation_id == recovery.operation
                        && operation_sync_plan(&entry.operation)
                            .is_some_and(|plan| before_children_class(&entry.operation, plan))
                });
                if !matches_original {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        tr("V8-Recovery ohne ursprünglichen NativeBestEffort-ContentSync/CreateDir", "V8 recovery lacks the original NativeBestEffort ContentSync or CreateDir operation"),
                    ));
                }
            }
        }
        for recovery in &staging_recovery {
            if snapshot
                .entries
                .iter()
                .any(|entry| entry.operation_id == recovery.operation)
            {
                continue;
            }
            if recovery.directory_dacl_acknowledged
                && recovery.paths.is_empty()
                && recovery.directory_dacl_report.is_empty()
            {
                continue;
            }
            let Some((root, account_digest)) = &recovery.ftps_root else {
                continue;
            };
            snapshot.entries.push(QueueEntry {
                file_incomplete: false,
            generated_source: None,
            effect_free: None,
            directory_stream_report: Default::default(),
            directory_dacl_report: Default::default(),
            file_dacl_report: Default::default(),
            created_directory_dacl_report:Default::default(),
            archive_extract_report: None,
            directory_dacl_recovery: false,
            file_dacl_recovery: false,
            created_directory_dacl_recovery:false,
                operation_id: recovery.operation.clone(),
                operation: QueueOperation::FtpsRecovery { identity: Box::new(root.clone()), account_digest: *account_digest },
                profile_bindings: Vec::new(),
                created_unix_ms: unix_millis()?,
                state: QueueState::Interrupted,
                attempts: 1,
                progress: Progress::default(),
                attention: None,
                error: Some(tr("FTPS-Vorbereitung wurde unterbrochen; mögliche Proben- und STOU-Reste prüfen. Ein STOU-Name kann unbekannt sein. Kein automatischer Wiederholungs- oder Löschweg.", "FTPS preparation was interrupted. Check for possible leftover probes and STOU files. A STOU name may be unknown. There is no automatic retry or deletion.").into()),
                error_code: Some(crate::ErrorCode::OutcomeUnclear),
                temp_recovery_paths: recovery.paths.clone(),
                retained_backup_paths: Vec::new(),
                recovery_available: false,
                bidirectional_completion_recovery: None,
            });
            recovered = true;
        }
        for entry in &mut snapshot.entries {
            // Eine gespeicherte Klasse ersetzt keine frisch angezeigte Wirkung.
            // Ein offener Tempintent sperrt ohnehin jede Wiederholung; sicher noch
            // nicht gestartete Additionen fragen nach dem Neustart erneut.
            if !matches!(entry.state, QueueState::Completed | QueueState::Cancelled) {
                if let QueueOperation::ProviderFile {
                    kind: FileQueueKind::Copy,
                    source,
                    target,
                    overwrite: false,
                    copy_new_best_effort_expected,
                    ..
                } = &mut entry.operation
                {
                    if (matches!(target.as_ref(), BidirectionalQueueEndpoint::Ftps { .. })
                        || (matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
                            && matches!(
                                target.as_ref(),
                                BidirectionalQueueEndpoint::WebDav { .. }
                            )))
                        && copy_new_best_effort_expected.take().is_some()
                    {
                        recovered = true;
                    }
                }
            }
            for recovery in staging_recovery
                .iter()
                .filter(|recovery| recovery.operation == entry.operation_id)
            {
                let before = entry.directory_stream_report.clone();
                entry
                    .directory_stream_report
                    .merge(&recovery.directory_stream_report);
                recovered |= before != entry.directory_stream_report;
                if recovery.directory_dacl_acknowledged {
                    recovered |= entry.directory_dacl_report != recovery.directory_dacl_report
                        || entry.progress.directory_dacl_report != recovery.directory_dacl_report
                        || entry.directory_dacl_recovery;
                    entry.directory_dacl_report = recovery.directory_dacl_report.clone();
                    entry.progress.directory_dacl_report = recovery.directory_dacl_report.clone();
                    entry.directory_dacl_recovery = false;
                    let previous = entry.temp_recovery_paths.len();
                    entry
                        .temp_recovery_paths
                        .retain(|path| !recovery.directory_dacl_acknowledged_paths.contains(path));
                    recovered |= previous != entry.temp_recovery_paths.len();
                } else {
                    let before = entry.directory_dacl_report.clone();
                    entry
                        .directory_dacl_report
                        .merge(&recovery.directory_dacl_report);
                    recovered |= before != entry.directory_dacl_report;
                    if recovery.directory_dacl_recovery && !entry.directory_dacl_recovery {
                        entry.directory_dacl_recovery = true;
                        recovered = true;
                    }
                }
                let previous_report = entry.file_dacl_report.clone();
                entry
                    .file_dacl_report
                    .reconcile(&recovery.file_dacl_resolved, &recovery.file_dacl_report);
                entry.progress.file_dacl_report = entry.file_dacl_report.clone();
                recovered |= previous_report != entry.file_dacl_report;
                if recovery.file_dacl_acknowledged {
                    recovered |= entry.file_dacl_recovery;
                    entry.file_dacl_recovery = false;
                    let previous = entry.temp_recovery_paths.len();
                    entry
                        .temp_recovery_paths
                        .retain(|path| !recovery.file_dacl_acknowledged_paths.contains(path));
                    recovered |= previous != entry.temp_recovery_paths.len();
                } else if recovery.file_dacl_recovery && !entry.file_dacl_recovery {
                    entry.file_dacl_recovery = true;
                    recovered = true;
                }
                let previous_report = entry.created_directory_dacl_report.clone();
                entry.created_directory_dacl_report.reconcile(
                    &recovery.created_directory_dacl_resolved,
                    &recovery.created_directory_dacl_report,
                );
                entry.progress.created_directory_dacl_report =
                    entry.created_directory_dacl_report.clone();
                recovered |= previous_report != entry.created_directory_dacl_report;
                if recovery.created_directory_dacl_acknowledged {
                    recovered |= entry.created_directory_dacl_recovery;
                    entry.created_directory_dacl_recovery = false;
                    let previous = entry.temp_recovery_paths.len();
                    entry.temp_recovery_paths.retain(|path| {
                        !recovery
                            .created_directory_dacl_acknowledged_paths
                            .contains(path)
                    });
                    recovered |= previous != entry.temp_recovery_paths.len();
                } else if recovery.created_directory_dacl_recovery
                    && !entry.created_directory_dacl_recovery
                {
                    entry.created_directory_dacl_recovery = true;
                    recovered = true;
                }
                for path in &recovery.paths {
                    if !entry.temp_recovery_paths.contains(path) {
                        entry.temp_recovery_paths.push(path.clone());
                        recovered = true;
                    }
                }
                if matches!(
                    entry.state,
                    QueueState::Running
                        | QueueState::Validating
                        | QueueState::Interrupted
                        | QueueState::Failed
                ) || ((recovery.directory_dacl_recovery
                    || recovery.file_dacl_recovery
                    || recovery.created_directory_dacl_recovery)
                    && matches!(entry.state, QueueState::Cancelled | QueueState::Completed))
                {
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(if recovery.ftps_root.is_some() {
                        tr("FTPS-Intent des vorherigen Laufs blieb erhalten; mögliche Proben- und STOU-Reste manuell prüfen. Ein STOU-Name kann unbekannt sein; keine automatische Wiederholung oder Löschung.", "The FTPS intent from the previous run was retained. Manually check for leftover probes and STOU files. A STOU name may be unknown. Do not retry or delete automatically.")
                    } else {
                        tr("Zwischenstände des vorherigen Laufs blieben erhalten; vor Wiederholung Ziel und Sicherung prüfen", "Intermediate data from the previous run was retained. Check the destination and backup before retrying")
                    }.into());
                    entry.state = QueueState::Interrupted;
                    recovered = true;
                }
            }
            // Auch zwischen zwei abgeschlossenen Additionen kann der Prozess
            // enden, wenn deren einzelne Intents schon abgeschlossen sind. Die
            // laufende WebDAV-Kopie bleibt dann ohne automatischen Retry gesperrt.
            if entry.state == QueueState::Running {
                if let QueueOperation::ProviderFile {
                    kind,
                    source,
                    target,
                    items,
                    destination,
                    overwrite,
                    ..
                } = &entry.operation
                {
                    if matches!(target.as_ref(), BidirectionalQueueEndpoint::Ftps { .. })
                        || (*kind == FileQueueKind::Move
                            && matches!(source.as_ref(), BidirectionalQueueEndpoint::Ftps { .. }))
                        || (*kind == FileQueueKind::Copy
                            && !overwrite
                            && matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
                            && matches!(target.as_ref(), BidirectionalQueueEndpoint::WebDav { .. }))
                    {
                        entry.state = QueueState::Interrupted;
                        entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                        entry.error=Some(tr("Prozessende während FTP-/FTPS- oder additiver WebDAV-Dateioperation; Teilwirkungen und mögliche Restpfade prüfen, nicht automatisch wiederholen", "The process ended during an FTP/FTPS or additive WebDAV file operation. Check for partial changes and leftover paths. Do not retry automatically").into());
                        for item in items {
                            if let Some(name) = Path::new(item).file_name() {
                                let path = Path::new(destination)
                                    .join(name)
                                    .to_string_lossy()
                                    .into_owned();
                                if !entry.temp_recovery_paths.contains(&path) {
                                    entry.temp_recovery_paths.push(path);
                                }
                            }
                        }
                        recovered = true;
                    }
                }
            }
            if entry.state == QueueState::Running {
                if let QueueOperation::ContentSync { target, .. } = &entry.operation {
                    entry.state = QueueState::Interrupted;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Prozessende während Inhaltssync; Teilwirkungen und Zwischenstände manuell prüfen, nicht automatisch wiederholen", "The process ended during content sync. Manually check for partial changes and intermediate data. Do not retry automatically").into());
                    if !entry
                        .temp_recovery_paths
                        .iter()
                        .any(|path| path == target.root())
                    {
                        entry.temp_recovery_paths.push(target.root().to_owned());
                    }
                    recovered = true;
                }
            }
            if entry.state == QueueState::Running {
                let ftps_target = match &entry.operation {
                    QueueOperation::FtpsSync {
                        direction: SftpQueueDirection::Upload,
                        remote_root,
                        ..
                    } => Some(remote_root.clone()),
                    QueueOperation::ProviderSync { target, .. }
                        if matches!(target.as_ref(), BidirectionalQueueEndpoint::Ftps { .. }) =>
                    {
                        Some(target.root().to_owned())
                    }
                    _ => None,
                };
                if let Some(root) = ftps_target {
                    entry.state = QueueState::Interrupted;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Prozessende während FTPS-Zielwirkung; Zielbaum und mögliche STOU-Reste manuell prüfen, nicht automatisch wiederholen", "The process ended while making changes to an FTPS destination. Manually check the destination tree and possible STOU files. Do not retry automatically").into());
                    if !entry.temp_recovery_paths.contains(&root) {
                        entry.temp_recovery_paths.push(root);
                    }
                    recovered = true;
                }
            }
            if entry.state == QueueState::Running {
                if let QueueOperation::ArchivePack { request, .. } = &entry.operation {
                    entry.state = QueueState::Interrupted;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Prozessende während ZIP-Erzeugung; Ziel und erhaltene Temps manuell prüfen, nicht automatisch wiederholen", "The process ended while creating the ZIP archive. Manually check the destination and retained temporary files. Do not retry automatically").into());
                    let target = request
                        .target_dir
                        .join(&request.target_name)
                        .to_string_lossy()
                        .into_owned();
                    if !entry.temp_recovery_paths.contains(&target) {
                        entry.temp_recovery_paths.push(target);
                    }
                    recovered = true;
                }
            }
            if entry.state == QueueState::Running {
                if let QueueOperation::ArchiveExtract { request, .. } = &entry.operation {
                    entry.state = QueueState::Interrupted;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Prozessende während ZIP-Entpacken; bereits entpackte Dateien/Ordner und Temps manuell prüfen, nicht automatisch wiederholen", "The process ended during ZIP extraction. Manually check extracted files, folders, and temporary files. Do not retry automatically").into());
                    let target = request.target_dir.display().to_string();
                    if !entry.temp_recovery_paths.contains(&target) {
                        entry.temp_recovery_paths.push(target);
                    }
                    recovered = true;
                }
            }
            if entry.state == QueueState::Running {
                if let QueueOperation::ArchiveUpload { generation, .. } = &entry.operation {
                    entry.state = QueueState::Interrupted;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Prozessende während der lokalen Archivphase; Zwischenstand prüfen. Upload wurde noch nicht begonnen.", "The process ended during local archive preparation. Check the intermediate state. The upload had not started.").into());
                    let path = generation.target_dir().to_string_lossy().into_owned();
                    if !entry.temp_recovery_paths.contains(&path) {
                        entry.temp_recovery_paths.push(path);
                    }
                    recovered = true;
                }
            }
            if is_remote_edit(entry)
                && (entry.state == QueueState::Running
                    || (entry.state == QueueState::Interrupted
                        && entry.error_code != Some(crate::ErrorCode::OutcomeUnclear)))
            {
                // Ein Rückupload aus der Remote-Bearbeitung ist niemals retryfähig.
                // Nach einem Prozessende während `Running` (oder aus einem älteren
                // `Interrupted`-Stand ohne geklärten Ursprung) ist eine Remote-Mutation
                // möglich; `OutcomeUnclear` verlangt die manuelle Prüfung und entsperrt
                // die Queue über `acknowledge_unclear_outcome`.
                entry.state = QueueState::Interrupted;
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                entry.error = Some(
                    tr("Prozessende während des Rückuploads aus der Remote-Bearbeitung; Zielzustand manuell prüfen und den Eintrag anschließend schließen. Kein automatischer Retry.", "The process ended while uploading a remotely edited file. Check the destination manually, then close the entry. There is no automatic retry.").into(),
                );
                recovered = true;
            }
            if matches!(entry.state, QueueState::Validating | QueueState::Running) {
                if matches!(
                    entry.progress.phase.as_str(),
                    "generated_cleanup" | "resumable_discard"
                ) {
                    entry.state = QueueState::Failed;
                    entry.error = Some(tr("Entfernung wurde unterbrochen; Zwischenstand prüfen und Bereinigung erneut anfordern", "Removal was interrupted. Check the intermediate state and request cleanup again").into());
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                } else if is_remote_edit(entry) {
                    // `Validating` liegt vor `mark_running` und damit vor jeder
                    // Remote-Mutation. Als terminales `Failed`/`ReplanRequired`
                    // blockiert der Rückupload keine späteren Aufträge und lässt
                    // sich unter Erhalt der gesicherten Fassung schließen.
                    entry.state = QueueState::Failed;
                    entry.error = Some(
                        tr("Der vorherige Prozess endete vor dem Start des Rückuploads; Eintrag schließen und bei Bedarf erneut aus der Remote-Bearbeitung vorbereiten.", "The previous process ended before uploading the remotely edited file. Close the entry and prepare a new upload from the remote editing view if needed.").into(),
                    );
                    entry.error_code = Some(crate::ErrorCode::ReplanRequired);
                } else {
                    entry.state = QueueState::Interrupted;
                    entry.error = Some(tr("Der vorherige Prozess endete während dieser Operation; vor Wiederholung erneut prüfen", "The previous process ended during this operation. Check again before retrying").into());
                    entry.error_code = Some(crate::ErrorCode::Interrupted);
                }
                recovered = true;
            } else if entry.state == QueueState::AwaitingConfirmation
                && matches!(entry.attention, Some(QueueAttention::RemoteRun { .. }))
            {
                // Die Phrase allein ist wertlos: Verbindung, Handles und Permit
                // existierten nur im alten Prozess. Der Nutzer muss bewusst neu
                // prüfen, statt auf eine nicht mehr vorhandene Vorbereitung zu klicken.
                entry.state = QueueState::Interrupted;
                entry.attention = None;
                entry.error = Some(
                    if matches!(entry.operation, QueueOperation::LocalSync { .. }) {
                        tr("Lokale Sync-Vorbereitung ging beim Prozessende verloren; vor Wiederholung neu prüfen", "The local sync preparation was lost when the process ended. Check again before retrying").into()
                    } else {
                        tr("Remote-Vorbereitung ging beim Prozessende verloren; vor Wiederholung neu prüfen", "The remote preparation was lost when the process ended. Check again before retrying").into()
                    },
                );
                entry.error_code = Some(crate::ErrorCode::Interrupted);
                recovered = true;
            }
            if entry.state == QueueState::Pending
                && matches!(entry.operation, QueueOperation::BidirectionalForward { .. })
                && bidirectional_recovery_kind(&entry.operation)
                    != crate::bidirectional::BidirectionalRunRecovery::Absent
            {
                entry.state = QueueState::Interrupted;
                entry.error=Some(tr("Die Forward-RAM-Freigabe ging beim Prozessende verloren; der offene Auftrag verlangt einen frischen Neuabgleich", "The in-memory authorization for the forward run was lost when the process ended. The pending operation requires a fresh sync check").into());
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                recovered = true;
            }
            if let Some(completion) = entry.bidirectional_completion_recovery {
                let valid_state = match completion {
                    BidirectionalCompletionRecovery::Complete => {
                        matches!(entry.state, QueueState::Interrupted | QueueState::Completed)
                    }
                    BidirectionalCompletionRecovery::RolledBack => {
                        matches!(entry.state, QueueState::Interrupted | QueueState::Cancelled)
                    }
                };
                if (matches!(entry.operation, QueueOperation::BidirectionalForward { .. })
                    && completion == BidirectionalCompletionRecovery::RolledBack)
                    || !matches!(
                        entry.operation,
                        QueueOperation::Bidirectional { .. }
                            | QueueOperation::BidirectionalForward { .. }
                    )
                    || !valid_state
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        if is_en() {
                            format!(
                                "Queue entry {} has an invalid completion recovery marker",
                                entry.operation_id
                            )
                        } else {
                            format!(
                            "Queue-Eintrag {} besitzt einen ungültigen Abschluss-Recovery-Marker",
                            entry.operation_id
                        )
                        },
                    ));
                }
                let expected_phase = match entry.state {
                    QueueState::Completed => "done",
                    QueueState::Cancelled => "rolled_back",
                    _ => "completion_unclear",
                };
                let changed = entry.progress.phase != expected_phase
                    || !entry.progress.current.is_empty()
                    || entry.recovery_available;
                entry.progress.phase = expected_phase.into();
                entry.progress.current.clear();
                entry.recovery_available = false;
                recovered |= changed;
            } else if matches!(
                entry.operation,
                QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. }
            ) && matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
            {
                let old_state = entry.state;
                let old_phase = entry.progress.phase.clone();
                let had_current = !entry.progress.current.is_empty();
                let old_recovery_available = entry.recovery_available;
                let old_error_code = entry.error_code;
                entry.state = QueueState::Interrupted;
                entry.progress.current.clear();
                match bidirectional_recovery_kind(&entry.operation) {
                    crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup => {
                        entry.state = QueueState::Interrupted;
                        entry.progress.phase = "completion_unclear".into();
                        entry.recovery_available = false;
                        entry.bidirectional_completion_recovery =
                            Some(BidirectionalCompletionRecovery::Complete);
                    }
                    crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup => {
                        entry.state = QueueState::Interrupted;
                        entry.progress.phase = "completion_unclear".into();
                        entry.recovery_available = false;
                        entry.bidirectional_completion_recovery =
                            Some(BidirectionalCompletionRecovery::RolledBack);
                    }
                    crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback => {
                        entry.progress.phase = "recovery".into();
                        entry.recovery_available = true;
                    }
                    crate::bidirectional::BidirectionalRunRecovery::Absent => {
                        entry.progress.phase = "interrupted".into();
                        entry.recovery_available = false;
                        // Ein älterer Stand hat hier `OutcomeUnclear` persistiert,
                        // obwohl kein Laufjournal existiert. Ohne diese Reparatur
                        // bliebe der Eintrag über jeden Neustart hinweg
                        // unwiederholbar und blockierte als erster nicht-terminaler
                        // Eintrag die ganze Fensterqueue. Die Kombination ist
                        // eindeutig: Ein Abschlussmarker wird oben behandelt, und
                        // `ResumeOrRollback` setzt `recovery_available`.
                        if entry.error_code == Some(crate::ErrorCode::OutcomeUnclear) {
                            entry.error_code = Some(crate::ErrorCode::Interrupted);
                        }
                    }
                }
                recovered |= old_state != entry.state
                    || old_phase != entry.progress.phase
                    || had_current
                    || old_recovery_available != entry.recovery_available
                    || old_error_code != entry.error_code;
            } else {
                entry.recovery_available = false;
            }
            if !entry.directory_dacl_report.is_empty() {
                if let Some(error) = &mut entry.error {
                    let effects =
                        crate::error::directory_dacl_report_text(&entry.directory_dacl_report);
                    if !error.contains(&effects) {
                        error.push_str("; ");
                        error.push_str(&effects);
                        recovered = true;
                    }
                }
            }
            if !entry.directory_stream_report.is_empty() {
                if let Some(error) = &mut entry.error {
                    let effects =
                        crate::error::directory_stream_report_text(&entry.directory_stream_report);
                    if !error.contains(&effects) {
                        error.push_str("; ");
                        error.push_str(&effects);
                        recovered = true;
                    }
                }
            }
        }
        let queue = Self {
            path,
            journal: Mutex::new(snapshot),
            resume_progress: Mutex::new(None),
            journal_outcome_unclear: AtomicBool::new(false),
            #[cfg(test)]
            fail_terminal_progress_update: AtomicBool::new(false),
            #[cfg(test)]
            fail_nonterminal_progress_update_after: std::sync::atomic::AtomicUsize::new(usize::MAX),
            #[cfg(test)]
            terminal_progress_update_attempts: std::sync::atomic::AtomicUsize::new(0),
            #[cfg(test)]
            fail_next_file_failure_commit: AtomicBool::new(false),
            #[cfg(test)]
            fail_next_file_completion_commit: AtomicBool::new(false),
            #[cfg(test)]
            fail_reconcile_sync: AtomicBool::new(false),
            _process_lock: process_lock,
        };
        if journal_missing {
            let snapshot = queue.lock_queue_state(&queue.journal)?;
            write_snapshot_bound(
                &queue._process_lock.root,
                &queue.path,
                &snapshot,
                AtomicWriteMode::Create,
            )?;
        } else if migrated || recovered {
            let snapshot = queue.lock_queue_state(&queue.journal)?;
            write_snapshot_bound(
                &queue._process_lock.root,
                &queue.path,
                &snapshot,
                AtomicWriteMode::Replace,
            )?;
        }
        for recovery in &staging_recovery {
            queue.checkpoint_file_dacl(
                &recovery.operation,
                &recovery.file_dacl_resolved,
                recovery.file_dacl_acknowledged,
            )?;
            queue.checkpoint_created_directory_dacl(
                &recovery.operation,
                &recovery.created_directory_dacl_resolved,
                recovery.created_directory_dacl_acknowledged,
            )?;
        }
        queue.recover_generated_cleanup()?;
        for entry in queue.snapshot().entries {
            if entry.state == QueueState::Completed
                && entry.generated_source.is_some()
                && !queue.cleanup_completed_generated_source(&entry.operation_id)
            {
                // Auch bei fehlgeschlagenem Schreiben des Prüfpfads muss
                // der ursprüngliche Quellbeleg den Neustart überleben.
                previous_results.remove(&entry.operation_id);
            }
        }
        if !previous_results.is_empty() {
            let protected: HashSet<_> = staging_recovery
                .iter()
                .map(|recovery| recovery.operation.as_str())
                .collect();
            let expired = |entry: &QueueEntry| {
                previous_results.contains(&entry.operation_id)
                    && !protected.contains(entry.operation_id.as_str())
                    && entry.session_result()
                    && (entry.state != QueueState::Failed
                        || (entry.effect_free == Some(true)
                            && !progress_has_effect(&entry.progress)))
            };
            if queue
                .lock_queue_state(&queue.journal)?
                .entries
                .iter()
                .any(expired)
            {
                // Das automatische Entfernen erledigter Meldungen der Vorsitzung ist
                // optional. Belegt der Readback nach einem Schreibfehler (z. B. voller
                // Datenträger) ein unverändertes Journal, bleibt die Queue samt allen
                // offenen Prüfaufträgen benutzbar; unklare Ausgänge bleiben gesperrt.
                match queue.transact_outcome(|journal| {
                    journal.entries.retain(|entry| !expired(entry));
                    Ok(())
                }) {
                    Ok(()) | Err(TransactFailure::UnchangedWrite(_)) => {}
                    Err(TransactFailure::Fatal(error)) => return Err(error),
                }
            }
        }
        Ok(queue)
    }

    /// Schließt nur die ausdrücklich angezeigten Fehler dieses Fensters.
    /// Bei einer inzwischen veränderten Queue bleibt die gesamte Auswahl erhalten.
    /// Keine erneute Ausführung, kein Löschen von Dateien und keine Änderung am Audit.
    pub fn dismiss_failures(&self, ids: &[String], revision: u64) -> io::Result<()> {
        let selected: HashSet<_> = ids.iter().map(String::as_str).collect();
        if selected.is_empty() || selected.len() != ids.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Ungültige Fehlerauswahl", "Invalid error selection"),
            ));
        }
        // Die Indexprüfung kann I/O benötigen. Erst danach unter dem Mutex
        // prüfen, dass noch exakt der angezeigte Stand vorliegt.
        if crate::local_staging::inspect_queue_indices(&self.path, &self._process_lock.root, false)?
            .iter()
            .any(|recovery| selected.contains(recovery.operation.as_str()))
        {
            return Err(io::Error::other(tr(
                "Für diesen Auftrag ist eine Wiederherstellung offen.",
                "This operation has pending recovery.",
            )));
        }
        self.transact(|journal| {
            // transact erhöht die Revision der Arbeitskopie bereits vor dem Aufruf.
            if revision.checked_add(1) != Some(journal.revision)
                || journal
                    .entries
                    .iter()
                    .filter(|entry| {
                        selected.contains(entry.operation_id.as_str())
                            && entry.can_dismiss_failure()
                    })
                    .count()
                    != selected.len()
            {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::PlanDrift,
                    tr(
                        "Die Übertragungen haben sich geändert. Bitte die Auswahl erneut prüfen.",
                        "The transfers changed. Review the selection again.",
                    ),
                ));
            }
            journal
                .entries
                .retain(|entry| !selected.contains(entry.operation_id.as_str()));
            Ok(())
        })
    }

    // Die RAM-Kopie wird erst nach einem bestätigten Commit ausgetauscht.
    // Für die Anzeige darf der letzte bekannte Stand erhalten bleiben, auch
    // wenn ein unterbrochener Zugriff den Plattenstand erst beim Neustart klärt.
    fn lock_last_known_state<'a, T>(&self, state: &'a Mutex<T>) -> std::sync::MutexGuard<'a, T> {
        state.lock().unwrap_or_else(|poisoned| {
            self.journal_outcome_unclear.store(true, Ordering::Release);
            poisoned.into_inner()
        })
    }

    fn lock_queue_state<'a, T>(
        &self,
        state: &'a Mutex<T>,
    ) -> io::Result<std::sync::MutexGuard<'a, T>> {
        state.lock().map_err(|_| {
            self.journal_outcome_unclear.store(true, Ordering::Release);
            crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                tr(
                    "Queue-Zustand nach unterbrochenem Journalzugriff unklar; Wiederanlauf prüfen",
                    "The queue state is unclear after interrupted journal access. Check recovery",
                ),
            )
        })
    }

    pub fn snapshot(&self) -> QueueSnapshot {
        let journal = self.lock_last_known_state(&self.journal);
        let mut snapshot = journal.clone();
        if let Some(record) = self.lock_last_known_state(&self.resume_progress).as_ref() {
            record.apply(&mut snapshot);
        }
        snapshot
    }

    fn journal_for_mutation(&self) -> io::Result<std::sync::MutexGuard<'_, QueueSnapshot>> {
        let journal = self.lock_queue_state(&self.journal)?;
        // Ein vergifteter Checkpoint kann von einem unterbrochenen Schreibvorgang
        // stammen. Auch Mutationen ohne Bezug zur Teilkopie brauchen ein klares Journal.
        let _resume = self.lock_queue_state(&self.resume_progress)?;
        if self.journal_outcome_unclear.load(Ordering::Acquire) {
            return Err(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                tr(
                    "Queuejournal ist nicht sicher gebunden",
                    "The queue journal is no longer securely bound",
                ),
            ));
        }
        Ok(journal)
    }

    /// Bindet eine Vorbereitung an dieses Fensterjournal, ohne den geteilten
    /// Verbindungspool zu verändern. Ein vor dem Enqueue offener Intent wird beim
    /// Neustart als reine manuelle Recovery sichtbar.
    pub fn bind_provider_preparation(
        &self,
        endpoint: &ProviderEndpoint,
    ) -> io::Result<ProviderEndpoint> {
        endpoint.with_queue_owner(self, None, &[])
    }

    /// Der Abbruchtoken bleibt mit dem nicht serialisierbaren Probenowner
    /// verbunden. Das Fenster und seine bereits begonnene Probe teilen ihn.
    pub fn bind_provider_preparation_with_cancel(
        &self,
        endpoint: &ProviderEndpoint,
        cancel: &Cancel,
    ) -> io::Result<ProviderEndpoint> {
        endpoint.with_queue_owner_with_cancel(self, None, &[], Some(cancel))
    }

    pub(crate) fn ftps_owner(
        &self,
        operation: Option<&str>,
    ) -> io::Result<(
        crate::local_staging::StagingOwner,
        Arc<OperationQueueProcessLock>,
        crate::local_fs::RootHandle,
    )> {
        if !self._process_lock.root.is_current()? {
            return Err(io::Error::other(tr(
                "FTPS-Queueordner wurde ausgetauscht",
                "The FTPS queue folder was replaced",
            )));
        }
        let journal = self.journal_for_mutation()?;
        let entry = operation
            .and_then(|id| {
                journal
                    .entries
                    .iter()
                    .find(|entry| entry.operation_id == id)
            })
            .cloned();
        drop(journal);
        let operation = match operation {
            Some(operation) => {
                if !entry.is_some_and(|entry| {
                    matches!(entry.state, QueueState::Validating | QueueState::Running)
                        || (matches!(entry.state, QueueState::Interrupted | QueueState::Failed)
                            && entry.recovery_available
                            && matches!(entry.operation, QueueOperation::Bidirectional { .. })
                            && bidirectional_recovery_kind(&entry.operation)
                                == crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback)
                        || (matches!(entry.state, QueueState::Interrupted | QueueState::Failed)
                            && (entry.directory_dacl_recovery
                                || entry.file_dacl_recovery
                                || entry.created_directory_dacl_recovery)
                            && matches!(entry.operation, QueueOperation::ContentSync { .. }))
                }) {
                    return Err(io::Error::other(tr(
                        "FTPS-Owner benötigt den aktiven Queueeintrag",
                        "The FTPS operation owner requires the active queue entry",
                    )));
                }
                operation.to_owned()
            }
            None => new_operation_id()?,
        };
        Ok((
            crate::local_staging::StagingOwner {
                queue: self.path.clone(),
                operation,
            },
            self._process_lock.clone(),
            self._process_lock.root.clone(),
        ))
    }

    #[cfg(test)]
    fn fail_terminal_progress_update_for_test(&self) {
        self.fail_terminal_progress_update
            .store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn fail_nonterminal_progress_update_after_for_test(
        &self,
        successful_updates: usize,
    ) {
        self.fail_nonterminal_progress_update_after
            .store(successful_updates, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn terminal_progress_update_attempts_for_test(&self) -> usize {
        self.terminal_progress_update_attempts
            .load(Ordering::SeqCst)
    }

    #[cfg(test)]
    fn fail_next_file_failure_commit_for_test(&self) {
        self.fail_next_file_failure_commit
            .store(true, Ordering::SeqCst);
    }

    #[cfg(test)]
    fn fail_next_file_completion_commit_for_test(&self) {
        self.fail_next_file_completion_commit
            .store(true, Ordering::SeqCst);
    }

    /// Append-only Sicherheitsprotokoll ohne Inhalts- oder credentialtragende
    /// Endpunktpfade. Nach einer teilwirksamen Provider-Ersetzung steht hier bewusst
    /// der exakte geheimnisfreie Quarantänelauf, damit Recovery nicht vom Fehlertext
    /// abhängt. Das Queue-Journal bleibt für den Zustandsübergang zuständig.
    fn append_file_audit(
        &self,
        operation_id: &str,
        operation: &str,
        status: &str,
        progress: &Progress,
        context: &ProviderAuditContext,
        recovery: Option<&ProviderFileRecovery>,
    ) -> io::Result<()> {
        self.append_file_audit_with_temp_paths(
            operation_id,
            operation,
            status,
            progress,
            context,
            FileAuditRecovery {
                provider: recovery,
                temp_paths: &[],
                retained_backups: &[],
            },
        )
    }

    fn append_file_audit_with_temp_paths(
        &self,
        operation_id: &str,
        operation: &str,
        status: &str,
        progress: &Progress,
        context: &ProviderAuditContext,
        recovery: FileAuditRecovery<'_>,
    ) -> io::Result<()> {
        let parent = self.path.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Queue-Audit braucht einen Elternordner",
                    "The queue audit file requires a parent folder",
                ),
            )
        })?;
        let root = &self._process_lock.root;
        if parent != root.path() || !root.is_current()? {
            return Err(io::Error::other(tr(
                "Queue-Auditordner wurde ausgetauscht",
                "The queue audit folder was replaced",
            )));
        }
        let journal_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Queue-Journalname ist nicht eindeutig kodierbar",
                        "The queue journal name cannot be encoded unambiguously",
                    ),
                )
            })?;
        let audit_name = match journal_name {
            "operations-queue.json" => "operations-audit.jsonl".to_owned(),
            name if name.starts_with("operations-queue-") && name.ends_with(".json") => {
                let suffix = &name["operations-queue-".len()..name.len() - ".json".len()];
                format!("operations-audit-{suffix}.jsonl")
            }
            name => format!("{}-audit.jsonl", name.strip_suffix(".json").unwrap_or(name)),
        };
        let mut file = root.open_child_append_private(std::ffi::OsStr::new(&audit_name))?;
        if !file.metadata()?.is_file() || !root.is_current()? {
            return Err(io::Error::other(
                tr("Queue-Audit verlor seine reguläre Datei oder Ordnerbindung", "The queue audit file is no longer a regular file or is no longer bound to its folder"),
            ));
        }
        let record = serde_json::json!({
            "version": 4,
            "unix_ms": unix_millis()?,
            "operation_id": operation_id,
            "operation": operation,
            "status": status,
            "source_provider": context.source_provider.map(provider_audit_label),
            "target_provider": provider_audit_label(context.target_provider),
            "execution_class": context.execution_class,
            "source_removal_best_effort_expected": context.source_removal_best_effort_expected,
            "target_copy_new_best_effort_expected": context.target_copy_new_best_effort_expected,
            "target_replace_best_effort_expected": context.target_replace_best_effort_expected,
            "source_removal_best_effort_actual": context.source_removal_best_effort_actual,
            "target_copy_new_best_effort_actual": context.target_copy_new_best_effort_actual,
            "target_replace_best_effort_actual": context.target_replace_best_effort_actual,
            "recovery": recovery.provider,
            "temp_recovery_paths": recovery.temp_paths,
            "retained_backup_paths": recovery.retained_backups,
            "files_done": progress.files_done,
            "bytes_done": progress.bytes_done,
        });
        serde_json::to_writer(&mut file, &record).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        file.sync_data()
    }

    pub fn enqueue(&self, operation: QueueOperation) -> io::Result<QueueEntry> {
        self.enqueue_reconciled(operation)
    }

    pub fn enqueue_resumable_copies(
        &self,
        plans: Vec<crate::resumable_copy::ResumeCopyPlan>,
        profile_bindings: &[crate::RemoteProfileBinding],
    ) -> io::Result<Vec<String>> {
        if plans.is_empty() {
            return Ok(Vec::new());
        }
        let entries = plans
            .into_iter()
            .map(|plan| {
                self.pending_entry(
                    QueueOperation::ResumableCopy {
                        plan: Box::new(plan),
                        checkpoint: None,
                    },
                    profile_bindings.to_vec(),
                    None,
                )
            })
            .collect::<io::Result<Vec<_>>>()?;
        let ids = entries
            .iter()
            .map(|entry| entry.operation_id.clone())
            .collect();
        self.transact(|journal| {
            journal.entries.extend(entries);
            Ok(ids)
        })
    }

    fn pending_entry(
        &self,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        generated_source: Option<crate::generated_source::GeneratedSourceReference>,
    ) -> io::Result<QueueEntry> {
        validate_enqueue_operation(&operation)?;
        validate_profile_bindings(&profile_bindings)?;
        validate_resumable_copy_profiles(&operation, &profile_bindings)?;
        let entry = QueueEntry {
            file_incomplete: false,
            generated_source,
            effect_free: Some(true),
            directory_stream_report: Default::default(),
            directory_dacl_report: Default::default(),
            file_dacl_report: Default::default(),
            created_directory_dacl_report: Default::default(),
            archive_extract_report: None,
            directory_dacl_recovery: false,
            file_dacl_recovery: false,
            created_directory_dacl_recovery: false,
            operation_id: new_operation_id()?,
            operation,
            profile_bindings,
            created_unix_ms: unix_millis()?,
            state: QueueState::Pending,
            attempts: 0,
            progress: Progress::default(),
            attention: None,
            error: None,
            error_code: None,
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Vec::new(),
            recovery_available: false,
            bidirectional_completion_recovery: None,
        };
        validate_generated_entry(&entry, self._process_lock.root.path())?;
        Ok(entry)
    }

    /// Persistiert die genaue Namenslage vor jedem Schritt. Der Eintrag bleibt
    /// auch nach einem Crash ausschließlich manuell prüfbar, niemals retryfähig.
    pub fn checkpoint_rename_cycle(
        &self,
        record: &crate::remote_rename_cycle::RenameCycleRecord,
    ) -> io::Result<()> {
        record.validate()?;
        self.transact(|journal| {
            let operation = QueueOperation::RenameCycleRecovery { record: Box::new(record.clone()) };
            let entry = if let Some(entry) = journal.entries.iter_mut().find(|entry| entry.operation_id == record.id) {
                let QueueOperation::RenameCycleRecovery { record: previous } = &entry.operation else {
                    return Err(io::Error::other(tr("Namenstausch-ID gehört zu einem anderen Queueeintrag", "The rename swap ID belongs to another queue entry")));
                };
                if entry.state != QueueState::Interrupted || previous.finished
                    || previous.id != record.id || previous.root != record.root
                    || previous.identity != record.identity || previous.old_names != record.old_names
                    || previous.new_names != record.new_names || previous.temp_name != record.temp_name
                {
                    return Err(io::Error::other(tr("Namenstausch-Recoverybindung änderte sich", "The rename swap recovery binding changed")));
                }
                let confirmed_step = previous.pending.as_ref().is_some_and(|step| {
                    previous.current_names.iter().enumerate().all(|(index,name)| {
                        record.current_names[index].as_str() == if index == step.member { step.to.as_str() } else { name.as_str() }
                    }) && record.pending.is_none()
                });
                if (previous.current_names != record.current_names && !confirmed_step)
                    || (previous.pending.is_some() && record.pending.is_some() && previous.pending != record.pending)
                {
                    return Err(io::Error::other(tr("Namenslage darf nur den zuvor gespeicherten Schritt bestätigen", "The current names can only confirm the previously recorded step")));
                }
                entry.operation = operation;
                entry
            } else {
                journal.entries.push(QueueEntry {
                    file_incomplete: false,
                    generated_source: None,
                    effect_free: None,
                    operation_id: record.id.clone(), operation, profile_bindings: Vec::new(),
                    created_unix_ms: unix_millis()?, state: QueueState::Interrupted, attempts: 1,
                    progress: Progress::default(), attention: None, error: None, error_code: None,
                    temp_recovery_paths: Vec::new(), retained_backup_paths: Vec::new(),
                    recovery_available: false, bidirectional_completion_recovery: None,
                    directory_stream_report: Default::default(), directory_dacl_report: Default::default(),
                    file_dacl_report: Default::default(), created_directory_dacl_report: Default::default(),
                    archive_extract_report: None, directory_dacl_recovery: false,
                    file_dacl_recovery: false, created_directory_dacl_recovery: false,
                });
                journal.entries.last_mut().expect("Recovery entry just created")
            };
            entry.state = if record.finished { QueueState::Completed } else { QueueState::Interrupted };
            entry.progress.phase = if record.finished { "rename_cycle_complete" } else { "rename_cycle_recovery" }.into();
            entry.error = (!record.finished).then(|| tr("Entfernter Namenstausch kann Teilwirkungen besitzen. Zwischenname und gespeicherte Namenslage prüfen; kein automatischer Rücktausch, Retry oder Cleanup.", "The remote rename swap may have made partial changes. Check the temporary name and the recorded names. There is no automatic reversal, retry, or cleanup.").into());
            entry.error_code = (!record.finished).then_some(crate::ErrorCode::OutcomeUnclear);
            entry.temp_recovery_paths = if record.finished { Vec::new() } else { record.recovery_paths() };
            Ok(())
        })
    }

    pub(crate) fn discard_unstarted_rename_cycle(
        &self,
        record: &crate::remote_rename_cycle::RenameCycleRecord,
    ) -> io::Result<()> {
        record.validate()?;
        if record.finished || record.pending.is_some() || record.current_names != record.old_names {
            return Err(io::Error::other(tr(
                "Begonnener Namenstausch darf nicht als unverändert entfernt werden",
                "A rename swap that has started cannot be removed as unchanged",
            )));
        }
        self.transact(|journal| {
            let Some(index) = journal.entries.iter().position(|entry| entry.operation_id == record.id) else { return Ok(()); };
            let entry = &journal.entries[index];
            if entry.state != QueueState::Interrupted
                || !matches!(&entry.operation, QueueOperation::RenameCycleRecovery { record: stored } if stored.as_ref() == record)
            {
                return Err(crate::real_mode::plan_drift(tr("Namenslage des unbegonnenen Tauschs änderte sich", "The names involved in the unstarted swap changed")));
            }
            journal.entries.remove(index);
            Ok(())
        })
    }

    /// Reiht genau eine Operation ein und klärt einen späten Fehler des atomaren
    /// Schreibens anhand des vollständig erwarteten Journalstands. Ist genau der
    /// neue Stand sichtbar und dessen Datei-/Parent-fsync nachgeholt, wird er in
    /// den RAM übernommen und Erfolg gemeldet. Scheitert der Sync, bleibt die
    /// Queue gesperrt. Ist
    /// nachweislich noch genau der alte Stand sichtbar, bleibt der Fehler retryfähig.
    /// Schon ein zusätzlicher oder veränderter Eintrag macht den Ausgang unklar und
    /// sperrt weitere Mutationen.
    pub fn enqueue_reconciled(&self, operation: QueueOperation) -> io::Result<QueueEntry> {
        self.enqueue_reconciled_using(operation, |path, snapshot| {
            write_snapshot_bound(
                &self._process_lock.root,
                path,
                snapshot,
                AtomicWriteMode::Replace,
            )
        })
    }

    /// GUI-Remoteoperationen persistieren zusätzlich die Profilrevisionen, die
    /// beim Erzeugen von Plan und Konfliktliste aktuell waren. Der Core verbindet
    /// anhand der geheimnisfreien Konfiguration; die Tauri-Schicht prüft vor jeder
    /// Vorbereitung. Gewöhnliche WebDAV-Dateiuploads prüfen die gespeicherte
    /// Bindung zusätzlich im Core bis vor ihre konkrete weitere Wirkung.
    pub fn enqueue_reconciled_with_profile_bindings(
        &self,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
    ) -> io::Result<QueueEntry> {
        self.enqueue_reconciled_with_profile_bindings_using(
            operation,
            profile_bindings,
            |path, snapshot| {
                write_snapshot_bound(
                    &self._process_lock.root,
                    path,
                    snapshot,
                    AtomicWriteMode::Replace,
                )
            },
        )
    }

    fn enqueue_reconciled_using(
        &self,
        operation: QueueOperation,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<QueueEntry> {
        self.enqueue_reconciled_with_profile_bindings_using(operation, Vec::new(), write)
    }

    fn enqueue_reconciled_with_profile_bindings_using(
        &self,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<QueueEntry> {
        self.enqueue_reconciled_source_using(operation, profile_bindings, None, write)
    }

    fn enqueue_reconciled_source_using(
        &self,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        generated_source: Option<crate::generated_source::GeneratedSourceReference>,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<QueueEntry> {
        let entry = self.pending_entry(operation, profile_bindings, generated_source)?;
        self.transact_using(
            |journal| {
                journal.entries.push(entry.clone());
                Ok(entry)
            },
            write,
        )
    }

    /// Reiht eine Operation für einen unmittelbaren CLI-Lauf ein und claimt sie in
    /// derselben atomaren Journalversion. Anders als `enqueue` gefolgt von
    /// [`Self::claim_entry`] kann zwischen beiden Zuständen niemals ein ausführbares
    /// `Pending` auf Platte liegen.
    ///
    /// Das ist auch für den seltenen Fehler nach dem atomaren Rename wichtig: Hat der
    /// neue Journalstand den Commit bereits erreicht, enthält er `Validating` und wird
    /// beim nächsten Öffnen zu `Interrupted`. Der Aufrufer kann also einen Fehler sehen,
    /// ohne dass ein späterer GUI-Worker die vermeintlich gescheiterte Aktion ausführt.
    pub fn enqueue_claimed(&self, operation: QueueOperation) -> io::Result<QueueEntry> {
        self.enqueue_claimed_with_profile_bindings(operation, Vec::new())
    }

    pub fn enqueue_claimed_with_profile_bindings(
        &self,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
    ) -> io::Result<QueueEntry> {
        let mut entry = self.pending_entry(operation, profile_bindings, None)?;
        entry.state = QueueState::Validating;
        entry.attempts = 1;
        self.transact(|journal| {
            if journal.paused
                || journal
                    .entries
                    .iter()
                    .any(|entry| !entry.state.is_terminal())
            {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    tr(
                        "Eine ältere offene Queue-Operation muss zuerst geklärt werden",
                        "Resolve the earlier pending queue operation first",
                    ),
                ));
            }
            journal.entries.push(entry.clone());
            Ok(entry)
        })
    }

    /// Exakt einen nächsten Eintrag atomar claimen. Ein wartender Bestätigungs- oder
    /// Recovery-Eintrag blockiert die Reihenfolge, bis der Nutzer ihn behandelt.
    pub fn claim_next(&self) -> io::Result<Option<QueueEntry>> {
        self.claim_front(None)
    }

    /// Claimt atomar genau den benannten Eintrag — und nur dann, wenn er der
    /// vorderste nicht-terminale Eintrag und `Pending` ist. Ein anderer offener
    /// Eintrag davor bleibt vollständig unangetastet: Anders als ein blindes
    /// [`Self::claim_next`] hinterlässt dieser Weg niemals einen fremden Eintrag
    /// in `Validating`, der beim nächsten Öffnen zu `Interrupted` würde.
    pub fn claim_entry(&self, operation_id: &str) -> io::Result<Option<QueueEntry>> {
        self.claim_front(Some(operation_id))
    }

    /// Gemeinsamer Claim des vordersten nicht-terminalen Eintrags.
    ///
    /// `expected` verlangt zusätzlich genau diese Operations-ID; `None` claimt den
    /// vordersten Eintrag unabhängig von seiner ID. Alles andere ist für beide Wege
    /// gleich und darf es auch bleiben: Eine pausierte Queue oder ein bereits
    /// `Validating`/`Running` stehender Eintrag sperrt den Claim, und der vorderste
    /// nicht-terminale Eintrag muss `Pending` sein — sonst wird nichts angefasst.
    fn claim_front(&self, expected: Option<&str>) -> io::Result<Option<QueueEntry>> {
        self.transact(|journal| {
            if journal.paused
                || journal.entries.iter().any(|entry| {
                    matches!(entry.state, QueueState::Validating | QueueState::Running)
                })
            {
                return Ok(None);
            }
            let next = journal
                .entries
                .iter()
                .position(|entry| !entry.state.is_terminal());
            let Some(index) = next else {
                return Ok(None);
            };
            if journal.entries[index].state != QueueState::Pending
                || expected.is_some_and(|id| journal.entries[index].operation_id != id)
            {
                return Ok(None);
            }
            let entry = &mut journal.entries[index];
            entry.state = QueueState::Validating;
            entry.attempts = entry.attempts.saturating_add(1);
            entry.progress = Progress::default();
            entry.error = None;
            entry.error_code = None;
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            Ok(Some(entry.clone()))
        })
    }

    /// Erst nach erfolgreicher frischer Validierung aufrufen. Die Persistenz geschieht
    /// vor der ersten Mutation und ist damit die Crash-Grenze des Schedulers.
    pub fn mark_running(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::Validating)?;
            entry.state = QueueState::Running;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            Ok(())
        })
    }

    fn checkpoint_file_dacl(
        &self,
        operation_id: &str,
        resolved: &[crate::file_dacl::FileDaclOutcome],
        terminal: bool,
    ) -> io::Result<()> {
        let entry = self
            .journal_for_mutation()?
            .entries
            .iter()
            .find(|entry| entry.operation_id == operation_id)
            .cloned();
        let Some(entry) = entry else {
            return Ok(());
        };
        if !matches!(&entry.operation, QueueOperation::ContentSync { expected_plan, .. } if expected_plan.actions.iter().any(|action| matches!(action, crate::Action::SetFileDacl { .. })))
        {
            return Ok(());
        }
        crate::file_dacl_registry::checkpoint(
            &crate::local_staging::StagingOwner {
                queue: self.path.clone(),
                operation: operation_id.into(),
            },
            &self._process_lock.root,
            &entry.file_dacl_report,
            resolved,
            terminal,
        )
    }

    fn checkpoint_created_directory_dacl(
        &self,
        operation_id: &str,
        resolved: &[crate::created_directory_dacl::CreatedDirectoryDaclOutcome],
        terminal: bool,
    ) -> io::Result<()> {
        let entry = self
            .journal_for_mutation()?
            .entries
            .iter()
            .find(|entry| entry.operation_id == operation_id)
            .cloned();
        let Some(entry) = entry else {
            return Ok(());
        };
        if !matches!(&entry.operation, QueueOperation::ContentSync { expected_plan, .. } if expected_plan.actions.iter().any(created_directory_action))
        {
            return Ok(());
        }
        crate::created_directory_dacl_registry::checkpoint(
            &crate::local_staging::StagingOwner {
                queue: self.path.clone(),
                operation: operation_id.into(),
            },
            &self._process_lock.root,
            &entry.created_directory_dacl_report,
            resolved,
            terminal,
        )
    }

    pub fn update_progress(&self, operation_id: &str, progress: &Progress) -> io::Result<()> {
        #[cfg(test)]
        if file_progress_is_terminal(progress)
            && self.fail_terminal_progress_update.load(Ordering::SeqCst)
        {
            self.terminal_progress_update_attempts
                .fetch_add(1, Ordering::SeqCst);
            return Err(io::Error::other(
                "Testfehler beim getrennten terminalen Fortschritts-Commit",
            ));
        }
        #[cfg(test)]
        if !file_progress_is_terminal(progress) {
            let remaining = self
                .fail_nonterminal_progress_update_after
                .load(Ordering::SeqCst);
            if remaining == 0 {
                self.fail_nonterminal_progress_update_after
                    .store(usize::MAX, Ordering::SeqCst);
                return Err(io::Error::other(
                    "Testfehler beim nichtterminalen Fortschritts-Commit",
                ));
            }
            if remaining != usize::MAX {
                self.fail_nonterminal_progress_update_after
                    .fetch_sub(1, Ordering::SeqCst);
            }
        }
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::Running)?;
            entry
                .directory_stream_report
                .merge(&progress.directory_stream_report);
            entry
                .directory_dacl_report
                .merge(&progress.directory_dacl_report);
            entry.file_dacl_report.merge(&progress.file_dacl_report);
            entry
                .created_directory_dacl_report
                .merge(&progress.created_directory_dacl_report);
            if progress_has_effect(progress) {
                entry.effect_free = Some(false);
            }
            entry.progress = progress.clone();
            Ok(())
        })?;
        self.checkpoint_file_dacl(operation_id, &[], false)?;
        self.checkpoint_created_directory_dacl(operation_id, &[], false)
    }

    pub fn complete(&self, operation_id: &str, progress: Progress) -> io::Result<()> {
        self.finish(operation_id, QueueState::Completed, progress, None)
    }

    pub fn cancel(&self, operation_id: &str, progress: Progress) -> io::Result<()> {
        self.finish(operation_id, QueueState::Cancelled, progress, None)
    }

    fn finish_file(
        &self,
        operation_id: &str,
        cancelled: bool,
        progress: Progress,
        temp_recovery_paths: &[String],
        retained_backup_paths: &[String],
        incomplete: bool,
    ) -> io::Result<()> {
        #[cfg(test)]
        if self
            .fail_next_file_completion_commit
            .swap(false, Ordering::SeqCst)
        {
            return Err(io::Error::other(
                "Testfehler beim terminalen Datei-Erfolgscommit",
            ));
        }
        self.update(operation_id, |entry| {
            if !matches!(
                entry.operation,
                QueueOperation::File { .. }
                    | QueueOperation::ResumableCopy { .. }
                    | QueueOperation::ProviderFile { .. }
                    | QueueOperation::ArchiveUpload { .. }
                    | QueueOperation::ArchivePack { .. }
                    | QueueOperation::ArchiveExtract { .. }
            ) {
                return Err(invalid_transition(entry.state));
            }
            require_state(entry, QueueState::Running)?;
            entry.state = if cancelled {
                QueueState::Cancelled
            } else {
                QueueState::Completed
            };
            entry.progress = progress;
            entry.file_incomplete = incomplete;
            for path in retained_backup_paths {
                if !entry.retained_backup_paths.contains(path) {
                    entry.retained_backup_paths.push(path.clone());
                }
            }
            entry.error = None;
            entry.error_code = None;
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            if let QueueOperation::ResumableCopy { checkpoint, .. } = &mut entry.operation {
                *checkpoint = None;
                entry.temp_recovery_paths.clear();
            }
            for path in temp_recovery_paths {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            Ok(())
        })
    }

    /// Wiederholt ausschließlich den terminalen Journalabschluss einer bereits
    /// vollständig vollzogenen Dateioperation. Der Beleg entsteht intern direkt
    /// vor dem ersten Abschlussversuch und enthält keine neue Ausführungsfreigabe.
    pub fn retry_file_completion(
        &self,
        operation_id: &str,
        completion: &PendingFileCompletion,
    ) -> io::Result<()> {
        self.finish_file(
            operation_id,
            completion.cancelled,
            completion.progress.clone(),
            &completion.temp_recovery_paths,
            &completion.stats.retained_backup_paths,
            completion.stats.incomplete_resource_forks > 0
                || !completion.stats.retained_source_paths.is_empty(),
        )?;
        if !completion.cancelled {
            self.cleanup_completed_generated_source(operation_id);
        }
        Ok(())
    }

    /// Schreibt nach einem erfolgreich nachgeholten Queueabschluss denselben
    /// terminalen Auditdatensatz wie der reguläre Executorpfad. Queueabschluss und
    /// Audit bleiben absichtlich getrennte Schritte: Schlägt nur das Audit fehl,
    /// ist die vollzogene Dateiwirkung dennoch nicht erneut ausführbar.
    pub fn append_file_completion_audit(
        &self,
        operation_id: &str,
        completion: &PendingFileCompletion,
    ) -> io::Result<()> {
        self.append_file_audit_with_temp_paths(
            operation_id,
            completion.audit_operation,
            if completion.cancelled {
                "cancelled"
            } else if completion.stats.incomplete_resource_forks > 0
                || !completion.stats.retained_source_paths.is_empty()
            {
                "completed_with_omissions"
            } else {
                "completed"
            },
            &completion.progress,
            &completion.audit_context,
            FileAuditRecovery {
                provider: None,
                temp_paths: &completion.temp_recovery_paths,
                retained_backups: &completion.stats.retained_backup_paths,
            },
        )
    }

    pub fn fail(
        &self,
        operation_id: &str,
        progress: Progress,
        error: impl Into<String>,
    ) -> io::Result<()> {
        self.fail_with_temp_paths(
            operation_id,
            progress,
            error,
            None,
            FileRecoveryPaths {
                temporary: &[],
                backups: &[],
            },
            false,
        )
    }

    /// Persistiert neben dem Anzeigetext auch Fehlercode und bekannte Recoverypfade.
    /// Die GUI kann dadurch einen unklaren Mutationsausgang nach Neustart weiterhin
    /// von einem gewöhnlichen, sicher wiederholbaren Fehler unterscheiden.
    pub fn fail_coded(
        &self,
        operation_id: &str,
        progress: Progress,
        error: &io::Error,
    ) -> io::Result<()> {
        self.fail_coded_with_recovery(
            operation_id,
            progress,
            error,
            &crate::error::recovery_paths(error),
        )
    }

    /// Schließt eine fehlgeschlagene Dateioperation samt allen strukturiert
    /// bekannten Temp-Prüfpfaden in genau einer Journalmutation ab. Ein späteres
    /// „Neu prüfen“ darf den Fehlertext löschen, diese Recoveryhinweise aber nicht.
    pub fn fail_file(
        &self,
        operation_id: &str,
        progress: Progress,
        error: impl Into<String>,
        temp_recovery_paths: &[String],
    ) -> io::Result<()> {
        #[cfg(test)]
        if self
            .fail_next_file_failure_commit
            .swap(false, Ordering::SeqCst)
        {
            return Err(io::Error::other(
                "Testfehler beim terminalen Datei-Fehlercommit",
            ));
        }
        self.fail_with_temp_paths(
            operation_id,
            progress,
            error,
            None,
            FileRecoveryPaths {
                temporary: temp_recovery_paths,
                backups: &[],
            },
            true,
        )
    }

    pub fn fail_file_coded(
        &self,
        operation_id: &str,
        progress: Progress,
        error: &io::Error,
        temp_recovery_paths: &[String],
    ) -> io::Result<()> {
        #[cfg(test)]
        if self
            .fail_next_file_failure_commit
            .swap(false, Ordering::SeqCst)
        {
            return Err(io::Error::other(
                "Testfehler beim terminalen Datei-Fehlercommit",
            ));
        }
        self.fail_with_temp_paths(
            operation_id,
            progress,
            error.to_string(),
            Some(crate::error_code(error)),
            FileRecoveryPaths {
                temporary: temp_recovery_paths,
                backups: &[],
            },
            true,
        )
    }

    pub fn fail_file_actuals_coded(
        &self,
        operation_id: &str,
        progress: Progress,
        error: &io::Error,
        actuals: &FileOperationActuals,
    ) -> io::Result<()> {
        #[cfg(test)]
        if self
            .fail_next_file_failure_commit
            .swap(false, Ordering::SeqCst)
        {
            return Err(io::Error::other(
                "Testfehler beim terminalen Datei-Fehlercommit",
            ));
        }
        self.fail_with_temp_paths(
            operation_id,
            progress,
            error.to_string(),
            Some(crate::error_code(error)),
            FileRecoveryPaths {
                temporary: &actuals.temp_recovery_paths,
                backups: &actuals.retained_backup_paths,
            },
            true,
        )
    }

    fn fail_coded_with_recovery(
        &self,
        operation_id: &str,
        progress: Progress,
        error: &io::Error,
        paths: &[String],
    ) -> io::Result<()> {
        self.fail_with_temp_paths_and_directory_stream_report(
            operation_id,
            progress,
            error.to_string(),
            Some(crate::error_code(error)),
            FileRecoveryPaths {
                temporary: paths,
                backups: &[],
            },
            false,
            &crate::error::directory_stream_report(error),
            &crate::error::directory_dacl_report(error),
        )
    }

    fn fail_with_temp_paths(
        &self,
        operation_id: &str,
        progress: Progress,
        error: impl Into<String>,
        error_code: Option<crate::ErrorCode>,
        paths: FileRecoveryPaths<'_>,
        require_file_operation: bool,
    ) -> io::Result<()> {
        self.fail_with_temp_paths_and_directory_stream_report(
            operation_id,
            progress,
            error,
            error_code,
            paths,
            require_file_operation,
            &Default::default(),
            &Default::default(),
        )
    }

    fn has_pending_file_dacl(&self, operation_id: &str) -> bool {
        let Ok(journal) = self.journal_for_mutation() else {
            return true;
        };
        let planned=journal.entries.iter().find(|entry|entry.operation_id==operation_id).is_some_and(|entry|matches!(&entry.operation,QueueOperation::ContentSync{expected_plan,..} if expected_plan.actions.iter().any(|action|matches!(action,crate::Action::SetFileDacl{..}))));
        drop(journal);
        planned
            && crate::file_dacl_registry::has_open(
                &crate::local_staging::StagingOwner {
                    queue: self.path.clone(),
                    operation: operation_id.into(),
                },
                &self._process_lock.root,
            )
            .unwrap_or(true)
    }

    fn has_pending_created_directory_dacl(&self, operation_id: &str) -> bool {
        let Ok(journal) = self.journal_for_mutation() else {
            return true;
        };
        let planned=journal.entries.iter().find(|entry|entry.operation_id==operation_id).is_some_and(|entry|matches!(&entry.operation,QueueOperation::ContentSync{expected_plan,..} if expected_plan.actions.iter().any(created_directory_action)));
        drop(journal);
        planned
            && crate::created_directory_dacl_registry::has_open(
                &crate::local_staging::StagingOwner {
                    queue: self.path.clone(),
                    operation: operation_id.into(),
                },
                &self._process_lock.root,
            )
            .unwrap_or(true)
    }

    fn has_pending_directory_dacl(&self, operation_id: &str) -> bool {
        let Ok(journal) = self.journal_for_mutation() else {
            return true;
        };
        let planned_dacl = journal.entries.iter().find(|entry| entry.operation_id == operation_id)
            .is_some_and(|entry| matches!(&entry.operation,
                QueueOperation::ContentSync { expected_plan, .. } if expected_plan.actions.iter().any(|action|
                    matches!(action, crate::Action::SetDirectoryMetadata { metadata, .. }
                        if matches!(metadata.windows_dacl, Some(crate::windows_dacl::WindowsDaclTransfer::DirectoryExact(_)))))));
        drop(journal);
        planned_dacl
            && crate::local_staging::has_open_directory_dacl_intent_beneath(
                &crate::local_staging::StagingOwner {
                    queue: self.path.clone(),
                    operation: operation_id.into(),
                },
                &self._process_lock.root,
            )
            .unwrap_or(true)
    }

    #[allow(clippy::too_many_arguments)]
    fn fail_with_temp_paths_and_directory_stream_report(
        &self,
        operation_id: &str,
        progress: Progress,
        error: impl Into<String>,
        error_code: Option<crate::ErrorCode>,
        paths: FileRecoveryPaths<'_>,
        require_file_operation: bool,
        report: &crate::directory_streams::DirectoryStreamReport,
        dacl_report: &crate::directory_dacl::DirectoryDaclReport,
    ) -> io::Result<()> {
        let pending_dacl = self.has_pending_directory_dacl(operation_id);
        let pending_file_dacl = self.has_pending_file_dacl(operation_id);
        let pending_created_directory_dacl = self.has_pending_created_directory_dacl(operation_id);
        let created_directory_dacl_report = progress.created_directory_dacl_report.clone();
        let file_dacl_report = progress.file_dacl_report.clone();
        let mut dacl_report = dacl_report.clone();
        dacl_report.merge(&progress.directory_dacl_report);
        let mut error = error.into();
        let mut report = report.clone();
        report.merge(&progress.directory_stream_report);
        self.transact(|journal| {
            let entry = find_mut(journal, operation_id)?;
            if matches!(entry.operation, QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. }) {
                // Sicherheitsgrenze: Ein generisches `Failed` würde das offene
                // Core-Journal und seinen speziellen Recoveryweg verbergen. Nur
                // `interrupt_bidirectional` darf diesen Laufzustand einordnen.
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "Two-way operation {operation_id} cannot be marked failed through the general completion path"
                    ) } else { format!(
                        "Bidirektionale Operation {operation_id} darf nicht generisch als fehlgeschlagen abgeschlossen werden"
                    ) },
                ));
            }
            if require_file_operation
                && !matches!(
                    entry.operation,
                    QueueOperation::File { .. }
                        | QueueOperation::ResumableCopy { .. }
                        | QueueOperation::ProviderFile { .. }
                        | QueueOperation::ArchiveUpload { .. }
                        | QueueOperation::ArchivePack { .. }
                        | QueueOperation::ArchiveExtract { .. }
                )
            {
                return Err(invalid_transition(entry.state));
            }
            if !matches!(entry.state, QueueState::Validating | QueueState::Running) {
                return Err(invalid_transition(entry.state));
            }
            entry.directory_stream_report.merge(&report);
            entry.directory_dacl_report.merge(&dacl_report);
            entry.file_dacl_report.merge(&file_dacl_report);
            entry.file_dacl_recovery |= pending_file_dacl || !file_dacl_report.uncertain.is_empty();
            entry.created_directory_dacl_report.merge(&created_directory_dacl_report);
            entry.created_directory_dacl_recovery |= pending_created_directory_dacl || !created_directory_dacl_report.uncertain.is_empty();
            entry.directory_dacl_recovery |= pending_dacl || !dacl_report.uncertain.is_empty()
                || (!dacl_report.is_empty() && !paths.temporary.is_empty());
            if !entry.directory_dacl_report.is_empty() {
                let effects = crate::error::directory_dacl_report_text(&entry.directory_dacl_report);
                if !error.contains(&effects) { error.push_str("; "); error.push_str(&effects); }
            }
            if !entry.directory_stream_report.is_empty() {
                let effects = crate::error::directory_stream_report_text(&entry.directory_stream_report);
                if !error.contains(&effects) { error.push_str("; "); error.push_str(&effects); }
            }
            if !entry.file_dacl_report.is_empty() { error.push_str("; ");error.push_str(&crate::error::file_dacl_report_text(&entry.file_dacl_report)); }
            if !entry.created_directory_dacl_report.is_empty(){error.push_str("; ");error.push_str(&crate::error::created_directory_dacl_report_text(&entry.created_directory_dacl_report));}
            if progress_has_effect(&progress)
                || !paths.temporary.is_empty()
                || !paths.backups.is_empty()
                || !entry.temp_recovery_paths.is_empty()
                || !entry.retained_backup_paths.is_empty()
                || !entry.directory_stream_report.is_empty()
                || !entry.directory_dacl_report.is_empty()
                || !entry.file_dacl_report.is_empty()
                || !entry.created_directory_dacl_report.is_empty()
                || error_code == Some(crate::ErrorCode::OutcomeUnclear)
            {
                entry.effect_free = Some(false);
            }
            entry.state = QueueState::Failed;
            entry.progress = progress;
            entry.error = Some(error);
            entry.error_code = error_code;
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            for path in paths.temporary {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            for path in paths.backups { if !entry.retained_backup_paths.contains(path) { entry.retained_backup_paths.push(path.clone()); } }
            if journal.stop_on_error {
                journal.paused = true;
            }
            Ok(())
        }).map_err(|error| crate::error::with_directory_dacl_report(
            crate::error::with_directory_stream_report(error, &report), &dacl_report))
    }

    /// Ein bidirektionaler Lauf darf nach einem Ausführungsfehler nicht einfach die
    /// nächste Queue-Operation freigeben: Sein Recovery-Journal kann bereits echte
    /// Teilprojektionen binden. `Interrupted` bleibt deshalb bewusst nicht-terminal,
    /// bis der Nutzer denselben Lauf fortsetzt oder vollständig zurückrollt.
    pub fn interrupt_bidirectional(
        &self,
        operation_id: &str,
        progress: Progress,
        error: impl Into<String>,
    ) -> io::Result<()> {
        self.interrupt_bidirectional_with_paths(operation_id, progress, error.into(), &[])
    }

    pub fn interrupt_bidirectional_coded(
        &self,
        operation_id: &str,
        progress: Progress,
        error: &io::Error,
    ) -> io::Result<()> {
        self.interrupt_bidirectional_with_paths(
            operation_id,
            progress,
            error.to_string(),
            &crate::error::recovery_paths(error),
        )
    }

    fn interrupt_bidirectional_with_paths(
        &self,
        operation_id: &str,
        progress: Progress,
        error: String,
        paths: &[String],
    ) -> io::Result<()> {
        self.transact(|journal| {
            let entry = find_mut(journal, operation_id)?;
            let failed_recovery = entry.state == QueueState::Failed
                && entry.recovery_available
                && matches!(bidirectional_recovery_kind(&entry.operation),
                    crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback
                    | crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup
                    | crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup);
            if !matches!(entry.operation, QueueOperation::Bidirectional { .. })
                || !(matches!(
                    entry.state,
                    QueueState::Validating | QueueState::Running | QueueState::Interrupted
                ) || failed_recovery)
            {
                return Err(invalid_transition(entry.state));
            }
            entry.state = QueueState::Interrupted;
            entry.progress = progress;
            let recovery_kind = bidirectional_recovery_kind(&entry.operation);
            entry.error = Some(match recovery_kind {
                crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup => if is_en() { format!(
                    "{error}; the data and baseline changes are fully confirmed. Only the Core run journal needs to be finalized, with no further data changes"
                ) } else { format!(
                    "{error}; Daten- und Baselinewirkung sind vollständig bestätigt, nur das Core-Laufjournal muss mutationslos abgeschlossen werden"
                ) },
                crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup => if is_en() { format!(
                    "{error}; the rollback changes are fully confirmed. Only final queue and journal completion is pending"
                ) } else { format!(
                    "{error}; Rollbackwirkung ist vollständig bestätigt, nur der terminale Queue-/Journalabschluss bleibt offen"
                ) },
                _ => error,
            });
            // `Absent` ist der Beweis, dass gar kein Laufjournal existiert: Die
            // Vorbereitung ist vor jeder Mutation gescheitert, der Ausgang ist also
            // gerade nicht unklar. `OutcomeUnclear` würde den Eintrag hier dauerhaft
            // festsetzen — `retry` lehnt diesen Code ab (Zeile mit
            // `ErrorCode::OutcomeUnclear` weiter unten), `acknowledge_unclear_outcome`
            // schließt bidirektionale Operationen aus, und `finish` verweigert den
            // generischen Abschluss. Weil `Interrupted` nicht terminal ist, gäbe
            // `claim_next` danach für dieses Fenster nichts mehr frei. Genau diesen
            // Fall lässt `retry` ausdrücklich zu; er braucht deshalb einen
            // wiederholbaren Code. Nur eine mögliche Teilwirkung bleibt unklar.
            entry.error_code = Some(
                if recovery_kind == crate::bidirectional::BidirectionalRunRecovery::Absent {
                    crate::ErrorCode::Interrupted
                } else {
                    crate::ErrorCode::OutcomeUnclear
                },
            );
            entry.attention = None;
            entry.recovery_available = recovery_kind
                == crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback;
            entry.bidirectional_completion_recovery = (recovery_kind
                == crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup)
                .then_some(BidirectionalCompletionRecovery::Complete)
                .or_else(|| {
                    (recovery_kind
                        == crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup)
                        .then_some(BidirectionalCompletionRecovery::RolledBack)
                });
            entry.progress.phase = match recovery_kind {
                crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback => {
                    "recovery".into()
                }
                crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup => {
                    "completion_unclear".into()
                }
                crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup => {
                    "completion_unclear".into()
                }
                crate::bidirectional::BidirectionalRunRecovery::Absent => "interrupted".into(),
            };
            entry.progress.current.clear();
            for path in paths {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            Ok(())
        })
    }

    /// Prüft den Core-Journalstand unmittelbar vor jedem Resume-/Rollback-Einstieg
    /// erneut. Das ist auch im selben Prozess nötig: Zwei sicher nicht wirkende
    /// Queue-Schreibversuche lassen den älteren RAM-Zustand stehen, während das
    /// Core-Journal die bereits abgeschlossene Datenwirkung eindeutig beweist.
    pub fn refresh_bidirectional_completion_recovery(&self, operation_id: &str) -> io::Result<()> {
        self.refresh_bidirectional_completion_recovery_with_paths(operation_id, &[])
    }

    fn refresh_bidirectional_completion_recovery_with_paths(
        &self,
        operation_id: &str,
        paths: &[String],
    ) -> io::Result<()> {
        let recovery = {
            let journal = self.lock_queue_state(&self.journal)?;
            let entry = journal
                .entries
                .iter()
                .find(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag nicht gefunden", "Queue entry not found"),
                    )
                })?;
            if !matches!(entry.operation, QueueOperation::Bidirectional { .. }) {
                return Err(invalid_transition(entry.state));
            }
            bidirectional_recovery_kind(&entry.operation)
        };
        let marker = match recovery {
            crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup => {
                BidirectionalCompletionRecovery::Complete
            }
            crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup => {
                BidirectionalCompletionRecovery::RolledBack
            }
            crate::bidirectional::BidirectionalRunRecovery::Absent
            | crate::bidirectional::BidirectionalRunRecovery::ResumeOrRollback => return Ok(()),
        };
        self.transact(|journal| {
            let entry = find_mut(journal, operation_id)?;
            if !matches!(entry.operation, QueueOperation::Bidirectional { .. }) {
                return Err(invalid_transition(entry.state));
            }
            retain_temp_recovery_paths(entry, paths);
            let terminal_matches = matches!(
                (marker, entry.state),
                (BidirectionalCompletionRecovery::Complete, QueueState::Completed)
                    | (BidirectionalCompletionRecovery::RolledBack, QueueState::Cancelled)
            );
            if entry.bidirectional_completion_recovery == Some(marker)
                && (entry.state == QueueState::Interrupted || terminal_matches)
            {
                return Ok(());
            }
            let failed_recovery_completion = entry.state == QueueState::Failed
                && entry.recovery_available
                && matches!((marker, bidirectional_recovery_kind(&entry.operation)),
                    (BidirectionalCompletionRecovery::Complete,
                        crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup)
                    | (BidirectionalCompletionRecovery::RolledBack,
                        crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup));
            if entry.state.is_terminal() && !failed_recovery_completion {
                return Err(invalid_transition(entry.state));
            }
            entry.state = QueueState::Interrupted;
            entry.progress.phase = "completion_unclear".into();
            entry.progress.current.clear();
            entry.error = Some(
                tr("Datenwirkung ist vollständig bestätigt; nur der mutationslose Abschluss bleibt offen", "The changes to the data are fully confirmed. Only the completion step remains, with no further data changes")
                    .into(),
            );
            entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = Some(marker);
            Ok(())
        })
    }

    /// Persistiert nach bereits erfolgreicher Datenwirkung erst den terminalen
    /// Queuezustand. Ein später Writerfehler wird durch den vollständigen Readback
    /// in `transact_using` geklärt. War der erste Commit sicher wirkungslos, hält
    /// ein zweiter persistierter Marker ausschließlich den noch offenen
    /// Journalabschluss fest; die Datenoperation darf dann nie erneut laufen.
    pub fn finish_bidirectional_after_effect(
        &self,
        operation_id: &str,
        rolled_back: bool,
        progress: Progress,
    ) -> io::Result<()> {
        self.finish_bidirectional_after_effect_with_paths(operation_id, rolled_back, progress, &[])
    }

    pub fn finish_bidirectional_after_effect_with_paths(
        &self,
        operation_id: &str,
        rolled_back: bool,
        progress: Progress,
        paths: &[String],
    ) -> io::Result<()> {
        let proof = self.bidirectional_completion_proof(operation_id, rolled_back)?;
        self.finish_bidirectional_after_effect_with_proof_using(
            operation_id,
            proof,
            progress,
            paths,
            |path, snapshot| {
                write_snapshot_bound(
                    &self._process_lock.root,
                    path,
                    snapshot,
                    AtomicWriteMode::Replace,
                )
            },
        )
    }

    fn bidirectional_completion_proof(
        &self,
        operation_id: &str,
        rolled_back: bool,
    ) -> io::Result<BidirectionalCompletionProof> {
        let recovery = {
            let journal = self.lock_queue_state(&self.journal)?;
            let entry = journal
                .entries
                .iter()
                .find(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag nicht gefunden", "Queue entry not found"),
                    )
                })?;
            if !matches!(entry.operation, QueueOperation::Bidirectional { .. }) {
                return Err(invalid_transition(entry.state));
            }
            bidirectional_recovery_kind(&entry.operation)
        };
        let marker = match (rolled_back, recovery) {
            (false, crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup) => {
                BidirectionalCompletionRecovery::Complete
            }
            (true, crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup) => {
                BidirectionalCompletionRecovery::RolledBack
            }
            _ => {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "Two-way queue completion has no matching persisted Core record: operation {operation_id}, rollback requested {rolled_back}, recovery state {recovery:?}"
                    )
                    } else {
                        format!(
                        "Bidirektionaler Queue-Abschluss besitzt keinen passenden persistenten Core-Beleg: Operation {operation_id}, angeforderter Rollback {rolled_back}, Recovery-Zustand {recovery:?}"
                    )
                    },
                ));
            }
        };
        Ok(BidirectionalCompletionProof(marker))
    }

    #[cfg(test)]
    pub(crate) fn finish_bidirectional_after_effect_using(
        &self,
        operation_id: &str,
        rolled_back: bool,
        progress: Progress,
        mut write: impl FnMut(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<()> {
        let proof = self.bidirectional_completion_proof(operation_id, rolled_back)?;
        self.finish_bidirectional_after_effect_with_proof_using(
            operation_id,
            proof,
            progress,
            &[],
            &mut write,
        )
    }

    fn finish_bidirectional_after_effect_with_proof_using(
        &self,
        operation_id: &str,
        proof: BidirectionalCompletionProof,
        progress: Progress,
        paths: &[String],
        mut write: impl FnMut(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<()> {
        let terminal_progress = progress.clone();
        let terminal = self.transact_using(
            |journal| {
                let entry = find_mut(journal, operation_id)?;
                let recovery = bidirectional_recovery_kind(&entry.operation);
                let proof_matches = matches!(
                    (proof.0, recovery),
                    (
                        BidirectionalCompletionRecovery::Complete,
                        crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup
                    ) | (
                        BidirectionalCompletionRecovery::RolledBack,
                        crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup
                    )
                );
                if !proof_matches {
                    return Err(crate::coded_error(
                        io::ErrorKind::Other,
                        crate::ErrorCode::OutcomeUnclear,
                        if is_en() { format!(
                            "The persisted Core completion record changed before the queue commit for operation {operation_id}"
                        ) } else { format!(
                            "Persistierter Core-Abschlussbeleg änderte sich vor dem Queue-Commit für Operation {operation_id}"
                        ) },
                    ));
                }
                finish_bidirectional_effect_entry(
                    entry,
                    proof.0 == BidirectionalCompletionRecovery::RolledBack,
                    terminal_progress,
                )?;
                // Der terminale Zustand und der noch offene, ausschließlich
                // mutationslose Core-Cleanup werden in derselben Queueversion
                // gebunden. Erst danach darf das Core-Journal verschwinden.
                entry.bidirectional_completion_recovery = Some(proof.0);
                retain_temp_recovery_paths(entry, paths);
                Ok(())
            },
            |path, snapshot| write(path, snapshot),
        );
        let terminal_error = match terminal {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };

        let marker_progress = progress;
        let marker = self.transact_using(
            |journal| {
                let entry = find_mut(journal, operation_id)?;
                let recovery = bidirectional_recovery_kind(&entry.operation);
                let proof_matches = matches!(
                    (proof.0, recovery),
                    (
                        BidirectionalCompletionRecovery::Complete,
                        crate::bidirectional::BidirectionalRunRecovery::CompletionCleanup
                    ) | (
                        BidirectionalCompletionRecovery::RolledBack,
                        crate::bidirectional::BidirectionalRunRecovery::RollbackCompletionCleanup
                    )
                );
                if !matches!(entry.operation, QueueOperation::Bidirectional { .. })
                    || !proof_matches
                    || !matches!(
                        entry.state,
                        QueueState::Validating
                            | QueueState::Running
                            | QueueState::Failed
                            | QueueState::Interrupted
                    )
                {
                    return Err(invalid_transition(entry.state));
                }
                entry.state = QueueState::Interrupted;
                entry.progress = marker_progress;
                entry.progress.phase = "completion_unclear".into();
                entry.error = Some(if is_en() { format!(
                    "The changes to the data are complete. Retry the queue completion commit for operation {operation_id}"
                ) } else { format!(
                    "Datenwirkung ist abgeschlossen; Queue-Abschluss muss für Operation {operation_id} erneut committed werden"
                ) });
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                entry.attention = None;
                entry.recovery_available = false;
                entry.bidirectional_completion_recovery = Some(proof.0);
                retain_temp_recovery_paths(entry, paths);
                Ok(())
            },
            |path, snapshot| write(path, snapshot),
        );

        let detail = match marker {
            Ok(()) => {
                if is_en() {
                    format!(
                "Completion recovery is saved in the queue journal for operation {operation_id}"
            )
                } else {
                    format!(
                "Abschluss-Recovery ist im Queue-Journal für Operation {operation_id} persistiert"
            )
                }
            }
            Err(marker_error) => {
                // Beide gezielt injizierten Commits waren sicher vor dem Rename
                // wirkungslos. Das Core-Journal ist jetzt die maßgebliche Wahrheit:
                // sein vollständiger Abschluss darf im selben Prozess nicht erst
                // nach einem Neustart sichtbar werden. Der normale Queue-Writer
                // bindet den daraus abgeleiteten Recovery-Zustand dauerhaft.
                let refresh =
                    self.refresh_bidirectional_completion_recovery_with_paths(operation_id, paths);
                match refresh {
                    Ok(()) => {
                        if is_en() {
                            format!(
                        "Completion recovery was rebound from the Core journal after the second write error. Previous error: {marker_error}"
                    )
                        } else {
                            format!(
                        "Abschluss-Recovery wurde nach dem zweiten Schreibfehler aus dem Core-Journal neu gebunden; vorheriger Fehler: {marker_error}"
                    )
                        }
                    }
                    Err(refresh_error) => {
                        if is_en() {
                            format!(
                        "Completion recovery could not be saved separately: {marker_error}; reclassification failed: {refresh_error}; queue journal: {}; operation: {operation_id}",
                        self.path.display()
                    )
                        } else {
                            format!(
                        "Abschluss-Recovery konnte nicht zusätzlich persistiert werden: {marker_error}; erneute Einordnung scheiterte: {refresh_error}; Queue-Journal: {}; Operation: {operation_id}",
                        self.path.display()
                    )
                        }
                    }
                }
            }
        };
        Err(crate::coded_error(
            io::ErrorKind::Other,
            crate::ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                "The two-way data changes succeeded, but the final queue commit failed: {terminal_error}; {detail}"
            )
            } else {
                format!(
                "Bidirektionale Datenwirkung war erfolgreich, aber ihr terminaler Queue-Commit scheiterte: {terminal_error}; {detail}"
            )
            },
        ))
    }

    /// Schließt nur den zuvor nach erfolgreicher Datenwirkung persistierten
    /// Recovery-Marker. Pfade, Provider und Nutzerdaten werden dabei nicht erneut
    /// geöffnet oder verändert.
    pub fn finish_bidirectional_completion_recovery(&self, operation_id: &str) -> io::Result<()> {
        let mut completion = {
            let journal = self.lock_queue_state(&self.journal)?;
            let entry = journal
                .entries
                .iter()
                .find(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag nicht gefunden", "Queue entry not found"),
                    )
                })?;
            let recovery = entry.bidirectional_completion_recovery.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Bidirektionaler Abschluss-Recovery-Marker fehlt",
                        "The two-way completion recovery marker is missing",
                    ),
                )
            })?;
            let baseline_path = match &entry.operation {
                QueueOperation::Bidirectional { baseline_path, .. } => baseline_path.clone(),
                _ => return Err(invalid_transition(entry.state)),
            };
            (recovery, baseline_path, entry.state)
        };
        match completion.0 {
            BidirectionalCompletionRecovery::Complete => {
                if completion.2 == QueueState::Interrupted {
                    // Wie beim Rollback wird zuerst der terminale Queuezustand
                    // zusammen mit seinem offenen Cleanup-Marker persistiert.
                    // Erst dieser Commit erlaubt das anschließende Core-Unlink.
                    self.update(operation_id, |entry| {
                        require_state(entry, QueueState::Interrupted)?;
                        let progress = entry.progress.clone();
                        finish_bidirectional_effect_entry(entry, false, progress)?;
                        entry.bidirectional_completion_recovery =
                            Some(BidirectionalCompletionRecovery::Complete);
                        Ok(())
                    })?;
                    completion.2 = QueueState::Completed;
                } else if completion.2 != QueueState::Completed {
                    return Err(invalid_transition(completion.2));
                }
                crate::bidirectional::finish_bidirectional_run_completion(Path::new(
                    &completion.1,
                ))?;
            }
            BidirectionalCompletionRecovery::RolledBack => {
                if completion.2 == QueueState::Interrupted {
                    // Sicherheitsgrenze: Vor dem Core-Unlink muss der bereits
                    // wirksame Rollback terminal im Queue-Journal stehen. Bleibt
                    // der folgende Cleanup unklar, kann ein Neustart daher niemals
                    // denselben Datenplan erneut ausführen.
                    self.update(operation_id, |entry| {
                        require_state(entry, QueueState::Interrupted)?;
                        let progress = entry.progress.clone();
                        finish_bidirectional_effect_entry(entry, true, progress)?;
                        entry.bidirectional_completion_recovery =
                            Some(BidirectionalCompletionRecovery::RolledBack);
                        Ok(())
                    })?;
                    completion.2 = QueueState::Cancelled;
                } else if completion.2 != QueueState::Cancelled {
                    return Err(invalid_transition(completion.2));
                }
                crate::bidirectional::finish_bidirectional_rollback_completion(Path::new(
                    &completion.1,
                ))?;
            }
        }
        self.update(operation_id, |entry| {
            let recovery = entry.bidirectional_completion_recovery.ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Bidirektionaler Abschluss-Recovery-Marker fehlt",
                        "The two-way completion recovery marker is missing",
                    ),
                )
            })?;
            match recovery {
                BidirectionalCompletionRecovery::Complete => {
                    require_state(entry, QueueState::Completed)?;
                    entry.bidirectional_completion_recovery = None;
                    entry.recovery_available = false;
                    entry.error = None;
                    entry.error_code = None;
                    Ok(())
                }
                BidirectionalCompletionRecovery::RolledBack => {
                    require_state(entry, QueueState::Cancelled)?;
                    entry.bidirectional_completion_recovery = None;
                    entry.recovery_available = false;
                    entry.error = None;
                    entry.error_code = None;
                    Ok(())
                }
            }
        })
    }

    pub fn require_confirmation(
        &self,
        operation_id: &str,
        attention: QueueAttention,
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::Validating)?;
            entry.state = QueueState::AwaitingConfirmation;
            entry.error = Some(attention_reason(&attention).to_string());
            entry.attention = Some(attention);
            Ok(())
        })
    }

    /// Die aktuell sichtbare Plan-/Konfliktlage explizit übernehmen und den Eintrag
    /// wieder ans Ende der sofort ausführbaren Pending-Folge stellen.
    pub fn approve_attention(&self, operation_id: &str, confirmation: &str) -> io::Result<()> {
        self.approve_attention_checked(operation_id, |_, attention| {
            if attention_confirmation(attention) != confirmation {
                return Err(crate::real_mode::confirmation_mismatch(tr(
                    "Queue-Bestätigungsphrase stimmt nicht überein",
                    "The queue confirmation phrase does not match",
                )));
            }
            Ok(())
        })
    }

    /// Übernimmt ausschließlich die exakt angezeigte Wirkung. Vergleich und
    /// Zustandswechsel liegen unter derselben Journal-Sperre; eine neue Attention
    /// mit gleicher Phrase oder gleichem Typ erhält dadurch keine alte Zustimmung.
    pub fn approve_attention_effects(
        &self,
        operation_id: &str,
        expected_attention: &QueueAttention,
        effects_confirmed: bool,
    ) -> io::Result<()> {
        self.approve_attention_checked(operation_id, |entry, attention| {
            if !effects_confirmed {
                return Err(crate::real_mode::confirmation_mismatch(
                    tr("Die angezeigte Queue-Wirkung wurde nicht bestätigt", "The queue effects shown were not confirmed"),
                ));
            }
            if matches!(attention, QueueAttention::RemoteRun { .. }) {
                return Err(crate::real_mode::confirmation_mismatch(
                    tr("Dieser Lauf benötigt seine backendgehaltene Vorbereitung", "This run requires its preparation held by the backend"),
                ));
            }
            if entry.error_code == Some(crate::ErrorCode::OutcomeUnclear)
                || entry.recovery_available
                || entry.bidirectional_completion_recovery.is_some()
            {
                return Err(crate::coded_error(io::ErrorKind::PermissionDenied,
                    crate::ErrorCode::ReplanRequired,
                    tr("Unklare Wirkungen und Recovery brauchen ihren eigenen Abschlussweg", "Unclear outcomes and recovery require their own completion path")));
            }
            if attention != expected_attention {
                return Err(crate::real_mode::plan_drift(
                    tr("Die Queue-Rückfrage hat sich seit der Anzeige geändert; aktuellen Stand erneut bestätigen", "The queue confirmation request changed since it was shown. Confirm the current state again"),
                ));
            }
            Ok(())
        })
    }

    fn approve_attention_checked(
        &self,
        operation_id: &str,
        check: impl FnOnce(&QueueEntry, &QueueAttention) -> io::Result<()>,
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            let attention = entry.attention.as_ref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr("Bestätigungsdaten fehlen", "Confirmation data is missing"),
                )
            })?;
            if matches!(attention, QueueAttention::ConflictsChanged { .. })
                && entry.generated_source.as_ref().is_some_and(|source| {
                    source.kind == crate::generated_source::GeneratedSourceKind::RemoteEdit
                })
            {
                return Err(generated_upload_queue::remote_edit_conflict());
            }
            check(entry, attention)?;
            let attention = entry.attention.take().expect("checked immediately above");
            match (&mut entry.operation, attention) {
                (
                    QueueOperation::ArchiveUpload { generation, .. },
                    QueueAttention::ArchivePackChanged { current, .. },
                ) => {
                    let crate::archive_upload::ArchiveGeneration::Pack { expected, .. } =
                        generation.as_mut()
                    else {
                        return Err(invalid_transition(entry.state));
                    };
                    *expected = current;
                }
                (
                    QueueOperation::ArchiveUpload { generation, .. },
                    QueueAttention::ArchiveExtractChanged { current, .. },
                ) => {
                    let crate::archive_upload::ArchiveGeneration::Extract { expected, .. } =
                        generation.as_mut()
                    else {
                        return Err(invalid_transition(entry.state));
                    };
                    *expected = current;
                }
                (
                    QueueOperation::ArchiveExtract { expected, .. },
                    QueueAttention::ArchiveExtractChanged { current, .. },
                ) => {
                    *expected = current;
                }
                (
                    QueueOperation::ArchivePack { expected, .. },
                    QueueAttention::ArchivePackChanged { current, .. },
                ) => *expected = current,
                (
                    QueueOperation::ProviderFile {
                        source_tree_expected,
                        ..
                    },
                    QueueAttention::SourceTreeChanged { current_tree, .. },
                ) => {
                    *source_tree_expected = current_tree;
                }
                (
                    QueueOperation::Sync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::SftpSync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::FtpsSync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::WebDavSync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::SmbSync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::ProviderSync { expected_plan, .. }
                    | QueueOperation::ContentSync { expected_plan, .. },
                    QueueAttention::PlanChanged { current_plan, .. },
                ) => *expected_plan = current_plan,
                (
                    QueueOperation::Bidirectional {
                        expected_baseline_digest,
                        expected_plan_digest,
                        ..
                    },
                    QueueAttention::BidirectionalPlanChanged {
                        current_baseline_digest,
                        current_plan_digest,
                        ..
                    },
                ) => {
                    *expected_baseline_digest = current_baseline_digest;
                    *expected_plan_digest = current_plan_digest;
                }
                (
                    QueueOperation::File {
                        expected_conflicts,
                        expected_conflict_proofs,
                        local_replace_best_effort_expected,
                        ..
                    },
                    QueueAttention::ConflictsChanged {
                        current_conflicts,
                        current_conflict_proofs,
                        ..
                    },
                ) => {
                    *expected_conflicts = current_conflicts;
                    *expected_conflict_proofs = current_conflict_proofs;
                    if expected_conflicts.is_empty() {
                        // Die frische Bestätigung enthält keine Ersetzung mehr.
                        // Eine alte `Some(true)`-Freigabe würde den aktualisierten
                        // Eintrag beim nächsten Claim als widersprüchlich ablehnen.
                        *local_replace_best_effort_expected = Some(false);
                    }
                }
                (
                    QueueOperation::File {
                        local_replace_best_effort_expected,
                        ..
                    },
                    QueueAttention::BestEffortCommitDowngrade {
                        copy_new_best_effort: false,
                        replace_best_effort: true,
                        remove_source_best_effort: false,
                        ..
                    },
                ) => *local_replace_best_effort_expected = Some(true),
                (
                    QueueOperation::ProviderFile {
                        expected_conflicts,
                        expected_conflict_proofs,
                        ..
                    },
                    QueueAttention::ConflictsChanged {
                        current_conflicts,
                        current_conflict_proofs,
                        ..
                    },
                ) => {
                    *expected_conflicts = current_conflicts;
                    *expected_conflict_proofs = current_conflict_proofs;
                }
                (
                    QueueOperation::File {
                        local_copy_new_best_effort_expected,
                        ..
                    },
                    QueueAttention::LocalFileCommit {
                        target_identity, ..
                    },
                ) => *local_copy_new_best_effort_expected = Some(Box::new(target_identity)),
                (
                    QueueOperation::ProviderFile {
                        local_copy_new_best_effort_expected,
                        copy_new_best_effort_expected,
                        ..
                    },
                    QueueAttention::LocalFileCommit {
                        target_identity, ..
                    },
                ) => {
                    *local_copy_new_best_effort_expected = Some(Box::new(target_identity));
                    *copy_new_best_effort_expected = Some(true);
                }
                (_, QueueAttention::Manual { .. }) => {}
                (
                    QueueOperation::ProviderFile {
                        copy_new_best_effort_expected,
                        replace_best_effort_expected,
                        remove_source_best_effort_expected,
                        ..
                    },
                    QueueAttention::BestEffortCommitDowngrade {
                        copy_new_best_effort,
                        replace_best_effort,
                        remove_source_best_effort,
                        ..
                    },
                ) => {
                    if copy_new_best_effort {
                        *copy_new_best_effort_expected = Some(true);
                    }
                    if replace_best_effort {
                        *replace_best_effort_expected = Some(true);
                    }
                    if remove_source_best_effort {
                        *remove_source_best_effort_expected = Some(true);
                    }
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        tr(
                            "Bestätigung passt nicht zur Queue-Operation",
                            "The confirmation does not match the queue operation",
                        ),
                    ))
                }
            }
            entry.state = QueueState::Pending;
            entry.error = None;
            entry.error_code = None;
            Ok(())
        })
    }

    fn record_archive_extract_report(
        &self,
        operation_id: &str,
        report: &crate::archive_extract::ArchiveExtractReport,
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::Running)?;
            if !matches!(
                entry.operation,
                QueueOperation::ArchiveExtract { .. }
                    | QueueOperation::ArchiveUpload { generation: _, .. }
            ) {
                return Err(invalid_transition(entry.state));
            }
            entry.archive_extract_report = Some(report.clone());
            for path in &report.recovery_paths {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            Ok(())
        })
    }
    /// Schließt ausschließlich die geprüfte ZIP-Teilbilanz ohne neue Datenwirkung.
    pub fn acknowledge_archive_extract_outcome(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !matches!(
                entry.operation,
                QueueOperation::ArchiveExtract { .. } | QueueOperation::ArchiveUpload { .. }
            ) || !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
            {
                return Err(invalid_transition(entry.state));
            }
            entry.state = QueueState::Cancelled;
            entry.attention = None;
            Ok(())
        })
    }
    pub fn retry(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !matches!(
                entry.state,
                QueueState::Failed | QueueState::Cancelled | QueueState::Interrupted
            ) {
                return Err(invalid_transition(entry.state));
            }
            if entry.progress.phase == "resumable_discarded" {
                return Err(io::Error::new(io::ErrorKind::InvalidInput, tr("Die Teilkopie wurde verworfen. Eine neue Kopie muss von der Datei gestartet werden.", "The partial copy was discarded. Start a new copy from the original file.")));
            }
            if matches!(entry.operation, QueueOperation::ArchiveExtract { .. } | QueueOperation::ArchiveUpload { .. }) {
                return Err(crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::ReplanRequired,tr("Entpacken wird nach Abschluss, Abbruch oder Fehler nicht automatisch wiederholt; sichtbaren Zielbestand prüfen und bei Bedarf eine neue Absicht erstellen", "Extraction is not retried automatically after completion, cancellation, or error. Check the visible destination contents and create a new extraction request if needed")));
            }
            if entry.directory_dacl_recovery || !entry.directory_dacl_report.is_empty() {
                return Err(crate::error::with_directory_dacl_report(
                    crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::ReplanRequired,
                        tr("Verzeichnis-DACLs wurden bereits verändert oder ihr Ausgang ist unklar; Ziel prüfen und einen neuen Abgleich vorbereiten", "Directory DACLs have changed or their outcome is unclear. Check the destination and prepare a new sync")),
                    &entry.directory_dacl_report,
                ));
            }
            if entry.created_directory_dacl_recovery || entry.created_directory_dacl_report.has_rights_effects() {return Err(crate::error::with_created_directory_dacl_report(crate::coded_error(io::ErrorKind::Other,crate::ErrorCode::ReplanRequired,tr("Rechte neuer Ordner wurden bereits verändert oder ihr Ausgang ist unklar; aktuellen Zustand prüfen und einen neuen Abgleich vorbereiten", "Permissions on new folders have changed or their outcome is unclear. Check the current state and prepare a new sync")),&entry.created_directory_dacl_report));}
            if entry.file_dacl_recovery || !entry.file_dacl_report.is_empty() {
                return Err(crate::error::with_file_dacl_report(
                    crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::ReplanRequired,
                        tr("Objektweite Datei-DACLs wurden bereits verändert oder ihr Ausgang ist unklar; Ziel prüfen und einen neuen Abgleich vorbereiten", "File-wide DACLs have changed or their outcome is unclear. Check the destination and prepare a new sync")),
                    &entry.file_dacl_report,
                ));
            }
            if !entry.directory_stream_report.is_empty() {
                return Err(crate::error::with_directory_stream_report(
                    crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::ReplanRequired,
                        tr("Verzeichnisstreams wurden bereits verändert oder ihr Ausgang ist unklar; Ziel prüfen und einen neuen Abgleich vorbereiten", "Directory streams have changed or their outcome is unclear. Check the destination and prepare a new sync")),
                    &entry.directory_stream_report,
                ));
            }
            if entry.error_code == Some(crate::ErrorCode::OutcomeUnclear) {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    tr("Der Ausgang der letzten Mutation ist unklar; Zielzustand manuell prüfen und den Eintrag anschließend ausdrücklich schließen", "The outcome of the last change is unclear. Check the destination manually, then explicitly close the entry"),
                ));
            }
            if is_remote_edit(entry) {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::ReplanRequired,
                    tr("Rückupload erneut aus der Remote-Bearbeitung vorbereiten", "Prepare the upload again from the remote editing view"),
                ));
            }
            if entry.error_code == Some(crate::ErrorCode::ReplanRequired) {
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::ReplanRequired,
                    tr("Dieser Altplan muss verworfen und aus einer neuen Vorschau neu angelegt werden", "Discard this old plan and create a new one from a new preview"),
                ));
            }
            if entry.bidirectional_completion_recovery.is_some() {
                // Nach erfolgreicher Datenwirkung darf „Neu prüfen“ niemals den
                // eigentlichen Lauf wiederholen. Nur der mutationslose
                // Queue-Abschluss darf diesen Marker auflösen.
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    tr("Die bidirektionale Datenwirkung ist abgeschlossen; zuerst den Queue-Abschluss prüfen", "The two-way data changes are complete. Check queue completion first"),
                ));
            }
            if has_legacy_unbound_webdav_delete(entry) {
                let message = entry.error.as_deref().unwrap_or(LEGACY_WEBDAV_REPLAN_ERROR);
                let translation = if is_en() { english_legacy_queue_error(message) } else { None };
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    if classify_legacy_unbound_webdav_delete(entry)
                        == Some(LegacyUnboundWebDavDelete::PossiblePartialEffect)
                    {
                        crate::ErrorCode::OutcomeUnclear
                    } else {
                        crate::ErrorCode::PlanDrift
                    },
                    translation.as_deref().unwrap_or(message),
                ));
            }
            if matches!(entry.operation, QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. })
                && entry.state == QueueState::Interrupted
                && (entry.recovery_available
                    || bidirectional_recovery_kind(&entry.operation)
                        != crate::bidirectional::BidirectionalRunRecovery::Absent)
            {
                // Ein normaler Retry würde den einzigen Hinweis auf bereits
                // ausgeführte Teilprojektionen löschen. An dieser Grenze sind nur
                // die ausdrücklich geprüften Wege „Fortsetzen“ und „Rollback“ sicher.
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    tr("Der bidirektionale Lauf besitzt einen offenen Recoveryzustand; zuerst fortsetzen oder zurückrollen", "The two-way run has pending recovery. Resume it or roll it back first"),
                ));
            }
            entry.state = QueueState::Pending;
            entry.progress = Progress::default();
            entry.error = None;
            entry.error_code = None;
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            Ok(())
        })
    }

    /// Entfernt ausschließlich einen nachweislich vor der ersten Mutation
    /// stillgelegten Altplan. Der Eintrag kann nicht wiederverwendet werden; eine
    /// neue Vorschau erzeugt später eine neue Operation mit neuem Plandigest.
    pub fn discard_replan_required(&self, operation_id: &str) -> io::Result<()> {
        self.transact(|journal| {
            let index = journal
                .entries
                .iter()
                .position(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag nicht gefunden", "Queue entry not found"),
                    )
                })?;
            let entry = &journal.entries[index];
            if entry.state != QueueState::Failed
                || entry.error_code != Some(crate::ErrorCode::ReplanRequired)
                || entry.generated_source.is_some()
                || entry.progress != Progress::default()
                || entry.directory_dacl_recovery
                || entry.file_dacl_recovery
                || entry.created_directory_dacl_recovery
                || entry.attention.is_some()
                || !entry.temp_recovery_paths.is_empty()
                || entry.recovery_available
                || entry.bidirectional_completion_recovery.is_some()
            {
                return Err(invalid_transition(entry.state));
            }
            journal.entries.remove(index);
            Ok(())
        })
    }

    /// Schließt einen fehlgeschlagenen, nicht retryfähigen Remote-Edit-Rückupload
    /// ohne offene unklare Wirkung oder ausstehende Recovery. Der Eintrag wird
    /// terminal `Cancelled`, behält aber Fehlerdiagnose und gesicherte Fassung
    /// (`generated_source`) für „Zwischenstand zeigen“.
    pub fn close_failed_remote_edit(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !is_remote_edit(entry)
                || entry.state != QueueState::Failed
                || entry.error_code == Some(crate::ErrorCode::OutcomeUnclear)
                || entry.progress.phase == "generated_cleanup"
                || !entry.temp_recovery_paths.is_empty()
                || !entry.retained_backup_paths.is_empty()
                || entry.directory_dacl_recovery
                || entry.file_dacl_recovery
                || entry.created_directory_dacl_recovery
                || entry.attention.is_some()
                || entry.recovery_available
                || entry.bidirectional_completion_recovery.is_some()
            {
                return Err(invalid_transition(entry.state));
            }
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "remote_edit_closed".into();
            entry.attention = None;
            entry.recovery_available = false;
            entry.error = Some(match entry.error.take() {
                Some(previous) => {
                    if is_en() { format!("{previous}; the upload of the remotely edited file was closed without retrying.") } else { format!("{previous}; Rückupload wurde ohne Wiederholung geschlossen.") }
                }
                None => tr("Rückupload wurde ohne Wiederholung geschlossen.", "The upload of the remotely edited file was closed without retrying.").into(),
            });
            Ok(())
        })
    }

    /// Schließt einen nicht wiederholbaren Fehler erst nach bestätigter manueller
    /// Prüfung. Der Code bleibt am terminalen Eintrag sichtbar; nur seine
    /// Ausführbarkeit endet.
    pub fn acknowledge_unclear_outcome(
        &self,
        operation_id: &str,
        possible_effect_reviewed: bool,
    ) -> io::Result<()> {
        if let Some(entry) = self
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == operation_id)
        {
            if let QueueOperation::RenameCycleRecovery { record } = &entry.operation {
                if !possible_effect_reviewed
                    || entry.state != QueueState::Interrupted
                    || record.finished
                {
                    return Err(crate::coded_error(
                        io::ErrorKind::PermissionDenied,
                        crate::ErrorCode::ConfirmationMismatch,
                        tr(
                            "Die offene Namenslage wurde nicht als manuell geprüft bestätigt",
                            "You did not confirm that you manually checked the current names",
                        ),
                    ));
                }
                crate::local_staging::acknowledge_rename_cycle_intents_after_review(
                    &crate::local_staging::StagingOwner {
                        queue: self.path.clone(),
                        operation: operation_id.into(),
                    },
                    &self._process_lock.root,
                    &Path::new(&record.root).join(&record.temp_name),
                )?;
            }
        }
        self.update(operation_id, |entry| {
            let remote_edit_with_recovery_paths = is_remote_edit(entry)
                && entry.state == QueueState::Failed
                && entry.progress.phase != "generated_cleanup"
                && (!entry.temp_recovery_paths.is_empty()
                    || !entry.retained_backup_paths.is_empty());
            if !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
                || (entry.error_code != Some(crate::ErrorCode::OutcomeUnclear)
                    && !remote_edit_with_recovery_paths)
                || matches!(entry.operation, QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. })
                || entry.bidirectional_completion_recovery.is_some()
                || has_legacy_unbound_webdav_delete(entry)
            {
                return Err(invalid_transition(entry.state));
            }
            if entry.created_directory_dacl_recovery {return Err(crate::coded_error(io::ErrorKind::WouldBlock,crate::ErrorCode::OutcomeUnclear,tr("Rechte des neu erzeugten Ordners benötigen den rein beobachtenden Abschluss", "Permissions on the new folder require read-only completion")));}
            if entry.file_dacl_recovery {
                return Err(crate::coded_error(io::ErrorKind::Other,crate::ErrorCode::ReplanRequired,tr("Die offene Datei-DACL benötigt zuerst den frisch gebundenen Rechte-Prüfweg", "The unresolved file DACL requires a fresh permissions check with the file identity bound first")));
            }
            if entry.directory_dacl_recovery {
                return Err(crate::coded_error(io::ErrorKind::Other, crate::ErrorCode::ReplanRequired,
                    tr("Die offene Verzeichnis-DACL benötigt zuerst den frisch gebundenen Rechte-Prüfweg", "The unresolved directory DACL requires a fresh permissions check with the directory identity bound first")));
            }
            if !possible_effect_reviewed {
                return Err(crate::coded_error(
                    io::ErrorKind::PermissionDenied,
                    crate::ErrorCode::ConfirmationMismatch,
                    tr("Die mögliche Teilwirkung wurde nicht ausdrücklich als manuell geprüft bestätigt", "You did not explicitly confirm that you manually checked for partial changes"),
                ));
            }
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "recovery_acknowledged".into();
            entry.attention = None;
            entry.recovery_available = false;
            let previous = entry.error.take().unwrap_or_else(|| {
                tr("Der Ausgang der letzten Mutation ist unklar", "The outcome of the last change is unclear").into()
            });
            entry.error = Some(if is_en() { format!(
                "{previous}; the destination was checked manually and the entry was closed without retrying."
            ) } else { format!(
                "{previous}; Zielzustand wurde manuell geprüft und der Eintrag ohne Wiederholung geschlossen."
            ) });
            Ok(())
        })
    }

    /// Nur der lesende, frisch gebundene DACL-Prüfweg darf diesen Checkpoint setzen.
    pub(crate) fn commit_directory_dacl_acknowledgement(
        &self,
        operation_id: &str,
        report: &crate::directory_dacl::DirectoryDaclReport,
        acknowledged_paths: &[String],
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
                || !entry.directory_dacl_recovery
                || !matches!(entry.operation, QueueOperation::ContentSync { .. }) {
                return Err(invalid_transition(entry.state));
            }
            entry.directory_dacl_report = report.clone();
            entry.progress.directory_dacl_report = report.clone();
            entry.directory_dacl_recovery = false;
            entry.temp_recovery_paths.retain(|path| !acknowledged_paths.contains(path));
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "recovery_acknowledged".into();
            entry.attention = None;
            entry.recovery_available = false;
            let previous = entry.error.take().unwrap_or_else(|| tr("Verzeichnis-DACL-Recovery", "Directory DACL recovery").into());
            entry.error = Some(if is_en() { format!("{previous}; current permissions were checked again and the entry was closed without changing them.") } else { format!("{previous}; Aktueller Rechtezustand frisch geprüft und ohne erneutes Setzen abgeschlossen.") });
            Ok(())
        })
    }

    /// Nur der lesende, frisch gebundene DACL-Prüfweg darf diesen Checkpoint setzen.
    pub(crate) fn commit_file_dacl_acknowledgement(
        &self,
        operation_id: &str,
        report: &crate::file_dacl::FileDaclReport,
        acknowledged_paths: &[String],
        resolved: &[crate::file_dacl::FileDaclOutcome],
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
                || !entry.file_dacl_recovery
                || !matches!(entry.operation, QueueOperation::ContentSync { .. }) {
                return Err(invalid_transition(entry.state));
            }
            entry.file_dacl_report.reconcile(resolved, report);
            entry.progress.file_dacl_report = entry.file_dacl_report.clone();
            entry.file_dacl_recovery = false;
            entry.temp_recovery_paths.retain(|path| !acknowledged_paths.contains(path));
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "recovery_acknowledged".into();
            entry.attention = None;
            entry.recovery_available = false;
            let previous = entry.error.take().unwrap_or_else(|| tr("Datei-DACL-Recovery", "File DACL recovery").into());
            entry.error = Some(if is_en() { format!("{previous}; current permissions were checked again and the entry was closed without changing them.") } else { format!("{previous}; Aktueller Rechtezustand frisch geprüft und ohne erneutes Setzen abgeschlossen.") });
            Ok(())
        })?;
        self.checkpoint_file_dacl(operation_id, resolved, true)
    }

    pub(crate) fn commit_created_directory_dacl_acknowledgement(
        &self,
        operation_id: &str,
        report: &crate::created_directory_dacl::CreatedDirectoryDaclReport,
        acknowledged_paths: &[String],
        resolved: &[crate::created_directory_dacl::CreatedDirectoryDaclOutcome],
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            if !matches!(entry.state, QueueState::Failed | QueueState::Interrupted)
                || !entry.created_directory_dacl_recovery
                || !matches!(entry.operation, QueueOperation::ContentSync { .. }) {
                return Err(invalid_transition(entry.state));
            }
            entry.created_directory_dacl_report.reconcile(resolved, report);
            entry.progress.created_directory_dacl_report = entry.created_directory_dacl_report.clone();
            entry.created_directory_dacl_recovery = false;
            entry.temp_recovery_paths.retain(|path| !acknowledged_paths.contains(path));
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "recovery_acknowledged".into();
            entry.attention = None;
            entry.recovery_available = false;
            let previous = entry.error.take().unwrap_or_else(|| tr("Neuordner-DACL-Recovery", "New-folder DACL recovery").into());
            entry.error = Some(if is_en() { format!("{previous}; current permissions were checked again and the entry was closed without changing them.") } else { format!("{previous}; Aktueller Rechtezustand frisch geprüft und ohne erneutes Setzen abgeschlossen.") });
            Ok(())
        })?;
        self.checkpoint_created_directory_dacl(operation_id, resolved, true)
    }

    /// Schließt ausschließlich einen nicht wiederholbaren WebDAV-Löschaltstand aus
    /// Journalversion 15 bis 17. Ein nachweislich nie gestarteter Plan wird
    /// verworfen; bei möglicher Teilwirkung bleibt die bisherige Bilanz terminal
    /// sichtbar und verlangt eine ausdrückliche manuelle Prüfung.
    pub fn acknowledge_legacy_webdav_delete(
        &self,
        operation_id: &str,
        possible_effect_reviewed: bool,
    ) -> io::Result<()> {
        self.transact(|journal| {
            let index = journal
                .entries
                .iter()
                .position(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::NotFound, tr("Queue-Eintrag nicht gefunden", "Queue entry not found"))
                })?;
            let entry = &journal.entries[index];
            if !has_legacy_unbound_webdav_delete(entry) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr("Nur der typisierte WebDAV-Löschaltstand kann hier abgeschlossen werden", "Only a recognized legacy WebDAV deletion can be closed here"),
                ));
            }
            let classification = classify_legacy_unbound_webdav_delete(entry);
            if classification == Some(LegacyUnboundWebDavDelete::SafeReplan) {
                journal.entries.remove(index);
                return Ok(());
            }
            if classification != Some(LegacyUnboundWebDavDelete::PossiblePartialEffect) {
                return Err(invalid_transition(entry.state));
            }
            if !possible_effect_reviewed {
                return Err(crate::coded_error(
                    io::ErrorKind::PermissionDenied,
                    crate::ErrorCode::ConfirmationMismatch,
                    tr("Die mögliche WebDAV-Teilwirkung wurde nicht ausdrücklich als manuell geprüft bestätigt", "You did not explicitly confirm that you manually checked for possible partial WebDAV changes"),
                ));
            }
            let entry = &mut journal.entries[index];
            entry.state = QueueState::Cancelled;
            entry.progress.phase = "recovery_acknowledged".into();
            entry.attention = None;
            entry.error = Some(format!(
                "{LEGACY_WEBDAV_UNCLEAR_ERROR}{LEGACY_WEBDAV_REVIEWED_SUFFIX}"
            ));
            entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
            entry.recovery_available = false;
            Ok(())
        })
    }

    fn mark_remote_running(&self, operation_id: &str, confirmation: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            let QueueAttention::RemoteRun {
                confirmation: expected,
                ..
            } = entry.attention.as_ref().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr("Remote-Bestätigung fehlt", "Remote confirmation is missing"),
                )
            })?
            else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Queue-Eintrag wartet nicht auf ein Remote-Permit",
                        "The queue entry is not waiting for a remote permit",
                    ),
                ));
            };
            if expected != confirmation {
                return Err(crate::error::coded_error(
                    io::ErrorKind::PermissionDenied,
                    crate::error::ErrorCode::ConfirmationMismatch,
                    tr(
                        "SFTP-Laufphrase stimmt nicht überein",
                        "The SFTP run phrase does not match",
                    ),
                ));
            }
            entry.state = QueueState::Running;
            entry.error = None;
            entry.error_code = None;
            entry.attention = None;
            Ok(())
        })
    }

    /// Eine offene Bestätigungsanfrage ausdrücklich ablehnen. Der Eintrag wird
    /// terminal `Cancelled` und gibt die Reihenfolge für alle nachfolgenden
    /// Operationen wieder frei.
    ///
    /// Ohne diesen Weg führte aus `AwaitingConfirmation` einzig die Zustimmung
    /// heraus: `remove_pending`, `move_pending`, `retry`, `cancel` und `fail`
    /// verlangen alle einen anderen Ausgangszustand, und ein Neustart lässt den
    /// Eintrag unverändert stehen. Wer die neue Plan- oder Konfliktlage also
    /// nicht übernehmen wollte, musste genau die Phrase eintippen, die er
    /// ablehnte — sonst blieb die gesamte Fensterqueue dauerhaft stehen.
    ///
    /// Sicher ist das Verwerfen, weil `AwaitingConfirmation` ausschließlich aus
    /// `Validating` entsteht, also vor `mark_running` und damit vor der ersten
    /// Mutation. Es gibt an dieser Grenze keine offene Datenwirkung einzuordnen.
    /// Die beiden Ausnahmen, die eigenen Zustand außerhalb des Journals halten,
    /// weist die Methode ausdrücklich ab.
    pub fn discard_attention(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            if matches!(entry.attention, Some(QueueAttention::RemoteRun { .. }))
                && !matches!(entry.operation, QueueOperation::LocalSync { .. }) {
                // Die Vorbereitung dieses Laufs lebt als nicht serialisierbarer
                // Backendzustand samt Permit und offenen Verbindungen. Sie muss
                // zuerst dort abgebaut werden; `discard_remote_preparation` stellt
                // den Eintrag danach auf `Pending`, wo er normal entfernbar ist.
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr("Eine wartende Remote-Vorbereitung wird zuerst über discard_remote_preparation abgebaut", "Discard a pending remote preparation with discard_remote_preparation first"),
                ));
            }
            if matches!(entry.operation, QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. })
                && bidirectional_recovery_kind(&entry.operation)
                    != crate::bidirectional::BidirectionalRunRecovery::Absent
            {
                // Dieselbe Grenze wie bei `retry`: Ein offenes Laufjournal kann
                // bereits echte Teilprojektionen binden. Ein stilles `Cancelled`
                // würde den einzigen Hinweis darauf löschen.
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    tr("Der bidirektionale Lauf besitzt einen offenen Recoveryzustand; zuerst fortsetzen oder zurückrollen", "The two-way run has pending recovery. Resume it or roll it back first"),
                ));
            }
            entry.state = QueueState::Cancelled;
            if entry
                .generated_source
                .as_ref()
                .is_some_and(|source| {
                    source.kind == crate::generated_source::GeneratedSourceKind::RemoteEdit
                })
            {
                entry.progress.phase = "remote_edit_closed".into();
            }
            entry.attention = None;
            entry.error = Some(DISCARDED_ATTENTION_ERROR.into());
            entry.error_code = None;
            Ok(())
        })
    }

    pub fn discard_remote_preparation(&self, operation_id: &str) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            if matches!(entry.operation,QueueOperation::BidirectionalForward {..}) {
                return Err(crate::coded_error(io::ErrorKind::PermissionDenied,crate::ErrorCode::ReplanRequired,tr("Forwardvorbereitung besitzt ein eigenes Journal; nur den speziellen Forward-Verwerfweg verwenden", "The forward preparation has its own journal. Use the dedicated forward discard action")));
            }
            if !matches!(entry.attention, Some(QueueAttention::RemoteRun { .. })) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr("Queue-Eintrag besitzt keine Remote-Vorbereitung", "The queue entry has no remote preparation"),
                ));
            }
            entry.state = QueueState::Pending;
            entry.error = None;
            entry.error_code = None;
            entry.attention = None;
            Ok(())
        })
    }

    /// Ausschließlich die frisch im Backend gehaltene lokale Vorschau übernehmen.
    /// Das Journal erhält dadurch keinen Permit; vor Wirkung bleibt die identische
    /// Vorbereitung mit ihren offenen Deskriptoren zwingend erforderlich.
    pub fn approve_local_sync_preparation(
        &self,
        operation_id: &str,
        prepared: &crate::PreparedLocalSyncRun,
    ) -> io::Result<()> {
        prepared.require_queue(self)?;
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            if !matches!(entry.attention, Some(QueueAttention::RemoteRun { .. })) {
                return Err(invalid_transition(entry.state));
            }
            require_local_sync_binding(&entry.operation, prepared, false)?;
            let QueueOperation::LocalSync {
                expected_plan,
                execution_hint,
                ..
            } = &mut entry.operation
            else {
                unreachable!()
            };
            **expected_plan = prepared.preview().plan.clone();
            *execution_hint = prepared.preview().local_execution.clone();
            entry.state = QueueState::Pending;
            entry.attention = None;
            entry.error = None;
            entry.error_code = None;
            Ok(())
        })
    }

    pub fn confirm_content_sync_preparation(
        &self,
        operation_id: &str,
        prepared: &crate::PreparedContentSync,
    ) -> io::Result<()> {
        self.update(operation_id, |entry| {
            require_state(entry, QueueState::AwaitingConfirmation)?;
            if !matches!(entry.attention, Some(QueueAttention::RemoteRun { .. })) {
                return Err(invalid_transition(entry.state));
            }
            require_content_sync_binding(&entry.operation, prepared, false)?;
            let QueueOperation::ContentSync {
                expected_plan,
                binding_digest,
                ..
            } = &mut entry.operation
            else {
                unreachable!()
            };
            **expected_plan = prepared.preview().plan.clone();
            *binding_digest = prepared.preview().digest;
            entry.state = QueueState::Pending;
            entry.attention = None;
            entry.error = None;
            entry.error_code = None;
            Ok(())
        })
    }

    pub fn discard_resumable_copy(
        &self,
        operation_id: &str,
        sandbox: Option<&Path>,
    ) -> io::Result<()> {
        let mut reserved = None;
        self.update(operation_id, |entry| {
            if !matches!(entry.operation, QueueOperation::ResumableCopy { .. }) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Auftrag ist keine fortsetzbare Kopie",
                        "This operation is not a resumable copy",
                    ),
                ));
            }
            if !matches!(
                entry.state,
                QueueState::Pending | QueueState::Interrupted | QueueState::Failed
            ) {
                return Err(invalid_transition(entry.state));
            }
            if entry.error_code == Some(crate::ErrorCode::OutcomeUnclear)
                && entry.progress.phase != "resumable_discard"
            {
                return Err(crate::coded_error(
                    io::ErrorKind::WouldBlock,
                    crate::ErrorCode::OutcomeUnclear,
                    tr(
                        "Vor dem Schließen die mögliche Wirkung am Ziel prüfen.",
                        "Check the destination for possible changes before closing the entry.",
                    ),
                ));
            }
            entry.state = QueueState::Validating;
            entry.progress.phase = "resumable_discard".into();
            entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
            entry.error = None;
            reserved = Some(entry.clone());
            Ok(())
        })?;
        let reserved = reserved.expect("Discard always reserves an operation");
        if let QueueOperation::ResumableCopy {
            plan,
            checkpoint: Some(checkpoint),
        } = &reserved.operation
        {
            if let Err(error) =
                crate::resumable_copy::discard(plan, operation_id, checkpoint, sandbox)
            {
                self.update(operation_id, |entry| {
                    require_state(entry, QueueState::Validating)?;
                    entry.state = QueueState::Failed;
                    entry.error = Some(error.to_string());
                    if crate::error_code(&error) == crate::ErrorCode::OutcomeUnclear {
                        entry.progress.phase = "resumable_outcome_check".into();
                    }
                    for path in crate::error::recovery_paths(&error) {
                        if !entry.temp_recovery_paths.contains(&path) {
                            entry.temp_recovery_paths.push(path);
                        }
                    }
                    Ok(())
                })?;
                return Err(error);
            }
        }
        self.update(operation_id, |entry| {
            if *entry != reserved {
                return Err(crate::real_mode::plan_drift(tr(
                    "Auftrag zum Verwerfen der Teilkopie hat sich geändert",
                    "The operation to discard the partial copy changed",
                )));
            }
            let QueueOperation::ResumableCopy { checkpoint, .. } = &mut entry.operation else {
                unreachable!()
            };
            *checkpoint = None;
            entry.state = QueueState::Cancelled;
            entry.error_code = None;
            entry.progress = Progress {
                phase: "resumable_discarded".into(),
                ..Default::default()
            };
            entry.temp_recovery_paths.clear();
            Ok(())
        })
    }

    pub fn remove_pending(&self, operation_id: &str) -> io::Result<()> {
        self.remove_pending_with_cleanup(operation_id, |entry| {
            self.cleanup_removed_generated_source(entry)
        })
    }

    pub(crate) fn remove_pending_with_cleanup(
        &self,
        operation_id: &str,
        cleanup: impl FnOnce(&QueueEntry) -> io::Result<()>,
    ) -> io::Result<()> {
        let reserved = self.transact(|journal| {
            let index = journal
                .entries
                .iter()
                .position(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag fehlt", "Queue entry is missing"),
                    )
                })?;
            let entry = &mut journal.entries[index];
            if entry.state != QueueState::Pending
                && !(entry.state == QueueState::Failed
                    && entry.progress.phase == "generated_cleanup")
            {
                return Err(invalid_transition(entry.state));
            }
            if matches!(
                entry.operation,
                QueueOperation::ResumableCopy {
                    checkpoint: Some(_),
                    ..
                }
            ) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Teilkopie erst über ihren eigenen Verwerfen-Befehl entfernen",
                        "Use the dedicated discard command before removing the partial copy",
                    ),
                ));
            }
            if entry.generated_source.is_none()
                && !matches!(entry.operation, QueueOperation::ArchiveUpload { .. })
            {
                journal.entries.remove(index);
                return Ok(None);
            }
            // Dauerhafter Entfernungsintent: nicht ausführbar, bis Cleanup und
            // Abschluss getrennt bestätigt sind. Große Datei-I/O hält keinen Journal-Mutex.
            entry.state = QueueState::Validating;
            entry.progress.phase = "generated_cleanup".into();
            entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
            Ok(Some(entry.clone()))
        })?;
        let Some(reserved) = reserved else {
            return Ok(());
        };
        if let Err(error) = cleanup(&reserved) {
            self.update(operation_id, |entry| {
                require_state(entry, QueueState::Validating)?;
                entry.state = QueueState::Failed;
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                entry.error = Some(error.to_string());
                for path in crate::error::recovery_paths(&error) {
                    if !entry.temp_recovery_paths.contains(&path) {
                        entry.temp_recovery_paths.push(path);
                    }
                }
                Ok(())
            })?;
            return Err(error);
        }
        self.transact(|journal| {
            let index = journal
                .entries
                .iter()
                .position(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag fehlt", "Queue entry is missing"),
                    )
                })?;
            if journal.entries[index] != reserved {
                return Err(crate::real_mode::plan_drift(tr(
                    "Entfernungsintent wurde zwischenzeitlich verändert",
                    "The removal intent changed in the meantime",
                )));
            }
            journal.entries.remove(index);
            Ok(())
        })
    }

    /// Nur mit dem nächsten/vorherigen ebenfalls wartenden Eintrag tauschen. So kann
    /// kein laufender, unterbrochener oder bestätigungspflichtiger Eintrag übersprungen werden.
    pub fn move_pending(&self, operation_id: &str, delta: i32) -> io::Result<()> {
        if !matches!(delta, -1 | 1) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Queue-Verschiebung muss -1 oder 1 sein",
                    "Queue movement must be -1 or 1",
                ),
            ));
        }
        self.transact(|journal| {
            let index = journal
                .entries
                .iter()
                .position(|entry| entry.operation_id == operation_id)
                .ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::NotFound,
                        tr("Queue-Eintrag fehlt", "Queue entry is missing"),
                    )
                })?;
            if journal.entries[index].state != QueueState::Pending {
                return Err(invalid_transition(journal.entries[index].state));
            }
            let other = if delta < 0 {
                (0..index)
                    .rev()
                    .take_while(|candidate| {
                        let state = journal.entries[*candidate].state;
                        state == QueueState::Pending || state.is_terminal()
                    })
                    .find(|candidate| journal.entries[*candidate].state == QueueState::Pending)
            } else {
                ((index + 1)..journal.entries.len())
                    .take_while(|candidate| {
                        let state = journal.entries[*candidate].state;
                        state == QueueState::Pending || state.is_terminal()
                    })
                    .find(|candidate| journal.entries[*candidate].state == QueueState::Pending)
            };
            if let Some(other) = other {
                journal.entries.swap(index, other);
            }
            Ok(())
        })
    }

    pub fn set_paused(&self, paused: bool) -> io::Result<()> {
        self.transact(|journal| {
            journal.paused = paused;
            Ok(())
        })
    }

    pub fn set_stop_on_error(&self, stop: bool) -> io::Result<()> {
        self.transact(|journal| {
            journal.stop_on_error = stop;
            Ok(())
        })
    }

    pub fn has_runnable(&self) -> bool {
        let Ok(journal) = self.lock_queue_state(&self.journal) else {
            return false;
        };
        if self.resume_progress.is_poisoned() {
            self.journal_outcome_unclear.store(true, Ordering::Release);
            return false;
        }
        !journal.paused
            && !journal
                .entries
                .iter()
                .any(|entry| matches!(entry.state, QueueState::Validating | QueueState::Running))
            && journal
                .entries
                .iter()
                .find(|entry| !entry.state.is_terminal())
                .is_some_and(|entry| entry.state == QueueState::Pending)
    }

    fn finish(
        &self,
        operation_id: &str,
        state: QueueState,
        progress: Progress,
        error: Option<String>,
    ) -> io::Result<()> {
        self.finish_with_recovery(operation_id, state, progress, error, &[])
    }

    fn finish_with_recovery(
        &self,
        operation_id: &str,
        state: QueueState,
        progress: Progress,
        error: Option<String>,
        recovery_paths: &[String],
    ) -> io::Result<()> {
        self.finish_with_directory_stream_report(
            operation_id,
            state,
            progress,
            error,
            recovery_paths,
            &Default::default(),
            &Default::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn finish_with_directory_stream_report(
        &self,
        operation_id: &str,
        state: QueueState,
        progress: Progress,
        error: Option<String>,
        recovery_paths: &[String],
        report: &crate::directory_streams::DirectoryStreamReport,
        dacl_report: &crate::directory_dacl::DirectoryDaclReport,
    ) -> io::Result<()> {
        let pending_dacl = self.has_pending_directory_dacl(operation_id);
        let pending_file_dacl = self.has_pending_file_dacl(operation_id);
        let pending_created_directory_dacl = self.has_pending_created_directory_dacl(operation_id);
        let created_directory_dacl_report = progress.created_directory_dacl_report.clone();
        let file_dacl_report = progress.file_dacl_report.clone();
        let mut dacl_report = dacl_report.clone();
        dacl_report.merge(&progress.directory_dacl_report);
        let mut report = report.clone();
        report.merge(&progress.directory_stream_report);
        self.update(operation_id, |entry| {
            if matches!(entry.operation, QueueOperation::Bidirectional { .. } | QueueOperation::BidirectionalForward { .. }) {
                // `Completed` und `Cancelled` benötigen den separat gebundenen
                // Core-Beleg. Der allgemeine Datei-/Sync-Abschluss darf weder den
                // Marker löschen noch die nächste Queue-Operation freigeben.
                return Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "Two-way operation {operation_id} cannot be finalized through the general completion path"
                    ) } else { format!(
                        "Bidirektionale Operation {operation_id} darf nicht generisch terminalisiert werden"
                    ) },
                ));
            }
            require_state(entry, QueueState::Running)?;
            entry.directory_stream_report.merge(&report);
            entry.directory_dacl_report.merge(&dacl_report);
            entry.file_dacl_report.merge(&file_dacl_report);
            entry.file_dacl_recovery |= pending_file_dacl || !file_dacl_report.uncertain.is_empty();
            entry.created_directory_dacl_report.merge(&created_directory_dacl_report);
            entry.created_directory_dacl_recovery |= pending_created_directory_dacl || !created_directory_dacl_report.uncertain.is_empty();
            entry.state = if pending_dacl || pending_file_dacl || pending_created_directory_dacl { QueueState::Interrupted } else { state };
            entry.progress = progress;
            entry.error = error;
            entry.error_code = None;
            if pending_created_directory_dacl {entry.progress.phase="interrupted".into();entry.error_code=Some(crate::ErrorCode::OutcomeUnclear);entry.error=Some(tr("Rechte des neu erzeugten Ordners sind noch offen; aktuellen Zustand bewusst prüfen. Keine automatische Wiederholung.", "Permissions on the new folder are unresolved. Check the current state explicitly. There is no automatic retry.").into());}
            if pending_file_dacl {
                entry.progress.phase="interrupted".into(); entry.error_code=Some(crate::ErrorCode::OutcomeUnclear); entry.error=Some(tr("Objektweite Datei-DACL ist noch offen; frischen Rechtezustand bewusst prüfen. Keine automatische Wiederholung.", "The file-wide DACL is unresolved. Check the current permissions explicitly. There is no automatic retry.").into());
            }
            if pending_dacl {
                entry.directory_dacl_recovery = true;
                entry.progress.phase = "interrupted".into();
                entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                entry.error = Some(tr("Der Verzeichnis-DACL-Abschluss blieb offen; aktuellen Rechtezustand vor dem bewussten Abschluss frisch prüfen. Keine automatische Wiederholung.", "Directory DACL completion is unresolved. Check current permissions again before explicitly closing the entry. There is no automatic retry.").into());
            }
            entry.attention = None;
            entry.recovery_available = false;
            entry.bidirectional_completion_recovery = None;
            for path in recovery_paths {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            Ok(())
        }).map_err(|error| crate::error::with_directory_dacl_report(
            crate::error::with_directory_stream_report(error, &report), &dacl_report))?;
        self.checkpoint_file_dacl(operation_id, &[], true)?;
        self.checkpoint_created_directory_dacl(operation_id, &[], true)
    }

    fn update(
        &self,
        operation_id: &str,
        change: impl FnOnce(&mut QueueEntry) -> io::Result<()>,
    ) -> io::Result<()> {
        self.transact(|journal| change(find_mut(journal, operation_id)?))
    }

    /// Erst nach erfolgreichem atomarem Schreiben wird die In-Memory-Sicht ersetzt.
    /// Ein voller Datenträger darf daher keinen nur im RAM sichtbaren Zustand erzeugen.
    fn transact<T>(
        &self,
        change: impl FnOnce(&mut QueueSnapshot) -> io::Result<T>,
    ) -> io::Result<T> {
        self.transact_outcome(change)
            .map_err(TransactFailure::into_io)
    }

    fn transact_outcome<T>(
        &self,
        change: impl FnOnce(&mut QueueSnapshot) -> io::Result<T>,
    ) -> Result<T, TransactFailure> {
        self.transact_outcome_using(change, |path, snapshot| {
            write_snapshot_bound(
                &self._process_lock.root,
                path,
                snapshot,
                AtomicWriteMode::Replace,
            )
        })
    }

    fn transact_using<T>(
        &self,
        change: impl FnOnce(&mut QueueSnapshot) -> io::Result<T>,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<T> {
        self.transact_outcome_using(change, write)
            .map_err(TransactFailure::into_io)
    }

    fn transact_outcome_using<T>(
        &self,
        change: impl FnOnce(&mut QueueSnapshot) -> io::Result<T>,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> Result<T, TransactFailure> {
        self.require_current_config()
            .map_err(TransactFailure::Fatal)?;
        if self.journal_outcome_unclear.load(Ordering::Acquire) {
            return Err(TransactFailure::Fatal(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                tr("Der Queue-Journalstand ist nach einem Schreibfehler unklar; Anwendung neu starten und Recovery prüfen", "The queue journal state is unclear after a write error. Restart the application and check recovery"),
            )));
        }
        let mut current = self
            .lock_queue_state(&self.journal)
            .map_err(TransactFailure::Fatal)?;
        if self.journal_outcome_unclear.load(Ordering::Acquire) {
            return Err(TransactFailure::Fatal(crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                tr("Der Queue-Journalstand ist nach einem Schreibfehler unklar; Anwendung neu starten und Recovery prüfen", "The queue journal state is unclear after a write error. Restart the application and check recovery"),
            )));
        }
        let mut next = current.clone();
        if let Some(record) = self
            .lock_queue_state(&self.resume_progress)
            .map_err(TransactFailure::Fatal)?
            .as_ref()
        {
            record.apply(&mut next);
        }
        next.revision = current.revision.checked_add(1).ok_or_else(|| {
            TransactFailure::Fatal(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Queue-Journalrevision läuft über",
                    "The queue journal revision overflowed",
                ),
            ))
        })?;
        let result = change(&mut next).map_err(TransactFailure::Fatal)?;
        let write_error = match write(&self.path, &next) {
            Ok(()) => {
                self.require_current_config()
                    .map_err(TransactFailure::Fatal)?;
                *current = next;
                return Ok(result);
            }
            Err(error) => error,
        };

        // Ein Fehler des atomaren Writers kann vor dem Rename oder erst beim
        // abschließenden Parent-fsync entstehen. Unter derselben Journal-Sperre
        // lesen wir deshalb exakt den sichtbaren Gesamtstand zurück. `next`
        // benötigt zusätzlich einen erfolgreichen Datei-/Parent-fsync; sonst
        // könnte der Neustart nach Stromausfall den alten Pending-Stand ausführen.
        // Nur `current` beweist eine sicher retrybare
        // Nichtwirkung. Jeder dritte oder unlesbare Stand sperrt weitere Mutationen.
        match read_snapshot_bound(&self._process_lock.root, &self.path) {
            Ok(persisted) if persisted == next => {
                let durable = self.sync_reconciled_snapshot(&next);
                if let Err(sync_error) = durable {
                    self.journal_outcome_unclear.store(true, Ordering::Release);
                    return Err(TransactFailure::Fatal(crate::coded_error(
                        io::ErrorKind::Other,
                        crate::ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!("The queue journal is visible, but was not confirmed durable after the write error: {write_error}; {sync_error}")
                        } else {
                            format!("Queue-Journal ist sichtbar, aber nach dem Schreibfehler nicht dauerhaft bestätigt: {write_error}; {sync_error}")
                        },
                    )));
                }
                *current = next;
                Ok(result)
            }
            Ok(persisted) if persisted == *current => {
                Err(TransactFailure::UnchangedWrite(write_error))
            }
            Ok(_) => {
                self.journal_outcome_unclear.store(true, Ordering::Release);
                Err(TransactFailure::Fatal(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The outcome of the queue write could not be determined after an error: {write_error}"
                    )
                    } else {
                        format!(
                        "Queue-Schreibfehler konnte nicht eindeutig geklärt werden: {write_error}"
                    )
                    },
                )))
            }
            Err(read_error) => {
                self.journal_outcome_unclear.store(true, Ordering::Release);
                Err(TransactFailure::Fatal(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "Writing the queue journal and reading it back both failed: {write_error}; {read_error}"
                    )
                    } else {
                        format!(
                        "Queue-Schreibfehler und anschließender Journal-Readback schlugen fehl: {write_error}; {read_error}"
                    )
                    },
                )))
            }
        }
    }

    fn require_current_config(&self) -> io::Result<()> {
        match self._process_lock.root.is_current() {
            Ok(true) => Ok(()),
            result => {
                self.journal_outcome_unclear.store(true, Ordering::Release);
                let detail = match result {
                    Err(error) => format!(": {error}"),
                    _ => String::new(),
                };
                Err(crate::coded_error(
                    io::ErrorKind::Other,
                    crate::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!("The queue folder is no longer securely bound. No new journal changes were made{detail}")
                    } else {
                        format!("Queueordner ist nicht mehr sicher gebunden; keine neue Journalwirkung{detail}")
                    },
                ))
            }
        }
    }

    fn sync_reconciled_snapshot(&self, expected: &QueueSnapshot) -> io::Result<()> {
        #[cfg(test)]
        if self.fail_reconcile_sync.swap(false, Ordering::SeqCst) {
            return Err(io::Error::other("erzwungener Journal-Durability-Fehler"));
        }
        let parent = &self._process_lock.root;
        if !parent.is_current()? {
            return Err(io::Error::other(tr(
                "Queueordner wurde ausgetauscht",
                "The queue folder was replaced",
            )));
        }
        let name = self.path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Queue-Journal braucht einen Dateinamen",
                    "The queue journal requires a file name",
                ),
            )
        })?;
        #[cfg(not(windows))]
        let path = parent.path().join(name);
        #[cfg(windows)]
        let file = parent.open_child_rdwr_nofollow(name)?;
        #[cfg(not(windows))]
        let file = crate::local_fs::open_read_beneath(parent, &path)?;
        let metadata = file.metadata()?;
        if !metadata.is_file()
            || read_snapshot_from_reader(&file, metadata.len(), MAX_JOURNAL_BYTES)? != *expected
        {
            return Err(io::Error::other(tr(
                "Journal änderte sich vor der Dauerhaftigkeitsprüfung",
                "The journal changed before the durability check",
            )));
        }
        file.sync_all()?;
        crate::local_fs::accept_windows_dir_sync_gap(crate::local_fs::sync_dir_beneath(
            parent,
            parent.path(),
        ))?;
        if !parent.is_current()? || read_snapshot_bound(parent, &self.path)? != *expected {
            return Err(io::Error::other(tr(
                "Journal änderte sich während der Dauerhaftigkeitsprüfung",
                "The journal changed during the durability check",
            )));
        }
        Ok(())
    }
}

pub(crate) fn require_content_sync_binding(
    operation: &QueueOperation,
    prepared: &crate::PreparedContentSync,
    check_plan: bool,
) -> io::Result<()> {
    let QueueOperation::ContentSync {
        source,
        target,
        options,
        expected_plan,
        binding_digest,
        skip_local_backup,
    } = operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Kein Inhaltssync-Auftrag",
                "This is not a content sync operation",
            ),
        ));
    };
    let preview = prepared.preview();
    if !prepared.matches_queue_endpoints(source, target)
        || source.root() != preview.source_root
        || target.root() != preview.target_root
        || options != &preview.options
        || *skip_local_backup != preview.skip_local_backup
        || (check_plan
            && (expected_plan.as_ref() != &preview.plan || binding_digest != &preview.digest))
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Inhaltssync-Queueauftrag und gehaltene Vorschau stimmen nicht überein",
            "The queued content sync operation does not match the held preview",
        )));
    }
    Ok(())
}

pub fn prepare_content_sync_queue_entry(
    queue: &OperationQueue,
    entry: &QueueEntry,
    secrets: Arc<dyn SecretResolver>,
    cancel: &Cancel,
) -> io::Result<crate::PreparedContentSync> {
    validate_operation(&entry.operation)?;
    let QueueOperation::ContentSync {
        source,
        target,
        options,
        skip_local_backup,
        ..
    } = &entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Kein Inhaltssync-Auftrag",
                "This is not a content sync operation",
            ),
        ));
    };
    let source_endpoint = source.connect(secrets.clone())?;
    let target_endpoint = target.connect(secrets)?;
    let (source_endpoint, target_endpoint, _) = bind_connected_queue_endpoints(
        source_endpoint,
        target_endpoint,
        source.shares_connection_definition(target),
        Path::new(target.root()),
    )?;
    let source_endpoint = source_endpoint.with_queue_owner_with_cancel(
        queue,
        Some(&entry.operation_id),
        &[],
        Some(cancel),
    )?;
    let target_endpoint = target_endpoint.with_queue_owner_with_cancel(
        queue,
        Some(&entry.operation_id),
        &[],
        Some(cancel),
    )?;
    let prepared = crate::content_sync::prepare_content_sync_owned(
        source_endpoint,
        target_endpoint,
        options.clone(),
        cancel,
        Some(crate::remote_real_mode::InteractiveFileOwner {
            staging: crate::local_staging::StagingOwner {
                queue: queue.path.clone(),
                operation: entry.operation_id.clone(),
            },
            profiles: entry.profile_bindings.clone(),
        }),
        *skip_local_backup,
    )?;
    queue.require_confirmation(
        &entry.operation_id,
        QueueAttention::RemoteRun {
            reason: tr(
                "Inhaltssync wurde frisch geprüft; die konkrete Wirkung erneut bestätigen",
                "Content sync was checked again. Confirm the specific effects again",
            )
            .into(),
            confirmation: blake3::Hash::from_bytes(prepared.preview().digest)
                .to_hex()
                .to_string(),
        },
    )?;
    Ok(prepared)
}

pub fn bind_prepared_content_sync_queue_entry(
    queue: &OperationQueue,
    entry: &QueueEntry,
    prepared: crate::PreparedContentSync,
    cancel: &Cancel,
) -> io::Result<crate::PreparedContentSync> {
    let current = queue
        .snapshot()
        .entries
        .into_iter()
        .find(|current| current.operation_id == entry.operation_id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr(
                    "Inhaltssync-Queueeintrag fehlt",
                    "The content sync queue entry is missing",
                ),
            )
        })?;
    if current.state != QueueState::Validating
        || current.operation != entry.operation
        || current.profile_bindings != entry.profile_bindings
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Inhaltssync-Queueeintrag änderte sich vor der Bindung",
            "The content sync queue entry changed before binding",
        )));
    }
    require_content_sync_binding(&entry.operation, &prepared, true)?;
    prepared.with_queue_owner(queue, &entry.operation_id, &entry.profile_bindings, cancel)
}

pub fn execute_prepared_content_sync_queue_entry(
    queue: &OperationQueue,
    entry: &QueueEntry,
    prepared: crate::PreparedContentSync,
    effects_confirmed: bool,
    audit_path: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    execute_prepared_content_sync_queue_entry_with_removal_phrase(
        queue,
        entry,
        prepared,
        effects_confirmed,
        None,
        audit_path,
        cancel,
        on_progress,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn execute_prepared_content_sync_queue_entry_with_removal_phrase(
    queue: &OperationQueue,
    entry: &QueueEntry,
    prepared: crate::PreparedContentSync,
    effects_confirmed: bool,
    removal_phrase: Option<&str>,
    audit_path: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    require_content_sync_binding(&entry.operation, &prepared, true)?;
    let context = ProviderAuditContext {
        source_provider: Some(prepared.preview().source_provider),
        target_provider: prepared.preview().target_provider,
        execution_class: ProviderAuditExecutionClass::BestEffort,
        source_removal_best_effort_expected: false,
        target_copy_new_best_effort_expected: true,
        target_replace_best_effort_expected: prepared.preview().irreversible_replacements > 0,
        source_removal_best_effort_actual: None,
        target_copy_new_best_effort_actual: None,
        target_replace_best_effort_actual: None,
    };
    let prepared =
        prepared.with_queue_owner(queue, &entry.operation_id, &entry.profile_bindings, cancel)?;
    let digest = prepared.preview().digest;
    let preview = prepared.preview().clone();
    let run =
        prepared.confirm_effects_with_removal_phrase(digest, effects_confirmed, removal_phrase)?;
    queue.mark_running(&entry.operation_id)?;
    queue.append_file_audit(
        &entry.operation_id,
        "content_sync",
        "started",
        &Progress::default(),
        &context,
        None,
    )?;
    if let Err(error) = crate::content_sync::append_audit(
        audit_path,
        &entry.operation_id,
        "started",
        &preview,
        &Progress::default(),
        None,
        None,
        0,
    ) {
        if let Err(journal_error) =
            queue.fail_coded(&entry.operation_id, Progress::default(), &error)
        {
            return Err(failed_queue_error_commit(
                &error,
                &journal_error,
                tr(
                    "Inhaltssync-Auditstartfehler",
                    "error starting the content sync audit",
                ),
            ));
        }
        return Err(error);
    }
    let mut progress = QueueProgress::new(queue, &entry.operation_id, cancel, on_progress);
    let mut known_deleted = 0u64;
    let result = run.execute(cancel, &mut |value| {
        if matches!(value.phase.as_str(), "delete" | "quarantine") {
            known_deleted = known_deleted.max(value.files_done);
        }
        progress.report(value);
    });
    let (mut latest, persistence_error) = progress.finish();
    if let Some(error) = persistence_error {
        let failure = possible_mutation_progress_error(error, &result);
        let mut failure = match &result {
            Ok(stats) => with_sync_outcome(failure, stats),
            Err(_) => failure,
        };
        if let Err(journal_error) = queue.fail_coded(
            &entry.operation_id,
            failed_progress(latest.clone()),
            &failure,
        ) {
            failure = failed_queue_error_commit(
                &failure,
                &journal_error,
                tr(
                    "terminale Inhaltssync-Fehlercommit",
                    "final content sync failure commit",
                ),
            );
        }
        // Auch nach fehlgeschlagenem Fortschrittscommit müssen die bekannten
        // Teilwirkungen auditierbar bleiben. Beide unabhängigen Audits werden
        // versucht; kein Auditfehler verdrängt den ursprünglichen Ausgang.
        let paths = crate::error::recovery_paths(&failure);
        if let Err(audit_error) = queue.append_file_audit_with_temp_paths(
            &entry.operation_id,
            "content_sync",
            "failed",
            &latest,
            &context,
            FileAuditRecovery {
                provider: None,
                temp_paths: &paths,
                retained_backups: &[],
            },
        ) {
            failure = failed_queue_error_commit(
                &failure,
                &audit_error,
                tr("Abschluss des Queue-Audits", "queue audit completion"),
            );
        }
        if let Err(audit_error) = crate::content_sync::append_audit(
            audit_path,
            &entry.operation_id,
            "failed",
            &preview,
            &latest,
            None,
            Some(&failure),
            known_deleted,
        ) {
            failure = failed_queue_error_commit(
                &failure,
                &audit_error,
                tr(
                    "Abschluss des Inhaltssync-Audits",
                    "content sync audit completion",
                ),
            );
        }
        return Err(failure);
    }
    match result {
        Ok(stats) => {
            latest.phase = if stats.cancelled { "cancelled" } else { "done" }.into();
            queue
                .finish_with_directory_stream_report(
                    &entry.operation_id,
                    if stats.cancelled {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    },
                    latest.clone(),
                    None,
                    &stats.temp_recovery_paths,
                    &stats.directory_stream_report,
                    &stats.directory_dacl_report,
                )
                .map_err(|error| with_sync_outcome(error, &stats))?;
            let context = ProviderAuditContext {
                target_copy_new_best_effort_actual: Some(stats.files_copied > 0),
                target_replace_best_effort_actual: Some(stats.irreversible_replacements > 0),
                ..context
            };
            queue
                .append_file_audit_with_temp_paths(
                    &entry.operation_id,
                    "content_sync",
                    if stats.cancelled {
                        "cancelled"
                    } else {
                        "completed"
                    },
                    &latest,
                    &context,
                    FileAuditRecovery {
                        provider: None,
                        temp_paths: &stats.temp_recovery_paths,
                        retained_backups: &[],
                    },
                )
                .map_err(|error| with_sync_outcome(error, &stats))?;
            crate::content_sync::append_audit(
                audit_path,
                &entry.operation_id,
                if stats.cancelled {
                    "cancelled"
                } else {
                    "completed"
                },
                &preview,
                &latest,
                Some(&stats),
                None,
                stats.files_deleted,
            )
            .map_err(|error| with_sync_outcome(error, &stats))?;
            Ok(QueueExecutionResult::Sync(stats))
        }
        Err(error) => {
            if let Err(journal_error) =
                queue.fail_coded(&entry.operation_id, failed_progress(latest.clone()), &error)
            {
                return Err(failed_queue_error_commit(
                    &error,
                    &journal_error,
                    tr(
                        "terminale Inhaltssync-Fehlercommit",
                        "final content sync failure commit",
                    ),
                ));
            }
            if let Err(audit_error) = queue.append_file_audit(
                &entry.operation_id,
                "content_sync",
                "failed",
                &latest,
                &context,
                None,
            ) {
                return Err(crate::error::with_recovery_context(
                    error,
                    &[&audit_error],
                    &[],
                ));
            }
            if let Err(audit_error) = crate::content_sync::append_audit(
                audit_path,
                &entry.operation_id,
                "failed",
                &preview,
                &latest,
                None,
                Some(&error),
                known_deleted,
            ) {
                return Err(crate::error::with_recovery_context(
                    error,
                    &[&audit_error],
                    &[],
                ));
            }
            Err(error)
        }
    }
}

fn require_local_sync_binding(
    operation: &QueueOperation,
    prepared: &crate::PreparedLocalSyncRun,
    check_plan: bool,
) -> io::Result<()> {
    let QueueOperation::LocalSync {
        source,
        target,
        options,
        expected_plan,
        ..
    } = operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Kein normaler lokaler Sync-Auftrag",
                "This is not a standard local sync operation",
            ),
        ));
    };
    let preview = prepared.preview();
    let (crate::RootIdentity::Local(source_identity), crate::RootIdentity::Local(target_identity)) =
        (&preview.source_identity, &preview.target_identity)
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Lokale Rootbindung fehlt",
                "The local root binding is missing",
            ),
        ));
    };
    if Path::new(source) != Path::new(&source_identity.display_path)
        || Path::new(target) != Path::new(&target_identity.display_path)
        || options != &preview.options
        || (check_plan && expected_plan.as_ref() != &preview.plan)
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Lokaler Queue-Auftrag und gehaltene Vorschau stimmen nicht überein",
            "The queued local operation does not match the held preview",
        )));
    }
    Ok(())
}

pub fn prepare_local_sync_queue_entry(
    queue: &OperationQueue,
    entry: &QueueEntry,
    current_sandbox: Option<&Path>,
) -> io::Result<crate::PreparedLocalSyncRun> {
    validate_operation(&entry.operation)?;
    let QueueOperation::LocalSync {
        source,
        target,
        options,
        sandbox,
        ..
    } = &entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Kein lokaler Sync-Auftrag",
                "This is not a local sync operation",
            ),
        ));
    };
    if sandbox.as_deref().map(Path::new) != current_sandbox {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Der markierte Testbereich änderte sich; Auftrag neu vorbereiten",
                "The marked test area changed. Prepare the operation again",
            ),
        ));
    }
    let (source, target) = validate_local_sync_roots(Path::new(source), Path::new(target))?;
    if let Some(root) = current_sandbox {
        let vfs = LocalVfs::rooted(root)?;
        Safety::test_sandbox(root.to_owned(), &vfs)?;
        require_sandbox_child(root, &source, tr("Quelle", "Source"))?;
        require_sandbox_child(root, &target, tr("Ziel", "Destination"))?;
    }
    let prepared = crate::prepare_local_sync_run_for_queue(
        queue,
        &source,
        &target,
        options.clone(),
        current_sandbox,
    )?;
    queue.require_confirmation(&entry.operation_id, QueueAttention::RemoteRun {
        reason: tr("Lokaler Sync wurde frisch geprüft; Queue öffnen und die sichtbare Wirkung bestätigen", "Local sync was checked again. Open the queue and confirm the effects shown").into(),
        confirmation: prepared.preview().confirmation_phrase.clone(),
    })?;
    Ok(prepared)
}

pub fn execute_prepared_local_sync_queue_entry(
    queue: &OperationQueue,
    entry: &QueueEntry,
    prepared: crate::PreparedLocalSyncRun,
    replacements_confirmed: bool,
    audit_path: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    prepared.require_queue(queue)?;
    require_local_sync_binding(&entry.operation, &prepared, true)?;
    let run = prepared
        .confirm(replacements_confirmed)?
        .with_queue_staging_owner(queue, &entry.operation_id)?;
    queue.mark_running(&entry.operation_id)?;
    let mut queue_progress = QueueProgress::new(queue, &entry.operation_id, cancel, on_progress);
    let result = run.execute_with_audit_detailed(audit_path, cancel, &mut |progress| {
        queue_progress.report(progress);
    });
    let (mut latest, persistence_error) = queue_progress.finish();
    let result = result.and_then(|success| {
        success.validate_staging_completion().map_err(|error| {
            crate::error::with_recovery_paths(error, &success.stats().temp_recovery_paths)
        })?;
        Ok(success)
    });
    if let Some(error) = persistence_error {
        let failure = possible_mutation_progress_error(error, &result);
        let failure = match &result {
            Ok(success) => {
                crate::error::with_recovery_paths(failure, &success.stats().temp_recovery_paths)
            }
            Err(_) => failure,
        };
        if let Err(journal_error) =
            queue.fail_coded(&entry.operation_id, failed_progress(latest), &failure)
        {
            return Err(failed_queue_error_commit(
                &failure,
                &journal_error,
                tr(
                    "terminale lokale Sync-Fehlercommit",
                    "final local sync failure commit",
                ),
            ));
        }
        return Err(failure);
    }
    match result {
        Ok(success) => {
            latest.phase = if success.stats().cancelled {
                "cancelled"
            } else {
                "done"
            }
            .into();
            queue
                .finish_with_recovery(
                    &entry.operation_id,
                    if success.stats().cancelled {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    },
                    latest,
                    None,
                    &success.stats().temp_recovery_paths,
                )
                .map_err(|error| {
                    crate::error::with_recovery_paths(error, &success.stats().temp_recovery_paths)
                })?;
            let recovery_paths = success.stats().temp_recovery_paths.clone();
            Ok(QueueExecutionResult::Sync(
                success
                    .append_completion_audit()
                    .map_err(|error| crate::error::with_recovery_paths(error, &recovery_paths))?,
            ))
        }
        Err(error) => {
            if let Err(journal_error) =
                queue.fail_coded(&entry.operation_id, failed_progress(latest), &error)
            {
                return Err(failed_queue_error_commit(
                    &error,
                    &journal_error,
                    tr(
                        "terminale lokale Sync-Fehlercommit",
                        "final local sync failure commit",
                    ),
                ));
            }
            Err(error)
        }
    }
}

/// Nur Verbindungsfehler dürfen die Zugangsdaten-Rückfrage erzeugen. Fehler
/// der anschließenden Root-/Planvorbereitung bleiben unverändert erhalten.
fn prepare_protocol_queue_run<V>(
    queue: &OperationQueue,
    operation_id: String,
    expected_plan: &SyncPlan,
    provider_label: &str,
    connect: impl FnOnce() -> io::Result<V>,
    prepare: impl FnOnce(Arc<V>) -> io::Result<PreparedSftpRealRun>,
) -> io::Result<SftpQueuePreparation> {
    let vfs = match connect() {
        Ok(vfs) => Arc::new(vfs),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            let reason = if is_en() {
                format!("{provider_label} credentials are unavailable or were rejected")
            } else {
                format!("{provider_label}-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt")
            };
            queue.require_confirmation(
                &operation_id,
                QueueAttention::Manual {
                    reason: reason.clone(),
                    confirmation: format!("SECRET {}", short_id(&operation_id)),
                },
            )?;
            return Ok(SftpQueuePreparation::AwaitingConfirmation { reason });
        }
        Err(error) => return Err(error),
    };
    let prepared = prepare(vfs)?;
    finish_remote_queue_preparation(queue, operation_id, expected_plan, provider_label, prepared)
}

fn finish_remote_queue_preparation(
    queue: &OperationQueue,
    operation_id: String,
    expected_plan: &SyncPlan,
    provider_label: &str,
    prepared: PreparedSftpRealRun,
) -> io::Result<SftpQueuePreparation> {
    if prepared.preview().plan != *expected_plan {
        let current_plan = prepared.preview().plan.clone();
        let reason = if is_en() {
            format!(
                "The {provider_label} source or destination changed after the operation was queued"
            )
        } else {
            format!("{provider_label}-Quelle oder -Ziel änderte sich seit dem Enqueue")
        };
        queue.require_confirmation(
            &operation_id,
            QueueAttention::PlanChanged {
                reason: reason.clone(),
                confirmation: format!(
                    "PLAN {} {} {} {}",
                    short_id(&operation_id),
                    current_plan.copy_count,
                    current_plan.update_count,
                    current_plan.delete_count
                ),
                current_plan: Box::new(current_plan),
            },
        )?;
        return Ok(SftpQueuePreparation::AwaitingConfirmation { reason });
    }
    queue.require_confirmation(
        &operation_id,
        QueueAttention::RemoteRun {
            reason: if is_en() { format!(
                "The {provider_label} run was checked again: {} new files, {} replacements, {} metadata changes, and {} quarantine entries. {}",
                prepared.preview().impact.new_files, prepared.preview().impact.replacements,
                prepared.preview().impact.metadata_changes, prepared.preview().impact.quarantine_entries,
                prepared.preview().scope_warnings.join(" ")
            ) } else { format!(
                "{provider_label}-Lauf ist frisch geprüft: {} neue Dateien, {} Ersetzungen, {} Metadatenänderungen und {} Quarantäne-Einträge. {}",
                prepared.preview().impact.new_files, prepared.preview().impact.replacements,
                prepared.preview().impact.metadata_changes, prepared.preview().impact.quarantine_entries,
                prepared.preview().scope_warnings.join(" ")
            ) },
            confirmation: prepared.preview().confirmation_phrase.clone(),
        },
    )?;
    Ok(SftpQueuePreparation::Ready(Box::new(
        PreparedSftpQueueRun {
            operation_id,
            prepared,
        },
    )))
}

/// Einen geclaimten SFTP-Eintrag frisch verbinden, vollständig vorbereiten und bis
/// zur Wirkungsbestätigung im Backend-RAM halten.
pub fn prepare_sftp_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<SftpQueuePreparation> {
    // Ein Journal kann aus einer älteren oder fremden Prozessinstanz stammen.
    // Seine rein syntaktischen Optionen müssen erneut scheitern, bevor Secrets
    // gelesen oder eine Verbindung geöffnet wird.
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::SftpSync {
        direction,
        connection,
        local_root,
        remote_root,
        options,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Remote-Executor erhielt keinen SFTP-Eintrag",
                "The remote executor received an entry for a provider other than SFTP",
            ),
        ));
    };
    prepare_protocol_queue_run(
        queue,
        operation_id.clone(),
        &expected_plan,
        "SFTP",
        || SftpVfs::connect(*connection, secrets),
        |vfs| {
            let local = ProviderEndpoint::local(Path::new(&local_root))?;
            let remote = ProviderEndpoint::sftp(vfs, Path::new(&remote_root))?;
            let (source, target) = match direction {
                SftpQueueDirection::Upload => (local, remote),
                SftpQueueDirection::Download => (remote, local),
            };
            crate::remote_real_mode::prepare_provider_transfer_owned(
                queue,
                Some(&operation_id),
                source,
                target,
                options,
            )
        },
    )
}

/// Generischer Provider-Queue-Gegenlauf. Das Journal enthält beide öffentlichen
/// Endpunktbindungen; Secrets, Sitzungen, Handles und Permit bleiben ausschließlich
/// im frisch erzeugten RAM-Objekt.
pub fn prepare_provider_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<SftpQueuePreparation> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::ProviderSync {
        source,
        target,
        options,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Provider-Executor erhielt keinen ProviderSync-Eintrag",
                "The provider executor did not receive a ProviderSync entry",
            ),
        ));
    };
    let shares_connection_definition = source.shares_connection_definition(&target);
    let credential_reason = tr(
        "Provider-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt",
        "Provider credentials are unavailable or were rejected",
    )
    .to_string();
    let Some(source_endpoint) = connect_queue_endpoint_with_credential_attention(
        queue,
        &operation_id,
        &source,
        secrets.clone(),
    )?
    else {
        return Ok(SftpQueuePreparation::AwaitingConfirmation {
            reason: credential_reason,
        });
    };
    let Some(independently_connected_target) =
        connect_queue_endpoint_with_credential_attention(queue, &operation_id, &target, secrets)?
    else {
        return Ok(SftpQueuePreparation::AwaitingConfirmation {
            reason: credential_reason,
        });
    };
    // Erst die beiden `connect`-Aufrufe dürfen eine Credential-Attention erzeugen.
    // Namespace- und Rootfehler stammen bereits aus lebenden Sitzungen und müssen
    // ihren ursprünglichen ErrorKind behalten, statt in eine SECRET-Schleife zu gehen.
    let (source, target, _) = bind_connected_queue_endpoints(
        source_endpoint,
        independently_connected_target,
        shares_connection_definition,
        Path::new(target.root()),
    )?;
    let source = source.with_queue_owner(queue, Some(&operation_id), &[])?;
    let target = target.with_queue_owner(queue, Some(&operation_id), &[])?;
    let prepared = crate::remote_real_mode::prepare_provider_transfer_owned(
        queue,
        Some(&operation_id),
        source,
        target,
        options,
    )?;
    finish_remote_queue_preparation(queue, operation_id, &expected_plan, "Provider", prepared)
}

/// FTPS-Queue-Gegenstück: Das Journal hält nur Pin, Root und Schlüsselbundreferenz;
/// TLS-Sitzung und Einmal-Permit entstehen bei jedem Claim neu im RAM.
pub fn prepare_ftps_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<SftpQueuePreparation> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::FtpsSync {
        direction,
        connection,
        local_root,
        remote_root,
        options,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Remote-Executor erhielt keinen FTPS-Eintrag",
                "The remote executor received an entry for a provider other than FTPS",
            ),
        ));
    };
    prepare_protocol_queue_run(
        queue,
        operation_id.clone(),
        &expected_plan,
        "FTPS",
        || {
            FtpsVfs::connect(*connection, secrets)?.for_queue_operation(
                queue,
                Some(&operation_id),
                Path::new(&remote_root),
                &[],
            )
        },
        |vfs| {
            let local = ProviderEndpoint::local(Path::new(&local_root))?;
            let remote = ProviderEndpoint::ftps(vfs, Path::new(&remote_root))?;
            let (source, target) = match direction {
                SftpQueueDirection::Upload => (local, remote),
                SftpQueueDirection::Download => (remote, local),
            };
            crate::remote_real_mode::prepare_provider_transfer_owned(
                queue,
                Some(&operation_id),
                source,
                target,
                options,
            )
        },
    )
}

/// WebDAV-Queue-Gegenstück. Das Journal enthält nur HTTPS-Origin, Zertifikatspin,
/// Collection-Root und Schlüsselbundreferenz; Passwort und TLS-Sitzung bleiben im RAM.
pub fn prepare_webdav_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<SftpQueuePreparation> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::WebDavSync {
        direction,
        connection,
        local_root,
        remote_root,
        options,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Remote-Executor erhielt keinen WebDAV-Eintrag",
                "The remote executor received an entry for a provider other than WebDAV",
            ),
        ));
    };
    prepare_protocol_queue_run(
        queue,
        operation_id.clone(),
        &expected_plan,
        "WebDAV",
        || WebDavVfs::connect(*connection, secrets),
        |vfs| {
            let local = ProviderEndpoint::local(Path::new(&local_root))?;
            let remote = ProviderEndpoint::webdav(vfs, Path::new(&remote_root))?;
            let (source, target) = match direction {
                SftpQueueDirection::Upload => (local, remote),
                SftpQueueDirection::Download => (remote, local),
            };
            crate::remote_real_mode::prepare_provider_transfer_owned(
                queue,
                Some(&operation_id),
                source,
                target,
                options,
            )
        },
    )
}

/// SMB-Queue-Gegenstück. Journalisiert werden nur Server-/Freigabeparameter und
/// Schlüsselbundreferenz; Passwort, Sitzung, Tree-ID und Permit bleiben im RAM.
pub fn prepare_smb_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<SftpQueuePreparation> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::SmbSync {
        direction,
        connection,
        local_root,
        remote_root,
        options,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Remote-Executor erhielt keinen SMB-Eintrag",
                "The remote executor received an entry for a provider other than SMB",
            ),
        ));
    };
    prepare_protocol_queue_run(
        queue,
        operation_id.clone(),
        &expected_plan,
        "SMB",
        || SmbVfs::connect(*connection, secrets),
        |vfs| {
            let local = ProviderEndpoint::local(Path::new(&local_root))?;
            let remote = ProviderEndpoint::smb(vfs, Path::new(&remote_root))?;
            let (source, target) = match direction {
                SftpQueueDirection::Upload => (local, remote),
                SftpQueueDirection::Download => (remote, local),
            };
            crate::remote_real_mode::prepare_provider_transfer_owned(
                queue,
                Some(&operation_id),
                source,
                target,
                options,
            )
        },
    )
}

/// Eine im RAM gehaltene Remote-Vorbereitung ausführen. `Running` wird dauerhaft
/// geschrieben, nachdem Wirkung und frischer Driftcheck bestätigt wurden,
/// aber noch vor der ersten Nutzerdatenmutation.
pub fn execute_prepared_sftp_queue_entry_effects(
    queue: &OperationQueue,
    prepared: PreparedSftpQueueRun,
    effects_confirmed: bool,
    audit_path: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    if !effects_confirmed {
        return Err(crate::real_mode::confirmation_mismatch(tr(
            "Die angezeigte Sync-Wirkung wurde nicht bestätigt",
            "The sync effects shown were not confirmed",
        )));
    }
    let confirmation = prepared.preview().confirmation_phrase.clone();
    execute_prepared_sftp_queue_entry(
        queue,
        prepared,
        &confirmation,
        true,
        audit_path,
        cancel,
        on_progress,
    )
}

pub fn execute_prepared_sftp_queue_entry(
    queue: &OperationQueue,
    prepared: PreparedSftpQueueRun,
    confirmation: &str,
    backup_confirmed: bool,
    audit_path: &Path,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    let operation_id = prepared.operation_id;
    let run = prepared.prepared.confirm(confirmation, backup_confirmed)?;
    queue.mark_remote_running(&operation_id, confirmation)?;
    let mut queue_progress = QueueProgress::new(queue, &operation_id, cancel, on_progress);
    let result = run.execute_with_audit_detailed(audit_path, cancel, &mut |progress| {
        queue_progress.report(progress);
    });
    let (mut latest, persistence_error) = queue_progress.finish();
    let result = result.and_then(|success| {
        success.validate_staging_completion().map_err(|error| {
            crate::error::with_recovery_paths(error, &success.stats().temp_recovery_paths)
        })?;
        Ok(success)
    });
    if let Some(persistence_error) = persistence_error {
        let failure = possible_mutation_progress_error(persistence_error, &result);
        let failure = match &result {
            Ok(success) => {
                crate::error::with_recovery_paths(failure, &success.stats().temp_recovery_paths)
            }
            Err(_) => failure,
        };
        if let Err(journal_error) =
            queue.fail_coded(&operation_id, failed_progress(latest), &failure)
        {
            return Err(failed_queue_error_commit(
                &failure,
                &journal_error,
                tr("terminale Queue-Fehlercommit", "final queue failure commit"),
            ));
        }
        return Err(failure);
    }
    match result {
        Ok(success) => {
            let cancelled = success.stats().cancelled;
            latest.phase = if cancelled { "cancelled" } else { "done" }.into();
            queue
                .finish_with_recovery(
                    &operation_id,
                    if cancelled {
                        QueueState::Cancelled
                    } else {
                        QueueState::Completed
                    },
                    latest,
                    None,
                    &success.stats().temp_recovery_paths,
                )
                .map_err(|error| {
                    crate::error::with_recovery_paths(error, &success.stats().temp_recovery_paths)
                })?;
            // Erst der terminale Queuecommit macht den vollständig ausgeführten Lauf
            // nicht mehr wiederholbar. Der Abschlussaudit folgt deshalb bewusst
            // danach und darf bei einem Absturz höchstens fehlen, nie voreilen.
            let stats = success.append_completion_audit()?;
            Ok(QueueExecutionResult::Sync(stats))
        }
        Err(error) => {
            if let Err(journal_error) =
                queue.fail_coded(&operation_id, failed_progress(latest), &error)
            {
                return Err(failed_queue_error_commit(
                    &error,
                    &journal_error,
                    tr("terminale Queue-Fehlercommit", "final queue failure commit"),
                ));
            }
            Err(error)
        }
    }
}

/// Einen bidirektionalen Queue-Eintrag aus seinen geheimnisfreien Entscheidungen
/// frisch scannen. Das gespeicherte Journal autorisiert nichts: Erst identische
/// Baseline-/Plan-Digests führen zu einer RAM-gehaltenen Einmal-Vorbereitung.
fn prepare_strict_queue_operation(
    queue: &OperationQueue,
    operation_id: &str,
    operation: &QueueOperation,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<PreparedLocalBidirectionalRun> {
    let QueueOperation::Bidirectional {
        pair_id,
        pair_name,
        left,
        right,
        baseline_path,
        resolutions,
        ..
    } = operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Bidirektionaler Executor erhielt keinen passenden Queue-Eintrag",
                "The two-way executor did not receive a matching queue entry",
            ),
        ));
    };
    if matches!(left.as_ref(), BidirectionalQueueEndpoint::Local { .. })
        && matches!(right.as_ref(), BidirectionalQueueEndpoint::Local { .. })
    {
        crate::bidirectional::prepare_local_bidirectional_with_decisions_bound_for_queue_operation(
            queue,
            operation_id,
            *pair_id,
            pair_name,
            Path::new(left.root()),
            Path::new(right.root()),
            Path::new(baseline_path),
            resolutions,
            None,
        )
    } else {
        let left_endpoint = left.connect(secrets.clone())?;
        let right_endpoint = right.connect(secrets)?;
        crate::bidirectional::prepare_provider_bidirectional_with_decisions_bound_for_queue_operation(
            queue, operation_id, *pair_id, pair_name, left_endpoint, right_endpoint,
            Path::new(baseline_path), resolutions, None)
    }
}

/// Ersetzt eine direkte Erstvorschau erst nach ihrem bewiesenen Queueclaim durch
/// eine frische Vorbereitung. Alle Unterprojektionen erhalten dabei bereits vor
/// ihren Proben den tatsächlichen Queueowner; ein äußeres Rebind genügt nicht.
pub fn reprepare_direct_bidirectional_queue_run(
    queue: &OperationQueue,
    operation_id: &str,
    secrets: Arc<dyn SecretResolver>,
    prepared: PreparedLocalBidirectionalRun,
) -> io::Result<PreparedLocalBidirectionalRun> {
    let snapshot = queue.snapshot();
    let entry = snapshot
        .entries
        .iter()
        .find(|entry| entry.operation_id == operation_id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr(
                    "Direkter bidirektionaler Queueclaim fehlt",
                    "The direct two-way queue claim is missing",
                ),
            )
        })?;
    let QueueOperation::Bidirectional {
        pair_id,
        left,
        right,
        baseline_path,
        expected_baseline_digest,
        expected_plan_digest,
        ..
    } = &entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Queueclaim gehört nicht zur strikten bidirektionalen Klasse",
                "The queue claim is outside the strict two-way class",
            ),
        ));
    };
    let plan = &prepared.preview().plan;
    if prepared.staging_queue() != queue.path
        || entry.state != QueueState::Validating
        || *pair_id != plan.pair_id
        || *expected_baseline_digest != plan.baseline_digest
        || *expected_plan_digest != plan.plan_digest
        || Path::new(baseline_path) != prepared.baseline_path()
        || !prepared.matches_queue_roots(Path::new(left.root()), Path::new(right.root()))
    {
        return Err(crate::real_mode::plan_drift(tr(
            "Direkter Queueclaim gehört nicht zur gehaltenen bidirektionalen Vorschau",
            "The direct queue claim does not belong to the held two-way preview",
        )));
    }
    queue.ftps_owner(Some(operation_id))?;
    let deadline = prepared.confirmation_deadline()?;
    prepared.finish_enqueue_transition()?;
    drop(prepared);
    let mut fresh = prepare_strict_queue_operation(queue, operation_id, &entry.operation, secrets)?;
    fresh.limit_confirmation_deadline(deadline)?;
    if fresh.preview().plan.baseline_digest != *expected_baseline_digest
        || fresh.preview().plan.plan_digest != *expected_plan_digest
    {
        fresh.discard()?;
        return Err(crate::real_mode::plan_drift(tr("Bidirektionaler Bestand änderte sich beim direkten Queueübergang; frisch planen und bestätigen", "The two-way inventory changed during direct transfer to the queue. Plan and confirm again")));
    }
    Ok(fresh)
}

pub fn prepare_bidirectional_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
) -> io::Result<BidirectionalQueuePreparation> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let prepared = prepare_strict_queue_operation(queue, &operation_id, &entry.operation, secrets)?;
    let QueueOperation::Bidirectional {
        expected_baseline_digest,
        expected_plan_digest,
        ..
    } = entry.operation
    else {
        unreachable!(
            "{}",
            tr(
                "Klasse wurde vor der Vorbereitung geprüft",
                "The class was checked before preparation"
            )
        );
    };
    let current_baseline_digest = prepared.preview().plan.baseline_digest;
    let current_plan_digest = prepared.preview().plan.plan_digest;
    if current_baseline_digest != expected_baseline_digest
        || current_plan_digest != expected_plan_digest
    {
        prepared.discard()?;
        let reason =
            tr("Bidirektionale Baseline, Bäume oder Konfliktentscheidungen änderten sich seit dem Enqueue", "The two-way baseline, trees, or conflict decisions changed after the operation was queued")
                .to_string();
        queue.require_confirmation(
            &operation_id,
            QueueAttention::BidirectionalPlanChanged {
                reason: reason.clone(),
                confirmation: if is_en() {
                    format!(
                        "TWO-WAY-PLAN {} {}",
                        short_id(&operation_id),
                        short_digest(&current_plan_digest)
                    )
                } else {
                    format!(
                        "BEIDE-PLAN {} {}",
                        short_id(&operation_id),
                        short_digest(&current_plan_digest)
                    )
                },
                current_baseline_digest,
                current_plan_digest,
            },
        )?;
        return Ok(BidirectionalQueuePreparation::AwaitingConfirmation { reason });
    }
    let reason = if is_en() {
        format!(
            "The two-way run was checked again. Confirm both directions and the effects shown. {}",
            prepared.preview().scope_warnings.join(" ")
        )
    } else {
        format!("Bidirektionaler Lauf ist frisch geprüft; beide Richtungen und die angezeigten Wirkungen werden bestätigt. {}",
        prepared.preview().scope_warnings.join(" "))
    };
    if let Err(error) = queue.require_confirmation(
        &operation_id,
        QueueAttention::RemoteRun {
            reason,
            confirmation: prepared.preview().confirmation_phrase.clone(),
        },
    ) {
        prepared.discard()?;
        return Err(error);
    }
    Ok(BidirectionalQueuePreparation::Ready(Box::new(
        PreparedBidirectionalQueueRun {
            operation_id,
            prepared,
        },
    )))
}

fn bidirectional_temp_recovery_paths(stats: &LocalBidirectionalStats) -> Vec<String> {
    stats
        .runs
        .iter()
        .flat_map(|run| run.temp_recovery_paths.iter().cloned())
        .collect()
}

/// Eine RAM-gehaltene bidirektionale Queue-Vorbereitung ausführen. Der Queue-
/// `Running`-Commit liegt nach Wirkungsbestätigung und frischem Driftcheck, aber vor
/// der ersten Nutzerdatenmutation.
pub fn execute_prepared_bidirectional_queue_entry_effects(
    queue: &OperationQueue,
    prepared: PreparedBidirectionalQueueRun,
    effects_confirmed: bool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    if !effects_confirmed {
        return Err(crate::real_mode::confirmation_mismatch(tr(
            "Die angezeigte bidirektionale Wirkung wurde nicht bestätigt",
            "The two-way effects shown were not confirmed",
        )));
    }
    let confirmation = prepared.preview().confirmation_phrase.clone();
    execute_prepared_bidirectional_queue_entry(
        queue,
        prepared,
        &confirmation,
        true,
        cancel,
        on_progress,
    )
}

pub fn execute_prepared_bidirectional_queue_entry(
    queue: &OperationQueue,
    prepared: PreparedBidirectionalQueueRun,
    confirmation: &str,
    backup_confirmed: bool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    let operation_id = prepared.operation_id;
    if prepared.prepared.preview().confirmation_phrase != confirmation {
        return Err(crate::error::coded_error(
            io::ErrorKind::PermissionDenied,
            crate::error::ErrorCode::ConfirmationMismatch,
            tr(
                "Bidirektionale Queue-Laufphrase stimmt nicht überein",
                "The two-way queue run phrase does not match",
            ),
        ));
    }
    let run = prepared.prepared.confirm(confirmation, backup_confirmed)?;
    queue.mark_remote_running(&operation_id, confirmation)?;
    let mut queue_progress = QueueProgress::new(queue, &operation_id, cancel, on_progress);
    let result = run.execute(cancel, &mut |progress| {
        queue_progress.report(progress);
    });
    let (mut latest, persistence_error) = queue_progress.finish();
    if let Some(error) = persistence_error {
        // Das Journal hält diesen Vorgang als `Interrupted` mit `OutcomeUnclear`
        // fest, weil die Ausführung schon gewirkt haben kann. Derselbe Code muss
        // auch an dieser Executorgrenze ankommen: `io::Error::other` trüge
        // `ErrorCode::Io`, und CLI wie GUI stuften einen möglicherweise
        // teilwirksamen Lauf dann als gewöhnlichen Ein-/Ausgabefehler ein. Das
        // Ergebnis des abgebrochenen Laufs gehört mit in den Text, sonst geht
        // verloren, wie weit die Ausführung selbst gekommen war — der
        // Remote-Zwilling dieser Stelle macht es genauso.
        let failure = possible_mutation_progress_error(error, &result);
        let failure = match &result {
            Ok(stats) => {
                let paths = bidirectional_temp_recovery_paths(stats);
                crate::error::with_recovery_paths(failure, &paths)
            }
            Err(_) => failure,
        };
        if let Err(journal_error) =
            queue.interrupt_bidirectional_coded(&operation_id, recovery_progress(latest), &failure)
        {
            return Err(failed_queue_error_commit(
                &failure,
                &journal_error,
                tr(
                    "Interrupted-Commit im Queue-Journal",
                    "commit of the interruption to the queue journal",
                ),
            ));
        }
        return Err(failure);
    }
    match result {
        Ok(stats) => {
            latest.phase = "done".into();
            let paths = bidirectional_temp_recovery_paths(&stats);
            // Pfade und Abschlusszustand gehören in denselben Journalcommit.
            queue
                .finish_bidirectional_after_effect_with_paths(&operation_id, false, latest, &paths)
                .and_then(|()| queue.finish_bidirectional_completion_recovery(&operation_id))
                .map_err(|error| crate::error::with_recovery_paths(error, &paths))?;
            Ok(QueueExecutionResult::Bidirectional(stats))
        }
        Err(error) => {
            if let Err(journal_error) = queue.interrupt_bidirectional_coded(
                &operation_id,
                recovery_progress(latest),
                &error,
            ) {
                return Err(failed_queue_error_commit(
                    &error,
                    &journal_error,
                    tr(
                        "Interrupted-Commit im Queue-Journal",
                        "commit of the interruption to the queue journal",
                    ),
                ));
            }
            Err(error)
        }
    }
}

/// Einen bereits atomar geclaimten lokalen Eintrag vollständig validieren, ausführen
/// und terminal persistieren. Tauri und spätere Headless-Scheduler benutzen exakt
/// diesen Pfad; nur Eventdarstellung und Worker-Lebenszyklus bleiben außen.
pub fn execute_local_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    execute_local_queue_entry_detailed(queue, entry, execution, cancel, on_progress)
        .map_err(public_file_execution_error)
}

/// Ergebnis der Journalnachbereitung eines gescheiterten Queue-Eintrags.
enum SettledQueueFailure {
    /// Der bereits vollzogene Dateiabschluss ließ sich nachträglich doch noch
    /// dauerhaft festschreiben. Der Eintrag gilt damit als erfolgreich.
    Completed(Box<QueueExecutionResult>),
    /// Der Eintrag bleibt gescheitert. `error` ist der öffentlich führende
    /// Fehler, `journal_errors` sammelt zusätzlich misslungene Journalschritte.
    Failed {
        error: io::Error,
        journal_errors: Vec<io::Error>,
    },
}

/// Schreibt den Journalzustand eines gescheiterten Eintrags fest.
///
/// Der lokale und der Provider-Dateiweg teilen sich diese Nachbereitung
/// vollständig. Geschrieben wird nur ein Eintrag, der noch als laufend geführt
/// ist: Ein inzwischen pausierter, abgebrochener oder von außen umgesetzter
/// Eintrag behält seinen Zustand.
///
/// Liegt ein terminaler Dateiabschluss vor, wird zuerst genau dieser erneut
/// festgeschrieben — die Dateiwirkung ist dann bereits vollzogen und es fehlt
/// nur ihr dauerhafter Queuezustand. `pending_completion` wird genau dann
/// geleert, wenn dieser Commit gelang; daran erkennt der Aufrufer später, ob
/// der Ausgang noch unklar ist.
fn settle_failed_queue_entry(
    queue: &OperationQueue,
    operation_id: &str,
    is_file_operation: bool,
    error: io::Error,
    progress: &Progress,
    actuals: &FileOperationActuals,
    pending_completion: &mut Option<Box<PendingFileCompletion>>,
) -> SettledQueueFailure {
    let mut error = error;
    let state = queue
        .snapshot()
        .entries
        .iter()
        .find(|candidate| candidate.operation_id == operation_id)
        .map(|candidate| candidate.state);
    let mut journal_errors = Vec::new();
    if matches!(state, Some(QueueState::Validating | QueueState::Running)) {
        if let Some(completion) = pending_completion.as_deref().cloned() {
            match queue.retry_file_completion(operation_id, &completion) {
                Ok(()) => {
                    *pending_completion = None;
                    match queue.append_file_completion_audit(operation_id, &completion) {
                        Ok(()) => {
                            return SettledQueueFailure::Completed(Box::new(
                                QueueExecutionResult::File(completion.stats.clone()),
                            ));
                        }
                        Err(audit_error) => error = audit_error,
                    }
                }
                Err(persistence_error) => {
                    journal_errors.push(queue_progress_persistence_error(persistence_error))
                }
            }
        } else if is_file_operation {
            if let Err(persistence_error) =
                queue.fail_file_actuals_coded(operation_id, progress.clone(), &error, actuals)
            {
                journal_errors.push(queue_progress_persistence_error(persistence_error));
            }
        } else if let Err(persistence_error) = queue.fail_coded_with_recovery(
            operation_id,
            progress.clone(),
            &error,
            &actuals.temp_recovery_paths,
        ) {
            journal_errors.push(queue_progress_persistence_error(persistence_error));
        }
    }
    SettledQueueFailure::Failed {
        error,
        journal_errors,
    }
}

fn staging_recovery_paths(queue: &OperationQueue, operation_id: &str) -> io::Result<Vec<String>> {
    Ok(
        crate::local_staging::recover_queue_beneath(&queue.path, &queue._process_lock.root)?
            .into_iter()
            .filter(|recovery| recovery.operation == operation_id)
            .flat_map(|recovery| recovery.paths)
            .collect(),
    )
}

fn failure_with_staging_recovery(
    queue: &OperationQueue,
    operation_id: &str,
    actuals: &mut FileOperationActuals,
    error: io::Error,
) -> io::Error {
    for path in crate::error::recovery_paths(&error) {
        if !actuals.temp_recovery_paths.contains(&path) {
            actuals.temp_recovery_paths.push(path);
        }
    }
    match crate::local_staging::recover_queue_beneath(&queue.path, &queue._process_lock.root) {
        Ok(recoveries) => {
            let own = recoveries
                .into_iter()
                .filter(|recovery| recovery.operation == operation_id)
                .collect::<Vec<_>>();
            let ftps_unsettled = own.iter().any(|recovery| recovery.ftps_root.is_some());
            for path in own.into_iter().flat_map(|recovery| recovery.paths) {
                if !actuals.temp_recovery_paths.contains(&path) {
                    actuals.temp_recovery_paths.push(path);
                }
            }
            if ftps_unsettled {
                crate::error::with_recovery_paths(
                    crate::coded_error(
                        error.kind(),
                        crate::ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                                "Open FTPS intents require manual review without retrying: {error}"
                            )
                        } else {
                            format!("Offene FTPS-Intents verlangen manuelle Prüfung ohne Wiederholung: {error}")
                        },
                    ),
                    &actuals.temp_recovery_paths,
                )
            } else {
                error
            }
        }
        Err(recovery_error) => crate::error::with_recovery_paths(
            crate::coded_error(
                io::ErrorKind::Other,
                crate::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!("Execution failed ({error}). Local recovery remnants could not be checked ({recovery_error})")
                } else {
                    format!("Ausführung scheiterte ({error}); lokale Rest-Recovery konnte nicht geprüft werden ({recovery_error})")
                },
            ),
            &actuals.temp_recovery_paths,
        ),
    }
}

/// Detaillierter lokaler Executor für Oberflächen, die bei einem Fehler neben dem
/// `ErrorCode` auch bereits sicher bekannte Best-Effort-Wirkungen anzeigen.
pub fn execute_local_queue_entry_detailed(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<QueueExecutionResult, ProviderFileExecutionFailure> {
    execute_local_queue_entry_detailed_with_snapshot_store(
        queue,
        entry,
        execution,
        None,
        cancel,
        on_progress,
    )
}
/// Die Oberfläche liefert den bekannten Cachekontext separat vom untrusted Journal.
/// Ohne Store bleiben gewöhnliche lokale Quellen unverändert verfügbar.
pub fn execute_local_queue_entry_detailed_with_snapshot_store(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    snapshot_store: Option<&crate::remote_snapshot::SnapshotStore>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<QueueExecutionResult, ProviderFileExecutionFailure> {
    let mut actuals = FileOperationActuals::default();
    let mut pending_completion = None;
    let operation_id = entry.operation_id.clone();
    let is_file_operation = matches!(
        &entry.operation,
        QueueOperation::File { .. }
            | QueueOperation::ResumableCopy { .. }
            | QueueOperation::ArchivePack { .. }
            | QueueOperation::ArchiveExtract { .. }
    );
    let mut progress = entry.progress.clone();
    let mut capture_progress = |current: &Progress| {
        progress = current.clone();
        on_progress(current);
    };
    let result = execute_local_queue_entry_inner(
        queue,
        entry,
        execution,
        snapshot_store,
        cancel,
        &mut capture_progress,
        &mut actuals,
        &mut pending_completion,
    );
    let error = match result {
        Ok(result) => return Ok(result),
        Err(error) => error,
    };
    let error = failure_with_staging_recovery(queue, &operation_id, &mut actuals, error);
    let (error, journal_errors) = match settle_failed_queue_entry(
        queue,
        &operation_id,
        is_file_operation,
        error,
        &progress,
        &actuals,
        &mut pending_completion,
    ) {
        SettledQueueFailure::Completed(result) => return Ok(*result),
        SettledQueueFailure::Failed {
            error,
            journal_errors,
        } => (error, journal_errors),
    };
    Err(ProviderFileExecutionFailure {
        error,
        journal_errors,
        actuals: Box::new(actuals),
        progress: Box::new(progress),
        pending_completion,
        recovery: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn execute_local_queue_entry_inner(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    snapshot_store: Option<&crate::remote_snapshot::SnapshotStore>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
    pending_completion: &mut Option<Box<PendingFileCompletion>>,
) -> io::Result<QueueExecutionResult> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    match entry.operation {
        QueueOperation::ResumableCopy { plan, checkpoint } => execute_resumable_copy(
            queue,
            &operation_id,
            &plan,
            checkpoint.as_deref(),
            crate::resumable_copy::RunContext {
                sandbox: execution.sandbox.as_deref(),
                cancel,
                connect: None,
            },
            on_progress,
            pending_completion,
        ),
        QueueOperation::ArchiveExtract { request, expected } => archive_extract_queue::execute(
            queue,
            &operation_id,
            *request,
            *expected,
            execution,
            snapshot_store,
            cancel,
            on_progress,
            actuals,
            pending_completion,
        ),
        QueueOperation::ArchivePack { request, expected } => archive_pack_queue::execute(
            queue,
            &operation_id,
            *request,
            *expected,
            execution,
            cancel,
            on_progress,
            actuals,
            pending_completion,
        ),
        QueueOperation::File {
            kind,
            items,
            destination,
            overwrite,
            mut expected_conflicts,
            mut expected_conflict_proofs,
            keep_both_targets,
            local_replace_best_effort_expected,
            local_copy_new_best_effort_expected,
        } => execute_local_file_entry(
            LocalFileQueueRequest {
                queue,
                operation_id: &operation_id,
                kind,
                items,
                destination,
                overwrite,
                expected_conflicts: &mut expected_conflicts,
                expected_conflict_proofs: &mut expected_conflict_proofs,
                keep_both_targets: &keep_both_targets,
                local_replace_best_effort_expected,
                local_copy_new_best_effort_expected,
            },
            execution,
            cancel,
            on_progress,
            actuals,
            pending_completion,
        ),
        QueueOperation::Sync {
            source,
            target,
            sandbox,
            options,
            expected_plan,
        } => execute_local_sync_entry(
            LocalSyncQueueRequest {
                queue,
                operation_id: &operation_id,
                source,
                target,
                expected_sandbox: sandbox,
                options,
                expected_plan: *expected_plan,
            },
            execution,
            cancel,
            on_progress,
        ),
        QueueOperation::ArchiveUpload { .. }
        | QueueOperation::RenameCycleRecovery { .. }
        | QueueOperation::FtpsRecovery { .. }
        | QueueOperation::LocalSync { .. }
        | QueueOperation::ProviderFile { .. }
        | QueueOperation::ProviderDelete { .. }
        | QueueOperation::SftpSync { .. }
        | QueueOperation::FtpsSync { .. }
        | QueueOperation::WebDavSync { .. }
        | QueueOperation::SmbSync { .. }
        | QueueOperation::ProviderSync { .. }
        | QueueOperation::ContentSync { .. }
        | QueueOperation::Bidirectional { .. }
        | QueueOperation::BidirectionalForward { .. } => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Remote-Queue-Einträge benötigen den Remote-Executor",
                "Remote queue entries require the remote executor",
            ),
        )),
    }
}

fn execute_resumable_copy(
    queue: &OperationQueue,
    id: &str,
    plan: &crate::resumable_copy::ResumeCopyPlan,
    checkpoint: Option<&crate::resumable_copy::CopyCheckpoint>,
    execution: crate::resumable_copy::RunContext<'_>,
    on_progress: &mut dyn FnMut(&Progress),
    pending_completion: &mut Option<Box<PendingFileCompletion>>,
) -> io::Result<QueueExecutionResult> {
    use crate::resumable_copy::CopyCheckpoint;
    queue.mark_running(id)?;
    let (source_provider, audit_operation) = match plan.remote_endpoint() {
        Some(BidirectionalQueueEndpoint::WebDav { .. }) => {
            (crate::ProviderKind::WebDav, "webdav_resumable_download")
        }
        Some(BidirectionalQueueEndpoint::Ftps { .. }) => {
            (crate::ProviderKind::Ftps, "ftps_resumable_download")
        }
        Some(BidirectionalQueueEndpoint::Sftp { .. }) => {
            (crate::ProviderKind::Sftp, "sftp_resumable_download")
        }
        _ => (crate::ProviderKind::Local, "local_resumable_copy"),
    };
    let context = ProviderAuditContext {
        source_provider: Some(source_provider),
        target_provider: crate::ProviderKind::Local,
        execution_class: if plan.remote_endpoint().is_some() {
            ProviderAuditExecutionClass::BestEffort
        } else {
            ProviderAuditExecutionClass::Assured
        },
        source_removal_best_effort_expected: false,
        target_copy_new_best_effort_expected: false,
        target_replace_best_effort_expected: false,
        source_removal_best_effort_actual: None,
        target_copy_new_best_effort_actual: None,
        target_replace_best_effort_actual: None,
    };
    let mut latest = Progress {
        files_total: 1,
        bytes_total: plan.bytes,
        current: plan
            .target
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
        phase: "copy".into(),
        ..Default::default()
    };
    queue.append_file_audit(id, audit_operation, "started", &latest, &context, None)?;
    let stage = crate::resumable_copy::stage_path(plan, id)?
        .to_string_lossy()
        .into_owned();
    let result = crate::resumable_copy::execute_with_source(
        plan,
        id,
        checkpoint,
        execution,
        |next| {
            if matches!(next, CopyCheckpoint::Bytes { written, sealed: false, .. } if written != 0)
            {
                return queue.write_resume_progress(id, plan, next);
            }
            queue.update(id, |entry| {
                require_state(entry, QueueState::Running)?;
                let QueueOperation::ResumableCopy {
                    plan: current,
                    checkpoint,
                } = &mut entry.operation
                else {
                    return Err(crate::real_mode::plan_drift(tr(
                        "Teilkopieauftrag hat sich geändert",
                        "The partial copy operation changed",
                    )));
                };
                if current.as_ref() != plan {
                    return Err(crate::real_mode::plan_drift(tr(
                        "Plan für Teilkopie hat sich geändert",
                        "The partial copy plan changed",
                    )));
                }
                entry.progress.bytes_done = next.bytes();
                if matches!(&next, CopyCheckpoint::Bytes { .. })
                    && !entry.temp_recovery_paths.contains(&stage)
                {
                    entry.temp_recovery_paths.push(stage.clone());
                }
                *checkpoint = Some(Box::new(next));
                Ok(())
            })
        },
        &mut |progress| {
            latest = progress.clone();
            on_progress(progress);
        },
    )?;
    latest.files_done = u64::from(!result.paused);
    latest.bytes_done = result.bytes;
    let stats = OpStats {
        cancelled: result.paused,
        files: latest.files_done,
        bytes: result.bytes,
        temp_recovery_paths: result.recovery.into_iter().collect(),
        ..Default::default()
    };
    if result.paused {
        latest.phase = "resumable_paused".into();
        queue.update(id, |entry| {
            require_state(entry, QueueState::Running)?;
            entry.state = QueueState::Interrupted;
            entry.progress = latest.clone();
            Ok(())
        })?;
        queue.append_file_audit_with_temp_paths(
            id,
            audit_operation,
            "paused",
            &latest,
            &context,
            FileAuditRecovery {
                provider: None,
                temp_paths: &stats.temp_recovery_paths,
                retained_backups: &[],
            },
        )?;
        latest.phase = "cancelled".into();
        on_progress(&latest);
        return Ok(QueueExecutionResult::File(stats));
    }
    latest.phase = "done".into();
    let completion = PendingFileCompletion {
        cancelled: false,
        progress: latest.clone(),
        temp_recovery_paths: stats.temp_recovery_paths.clone(),
        audit_operation,
        audit_context: context,
        stats,
    };
    if let Err(error) = queue.retry_file_completion(id, &completion) {
        *pending_completion = Some(Box::new(completion));
        return Err(error);
    }
    queue.append_file_completion_audit(id, &completion)?;
    on_progress(&latest);
    Ok(QueueExecutionResult::File(completion.stats))
}

fn require_local_file_commit_confirmation(
    queue: &OperationQueue,
    operation_id: &str,
    vfs: &dyn Vfs,
    destination: &Path,
    expected: Option<&crate::vfs::LocalRootIdentity>,
) -> io::Result<bool> {
    if vfs.file_commit_class_at(destination)? != crate::vfs::FileCommitClass::BestEffort {
        return Ok(false);
    }
    let identity = vfs.local_root_identity(destination)?;
    if expected == Some(&identity) {
        return Ok(false);
    }
    queue.require_confirmation(
        operation_id,
        QueueAttention::LocalFileCommit {
            reason: if is_en() {
                format!(
                    "No data has been transferred yet. Destination: {}. {}",
                    destination.display(),
                    crate::vfs::local_file_commit_limitation()
                )
            } else {
                format!(
                    "Noch nichts übertragen. Ziel: {}. {}",
                    destination.display(),
                    crate::vfs::local_file_commit_limitation()
                )
            },
            confirmation: format!("BEST EFFORT {}", short_id(operation_id)),
            target_identity: identity,
        },
    )?;
    Ok(true)
}

struct LocalFileQueueRequest<'a> {
    queue: &'a OperationQueue,
    operation_id: &'a str,
    kind: FileQueueKind,
    items: Vec<String>,
    destination: String,
    overwrite: bool,
    expected_conflicts: &'a mut Vec<String>,
    expected_conflict_proofs: &'a mut Vec<FileConflictProof>,
    keep_both_targets: &'a [crate::fileops::FileKeepBothTarget],
    local_replace_best_effort_expected: Option<bool>,
    local_copy_new_best_effort_expected: Option<Box<crate::vfs::LocalRootIdentity>>,
}

fn execute_local_file_entry(
    request: LocalFileQueueRequest<'_>,
    execution: &LocalQueueExecution,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
    pending_completion: &mut Option<Box<PendingFileCompletion>>,
) -> io::Result<QueueExecutionResult> {
    let LocalFileQueueRequest {
        queue,
        operation_id,
        kind,
        items,
        destination,
        overwrite,
        expected_conflicts,
        expected_conflict_proofs,
        keep_both_targets,
        local_replace_best_effort_expected,
        local_copy_new_best_effort_expected,
    } = request;
    let items: Vec<PathBuf> = items.into_iter().map(PathBuf::from).collect();
    let destination = PathBuf::from(destination);
    let vfs = LocalVfs::new().with_staging_owner(&queue.path, operation_id);
    let target_binding = LocalVfs::rooted(&destination)?;
    let vfs = vfs.with_file_commit_root(&target_binding);
    if require_local_file_commit_confirmation(
        queue,
        operation_id,
        &target_binding,
        &destination,
        local_copy_new_best_effort_expected.as_deref(),
    )? {
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason: crate::vfs::local_file_commit_limitation().into(),
        });
    }
    crate::fileops::verify_keep_both_targets(&vfs, &vfs, &items, &destination, keep_both_targets)?;
    let local_copy_new_best_effort = target_binding.file_commit_class_at(&destination)?
        == crate::vfs::FileCommitClass::BestEffort;
    // Rekursiv, nicht nur die oberste Ebene: Der Executor verlangt beim
    // Zusammenführen für JEDE bereits vorhandene Zieldatei einen Konfliktnachweis.
    // Mit nur den obersten Namen bräche eine Ordnerkopie am ersten tieferen
    // vorhandenen Ziel ab — nachdem sie neue Untereinträge schon angelegt hat.
    let mut current_conflicts = find_recursive_conflicts(&vfs, &vfs, &destination, &items)?;
    current_conflicts.sort();
    expected_conflicts.sort();
    let current_conflict_proofs = if overwrite {
        capture_file_conflict_proofs(&vfs, &current_conflicts)?
    } else {
        Vec::new()
    };
    expected_conflict_proofs.sort_by(|left, right| left.path.cmp(&right.path));
    if overwrite
        && (current_conflicts != *expected_conflicts
            || current_conflict_proofs != *expected_conflict_proofs)
    {
        let reason = tr(
            "Die Zielkonflikte haben sich seit der Bestätigung geändert",
            "The destination conflicts changed since confirmation",
        )
        .to_string();
        queue.require_confirmation(
            operation_id,
            QueueAttention::ConflictsChanged {
                reason: reason.clone(),
                confirmation: if is_en() {
                    format!(
                        "CONFLICTS {} {}",
                        short_id(operation_id),
                        current_conflicts.len()
                    )
                } else {
                    format!(
                        "KONFLIKTE {} {}",
                        short_id(operation_id),
                        current_conflicts.len()
                    )
                },
                current_conflicts,
                current_conflict_proofs,
            },
        )?;
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason,
        });
    }
    let local_replace_best_effort = overwrite
        && !current_conflicts.is_empty()
        && vfs.file_replace_class() == FileReplaceClass::BestEffort;
    if local_replace_best_effort && local_replace_best_effort_expected != Some(true) {
        // Der Text landet unverändert im Fehlerbalken und im Queue-Eintrag. Er nennt
        // deshalb zuerst die Wirkung („nichts überschrieben"), dann den Grund in
        // Alltagssprache; die Ausführungsklasse steht als Fachwort dahinter, damit
        // Audit und Oberfläche dieselbe Sprache sprechen.
        let reason = tr("Nichts überschrieben: Dieses Dateisystem kann beim Ersetzen die vorhandene Fassung nicht sicher aufbewahren, bis die neue vollständig geschrieben ist. Geht dabei etwas schief, kann die alte Fassung verloren sein (Ausführungsklasse Best Effort)", "Nothing was overwritten. This file system cannot keep the existing version safe until the replacement finishes writing. If the operation fails, the old version can be lost (best-effort execution).").to_string();
        queue.require_confirmation(
            operation_id,
            QueueAttention::BestEffortCommitDowngrade {
                reason: reason.clone(),
                confirmation: format!("BEST EFFORT {}", short_id(operation_id)),
                copy_new_best_effort: false,
                replace_best_effort: true,
                remove_source_best_effort: false,
            },
        )?;
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason,
        });
    }
    queue.mark_running(operation_id)?;
    let audit_context = ProviderAuditContext {
        source_provider: Some(crate::ProviderKind::Local),
        target_provider: crate::ProviderKind::Local,
        execution_class: if local_replace_best_effort || local_copy_new_best_effort {
            ProviderAuditExecutionClass::BestEffort
        } else {
            ProviderAuditExecutionClass::Assured
        },
        source_removal_best_effort_expected: false,
        target_copy_new_best_effort_expected: local_copy_new_best_effort,
        target_replace_best_effort_expected: local_replace_best_effort,
        source_removal_best_effort_actual: None,
        target_copy_new_best_effort_actual: None,
        target_replace_best_effort_actual: None,
    };
    let audit_operation = match kind {
        FileQueueKind::Copy => "local_copy",
        FileQueueKind::Move => "local_move",
    };
    queue.append_file_audit(
        operation_id,
        audit_operation,
        "started",
        &Progress::default(),
        &audit_context,
        None,
    )?;
    let policy = if overwrite {
        OverwritePolicy::Overwrite
    } else {
        OverwritePolicy::Skip
    };
    let mut queue_progress = QueueProgress::new(queue, operation_id, cancel, on_progress);
    let result = {
        let mut callback = |progress: &Progress| {
            queue_progress.report(progress);
        };
        match kind {
            FileQueueKind::Copy => crate::fileops::copy_items_with_targets_tracked(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: &items,
                    dst_dir: &destination,
                    policy,
                    sandbox: &execution.sandbox,
                },
                crate::fileops::FileTransferBindings {
                    targets: keep_both_targets,
                    replacements: Some(expected_conflict_proofs),
                    skipped_targets: None,
                },
                cancel,
                &mut callback,
                actuals,
            ),
            FileQueueKind::Move => crate::fileops::move_items_with_targets_tracked(
                FileOperationRequest {
                    src: &vfs,
                    dst: &vfs,
                    items: &items,
                    dst_dir: &destination,
                    policy,
                    sandbox: &execution.sandbox,
                },
                crate::fileops::FileTransferBindings {
                    targets: keep_both_targets,
                    replacements: Some(expected_conflict_proofs),
                    skipped_targets: None,
                },
                false,
                cancel,
                &mut callback,
                actuals,
            ),
        }
    };
    let (latest, mut persistence_error) = queue_progress.finish();
    // Nur ein nichtterminaler Fehlerweg braucht noch eine letzte
    // Fortschrittsmomentaufnahme. Bei Erfolg übernimmt `complete` beziehungsweise
    // `cancel` den Endfortschritt in derselben atomaren Journalmutation; ein eigener
    // Update-Schritt davor könnte die vollzogene Dateiwirkung fälschlich als Failed
    // erscheinen lassen.
    if result.is_err() && !file_progress_is_terminal(&latest) {
        flush_latest_file_progress(queue, operation_id, &latest, &mut persistence_error);
    }
    if let Some(error) = persistence_error {
        let failed_context = audit_context_with_actuals(audit_context, actuals);
        let _ = queue.append_file_audit_with_temp_paths(
            operation_id,
            audit_operation,
            "failed",
            &latest,
            &failed_context,
            FileAuditRecovery {
                provider: None,
                temp_paths: &actuals.temp_recovery_paths,
                retained_backups: &actuals.retained_backup_paths,
            },
        );
        return Err(possible_mutation_progress_error(error, &result));
    }
    let stats = match result {
        Ok(stats) => stats,
        Err(error) => {
            let failed_context = audit_context_with_actuals(audit_context, actuals);
            let _ = queue.append_file_audit_with_temp_paths(
                operation_id,
                audit_operation,
                "failed",
                &latest,
                &failed_context,
                FileAuditRecovery {
                    provider: None,
                    temp_paths: &actuals.temp_recovery_paths,
                    retained_backups: &actuals.retained_backup_paths,
                },
            );
            return Err(error);
        }
    };
    complete_file_queue_entry(
        queue,
        operation_id,
        latest,
        stats,
        audit_operation,
        audit_context,
        pending_completion,
    )
}

/// Führt eine interaktive Auswahloperation nach frischem Verbindungsaufbau aus.
/// Das Journal enthält ausschließlich Endpunktkonfiguration, Pfade und die vom
/// Nutzer gesehene Konfliktliste; Sitzungen und Secrets bleiben in diesem Aufruf.
pub fn execute_provider_file_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    secrets: Arc<dyn SecretResolver>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    execute_provider_file_queue_entry_detailed(
        queue,
        entry,
        execution,
        secrets,
        cancel,
        on_progress,
    )
    .map_err(public_file_execution_error)
}

pub fn execute_provider_file_queue_entry_detailed(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    secrets: Arc<dyn SecretResolver>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<QueueExecutionResult, ProviderFileExecutionFailure> {
    execute_provider_file_queue_entry_detailed_with_snapshot_store(
        queue,
        entry,
        execution,
        secrets,
        None,
        cancel,
        on_progress,
    )
}

pub fn execute_provider_file_queue_entry_detailed_with_snapshot_store(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    secrets: Arc<dyn SecretResolver>,
    snapshot_store: Option<&crate::remote_snapshot::SnapshotStore>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<QueueExecutionResult, ProviderFileExecutionFailure> {
    execute_provider_file_queue_entry_with_options(
        queue,
        entry,
        execution,
        secrets,
        ProviderFileRunOptions {
            snapshot_store,
            ..Default::default()
        },
        cancel,
        on_progress,
    )
}

#[derive(Default)]
pub struct ProviderFileRunOptions<'a> {
    pub snapshot_store: Option<&'a crate::remote_snapshot::SnapshotStore>,
    pub verify_ftp_uploads: bool,
}

pub fn execute_provider_file_queue_entry_with_options(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    secrets: Arc<dyn SecretResolver>,
    options: ProviderFileRunOptions<'_>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<QueueExecutionResult, ProviderFileExecutionFailure> {
    let archive_generation = matches!(&entry.operation, QueueOperation::ArchiveUpload { .. });
    let resumable = matches!(&entry.operation, QueueOperation::ResumableCopy { .. });
    let ftps_preparation = provider_file_has_ftps_endpoint(&entry.operation);
    let mut actuals = FileOperationActuals::default();
    let mut recovery = None;
    let mut pending_completion = None;
    let operation_id = entry.operation_id.clone();
    let mut progress = entry.progress.clone();
    let mut capture_progress = |current: &Progress| {
        progress = current.clone();
        on_progress(current);
    };
    let result = {
        let mut tracking = ProviderFileExecutionTracking {
            actuals: &mut actuals,
            recovery: &mut recovery,
            pending_completion: &mut pending_completion,
            verify_ftp_uploads: options.verify_ftp_uploads,
        };
        (|| {
            let entry = if matches!(&entry.operation, QueueOperation::ArchiveUpload { .. }) {
                match archive_upload_queue::generate(
                    queue,
                    entry,
                    execution,
                    options.snapshot_store,
                    cancel,
                    &mut capture_progress,
                    tracking.actuals,
                )? {
                    archive_upload_queue::GenerationResult::Ready(entry) => {
                        capture_progress(&Progress {
                            phase: "archive_upload_ready".into(),
                            current: entry
                                .generated_source
                                .as_ref()
                                .map(|source| source.label.clone())
                                .unwrap_or_default(),
                            ..Progress::default()
                        });
                        if cancel.is_cancelled() {
                            queue.mark_running(&entry.operation_id)?;
                            queue.cancel(
                                &entry.operation_id,
                                Progress {
                                    phase: "cancelled".into(),
                                    ..Progress::default()
                                },
                            )?;
                            return Ok(QueueExecutionResult::File(OpStats {
                                cancelled: true,
                                ..OpStats::default()
                            }));
                        }
                        *entry
                    }
                    archive_upload_queue::GenerationResult::Waiting(reason) => {
                        return Ok(QueueExecutionResult::AwaitingConfirmation {
                            class: QueueOperationClass::File,
                            reason,
                        })
                    }
                    archive_upload_queue::GenerationResult::Cancelled => {
                        return Ok(QueueExecutionResult::File(OpStats {
                            cancelled: true,
                            ..OpStats::default()
                        }))
                    }
                }
            } else {
                entry
            };
            execute_provider_file_queue_entry_inner(
                queue,
                entry,
                execution,
                secrets,
                cancel,
                &mut capture_progress,
                &mut tracking,
            )
        })()
    };
    let error = match result {
        Ok(result) => return Ok(result),
        Err(error) => error,
    };
    if resumable {
        if let Some(QueueEntry {
            operation: QueueOperation::ResumableCopy { checkpoint, .. },
            ..
        }) = queue
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == operation_id)
        {
            progress.bytes_done = checkpoint.as_deref().map_or(0, |proof| proof.bytes());
        }
    }
    let mut error = failure_with_staging_recovery(queue, &operation_id, &mut actuals, error);
    // Vor der Nutzerwirkung darf ein sauberer Abbruch keine Fehler-/Retry-Zeile
    // erzeugen. Unklare Probenreste und bereits laufende Wirkungen bleiben Fehler.
    if (ftps_preparation || archive_generation)
        && cancel.is_cancelled()
        && crate::error_code(&error) == crate::ErrorCode::Interrupted
        && crate::error::recovery_paths(&error).is_empty()
        && actuals.temp_recovery_paths.is_empty()
        && pending_completion.is_none()
        && queue.snapshot().entries.iter().any(|entry| {
            entry.operation_id == operation_id && entry.state == QueueState::Validating
        })
    {
        let cancelled_progress = Progress {
            phase: "cancelled".into(),
            ..Progress::default()
        };
        match queue
            .mark_running(&operation_id)
            .and_then(|_| queue.cancel(&operation_id, cancelled_progress))
        {
            Ok(()) => {
                return Ok(QueueExecutionResult::File(OpStats {
                    cancelled: true,
                    ..OpStats::default()
                }))
            }
            Err(journal_error) => error = journal_error,
        }
    }
    // Der Providerweg führt ausschließlich Dateioperationen aus; ein
    // gescheiterter Eintrag wird deshalb immer über `fail_file` bilanziert.
    let (error, journal_errors) = match settle_failed_queue_entry(
        queue,
        &operation_id,
        true,
        error,
        &progress,
        &actuals,
        &mut pending_completion,
    ) {
        SettledQueueFailure::Completed(result) => return Ok(*result),
        SettledQueueFailure::Failed {
            error,
            journal_errors,
        } => (error, journal_errors),
    };
    Err(ProviderFileExecutionFailure {
        error,
        journal_errors,
        actuals: Box::new(actuals),
        progress: Box::new(progress),
        pending_completion,
        recovery,
    })
}

struct ProviderFileExecutionTracking<'a> {
    actuals: &'a mut FileOperationActuals,
    recovery: &'a mut Option<ProviderFileRecovery>,
    pending_completion: &'a mut Option<Box<PendingFileCompletion>>,
    verify_ftp_uploads: bool,
}

/// Formuliert, warum ein Provider-Schreibvorgang auf eine Bestätigung wartet.
///
/// Wie beim lokalen Ersetzen steht die Wirkung vorn („Nichts übertragen"), dann der
/// Grund in Alltagssprache; das Fachwort folgt in Klammern, damit Audit, Queue und
/// Oberfläche dieselbe Sprache sprechen. Die vom Provider gemeldeten Grenzen bleiben
/// wörtlich erhalten — nur sie sagen, woran es konkret liegt.
fn best_effort_target_reason(
    copy_new_downgraded: bool,
    replace_downgraded: bool,
    confirmation_missing: bool,
    limitations: &[String],
) -> String {
    let betroffene_wirkung = match (copy_new_downgraded, replace_downgraded) {
        (true, true) => tr(
            "das Anlegen neuer Dateien und das Ersetzen vorhandener",
            "creating new files and replacing existing ones",
        ),
        (true, false) => tr("das Anlegen neuer Dateien", "creating new files"),
        (false, true) => tr(
            "das Ersetzen vorhandener Dateien",
            "replacing existing files",
        ),
        // Der Aufrufer prüft vorher, dass mindestens eine Wirkung betroffen ist.
        // Bliebe der Fall doch einmal übrig, ist eine unscharfe Aussage besser als
        // eine falsche.
        (false, false) => tr("diesen Schreibvorgang", "this write operation"),
    };
    let reason = if confirmation_missing {
        if is_en() {
            format!("Current confirmation for best-effort execution is missing for {betroffene_wirkung}.")
        } else {
            format!("Für {betroffene_wirkung} fehlt eine aktuelle Bestätigung der Ausführungsklasse Best Effort.")
        }
    } else {
        if is_en() {
            format!(
            "The server no longer offers the guarantees for {betroffene_wirkung} that it offered during preparation."
        )
        } else {
            format!(
            "Der Server sichert {betroffene_wirkung} nicht mehr so zu wie bei der Vorbereitung."
        )
        }
    };
    if is_en() {
        format!(
        "No data was transferred. {reason} If the transfer stops early, it can leave an incomplete file (best-effort execution). Destination limitations: {}",
        limitations.join("; ")
    )
    } else {
        format!(
        "Nichts übertragen: {reason} Bricht die Übertragung ab, kann eine unvollständige Datei zurückbleiben (Ausführungsklasse Best Effort). Grenzen des Ziels: {}",
        limitations.join("; ")
    )
    }
}

fn execute_provider_file_queue_entry_inner(
    queue: &OperationQueue,
    entry: QueueEntry,
    execution: &LocalQueueExecution,
    secrets: Arc<dyn SecretResolver>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    tracking: &mut ProviderFileExecutionTracking<'_>,
) -> io::Result<QueueExecutionResult> {
    let actuals = &mut *tracking.actuals;
    let recovery = &mut *tracking.recovery;
    let pending_completion = &mut *tracking.pending_completion;
    // Persistierte Eingaben müssen scheitern, bevor Destrukturierung, Secretzugriff,
    // Netzwerk oder eine Capability-Probe überhaupt möglich werden.
    validate_operation(&entry.operation)?;
    validate_generated_entry(&entry, queue._process_lock.root.path())?;
    if let QueueOperation::ResumableCopy { plan, checkpoint } = &entry.operation {
        use crate::resumable_copy::ResumeProvider;
        validate_resumable_copy_profiles(&entry.operation, &entry.profile_bindings)?;
        let connect = || match plan.remote_endpoint() {
            Some(BidirectionalQueueEndpoint::WebDav { connection, .. }) => {
                crate::webdav::ensure_file_profile_current(
                    &queue.path,
                    &entry.profile_bindings,
                    connection,
                )?;
                WebDavVfs::connect((**connection).clone(), secrets)
                    .map(|vfs| ResumeProvider::WebDav(Box::new(vfs)))
            }
            Some(BidirectionalQueueEndpoint::Ftps { connection, .. }) => {
                crate::ftps::resume::ensure_profile_current(
                    &queue.path,
                    &entry.profile_bindings,
                    connection,
                )?;
                FtpsVfs::connect((**connection).clone(), secrets)
                    .map(|vfs| ResumeProvider::Ftps(Box::new(vfs)))
            }
            Some(BidirectionalQueueEndpoint::Sftp { connection, .. }) => {
                crate::sftp::ensure_resume_profile_current(
                    &queue.path,
                    &entry.profile_bindings,
                    connection,
                )?;
                SftpVfs::connect((**connection).clone(), secrets)
                    .map(|vfs| ResumeProvider::Sftp(Arc::new(vfs)))
            }
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Teilkopie benötigt ein WebDAV-, FTPS- oder SFTP-Profil",
                    "A provider partial copy requires a WebDAV, FTPS, or SFTP profile",
                ),
            )),
        };
        return execute_resumable_copy(
            queue,
            &entry.operation_id,
            plan,
            checkpoint.as_deref(),
            crate::resumable_copy::RunContext {
                sandbox: execution.sandbox.as_deref(),
                cancel,
                connect: Some(Box::new(connect)),
            },
            on_progress,
            pending_completion,
        );
    }
    let generated_source = entry
        .generated_source
        .as_ref()
        .map(|reference| {
            resolve_generated_operation_source(queue, reference, &entry.operation, cancel)
        })
        .transpose()?;
    let preparation_cancel = provider_file_has_ftps_endpoint(&entry.operation).then_some(cancel);
    provider_file_preparation_not_cancelled(preparation_cancel)?;
    let operation_id = entry.operation_id;
    let QueueOperation::ProviderFile {
        kind,
        source,
        target,
        items,
        destination,
        overwrite,
        mut expected_conflicts,
        source_tree_expected,
        mut expected_conflict_proofs,
        keep_both_targets,
        best_effort_commit_expected: _,
        local_copy_new_best_effort_expected,
        copy_new_best_effort_expected,
        replace_best_effort_expected,
        remove_source_best_effort_expected,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Provider-Dateiexecutor erhielt keinen ProviderFile-Eintrag",
                "The provider file executor did not receive a ProviderFile entry",
            ),
        ));
    };

    crate::fileops::guard_local_transfer_roots(
        matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
            .then(|| Path::new(source.root())),
        matches!(target.as_ref(), BidirectionalQueueEndpoint::Local { .. })
            .then(|| Path::new(target.root())),
        kind == FileQueueKind::Move,
        &execution.sandbox,
    )?;
    if matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
        && matches!(target.as_ref(), BidirectionalQueueEndpoint::WebDav { .. })
    {
        crate::validate_interactive_file_transfer_request(
            crate::ProviderKind::Local,
            crate::ProviderKind::WebDav,
            kind == FileQueueKind::Move,
            overwrite,
        )?;
    }
    if kind == FileQueueKind::Copy
        && !overwrite
        && matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
    {
        if let BidirectionalQueueEndpoint::WebDav { connection, .. } = target.as_ref() {
            crate::webdav::ensure_file_profile_current(
                &queue.path,
                &entry.profile_bindings,
                connection,
            )?;
        }
    }
    let queued_source_root = PathBuf::from(source.root());
    let shares_connection_definition = source.shares_connection_definition(&target);
    let Some(source_endpoint) = connect_queue_endpoint_with_credential_attention(
        queue,
        &operation_id,
        &source,
        secrets.clone(),
    )?
    else {
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason: tr(
                "Provider-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt",
                "Provider credentials are unavailable or were rejected",
            )
            .into(),
        });
    };
    if entry.generated_source.is_none()
        && source_endpoint.kind() == crate::ProviderKind::Local
        && crate::generated_source::is_store_path(
            queue._process_lock.root.path(),
            source_endpoint.root(),
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Interne Ergebnisquelle benötigt ihre versiegelte Referenz",
                "The generated source requires its sealed reference",
            ),
        ));
    }
    let Some(independently_connected_target) =
        connect_queue_endpoint_with_credential_attention(queue, &operation_id, &target, secrets)?
    else {
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason: tr(
                "Provider-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt",
                "Provider credentials are unavailable or were rejected",
            )
            .into(),
        });
    };
    let (source, target, shared_session) = bind_connected_queue_endpoints(
        source_endpoint,
        independently_connected_target,
        shares_connection_definition,
        Path::new(target.root()),
    )?;

    let additional_root = [target.root()];
    let source = source.with_queue_owner_with_cancel(
        queue,
        Some(&operation_id),
        if shared_session {
            &additional_root
        } else {
            &[]
        },
        Some(cancel),
    )?;
    let mut target =
        target.with_queue_owner_with_cancel(queue, Some(&operation_id), &[], Some(cancel))?;
    if tracking.verify_ftp_uploads || kind == FileQueueKind::Move {
        // Kopieren darf mit dem Serverbeleg enden. Bevor ein providerübergreifendes
        // Move die Quelle entfernt, muss der Zielinhalt zusätzlich stimmen.
        target.verify_ftp_uploads();
    }
    let source_is_local = source.kind() == crate::ProviderKind::Local;
    let target_is_local = target.kind() == crate::ProviderKind::Local;
    source.validate_interactive_file_transfer(&target, kind == FileQueueKind::Move, overwrite)?;
    let lexical_item_paths = items.into_iter().map(PathBuf::from).collect::<Vec<_>>();
    let source_root = source.root().to_path_buf();
    let item_paths = if source_is_local {
        let (bound_root, bound_items) = crate::fileops::bind_local_file_operation_scope(
            &queued_source_root,
            &lexical_item_paths,
        )?;
        if bound_root != source_root {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Lokaler Quellroot änderte sich bei der descriptor-relativen Bindung",
                    "The local source root changed while it was being bound using file descriptors",
                ),
            ));
        }
        bound_items
    } else {
        lexical_item_paths
    };

    if let Some((held, vfs)) = &generated_source {
        held.ensure_current()?;
        vfs.verified_source_binding_digest()?;
    }
    let crate::InteractiveFileContexts {
        source_vfs,
        target_vfs: interactive_target_vfs,
        target_capabilities: target_capabilities_override,
    } = source.interactive_file_contexts_owned(
        &target,
        &item_paths,
        kind == FileQueueKind::Move,
        overwrite,
        cancel,
        Some(crate::remote_real_mode::InteractiveFileOwner {
            staging: crate::local_staging::StagingOwner {
                queue: queue.path.clone(),
                operation: operation_id.clone(),
            },
            profiles: entry.profile_bindings.clone(),
        }),
    )?;
    let source_vfs: Arc<dyn Vfs> = if let Some((_, vfs)) = &generated_source {
        vfs.clone()
    } else {
        source_vfs
    };
    let current_tree = source_vfs.interactive_source_tree()?;
    if current_tree.as_ref() != source_tree_expected.as_deref() {
        let reason = tr("Der Quellbaum ist neu oder hat sich seit der Vorschau geändert; vor jeder Zielwirkung erneut bestätigen", "The source tree is new or changed since the preview. Confirm again before any destination changes").to_owned();
        queue.require_confirmation(
            &operation_id,
            QueueAttention::SourceTreeChanged {
                reason: reason.clone(),
                confirmation: if is_en() {
                    format!(
                        "TREE {} {}",
                        short_id(&operation_id),
                        current_tree.as_ref().map_or(0, |tree| tree.entries)
                    )
                } else {
                    format!(
                        "BAUM {} {}",
                        short_id(&operation_id),
                        current_tree.as_ref().map_or(0, |tree| tree.entries)
                    )
                },
                current_tree: current_tree.map(Box::new),
            },
        )?;
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason,
        });
    }
    let (target_vfs, target_root): (Arc<dyn Vfs>, PathBuf) = if target.kind()
        == crate::ProviderKind::Local
        && (source.kind() == crate::ProviderKind::Sftp
            || (kind == FileQueueKind::Copy
                && !overwrite
                && matches!(
                    source.kind(),
                    crate::ProviderKind::Ftps
                        | crate::ProviderKind::WebDav
                        | crate::ProviderKind::Smb
                ))) {
        let root = target.root().to_path_buf();
        let local = LocalVfs::rooted(&root)?;
        let local = if source.kind() == crate::ProviderKind::Sftp {
            local.with_required_temp_recovery(&queue.path, &operation_id)
        } else {
            local.with_preferred_temp_recovery(&queue.path, &operation_id)
        };
        (Arc::new(local), root)
    } else {
        (interactive_target_vfs, target.root().to_path_buf())
    };
    let destination = if target_is_local {
        std::fs::canonicalize(destination)?
    } else {
        PathBuf::from(destination)
    };
    if destination != target_root
        || item_paths
            .iter()
            .any(|path| !path.starts_with(&source_root) || path == &source_root)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Provider-Dateipfade verließen den frisch gebundenen Pane-Root",
                "The provider file paths are outside the newly bound pane root",
            ),
        ));
    }
    crate::fileops::verify_keep_both_targets(
        source_vfs.as_ref(),
        target_vfs.as_ref(),
        &item_paths,
        &destination,
        &keep_both_targets,
    )?;
    let current_conflicts = find_recursive_conflicts(
        source_vfs.as_ref(),
        target_vfs.as_ref(),
        &destination,
        &item_paths,
    )?;
    let current_conflict_proofs = if overwrite {
        capture_file_conflict_proofs(target_vfs.as_ref(), &current_conflicts)?
    } else {
        Vec::new()
    };
    expected_conflicts.sort();
    expected_conflict_proofs.sort_by(|left, right| left.path.cmp(&right.path));
    if current_conflicts != expected_conflicts
        || current_conflict_proofs != expected_conflict_proofs
    {
        let reason = tr(
            "Die Provider-Zielkonflikte haben sich seit der Bestätigung geändert",
            "The provider destination conflicts changed since confirmation",
        )
        .to_string();
        queue.require_confirmation(
            &operation_id,
            QueueAttention::ConflictsChanged {
                reason: reason.clone(),
                confirmation: if is_en() {
                    format!(
                        "CONFLICTS {} {}",
                        short_id(&operation_id),
                        current_conflicts.len()
                    )
                } else {
                    format!(
                        "KONFLIKTE {} {}",
                        short_id(&operation_id),
                        current_conflicts.len()
                    )
                },
                current_conflicts,
                current_conflict_proofs,
            },
        )?;
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason,
        });
    }

    let mut all_top_level_targets_missing = true;
    for source_path in &item_paths {
        let name = source_path.file_name().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Dateiquelle besitzt keinen sicheren Namen",
                    "The provider source item has no safe name",
                ),
            )
        })?;
        match target_vfs.stat(
            &keep_both_targets
                .iter()
                .find(|target| Path::new(&target.source) == source_path)
                .map(|target| PathBuf::from(&target.target))
                .unwrap_or_else(|| destination.join(name)),
        ) {
            Ok(_) => all_top_level_targets_missing = false,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    provider_file_preparation_not_cancelled(preparation_cancel)?;
    let prepared_target = source.probe_interactive_file_target(crate::ProviderFileTargetProbe {
        target: &target,
        items: &item_paths,
        kind,
        overwrite,
        skip_conflicts: !overwrite && keep_both_targets.is_empty(),
        inspect_conflicts: false,
        expected_conflicts: Some(&expected_conflicts),
        // Eine bestätigte Copy-/Remove-Wirkung bleibt auch bei später stärkerem
        // No-Replace bestehen. Ihr Entfernen darf nicht still zu Rename werden.
        shared_session: shared_session
            && (source.kind() != crate::ProviderKind::Ftps
                || remove_source_best_effort_expected != Some(true)),
        targets_missing: all_top_level_targets_missing,
        capabilities_override: target_capabilities_override,
    })?;
    provider_file_preparation_not_cancelled(preparation_cancel)?;
    let skip_only = prepared_target.skip_only;
    let source_removal_required = prepared_target.source_removal_required;
    let skipped_stats = prepared_target.skipped_stats;
    let same_namespace_move = prepared_target.rename_only;
    let target_capabilities = prepared_target.capabilities;
    if !skip_only
        && target_is_local
        && require_local_file_commit_confirmation(
            queue,
            &operation_id,
            target_vfs.as_ref(),
            &target_root,
            local_copy_new_best_effort_expected.as_deref(),
        )?
    {
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason: crate::vfs::local_file_commit_limitation().into(),
        });
    }

    if !skip_only
        && target_capabilities.as_ref().is_some_and(|capabilities| {
            !capabilities.copy_new && !capabilities.copy_new_best_effort
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            target_capabilities
                .expect("checked for Some immediately above")
                .blockers
                .join("; "),
        ));
    }
    // Eine Auswahl kann zugleich neue Namen anlegen und vorhandene Einträge ersetzen.
    // Beide Wirkungsklassen werden deshalb unabhängig an die sichtbare Vorschau
    // gebunden. `None` stammt aus einem Alteintrag und gilt nicht als Bestätigung.
    if let Some(capabilities) = target_capabilities.as_ref().filter(|_| !skip_only) {
        let copy_new_best_effort = !capabilities.copy_new && capabilities.copy_new_best_effort;
        let replace_best_effort =
            overwrite && !capabilities.replace && capabilities.replace_best_effort;
        let copy_new_downgraded =
            copy_new_best_effort && copy_new_best_effort_expected != Some(true);
        let replace_downgraded = replace_best_effort && replace_best_effort_expected != Some(true);
        if copy_new_downgraded || replace_downgraded {
            let reason = best_effort_target_reason(
                copy_new_downgraded,
                replace_downgraded,
                (copy_new_downgraded && copy_new_best_effort_expected.is_none())
                    || (replace_downgraded && replace_best_effort_expected.is_none()),
                &capabilities.limitations,
            );
            queue.require_confirmation(
                &operation_id,
                // Eigener Attention-Typ statt `Manual`: Nur so kann die
                // Bestätigung die gebundene Erwartung auf `Some(true)` setzen,
                // ohne dass eine SECRET-Bestätigung dieselbe Wirkung hätte.
                QueueAttention::BestEffortCommitDowngrade {
                    reason: reason.clone(),
                    confirmation: format!("BEST EFFORT {}", short_id(&operation_id)),
                    copy_new_best_effort: copy_new_downgraded,
                    replace_best_effort: replace_downgraded,
                    remove_source_best_effort: false,
                },
            )?;
            return Ok(QueueExecutionResult::AwaitingConfirmation {
                class: QueueOperationClass::File,
                reason,
            });
        }
    }
    if !skip_only
        && overwrite
        && !same_namespace_move
        && target_capabilities
            .as_ref()
            .is_none_or(|capabilities| !capabilities.replace && !capabilities.replace_best_effort)
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr("Ersetzen ist für diese Zielverbindung weder mit Quarantäne noch als bestätigtes Best Effort gebunden", "This destination connection has no bound quarantine or confirmed best-effort path for replacement"),
        ));
    }
    let source_removal_best_effort = if kind == FileQueueKind::Move
        && !same_namespace_move
        && source_removal_required
        && !skip_only
    {
        let source_capabilities = source.probe_file_source_removal_capabilities()?;
        provider_file_preparation_not_cancelled(preparation_cancel)?;
        if !source_capabilities.remove_source && !source_capabilities.remove_source_best_effort {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr("Die Zielkopie wäre möglich, aber die Quellentfernung ist für diese Verbindung weder provideratomar noch als begrenzter Best-Effort-Pfad verfügbar; Move wurde nicht zu Copy abgeschwächt", "Copying to the destination would be possible, but this connection cannot remove the source through an atomic provider operation or a bounded best-effort path. The move was not changed to a copy"),
            ));
        }
        let remove_source_best_effort =
            !source_capabilities.remove_source && source_capabilities.remove_source_best_effort;
        if remove_source_best_effort && remove_source_best_effort_expected != Some(true) {
            let reason = if is_en() {
                format!(
                "Nothing was moved. The server cannot verifiably remove the source file after copying. The source file may remain, and we cannot reliably check afterward whether it was removed (best-effort execution). Source limitations: {}",
                source_capabilities.limitations.join("; ")
            )
            } else {
                format!(
                "Nichts verschoben: Der Server kann die Quelldatei nach dem Kopieren nicht nachweislich entfernen. Sie kann deshalb stehen bleiben, und ob sie wirklich weg ist, lässt sich hinterher nicht sicher sagen (Ausführungsklasse Best Effort). Grenzen der Quelle: {}",
                source_capabilities.limitations.join("; ")
            )
            };
            queue.require_confirmation(
                &operation_id,
                QueueAttention::BestEffortCommitDowngrade {
                    reason: reason.clone(),
                    confirmation: format!("BEST EFFORT {}", short_id(&operation_id)),
                    copy_new_best_effort: false,
                    replace_best_effort: false,
                    remove_source_best_effort: true,
                },
            )?;
            return Ok(QueueExecutionResult::AwaitingConfirmation {
                class: QueueOperationClass::File,
                reason,
            });
        }
        if !remove_source_best_effort && remove_source_best_effort_expected == Some(true) {
            // Auch eine scheinbare Hochstufung ist ein anderer frisch verbundener
            // Providervertrag. Der persistierte Auftrag darf ihn nicht still gegen
            // die bestätigte Vorschau austauschen.
            return Err(crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::PlanDrift,
                tr("Die bestätigte Best-Effort-Klasse der Move-Quellentfernung stimmt nicht mehr mit der frischen Providerfähigkeit überein", "The confirmed best-effort class for removing the source of the move no longer matches the provider's current capabilities"),
            ));
        }
        remove_source_best_effort
    } else {
        false
    };

    provider_file_preparation_not_cancelled(preparation_cancel)?;

    let best_effort_replace = overwrite
        && target_capabilities
            .as_ref()
            .is_some_and(|capabilities| !capabilities.replace && capabilities.replace_best_effort);
    if best_effort_replace {
        validate_best_effort_file_replacements(
            source_vfs.as_ref(),
            target_vfs.as_ref(),
            &destination,
            &item_paths,
        )?;
    }

    let target_copy_new_best_effort = target_capabilities
        .as_ref()
        .is_some_and(|capabilities| !capabilities.copy_new && capabilities.copy_new_best_effort);
    let target_replace_best_effort = overwrite
        && target_capabilities
            .as_ref()
            .is_some_and(|capabilities| !capabilities.replace && capabilities.replace_best_effort);
    let audit_context = ProviderAuditContext {
        source_provider: Some(source.kind()),
        target_provider: target.kind(),
        execution_class: if source.kind() == crate::ProviderKind::Sftp {
            ProviderAuditExecutionClass::BestEffort
        } else {
            provider_file_audit_class(
                target_capabilities.as_ref(),
                overwrite,
                source_removal_best_effort,
            )
        },
        source_removal_best_effort_expected: source_removal_best_effort,
        target_copy_new_best_effort_expected: target_copy_new_best_effort,
        target_replace_best_effort_expected: target_replace_best_effort,
        source_removal_best_effort_actual: None,
        target_copy_new_best_effort_actual: None,
        target_replace_best_effort_actual: None,
    };
    queue.mark_running(&operation_id)?;
    let audit_operation = match kind {
        FileQueueKind::Copy => "provider_copy",
        FileQueueKind::Move => "provider_move",
    };
    queue.append_file_audit(
        &operation_id,
        audit_operation,
        "started",
        &Progress::default(),
        &audit_context,
        None,
    )?;
    if cancel.is_cancelled() {
        let progress = Progress {
            phase: "cancelled".into(),
            ..Progress::default()
        };
        queue.append_file_audit(
            &operation_id,
            audit_operation,
            "cancelled",
            &progress,
            &audit_context,
            None,
        )?;
        queue.cancel(&operation_id, progress)?;
        return Ok(QueueExecutionResult::File(OpStats {
            cancelled: true,
            ..OpStats::default()
        }));
    }
    let replacement_run =
        if overwrite && !target_is_local && !best_effort_replace && !current_conflicts.is_empty() {
            match quarantine_provider_file_conflicts(
                target_vfs.as_ref(),
                &target_root,
                &current_conflicts,
                &expected_conflict_proofs,
                cancel,
                recovery,
            ) {
                Ok(run) => Some(run),
                Err(error) => {
                    let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
                    let _ = queue.append_file_audit(
                        &operation_id,
                        audit_operation,
                        "failed",
                        &Progress::default(),
                        &failed_audit_context,
                        recovery.as_ref(),
                    );
                    return Err(error);
                }
            }
        } else {
            None
        };
    let policy = if overwrite && (target_is_local || best_effort_replace) {
        OverwritePolicy::Overwrite
    } else {
        // Abgesicherte Remote-Ersetzungen sind vorab manifestiert aus dem Zielnamen
        // geparkt. `Skip` erlaubt danach das Zusammenführen vorhandener Ordner,
        // ersetzt aber keine spät auftauchende, unbestätigte Kollision. Der getrennt
        // bestätigte Best-Effort-Weg geht dagegen mit `Overwrite` in die einzelne
        // Dateioperation; dort erfolgen frischer Zielcheck und genau eine Mutation.
        OverwritePolicy::Skip
    };
    if replacement_run.is_some() && cancel.is_cancelled() {
        let error = provider_cancel_after_parking_error(recovery.as_ref());
        let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
        let _ = queue.append_file_audit(
            &operation_id,
            audit_operation,
            "failed",
            &Progress::default(),
            &failed_audit_context,
            recovery.as_ref(),
        );
        return Err(error);
    }
    let mut queue_progress = QueueProgress::new(queue, &operation_id, cancel, on_progress);
    let result = {
        let mut callback = |progress: &Progress| {
            queue_progress.report(progress);
        };
        let request = FileOperationRequest {
            src: source_vfs.as_ref(),
            dst: target_vfs.as_ref(),
            items: &item_paths,
            dst_dir: &destination,
            policy,
            sandbox: &execution.sandbox,
        };
        if skip_only {
            // Der frische Konfliktvergleich ist abgeschlossen. Dieser terminale
            // Weg ruft keine VFS-Mutation auf, auch wenn ein Ziel danach verschwindet.
            Ok(skipped_stats)
        } else {
            match kind {
                FileQueueKind::Copy => crate::fileops::copy_items_with_targets_tracked(
                    request,
                    crate::fileops::FileTransferBindings {
                        targets: &keep_both_targets,
                        replacements: Some(&expected_conflict_proofs),
                        skipped_targets: (!overwrite && keep_both_targets.is_empty())
                            .then_some(current_conflicts.as_slice()),
                    },
                    cancel,
                    &mut callback,
                    actuals,
                ),
                FileQueueKind::Move => crate::fileops::move_items_with_targets_tracked(
                    request,
                    crate::fileops::FileTransferBindings {
                        targets: &keep_both_targets,
                        replacements: Some(&expected_conflict_proofs),
                        skipped_targets: (!overwrite && keep_both_targets.is_empty())
                            .then_some(current_conflicts.as_slice()),
                    },
                    same_namespace_move && source.kind() == crate::ProviderKind::Ftps,
                    cancel,
                    &mut callback,
                    actuals,
                ),
            }
        }
    };
    let (latest, mut persistence_error) = queue_progress.finish();
    // Nur der nichtterminale Fehlerweg erzwingt einen letzten Zwischenstand. Bei
    // Erfolg schreibt der anschließende Queueabschluss die endgültigen Zähler direkt.
    if result.is_err() && !file_progress_is_terminal(&latest) {
        flush_latest_file_progress(queue, &operation_id, &latest, &mut persistence_error);
    }
    if let Some(error) = persistence_error {
        let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
        let _ = queue.append_file_audit_with_temp_paths(
            &operation_id,
            audit_operation,
            "failed",
            &latest,
            &failed_audit_context,
            FileAuditRecovery {
                provider: recovery.as_ref(),
                temp_paths: &actuals.temp_recovery_paths,
                retained_backups: &actuals.retained_backup_paths,
            },
        );
        return Err(possible_mutation_progress_error(error, &result));
    }
    let mut stats = match result {
        Ok(stats) => stats,
        Err(error) => {
            let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
            let _ = queue.append_file_audit_with_temp_paths(
                &operation_id,
                audit_operation,
                "failed",
                &latest,
                &failed_audit_context,
                FileAuditRecovery {
                    provider: recovery.as_ref(),
                    temp_paths: &actuals.temp_recovery_paths,
                    retained_backups: &actuals.retained_backup_paths,
                },
            );
            let error = if target_vfs.additive_content_target_only() {
                crate::error::with_recovery_context(error, &[], &[&destination])
            } else {
                error
            };
            return Err(error_with_provider_file_recovery(error, recovery.as_ref()));
        }
    };
    stats
        .source_read_limitations
        .extend(source.interactive_file_read_limitations());
    if let Some(tree) = &stats.source_tree {
        stats.source_read_limitations.extend(tree.limitations());
    }
    if stats.cancelled && replacement_run.is_some() {
        let error = provider_cancel_after_parking_error(recovery.as_ref());
        let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
        let _ = queue.append_file_audit_with_temp_paths(
            &operation_id,
            audit_operation,
            "failed",
            &latest,
            &failed_audit_context,
            FileAuditRecovery {
                provider: recovery.as_ref(),
                temp_paths: &actuals.temp_recovery_paths,
                retained_backups: &actuals.retained_backup_paths,
            },
        );
        return Err(error);
    }
    if let Some(run) = replacement_run.as_ref() {
        if let Err(failure) =
            complete_quarantine_run_if_matches(target_vfs.as_ref(), &run.root, run.manifest_digest)
        {
            let error = match failure {
                MutationFailure::Unchanged(error) => crate::error::coded_error(
                    error.kind(),
                    crate::error::ErrorCode::PlanDrift,
                    if is_en() {
                        format!(
                        "The provider quarantine run could not be completed because its manifest changed: {error}"
                    )
                    } else {
                        format!(
                        "Der Provider-Quarantänelauf konnte wegen eines geänderten Manifests nicht abgeschlossen werden: {error}"
                    )
                    },
                ),
                MutationFailure::OutcomeUnclear(error) => crate::error::coded_error(
                    error.kind(),
                    crate::error::ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The outcome of content-bound completion of the provider quarantine run is unclear: {error}"
                    )
                    } else {
                        format!(
                        "Der inhaltsgebundene Abschluss des Provider-Quarantänelaufs hat einen unklaren Ausgang: {error}"
                    )
                    },
                ),
            };
            let failed_audit_context = audit_context_with_actuals(audit_context, actuals);
            let _ = queue.append_file_audit_with_temp_paths(
                &operation_id,
                audit_operation,
                "failed",
                &latest,
                &failed_audit_context,
                FileAuditRecovery {
                    provider: recovery.as_ref(),
                    temp_paths: &actuals.temp_recovery_paths,
                    retained_backups: &actuals.retained_backup_paths,
                },
            );
            return Err(error_with_provider_file_recovery(error, recovery.as_ref()));
        }
    }
    if !stats.cancelled && stats.temp_recovery_paths.is_empty() {
        source.finish_ftps_intents()?;
        target.finish_ftps_intents()?;
    } else {
        for path in staging_recovery_paths(queue, &operation_id)? {
            if !stats.temp_recovery_paths.contains(&path) {
                stats.temp_recovery_paths.push(path.clone());
            }
            if !actuals.temp_recovery_paths.contains(&path) {
                actuals.temp_recovery_paths.push(path);
            }
        }
    }
    if stats.cancelled
        && (target.kind() == crate::ProviderKind::Ftps
            || (kind == FileQueueKind::Move && source.kind() == crate::ProviderKind::Ftps))
        && !stats.temp_recovery_paths.is_empty()
    {
        return Err(crate::error::with_recovery_paths(crate::coded_error(io::ErrorKind::Interrupted, crate::ErrorCode::OutcomeUnclear,
            tr("FTPS-Abbruch erhält mögliche Teilwirkungen; Ziel und STOU-Reste manuell prüfen, nicht wiederholen", "Cancelling FTPS leaves any partial changes in place. Check the destination and leftover STOU files manually. Do not retry")), &stats.temp_recovery_paths));
    }
    if let Some(reference) = &entry.generated_source {
        stats
            .source_read_limitations
            .extend(reference.issues.iter().map(|issue| {
                if is_en() {
                    format!("Local preparation stage: {} — {}", issue.path, issue.reason)
                } else {
                    format!("Lokale Ergebnisphase: {} — {}", issue.path, issue.reason)
                }
            }));
        stats.skipped = stats.skipped.saturating_add(
            reference
                .issues
                .iter()
                .filter(|issue| issue.content_omitted)
                .count() as u64,
        );
    }
    drop(generated_source);
    complete_file_queue_entry(
        queue,
        &operation_id,
        latest,
        stats,
        audit_operation,
        audit_context,
        pending_completion,
    )
}

fn provider_file_has_ftps_endpoint(operation: &QueueOperation) -> bool {
    matches!(operation, QueueOperation::ProviderFile { source, target, .. }
        if matches!(source.as_ref(), BidirectionalQueueEndpoint::Ftps { .. })
            || matches!(target.as_ref(), BidirectionalQueueEndpoint::Ftps { .. }))
}

fn provider_file_preparation_not_cancelled(cancel: Option<&Cancel>) -> io::Result<()> {
    if cancel.is_some_and(Cancel::is_cancelled) {
        Err(crate::error::coded_error(
            io::ErrorKind::Interrupted,
            crate::ErrorCode::Interrupted,
            tr(
                "Provider-Dateivorbereitung wurde abgebrochen",
                "Provider file preparation was cancelled",
            ),
        ))
    } else {
        Ok(())
    }
}

fn bind_connected_queue_endpoints(
    source: ProviderEndpoint,
    independently_connected_target: ProviderEndpoint,
    shares_connection_definition: bool,
    target_root: &Path,
) -> io::Result<(ProviderEndpoint, ProviderEndpoint, bool)> {
    // Nur `connect()` darf Credential-Attention auslösen. Diese getrennte Phase
    // bindet lebende Namespace- und Rootidentitäten; PermissionDenied und andere
    // Fehler bleiben deshalb unverändert und können keine SECRET-Schleife starten.
    let same_runtime_namespace =
        source.shares_runtime_namespace(&independently_connected_target)?;
    let shared_session = same_runtime_namespace
        && shares_connection_definition
        && source.shares_connection_mapping(&independently_connected_target);
    let target = if shared_session {
        source.with_root(target_root)?
    } else {
        independently_connected_target
    };
    Ok((source, target, shared_session))
}

struct LiveProviderQuarantineRun {
    root: PathBuf,
    manifest_digest: [u8; 32],
    _lease: crate::quarantine::QuarantineLease,
}

impl std::fmt::Debug for LiveProviderQuarantineRun {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LiveProviderQuarantineRun")
            .field("root", &self.root)
            .finish()
    }
}

impl std::ops::Deref for LiveProviderQuarantineRun {
    type Target = PathBuf;

    fn deref(&self) -> &Self::Target {
        &self.root
    }
}

fn quarantine_provider_file_conflicts(
    vfs: &dyn crate::Vfs,
    root: &Path,
    conflicts: &[String],
    expected_proofs: &[FileConflictProof],
    cancel: &Cancel,
    recovery: &mut Option<ProviderFileRecovery>,
) -> io::Result<LiveProviderQuarantineRun> {
    if !vfs.supports_create_dir_with_removal_proof()
        || !vfs.supports_rename_noreplace_if_matches_in_bound_parents()
        || !vfs.supports_replace_file_if_content_matches()
    {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr("Provider-Quarantäne benötigt atomar gebundene Ordneranlagen, ein bedingtes Rename mit beiden gebundenen Elternordnern und inhaltsgebundene Manifestwechsel", "Provider quarantine requires atomically bound folder creation, conditional rename with both parent folders bound, and content-bound manifest replacement"),
        ));
    }
    if cancel.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr(
                "Dateioperation wurde vor dem Anlegen der Provider-Quarantäne abgebrochen",
                "The file operation was cancelled before creating provider quarantine",
            ),
        ));
    }
    let mut current_proofs = capture_file_conflict_proofs(vfs, conflicts)?;
    let mut expected_proofs = expected_proofs.to_vec();
    current_proofs.sort_by(|left, right| left.path.cmp(&right.path));
    expected_proofs.sort_by(|left, right| left.path.cmp(&right.path));
    if current_proofs != expected_proofs
        || conflicts.len() != expected_proofs.len()
        || conflicts
            .iter()
            .any(|path| !expected_proofs.iter().any(|proof| proof.path == *path))
    {
        return Err(crate::error::coded_error(
            io::ErrorKind::AlreadyExists,
            crate::error::ErrorCode::PlanDrift,
            tr("Die bestätigten Provider-Konflikte änderten sich vor dem Anlegen der Quarantäne; kein Ziel wurde verschoben", "The confirmed provider conflicts changed before quarantine creation. No destination was moved"),
        ));
    }
    let mut unique_paths = HashSet::with_capacity(conflicts.len());
    let mut prepared = Vec::with_capacity(conflicts.len());
    for conflict in conflicts {
        if !unique_paths.insert(conflict.as_str()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Konfliktliste enthält einen Pfad mehrfach",
                    "The provider conflict list contains a duplicate path",
                ),
            ));
        }
        let source = PathBuf::from(conflict);
        crate::fileops::path_to_utf8(&source)?;
        let matches = expected_proofs
            .iter()
            .filter(|proof| proof.path == *conflict)
            .collect::<Vec<_>>();
        let [expected] = matches.as_slice() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Konflikt besitzt keinen genau zugeordneten Identitätsbeleg",
                    "The provider conflict lacks its exact identity record",
                ),
            ));
        };
        let relative = source
            .strip_prefix(root)
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Provider-Konflikt verlässt den gebundenen Zielroot",
                        "The provider conflict is outside the bound destination root",
                    ),
                )
            })?
            .to_path_buf();
        if relative.as_os_str().is_empty()
            || relative
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Konflikt besitzt keinen sicheren relativen Pfad",
                    "The provider conflict has no safe relative path",
                ),
            ));
        }
        if expected.is_symlink || (!expected.is_file && !expected.is_dir) {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                tr(
                    "Symlink oder Spezialdatei darf nicht als Provider-Konflikt ersetzt werden",
                    "A symlink or special file cannot be replaced as a provider conflict",
                ),
            ));
        }
        let expected_name = source
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| {
                crate::error::coded_error(
                    io::ErrorKind::InvalidData,
                    crate::error::ErrorCode::InvalidData,
                    tr(
                        "Provider-Konfliktname ist nicht eindeutig als UTF-8 darstellbar",
                        "The provider conflict name cannot be represented unambiguously in UTF-8",
                    ),
                )
            })?;
        if expected.raw_name != expected_name.as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Konfliktname und Identitätsbeleg gehören nicht zusammen",
                    "The provider conflict name and identity record do not match",
                ),
            ));
        }
        let conditional_proof = crate::vfs::ProofListEntry {
            entry: crate::Entry {
                name: expected_name.to_owned(),
                is_dir: expected.is_dir,
                is_file: expected.is_file,
                is_symlink: expected.is_symlink,
                size: expected.size,
                mtime: expected.mtime,
                created: None,
                owner: None,
                group: None,
                extension: None,
                mode: expected.mode,
                device: expected.device,
                inode: expected.inode,
                inode_high: None,
                hard_links: None,
            },
            raw_name: expected.raw_name.clone(),
            safely_decoded: true,
            provider_token: expected.provider_token.clone(),
        };
        let source_parent = source.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Provider-Konflikt besitzt keinen Quell-Elternordner",
                    "The provider conflict has no source parent folder",
                ),
            )
        })?;
        let source_parent_identity = vfs.root_identity(source_parent)?;
        prepared.push((source, relative, conditional_proof, source_parent_identity));
    }

    // Hashen und vollständige Listings können lange dauern. Ein inzwischen
    // gesetzter Abbruch muss deshalb genau an dieser letzten mutationsfreien Grenze
    // erneut wirken. Ab dem folgenden `ensure_quarantine_root` wäre bereits ein
    // sichtbarer Providername entstanden und nur noch Recovery ehrlich.
    if cancel.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr("Dateioperation wurde nach der Konfliktprüfung vor dem Anlegen der Provider-Quarantäne abgebrochen", "The file operation was cancelled after the conflict check and before creating provider quarantine"),
        ));
    }

    // Erst nachdem die gesamte Menge geprüft ist, darf der erste Quarantänename
    // entstehen. Ein später ungültiger Pfad darf keine frühen Probe- oder Laufreste
    // und erst recht keine bereits geparkten Vorgänger hinterlassen.
    let base = root.join(".doppeldecker-quarantine");
    // Die Namensreservierung ist rein lesend und gehört noch vor den ersten
    // Recoveryzustand. Erst danach kann die Basisanlage sichtbar werden.
    let run = reserve_quarantine_run_name(vfs, &base)?;
    let base_proof = ensure_provider_quarantine_base(vfs, root, &base, recovery)?;
    let base_recovery = recovery.clone();
    *recovery = Some(ProviderFileRecovery {
        quarantine_run: crate::fileops::path_to_utf8(&run)?,
        parked_entries: 0,
    });
    let run_proof = match vfs.create_dir_with_removal_proof(&run) {
        Ok(Some(proof)) => proof_for_path(proof, &run)?,
        Ok(None) => {
            return Err(crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The provider could not atomically bind the new quarantine run to its identity. The run was left untouched. Recovery path: {}",
                    run.display()
                )
                } else {
                    format!(
                    "Der Provider konnte den neuen Quarantänelauf nicht atomar an seine Identität binden. Er bleibt unangetastet. Recoverypfad: {}",
                    run.display()
                )
                },
            ));
        }
        Err(MutationFailure::Unchanged(error)) => {
            // Der Provider garantiert für diese Fehlerklasse, dass kein Laufname
            // entstand. Der Lauf-Recoveryzustand verschwindet deshalb. Wurde die
            // Basis unmittelbar davor sichtbar neu angelegt, bleibt aber genau
            // dieser getrennte Basiszustand erhalten.
            *recovery = base_recovery;
            return Err(error);
        }
        Err(MutationFailure::OutcomeUnclear(error)) => {
            // Hier kann der Laufname bereits sichtbar sein. Ohne gebundenen
            // Aufräumvertrag bleibt er stehen und der zuvor gesetzte Recoverypfad
            // muss bis in Queue, Audit und Oberfläche erhalten bleiben.
            return Err(crate::error::coded_error(
                error.kind(),
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "Creating the provider quarantine run reported an error after a possible change ({error}). The possible run was left untouched. Recovery path: {}",
                    run.display()
                )
                } else {
                    format!(
                    "Das Anlegen des Provider-Quarantänelaufs meldete einen Fehler nach möglicher Wirkung ({error}). Der mögliche Lauf blieb unangetastet. Recoverypfad: {}",
                    run.display()
                )
                },
            ));
        }
    };
    crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(&base)).map_err(|sync_error| {
        crate::error::coded_error(
            sync_error.kind(),
            crate::error::ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The quarantine run was visibly created, but its parent folder could not be confirmed ({sync_error}). Recovery path: {}",
                run.display()
            ) } else { format!(
                "Der Quarantänelauf wurde sichtbar angelegt, aber sein Elternordner konnte nicht bestätigt werden ({sync_error}). Recoverypfad: {}",
                run.display()
            ) },
        )
    })?;
    let run_proof = require_same_bound_directory(
        vfs,
        &base,
        &run,
        &run_proof,
        tr("Quarantänelauf", "Quarantine run"),
    )?;
    let run_identity = vfs.root_identity(&run).map_err(|error| {
        crate::error::coded_error(
            io::ErrorKind::Other,
            crate::error::ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The bound quarantine run lost its identity before manifest creation ({error}). Recovery path: {}",
                run.display()
            ) } else { format!(
                "Der gebundene Quarantänelauf verlor vor dem Manifest seine Identität ({error}). Recoverypfad: {}",
                run.display()
            ) },
        )
    })?;
    let run_proof = require_same_bound_directory(
        vfs,
        &base,
        &run,
        &run_proof,
        tr(
            "Quarantänelauf vor Manifest",
            "Quarantine run before manifest creation",
        ),
    )?;
    // Der Basisbeleg bleibt absichtlich bis zur gebundenen Lauf-Rückleseprüfung
    // erhalten. Wird die Basis ausgetauscht, kann derselbe Laufbeleg am bestätigten
    // Pfad nicht erneut erscheinen.
    require_same_bound_directory(
        vfs,
        root,
        &base,
        &base_proof,
        tr("Quarantänebasis", "Quarantine base"),
    )?;
    let started =
        crate::quarantine::start_quarantine_run_with_proof(vfs, &run, root, &run_identity)?;
    let lease = started.lease;
    let mut manifest_digest = started.payload_digest;
    for (source, relative, conditional_proof, source_parent_identity) in prepared {
        let parked = run.join(&relative);
        let relative_parent = relative.parent().unwrap_or_else(|| Path::new(""));
        let (parked_parent, _parked_parent_proof) =
            ensure_bound_park_parent(vfs, &run, &run_proof, relative_parent, recovery.as_ref())?;
        let parked_parent_identity = vfs.root_identity(&parked_parent).map_err(|error| {
            crate::error::coded_error(
                error.kind(),
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "The quarantine parent folder could not be identified before the identity-bound move into quarantine ({error}). Recovery path: {}",
                    run.display()
                ) } else { format!(
                    "Der Quarantäne-Elternordner konnte vor dem gebundenen Park-Rename nicht identifiziert werden ({error}). Recoverypfad: {}",
                    run.display()
                ) },
            )
        })?;
        let intent = record_quarantine_intent_with_proof(
            vfs,
            &run,
            &relative,
            conditional_proof.entry.is_dir,
            QuarantineReason::Replaced,
            manifest_digest,
        )
        .map_err(|failure| match failure {
            MutationFailure::Unchanged(error) => crate::error::coded_error(
                error.kind(),
                crate::error::ErrorCode::PlanDrift,
                if is_en() { format!(
                    "The quarantine manifest changed before the next provider claim. This conflicting item was not moved ({error}). Recovery path: {}",
                    run.display()
                ) } else { format!(
                    "Das Quarantänemanifest änderte sich vor dem nächsten Provider-Claim; dieser Konflikt wurde nicht verschoben ({error}). Recoverypfad: {}",
                    run.display()
                ) },
            ),
            MutationFailure::OutcomeUnclear(error) => crate::error::coded_error(
                error.kind(),
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "The outcome of the content-bound manifest update is unclear ({error}). Recovery path: {}",
                    run.display()
                ) } else { format!(
                    "Der inhaltsgebundene Manifestwechsel hat einen unklaren Ausgang ({error}). Recoverypfad: {}",
                    run.display()
                ) },
            ),
        })?;
        manifest_digest = intent.payload_digest;
        let source_parent = source.parent().expect("validated before the change");
        if let Err(rename_error) =
            vfs.rename_noreplace_if_matches_in_bound_parents(BoundParentsRenameRequest {
                from: &source,
                to: &parked,
                expected: &conditional_proof,
                from_parent: source_parent,
                expected_from_parent: &source_parent_identity,
                to_parent: &parked_parent,
                expected_to_parent: &parked_parent_identity,
                required_content: Some(BoundContentDigest {
                    path: &intent.manifest_path,
                    digest: intent.payload_digest,
                }),
            })
        {
            return Err(crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The conflicting item or one of its two parent folders was replaced just before the identity-bound move into quarantine, or the provider cannot hold the identities through the operation ({rename_error}). The current conflicting name was left untouched. Previously moved items may already be in the quarantine run. Recovery paths: current destination path: {}; quarantine run: {}",
                    source.display(),
                    run.display(),
                )
                } else {
                    format!(
                    "Der Provider-Konflikt oder einer seiner beiden Elternordner wurde unmittelbar vor dem gebundenen Park-Rename ausgetauscht, oder der Provider kann die Identitäten nicht bis zur Wirkung halten ({rename_error}). Der aktuelle Konfliktname blieb unangetastet; zuvor geparkte Einträge können bereits im Lauf liegen. Recoverypfade: aktueller Zielpfad: {}; Quarantänelauf: {}",
                    source.display(),
                    run.display(),
                )
                },
            ));
        }
        if let Some(state) = recovery.as_mut() {
            state.parked_entries = state.parked_entries.saturating_add(1);
        }
        if let Some(parent) = source.parent() {
            crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(parent)).map_err(|sync_error| {
                crate::error::coded_error(
                    io::ErrorKind::Other,
                    crate::error::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "The confirmed conflicting item was moved into quarantine at {}, but the destination parent folder could not be synced ({sync_error}). Recovery paths: former destination path: {}; quarantined item: {}",
                        parked.display(),
                        source.display(),
                        parked.display(),
                    ) } else { format!(
                        "Der bestätigte Provider-Konflikt wurde nach {} geparkt, aber der Ziel-Elternordner konnte nicht synchronisiert werden ({sync_error}). Recoverypfade: früherer Zielpfad: {}; geparkter Eintrag: {}",
                        parked.display(),
                        source.display(),
                        parked.display(),
                    ) },
                )
            })?;
        }
        if let Some(parent) = parked.parent() {
            crate::local_fs::accept_windows_dir_sync_gap(vfs.sync_dir(parent)).map_err(|sync_error| {
                crate::error::coded_error(
                    io::ErrorKind::Other,
                    crate::error::ErrorCode::OutcomeUnclear,
                    if is_en() { format!(
                        "The confirmed conflicting item was moved into quarantine at {}, but the quarantine parent folder could not be synced ({sync_error}). Recovery paths: former destination path: {}; quarantined item: {}",
                        parked.display(),
                        source.display(),
                        parked.display(),
                    ) } else { format!(
                        "Der bestätigte Provider-Konflikt wurde nach {} geparkt, aber der Quarantäne-Elternordner konnte nicht synchronisiert werden ({sync_error}). Recoverypfade: früherer Zielpfad: {}; geparkter Eintrag: {}",
                        parked.display(),
                        source.display(),
                        parked.display(),
                    ) },
                )
            })?;
        }
    }
    Ok(LiveProviderQuarantineRun {
        root: run,
        manifest_digest,
        _lease: lease,
    })
}

fn ensure_provider_quarantine_base(
    vfs: &dyn Vfs,
    parent: &Path,
    base: &Path,
    recovery: &mut Option<ProviderFileRecovery>,
) -> io::Result<crate::vfs::ProofListEntry> {
    if let Some(proof) =
        listed_bound_directory(vfs, parent, base, tr("Quarantänebasis", "Quarantine base"))?
    {
        *recovery = None;
        return Ok(proof);
    }

    *recovery = Some(ProviderFileRecovery {
        quarantine_run: crate::fileops::path_to_utf8(base)?,
        parked_entries: 0,
    });
    let proof = match vfs.create_dir_with_removal_proof(base) {
        Ok(Some(proof)) => proof_for_path(proof, base)?,
        Ok(None) => {
            return Err(crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The provider could not atomically bind the new quarantine base to its identity. The base was left untouched. Recovery path: {}",
                    base.display()
                )
                } else {
                    format!(
                    "Der Provider konnte die neue Quarantänebasis nicht atomar an ihre Identität binden. Sie bleibt unangetastet. Recoverypfad: {}",
                    base.display()
                )
                },
            ));
        }
        Err(MutationFailure::Unchanged(error)) if error.kind() == io::ErrorKind::AlreadyExists => {
            *recovery = None;
            return listed_bound_directory_with_case_alias(
                vfs,
                parent,
                base,
                tr("Quarantänebasis", "Quarantine base"),
                true,
            )?
            .ok_or(error);
        }
        Err(MutationFailure::Unchanged(error)) => {
            // Nur diese Providerklasse garantiert, dass der Basisname nicht
            // entstand. Darum darf ausschließlich hier der vorbereitete
            // Recoverydatensatz wieder verschwinden.
            *recovery = None;
            return Err(error);
        }
        Err(MutationFailure::OutcomeUnclear(error)) => {
            return Err(crate::error::coded_error(
                error.kind(),
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "Creating the provider quarantine base reported an error after a possible change ({error}). The possible folder was left untouched. Recovery path: {}",
                    base.display()
                )
                } else {
                    format!(
                    "Das Anlegen der Provider-Quarantänebasis meldete einen Fehler nach möglicher Wirkung ({error}). Der mögliche Ordner blieb unangetastet. Recoverypfad: {}",
                    base.display()
                )
                },
            ));
        }
    };
    vfs.sync_dir(parent).map_err(|sync_error| {
        crate::error::coded_error(
            sync_error.kind(),
            crate::error::ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The provider quarantine base was visibly created at {}, but its parent folder could not be confirmed ({sync_error}). Recovery path: {}",
                base.display(),
                base.display()
            ) } else { format!(
                "Die Provider-Quarantänebasis wurde unter {} sichtbar angelegt, aber ihr Elternordner konnte nicht bestätigt werden ({sync_error}). Recoverypfad: {}",
                base.display(),
                base.display()
            ) },
        )
    })?;
    require_same_bound_directory(
        vfs,
        parent,
        base,
        &proof,
        tr("Quarantänebasis", "Quarantine base"),
    )
}

fn proof_for_path(
    mut proof: crate::vfs::ProofListEntry,
    path: &Path,
) -> io::Result<crate::vfs::ProofListEntry> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            crate::error::coded_error(
                io::ErrorKind::InvalidData,
                crate::error::ErrorCode::InvalidData,
                tr(
                    "Provider-Beleg besitzt keinen sicher dekodierbaren Namen",
                    "The name in the provider record cannot be decoded safely",
                ),
            )
        })?;
    proof.entry.name = name.to_owned();
    proof.raw_name = name.as_bytes().to_vec();
    proof.safely_decoded = true;
    Ok(proof)
}

fn listed_bound_directory(
    vfs: &dyn Vfs,
    parent: &Path,
    path: &Path,
    role: &str,
) -> io::Result<Option<crate::vfs::ProofListEntry>> {
    listed_bound_directory_with_case_alias(vfs, parent, path, role, false)
}

fn listed_bound_directory_with_case_alias(
    vfs: &dyn Vfs,
    parent: &Path,
    path: &Path,
    role: &str,
    allow_case_alias: bool,
) -> io::Result<Option<crate::vfs::ProofListEntry>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                if is_en() {
                    format!("{role} has no safe name")
                } else {
                    format!("{role} besitzt keinen sicheren Namen")
                },
            )
        })?;
    let listing = vfs.list_complete(parent)?;
    if !listing.complete || listing.entries.iter().any(|entry| !entry.safely_decoded) {
        return Err(crate::error::coded_error(
            io::ErrorKind::InvalidData,
            crate::error::ErrorCode::InvalidData,
            if is_en() {
                format!("{role} requires a complete, safely decoded listing of its parent folder")
            } else {
                format!("{role} benötigt ein vollständiges, sicher dekodiertes Elternlisting")
            },
        ));
    }
    // Exakte Namen haben Vorrang, auch wenn das Dateisystem `docs` und `Docs`
    // nebeneinander hält. Eine andere Schreibweise wird erst nach EEXIST bei der
    // tatsächlichen Anlage oder beim Readback eines bereits gebundenen Ordners
    // berücksichtigt; eine angenommene Provider-/Mountklasse genügt dafür nicht.
    let has_exact = listing
        .entries
        .iter()
        .any(|entry| entry.raw_name == name.as_bytes());
    let mut matches = listing.entries.into_iter().filter(|entry| {
        entry.raw_name == name.as_bytes()
            || (allow_case_alias && !has_exact && entry.entry.name.eq_ignore_ascii_case(name))
    });
    let Some(found) = matches.next() else {
        return Ok(None);
    };
    if matches.next().is_some() || !found.entry.is_dir || found.entry.is_symlink {
        return Err(crate::error::coded_error(
            io::ErrorKind::InvalidData,
            crate::error::ErrorCode::InvalidData,
            if is_en() {
                format!("{role} is not an unambiguous folder without symlinks")
            } else {
                format!("{role} ist kein eindeutiger, symlinkfreier Ordner")
            },
        ));
    }
    Ok(Some(found))
}

fn same_bound_directory(
    expected: &crate::vfs::ProofListEntry,
    current: &crate::vfs::ProofListEntry,
) -> bool {
    let stable_identity = match (&expected.provider_token, &current.provider_token) {
        (Some(expected), Some(current)) => expected == current,
        _ => match (
            expected.entry.device,
            expected.entry.inode,
            current.entry.device,
            current.entry.inode,
        ) {
            (Some(expected_device), Some(expected_inode), Some(device), Some(inode)) => {
                expected_device == device && expected_inode == inode
            }
            _ => false,
        },
    };
    stable_identity
        && expected.raw_name == current.raw_name
        && expected.entry.is_dir == current.entry.is_dir
        && expected.entry.is_symlink == current.entry.is_symlink
}

fn require_same_bound_directory(
    vfs: &dyn Vfs,
    parent: &Path,
    path: &Path,
    expected: &crate::vfs::ProofListEntry,
    role: &str,
) -> io::Result<crate::vfs::ProofListEntry> {
    let current = listed_bound_directory_with_case_alias(vfs, parent, path, role, true)?
        .ok_or_else(|| {
            crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                        "{role} is missing after visible creation. Recovery path: {}",
                        path.display()
                    )
                } else {
                    format!(
                        "{role} fehlt nach sichtbarer Anlage. Recoverypfad: {}",
                        path.display()
                    )
                },
            )
        })?;
    if !same_bound_directory(expected, &current) {
        return Err(crate::error::coded_error(
            io::ErrorKind::Other,
            crate::error::ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                    "{role} was replaced after it was bound. Recovery path: {}",
                    path.display()
                )
            } else {
                format!(
                    "{role} wurde nach seiner Bindung ausgetauscht. Recoverypfad: {}",
                    path.display()
                )
            },
        ));
    }
    Ok(current)
}

fn ensure_bound_park_parent(
    vfs: &dyn Vfs,
    run: &Path,
    run_proof: &crate::vfs::ProofListEntry,
    relative_parent: &Path,
    recovery: Option<&ProviderFileRecovery>,
) -> io::Result<(PathBuf, crate::vfs::ProofListEntry)> {
    let mut parent = run.to_path_buf();
    let mut parent_proof = run_proof.clone();
    for component in relative_parent.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Quarantäne-Unterordner besitzt keine normalisierte relative Form",
                    "The quarantine subfolder path is not a normalized relative path",
                ),
            ));
        };
        let child = parent.join(name);
        let child_proof = if let Some(proof) = listed_bound_directory(
            vfs,
            &parent,
            &child,
            tr(
                "Quarantäne-Park-Elternordner",
                "Parent folder for quarantined items",
            ),
        )? {
            proof
        } else {
            match vfs.create_dir_with_removal_proof(&child) {
                Ok(Some(proof)) => {
                    let proof = proof_for_path(proof, &child)?;
                    vfs.sync_dir(&parent).map_err(|error| {
                        crate::error::coded_error(
                            error.kind(),
                            crate::error::ErrorCode::OutcomeUnclear,
                            if is_en() { format!(
                                "The parent folder for quarantined items was visibly created but not confirmed ({error}). Recovery paths: {}; {}",
                                recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                                child.display()
                            ) } else { format!(
                                "Der Park-Elternordner wurde sichtbar angelegt, aber nicht bestätigt ({error}). Recoverypfade: {}; {}",
                                recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                                child.display()
                            ) },
                        )
                    })?;
                    require_same_bound_directory(
                        vfs,
                        &parent,
                        &child,
                        &proof,
                        tr(
                            "Quarantäne-Park-Elternordner",
                            "Parent folder for quarantined items",
                        ),
                    )?
                }
                Ok(None) => {
                    return Err(crate::error::coded_error(
                        io::ErrorKind::Other,
                        crate::error::ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                            "The new parent folder for quarantined items has no atomically bound identity record. Recovery paths: {}; {}",
                            recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                            child.display()
                        )
                        } else {
                            format!(
                            "Der neue Park-Elternordner besitzt keinen atomar gebundenen Identitätsbeleg. Recoverypfade: {}; {}",
                            recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                            child.display()
                        )
                        },
                    ));
                }
                Err(MutationFailure::Unchanged(error))
                    if error.kind() == io::ErrorKind::AlreadyExists =>
                {
                    listed_bound_directory_with_case_alias(
                        vfs,
                        &parent,
                        &child,
                        tr(
                            "Quarantäne-Park-Elternordner",
                            "Parent folder for quarantined items",
                        ),
                        true,
                    )?
                    .ok_or(error)?
                }
                Err(MutationFailure::Unchanged(error)) => return Err(error),
                Err(MutationFailure::OutcomeUnclear(error)) => {
                    return Err(crate::error::coded_error(
                        error.kind(),
                        crate::error::ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                            "The outcome of creating the parent folder for quarantined items is unclear ({error}). Recovery paths: {}; {}",
                            recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                            child.display()
                        )
                        } else {
                            format!(
                            "Die Anlage des Park-Elternordners hat einen unklaren Ausgang ({error}). Recoverypfade: {}; {}",
                            recovery.map_or(tr("<unbekannter Lauf>", "<unknown run>"), |state| state.quarantine_run.as_str()),
                            child.display()
                        )
                        },
                    ));
                }
            }
        };
        // Der Beleg des bisherigen Elternordners bleibt bis zum eindeutigen
        // Kind-Readback erhalten. Ein Austausch eines höheren Hierarchieteils lässt
        // das gebundene Kind am bestätigten Pfad verschwinden oder seine ID ändern.
        require_same_bound_directory(
            vfs,
            parent.parent().unwrap_or(run),
            &parent,
            &parent_proof,
            tr("Quarantäne-Hierarchie", "Quarantine hierarchy"),
        )?;
        parent = child;
        parent_proof = child_proof;
    }
    Ok((parent, parent_proof))
}

fn error_with_provider_file_recovery(
    error: io::Error,
    recovery: Option<&ProviderFileRecovery>,
) -> io::Error {
    let Some(recovery) = recovery else {
        return error;
    };
    let mut paths = crate::error::recovery_paths(&error);
    paths.push(recovery.quarantine_run.clone());
    let wrapped = crate::error::coded_error(
        error.kind(),
        crate::error_code(&error),
        if is_en() {
            format!(
                "{error}; recovery path: {} ({} quarantined entries)",
                recovery.quarantine_run, recovery.parked_entries
            )
        } else {
            format!(
                "{error}; Recoverypfad: {} ({} geparkte Einträge)",
                recovery.quarantine_run, recovery.parked_entries
            )
        },
    );
    crate::error::with_recovery_paths(wrapped, &paths)
}

fn queue_progress_persistence_error(error: io::Error) -> io::Error {
    let paths = crate::error::recovery_paths(&error);
    let wrapped = crate::error::coded_error(
        error.kind(),
        crate::error_code(&error),
        if is_en() {
            format!("Could not save queue progress: {error}")
        } else {
            format!("Queue-Fortschritt konnte nicht gesichert werden: {error}")
        },
    );
    crate::error::with_recovery_paths(wrapped, &paths)
}

fn failed_queue_error_commit(
    execution_error: &io::Error,
    journal_error: &io::Error,
    context: &str,
) -> io::Error {
    crate::error::with_recovery_context(
        crate::coded_error(
            io::ErrorKind::Other,
            crate::ErrorCode::OutcomeUnclear,
            if is_en() {
                format!("{execution_error}; the {context} also failed: {journal_error}")
            } else {
                format!("{execution_error}; auch der {context} scheiterte: {journal_error}")
            },
        ),
        &[execution_error, journal_error],
        &[],
    )
}

/// Ein fehlgeschlagener Fortschrittscommit sagt nur etwas über das Journal aus.
/// Der Dateiexecutor kann zu diesem Zeitpunkt bereits Nutzerdaten verändert haben;
/// deshalb darf weder der konkrete Journalfehler noch ein erfolgreicher Abbruch
/// den öffentlichen Ausgang wiederholbar erscheinen lassen.
fn possible_mutation_progress_error<T>(
    persistence_error: io::Error,
    result: &io::Result<T>,
) -> io::Error {
    let mut paths = crate::error::recovery_paths(&persistence_error);
    let execution = match result {
        Ok(_) => tr(
            "Ausführung meldete Erfolg oder kontrollierten Abbruch",
            "Execution reported success or a controlled cancellation",
        )
        .to_string(),
        Err(error) => {
            paths.extend(crate::error::recovery_paths(error));
            error.to_string()
        }
    };
    let wrapped = crate::error::coded_error(
        io::ErrorKind::Other,
        crate::ErrorCode::OutcomeUnclear,
        if is_en() {
            format!(
            "Could not save queue progress: {persistence_error}; result after a possible change: {execution}"
        )
        } else {
            format!(
            "Queue-Fortschritt konnte nicht gesichert werden: {persistence_error}; Ergebnis nach möglicher Mutation: {execution}"
        )
        },
    );
    let wrapped = crate::error::with_recovery_context(wrapped, &[&persistence_error], &[]);
    let wrapped = crate::error::with_recovery_paths(wrapped, &paths);
    match result {
        Err(error) => crate::error::with_directory_dacl_report(
            crate::error::with_directory_stream_report(
                crate::error::with_file_dacl_report(
                    crate::error::with_created_directory_dacl_report(
                        wrapped,
                        &crate::error::created_directory_dacl_report(error),
                    ),
                    &crate::error::file_dacl_report(error),
                ),
                &crate::error::directory_stream_report(error),
            ),
            &crate::error::directory_dacl_report(error),
        ),
        Ok(_) => wrapped,
    }
}

fn with_sync_outcome(error: io::Error, stats: &crate::sync::SyncStats) -> io::Error {
    crate::error::with_directory_dacl_report(
        crate::error::with_directory_stream_report(
            crate::error::with_file_dacl_report(
                crate::error::with_created_directory_dacl_report(
                    crate::error::with_recovery_paths(error, &stats.temp_recovery_paths),
                    &stats.created_directory_dacl_report,
                ),
                &stats.file_dacl_report,
            ),
            &stats.directory_stream_report,
        ),
        &stats.directory_dacl_report,
    )
}

fn complete_file_queue_entry(
    queue: &OperationQueue,
    operation_id: &str,
    mut latest: Progress,
    stats: OpStats,
    audit_operation: &'static str,
    audit_context: ProviderAuditContext,
    pending_completion: &mut Option<Box<PendingFileCompletion>>,
) -> io::Result<QueueExecutionResult> {
    latest.phase = if stats.cancelled { "cancelled" } else { "done" }.into();
    latest.files_done = stats.files;
    latest.bytes_done = stats.bytes;
    // Die Klasse bleibt der vor der Mutation bestätigte Vertrag. Diese drei
    // zusätzlichen Werte beschreiben die tatsächlich abgeschlossenen Wirkungen.
    let final_context = ProviderAuditContext {
        source_removal_best_effort_actual: Some(stats.source_removal_best_effort),
        target_copy_new_best_effort_actual: Some(stats.target_copy_new_best_effort),
        target_replace_best_effort_actual: Some(stats.target_replace_best_effort),
        ..audit_context
    };
    // Der Lauf ist vollständig vollzogen. Vor dem terminalen Journalcommit bleibt
    // sein Abschlussbeleg für einen reinen Commitretry erhalten. Erst nach Erfolg
    // wird er entfernt und das Audit geschrieben. Ein Auditfehler darf die
    // Dateiwirkung niemals wieder ausführbar machen.
    *pending_completion = Some(Box::new(PendingFileCompletion {
        cancelled: stats.cancelled,
        progress: latest,
        temp_recovery_paths: stats.temp_recovery_paths.clone(),
        audit_operation,
        audit_context: final_context,
        stats: stats.clone(),
    }));
    let completion = pending_completion
        .as_deref()
        .expect("created immediately above")
        .clone();
    queue.retry_file_completion(operation_id, &completion)?;
    *pending_completion = None;
    queue.append_file_completion_audit(operation_id, &completion)?;
    Ok(QueueExecutionResult::File(stats))
}

// Jeder Executor hält seinen eigenen Rahmen an seiner Fensterqueue. Ein
// Journalfehler fordert Abbruch an, lässt den Executor aber seinen Cleanup- und
// Recoveryweg beenden; erst danach wird der erste Persistenzfehler ausgewertet.
enum TransactFailure {
    UnchangedWrite(io::Error),
    Fatal(io::Error),
}

impl TransactFailure {
    fn into_io(self) -> io::Error {
        match self {
            Self::UnchangedWrite(error) | Self::Fatal(error) => error,
        }
    }
}

fn progress_has_effect(progress: &Progress) -> bool {
    progress.had_effect
        || progress.files_done > 0
        || progress.bytes_done > 0
        || !progress.directory_stream_report.is_empty()
        || !progress.directory_dacl_report.is_empty()
        || !progress.file_dacl_report.is_empty()
        || !progress.created_directory_dacl_report.is_empty()
}

struct QueueProgress<'a> {
    queue: &'a OperationQueue,
    operation_id: &'a str,
    cancel: &'a Cancel,
    on_progress: &'a mut dyn FnMut(&Progress),
    latest: Progress,
    confirmed_effect: bool,
    persistence_error: Option<io::Error>,
    last_persist: Instant,
}

impl<'a> QueueProgress<'a> {
    fn new(
        queue: &'a OperationQueue,
        operation_id: &'a str,
        cancel: &'a Cancel,
        on_progress: &'a mut dyn FnMut(&Progress),
    ) -> Self {
        Self {
            queue,
            operation_id,
            cancel,
            on_progress,
            latest: Progress::default(),
            confirmed_effect: false,
            persistence_error: None,
            last_persist: Instant::now() - Duration::from_secs(1),
        }
    }

    fn report(&mut self, progress: &Progress) {
        let stream_report_changed = self.latest.directory_stream_report
            != progress.directory_stream_report
            || self.latest.directory_dacl_report != progress.directory_dacl_report
            || self.latest.file_dacl_report != progress.file_dacl_report
            || self.latest.created_directory_dacl_report != progress.created_directory_dacl_report;
        let newly_confirmed_effect = !self.confirmed_effect && progress_has_effect(progress);
        self.confirmed_effect |= progress_has_effect(progress);
        let mut recorded = progress.clone();
        if self.confirmed_effect {
            recorded.had_effect = true;
        }
        self.latest = recorded;
        // Ein Directory-Intent oder der erste bestätigte Wirkungsbeleg darf nicht
        // durch die Fortschrittsdrosselung verloren gehen.
        if stream_report_changed
            || newly_confirmed_effect
            || should_persist_file_progress(&self.latest, self.last_persist.elapsed())
        {
            self.last_persist = Instant::now();
            if let Err(error) = self.queue.update_progress(self.operation_id, &self.latest) {
                self.persistence_error.get_or_insert_with(|| {
                    crate::error::with_directory_dacl_report(
                        crate::error::with_directory_stream_report(
                            crate::error::with_created_directory_dacl_report(
                                crate::error::with_file_dacl_report(
                                    error,
                                    &progress.file_dacl_report,
                                ),
                                &progress.created_directory_dacl_report,
                            ),
                            &progress.directory_stream_report,
                        ),
                        &progress.directory_dacl_report,
                    )
                });
                self.cancel.cancel();
            }
        }
        (self.on_progress)(&self.latest);
    }

    fn finish(self) -> (Progress, Option<io::Error>) {
        (self.latest, self.persistence_error)
    }
}

fn should_persist_file_progress(progress: &Progress, elapsed: Duration) -> bool {
    !file_progress_is_terminal(progress) && elapsed >= Duration::from_millis(250)
}

fn file_progress_is_terminal(progress: &Progress) -> bool {
    matches!(progress.phase.as_str(), "done" | "cancelled")
}

fn failed_progress(mut progress: Progress) -> Progress {
    progress.phase = "failed".into();
    progress.current.clear();
    progress
}

fn recovery_progress(mut progress: Progress) -> Progress {
    progress.phase = "recovery".into();
    progress.current.clear();
    progress
}

fn flush_latest_file_progress(
    queue: &OperationQueue,
    operation_id: &str,
    latest: &Progress,
    persistence_error: &mut Option<io::Error>,
) {
    if persistence_error.is_none() {
        if let Err(error) = queue.update_progress(operation_id, latest) {
            *persistence_error = Some(error);
        }
    }
}

fn provider_cancel_after_parking_error(recovery: Option<&ProviderFileRecovery>) -> io::Error {
    crate::error::coded_error(
        io::ErrorKind::Other,
        crate::ErrorCode::OutcomeUnclear,
        if is_en() {
            format!(
            "Cancellation occurred after confirmed existing destinations were moved into quarantine. Marking the run as simply cancelled would hide the missing destination names. Recovery path: {} ({} quarantined entries)",
            recovery.map_or(tr("<unbekannt>", "<unknown>"), |state| state.quarantine_run.as_str()),
            recovery.map_or(0, |state| state.parked_entries),
        )
        } else {
            format!(
            "Der Abbruch traf nach dem Parken bestätigter Altziele ein. Ein sauberer Cancelled-Zustand würde die fehlenden Zielnamen verbergen; Recoverypfad: {} ({} geparkte Einträge)",
            recovery.map_or(tr("<unbekannt>", "<unknown>"), |state| state.quarantine_run.as_str()),
            recovery.map_or(0, |state| state.parked_entries),
        )
        },
    )
}

/// Führt einen providerfähigen Lösch-Queue-Eintrag nach frischer Verbindung aus.
/// Der genaue Auswahlplan wird im Löschkern unmittelbar vor der ersten Mutation
/// erneut erzeugt. Ein Journal-Schreibfehler bricht über denselben Cancel-Kanal ab.
fn bind_provider_delete_around_probe<T>(
    vfs: &dyn crate::Vfs,
    root: &Path,
    expected_plan: &RemoteDeletePlan,
    probe: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let selected = expected_plan
        .items
        .iter()
        .map(|item| PathBuf::from(&item.path))
        .collect::<Vec<_>>();
    let verify = |phase: &str| -> io::Result<()> {
        let current = crate::plan_remote_delete(vfs, root, &selected)?;
        if !same_provider_delete_plan_across_session(expected_plan, &current) {
            return Err(crate::error::coded_error(
                io::ErrorKind::Other,
                crate::error::ErrorCode::PlanDrift,
                if is_en() {
                    format!("The provider deletion root or selection changed {phase}")
                } else {
                    format!("Provider-Löschroot oder Auswahl änderten sich {phase}")
                },
            ));
        }
        Ok(())
    };
    verify(tr(
        "vor der Capability-Probe",
        "before the capability check",
    ))?;
    let result = probe()?;
    verify(tr(
        "während der Capability-Probe",
        "during the capability check",
    ))?;
    Ok(result)
}

/// Eine neue Providersitzung erhält eine neue flüchtige Generation (bei SMB auch
/// eine neue Tree-ID). Diese Sitzungsnummern dürfen den frisch identisch gelesenen
/// Plan nicht allein entwerten. Server-/Kontobindung, kanonischer Root und bei SMB
/// zusätzlich die beständige Root-Datei-ID bleiben dagegen zwingend gleich.
fn same_provider_delete_plan_across_session(
    expected: &RemoteDeletePlan,
    current: &RemoteDeletePlan,
) -> bool {
    use crate::RootIdentity;

    let same_root = match (&expected.root_identity, &current.root_identity) {
        (RootIdentity::Local(left), RootIdentity::Local(right)) => left == right,
        (RootIdentity::Sftp(left), RootIdentity::Sftp(right)) => {
            left.server == right.server && left.virtual_root == right.virtual_root
        }
        (RootIdentity::Ftps(left), RootIdentity::Ftps(right)) => {
            left.server == right.server && left.virtual_root == right.virtual_root
        }
        (RootIdentity::WebDav(left), RootIdentity::WebDav(right)) => {
            left.server == right.server
                && left.virtual_root == right.virtual_root
                && left.root_etag == right.root_etag
        }
        (RootIdentity::Smb(left), RootIdentity::Smb(right)) => {
            left.server == right.server
                && left.virtual_root == right.virtual_root
                && left.root_file_id == right.root_file_id
        }
        _ => false,
    };
    same_root
        && expected.root == current.root
        && expected.items == current.items
        && expected.entries == current.entries
        && expected.bytes == current.bytes
        && expected.digest == current.digest
}

pub fn execute_provider_delete_queue_entry(
    queue: &OperationQueue,
    entry: QueueEntry,
    secrets: Arc<dyn SecretResolver>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    validate_operation(&entry.operation)?;
    let operation_id = entry.operation_id;
    let QueueOperation::ProviderDelete {
        endpoint,
        mode,
        expected_plan,
    } = entry.operation
    else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Provider-Löschexecutor erhielt keinen ProviderDelete-Eintrag",
                "The provider deletion executor did not receive a ProviderDelete entry",
            ),
        ));
    };
    let Some(endpoint) =
        connect_queue_endpoint_with_credential_attention(queue, &operation_id, &endpoint, secrets)?
    else {
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::File,
            reason: tr(
                "Provider-Zugangsdaten sind nicht verfügbar oder wurden abgelehnt",
                "Provider credentials are unavailable or were rejected",
            )
            .into(),
        });
    };
    let endpoint =
        endpoint.with_queue_owner_with_cancel(queue, Some(&operation_id), &[], Some(cancel))?;
    let (vfs, root) = endpoint.ordinary_file_context()?;
    if root != Path::new(&expected_plan.root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr(
                "Provider-Löschroot änderte sich seit dem Enqueue",
                "The provider deletion root changed after the operation was queued",
            ),
        ));
    }
    let capabilities =
        bind_provider_delete_around_probe(vfs.as_ref(), &root, &expected_plan, || {
            endpoint.probe_delete_capabilities()
        })?;
    let permitted = match mode {
        RemoteDeleteMode::Quarantine => capabilities.quarantine,
        RemoteDeleteMode::Permanent => capabilities.permanent,
    };
    if !permitted {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            capabilities.blockers.join("; "),
        ));
    }
    let audit_context = ProviderAuditContext {
        source_provider: None,
        target_provider: endpoint.kind(),
        execution_class: provider_delete_audit_class(mode),
        source_removal_best_effort_expected: false,
        target_copy_new_best_effort_expected: false,
        target_replace_best_effort_expected: false,
        source_removal_best_effort_actual: None,
        target_copy_new_best_effort_actual: None,
        target_replace_best_effort_actual: None,
    };
    queue.mark_running(&operation_id)?;
    let audit_operation = match mode {
        RemoteDeleteMode::Quarantine => "provider_quarantine",
        RemoteDeleteMode::Permanent => "provider_permanent_delete",
    };
    queue.append_file_audit(
        &operation_id,
        audit_operation,
        "started",
        &Progress::default(),
        &audit_context,
        None,
    )?;
    let mut queue_progress = QueueProgress::new(queue, &operation_id, cancel, on_progress);
    let result = execute_remote_delete(
        vfs.as_ref(),
        &expected_plan,
        mode,
        cancel,
        &mut |progress| {
            queue_progress.report(progress);
        },
    );
    let (latest, mut persistence_error) = queue_progress.finish();
    if result.is_err() && !file_progress_is_terminal(&latest) {
        flush_latest_file_progress(queue, &operation_id, &latest, &mut persistence_error);
    }
    if let Some(error) = persistence_error {
        let mut paths = crate::error::recovery_paths(&error);
        if let Err(execution_error) = &result {
            paths.extend(crate::error::recovery_paths(execution_error));
        }
        paths.sort();
        paths.dedup();
        let _ = queue.append_file_audit_with_temp_paths(
            &operation_id,
            audit_operation,
            "failed",
            &latest,
            &audit_context,
            FileAuditRecovery {
                provider: None,
                temp_paths: &paths,
                retained_backups: &[],
            },
        );
        return Err(possible_mutation_progress_error(error, &result));
    }
    let stats = match result {
        Ok(stats) => stats,
        Err(error) => {
            let paths = crate::error::recovery_paths(&error);
            let _ = queue.append_file_audit_with_temp_paths(
                &operation_id,
                audit_operation,
                "failed",
                &latest,
                &audit_context,
                FileAuditRecovery {
                    provider: None,
                    temp_paths: &paths,
                    retained_backups: &[],
                },
            );
            return Err(error);
        }
    };
    endpoint.finish_ftps_intents()?;
    finish_provider_delete_queue_entry(
        queue,
        &operation_id,
        audit_operation,
        latest,
        &audit_context,
        stats,
    )
}

fn finish_provider_delete_queue_entry(
    queue: &OperationQueue,
    operation_id: &str,
    audit_operation: &str,
    mut latest: Progress,
    audit_context: &ProviderAuditContext,
    stats: crate::RemoteDeleteStats,
) -> io::Result<QueueExecutionResult> {
    latest.phase = if stats.cancelled { "cancelled" } else { "done" }.into();
    latest.files_done = stats.entries;
    latest.bytes_done = stats.bytes;
    // Der Löschkern ist an dieser Stelle vollständig zurückgekehrt; seine Wirkung
    // darf deshalb nicht noch einmal ausführbar werden, nur weil der getrennte
    // Abschlussauditdatensatz scheitert. Erst Queue terminal sichern, dann Audit.
    if stats.cancelled {
        queue.cancel(operation_id, latest.clone())?;
    } else {
        queue.complete(operation_id, latest.clone())?;
    }
    queue.append_file_audit(
        operation_id,
        audit_operation,
        if stats.cancelled {
            "cancelled"
        } else {
            "completed"
        },
        &latest,
        audit_context,
        None,
    )?;
    Ok(QueueExecutionResult::File(OpStats {
        incomplete_resource_forks: 0,
        retained_source_paths: Vec::new(),
        target_write_limitations: Vec::new(),
        source_read_limitations: Vec::new(),
        source_tree: None,
        files: stats.entries,
        bytes: stats.bytes,
        skipped: 0,
        symlinks_skipped: 0,
        cancelled: stats.cancelled,
        temp_recovery_paths: Vec::new(),
        retained_backup_paths: Vec::new(),
        source_removal_best_effort: false,
        target_copy_new_best_effort: false,
        target_replace_best_effort: false,
    }))
}

struct LocalSyncQueueRequest<'a> {
    queue: &'a OperationQueue,
    operation_id: &'a str,
    source: String,
    target: String,
    expected_sandbox: Option<String>,
    options: SyncOptions,
    expected_plan: SyncPlan,
}

fn execute_local_sync_entry(
    request: LocalSyncQueueRequest<'_>,
    execution: &LocalQueueExecution,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<QueueExecutionResult> {
    let LocalSyncQueueRequest {
        queue,
        operation_id,
        source,
        target,
        expected_sandbox,
        options,
        expected_plan,
    } = request;
    let (source, target) = validate_local_sync_roots(Path::new(&source), Path::new(&target))?;
    let sandbox_text = execution
        .sandbox
        .as_ref()
        .map(|root| crate::fileops::path_to_utf8(root))
        .transpose()?;
    if sandbox_text != expected_sandbox {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            tr("Ausführungsmodus hat sich seit dem Enqueue geändert; Eintrag entfernen und neu einreihen", "Execution mode changed after the operation was queued. Remove the entry and queue it again"),
        ));
    }
    if let Some(root) = &execution.sandbox {
        require_sandbox_child(root, &source, tr("Quelle", "Source"))?;
        require_sandbox_child(root, &target, tr("Ziel", "Destination"))?;
    }
    let vfs = match execution.sandbox.as_deref() {
        Some(root) => LocalVfs::rooted(root)?,
        None => LocalVfs::new(),
    };
    let vfs = vfs.with_staging_owner(&queue.path, operation_id);
    let mut safety = match &execution.sandbox {
        Some(root) => Safety::test_sandbox(root.clone(), &vfs)?,
        None => Safety::default(),
    };
    safety.quarantine = execution.sync_quarantine.clone();
    safety.max_delete_entries = Some(execution.max_delete_entries);
    safety.max_delete_fraction = Some(execution.max_delete_fraction);
    safety.allow_empty_source_mirror = false;
    let current_plan = crate::plan(&vfs, &source, &vfs, &target, &options)?;
    if current_plan != expected_plan {
        let reason = tr(
            "Quelle oder Ziel hat sich seit der Queue-Bestätigung geändert",
            "The source or destination changed after the queue confirmation",
        )
        .to_string();
        queue.require_confirmation(
            operation_id,
            QueueAttention::PlanChanged {
                reason: reason.clone(),
                confirmation: format!(
                    "PLAN {} {} {} {}",
                    short_id(operation_id),
                    current_plan.copy_count,
                    current_plan.update_count,
                    current_plan.delete_count
                ),
                current_plan: Box::new(current_plan),
            },
        )?;
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::Sync,
            reason,
        });
    }
    queue.mark_running(operation_id)?;
    let mut queue_progress = QueueProgress::new(queue, operation_id, cancel, on_progress);
    let result = crate::execute(
        crate::ExecuteRequest {
            src: &vfs,
            src_root: &source,
            dst: &vfs,
            dst_root: &target,
            plan: &expected_plan,
            safety: &safety,
        },
        cancel,
        &mut |progress| {
            queue_progress.report(progress);
        },
    );
    let (mut latest, mut persistence_error) = queue_progress.finish();
    // Bei einem erfolgreichen Lauf gehören Endphase und Endzähler in denselben
    // atomischen Queuecommit. Ein getrenntes `update_progress("done")` könnte
    // scheitern, obwohl die Datenwirkung bereits vollständig abgeschlossen ist.
    // Nur ein echter Ausführungsfehler braucht den letzten Zwischenstand vor dem
    // anschließenden Fehlerzustand noch separat.
    if result.is_err() {
        flush_latest_file_progress(queue, operation_id, &latest, &mut persistence_error);
    }
    if let Some(error) = persistence_error {
        let failure = possible_mutation_progress_error(error, &result);
        return Err(match &result {
            Ok(stats) => crate::error::with_recovery_paths(failure, &stats.temp_recovery_paths),
            Err(_) => failure,
        });
    }
    let stats = result?;
    latest.phase = if stats.cancelled { "cancelled" } else { "done" }.into();
    queue.update(operation_id, |entry| {
        require_state(entry, QueueState::Running)?;
        entry.state = if stats.cancelled {
            QueueState::Cancelled
        } else {
            QueueState::Completed
        };
        entry.progress = latest;
        entry.error = None;
        entry.error_code = None;
        entry.attention = None;
        entry.recovery_available = false;
        entry.bidirectional_completion_recovery = None;
        entry.temp_recovery_paths.extend(
            stats
                .temp_recovery_paths
                .iter()
                .filter(|path| !entry.temp_recovery_paths.contains(path))
                .cloned()
                .collect::<Vec<_>>(),
        );
        Ok(())
    })?;
    Ok(QueueExecutionResult::Sync(stats))
}

fn require_sandbox_child(root: &Path, path: &Path, role: &str) -> io::Result<()> {
    if path == root || !path.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            if is_en() {
                format!(
                    "{role} “{}” must be a subfolder of the test sandbox “{}”",
                    path.display(),
                    root.display()
                )
            } else {
                format!(
                    "{role} „{}“ muss ein Unterordner der Test-Sandbox „{}“ sein",
                    path.display(),
                    root.display()
                )
            },
        ));
    }
    Ok(())
}

/// Kurzform einer Operations-ID für Bestätigungstexte.
///
/// Selbst erzeugte IDs sind 32 Hexziffern lang, also reines ASCII. Ein von außen
/// verändertes oder beschädigtes Journal kann aber jede nicht leere Zeichenkette
/// mitbringen — das Laden prüft nur auf „nicht leer“ und „eindeutig“. Ein Schnitt
/// nach acht *Bytes* würde dort mitten in ein Mehrbyte-Zeichen fallen und den
/// Queue-Worker mit einer Panik beenden, statt den Eintrag fail-closed zu melden.
/// Deshalb wird nach Zeichen geschnitten.
fn short_id(operation_id: &str) -> &str {
    let end = operation_id
        .char_indices()
        .nth(8)
        .map_or(operation_id.len(), |(index, _)| index);
    &operation_id[..end]
}

fn short_digest(digest: &[u8; 32]) -> String {
    digest[..6]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn retain_temp_recovery_paths(entry: &mut QueueEntry, paths: &[String]) {
    for path in paths {
        if !entry.temp_recovery_paths.contains(path) {
            entry.temp_recovery_paths.push(path.clone());
        }
    }
}

fn finish_bidirectional_effect_entry(
    entry: &mut QueueEntry,
    rolled_back: bool,
    mut progress: Progress,
) -> io::Result<()> {
    if !matches!(entry.operation, QueueOperation::Bidirectional { .. })
        || !matches!(
            entry.state,
            QueueState::Validating
                | QueueState::Running
                | QueueState::Failed
                | QueueState::Interrupted
        )
    {
        return Err(invalid_transition(entry.state));
    }
    entry.state = if rolled_back {
        QueueState::Cancelled
    } else {
        QueueState::Completed
    };
    progress.phase = if rolled_back {
        "rolled_back".into()
    } else {
        "done".into()
    };
    entry.progress = progress;
    entry.error = None;
    entry.error_code = None;
    entry.attention = None;
    entry.recovery_available = false;
    entry.bidirectional_completion_recovery = None;
    Ok(())
}

fn find_mut<'a>(journal: &'a mut QueueSnapshot, id: &str) -> io::Result<&'a mut QueueEntry> {
    journal
        .entries
        .iter_mut()
        .find(|entry| entry.operation_id == id)
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                tr("Queue-Eintrag fehlt", "Queue entry is missing"),
            )
        })
}

fn is_remote_edit(entry: &QueueEntry) -> bool {
    entry.generated_source.as_ref().is_some_and(|source| {
        source.kind == crate::generated_source::GeneratedSourceKind::RemoteEdit
    })
}

fn require_state(entry: &QueueEntry, expected: QueueState) -> io::Result<()> {
    if entry.state == expected {
        Ok(())
    } else {
        Err(invalid_transition(entry.state))
    }
}

fn invalid_transition(current: QueueState) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        if is_en() {
            format!("A queue state transition from {current:?} is not allowed here")
        } else {
            format!("Queue-Zustandswechsel aus {current:?} ist hier nicht erlaubt")
        },
    )
}

fn attention_reason(attention: &QueueAttention) -> &str {
    match attention {
        QueueAttention::ArchiveExtractChanged { reason, .. }
        | QueueAttention::ArchivePackChanged { reason, .. }
        | QueueAttention::PlanChanged { reason, .. }
        | QueueAttention::SourceTreeChanged { reason, .. }
        | QueueAttention::ConflictsChanged { reason, .. }
        | QueueAttention::Manual { reason, .. }
        | QueueAttention::BestEffortCommitDowngrade { reason, .. }
        | QueueAttention::LocalFileCommit { reason, .. }
        | QueueAttention::RemoteRun { reason, .. }
        | QueueAttention::BidirectionalPlanChanged { reason, .. } => reason,
    }
}

fn attention_confirmation(attention: &QueueAttention) -> &str {
    match attention {
        QueueAttention::ArchiveExtractChanged { confirmation, .. }
        | QueueAttention::ArchivePackChanged { confirmation, .. }
        | QueueAttention::PlanChanged { confirmation, .. }
        | QueueAttention::SourceTreeChanged { confirmation, .. }
        | QueueAttention::ConflictsChanged { confirmation, .. }
        | QueueAttention::Manual { confirmation, .. }
        | QueueAttention::BestEffortCommitDowngrade { confirmation, .. }
        | QueueAttention::LocalFileCommit { confirmation, .. }
        | QueueAttention::RemoteRun { confirmation, .. }
        | QueueAttention::BidirectionalPlanChanged { confirmation, .. } => confirmation,
    }
}

pub(crate) fn new_operation_id() -> io::Result<String> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

fn unix_millis() -> io::Result<u128> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .map_err(io::Error::other)
}

#[cfg(test)]
fn read_snapshot(path: &Path) -> io::Result<QueueSnapshot> {
    // Metadaten und Inhalt stammen vom selben ohne Symlink-Folgen geöffneten
    // Deskriptor. Eine getrennte `symlink_metadata`-/`File::open`-Folge ließe einen
    // Austausch zwischen Prüfung und Lesen zu. Der stabile Systempräfix wird wie
    // beim atomaren Schreiben einmal kanonisiert; nur der finale Journalname bleibt
    // anschließend ein ohne Symlink-Folgen geöffneter Eintrag.
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Queue-Journal braucht einen Elternordner",
        )
    })?;
    let parent = std::fs::canonicalize(parent)?;
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Queue-Journal braucht einen Dateinamen",
        )
    })?;
    let file = crate::local_fs::open_read(&parent.join(name))?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "Queue-Journal ist keine reguläre Datei",
        ));
    }
    read_snapshot_from_reader(file, metadata.len(), MAX_JOURNAL_BYTES)
}

impl OperationQueueProcessLock {
    pub fn acquire(path: impl AsRef<Path>) -> io::Result<Self> {
        let path = path.as_ref();
        let directory = queue_parent(path)?;
        let root = crate::local_fs::RootHandle::open_nofollow(&directory)?;
        let file = acquire_process_lock(&root)?;
        if !root.is_current()? {
            return Err(io::Error::other(crate::i18n::tr(
                "Queueordner wechselte beim Prozesslock",
                "The queue folder changed while acquiring the process lock",
            )));
        }
        // Ein passender Dateiname beweist keinen Besitz. Auch unter der gemeinsamen
        // Prozesssperre könnte ein fremder Prozess oder Nutzer einen regulären
        // Eintrag beziehungsweise Symlink so benannt haben. Ohne einen bereits bei
        // der exklusiven Temp-Anlage gebundenen Beleg bleibt deshalb jeder alte
        // Tempname als sichtbarer Recoverybestand stehen.
        Ok(Self {
            directory,
            root,
            file,
            lock_owner: std::process::id(),
        })
    }
}

fn queue_parent(path: &Path) -> io::Result<PathBuf> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Queue-Journal braucht einen Elternordner",
                "The queue journal requires a parent folder",
            ),
        )
    })?;
    // Der normale GUI-Pfad erreicht diesen Helfer ohne vorherige Sandboxanlage.
    // Nur neue Ordner privat erzeugen; bestehende Rechte und ACLs nicht verändern.
    crate::os_io::create_dir_all_private(parent)?;
    std::fs::canonicalize(parent).map(|p| crate::path::strip_windows_verbatim_prefix(&p))
}

fn acquire_process_lock(root: &crate::local_fs::RootHandle) -> io::Result<File> {
    if !root.is_current()? {
        return Err(io::Error::other(tr(
            "Queueordner wechselte vor dem Prozesslock",
            "The queue folder changed before locking the process",
        )));
    }
    let file =
        root.open_or_create_private_lock_file(std::ffi::OsStr::new("operations-queue.lock"))?;
    if !file.metadata()?.is_file() || !root.is_current()? {
        return Err(io::Error::other(
            tr("Queue-Prozesslock verlor seine reguläre Datei oder Ordnerbindung", "The queue process lock is no longer a regular file or is no longer bound to its folder"),
        ));
    }
    if !crate::os_lock::try_lock_exclusive(&file)? {
        // Ein belegtes Lock ist der reguläre Fall „GUI und CLI gleichzeitig".
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            tr("Die Operations-Queue wird bereits von einem anderen Doppeldecker-Prozess (GUI oder CLI) verwendet", "Another Doppeldecker process (GUI or CLI) is already using the operations queue"),
        ));
    }
    Ok(file)
}

fn write_snapshot_bound(
    root: &crate::local_fs::RootHandle,
    path: &Path,
    snapshot: &QueueSnapshot,
    mode: AtomicWriteMode,
) -> io::Result<()> {
    let payload = serde_json::to_vec_pretty(snapshot).map_err(io::Error::other)?;
    if payload.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Queue-Journal überschreitet die Größenbegrenzung",
                "The queue journal exceeds the size limit",
            ),
        ));
    }
    write_queue_payload(root, path, &payload, ".operations-queue-", mode)
}

fn write_queue_payload(
    root: &crate::local_fs::RootHandle,
    path: &Path,
    payload: &[u8],
    temp_prefix: &str,
    mode: AtomicWriteMode,
) -> io::Result<()> {
    if path.parent() != Some(root.path()) || !root.is_current()? {
        return Err(io::Error::other(tr(
            "Queue-Datei verlor ihren gehaltenen Elternordner",
            "The queue file lost its bound parent folder",
        )));
    }
    let vfs = LocalVfs::rooted(root.path())?;
    if Vfs::anchored_identity(&vfs) != Some(root.identity()) {
        return Err(io::Error::other(tr(
            "Queueordner wechselte vor dem Journalwrite",
            "The queue folder changed before writing the journal",
        )));
    }
    crate::atomic_write::atomic_write_vfs_with_mode(
        &vfs,
        path,
        payload,
        temp_prefix,
        mode,
        Some(0o600),
    )
}

#[cfg(test)]
fn write_snapshot(path: &Path, snapshot: &QueueSnapshot) -> io::Result<()> {
    write_snapshot_with_mode(path, snapshot, AtomicWriteMode::Replace)
}

#[cfg(test)]
fn write_snapshot_with_mode(
    path: &Path,
    snapshot: &QueueSnapshot,
    mode: AtomicWriteMode,
) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "Queue-Journal braucht einen Elternordner",
        )
    })?;
    std::fs::create_dir_all(parent)?;
    let payload = serde_json::to_vec_pretty(snapshot).map_err(io::Error::other)?;
    if payload.len() as u64 > MAX_JOURNAL_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Queue-Journal überschreitet die Größenbegrenzung",
        ));
    }
    atomic_write_local(path, &payload, ".operations-queue-", mode)
}

#[cfg(test)]
#[path = "queue/tests.rs"]
mod tests;

#[path = "archive_pack_queue.rs"]
mod archive_pack_queue;
#[path = "archive_upload_queue.rs"]
mod archive_upload_queue;
#[path = "generated_upload_queue.rs"]
mod generated_upload_queue;
pub use generated_upload_queue::{GeneratedUploadPreparation, PreparedRemoteEditUpload};

#[path = "archive_extract_queue.rs"]
mod archive_extract_queue;

fn created_directory_action(action: &crate::Action) -> bool {
    matches!(action,crate::Action::CreateDir{metadata:Some(metadata),..} if matches!(metadata.windows_dacl,Some(crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryExact(_) | crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryBeforeChildrenExact(_))))
}

fn created_directory_payload(action: &crate::Action) -> bool {
    let metadata = match action {
        crate::Action::CreateDir { metadata, .. }
        | crate::Action::CopyFile { metadata, .. }
        | crate::Action::UpdateFile { metadata, .. } => metadata.as_ref(),
        crate::Action::CreateHardlink { metadata, .. }
        | crate::Action::SetDirectoryMetadata { metadata, .. } => Some(metadata),
        _ => None,
    };
    metadata.is_some_and(|m| {
        matches!(
            m.windows_dacl,
            Some(
                crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryExact(_)
                    | crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryBeforeChildrenExact(
                        _
                    )
            )
        )
    })
}

fn operation_sync_plan(operation: &QueueOperation) -> Option<&SyncPlan> {
    match operation {
        QueueOperation::Sync { expected_plan, .. }
        | QueueOperation::LocalSync { expected_plan, .. }
        | QueueOperation::SftpSync { expected_plan, .. }
        | QueueOperation::FtpsSync { expected_plan, .. }
        | QueueOperation::WebDavSync { expected_plan, .. }
        | QueueOperation::SmbSync { expected_plan, .. }
        | QueueOperation::ProviderSync { expected_plan, .. }
        | QueueOperation::ContentSync { expected_plan, .. } => Some(expected_plan),
        _ => None,
    }
}
fn queue_entry_created_payload(entry: &QueueEntry) -> bool {
    operation_sync_plan(&entry.operation)
        .is_some_and(|plan| plan.actions.iter().any(created_directory_payload))
        || matches!(&entry.attention,Some(QueueAttention::PlanChanged{current_plan,..}) if current_plan.actions.iter().any(created_directory_payload))
}

fn before_children_action(action: &crate::Action) -> bool {
    matches!(action, crate::Action::CreateDir { metadata: Some(metadata), .. } if before_children_metadata(metadata))
}
fn before_children_metadata(metadata: &crate::sync::MetadataTransfer) -> bool {
    matches!(
        metadata.windows_dacl,
        Some(crate::windows_dacl::WindowsDaclTransfer::CreatedDirectoryBeforeChildrenExact(_))
    )
}
fn before_children_class(operation: &QueueOperation, plan: &SyncPlan) -> bool {
    matches!(operation, QueueOperation::ContentSync { options, .. }
        if options.metadata == crate::MetadataProfile::NativeBestEffort && options.compare == crate::Compare::ContentHash)
        && plan.metadata_report.profile == crate::MetadataProfile::NativeBestEffort
        && plan.actions.iter().any(before_children_action)
        && plan
            .actions
            .iter()
            .all(|action| !before_children_payload(action) || before_children_action(action))
}
fn before_children_payload(action: &crate::Action) -> bool {
    let metadata = match action {
        crate::Action::CreateDir { metadata, .. }
        | crate::Action::CopyFile { metadata, .. }
        | crate::Action::UpdateFile { metadata, .. } => metadata.as_ref(),
        crate::Action::CreateHardlink { metadata, .. }
        | crate::Action::SetDirectoryMetadata { metadata, .. } => Some(metadata),
        _ => None,
    };
    metadata.is_some_and(before_children_metadata)
}
fn before_children_plan_payload(plan: &SyncPlan) -> bool {
    plan.actions.iter().any(before_children_payload)
}
fn before_children_rights_report(
    report: &crate::created_directory_dacl::CreatedDirectoryDaclReport,
) -> bool {
    report.completed.iter().chain(&report.uncertain).any(|value| value.origin == crate::created_directory_dacl::CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren)
}
fn before_children_report(
    report: &crate::created_directory_dacl::CreatedDirectoryDaclReport,
) -> bool {
    use crate::created_directory_dacl::CreatedDirectoryOrigin::ExclusiveMinimalCreateBeforeChildren;
    report
        .created
        .iter()
        .any(|value| value.effect_key.origin == ExclusiveMinimalCreateBeforeChildren)
        || report
            .completed
            .iter()
            .chain(&report.uncertain)
            .any(|value| value.origin == ExclusiveMinimalCreateBeforeChildren)
}
fn queue_entry_before_children_payload(entry: &QueueEntry) -> bool {
    operation_sync_plan(&entry.operation).is_some_and(before_children_plan_payload)
        || matches!(&entry.attention, Some(QueueAttention::PlanChanged { current_plan, .. }) if before_children_plan_payload(current_plan))
        || before_children_report(&entry.created_directory_dacl_report)
        || before_children_report(&entry.progress.created_directory_dacl_report)
}
