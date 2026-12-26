//! Getrennte Windows-DACL-Verträge für eigene Datei-Temps und bestehende Ordner.
use crate::i18n::tr;
use crate::windows_security::{WindowsDaclWriteIssue, WindowsSid};
use std::io;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WindowsDaclWriteContext {
    pub namespace: [u8; 16],
    pub owner: WindowsSid,
    pub group: Option<WindowsSid>,
}

impl WindowsDaclWriteContext {
    pub fn validate(&self) -> io::Result<()> {
        if self.namespace == [0; 16] {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Windows-DACL-Zielkontext hat keinen Servernamensraum",
                    "Windows DACL target context has no server namespace",
                ),
            ));
        }
        self.owner.validate()?;
        if let Some(group) = &self.group {
            group.validate()?;
        }
        Ok(())
    }
}

/// Reine Laufzeitbeobachtung: ID und Security stammen aus demselben gehaltenen
/// Ordnerhandle. Dies ist weder ein Schreibpermit noch ein persistiertes DTO.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectoryDaclRecoveryObservation {
    pub base_id: u64,
    pub context: WindowsDaclWriteContext,
    pub dacl: crate::windows_security::WindowsDacl,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WindowsDaclTargetIssue {
    NotPrepared,
    UnsupportedBackend,
    NoStagingOwner,
    RequiredAccessDenied,
    SecurityUnsupported,
    MissingOwner,
    DifferentTempContext,
    DirectoryContextMismatch,
    Normalized,
    ReopenDenied,
    AlreadyDesired,
    OptionalResources,
    OptionalObservation,
}

impl WindowsDaclTargetIssue {
    pub fn is_access_denied(self) -> bool {
        matches!(self, Self::RequiredAccessDenied | Self::ReopenDenied)
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::OptionalResources => tr(
                "Zusätzliche Handles für die Rechteübernahme sind derzeit nicht verfügbar; die normale Ordneranlage und Zeitübernahme bleiben erhalten",
                "Additional handles for transferring permissions are currently unavailable; the directory will still be created and its timestamp transferred",
            ),
            Self::OptionalObservation => tr(
                "Die zusätzliche Bindung für die Rechteübernahme konnte nicht vollständig beobachtet werden; die normale Ordneranlage bleibt erhalten",
                "The additional binding for transferring permissions could not be fully verified; the directory will still be created",
            ),
            Self::AlreadyDesired => tr(
                "Der neue Ordner besitzt bereits die gewünschten Rechte; keine Rechteänderung nötig",
                "The new directory already has the requested permissions",
            ),
            Self::NotPrepared => tr(
                "Für diesen Zielkontext ist kein exakter DACL-Roundtrip vorbereitet",
                "An exact DACL round trip has not been prepared for this target context",
            ),
            Self::UnsupportedBackend => tr(
                "Der Zieladapter besitzt keinen Windows-DACL-Schreibvertrag",
                "The target adapter does not support writing Windows DACLs",
            ),
            Self::NoStagingOwner => tr(
                "Die DACL-Probe benötigt einen wiederherstellbar gebundenen Queue-Temp",
                "The DACL probe requires a recoverably bound queue temporary file",
            ),
            Self::RequiredAccessDenied => tr(
                "Der Server verweigert WRITE_DAC oder einen für den Objektabschluss benötigten Zugriff",
                "The server denied WRITE_DAC or access required to complete the operation on the object",
            ),
            Self::SecurityUnsupported => tr(
                "Der Server unterstützt die benötigte Security-Abfrage oder DACL-Wirkung nicht",
                "The server does not support the required security query or DACL operation",
            ),
            Self::MissingOwner => tr(
                "Der Owner-SID-Kontext des neuen Zielobjekts konnte nicht vollständig beobachtet werden",
                "The owner SID context of the new target object could not be fully observed",
            ),
            Self::DirectoryContextMismatch => tr(
                "Der bestehende Zielordner besitzt einen anderen Owner-/Group-Kontext als die Verzeichnis-DACL-Probe; die ACL wird ausgelassen",
                "The existing target directory has a different owner or group context from the directory DACL probe; the ACL is skipped",
            ),
            Self::DifferentTempContext => tr(
                "Die neue Zieldatei besitzt einen anderen Owner-/Group-Kontext als die DACL-Probe; die ACL wird ausgelassen",
                "The new target file has a different owner or group context from the DACL probe; the ACL is skipped",
            ),
            Self::Normalized => tr(
                "Der Server verändert die angefragte DACL; ein exakter Roundtrip ist nicht belegt",
                "The server changes the requested DACL, so an exact round trip could not be verified",
            ),
            Self::ReopenDenied => tr(
                "Die DACL-Probe erlaubt das frische Öffnen für Readback und Objektabschluss nicht",
                "The DACL probe could not reopen the object for readback and completion",
            ),
        }
    }
}

/// Nur der vorbereitete Backendkontext gewährt den Writer. Dieses Ergebnis ist
/// kein persistierbares Permit und keine allgemeine SMB-Fähigkeitszusage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WindowsDaclWriteSupport {
    Unavailable(WindowsDaclTargetIssue),
    Ready(WindowsDaclWriteContext),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WindowsDaclOmission {
    Target(WindowsDaclTargetIssue),
    Source(WindowsDaclWriteIssue),
    TargetDacl(WindowsDaclWriteIssue),
    Directory,
    CreatedDirectoryNonempty,
    CreatedDirectoryListingUnobserved,
    CreatedDirectoryStreamsUnobserved,
    CreatedDirectoryStreamsNonempty,
    AclOnlyChange,
    FileSidContextMismatch,
    FileStreamMismatch,
    FileStreamsUnobserved,
    FileTargetIdentityMissing,
    MissingObservation,
    MissingTargetObservation,
}

impl WindowsDaclOmission {
    pub fn reason(&self) -> &'static str {
        match self {
            Self::Target(value) => value.reason(),
            Self::Source(value) => value.reason(),
            Self::TargetDacl(value) => value.reason(),
            Self::CreatedDirectoryListingUnobserved => tr(
                "Die zusätzliche vollständige Leerheitsbeobachtung des Quellordners ist nicht verfügbar; die Rechte des neuen Ordners werden ausgelassen",
                "A complete additional check for an empty source directory is unavailable; permissions for the new directory are skipped",
            ),
            Self::CreatedDirectoryNonempty => tr(
                "Rechte neuer Ordner werden derzeit nur für nachweislich leere Quellordner übernommen; ausgeblendete Kinder zählen weiterhin als Inhalt",
                "Permissions are currently transferred to new directories only when the source directory is confirmed empty; hidden entries count as contents",
            ),
            Self::CreatedDirectoryStreamsUnobserved => tr(
                "Die vollständige Menge der Ordnerdatenströme ist nicht beobachtet; die Rechte des neuen Ordners werden ausgelassen",
                "The full set of directory data streams was not observed; permissions for the new directory are skipped",
            ),
            Self::CreatedDirectoryStreamsNonempty => tr(
                "Rechte neuer Ordner mit Datenströmen werden in dieser Implementierung noch nicht übernommen",
                "Transferring permissions to new directories with data streams is not yet supported",
            ),
            Self::Directory => tr(
                "Verzeichnis-DACLs benötigen einen getrennten Vertrag für die dauerhafte Einzelwirkung und werden hier nicht geschrieben",
                "Writing a directory DACL requires a separate protocol for a persistent individual change; the DACL is skipped here",
            ),
            Self::AclOnlyChange => tr(
                "Diese Ausführung unterstützt die begrenzte Rechteänderung an bestehenden Dateien nicht; gleicher Hauptinhalt wird dafür nicht ersetzt",
                "This run cannot apply a limited permissions change to existing files; identical main file contents will not be replaced to apply it",
            ),
            Self::FileSidContextMismatch => tr(
                "Die vorhandene Datei besitzt einen anderen Owner-/Group-SID-Kontext als die Quelle; die objektweiten Dateirechte werden ausgelassen",
                "The existing file and source have different owner or group SID contexts; object-wide file permissions are skipped",
            ),
            Self::FileStreamMismatch => tr(
                "Quelle und Ziel besitzen unterschiedliche benannte Datenströme; die begrenzte Dateirechteänderung darf diese Abweichung nicht durch einen Inhaltsaustausch lösen",
                "Source and target have different named data streams; the limited permissions change cannot resolve this by replacing file contents",
            ),
            Self::FileStreamsUnobserved => tr(
                "Die vollständige Menge benannter Datenströme ist nicht auf beiden Seiten beobachtet; die vorhandenen Dateirechte bleiben erhalten",
                "The full set of named data streams was not observed on both sides; existing file permissions are kept",
            ),
            Self::FileTargetIdentityMissing => tr(
                "Die vorhandene Zieldatei besitzt keinen vollständigen Datei-ID- und Inhaltsbeleg für eine objektweite Rechteänderung",
                "The existing target file lacks complete file ID and content proof for an object-wide permission change",
            ),
            Self::MissingTargetObservation => tr(
                "Die Windows-DACL oder der Owner-/Group-Kontext des Zielobjekts ist nicht vollständig beobachtet",
                "The target object's Windows DACL or owner and group context was not fully observed",
            ),
            Self::MissingObservation => tr(
                "Die Windows-DACL der Quelle ist nicht vollständig beobachtet",
                "The source Windows DACL was not fully observed",
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WindowsDaclTransfer {
    Exact(WindowsDaclWriteContext),
    DirectoryExact(Box<crate::directory_dacl::DirectoryDaclPlan>),
    CreatedDirectoryExact(Box<crate::created_directory_dacl::CreatedDirectoryDaclSelection>),
    CreatedDirectoryBeforeChildrenExact(
        Box<crate::created_directory_dacl::CreatedDirectoryBeforeChildrenSelection>,
    ),
    Omitted(WindowsDaclOmission),
}

#[derive(Debug)]
struct KnownWriteOmission(WindowsDaclTargetIssue);
impl std::fmt::Display for KnownWriteOmission {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.reason())
    }
}
impl std::error::Error for KnownWriteOmission {}

/// Ausschließlich bekannte Fehler vor einem SET dürfen als Metadatenauslassung
/// fortsetzen. Nach einem möglicherweise wirksamen SET bleibt der Ausgang unklar.
pub fn write_omission(issue: WindowsDaclTargetIssue) -> io::Error {
    io::Error::new(io::ErrorKind::Unsupported, KnownWriteOmission(issue))
}

pub fn known_write_omission(error: &io::Error) -> Option<WindowsDaclTargetIssue> {
    error
        .get_ref()?
        .downcast_ref::<KnownWriteOmission>()
        .map(|value| value.0)
}
