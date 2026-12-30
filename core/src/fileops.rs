//! Interaktive Datei-Operationen des Dateimanagers: Kopieren, Verschieben, Umbenennen,
//! Ordner anlegen — plus Namenskonflikt-Erkennung.
//!
//! Abgrenzung zum [`crate::sync`]:
//! - **Sync** ist der planbestätigte Massen-Abgleich zweier Bäume. Der normale
//!   AddOnly-/Update-Start hält die Vorbereitung im Backend und bestätigt die
//!   konkrete Wirkung. Simulation bleibt lesend; Mirror verwendet seinen
//!   getrennten Assistenten mit zusätzlichen Belegen und einmaligen Permits.
//! - **Datei-Operationen** hier sind vom Nutzer einzeln ausgelöst. Ein Dateimanager muss
//!   real handeln, wenn man auf „Kopieren" klickt — sonst wäre er nutzlos. Die Sicherheit
//!   kommt darum aus anderen Schranken:
//!     1. **Löschen läuft über den descriptor-gebundenen Papierkorb** im Core.
//!        Diese Datei implementiert Kopieren, Move, Rename und Ordneranlage.
//!     2. **Nie blind überschreiben**: [`find_recursive_conflicts`] meldet die
//!        tatsächlich zu ersetzenden Blätter und Typkonflikte; die UI fragt dann nach
//!        (Überspringen/Ersetzen/Beide behalten). Konfliktkopien erhalten vorher
//!        backendseitig gebundene neue Namen mit atomarem No-Replace-Commit.
//!        Die Liste entsteht aus vollständigen, sicher
//!        dekodierten Listings, nicht aus einer booleschen Existenzabfrage: Ein
//!        Stat- oder Verbindungsfehler darf hier nie als „kein Konflikt“ durchgehen.
//!     3. **Sandbox-Schranke**: Ist eine Sandbox gesetzt, MUSS jedes Schreib-/Lösch-/
//!        Verschiebe-Ziel (real gegen Symlinks aufgelöst) darunter liegen — sonst
//!        Abbruch, bevor etwas passiert. Gleiche Auflösung wie beim Sync.
//!
//! Alles hier arbeitet gegen das [`Vfs`]-Trait und ist damit headless auf macOS UND
//! Linux testbar — genau wie die Sync-Engine.

use crate::i18n::{is_en, tr};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use crate::atomic_file::{
    copy_stream, hash_vfs_file, rename_noreplace_with_phase, sync_parent, sync_rename_parents,
    StreamCopyProgress, SyncedRenameFailure,
};
use crate::error::{coded_error, error_code, with_recovery_context, ErrorCode};
use crate::path::{file_parent, file_path_within};
use crate::progress::{Cancel, Progress};
use crate::remote_rename::names_may_collide;
use crate::vfs::{
    Entry, FileCommitClass, FileReplaceClass, LocalVfs, MoveSourceRemovalProof, MutationFailure,
    ProofListEntry, Vfs,
};

mod conflicts;
pub use conflicts::{
    capture_file_conflict_proofs, capture_file_metadata_proofs, capture_file_source_proofs,
    file_conflict_metadata_views, file_conflict_views, find_recursive_conflicts,
    prepare_keep_both_targets, prepare_local_duplicate_targets,
    validate_best_effort_file_replacements, validate_keep_both_targets,
    verify_file_conflict_proofs, verify_file_metadata_proofs, verify_file_source_proofs,
    verify_keep_both_targets, FileConflictProof, FileConflictView, FileKeepBothTarget,
};
use conflicts::{invalid_transfer, transfer_target, validate_local_duplicate_selection};

/// Wie mit einem bereits im Ziel existierenden gleichnamigen Eintrag umgegangen wird.
///
/// Die Entscheidung trifft der Nutzer in der UI, nachdem [`find_recursive_conflicts`]
/// eine Kollision gemeldet hat. Sie gilt für den GESAMTEN Stapel (v0.1 keine
/// Pro-Datei-Abfrage).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverwritePolicy {
    /// Vorhandene gleichnamige Einträge unangetastet lassen (den Quell-Eintrag NICHT kopieren).
    Skip,
    /// Zusammenführen/Überschreiben: Dateien werden überschrieben, Ordner rekursiv
    /// zusammengeführt (vorhandene Extra-Dateien im Ziel bleiben erhalten — es wird also
    /// NICHTS im Ziel gelöscht, nur ergänzt/ersetzt). Nur bei echtem Typkonflikt
    /// (Datei↔Ordner) muss das alte Ziel weichen (Sandbox-geschützt).
    Overwrite,
}

/// Bilanz einer abgeschlossenen Datei-Operation (für die UI-Rückmeldung).
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct OpStats {
    /// Einschränkungen der tatsächlich verwendeten interaktiven Inhaltsquelle.
    pub source_read_limitations: Vec<String>,
    /// Nicht vollständig am Ziel bestätigte Resource Forks.
    pub incomplete_resource_forks: u64,
    /// Bewusst erhaltene Move-Quellen; Inhalte wurden nur teilweise übertragen.
    pub retained_source_paths: Vec<String>,
    /// Konkrete Schreibgrenzen am Ziel, einschließlich Metadaten und Temp-Recovery.
    pub target_write_limitations: Vec<String>,
    pub source_tree: Option<crate::vfs::InteractiveSourceTree>,
    /// Anzahl kopierter/verschobener Dateien (bei Ordnern: die enthaltenen Dateien).
    pub files: u64,
    /// Übertragene Bytes.
    pub bytes: u64,
    /// Wegen Konflikt oder nicht sicher dekodierbarem Quellnamen ausgelassene Einträge.
    pub skipped: u64,
    /// Übersprungene Symlinks (in v0.1 nicht kopiert/verschoben).
    pub symlinks_skipped: u64,
    /// Wurde die Operation abgebrochen?
    pub cancelled: bool,
    /// Mögliche Tempnamen, die mangels atomar mit der Anlage gebundenem
    /// Entfernungsbeleg absichtlich unangetastet blieben. Der Name kann inzwischen
    /// auch einen fremden Eintrag bezeichnen und ist deshalb nur ein sichtbarer
    /// Prüfpfad, niemals eine Löschfreigabe.
    pub temp_recovery_paths: Vec<String>,
    /// Nach bewiesenem Zielcommit bewusst erhaltene Altversionen.
    pub retained_backup_paths: Vec<String>,
    /// Wurde eine Move-Quelle ohne atomaren Providerbeleg, aber nach vollständigem
    /// frischem Readback manifestgebunden Blatt für Blatt entfernt?
    ///
    /// Das Kennzeichen wird erst nach erfolgreichem Abschluss dieses begrenzten
    /// Best-Effort-Pfads gesetzt. Fehler mit Teilwirkung bleiben `OutcomeUnclear`.
    pub source_removal_best_effort: bool,
    /// Mindestens eine tatsächlich neu angelegte Zieldatei wurde über den vorher
    /// bestätigten Best-Effort-Commit sichtbar gemacht.
    pub target_copy_new_best_effort: bool,
    /// Mindestens eine tatsächlich vorhandene Zieldatei wurde über den vorher
    /// bestätigten, nicht wiederherstellbaren Best-Effort-Replace-Pfad ersetzt.
    pub target_replace_best_effort: bool,
}

/// Phasengenaue tatsächliche Best-Effort-Wirkungen eines fehlgeschlagenen Laufs.
/// `None` bezeichnet ausschließlich die Wirkung, deren aktuelle Providerantwort
/// keinen sicheren Zustand mehr erkennen lässt. Früher abgeschlossene Wirkungen
/// bleiben als `Some(true)` erhalten.
#[derive(Clone, Debug, serde::Serialize)]
pub struct FileOperationActuals {
    pub target_write_limitations: Vec<String>,
    pub source_removal_best_effort: Option<bool>,
    pub target_copy_new_best_effort: Option<bool>,
    pub target_replace_best_effort: Option<bool>,
    /// Tempnamen, die auf einem Fehlerpfad mangels weiterhin gültigem
    /// Anlagebeleg absichtlich nicht entfernt wurden. Sie bleiben reine
    /// Prüfpfade und erteilen kein Recht zur späteren pfadbasierten Löschung.
    pub temp_recovery_paths: Vec<String>,
    pub retained_backup_paths: Box<Vec<String>>,
}

impl Default for FileOperationActuals {
    fn default() -> Self {
        Self {
            target_write_limitations: Vec::new(),
            source_removal_best_effort: Some(false),
            target_copy_new_best_effort: Some(false),
            target_replace_best_effort: Some(false),
            temp_recovery_paths: Vec::new(),
            retained_backup_paths: Box::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum UnclearBestEffortEffect {
    TargetCopyNew,
    TargetReplace,
}

impl FileOperationActuals {
    /// Führt Teilwirkungen mehrerer Einträge zusammen. Eine schon sicher bekannte
    /// Best-Effort-Wirkung darf durch einen späteren unklaren oder nachweislich
    /// mutationsfreien Eintrag nicht aus der Fehlerbilanz verschwinden.
    fn merge_effect(current: &mut Option<bool>, next: Option<bool>) {
        *current = match (*current, next) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (None, _) | (_, None) => None,
            (Some(false), Some(false)) => Some(false),
        };
    }

    fn record_source_removal(&mut self, next: Option<bool>) {
        Self::merge_effect(&mut self.source_removal_best_effort, next);
    }

    fn record_target_copy_new(&mut self, next: Option<bool>) {
        Self::merge_effect(&mut self.target_copy_new_best_effort, next);
    }

    fn record_target_replace(&mut self, next: Option<bool>) {
        Self::merge_effect(&mut self.target_replace_best_effort, next);
    }

    fn mark_unclear(&mut self, effect: UnclearBestEffortEffect) {
        match effect {
            UnclearBestEffortEffect::TargetCopyNew => self.record_target_copy_new(None),
            UnclearBestEffortEffect::TargetReplace => self.record_target_replace(None),
        }
    }

    fn record_temp_recovery_path(&mut self, path: String) {
        if !self.temp_recovery_paths.contains(&path) {
            self.temp_recovery_paths.push(path);
        }
    }
}

// ---------------------------------------------------------------------------
// Sandbox-Schranke (identische Semantik wie im Sync)
// ---------------------------------------------------------------------------

/// Prüft, dass `target` — falls eine Sandbox gesetzt ist — real unter deren Wurzel liegt.
/// Ist keine Sandbox gesetzt, ist alles erlaubt (normaler Dateimanager-Betrieb).
///
/// Öffentlich, damit auch die App-Schicht (z. B. der Papierkorb-Befehl, der die `trash`-
/// Crate nutzt) VOR dem Anfassen einer Datei dieselbe Schranke ziehen kann.
pub fn guard(sandbox: &Option<PathBuf>, target: &Path) -> io::Result<()> {
    if let Some(root) = sandbox {
        crate::path::reject_parent_traversal(target, || {
            if is_en() {
                format!(
                "Security sandbox active: “{}” contains “..”, so its path is ambiguous. The operation stopped without changing anything.",
                target.display()
            )
            } else {
                format!(
                "Sicherheits-Sandbox aktiv: „{}“ enthält „..“ und ist damit nicht eindeutig — abgebrochen, es wurde nichts verändert.",
                target.display()
            )
            }
        })?;
        let canon_root = crate::sync::canonical_existing(root)?;
        let canon_target = crate::sync::canonical_existing(target)?;
        if !canon_target.starts_with(&canon_root) {
            return Err(crate::error::coded_error(
                io::ErrorKind::PermissionDenied,
                crate::error::ErrorCode::SandboxViolation,
                if is_en() {
                    format!(
                    "Security sandbox active: “{}” is outside “{}”. The operation stopped without changing anything.",
                    canon_target.display(),
                    canon_root.display()
                )
                } else {
                    format!(
                    "Sicherheits-Sandbox aktiv: „{}“ liegt nicht unter „{}“ — abgebrochen, es wurde nichts verändert.",
                    canon_target.display(),
                    canon_root.display()
                )
                },
            ));
        }
    }
    Ok(())
}

/// Capabilityproben schreiben unter dem Pane-Root. Daher gelten lokale
/// Zielroots und bei Move auch lokale Quellroots schon vor der Providerprobe
/// als Schreibbereiche; eine reine lokale Copy-Quelle bleibt lesbar.
pub fn guard_local_transfer_roots(
    source: Option<&Path>,
    target: Option<&Path>,
    moving: bool,
    sandbox: &Option<PathBuf>,
) -> io::Result<()> {
    if let Some(target) = target {
        guard(sandbox, target)?;
    }
    if moving {
        if let Some(source) = source {
            guard(sandbox, source)?;
        }
    }
    Ok(())
}

pub(crate) fn guard_vfs(vfs: &dyn Vfs, sandbox: &Option<PathBuf>, target: &Path) -> io::Result<()> {
    if vfs.is_local() {
        guard(sandbox, target)
    } else {
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Kopieren
// ---------------------------------------------------------------------------

/// Vollständiger, rein geliehener Kontext einer interaktiven Dateioperation.
///
/// Quelle, Ziel, Auswahl und Sandbox bleiben dadurch als eine geprüfte Einheit
/// sichtbar; Abbruch und Fortschritt sind weiterhin kurzlebige Laufzeitparameter.
pub struct FileOperationRequest<'a> {
    pub src: &'a dyn Vfs,
    pub dst: &'a dyn Vfs,
    pub items: &'a [PathBuf],
    pub dst_dir: &'a Path,
    pub policy: OverwritePolicy,
    pub sandbox: &'a Option<PathBuf>,
}

/// Private Bindungen des Queueauftrags; Skipnamen stammen aus dem frisch
/// verglichenen Konfliktstand vor jeder Capability-Probe.
#[derive(Clone, Copy, Default)]
pub(crate) struct FileTransferBindings<'a> {
    pub targets: &'a [FileKeepBothTarget],
    pub replacements: Option<&'a [FileConflictProof]>,
    pub skipped_targets: Option<&'a [String]>,
}

/// Kopiert die (absoluten) `items` in den Zielordner `dst_dir`.
///
/// `policy` steuert das Verhalten bei Namenskollisionen (siehe [`OverwritePolicy`]).
/// `sandbox` ist die optionale Schranke; `cancel` erlaubt sauberen Abbruch; Fortschritt
/// wird über `on_progress` gemeldet. Quelle und Ziel können verschiedene [`Vfs`] sein
/// (z. B. lokal → Remote) — kopiert wird generisch über den VFS-Vertrag.
pub fn copy_items(
    request: FileOperationRequest<'_>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<OpStats> {
    copy_items_inner(
        request,
        FileTransferBindings::default(),
        cancel,
        on_progress,
        &mut FileOperationActuals::default(),
    )
}

#[cfg(test)]
fn copy_items_with_conflict_proofs(
    request: FileOperationRequest<'_>,
    expected_replacements: &[FileConflictProof],
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<OpStats> {
    copy_items_with_conflict_proofs_tracked(
        request,
        expected_replacements,
        cancel,
        on_progress,
        &mut FileOperationActuals::default(),
    )
}

#[cfg(test)]
pub(crate) fn copy_items_with_conflict_proofs_tracked(
    request: FileOperationRequest<'_>,
    expected_replacements: &[FileConflictProof],
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    copy_items_inner(
        request,
        FileTransferBindings {
            replacements: Some(expected_replacements),
            ..FileTransferBindings::default()
        },
        cancel,
        on_progress,
        actuals,
    )
}

pub(crate) fn copy_items_with_targets_tracked(
    request: FileOperationRequest<'_>,
    bindings: FileTransferBindings<'_>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    copy_items_inner(
        request,
        bindings,
        cancel,
        on_progress,
        actuals,
    ).map_err(|error| {
        if !bindings.targets.is_empty() && error.kind() == io::ErrorKind::AlreadyExists {
            with_recovery_context(coded_error(io::ErrorKind::AlreadyExists, ErrorCode::PlanDrift,
                if is_en() { format!("A confirmed conflict copy name is now in use ({error}). Please create a new plan.") } else { format!("Ein bestätigter Konfliktkopie-Name wurde inzwischen belegt ({error}); bitte neu planen") }), &[&error], &[])
        } else { error }
    })
}

fn copy_items_inner(
    request: FileOperationRequest<'_>,
    bindings: FileTransferBindings<'_>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    if request.dst.additive_content_target_only() && request.policy == OverwritePolicy::Overwrite {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Diese interaktive Zielsicht erlaubt nur additive Inhalte",
                "This destination view only allows adding new content",
            ),
        ));
    }
    if request.src.interactive_additive_only()
        && (!request.dst.is_local() || request.policy == OverwritePolicy::Overwrite)
    {
        return Err(coded_error(io::ErrorKind::Unsupported, ErrorCode::Unsupported,
            tr("Diese interaktive Inhaltsquelle erlaubt ausschließlich additive lokale Kopien; Remote-Ziele, Ersetzen und Verschieben bleiben gesperrt", "This source view only allows adding new local copies. Remote destinations, replacing, and moving are unavailable.")));
    }
    let FileTransferBindings {
        targets,
        replacements: expected_replacements,
        skipped_targets: bound_skipped_targets,
    } = bindings;
    let FileOperationRequest {
        src,
        dst,
        items,
        dst_dir,
        policy,
        sandbox,
    } = request;
    validate_keep_both_targets(items, dst_dir, targets)?;
    let duplicates_originals = src.is_local()
        && dst.is_local()
        && items.iter().any(|source| source.parent() == Some(dst_dir));
    if duplicates_originals {
        validate_local_duplicate_selection(items, dst_dir)?;
        if policy != OverwritePolicy::Skip || targets.len() != items.len() {
            return Err(invalid_transfer(tr("Eine Kopie neben das Original benötigt für die vollständige Auswahl gebundene neue Namen ohne Ersetzen", "Copying next to the original requires confirmed new names for the entire selection without replacing any items")));
        }
    }
    verify_keep_both_targets(src, dst, items, dst_dir, targets)?;
    validate_transfer_targets_resolved(
        src,
        dst,
        items,
        dst_dir,
        if duplicates_originals { targets } else { &[] },
    )?;
    guard_transfer_scope(src, dst, items, dst_dir, sandbox, false)?;
    for source in items {
        guard_vfs(dst, sandbox, &transfer_target(dst_dir, source, targets)?)?;
    }
    let source_tree = src.interactive_source_tree()?;
    let mut stats = OpStats {
        skipped: source_tree
            .as_ref()
            .map_or(0, |tree| tree.omitted.len() as u64),
        source_tree,
        ..OpStats::default()
    };

    // Fortschritts-Summen vorab ermitteln (rekursiv über alle Items), damit die UI einen
    // sinnvollen Balken zeigen kann. Symlinks zählen nicht mit (werden übersprungen).
    let allow_name_omissions = policy == OverwritePolicy::Skip && targets.is_empty();
    let counted_items = items
        .iter()
        .filter(|source| {
            !stats.source_tree.as_ref().is_some_and(|tree| {
                tree.omitted
                    .iter()
                    .any(|omission| Path::new(&omission.path) == source.as_path())
            })
        })
        .cloned()
        .collect::<Vec<_>>();
    let (files_total, bytes_total) = scan_totals(src, &counted_items, allow_name_omissions)?;
    let mut prog = Progress {
        files_total,
        bytes_total,
        phase: "copy".into(),
        ..Default::default()
    };

    for src_abs in items {
        if cancel.is_cancelled() {
            return Ok(finish_cancelled(stats, &mut prog, on_progress));
        }
        if stats.source_tree.as_ref().is_some_and(|tree| {
            tree.omitted
                .iter()
                .any(|omission| Path::new(&omission.path) == src_abs)
        }) {
            continue;
        }
        let Some(_name) = file_name(src_abs) else {
            continue;
        };
        let dst_abs = transfer_target(dst_dir, src_abs, targets)?;
        let exclusive = targets
            .iter()
            .any(|target| Path::new(&target.source) == src_abs);
        if exclusive && optional_stat(dst, &dst_abs)?.is_some() {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                tr(
                    "Konfliktkopie inzwischen belegt; bitte neu planen",
                    "The conflict copy name is now in use. Please create a new plan.",
                ),
            ));
        }

        let skipped_targets = if policy == OverwritePolicy::Skip && !exclusive {
            match bound_skipped_targets {
                Some(paths) => paths
                    .iter()
                    .filter(|path| Path::new(path).starts_with(&dst_abs))
                    .cloned()
                    .collect(),
                None => find_recursive_conflicts(src, dst, dst_dir, std::slice::from_ref(src_abs))?,
            }
        } else {
            Vec::new()
        };

        // Konflikt-Politik auf der obersten Ebene anwenden.
        if policy == OverwritePolicy::Skip && optional_stat(dst, &dst_abs)?.is_some() {
            let source = src.stat(src_abs)?;
            let target = dst.stat(&dst_abs)?;
            if !source.is_dir || !target.is_dir || source.is_symlink || target.is_symlink {
                stats.skipped += 1;
                continue;
            }
        }

        copy_tree(
            &CopyTreeRequest {
                src,
                dst,
                sandbox,
                cancel,
                policy,
                expected_replacements,
                exclusive_root: exclusive.then_some(dst_abs.as_path()),
                skipped_targets: &skipped_targets,
                allow_name_omissions,
            },
            src_abs,
            &dst_abs,
            &mut stats,
            &mut prog,
            on_progress,
            actuals,
        )?;
        if cancel.is_cancelled() {
            return Ok(finish_cancelled(stats, &mut prog, on_progress));
        }
    }

    prog.phase = "done".into();
    prog.current.clear();
    on_progress(&prog);
    Ok(stats)
}

/// Kopiert rekursiv einen einzelnen Quell-Eintrag (`src_abs`) an die Zielstelle (`dst_abs`).
/// Bei Ordnern werden vorhandene Ziel-Ordner ZUSAMMENGEFÜHRT (nichts wird gelöscht, nur
/// ergänzt/überschrieben). Symlinks werden übersprungen.
#[derive(Clone, Copy)]
struct CopyTreeRequest<'a> {
    src: &'a dyn Vfs,
    dst: &'a dyn Vfs,
    sandbox: &'a Option<PathBuf>,
    cancel: &'a Cancel,
    policy: OverwritePolicy,
    /// `None` ist der ältere direkte API-Weg. `Some`, auch leer, bedeutet: Nur exakt
    /// diese zuvor bestätigten Zielidentitäten dürfen ersetzt werden.
    expected_replacements: Option<&'a [FileConflictProof]>,
    exclusive_root: Option<&'a Path>,
    skipped_targets: &'a [String],
    /// Nur normale additive Copy-Aufträge dürfen unsichere Quellnamen auslassen.
    /// Move und vollständige Konfliktkopien behalten den strikten Baumvertrag.
    allow_name_omissions: bool,
}

fn copy_tree(
    request: &CopyTreeRequest<'_>,
    src_abs: &Path,
    dst_abs: &Path,
    stats: &mut OpStats,
    prog: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<()> {
    let CopyTreeRequest {
        src,
        dst,
        sandbox,
        cancel,
        policy,
        expected_replacements,
        exclusive_root,
        skipped_targets,
        allow_name_omissions,
    } = *request;
    // Auch jedes Kind des neu vergebenen Ordners muss neu entstehen. Ein später
    // fremd angelegtes Kind darf weder übersprungen noch zusammengeführt werden.
    let exclusive_destination = exclusive_root.is_some_and(|root| dst_abs.starts_with(root));
    let meta = src.stat(src_abs)?;
    if dst.additive_content_target_only() && ((!meta.is_file && !meta.is_dir) || meta.is_symlink) {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Diese interaktive Zielsicht erlaubt nur reguläre Dateien und Ordner",
                "This destination view only accepts regular files and folders",
            ),
        ));
    }

    // Symlinks überspringen (v0.1, konsistent mit dem Sync — vermeidet Endlosschleifen).
    if meta.is_symlink || (!meta.is_file && !meta.is_dir) {
        stats.symlinks_skipped += 1;
        return Ok(());
    }

    if policy == OverwritePolicy::Skip
        && skipped_targets
            .iter()
            .any(|path| Path::new(path) == dst_abs)
    {
        if optional_stat(dst, dst_abs)?.is_none() {
            return Err(coded_error(
                io::ErrorKind::Interrupted,
                ErrorCode::PlanDrift,
                tr(
                    "Ein zum Überspringen gebundenes Ziel verschwand; kein neuer Kopierauftrag",
                    "A destination marked to be skipped disappeared. No new copy was scheduled.",
                ),
            ));
        }
        stats.skipped += 1;
        return Ok(());
    }

    if let Some(expected) = expected_replacements
        .and_then(|proofs| {
            proofs
                .iter()
                .find(|proof| Path::new(&proof.path) == dst_abs)
        })
        .and_then(|proof| proof.parent_inheritance.as_ref())
    {
        if file_parent(dst_abs) != Some(expected.identity.display_path.as_path())
            || dst
                .local_parent_inheritance(&expected.identity.display_path)?
                .as_ref()
                != Some(expected)
        {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::PlanDrift,
                tr("Lokale Ziel-Vererbung änderte sich seit der Konfliktbestätigung", "The local destination’s inheritance settings changed after the conflict was confirmed"),
            ));
        }
    }
    if let Some(parent) = file_parent(dst_abs) {
        guard_vfs(dst, sandbox, parent)?;
        dst.create_dir_all(parent)?;
    }
    if exclusive_destination && optional_stat(dst, dst_abs)?.is_some() {
        return Err(coded_error(
            io::ErrorKind::AlreadyExists,
            ErrorCode::PlanDrift,
            tr(
                "Konfliktkopie inzwischen belegt; bitte neu planen",
                "The conflict copy name is now in use. Please create a new plan.",
            ),
        ));
    }
    if policy == OverwritePolicy::Skip {
        if let Some(target) = optional_stat(dst, dst_abs)? {
            if !meta.is_dir || !target.is_dir || target.is_symlink {
                stats.skipped += 1;
                return Ok(());
            }
        }
    }
    let staging_scope = dst
        .staging_scope(dst_abs, sandbox.as_deref())
        .inspect_err(|error| {
            for path in crate::error::recovery_paths(error) {
                actuals.record_temp_recovery_path(path);
            }
        })?;
    let dst = staging_scope.as_deref().unwrap_or(dst);
    let scoped_request = CopyTreeRequest { dst, ..*request };
    let request = &scoped_request;

    let result = (|| -> io::Result<()> {
        if meta.is_dir {
            // Ausgelassene Rohnamen bleiben reine Bilanzwerte. Ausschließlich
            // sichere Namen dürfen zu Quell- und Zielpfaden werden.
            let source_listing = copy_source_listing(
                src,
                src_abs,
                tr("Rekursives Quelllisting", "Recursive source listing"),
                allow_name_omissions,
            )?;
            for raw in &source_listing.omitted_names {
                stats.skipped = stats.skipped.saturating_add(1);
                stats.source_read_limitations.push(if is_en() { format!(
                    "Source folder “{}”: skipped a child name that could not be decoded safely (raw name in hex: {})",
                    src_abs.display(), raw.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
                ) } else { format!(
                    "Quellordner „{}“: nicht sicher dekodierbarer Kindname ausgelassen (Rohname hex: {})",
                    src_abs.display(), raw.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
                ) });
            }
            // Schreib-Ziel absichern, dann Ordner (ggf.) anlegen und Inhalt rekursiv kopieren.
            guard_vfs(dst, sandbox, dst_abs)?;
            // Ein Typkonflikt wird nicht vorab gelöscht. Wir parken ihn atomar, bauen den
            // neuen Ordner und können bei Fehler/Abbruch den alten Eintrag zurückholen.
            let source_metadata = match src.read_copy_metadata(src_abs, &meta, cancel) {
                Ok(source) => source.filter(|source| source.needs_copy()),
                Err(error)
                    if cancel.is_cancelled() && error_code(&error) == ErrorCode::Interrupted =>
                {
                    return Ok(())
                }
                Err(error) => return Err(error),
            };
            let mut directory_metadata = None;
            let (parked, verified_parked, created_destination, created_proof) = match dst
                .stat(dst_abs)
            {
                Ok(_) if exclusive_destination => {
                    return Err(coded_error(
                        io::ErrorKind::AlreadyExists,
                        ErrorCode::PlanDrift,
                        tr(
                            "Konfliktkopie inzwischen belegt; bitte neu planen",
                            "The conflict copy name is now in use. Please create a new plan.",
                        ),
                    ))
                }
                Ok(target) if target.is_dir && !target.is_symlink => (None, None, false, None),
                Ok(_) => {
                    // Typkonflikt: Am Zielnamen liegt kein gewöhnlicher Ordner, sondern
                    // eine Datei, ein Symlink oder eine Spezialdatei. Das ist ein echter
                    // Blattkonflikt, und `Skip` heißt „vorhandenes Ziel unangetastet
                    // lassen". Ohne diese Abfrage würde `Skip` den Eintrag trotzdem
                    // parken und ersetzen — und `move_items` löschte anschließend die
                    // Quelle, obwohl der Nutzer „Überspringen" gewählt hat.
                    if policy == OverwritePolicy::Skip {
                        stats.skipped += 1;
                        return Ok(());
                    }
                    // Zuerst muss das Ziel überhaupt als Ersetzung bestätigt sein —
                    // diese Prüfung berührt das Dateisystem noch nicht.
                    let expected = expected_replacement_for(expected_replacements, dst_abs)?;
                    // Danach wird es atomar in einen exklusiv reservierten
                    // Sicherungsnamen verschoben und ERST DORT auf seine Identität
                    // geprüft. Andersherum bliebe zwischen Prüfung und Verschieben ein
                    // Rennen: Ein paralleler Lauf könnte das Ziel austauschen, und die
                    // Sicherung würde am Ende gelöscht, ohne je geprüft worden zu sein.
                    let parked = park_existing_target(dst, dst_abs, sandbox)?;
                    let verified_parked = match expected {
                        Some(expected) => {
                            match verify_parked_replacement(dst, &parked.path, dst_abs, expected) {
                                Ok(verified) => Some(verified),
                                Err(drift) => {
                                    return Err(restore_parked_target(
                                        dst,
                                        &parked.path,
                                        dst_abs,
                                        parked.removal_proof.as_ref(),
                                        drift,
                                    ));
                                }
                            }
                        }
                        None => parked.removal_proof.clone(),
                    };
                    let best_effort_create =
                        target_file_commit_class(dst, dst_abs)? == FileCommitClass::BestEffort;
                    let created_proof = match dst
                        .create_dir_for_copy(dst_abs, source_metadata.is_some())
                    {
                        Ok(created) => {
                            directory_metadata = created.metadata;
                            let proof = created.removal_proof;
                            if best_effort_create {
                                // Die Anlage ist sichtbar, aber erst der folgende
                                // Eltern-Sync bestätigt ihren endgültigen Ausgang.
                                actuals.record_target_copy_new(None);
                            }
                            proof
                        }
                        Err(MutationFailure::Unchanged(create_error)) => {
                            if best_effort_create {
                                actuals.record_target_copy_new(Some(false));
                            }
                            return Err(restore_parked_target(
                                dst,
                                &parked.path,
                                dst_abs,
                                verified_parked.as_ref(),
                                create_error,
                            ));
                        }
                        Err(MutationFailure::OutcomeUnclear(create_error)) => {
                            if best_effort_create {
                                actuals.record_target_copy_new(None);
                            }
                            let failure = coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                                    "Creating the destination folder reported an error after it may have taken effect ({create_error}). No path-based rollback was attempted. Recovery paths: possible new destination folder: {}; original destination moved aside: {}",
                                    dst_abs.display(),
                                    parked.path.display(),
                                )
                                } else {
                                    format!(
                                    "Das Anlegen des Zielordners meldete erst nach möglicher Wirkung einen Fehler ({create_error}). Kein pfadbasierter Rückweg wurde versucht. Recoverypfade: möglicher neuer Zielordner: {}; geparktes Altziel: {}",
                                    dst_abs.display(),
                                    parked.path.display(),
                                )
                                },
                            );
                            return Err(with_recovery_context(
                                failure,
                                &[&create_error],
                                &[dst_abs, &parked.path],
                            ));
                        }
                    };
                    (Some(parked.path), verified_parked, true, created_proof)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    // `create_dir` ist absichtlich atomar: Entsteht der Name nach dem stat,
                    // brechen wir ab, statt den fremden Ordner stillschweigend zu befüllen.
                    let best_effort_create =
                        target_file_commit_class(dst, dst_abs)? == FileCommitClass::BestEffort;
                    let created_proof = match dst
                        .create_dir_for_copy(dst_abs, source_metadata.is_some())
                    {
                        Ok(created) => {
                            directory_metadata = created.metadata;
                            let proof = created.removal_proof;
                            if best_effort_create {
                                actuals.record_target_copy_new(None);
                            }
                            proof
                        }
                        Err(MutationFailure::Unchanged(error)) => {
                            if best_effort_create {
                                actuals.record_target_copy_new(Some(false));
                            }
                            return Err(error);
                        }
                        Err(MutationFailure::OutcomeUnclear(error)) => {
                            if best_effort_create {
                                actuals.record_target_copy_new(None);
                            }
                            let failure = coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                                    "Creating the destination folder reported an error after it may have taken effect ({error}). The visible name was left untouched. Recovery path: possible new destination folder: {}",
                                    dst_abs.display(),
                                )
                                } else {
                                    format!(
                                    "Das Anlegen des Zielordners meldete erst nach möglicher Wirkung einen Fehler ({error}). Der sichtbare Name blieb unangetastet. Recoverypfad: möglicher neuer Zielordner: {}",
                                    dst_abs.display(),
                                )
                                },
                            );
                            return Err(with_recovery_context(failure, &[&error], &[dst_abs]));
                        }
                    };
                    (None, None, true, created_proof)
                }
                Err(error) => return Err(error),
            };

            if created_destination {
                prog.had_effect = true;
                on_progress(prog);
                if let Err(sync_error) = sync_parent(dst, dst_abs) {
                    return rollback_created_target(
                        dst,
                        dst_abs,
                        parked.as_deref(),
                        verified_parked.as_ref(),
                        created_proof.as_ref(),
                        Some(coded_error(
                            io::ErrorKind::Other,
                            ErrorCode::OutcomeUnclear,
                            if is_en() {
                                format!(
                            "The new destination folder was visibly created at {}, but its parent directory could not be confirmed as durable ({sync_error}). Recovery paths: unchanged source: {}; possible destination folder: {}",
                            dst_abs.display(),
                            src_abs.display(),
                            dst_abs.display(),
                        )
                            } else {
                                format!(
                            "Der neue Zielordner {} wurde sichtbar angelegt, aber sein Elternordner konnte nicht bestätigt werden ({sync_error}). Recoverypfade: unveränderte Quelle: {}; möglicher Zielordner: {}",
                            dst_abs.display(),
                            src_abs.display(),
                            dst_abs.display(),
                        )
                            },
                        )),
                    );
                }
                if target_file_commit_class(dst, dst_abs)? == FileCommitClass::BestEffort {
                    actuals.record_target_copy_new(Some(true));
                }
            }

            let copy_result = (|| -> io::Result<()> {
                for child in source_listing.entries {
                    if cancel.is_cancelled() {
                        return Ok(());
                    }
                    #[cfg(windows)]
                    if src.is_local() || dst.is_local() {
                        crate::path::validate_windows_file_name(&child.entry.name)?;
                    }
                    copy_tree(
                        request,
                        &src.child_path(src_abs, &child.entry.name),
                        &dst.child_path(dst_abs, &child.entry.name),
                        stats,
                        prog,
                        on_progress,
                        actuals,
                    )?;
                }
                if !cancel.is_cancelled() {
                    // Der letzte Datei-EOF schützt seinen Inhalt. Ein danach
                    // geänderter Ordnerbestand braucht einen eigenen Schlusscheck.
                    src.interactive_copy_children(src_abs)?;
                }
                Ok(())
            })();

            if copy_result.is_err() || cancel.is_cancelled() {
                if created_destination {
                    // Der Zielname kann seit dem letzten Zugriff ausgetauscht worden sein.
                    // Der Rückweg darf deshalb nur einen schon bei der Anlage atomar
                    // gebundenen Eintrag entfernen. Fehlt diese Provider-Garantie, meldet
                    // er die bekannten Recoverypfade und lässt beide Einträge stehen.
                    return rollback_created_target(
                        dst,
                        dst_abs,
                        parked.as_deref(),
                        verified_parked.as_ref(),
                        created_proof.as_ref(),
                        copy_result.err(),
                    );
                }
                return copy_result.map_err(|error| {
                    if src.interactive_additive_only() || dst.additive_content_target_only() {
                        with_recovery_context(coded_error(error.kind(), error_code(&error),
                            if is_en() { format!("{error}. Files already added may remain in the existing destination tree. Check: {}", dst_abs.display()) } else { format!("{error}. Bereits ergänzte Dateien können im bestehenden Zielteilbaum erhalten sein; prüfen: {}", dst_abs.display()) }),
                            &[&error], &[dst_abs])
                    } else { error }
                });
            }
            copy_result?;

            // Rechte erst NACH dem rekursiven Füllen anwenden. Ein Quellordner mit 0555
            // würde sonst seine eigenen noch ausstehenden Schreibzugriffe blockieren.
            if created_destination {
                let metadata_result = (|| -> io::Result<()> {
                    #[cfg(windows)]
                    let stream_note = copy_new_streams(
                        src,
                        src_abs,
                        &meta,
                        dst,
                        dst_abs,
                        directory_metadata.as_ref(),
                        cancel,
                    )?;
                    let report = apply_copy_metadata(
                        source_metadata.as_ref(),
                        directory_metadata.as_ref(),
                        cancel,
                    )?;
                    let mut report = report;
                    #[cfg(windows)]
                    if let Some(note) = stream_note {
                        report.limitations.push(note.into());
                    }
                    apply_copy_mtime(
                        dst,
                        dst_abs,
                        src.read_copy_mtime(src_abs, &meta)?,
                        &mut report,
                    )?;
                    record_copy_metadata(stats, actuals, report);
                    let creation_time = src.read_copy_creation_time(src_abs, &meta)?;
                    if apply_copy_creation_time(dst, dst_abs, creation_time)? {
                        record_creation_time_omission(stats, actuals);
                    }
                    if dst.supports_mode_write_at(dst_abs)? {
                        if let Some(mode) = meta.mode {
                            dst.set_mode(dst_abs, mode)?;
                        }
                    }
                    if dst.has_private_staging() {
                        let actual = dst.stat(dst_abs)?;
                        if (dst.supports_mode_write_at(dst_abs)?
                            && meta.mode.is_some_and(|mode| actual.mode != Some(mode)))
                            || (dst.supports_mtime_write()
                                && meta.mtime.is_some_and(|mtime| actual.mtime != Some(mtime)))
                        {
                            return Err(io::Error::other(tr(
                                "Ordner-Metadaten stimmen im Readback nicht überein",
                                "The folder metadata does not match on readback",
                            )));
                        }
                    }
                    // Die Kinder sind bereits einzeln bestätigt. Dieser letzte Sync
                    // bindet die abschließenden Ordner-Metadaten vor einem möglichen
                    // Quellabbau an den sichtbaren Zielordner.
                    crate::local_fs::accept_windows_dir_sync_gap(dst.sync_dir(dst_abs))?;
                    let report = finish_copy_flags(
                        dst,
                        source_metadata.as_ref(),
                        directory_metadata.as_ref(),
                        dst_abs,
                    )?;
                    record_copy_metadata(stats, actuals, report);
                    Ok(())
                })();
                if let Err(metadata_error) = metadata_result {
                    if cancel.is_cancelled()
                        && error_code(&metadata_error) == ErrorCode::Interrupted
                    {
                        return rollback_created_target(
                            dst,
                            dst_abs,
                            parked.as_deref(),
                            verified_parked.as_ref(),
                            created_proof.as_ref(),
                            None,
                        );
                    }
                    return rollback_created_target(
                        dst,
                        dst_abs,
                        parked.as_deref(),
                        verified_parked.as_ref(),
                        created_proof.as_ref(),
                        Some(coded_error(
                            io::ErrorKind::Other,
                            ErrorCode::OutcomeUnclear,
                            if is_en() {
                                format!(
                                "The final metadata or directory sync for the destination folder {} could not be confirmed ({metadata_error}). Recovery paths: unchanged source: {}; possible destination folder: {}",
                                dst_abs.display(),
                                src_abs.display(),
                                dst_abs.display(),
                            )
                            } else {
                                format!(
                                "Die abschließenden Metadaten oder der Verzeichnis-Sync des Zielordners {} konnten nicht bestätigt werden ({metadata_error}). Recoverypfade: unveränderte Quelle: {}; möglicher Zielordner: {}",
                                dst_abs.display(),
                                src_abs.display(),
                                dst_abs.display(),
                            )
                            },
                        )),
                    );
                }
                // Die Provider-Vorschau koppelt neue Dateien und neue Verzeichnisse an
                // dieselbe Commitklasse. Erst nachdem Anlage, Metadaten und Dir-Sync
                // vollständig bestätigt sind, erscheint diese tatsächliche schwächere
                // Zielwirkung in der Ergebnisbilanz.
                stats.target_copy_new_best_effort |=
                    target_file_commit_class(dst, dst_abs)? == FileCommitClass::BestEffort;
            }

            if !created_destination {
                #[cfg(windows)]
                if src.is_local() {
                    let complete = (|| -> io::Result<bool> {
                        let source_streams = src.copy_streams(src_abs, &meta, cancel)?;
                        if source_streams.is_empty() {
                            return Ok(true);
                        }
                        if !dst.is_local() {
                            return Ok(false);
                        }
                        let target = dst.stat(dst_abs)?;
                        let target_streams = dst.copy_streams(dst_abs, &target, cancel)?;
                        Ok(source_streams
                            .iter()
                            .all(|source| target_streams.contains(source)))
                    })();
                    if !matches!(complete, Ok(true)) {
                        let note = if !dst.is_local() {
                            tr(
                                "Benannte NTFS-Datenströme des Quellordners konnten beim Zusammenführen am Remote-Ziel nicht übernommen werden.",
                                "The source folder's named NTFS streams could not be preserved when merging into a remote destination.",
                            )
                        } else if complete.is_err() {
                            tr(
                                "Benannte NTFS-Datenströme konnten beim Zusammenführen nicht vollständig geprüft werden und wurden ausgelassen.",
                                "NTFS named streams could not be fully verified during the merge and were skipped.",
                            )
                        } else {
                            tr(
                                "Beim Zusammenführen blieben benannte NTFS-Datenströme des vorhandenen Zielordners erhalten. Fehlende oder abweichende Quellströme wurden ausgelassen.",
                                "Merging preserved the existing destination folder's NTFS named streams. Missing or different source streams were skipped.",
                            )
                        };
                        record_copy_metadata(
                            stats,
                            actuals,
                            crate::vfs::FileCopyMetadataReport {
                                limitations: vec![note.into()],
                                ..Default::default()
                            },
                        );
                    }
                }
                if let Some(source) = source_metadata
                    .as_ref()
                    .filter(|source| source.omitted_report().resource_fork_incomplete)
                {
                    record_copy_metadata(stats, actuals, source.omitted_report());
                }
            }

            let limitations = dst.interactive_write_limitations();
            stats
                .target_write_limitations
                .extend(limitations.iter().cloned());
            actuals.target_write_limitations.extend(limitations);
            if let Some(backup) = parked {
                if let Err(error) = remove_bound_backup(dst, &backup, verified_parked.as_ref()) {
                    actuals.record_temp_recovery_path(backup.to_string_lossy().into_owned());
                    if verified_parked.as_ref().is_some_and(|proof| {
                        dst.staged_backup_is_retained(&backup, proof)
                            .unwrap_or(false)
                    }) {
                        actuals
                            .retained_backup_paths
                            .push(backup.to_string_lossy().into_owned());
                        stats
                            .temp_recovery_paths
                            .push(backup.to_string_lossy().into_owned());
                        stats
                            .retained_backup_paths
                            .push(backup.to_string_lossy().into_owned());
                    } else {
                        return Err(error);
                    }
                }
            }
        } else {
            // Datei. Ziel absichern. Ein möglicher Typkonflikt wird erst NACH der vollständig
            // geschriebenen Temp-Datei umgehängt; so bleibt das alte Ziel bei Abbruch erhalten.
            guard_vfs(dst, sandbox, dst_abs)?;
            let replace_existing = optional_stat(dst, dst_abs)?.is_some();
            if replace_existing && exclusive_destination {
                return Err(coded_error(
                    io::ErrorKind::AlreadyExists,
                    ErrorCode::PlanDrift,
                    tr(
                        "Konfliktkopie inzwischen belegt; bitte neu planen",
                        "The conflict copy name is now in use. Please create a new plan.",
                    ),
                ));
            }
            if replace_existing && policy == OverwritePolicy::Skip {
                stats.skipped += 1;
                return Ok(());
            }
            let expected_replacement = if replace_existing {
                expected_replacement_for(expected_replacements, dst_abs)?
            } else {
                None
            };
            prog.current = file_name(dst_abs).unwrap_or_default();
            on_progress(prog);
            let outcome = match copy_file_stream(
                FileTransferRequest {
                    src,
                    src_path: src_abs,
                    dst,
                    dst_path: dst_abs,
                    sandbox,
                    replace_existing,
                    expected_replacement,
                    source_mtime: src.read_copy_mtime(src_abs, &meta)?,
                    source_mode: meta.mode,
                    source_created: src.read_copy_creation_time(src_abs, &meta)?,
                    source_entry: &meta,
                },
                cancel,
                prog,
                on_progress,
            ) {
                Ok(outcome) => outcome,
                Err(failure) => {
                    if let Some(effect) = failure.unclear_effect {
                        actuals.mark_unclear(effect);
                    }
                    if let Some(path) = failure.temp_recovery_path {
                        actuals.record_temp_recovery_path(path);
                    }
                    return Err(failure.error);
                }
            };
            if let Some(recovery_path) = &outcome.temp_recovery_path {
                if outcome.complete {
                    stats.retained_backup_paths.push(recovery_path.clone());
                    actuals.retained_backup_paths.push(recovery_path.clone());
                }
                stats.temp_recovery_paths.push(recovery_path.clone());
                actuals.record_temp_recovery_path(recovery_path.clone());
            }
            if !outcome.complete {
                return Ok(());
            }
            record_copy_metadata(stats, actuals, outcome.metadata_report);
            if outcome.creation_time_omitted {
                record_creation_time_omission(stats, actuals);
            }
            stats.target_copy_new_best_effort |= outcome.target_copy_new_best_effort;
            stats.target_replace_best_effort |= outcome.target_replace_best_effort;
            if outcome.target_copy_new_best_effort {
                actuals.record_target_copy_new(Some(true));
            }
            if outcome.target_replace_best_effort {
                actuals.record_target_replace(Some(true));
            }
            let metadata_limitations = dst.interactive_write_limitations();
            stats
                .target_write_limitations
                .extend(metadata_limitations.iter().cloned());
            actuals
                .target_write_limitations
                .extend(metadata_limitations);
            stats.files = stats.files.saturating_add(1);
            stats.bytes = stats.bytes.saturating_add(meta.size);
            prog.files_done = prog.files_done.saturating_add(1);
            on_progress(prog);
            if let Some(error) = outcome.completion_error {
                return Err(error);
            }
        }
        Ok(())
    })();
    let result = if staging_scope.is_some() {
        crate::atomic_file::finish_staging_scope(dst, result, |_, path| {
            if !stats.temp_recovery_paths.contains(&path) {
                stats.temp_recovery_paths.push(path.clone());
            }
            actuals.record_temp_recovery_path(path);
        })
    } else {
        result
    };
    if let Err(error) = &result {
        for path in crate::error::recovery_paths(error) {
            actuals.record_temp_recovery_path(path);
        }
    }
    // Der Rückweg eines übergeordneten Ordners kann den Kindfehler neu aufbauen.
    // Schon bekannte Kindreste bleiben deshalb auch im endgültigen Errorpayload.
    result.map_err(|error| crate::error::with_recovery_paths(error, &actuals.temp_recovery_paths))
}

// ---------------------------------------------------------------------------
// Verschieben
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn copy_new_streams(
    src: &dyn Vfs,
    source: &Path,
    entry: &Entry,
    dst: &dyn Vfs,
    target: &Path,
    binding: Option<&crate::vfs::FileCopyMetadataTarget>,
    cancel: &Cancel,
) -> io::Result<Option<&'static str>> {
    // Fremde Merge-Ordner bleiben unverändert. Nur neue Ordner und eigene
    // Tempdateien dürfen vor der Übernahme zusätzliche Ströme erhalten.
    if !src.is_local() {
        return Ok(None);
    }
    let streams = match src.copy_streams(source, entry, cancel) {
        Ok(streams) => streams,
        Err(error) if dst.is_local() || cancel.is_cancelled() => return Err(error),
        Err(_) => {
            return Ok(Some(tr(
                "Benannte NTFS-Datenströme konnten für das Remote-Ziel nicht geprüft werden.",
                "Named NTFS streams could not be inspected for the remote destination.",
            )))
        }
    };
    if streams.is_empty() {
        return Ok(None);
    }
    if !dst.is_local() {
        return Ok(Some(tr(
            "Benannte NTFS-Datenströme wurden am Remote-Ziel ausgelassen.",
            "Named NTFS streams were skipped on the remote destination.",
        )));
    }
    let directory = if entry.is_dir {
        target
    } else {
        file_parent(target).ok_or_else(undecodable_name_error)?
    };
    // Für FAT/exFAT bleibt die normale Inhaltskopie möglich. Beim Move
    // verhindert der unabhängige Zielvergleich weiterhin den Quellabbau.
    if dst.metadata_capabilities(directory)?.named_streams
        == crate::metadata::Capability::Unsupported
    {
        return Ok(Some(tr("Das Ziel unterstützt keine benannten NTFS-Datenströme. Nur der Hauptinhalt wurde kopiert.", "The destination does not support named NTFS streams. Only the main content was copied.")));
    }
    let created = dst.stat(target)?;
    if !binding.is_some_and(|target| {
        created.device == Some(target.created.volume)
            && created.inode == Some(target.created.file_id_lo)
            && created.inode_high == target.created.file_id_hi
    }) {
        return Err(crate::real_mode::plan_drift(tr(
            "Ziel des NTFS-Stroms geändert",
            "NTFS stream destination changed",
        )));
    }
    for item in &streams {
        let mut reader = src.open_copy_stream(source, entry, &item.name, false)?;
        let mut writer = dst.open_copy_stream(target, &created, &item.name, true)?;
        let copy = copy_stream(&mut reader, &mut writer, cancel, &mut |_| {})?;
        if !copy.complete {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if copy.bytes != item.value.size || copy.hash.as_bytes() != &item.value.digest {
            return Err(crate::real_mode::plan_drift(tr(
                "NTFS-Datenstrom geändert",
                "NTFS data stream changed",
            )));
        }
        writer.sync_all()?;
    }
    if dst.copy_streams(target, &created, cancel)? != streams {
        return Err(io::Error::other(tr(
            "NTFS-Datenströme unvollständig",
            "Incomplete NTFS data streams",
        )));
    }
    Ok(None)
}

struct MoveSnapshotEntry {
    relative: String,
    is_dir: bool,
    size: u64,
    mtime: Option<i64>,
    mode: Option<u32>,
    created: Option<crate::vfs::FileCreationTime>,
    precise_mtime: Option<crate::vfs::FileTimestamp>,
    content_hash: Option<[u8; 32]>,
    native_version: Option<[u8; 32]>,
    resource_digest: Option<[u8; 32]>,
    #[cfg(windows)]
    streams: Vec<crate::metadata::NamedBlobSummary>,
    /// Bei einem Merge gehört der Zielordner schon dem Zielbestand. Sein Modus darf
    /// nicht still an den Quellordner angeglichen werden. `Some` bindet diesen
    /// Vorzustand; `None` bedeutet, dass der Ordner von diesem Move neu entsteht.
    destination_preexisting_mode: Option<Option<u32>>,
}

struct MoveSourceBinding {
    entries: Vec<MoveSnapshotEntry>,
    removal_proof: Option<MoveSourceRemovalProof>,
}

/// Liest den gesamten Quellbestand vor dem Kopieren. Der Digest allein erlaubt noch
/// keine Entfernung: Erst `bind_move_source_for_removal` darf ihn provideratomar an
/// eine unveränderliche Version der Datei beziehungsweise des ganzen Baums binden.
fn bind_move_source(
    src: &dyn Vfs,
    source: &Path,
    cancel: &Cancel,
) -> io::Result<MoveSourceBinding> {
    fn collect(
        src: &dyn Vfs,
        path: &Path,
        relative: &str,
        entries: &mut Vec<MoveSnapshotEntry>,
        digest: &mut blake3::Hasher,
        removal_possible: &mut bool,
        cancel: &Cancel,
    ) -> io::Result<()> {
        let metadata = src.stat(path)?;
        if metadata.is_symlink || (!metadata.is_file && !metadata.is_dir) {
            // Solche Einträge kopiert Doppeldecker bewusst nicht. Wir lesen sie vor
            // dem ersten Zielschreiben trotzdem und markieren den ganzen Quellbaum als
            // nicht entfernbar. Nach dem Kopieren bleibt er vollständig stehen; ein
            // rekursives Löschen anhand seines Pfadnamens findet niemals statt.
            digest.update(&(relative.len() as u64).to_le_bytes());
            digest.update(relative.as_bytes());
            digest.update(&[2]);
            *removal_possible = false;
            return Ok(());
        }
        digest.update(&(relative.len() as u64).to_le_bytes());
        digest.update(relative.as_bytes());
        digest.update(&[u8::from(metadata.is_dir)]);
        digest.update(&metadata.size.to_le_bytes());
        digest.update(&metadata.mtime.unwrap_or(i64::MIN).to_le_bytes());
        digest.update(&metadata.mode.unwrap_or(u32::MAX).to_le_bytes());

        let content_hash = if metadata.is_file {
            let hash = *hash_vfs_file(src, path)?.as_bytes();
            digest.update(&hash);
            Some(hash)
        } else {
            None
        };
        // Der Baumbeleg behält nur Werte; native FDs enden vor der Rekursion.
        let (native_version, resource_digest) = {
            let native = src.read_copy_metadata(path, &metadata, cancel)?;
            (
                native.as_ref().map(|value| value.version_digest()),
                native
                    .as_ref()
                    .filter(|value| value.resource_needed())
                    .and_then(|value| value.resource_digest()),
            )
        };
        let precise_mtime = src.read_copy_mtime(path, &metadata)?;
        if let Some(time) = precise_mtime {
            digest.update(&time.seconds.to_le_bytes());
            digest.update(&time.nanoseconds.to_le_bytes());
        }
        #[cfg(windows)]
        let streams = {
            let streams = src.copy_streams(path, &metadata, cancel)?;
            digest.update(&(streams.len() as u64).to_le_bytes());
            for stream in &streams {
                digest.update(&(stream.name.len() as u64).to_le_bytes());
                digest.update(&stream.name);
                digest.update(&stream.value.size.to_le_bytes());
                digest.update(&stream.value.digest);
            }
            streams
        };
        entries.push(MoveSnapshotEntry {
            relative: relative.to_owned(),
            is_dir: metadata.is_dir,
            size: metadata.size,
            mtime: metadata.mtime,
            mode: metadata.mode,
            created: src.read_copy_creation_time(path, &metadata)?,
            precise_mtime,
            content_hash,
            native_version,
            resource_digest,
            #[cfg(windows)]
            streams,
            destination_preexisting_mode: None,
        });

        if metadata.is_dir {
            let listing = src.list_complete(path)?;
            require_complete_safe_listing(
                &listing,
                tr("Move-Quellbindung", "Move source verification"),
            )?;
            let mut children = listing.entries.iter().collect::<Vec<_>>();
            children.sort_by(|left, right| left.raw_name.cmp(&right.raw_name));
            for child in children {
                collect(
                    src,
                    &src.child_path(path, &child.entry.name),
                    &if relative.is_empty() {
                        child.entry.name.clone()
                    } else {
                        format!("{relative}/{}", child.entry.name)
                    },
                    entries,
                    digest,
                    removal_possible,
                    cancel,
                )?;
            }
        }
        Ok(())
    }

    let mut entries = Vec::new();
    let mut digest = blake3::Hasher::new();
    let mut removal_possible = true;
    collect(
        src,
        source,
        "",
        &mut entries,
        &mut digest,
        &mut removal_possible,
        cancel,
    )?;
    let content_digest = *digest.finalize().as_bytes();
    let recursive = entries.first().is_some_and(|entry| entry.is_dir);
    let removal_proof = if removal_possible {
        src.bind_move_source_for_removal(source, content_digest, recursive)?
    } else {
        None
    };
    if removal_proof
        .as_ref()
        .is_some_and(|proof| proof.content_digest != content_digest || proof.recursive != recursive)
    {
        return Err(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            tr(
                "Provider lieferte einen Move-Quellbeleg für einen anderen Inhaltsdigest",
                "The provider returned a move source record for a different content digest",
            ),
        ));
    }
    Ok(MoveSourceBinding {
        entries,
        removal_proof,
    })
}

fn bind_existing_move_destination_directories(
    dst: &dyn Vfs,
    destination: &Path,
    binding: &mut MoveSourceBinding,
) -> io::Result<()> {
    for expected in &mut binding.entries {
        if !expected.is_dir {
            continue;
        }
        let path = if expected.relative.is_empty() {
            destination.to_path_buf()
        } else {
            dst.child_path(destination, &expected.relative)
        };
        match dst.stat(&path) {
            Ok(entry) if entry.is_dir && !entry.is_symlink => {
                expected.destination_preexisting_mode = Some(entry.mode);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Liest jeden zuvor gebundenen Quellpfad am Ziel zurück. Zusätzliche Einträge
/// eines zusammengeführten Zielordners sind erlaubt; jeder erwartete Dateiinhalt
/// muss jedoch exakt dem vor dem Kopieren gebildeten Hash entsprechen.
fn verify_move_destination(
    dst: &dyn Vfs,
    destination: &Path,
    binding: &MoveSourceBinding,
    cancel: &Cancel,
) -> io::Result<()> {
    for expected in &binding.entries {
        let path = if expected.relative.is_empty() {
            destination.to_path_buf()
        } else {
            dst.child_path(destination, &expected.relative)
        };
        let actual = dst.stat(&path).map_err(|error| {
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() { format!(
                    "The copied move destination could not be read back completely ({}: {error})",
                    path.display()
                ) } else { format!(
                    "Das kopierte Move-Ziel konnte nicht vollständig zurückgelesen werden ({}: {error})",
                    path.display()
                ) },
            )
        })?;
        if actual.is_symlink
            || actual.is_dir != expected.is_dir
            || (!expected.is_dir && (!actual.is_file || actual.size != expected.size))
        {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The copied move destination does not match the bound source type or size: {}",
                    path.display()
                )
                } else {
                    format!(
                    "Das kopierte Move-Ziel stimmt in Typ oder Größe nicht mit der gebundenen Quelle überein: {}",
                    path.display()
                )
                },
            ));
        }
        if let Some(expected_hash) = expected.content_hash {
            if hash_vfs_file(dst, &path)?.as_bytes() != &expected_hash {
                return Err(coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The copied move destination does not match the bound source contents: {}",
                        path.display()
                    )
                    } else {
                        format!(
                            "Das kopierte Move-Ziel hat nicht den gebundenen Quellinhalt: {}",
                            path.display()
                        )
                    },
                ));
            }
        }
        #[cfg(windows)]
        if !expected.streams.is_empty() {
            let actual_streams = dst.copy_streams(&path, &actual, cancel)?;
            if expected
                .streams
                .iter()
                .any(|item| !actual_streams.contains(item))
            {
                return Err(io::Error::other(tr(
                    "NTFS-Datenströme am Ziel fehlen oder weichen ab. Quelle bleibt erhalten.",
                    "Missing or changed NTFS streams at destination. Source retained.",
                )));
            }
        }
        if let Some(resource) = expected.resource_digest {
            let actual_resource = dst
                .read_copy_metadata(&path, &actual, cancel)?
                .and_then(|value| value.resource_digest());
            if actual_resource != Some(resource) {
                return Err(crate::real_mode::plan_drift(tr(
                    "Ressourcen-Fork des Move-Ziels wurde nach dem Kopieren verändert",
                    "The destination resource fork changed after copying",
                )));
            }
        }
        if dst.supports_mtime_write()
            && dst.supports_precise_copy_mtime()
            && expected.destination_preexisting_mode.is_none()
            && expected.precise_mtime.is_some()
            && dst.read_copy_mtime(&path, &actual)? != expected.precise_mtime
        {
            return Err(crate::real_mode::plan_drift(tr(
                "Änderungszeit des Move-Ziels nach dem Kopieren verändert",
                "The move destination’s modification time changed after copying",
            )));
        }
        let mode_write = dst.supports_mode_write_at(if expected.is_dir {
            &path
        } else {
            path.parent().ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Move-Ziel benötigt einen Elternordner",
                        "The move destination requires a parent folder",
                    ),
                )
            })?
        })?;
        let metadata_mismatch = if expected.is_dir {
            match expected.destination_preexisting_mode {
                // Beim Zusammenführen verändert schon ein neu angelegtes Kind die
                // Ordnerzeit. Identitätsrelevant und von Fileops unverändert bleibt
                // hier der zuvor gebundene Zielmodus; Quellmetadaten gelten nur für
                // einen von dieser Operation neu angelegten Zielordner.
                Some(mode) => mode_write && mode.is_some_and(|mode| actual.mode != Some(mode)),
                None => {
                    (dst.supports_mtime_write()
                        && expected
                            .mtime
                            .is_some_and(|mtime| actual.mtime != Some(mtime)))
                        || (mode_write
                            && expected.mode.is_some_and(|mode| actual.mode != Some(mode)))
                }
            }
        } else {
            (dst.supports_mtime_write()
                && expected
                    .mtime
                    .is_some_and(|mtime| actual.mtime != Some(mtime)))
                || (mode_write && expected.mode.is_some_and(|mode| actual.mode != Some(mode)))
        };
        if metadata_mismatch {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The transferred metadata at the move destination does not match the bound source: {}",
                    path.display()
                )
                } else {
                    format!(
                    "Die übertragenen Metadaten des Move-Ziels stimmen nicht mit der gebundenen Quelle überein: {}",
                    path.display()
                )
                },
            ));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn verify_source_streams(
    src: &dyn Vfs,
    path: &Path,
    entry: &Entry,
    expected: &MoveSnapshotEntry,
    cancel: &Cancel,
) -> io::Result<()> {
    if src.copy_streams(path, entry, cancel)? != expected.streams {
        return Err(crate::real_mode::plan_drift(tr(
            "NTFS-Datenströme der Quelle geändert",
            "Source NTFS data streams changed",
        )));
    }
    Ok(())
}

fn verify_move_source_entry(
    src: &dyn Vfs,
    source: &Path,
    expected: &MoveSnapshotEntry,
    cancel: &Cancel,
) -> io::Result<()> {
    let actual = src.stat(source)?;
    if actual.is_symlink
        || actual.is_dir != expected.is_dir
        || (!expected.is_dir && (!actual.is_file || actual.size != expected.size))
        || actual.mtime != expected.mtime
        || actual.mode != expected.mode
        || src.read_copy_creation_time(source, &actual)? != expected.created
        || src.read_copy_mtime(source, &actual)? != expected.precise_mtime
    {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            if is_en() {
                format!(
                    "The type, size, or metadata of the move source changed: {}",
                    source.display()
                )
            } else {
                format!(
                    "Typ, Größe oder Metadaten der Move-Quelle haben sich geändert: {}",
                    source.display()
                )
            },
        ));
    }
    #[cfg(windows)]
    verify_source_streams(src, source, &actual, expected, cancel)?;
    if let Some(version) = expected.native_version {
        if src
            .read_copy_metadata(source, &actual, cancel)?
            .map(|value| value.version_digest())
            != Some(version)
        {
            return Err(crate::real_mode::plan_drift(tr(
                "Native Metadaten der Move-Quelle wurden nach dem Kopieren verändert",
                "The native metadata of the move source changed after copying",
            )));
        }
    }
    if let Some(expected_hash) = expected.content_hash {
        if hash_vfs_file(src, source)?.as_bytes() != &expected_hash {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                if is_en() {
                    format!("The move source contents changed: {}", source.display())
                } else {
                    format!(
                        "Der Inhalt der Move-Quelle hat sich geändert: {}",
                        source.display()
                    )
                },
            ));
        }
    }
    Ok(())
}

/// Entfernt einen vollständig rückgelesenen Quellbaum im begrenzten Best-Effort-
/// Modus. Vor der ersten Wirkung wird der gesamte Bestand erneut geprüft. Danach
/// werden nur einzelne gebundene Blätter und zuletzt nachweislich leere Ordner
/// entfernt; ein rekursives Löschen anhand des Wurzelnamens ist ausdrücklich verboten.
fn remove_move_source_best_effort(
    src: &dyn Vfs,
    source: &Path,
    binding: &MoveSourceBinding,
    cancel: &Cancel,
    on_first_remove: impl FnOnce(),
) -> io::Result<()> {
    for expected in &binding.entries {
        let path = if expected.relative.is_empty() {
            source.to_path_buf()
        } else {
            src.child_path(source, &expected.relative)
        };
        verify_move_source_entry(src, &path, expected, cancel)?;
        if expected.is_dir {
            let listing = src.list_complete(&path)?;
            require_complete_safe_listing(&listing, tr("Move-Quellprüfung", "Move source check"))?;
            let mut actual_names = listing
                .entries
                .iter()
                .map(|entry| entry.entry.name.clone())
                .collect::<Vec<_>>();
            actual_names.sort();
            let mut expected_names = binding
                .entries
                .iter()
                .filter_map(|candidate| {
                    let (parent, name) = candidate
                        .relative
                        .rsplit_once('/')
                        .unwrap_or(("", &candidate.relative));
                    (!name.is_empty() && parent == expected.relative).then(|| name.to_owned())
                })
                .collect::<Vec<_>>();
            expected_names.sort();
            if actual_names != expected_names {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    if is_en() {
                        format!(
                            "The complete listing of the move source changed: {}",
                            path.display()
                        )
                    } else {
                        format!(
                            "Der vollständige Move-Quellbestand hat sich geändert: {}",
                            path.display()
                        )
                    },
                ));
            }
        }
    }

    let mut on_first_remove = Some(on_first_remove);
    for expected in binding.entries.iter().rev() {
        let path = if expected.relative.is_empty() {
            source.to_path_buf()
        } else {
            src.child_path(source, &expected.relative)
        };
        if expected.is_dir {
            let listing = src.list_complete(&path)?;
            require_complete_safe_listing(&listing, tr("Move-Quellabbau", "Move source removal"))?;
            if !listing.entries.is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::DirectoryNotEmpty,
                    if is_en() {
                        format!("The move source folder is not empty: {}", path.display())
                    } else {
                        format!("Move-Quellordner ist nicht leer: {}", path.display())
                    },
                ));
            }
            #[cfg(windows)]
            verify_source_streams(src, &path, &src.stat(&path)?, expected, cancel)?;
            if let Some(mark_started) = on_first_remove.take() {
                mark_started();
            }
            src.remove_move_empty_dir_best_effort(&path)?;
        } else {
            // Direkt vor jedem irreversiblen Blatt-Remove wird Inhalt und Metadaten
            // nochmals gelesen. Ein Austausch nach der Gesamtprüfung bleibt dadurch
            // auf genau diese eine Datei begrenzt und kann nie einen ganzen Baum treffen.
            verify_move_source_entry(src, &path, expected, cancel)?;
            if let Some(mark_started) = on_first_remove.take() {
                mark_started();
            }
            src.remove_move_leaf_best_effort(&path)?;
        }
        sync_parent(src, &path)?;
    }
    Ok(())
}

/// Verschiebt die (absoluten) `items` in den Zielordner `dst_dir`.
///
/// Schnellweg: [`Vfs::rename_noreplace`] (auf gleichem Volume atomar und sofort). Scheitert das
/// (z. B. über Volume-Grenzen, `EXDEV`, oder wenn ein Ziel-Ordner schon existiert), wird
/// auf Kopieren + Löschen der Quelle ausgewichen. Bei gesetzter Sandbox müssen QUELLE UND
/// ZIEL darunter liegen (Verschieben entfernt die Quelle an ihrem alten Ort).
pub fn move_items(
    request: FileOperationRequest<'_>,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> io::Result<OpStats> {
    move_items_inner(
        request,
        FileTransferBindings::default(),
        false,
        cancel,
        on_progress,
        &mut FileOperationActuals::default(),
    )
}

#[cfg(test)]
pub(crate) fn move_items_with_conflict_proofs_tracked(
    request: FileOperationRequest<'_>,
    expected_replacements: &[FileConflictProof],
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    move_items_inner(
        request,
        FileTransferBindings {
            replacements: Some(expected_replacements),
            ..FileTransferBindings::default()
        },
        false,
        cancel,
        on_progress,
        actuals,
    )
}

pub(crate) fn move_items_with_targets_tracked(
    request: FileOperationRequest<'_>,
    bindings: FileTransferBindings<'_>,
    rename_only: bool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    move_items_inner(
        request,
        bindings,
        rename_only,
        cancel,
        on_progress,
        actuals,
    ).map_err(|error| {
        if !bindings.targets.is_empty() && error.kind() == io::ErrorKind::AlreadyExists {
            with_recovery_context(coded_error(io::ErrorKind::AlreadyExists, ErrorCode::PlanDrift,
                if is_en() { format!("A confirmed conflict copy name is now in use ({error}). Please create a new plan.") } else { format!("Ein bestätigter Konfliktkopie-Name wurde inzwischen belegt ({error}); bitte neu planen") }), &[&error], &[])
        } else { error }
    })
}

fn move_items_inner(
    request: FileOperationRequest<'_>,
    bindings: FileTransferBindings<'_>,
    rename_only: bool,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
    actuals: &mut FileOperationActuals,
) -> io::Result<OpStats> {
    if request.dst.additive_content_target_only() {
        return Err(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr(
                "Die additive WebDAV-Zielsicht erlaubt keine Quellentfernung",
                "This WebDAV destination view allows additions only and cannot remove the source",
            ),
        ));
    }
    if request.src.interactive_additive_only() {
        return Err(coded_error(io::ErrorKind::Unsupported, ErrorCode::Unsupported,
            tr("Diese interaktive Inhaltsquelle erlaubt ausschließlich additive lokale Kopien; Remote-Ziele, Ersetzen und Verschieben bleiben gesperrt", "This source view only allows adding new local copies. Remote destinations, replacing, and moving are unavailable.")));
    }
    let FileTransferBindings {
        targets,
        replacements: expected_replacements,
        skipped_targets: bound_skipped_targets,
    } = bindings;
    let FileOperationRequest {
        src,
        dst,
        items,
        dst_dir,
        policy,
        sandbox,
    } = request;
    validate_transfer_targets(src, dst, items, dst_dir)?;
    verify_keep_both_targets(src, dst, items, dst_dir, targets)?;
    guard_transfer_scope(src, dst, items, dst_dir, sandbox, true)?;
    let mut stats = OpStats::default();
    let (files_total, bytes_total) = scan_totals(src, items, false)?;
    let mut prog = Progress {
        files_total,
        bytes_total,
        phase: "move".into(),
        ..Default::default()
    };

    for src_abs in items {
        if cancel.is_cancelled() {
            return Ok(finish_cancelled(stats, &mut prog, on_progress));
        }
        let Some(name) = file_name(src_abs) else {
            continue;
        };
        let dst_abs = transfer_target(dst_dir, src_abs, targets)?;
        let exclusive = targets
            .iter()
            .any(|target| Path::new(&target.source) == src_abs);
        if exclusive && optional_stat(dst, &dst_abs)?.is_some() {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                tr(
                    "Konfliktkopie inzwischen belegt; bitte neu planen",
                    "The conflict copy name is now in use. Please create a new plan.",
                ),
            ));
        }

        // Symlink? In v0.1 überspringen (konsistent mit Kopieren/Sync).
        let source_entry = src.stat(src_abs)?;
        if source_entry.is_symlink {
            stats.symlinks_skipped = stats.symlinks_skipped.saturating_add(1);
            continue;
        }

        let target_entry = optional_stat(dst, &dst_abs)?;
        let exists = target_entry.is_some();
        if exists && policy == OverwritePolicy::Skip {
            // Wie beim Kopieren: `Skip` überspringt nur echte Blattkonflikte. Zwei
            // gewöhnliche Ordner werden über den Kopier-Fallback ZUSAMMENGEFÜHRT,
            // der `Skip` dann rekursiv auf kollidierende Blätter anwendet. Ohne
            // diese Unterscheidung würde ein bestätigtes Provider-Move, dessen
            // Blattkonflikte vorab in die Quarantäne geparkt wurden, den noch
            // vorhandenen Zielordner komplett überspringen und nichts verschieben.
            let target = target_entry
                .as_ref()
                .expect("The exists value comes from the same optional stat result");
            if !source_entry.is_dir
                || !target.is_dir
                || source_entry.is_symlink
                || target.is_symlink
            {
                stats.skipped = stats.skipped.saturating_add(1);
                continue;
            }
        }

        // Sandbox: sowohl das Verschwinden an der Quelle als auch das Auftauchen am Ziel
        // müssen erlaubt sein.
        guard_vfs(src, sandbox, src_abs)?;
        guard_vfs(dst, sandbox, &dst_abs)?;

        // Automatisch darf Rename nur innerhalb derselben VFS-Instanz laufen. Zwei
        // Endpunkte können denselben virtuellen Pfadtext besitzen und trotzdem
        // verschiedene Server, Shares oder descriptor-gebundene Roots bezeichnen.
        // Der FTPS-Queueweg darf getrennte Operationssichten nur nach gemeinsamer
        // Sitzungs-/Rootbindung und Übernahme der typisierten Zielbelege verwenden.
        // Seine bestätigte reine Rename-Wirkung erlaubt keinen Copy-/Remove-Rückfall.
        let same_vfs = std::ptr::eq::<dyn Vfs>(src, dst);
        if exists && same_vfs && src.supports_interactive_best_effort_move() {
            return Err(coded_error(io::ErrorKind::AlreadyExists, ErrorCode::PlanDrift,
                tr("Das SFTP-Moveziel entstand nach der Vorbereitung; Zusammenführen benötigt eine neue Bestätigung", "The SFTP move destination appeared after preparation. Merging requires a new confirmation.")));
        }
        if !exists && !exclusive && same_vfs && src.supports_interactive_best_effort_move() {
            // Beide Pane-Roots gehören derselben gehaltenen SFTP-Verbindung. Der
            // private Adapter prüft beide Eltern und sendet genau ein Standard-
            // Rename. Ein Fehler nach Versand darf keinen Copy-/Remove-Rückfall
            // auslösen; eine atomare No-Replace-Garantie wird nicht behauptet.
            prog.current = name.clone();
            on_progress(&prog);
            if let Err(error) = src.rename_plain_once(src_abs, &dst_abs) {
                if error_code(&error) == ErrorCode::OutcomeUnclear {
                    actuals.source_removal_best_effort = None;
                    actuals.target_copy_new_best_effort = None;
                }
                return Err(error);
            }
            actuals.source_removal_best_effort = Some(true);
            actuals.record_target_copy_new(Some(true));
            stats.source_removal_best_effort = true;
            stats.target_copy_new_best_effort = true;
            let (files, bytes) = subtree_totals(dst, &dst_abs, false).map_err(|error| {
                with_recovery_context(coded_error(io::ErrorKind::Other, ErrorCode::OutcomeUnclear,
                    if is_en() { format!("The SFTP move was performed by rename, but counting the items afterward failed ({error})") } else { format!("SFTP-Move wurde umbenannt, aber die nachgelagerte Bestandszählung scheiterte ({error})") }), &[&error], &[src_abs, &dst_abs])
            })?;
            stats.files = stats.files.saturating_add(files);
            stats.bytes = stats.bytes.saturating_add(bytes);
            stats
                .target_write_limitations
                .extend(dst.interactive_write_limitations());
            prog.files_done = prog.files_done.saturating_add(files).min(prog.files_total);
            prog.bytes_done = prog.bytes_done.saturating_add(bytes).min(prog.bytes_total);
            on_progress(&prog);
            continue;
        }
        if !exists
            && (rename_only
                || (same_vfs && dst.file_commit_class_at(dst_dir)? == FileCommitClass::Assured))
        {
            prog.current = name.clone();
            on_progress(&prog);
            match rename_noreplace_with_phase(src, src_abs, &dst_abs) {
                Ok(()) => {
                    // Erfolg: Zähler grob nachführen (rename bewegt alles auf einmal).
                    let (f, b) = subtree_totals(dst, &dst_abs, false).map_err(|count_error| {
                        // Rename und beide Eltern-Syncs sind bereits abgeschlossen.
                        // Ein nachgelagerter Lesefehler darf diese vollzogene Wirkung
                        // nie wie einen gewöhnlichen mutationsfreien Fehler aussehen
                        // lassen oder die tatsächlich sichtbaren Pfade verschweigen.
                        coded_error(
                            io::ErrorKind::Other,
                            ErrorCode::OutcomeUnclear,
                            if is_en() { format!(
                                "The move source was renamed and fully synced to {}, but counting progress afterward failed ({count_error}). The move has already taken effect. Recovery paths: former source path: {}; visible destination: {}",
                                dst_abs.display(),
                                src_abs.display(),
                                dst_abs.display(),
                            ) } else { format!(
                                "Die Move-Quelle wurde vollständig und synchronisiert nach {} umbenannt, aber die nachgelagerte Fortschrittszählung scheiterte ({count_error}). Die Move-Wirkung ist bereits vollzogen. Recoverypfade: früherer Quellpfad: {}; sichtbares Ziel: {}",
                                dst_abs.display(),
                                src_abs.display(),
                                dst_abs.display(),
                            ) },
                        )
                    })?;
                    stats.files = stats.files.saturating_add(f);
                    stats.bytes = stats.bytes.saturating_add(b);
                    prog.had_effect = true;
                    prog.files_done = prog.files_done.saturating_add(f).min(prog.files_total);
                    prog.bytes_done = prog.bytes_done.saturating_add(b).min(prog.bytes_total);
                    on_progress(&prog);
                    continue;
                }
                Err(SyncedRenameFailure::RenameUnchanged(rename_error)) => {
                    // Erscheint das Ziel erst nach Konfliktprüfung, war dieses konkrete
                    // Überschreiben nie bestätigt. Auch bei Policy `Overwrite` brechen
                    // wir deshalb ab. Nur echte Rename-Grenzen wie EXDEV dürfen in den
                    // Kopieren-und-Löschen-Fallback gehen.
                    if optional_stat(dst, &dst_abs)?.is_some() {
                        return Err(io::Error::new(
                            io::ErrorKind::AlreadyExists,
                            if is_en() {
                                format!(
                                "The destination “{}” appeared during the move. Nothing was overwritten ({rename_error}).",
                                dst_abs.display()
                            )
                            } else {
                                format!(
                                "Ziel „{}“ entstand während des Verschiebens; nichts wurde überschrieben ({rename_error})",
                                dst_abs.display()
                            )
                            },
                        ));
                    }
                    if rename_only || !rename_allows_copy_fallback(&rename_error) {
                        return Err(rename_error);
                    }
                }
                Err(SyncedRenameFailure::RenameOutcomeUnclear(rename_error)) => {
                    return Err(coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                            "The move rename reported an error after it may have taken effect ({rename_error}). No rollback was attempted. Recovery paths: possible old source name: {}; possible new destination name: {}",
                            src_abs.display(),
                            dst_abs.display(),
                        )
                        } else {
                            format!(
                            "Das Move-Rename meldete einen Fehler nach möglicher Wirkung ({rename_error}). Es wurde kein Rückweg versucht. Recoverypfade: möglicher alter Quellname: {}; möglicher neuer Zielname: {}",
                            src_abs.display(),
                            dst_abs.display(),
                        )
                        },
                    ));
                }
                Err(SyncedRenameFailure::Sync(sync_error)) => {
                    return Err(coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                            "The move source was visibly renamed to {}, but the directory sync failed ({sync_error}). Recovery paths: former source path: {}; visible destination: {}",
                            dst_abs.display(),
                            src_abs.display(),
                            dst_abs.display(),
                        )
                        } else {
                            format!(
                            "Die Move-Quelle wurde sichtbar nach {} umbenannt, aber der Verzeichnis-Sync scheiterte ({sync_error}). Recoverypfade: früherer Quellpfad: {}; sichtbares Ziel: {}",
                            dst_abs.display(),
                            src_abs.display(),
                            dst_abs.display(),
                        )
                        },
                    ));
                }
            }
        }

        // Fallback / Überschreiben: Die Quelle wird VOR dem ersten Zielschreiben
        // vollständig gelesen. Ein Provider darf die spätere Entfernung nur mit
        // einem Beleg erlauben, der genau diesen Inhalt bis zur Wirkung bindet.
        if rename_only {
            return Err(coded_error(io::ErrorKind::AlreadyExists, ErrorCode::PlanDrift,
                tr("Das bestätigte Rename-Ziel ist inzwischen belegt; Zusammenführen benötigt eine neue Copy-/Remove-Bestätigung", "The confirmed rename destination is now in use. Merging requires a new confirmation to copy and remove the source.")));
        }
        let skipped_targets = if policy == OverwritePolicy::Skip && !exclusive {
            match bound_skipped_targets {
                Some(paths) => paths
                    .iter()
                    .filter(|path| Path::new(path).starts_with(&dst_abs))
                    .cloned()
                    .collect(),
                None => find_recursive_conflicts(src, dst, dst_dir, std::slice::from_ref(src_abs))?,
            }
        } else {
            Vec::new()
        };
        // Skip bindet ausdrücklich den Erhalt dieses gesamten Quellbaums. Dafür
        // ist weder ein Inhaltsbeleg ausgelassener Dateien noch Löschfähigkeit nötig.
        let mut source_binding = if skipped_targets.is_empty() {
            Some(match bind_move_source(src, src_abs, cancel) {
                Ok(binding) => binding,
                Err(error)
                    if cancel.is_cancelled() && error_code(&error) == ErrorCode::Interrupted =>
                {
                    return Ok(finish_cancelled(stats, &mut prog, on_progress))
                }
                Err(error) => return Err(error),
            })
        } else {
            None
        };
        if let Some(binding) = &mut source_binding {
            bind_existing_move_destination_directories(dst, &dst_abs, binding)?;
        }
        let resource_forks_before = stats.incomplete_resource_forks;
        let symlinks_skipped_before = stats.symlinks_skipped;
        let conflicts_skipped_before = stats.skipped;
        copy_tree(
            &CopyTreeRequest {
                src,
                dst,
                sandbox,
                cancel,
                policy,
                expected_replacements,
                exclusive_root: exclusive.then_some(dst_abs.as_path()),
                skipped_targets: &skipped_targets,
                allow_name_omissions: false,
            },
            src_abs,
            &dst_abs,
            &mut stats,
            &mut prog,
            on_progress,
            actuals,
        )?;
        if cancel.is_cancelled() {
            return Ok(finish_cancelled(stats, &mut prog, on_progress));
        }
        if stats.incomplete_resource_forks > resource_forks_before {
            stats
                .retained_source_paths
                .push(src_abs.to_string_lossy().into_owned());
            let note = if is_en() {
                format!("Move incomplete: the source was kept because its resource forks were not fully transferred: {}", src_abs.display())
            } else {
                format!("Verschieben unvollständig: Quelle wegen nicht vollständig übertragener Ressourcen-Forks behalten: {}", src_abs.display())
            };
            stats.target_write_limitations.push(note.clone());
            actuals.target_write_limitations.push(note);
            continue;
        }
        if stats.symlinks_skipped > symlinks_skipped_before
            || stats.skipped > conflicts_skipped_before
        {
            // Ein verschachtelter Symlink ODER ein bewusst übersprungener Konflikt
            // wurde NICHT kopiert. Würden wir nun den Quellordner rekursiv entfernen,
            // ginge genau dieser Eintrag verloren (das Move würde Daten löschen, die
            // nie am Ziel angekommen sind). Die sichere Semantik ist eine
            // vollständige Quellkopie zu behalten.
            continue;
        }
        let Some(source_binding) = source_binding else {
            // Auch bei späterem Zielwechsel bleibt die bestätigte Quelle erhalten.
            continue;
        };
        if let Err(readback_error) = verify_move_destination(dst, &dst_abs, &source_binding, cancel)
        {
            if cancel.is_cancelled() && error_code(&readback_error) == ErrorCode::Interrupted {
                return Ok(finish_cancelled(stats, &mut prog, on_progress));
            }
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The move destination was written, but complete readback failed ({readback_error}). The source was left untouched. Recovery paths: source: {}; copied destination: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                } else {
                    format!(
                    "Das Move-Ziel wurde geschrieben, sein vollständiger Readback scheiterte aber ({readback_error}). Die Quelle blieb unangetastet. Recoverypfade: Quelle: {}; kopiertes Ziel: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                },
            ));
        }
        let root_is_dir = source_binding
            .entries
            .first()
            .is_some_and(|entry| entry.is_dir);
        let source_removal_best_effort = !matches!(
            source_binding.removal_proof.as_ref(),
            Some(proof) if !root_is_dir && !proof.recursive
        );
        let remove_result = match source_binding.removal_proof.as_ref() {
            // Ein Providerbeleg darf genau eine reguläre Datei atomar schützen. Für
            // Bäume wäre ein Root-Token mit `remove_dir_all` zu grob: Er könnte nach
            // einem Namensaustausch beliebig viele fremde Einträge treffen.
            Some(proof) if !root_is_dir && !proof.recursive => {
                src.remove_move_source_if_matches(src_abs, proof)
            }
            _ => remove_move_source_best_effort(src, src_abs, &source_binding, cancel, || {
                // Erst unmittelbar vor der ersten irreversiblen Einzelwirkung ist
                // der tatsächliche Ausgang nicht mehr sicher `false`. Jeder rein
                // lesende Verifyfehler davor behält die klare Nullwirkung.
                actuals.record_source_removal(None);
            }),
        };
        if let Err(remove_error) = remove_result {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The move destination was copied completely, but removal of the freshly verified source could not be fully confirmed ({remove_error}). Some source entries may already have been removed. Recovery paths: source or remaining source entries: {}; copied destination: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                } else {
                    format!(
                    "Das Move-Ziel wurde vollständig kopiert, aber der frisch geprüfte Quellabbau konnte nicht vollständig bestätigt werden ({remove_error}). Es kann bereits eine begrenzte Teilwirkung gegeben haben. Recoverypfade: Quelle beziehungsweise Quellrest: {}; kopiertes Ziel: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                },
            ));
        }
        if let Err(sync_error) = sync_parent(src, src_abs) {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The bound move source was removed, but its parent directory could not be confirmed as durable ({sync_error}). Recovery paths: former source path: {}; copied destination: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                } else {
                    format!(
                    "Die gebundene Move-Quelle wurde entfernt, aber ihr Elternordner konnte nicht dauerhaft synchronisiert werden ({sync_error}). Recoverypfade: früherer Quellpfad: {}; kopiertes Ziel: {}",
                    src_abs.display(),
                    dst_abs.display(),
                )
                },
            ));
        }
        // Erst nach vollständiger Entfernung samt Eltern-Sync steht fest, dass der
        // begrenzte Pfad erfolgreich war. Bei jeder Teilwirkung kehren wir vorher mit
        // `OutcomeUnclear` zurück und dürfen keinen Erfolg vortäuschen.
        stats.source_removal_best_effort |= source_removal_best_effort;
        if source_removal_best_effort {
            actuals.record_source_removal(Some(true));
        }
    }

    prog.phase = "done".into();
    prog.current.clear();
    on_progress(&prog);
    Ok(stats)
}

// ---------------------------------------------------------------------------
// Umbenennen & Ordner anlegen
// ---------------------------------------------------------------------------

/// Benennt den Eintrag `old_abs` in `new_name` (reiner Name, kein Pfad) um — im selben
/// Ordner. Bricht ab, wenn der Zielname schon existiert (kein stilles Überschreiben) oder
/// der Name ungültig ist (leer bzw. mit „/").
pub fn rename(
    vfs: &dyn Vfs,
    old_abs: &Path,
    new_name: &str,
    sandbox: &Option<PathBuf>,
) -> io::Result<()> {
    let new_name = validate_name(new_name)?;
    #[cfg(windows)]
    if vfs.is_local() {
        crate::path::validate_windows_file_name(&new_name)?;
    }
    let parent = old_abs.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            tr("Kein übergeordneter Ordner", "No parent folder"),
        )
    })?;
    let new_abs = if vfs.is_local() {
        parent.join(&new_name)
    } else {
        crate::path::join_remote_path(parent, &new_name)
    };
    guard_vfs(vfs, sandbox, old_abs)?;
    guard_vfs(vfs, sandbox, &new_abs)?;
    if optional_stat(vfs, &new_abs)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            if is_en() {
                format!("“{new_name}” already exists")
            } else {
                format!("„{new_name}“ existiert bereits")
            },
        ));
    }
    match vfs.rename_noreplace_with_removal_proof(old_abs, &new_abs) {
        Ok(_) => {}
        Err(MutationFailure::Unchanged(error)) => return Err(error),
        Err(MutationFailure::OutcomeUnclear(error)) => {
            return Err(coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The rename reported an error after it may have taken effect ({error}). No unverified rollback was attempted. Recovery paths: possible old name: {}; possible new name: {}",
                    old_abs.display(),
                    new_abs.display(),
                )
                } else {
                    format!(
                    "Das Umbenennen meldete einen Fehler nach möglicher Wirkung ({error}). Es wurde kein blinder Rückweg versucht. Recoverypfade: möglicher alter Name: {}; möglicher neuer Name: {}",
                    old_abs.display(),
                    new_abs.display(),
                )
                },
            ));
        }
    }
    sync_rename_parents(vfs, old_abs, &new_abs).map_err(|error| {
        coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The item was visibly renamed to {}, but the directory sync failed ({error}). Recovery paths: former name: {}; visible new name: {}",
                new_abs.display(),
                old_abs.display(),
                new_abs.display(),
            ) } else { format!(
                "Der Eintrag wurde sichtbar nach {} umbenannt, aber der Verzeichnis-Sync scheiterte ({error}). Recoverypfade: früherer Name: {}; sichtbarer neuer Name: {}",
                new_abs.display(),
                old_abs.display(),
                new_abs.display(),
            ) },
        )
    })
}

/// Legt im Ordner `parent` einen neuen Unterordner `name` an. Bricht ab, wenn er schon
/// existiert oder der Name ungültig ist. Gibt den vollständigen Pfad des neuen Ordners zurück.
pub fn create_dir(
    vfs: &dyn Vfs,
    parent: &Path,
    name: &str,
    sandbox: &Option<PathBuf>,
) -> io::Result<PathBuf> {
    let name = validate_name(name)?;
    #[cfg(windows)]
    if vfs.is_local() {
        crate::path::validate_windows_file_name(&name)?;
    }
    let new_abs = if vfs.is_local() {
        parent.join(&name)
    } else {
        crate::path::join_remote_path(parent, &name)
    };
    guard_vfs(vfs, sandbox, &new_abs)?;
    if optional_stat(vfs, &new_abs)?.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            if is_en() {
                format!("“{name}” already exists")
            } else {
                format!("„{name}“ existiert bereits")
            },
        ));
    }
    match vfs.create_dir_with_removal_proof(&new_abs) {
        Ok(_) => {}
        Err(MutationFailure::Unchanged(error)) => return Err(error),
        Err(MutationFailure::OutcomeUnclear(error)) => {
            return Err(coded_error(
                error.kind(),
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "Creating the folder reported an error after it may have taken effect ({error}). The visible name was left untouched. Recovery path: possible new folder: {}",
                    new_abs.display()
                )
                } else {
                    format!(
                    "Das Anlegen des Ordners meldete einen Fehler nach möglicher Wirkung ({error}). Der sichtbare Name wurde nicht pfadbasiert entfernt. Recoverypfad: möglicher neuer Ordner: {}",
                    new_abs.display()
                )
                },
            ));
        }
    }
    sync_parent(vfs, &new_abs).map_err(|error| {
        coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The folder was visibly created, but its parent directory could not be confirmed as durable ({error}). Recovery path: visible new folder: {}",
                new_abs.display(),
            ) } else { format!(
                "Der Ordner wurde sichtbar angelegt, aber sein Elternordner konnte nicht dauerhaft synchronisiert werden ({error}). Recoverypfad: sichtbarer neuer Ordner: {}",
                new_abs.display(),
            ) },
        )
    })?;
    Ok(new_abs)
}

// ---------------------------------------------------------------------------
// interne Helfer
// ---------------------------------------------------------------------------

/// Reinen Dateinamen (letzte Pfadkomponente) als String holen.
fn file_name(p: &Path) -> Option<String> {
    if !p.is_absolute() && crate::path::is_remote_absolute(p) {
        return crate::path::remote_parent_name(p).map(|(_, name)| name.to_owned());
    }
    p.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
}

/// Fehler für eine Auswahl, deren letzter Namensbestandteil nicht sicher lesbar ist.
///
/// Ein nur ersetzungsweise dekodierter Name bezeichnet ein anderes Objekt als das
/// gemeinte. Er darf deshalb weder Ziel einer Operation noch Teil eines
/// persistierten Eintrags werden.
fn undecodable_name_error() -> io::Error {
    coded_error(
        io::ErrorKind::InvalidData,
        ErrorCode::InvalidData,
        tr(
            "Auswahl enthält keinen sicher dekodierbaren Dateinamen",
            "The selection contains a filename that cannot be decoded safely",
        ),
    )
}

/// Weist eine Auswahl ohne sicher dekodierbaren Namen ab.
fn reject_undecodable_name(item: &Path) -> io::Result<()> {
    if file_name(item).is_none() {
        return Err(undecodable_name_error());
    }
    Ok(())
}

/// Wandelt nur eindeutig als UTF-8 darstellbare Pfade in die persistierbare Form um.
/// Ein Ersatzzeichen wäre ein anderer Name und darf nie in Queue oder Audit landen.
pub fn path_to_utf8(path: &Path) -> io::Result<String> {
    path.to_str().map(str::to_owned).ok_or_else(|| {
        coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            if is_en() {
                format!(
                "The path contains a name that cannot be represented unambiguously in UTF-8: {}",
                path.display()
            )
            } else {
                format!(
                    "Pfad enthält einen nicht eindeutig als UTF-8 darstellbaren Namen: {}",
                    path.display()
                )
            },
        )
    })
}

/// Rein lesende Eingabeprüfung für Queue-fähige Dateioperationen.
pub fn validate_file_operation_paths(items: &[PathBuf], destination: &Path) -> io::Result<()> {
    path_to_utf8(destination)?;
    if normalize_absolute(destination)? != destination {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Zielordner muss absolut und lexikalisch normalisiert sein",
                "The destination folder must be an absolute, lexically normalized path",
            ),
        ));
    }
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        path_to_utf8(item)?;
        reject_undecodable_name(item)?;
        let normalized_item = normalize_absolute(item)?;
        if normalized_item != *item {
            return Err(coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                if is_en() {
                    format!(
                        "The selected path must be absolute and lexically normalized: {}",
                        item.display()
                    )
                } else {
                    format!(
                        "Auswahlpfad muss absolut und lexikalisch normalisiert sein: {}",
                        item.display()
                    )
                },
            ));
        }
        normalized.push(normalized_item);
    }
    validate_nonoverlapping_file_items(&normalized)
}

fn validate_nonoverlapping_file_items(items: &[PathBuf]) -> io::Result<()> {
    let mut ordered = items.to_vec();
    ordered.sort_by(|left, right| {
        if let (Some(left), Some(right)) = (left.to_str(), right.to_str()) {
            if left.starts_with('/') && right.starts_with('/') {
                return left.split('/').cmp(right.split('/'));
            }
        }
        left.cmp(right)
    });
    for pair in ordered.windows(2) {
        let parent = &pair[0];
        let candidate = &pair[1];
        if file_path_within(candidate, parent) {
            return Err(coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                if is_en() {
                    format!(
                    "The selection contains the same path more than once or both a folder and one of its children: {} / {}",
                    parent.display(),
                    candidate.display()
                )
                } else {
                    format!(
                    "Die Auswahl enthält denselben Pfad mehrfach oder zugleich einen Ordner und dessen Kind: {} / {}",
                    parent.display(),
                    candidate.display()
                )
                },
            ));
        }
    }
    Ok(())
}

/// Validiert und normalisiert eine Auswahl rein lexikalisch unter ihrem Pane-Root.
/// Diese Funktion öffnet weder Dateien noch Provider und eignet sich deshalb für
/// CLI-/Queue-Gates vor Secretzugriff und Netzwerk. Lokale Aufrufer kanonisieren die
/// so geprüften Pfade anschließend zusätzlich und wiederholen die Rootprüfung.
pub fn validate_file_operation_scope(
    root: &Path,
    items: &[PathBuf],
) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let root = validate_file_operation_root(root)?;
    if items.is_empty() {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Dateioperation braucht mindestens einen ausgewählten Pfad",
                "Select at least one path for this file operation",
            ),
        ));
    }
    let mut normalized = Vec::with_capacity(items.len());
    for item in items {
        path_to_utf8(item)?;
        let item = normalize_absolute(item)?;
        if item.as_os_str() == root.as_os_str() || !file_path_within(&item, &root) {
            return Err(coded_error(
                io::ErrorKind::PermissionDenied,
                ErrorCode::SandboxViolation,
                if is_en() {
                    format!(
                        "The selection “{}” leaves the bound root “{}”",
                        item.display(),
                        root.display()
                    )
                } else {
                    format!(
                        "Auswahl „{}“ verlässt den gebundenen Root „{}“",
                        item.display(),
                        root.display()
                    )
                },
            ));
        }
        reject_undecodable_name(&item)?;
        normalized.push(item);
    }
    validate_nonoverlapping_file_items(&normalized)?;
    Ok((root, normalized))
}

/// Bindet lokale Auswahlpfade unter einem gehaltenen Root-Deskriptor, ohne dem
/// letzten Eintrag zu folgen. Ein ausgewählter Symlink bleibt dadurch ein Symlink
/// und wird später von den Dateioperationen sichtbar übersprungen. Auch jede
/// Elternkomponente wird descriptor-relativ ohne Symlink-Folgen geöffnet.
pub fn bind_local_file_operation_scope(
    root: &Path,
    items: &[PathBuf],
) -> io::Result<(PathBuf, Vec<PathBuf>)> {
    let (lexical_root, lexical_items) = validate_file_operation_scope(root, items)?;
    let canonical_root = std::fs::canonicalize(&lexical_root)?;
    let canonical_root = validate_file_operation_root(&canonical_root)?;
    let rebound_items = lexical_items
        .into_iter()
        .map(|item| {
            item.strip_prefix(&lexical_root)
                .map(|relative| canonical_root.join(relative))
                .map_err(|_| {
                    coded_error(
                        io::ErrorKind::PermissionDenied,
                        ErrorCode::SandboxViolation,
                        tr(
                            "Lokale Auswahl ließ sich nicht an den kanonischen Pane-Root binden",
                            "The local selection could not be bound to the canonical pane root",
                        ),
                    )
                })
        })
        .collect::<io::Result<Vec<_>>>()?;
    let (canonical_root, rebound_items) =
        validate_file_operation_scope(&canonical_root, &rebound_items)?;
    let rooted = LocalVfs::rooted(&canonical_root)?;
    for item in &rebound_items {
        // `stat` des rooted VFS ist ein lstat für den letzten Namen. Anders als
        // `canonicalize` folgt es dem ausgewählten Symlink niemals zu dessen Ziel.
        rooted.stat(item)?;
    }
    Ok((canonical_root, rebound_items))
}

/// Prüft einen Pane-Root ohne Providerzugriff und liefert seine lexikalisch
/// normalisierte, eindeutig als UTF-8 darstellbare absolute Form.
pub fn validate_file_operation_root(root: &Path) -> io::Result<PathBuf> {
    path_to_utf8(root)?;
    normalize_absolute(root)
}

/// Verhindert rekursive Selbstkopien, bevor Fortschrittsscan oder Mutation beginnen.
/// Die Pane-Wurzeln werden beim Öffnen kanonisiert; die lexikalische Prüfung bleibt
/// zusätzlich für virtuelle Providerpfade gültig und benötigt keinen lokalen Zugriff.
fn validate_transfer_targets(
    src_vfs: &dyn Vfs,
    dst_vfs: &dyn Vfs,
    items: &[PathBuf],
    dst_dir: &Path,
) -> io::Result<()> {
    validate_transfer_targets_resolved(src_vfs, dst_vfs, items, dst_dir, &[])
}

fn validate_transfer_targets_resolved(
    src_vfs: &dyn Vfs,
    dst_vfs: &dyn Vfs,
    items: &[PathBuf],
    dst_dir: &Path,
    targets: &[FileKeepBothTarget],
) -> io::Result<()> {
    validate_file_operation_paths(items, dst_dir)?;
    let destination = normalize_absolute(dst_dir)?;
    // Gleicher Pfadtext bedeutet bei zwei Remote-Verbindungen nicht derselbe
    // Speicherort. Lexikalische Vorfahrprüfung ist nur zulässig, wenn beide Seiten
    // nachweislich denselben Namespace verwenden: lokal den gemeinsamen Host oder
    // remote exakt dieselbe bereits gebundene VFS-Sitzung.
    let same_namespace =
        (src_vfs.is_local() && dst_vfs.is_local()) || std::ptr::eq::<dyn Vfs>(src_vfs, dst_vfs);
    for source in items {
        let source = normalize_absolute(source)?;
        let name = file_name(&source).ok_or_else(undecodable_name_error)?;
        let target = if targets.is_empty() {
            if dst_vfs.is_local() {
                #[cfg(windows)]
                crate::path::validate_windows_file_name(&name)?;
                destination.join(name)
            } else {
                crate::path::join_remote_path(&destination, &name)
            }
        } else {
            transfer_target(&destination, &source, targets)?
        };
        if normalize_absolute(&target)? != target {
            return Err(invalid_transfer(tr(
                "Aliasziel muss absolut und lexikalisch normalisiert sein",
                "The alternate destination must be an absolute, lexically normalized path",
            )));
        }
        if same_namespace
            && items
                .iter()
                .any(|selected| file_path_within(&target, selected))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!(
                    "The source and destination are the same, or the destination is inside the source: {} → {}",
                    source.display(),
                    target.display()
                )
                } else {
                    format!(
                        "Quelle und Ziel sind gleich oder das Ziel liegt in der Quelle: {} → {}",
                        source.display(),
                        target.display()
                    )
                },
            ));
        }
        // Lokale Einträge tragen stabile Geräte-/Inode-IDs. Der Identitätsvergleich
        // erkennt dieselbe Verschachtelung auch dann, wenn zwei kanonische Wurzeln den
        // Baum unter unterschiedlichen sichtbaren Pfaden referenzieren. Remote-VFS
        // ohne solche IDs bleiben bei der obigen providerneutralen Pfadprüfung.
        let source_identity = if same_namespace {
            optional_stat(src_vfs, &source)?
                .and_then(|entry| Some((entry.device?, entry.inode?, entry.inode_high)))
        } else {
            None
        };
        if let Some(source_identity) = source_identity {
            let mut ancestor = Some(destination.as_path());
            while let Some(path) = ancestor {
                let matches_source = optional_stat(dst_vfs, path)?
                    .and_then(|entry| Some((entry.device?, entry.inode?, entry.inode_high)))
                    == Some(source_identity);
                if matches_source {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        if is_en() {
                            format!(
                            "The filesystem identity of the destination folder places it inside the source: {} → {}",
                            source.display(),
                            destination.display()
                        )
                        } else {
                            format!(
                            "Zielordner liegt anhand seiner Dateisystemidentität in der Quelle: {} → {}",
                            source.display(),
                            destination.display()
                        )
                        },
                    ));
                }
                // Windows kann dieselbe gehaltene Wurzel mit Verbatim-Präfix
                // und den sichtbaren Zielpfad ohne dieses Präfix liefern.
                if dst_vfs.anchored_root().is_some_and(|root| {
                    root == path
                        || (cfg!(windows)
                            && dst_vfs.is_local()
                            && crate::path::strip_windows_verbatim_prefix(root)
                                == crate::path::strip_windows_verbatim_prefix(path))
                }) {
                    break;
                }
                ancestor = file_parent(path);
            }
        }
    }
    Ok(())
}

/// Prüft alle lokalen Sandboxwirkungen eines Stapels, bevor Fortschrittsscan oder
/// erste Mutation beginnen. So kann ein später ungültiger Move-Eintrag keinen früheren
/// Eintrag bereits aus seiner Quelle entfernen.
fn guard_transfer_scope(
    src: &dyn Vfs,
    dst: &dyn Vfs,
    items: &[PathBuf],
    dst_dir: &Path,
    sandbox: &Option<PathBuf>,
    removes_source: bool,
) -> io::Result<()> {
    for source in items {
        let name = file_name(source).ok_or_else(undecodable_name_error)?;
        if removes_source {
            guard_vfs(src, sandbox, source)?;
        }
        let dst_target = if dst.is_local() {
            #[cfg(windows)]
            crate::path::validate_windows_file_name(&name)?;
            dst_dir.join(name)
        } else {
            crate::path::join_remote_path(dst_dir, &name)
        };
        guard_vfs(dst, sandbox, &dst_target)?;
    }
    Ok(())
}

/// Nur `NotFound` bedeutet Abwesenheit. Verbindungs-, Rechte- und Protokollfehler
/// dürfen niemals über den booleschen Komfortweg `Vfs::exists` eine Mutation öffnen.
pub(crate) fn optional_stat(vfs: &dyn Vfs, path: &Path) -> io::Result<Option<Entry>> {
    match vfs.stat(path) {
        Ok(entry) => Ok(Some(entry)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn normalize_absolute(path: &Path) -> io::Result<PathBuf> {
    use std::path::Component;

    if crate::path::is_remote_absolute(path) && !path.is_absolute() {
        let mut segments: Vec<&str> = Vec::new();
        let text = path.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!("The remote path is not valid UTF-8: {}", path.display())
                } else {
                    format!("Remote-Pfad ist kein gültiges UTF-8: {}", path.display())
                },
            )
        })?;
        for part in text.split('/') {
            match part {
                "" | "." => {}
                ".." => {
                    if segments.pop().is_none() {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            if is_en() {
                                format!("The path leaves its root: {}", path.display())
                            } else {
                                format!("Pfad verlässt seine Wurzel: {}", path.display())
                            },
                        ));
                    }
                }
                name => segments.push(name),
            }
        }
        return Ok(if segments.is_empty() {
            PathBuf::from("/")
        } else {
            PathBuf::from(format!("/{}", segments.join("/")))
        });
    }

    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!(
                    "The file operation requires an absolute path: {}",
                    path.display()
                )
            } else {
                format!("Dateioperation braucht absoluten Pfad: {}", path.display())
            },
        ));
    }
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        if is_en() {
                            format!("The path leaves its root: {}", path.display())
                        } else {
                            format!("Pfad verlässt seine Wurzel: {}", path.display())
                        },
                    ));
                }
            }
            Component::Normal(name) => normalized.push(name),
        }
    }
    Ok(normalized)
}

fn rename_allows_copy_fallback(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::CrossesDevices
}

/// Prüft/normalisiert einen vom Nutzer eingegebenen Datei-/Ordnernamen: nicht leer, kein
/// „/" (Pfad-Trenner), kein Nullbyte und nicht „." / „.." — verhindert versehentliches
/// Ausbrechen.
///
/// Das Nullbyte steht hier aus demselben Grund wie in der Listingprüfung: Kein
/// Dateisystem erlaubt es in einem Namen, und auf dem Weg zu einem Provider endet
/// eine Zeichenkette daran. Der Nutzer würde dann einen anderen Namen bestätigen
/// als der Server anlegt.
pub fn validate_file_name(name: &str) -> io::Result<String> {
    let n = name.trim();
    if n.is_empty() || n.contains('/') || n.contains('\0') || n == "." || n == ".." {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr("Ungültiger Name", "Invalid name"),
        ));
    }
    Ok(n.to_string())
}

pub(crate) fn validate_name(name: &str) -> io::Result<String> {
    validate_file_name(name)
}

/// Prüft Root, alten Pfad und neuen Namen vollständig, bevor eine möglicherweise
/// mutierende Rename-Capability-Probe gestartet wird.
pub fn validate_interactive_rename_request(
    root: &Path,
    old_abs: &Path,
    new_name: &str,
) -> io::Result<String> {
    let new_name = validate_file_name(new_name)?;
    #[cfg(windows)]
    crate::path::validate_windows_file_name(&new_name)?;
    path_to_utf8(root)?;
    path_to_utf8(old_abs)?;
    let normalized_root = normalize_absolute(root)?;
    let normalized_old = normalize_absolute(old_abs)?;
    if normalized_old == normalized_root
        || !normalized_old.starts_with(&normalized_root)
        || normalized_old.parent().is_none()
        || normalized_old
            .file_name()
            .and_then(|name| name.to_str())
            .is_none()
    {
        return Err(coded_error(
            io::ErrorKind::PermissionDenied,
            ErrorCode::SandboxViolation,
            tr(
                "Rename-Pfad verlässt den gebundenen Root oder besitzt keinen sicheren Namen",
                "The rename path leaves the bound root or does not have a safe name",
            ),
        ));
    }
    Ok(new_name)
}

/// Fortschritts-/Bilanz-Endzustand bei Abbruch setzen.
fn finish_cancelled(
    mut stats: OpStats,
    prog: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
) -> OpStats {
    stats.cancelled = true;
    prog.phase = "cancelled".into();
    on_progress(prog);
    stats
}

/// Summe (Dateien, Bytes) über alle `items` rekursiv — für die Fortschritts-Vorschau.
/// Unvollständige oder widersprüchliche Listings stoppen vor jeder Zielmutation.
/// Nur additive Copy-Aufträge zählen sicher dekodierbare Kinder separat.
fn scan_totals(
    vfs: &dyn Vfs,
    items: &[PathBuf],
    allow_name_omissions: bool,
) -> io::Result<(u64, u64)> {
    let mut files = 0_u64;
    let mut bytes = 0_u64;
    for it in items {
        let (f, b) = subtree_totals(vfs, it, allow_name_omissions)?;
        files = files.saturating_add(f);
        bytes = bytes.saturating_add(b);
    }
    Ok((files, bytes))
}

/// (Dateien, Bytes) eines einzelnen Teilbaums.
fn subtree_totals(
    vfs: &dyn Vfs,
    path: &Path,
    allow_name_omissions: bool,
) -> io::Result<(u64, u64)> {
    match vfs.stat(path) {
        Ok(m) if m.is_symlink => Ok((0, 0)),
        Ok(m) if m.is_dir => {
            let mut files = 0_u64;
            let mut bytes = 0_u64;
            let action = tr("Fortschritts-Quelllisting", "Source listing for progress");
            let entries = if !vfs.is_local() && !allow_name_omissions {
                let entries = match vfs.interactive_copy_children(path)? {
                    Some(entries) => entries,
                    None => {
                        let listing = vfs.list_complete(path)?;
                        if !listing.complete {
                            return Err(invalid_transfer(action));
                        }
                        listing.entries
                    }
                };
                let mut seen = std::collections::HashSet::new();
                for item in &entries {
                    let name = item.entry.name.as_str();
                    if !item.safely_decoded
                        || matches!(name, "" | "." | "..")
                        || name.contains(['/', '\0'])
                        || name.as_bytes() != item.raw_name
                        || !seen.insert(name)
                    {
                        return Err(invalid_transfer(action));
                    }
                }
                entries
            } else {
                copy_source_listing(vfs, path, action, allow_name_omissions)?.entries
            };
            for child in entries {
                let (f, b) = subtree_totals(
                    vfs,
                    &vfs.child_path(path, &child.entry.name),
                    allow_name_omissions,
                )?;
                files = files.saturating_add(f);
                bytes = bytes.saturating_add(b);
            }
            Ok((files, bytes))
        }
        Ok(m) => Ok((1, m.size)),
        Err(error) => Err(error),
    }
}

/// Einen vorhandenen Typkonflikt (Ordner an der Stelle der neuen Datei) zunächst
/// wiederherstellbar auf einen versteckten Nachbarpfad verschieben.
struct ParkedTarget {
    path: PathBuf,
    removal_proof: Option<ProofListEntry>,
}

fn park_existing_target(
    dst: &dyn Vfs,
    dst_path: &Path,
    sandbox: &Option<PathBuf>,
) -> io::Result<ParkedTarget> {
    for _ in 0..100 {
        let backup = dst.staging_candidate(dst_path, "replaced")?;
        guard_vfs(dst, sandbox, &backup)?;
        match dst.rename_noreplace_with_removal_proof(dst_path, &backup) {
            Ok(removal_proof) => match sync_rename_parents(dst, dst_path, &backup) {
                Ok(()) => {
                    return Ok(ParkedTarget {
                        path: backup,
                        removal_proof,
                    });
                }
                Err(sync_error) => {
                    let sync_error = coded_error(
                        sync_error.kind(),
                        error_code(&sync_error),
                        if is_en() {
                            format!(
                            "The conflicting item was moved aside, but the directory sync failed: {sync_error}"
                        )
                        } else {
                            format!(
                            "Typkonflikt wurde geparkt, aber der Verzeichnis-Sync scheiterte: {sync_error}"
                        )
                        },
                    );
                    return Err(restore_parked_target(
                        dst,
                        &backup,
                        dst_path,
                        removal_proof.as_ref(),
                        sync_error,
                    ));
                }
            },
            Err(MutationFailure::Unchanged(error))
                if error.kind() == io::ErrorKind::AlreadyExists =>
            {
                continue;
            }
            Err(MutationFailure::Unchanged(error)) => return Err(error),
            Err(MutationFailure::OutcomeUnclear(error)) => {
                let failure = coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The rename to move the item aside reported an error after it may have taken effect ({error}). No rollback without identity verification was attempted. Recovery paths: original destination name: {}; possible backup: {}",
                        dst_path.display(),
                        backup.display(),
                    )
                    } else {
                        format!(
                        "Das Park-Rename meldete erst nach möglicher Wirkung einen Fehler ({error}). Kein ungebundener Rückweg wurde versucht. Recoverypfade: ursprünglicher Zielname: {}; mögliche Sicherung: {}",
                        dst_path.display(),
                        backup.display(),
                    )
                    },
                );
                return Err(with_recovery_context(
                    failure,
                    &[&error],
                    &[dst_path, &backup],
                ));
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        tr(
            "Kein freier Sicherungspfad für den Typkonflikt gefunden",
            "No unused backup path was found for the type conflict",
        ),
    ))
}

/// Entfernt einen von dieser Operation angelegten Zielordner nur dann, wenn der
/// Provider dessen bei der Anlage gebundene Identität bis zur Entfernung garantiert.
fn rollback_created_target(
    dst: &dyn Vfs,
    dst_path: &Path,
    backup: Option<&Path>,
    backup_proof: Option<&ProofListEntry>,
    created_proof: Option<&ProofListEntry>,
    cause: Option<io::Error>,
) -> io::Result<()> {
    // Zwischen dem letzten Zugriff auf den neuen Ordner und diesem Fehler kann ein
    // anderer Prozess seinen Namen ausgetauscht haben. Ein rekursives Löschen über
    // den bloßen Pfad könnte dann fremde Daten treffen. Ohne gehaltenen Deskriptor
    // oder atomare bedingte Entfernung lassen wir deshalb beide bekannten Namen
    // stehen und geben sie für die manuelle Wiederherstellung vollständig aus.
    let cause_text = cause.as_ref().map(ToString::to_string).unwrap_or_else(|| {
        tr("Operation wurde abgebrochen", "The operation was cancelled").to_string()
    });
    let recovery = |detail: &str| match backup {
        Some(backup) => {
            if is_en() {
                format!(
            "{detail}. Recovery paths: visible destination tree: {}; original destination moved aside: {}",
            dst_path.display(),
            backup.display()
        )
            } else {
                format!(
                    "{detail}. Recoverypfade: sichtbarer Zielbaum: {}; geparktes Altziel: {}",
                    dst_path.display(),
                    backup.display()
                )
            }
        }
        None => {
            if is_en() {
                format!(
            "{detail}. Recovery path: visible destination tree: {}. No original destination was moved aside.",
            dst_path.display()
        )
            } else {
                format!(
                    "{detail}. Recoverypfad: sichtbarer Zielbaum: {}; kein Altziel wurde geparkt",
                    dst_path.display()
                )
            }
        }
    };
    let retained_paths = std::iter::once(dst_path).chain(backup).collect::<Vec<_>>();
    let failure = |message: String, secondary: Option<&io::Error>, paths: &[&Path]| {
        let causes = cause.iter().chain(secondary).collect::<Vec<_>>();
        with_recovery_context(
            coded_error(io::ErrorKind::Other, ErrorCode::OutcomeUnclear, message),
            &causes,
            paths,
        )
    };
    let Some(created_proof) = created_proof else {
        return Err(failure(
            recovery(&if is_en() {
                format!(
                "The newly created destination folder could not be bound to its identity after an error ({cause_text}) and was left untouched"
            )
            } else {
                format!(
                "Der neu angelegte Zielordner konnte nach einem Fehler nicht gebunden werden ({cause_text}) und blieb unangetastet"
            )
            }),
            None,
            &retained_paths,
        ));
    };
    if let Err(remove_error) = dst.remove_if_matches(dst_path, created_proof) {
        return Err(failure(
            recovery(&if is_en() {
                format!(
                "The newly created destination folder could not be removed with identity verification after an error ({cause_text}; removal: {remove_error}) and was left untouched"
            )
            } else {
                format!(
                "Der neu angelegte Zielordner konnte nach einem Fehler nicht identitätsgebunden entfernt werden ({cause_text}; Entfernung: {remove_error}) und blieb unangetastet"
            )
            }),
            Some(&remove_error),
            &retained_paths,
        ));
    }
    if let Err(sync_error) = sync_parent(dst, dst_path) {
        let removed_recovery = match backup {
            Some(backup) => {
                if is_en() {
                    format!(
                "Recovery paths: destination path just removed: {}; original destination moved aside: {}",
                dst_path.display(),
                backup.display()
            )
                } else {
                    format!(
                        "Recoverypfade: soeben entfernter Zielpfad: {}; geparktes Altziel: {}",
                        dst_path.display(),
                        backup.display()
                    )
                }
            }
            None => {
                if is_en() {
                    format!(
                "Recovery path: destination path just removed: {}. No original destination was moved aside.",
                dst_path.display()
            )
                } else {
                    format!(
                        "Recoverypfad: soeben entfernter Zielpfad: {}; kein Altziel wurde geparkt",
                        dst_path.display()
                    )
                }
            }
        };
        return Err(failure(
            if is_en() {
                format!(
                "The bound destination folder was removed after an error ({cause_text}), but its parent directory could not be confirmed as durable ({sync_error}). {removed_recovery}"
            )
            } else {
                format!(
                "Der gebundene Zielordner wurde nach einem Fehler entfernt ({cause_text}), aber sein Elternordner konnte nicht dauerhaft synchronisiert werden ({sync_error}). {removed_recovery}"
            )
            },
            Some(&sync_error),
            &retained_paths,
        ));
    }

    let Some(backup) = backup else {
        return match cause {
            Some(error) => Err(error),
            None => Ok(()),
        };
    };
    let Some(backup_proof) = backup_proof else {
        return Err(failure(
            if is_en() {
                format!(
                "The bound new destination folder was removed ({cause_text}), but the original destination moved aside had no identity record and was left in place. Recovery paths: now free destination name: {}; original destination moved aside: {}",
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der gebundene neue Zielordner wurde entfernt ({cause_text}), aber das geparkte Altziel besitzt keinen Identitätsbeleg und wurde deshalb nicht pfadbasiert zurückbenannt. Recoverypfade: freier Zielname: {}; geparktes Altziel: {}",
                dst_path.display(),
                backup.display(),
            )
            },
            None,
            &retained_paths,
        ));
    };
    if let Err(restore_error) = dst.rename_noreplace_if_matches(backup, dst_path, backup_proof) {
        return Err(failure(
            if is_en() {
                format!(
                "The bound new destination folder was removed ({cause_text}), but renaming the original destination back was rejected without changes ({restore_error}). Recovery paths: now free destination name: {}; original destination moved aside: {}",
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der gebundene neue Zielordner wurde entfernt ({cause_text}), aber das identitätsgebundene Zurückbenennen des Altziels wurde mutationsfrei abgelehnt ({restore_error}). Recoverypfade: freier Zielname: {}; geparktes Altziel: {}",
                dst_path.display(),
                backup.display(),
            )
            },
            Some(&restore_error),
            &retained_paths,
        ));
    }
    match sync_rename_parents(dst, backup, dst_path) {
        Ok(()) => match cause {
            Some(error) => Err(error),
            None => Ok(()),
        },
        Err(sync_error) => Err(failure(
            if is_en() {
                format!(
                "The bound new destination folder was removed ({cause_text}) and the original destination was renamed back to {}, but the directory sync failed ({sync_error}). Recovery paths: visible original destination: {}; former backup path: {}",
                dst_path.display(),
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der gebundene neue Zielordner wurde entfernt ({cause_text}) und das Altziel nach {} zurückbenannt, aber der Verzeichnis-Sync scheiterte ({sync_error}). Recoverypfade: sichtbares Altziel: {}; früherer Sicherungspfad: {}",
                dst_path.display(),
                dst_path.display(),
                backup.display(),
            )
            },
            Some(&sync_error),
            &[dst_path],
        )),
    }
}

fn expected_replacement_for<'a>(
    expected: Option<&'a [FileConflictProof]>,
    path: &Path,
) -> io::Result<Option<&'a FileConflictProof>> {
    let Some(expected) = expected else {
        return Ok(None);
    };
    let path = path_to_utf8(path)?;
    expected
        .iter()
        .find(|proof| proof.path == path)
        .map(Some)
        .ok_or_else(|| {
            coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                if is_en() { format!(
                    "Replacement of the destination “{}” was not confirmed, so it was left untouched",
                    path
                ) } else { format!(
                    "Ziel „{}“ war nicht als Ersetzung bestätigt und bleibt unangetastet",
                    path
                ) },
            )
        })
}

fn verify_expected_replacement(
    dst: &dyn Vfs,
    dst_path: &Path,
    expected: &FileConflictProof,
    listed: Option<&ProofListEntry>,
) -> io::Result<()> {
    if expected.path != path_to_utf8(dst_path)? {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Konfliktbeleg gehört zu einem anderen Zielpfad",
                "The conflict record is for a different destination path",
            ),
        ));
    }
    let owned_listing;
    let listed = match listed {
        Some(listed) => listed,
        None => {
            let parent = file_parent(dst_path).ok_or_else(|| {
                coded_error(
                    io::ErrorKind::InvalidInput,
                    ErrorCode::InvalidInput,
                    tr(
                        "Ersetzungsziel besitzt keinen Elternordner",
                        "The replacement destination has no parent folder",
                    ),
                )
            })?;
            let name = file_name(dst_path).ok_or_else(|| {
                coded_error(
                    io::ErrorKind::InvalidInput,
                    ErrorCode::InvalidInput,
                    tr(
                        "Ersetzungsziel besitzt keinen sicheren Namen",
                        "The replacement destination does not have a safe name",
                    ),
                )
            })?;
            owned_listing = dst.list_complete(parent)?;
            require_complete_safe_listing(
                &owned_listing,
                tr("Ersetzungsbindung", "Replacement identity verification"),
            )?;
            unique_named_proof(&owned_listing, &name, None)?
        }
    };
    if !expected.matches_listed(listed) {
        return Err(coded_error(
            io::ErrorKind::AlreadyExists,
            ErrorCode::PlanDrift,
            if is_en() {
                format!(
                    "The confirmed original destination “{}” was switched before the commit",
                    dst_path.display()
                )
            } else {
                format!(
                    "Das bestätigte Altziel „{}“ wurde vor dem Commit ausgetauscht",
                    dst_path.display()
                )
            },
        ));
    }
    if let Some(expected_hash) = expected.content_hash {
        let actual = hash_vfs_file(dst, dst_path)?;
        if actual.as_bytes() != &expected_hash {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                if is_en() {
                    format!(
                    "The contents of the confirmed original destination “{}” changed before the commit",
                    dst_path.display()
                )
                } else {
                    format!(
                        "Der Inhalt des bestätigten Altziels „{}“ änderte sich vor dem Commit",
                        dst_path.display()
                    )
                },
            ));
        }
    }
    Ok(())
}

/// Vergleicht einen bereits umbenannten Alteintrag mit seinem Nachweis.
///
/// Der Name bleibt bewusst außen vor: Nach dem atomaren Verschieben liegt der
/// Eintrag unter einem anderen Namen, seine Identität muss aber unverändert sein.
fn moved_proof_matches(expected: &FileConflictProof, listed: &ProofListEntry) -> bool {
    expected.provider_token == listed.provider_token
        && expected.is_dir == listed.entry.is_dir
        && expected.is_file == listed.entry.is_file
        && expected.is_symlink == listed.entry.is_symlink
        && expected.size == listed.entry.size
        && expected.mtime == listed.entry.mtime
        && expected.mode == listed.entry.mode
        && expected.device == listed.entry.device
        && expected.inode == listed.entry.inode
        && expected.inode_high == listed.entry.inode_high
}

/// Prüft den bereits geparkten Alteintrag gegen den gebundenen Nachweis.
///
/// Der Nachweis gehört zum Zielnamen (`bound_path`), der Eintrag liegt aber schon
/// exklusiv unter `parked_path`. Erst diese Reihenfolge — zuerst atomar in einen
/// exklusiv reservierten Sicherungsnamen verschieben, dann prüfen — schließt das
/// Rennen: Prüft man zuerst am Zielnamen, kann ein paralleler Lauf den Eintrag bis
/// zum Verschieben austauschen. Die Sicherung würde dann nach erfolgreichem Commit
/// gelöscht, obwohl ihre Identität nie geprüft wurde.
fn verify_parked_replacement(
    dst: &dyn Vfs,
    parked_path: &Path,
    bound_path: &Path,
    expected: &FileConflictProof,
) -> io::Result<ProofListEntry> {
    if expected.path != path_to_utf8(bound_path)? {
        return Err(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Konfliktbeleg gehört zu einem anderen Zielpfad",
                "The conflict record is for a different destination path",
            ),
        ));
    }
    let parent = parked_path.parent().ok_or_else(|| {
        coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Geparktes Altziel besitzt keinen Elternordner",
                "The original destination moved aside has no parent folder",
            ),
        )
    })?;
    let name = file_name(parked_path).ok_or_else(|| {
        coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Geparktes Altziel besitzt keinen sicheren Namen",
                "The original destination moved aside does not have a safe name",
            ),
        )
    })?;
    let listing = dst.list_complete(parent)?;
    require_complete_safe_listing(
        &listing,
        tr("Ersetzungsbindung", "Replacement identity verification"),
    )?;
    let listed = unique_named_proof(&listing, &name, None)?;
    if !moved_proof_matches(expected, listed) {
        return Err(coded_error(
            io::ErrorKind::AlreadyExists,
            ErrorCode::PlanDrift,
            if is_en() {
                format!(
                "The confirmed original destination “{}” was switched immediately before the commit",
                bound_path.display()
            )
            } else {
                format!(
                    "Das bestätigte Altziel „{}“ wurde unmittelbar vor dem Commit ausgetauscht",
                    bound_path.display()
                )
            },
        ));
    }
    if let Some(expected_hash) = expected.content_hash {
        if hash_vfs_file(dst, parked_path)?.as_bytes() != &expected_hash {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                if is_en() {
                    format!(
                    "The contents of the confirmed original destination “{}” changed immediately before the commit",
                    bound_path.display()
                )
                } else {
                    format!(
                    "Der Inhalt des bestätigten Altziels „{}“ änderte sich unmittelbar vor dem Commit",
                    bound_path.display()
                )
                },
            ));
        }
    }
    // Der exakte, unter dem Sicherungsnamen gelesene Providerbeleg reist bis zur
    // bedingten Entfernung mit. Nur Pfad und Metadaten erneut zu lesen würde das
    // gerade geschlossene Rennen unmittelbar wieder öffnen.
    Ok(listed.clone())
}

/// Entfernt eine geprüfte Sicherung nur über die bedingte VFS-Primitive.
///
/// Kann der konkrete Provider Prüfung und Entfernung nicht atomar beziehungsweise
/// handle-gebunden zusammenhalten, bleibt der Eintrag am Recoverypfad liegen. Das
/// neue Ziel ist dann bereits fertig; deshalb ist weder Erfolg noch ein gefahrloser
/// automatischer Rollback behauptbar und der Ausgang wird sichtbar als unklar gemeldet.
fn remove_verified_backup(
    dst: &dyn Vfs,
    backup: &Path,
    verified: &ProofListEntry,
) -> io::Result<()> {
    if let Err(error) = dst.remove_if_matches(backup, verified) {
        return Err(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                "The new destination was written, but the item under the backup name could not be removed with identity verification ({error}). It was left untouched. Recovery path: {}",
                backup.display()
            )
            } else {
                format!(
                "Das neue Ziel wurde geschrieben, aber der Eintrag am Sicherungsnamen konnte nicht identitätsgebunden entfernt werden ({error}). Er blieb unangetastet. Recoverypfad: {}",
                backup.display()
            )
            },
        ));
    }
    sync_parent(dst, backup).map_err(|error| {
        coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The backup at {} was removed with identity verification, but the parent directory could not be confirmed as durable: {error}",
                backup.display()
            ) } else { format!(
                "Die identitätsgebundene Entfernung der Sicherung {} wurde ausgeführt, aber der Elternordner konnte nicht bestätigt werden: {error}",
                backup.display()
            ) },
        )
    })
}

/// Entfernt eine geparkte Sicherung nur, wenn ihr Besitz bereits während des
/// Park-Renames gebunden oder danach gegen einen bestätigten Konflikt geprüft wurde.
fn remove_bound_backup(
    dst: &dyn Vfs,
    backup: &Path,
    removal_proof: Option<&ProofListEntry>,
) -> io::Result<()> {
    let Some(removal_proof) = removal_proof else {
        return Err(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                "The new destination was written, but the backup was not atomically bound to this operation when it was moved aside. It was left untouched. Recovery path: {}",
                backup.display()
            )
            } else {
                format!(
                "Das neue Ziel wurde geschrieben, aber die Sicherung war beim Parken nicht atomar an diese Operation gebunden. Sie blieb unangetastet. Recoverypfad: {}",
                backup.display()
            )
            },
        ));
    };
    if dst.cleanup_staged_backup(backup, removal_proof)? {
        return Ok(());
    }
    remove_verified_backup(dst, backup, removal_proof)
}

/// Hält fest, ob die fertig geschriebene Temp-Datei nach einem Commitfehler noch
/// sicher dieser Operation gehört. Nur im ersten Fall darf der Aufrufer ihren bei
/// der Anlage gebundenen Entfernungsbeleg verwenden.
pub(crate) enum TempCommitFailure {
    /// Der Commit hat den Tempnamen nachweislich nicht verändert oder ein bereits
    /// ausgeführter Austausch wurde sichtbar zurückgetauscht.
    TempStillOwned(io::Error),
    /// Der Tempname wurde verschoben, hält jetzt das Altziel oder sein Zustand ist
    /// nach einer unklaren Providerantwort nicht beweisbar.
    TempMovedOrUnclear(io::Error),
    /// Das neue Ziel steht bereits; die Sicherung konnte nicht sicher entfernt
    /// werden. Ihr Pfad muss unabhängig vom Fehlertext in die Bilanz gelangen.
    ParkedBackupCleanup(io::Error, String),
    /// Wie `TempMovedOrUnclear`, zusätzlich mit der unmittelbar vor der einzigen
    /// Mutation festgehaltenen Best-Effort-Klasse. Ein Reconnect darf die aktuell
    /// gemeldeten Providerfähigkeiten zurücksetzen; die frühere Wirkung bleibt
    /// trotzdem unklar und darf nicht nachträglich als `false` erscheinen.
    BestEffortMovedOrUnclear(io::Error, UnclearBestEffortEffect),
}

impl TempCommitFailure {
    pub(crate) fn into_sync_error(self, temp_released: &mut bool) -> io::Error {
        match self {
            Self::TempStillOwned(error) => error,
            Self::TempMovedOrUnclear(error)
            | Self::BestEffortMovedOrUnclear(error, _)
            | Self::ParkedBackupCleanup(error, _) => {
                *temp_released = true;
                error
            }
        }
    }
    fn with_readback_recovery(
        self,
        listing: &crate::vfs::CompleteDirectoryListing,
        temp_path: &Path,
        dst_path: &Path,
        causes: &[&io::Error],
    ) -> Self {
        match self {
            Self::TempMovedOrUnclear(error) => {
                let mut paths = vec![dst_path];
                // Nur ein vollständiges, sicher dekodiertes Listing belegt die
                // Abwesenheit des Tempnamens. Sonst bleibt auch dieser Prüfpfad nötig.
                if file_parent(temp_path) != file_parent(dst_path)
                    || require_complete_safe_listing(
                        listing,
                        tr("Commit-Recovery", "Commit recovery"),
                    )
                    .is_err()
                    || file_name(temp_path).is_none_or(|name| {
                        listing.entries.iter().any(|item| item.entry.name == name)
                    })
                {
                    paths.push(temp_path);
                }
                Self::TempMovedOrUnclear(with_recovery_context(error, causes, &paths))
            }
            Self::TempStillOwned(error) => {
                Self::TempStillOwned(with_recovery_context(error, causes, &[]))
            }
            other => other,
        }
    }

    fn with_best_effort_effect(self, effect: UnclearBestEffortEffect) -> Self {
        match self {
            Self::TempMovedOrUnclear(error) => Self::BestEffortMovedOrUnclear(error, effect),
            other => other,
        }
    }
}

#[cfg(test)]
impl TempCommitFailure {
    fn into_error(self) -> io::Error {
        match self {
            Self::TempStillOwned(error)
            | Self::TempMovedOrUnclear(error)
            | Self::BestEffortMovedOrUnclear(error, _)
            | Self::ParkedBackupCleanup(error, _) => error,
        }
    }
}

/// Meldet den Zustand nach einem bereits erfolgreich ausgeführten Datei-Exchange.
///
/// Der Tempname hält jetzt das Altziel. Ein zweiter Exchange nur anhand derselben
/// zwei Pfade könnte inzwischen ausgetauschte fremde Einträge bewegen. Ohne eine
/// atomare beidseitige Identitätsbedingung bleibt der sichtbare Zustand deshalb
/// unangetastet und beide tatsächlichen Recoverypfade werden genannt.
fn restore_exchanged_target(
    temp_path: &Path,
    dst_path: &Path,
    cause: io::Error,
) -> TempCommitFailure {
    let failure = coded_error(
        io::ErrorKind::Other,
        ErrorCode::OutcomeUnclear,
        if is_en() {
            format!(
            "The file exchange became visible, but subsequent verification failed ({cause}). No path-based rollback was attempted without an atomic identity check on both files. Recovery paths: new file at the destination: {}; original destination retained at the temporary path: {}",
            dst_path.display(),
            temp_path.display(),
        )
        } else {
            format!(
            "Der Dateitausch wurde sichtbar ausgeführt, der anschließende Beleg scheiterte ({cause}). Ohne atomare beidseitige Identitätsbedingung wurde kein pfadbasierter Rücktausch versucht. Recoverypfade: neue Datei am Ziel: {}; festgehaltenes Altziel am Temp-Pfad: {}",
            dst_path.display(),
            temp_path.display(),
        )
        },
    );
    TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
        failure,
        &[&cause],
        &[dst_path, temp_path],
    ))
}

/// Holt einen geparkten Eintrag an seinen Zielnamen zurück, ohne ihn zu löschen.
///
/// Wird nach Drift sowie nach Fehlern beim Anlegen oder Commit aufgerufen. Gelingt
/// der Rückweg nicht vollständig, nennt die Meldung beide Pfade und die exakte
/// Fehlerphase, damit der tatsächlich sichtbare Zustand auffindbar bleibt.
fn restore_parked_target(
    dst: &dyn Vfs,
    backup: &Path,
    dst_path: &Path,
    expected_backup: Option<&ProofListEntry>,
    cause: io::Error,
) -> io::Error {
    let failure = |message: String, secondary: Option<&io::Error>, paths: &[&Path]| {
        let causes = std::iter::once(&cause).chain(secondary).collect::<Vec<_>>();
        with_recovery_context(
            coded_error(io::ErrorKind::Other, ErrorCode::OutcomeUnclear, message),
            &causes,
            paths,
        )
    };
    let Some(expected_backup) = expected_backup else {
        return failure(
            if is_en() {
                format!(
                "The previous operation failed ({cause}). The backup had no identity binding and was left in place. Recovery paths: destination name: {}; original destination moved aside: {}",
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der vorherige Vorgang scheiterte ({cause}). Die Sicherungsquelle war nicht identitätsgebunden und wurde deshalb nicht pfadbasiert zurückbenannt. Recoverypfade: Zielname: {}; geparktes Altziel: {}",
                dst_path.display(),
                backup.display(),
            )
            },
            None,
            &[dst_path, backup],
        );
    };
    match dst.restore_staged_backup(backup, dst_path, expected_backup) {
        Ok(true) => {
            return match sync_rename_parents(dst, backup, dst_path) {
                Ok(()) => cause,
                Err(error) => failure(
                    if is_en() {
                        format!("The original destination was renamed back, but directory sync is uncertain ({error}). Destination: {}. Backup: {}.",
                    dst_path.display(), backup.display())
                    } else {
                        format!("Altziel zurückbenannt, Verzeichnis-Sync unklar ({error}); Ziel: {}; Sicherung: {}",
                    dst_path.display(), backup.display())
                    },
                    Some(&error),
                    &[dst_path],
                ),
            }
        }
        Ok(false) => {}
        Err(error) => {
            let message = if is_en() {
                format!(
                "The operation failed ({cause}). The private rollback could not be confirmed ({error:?}). Destination: {}. Backup: {}.",
                dst_path.display(), backup.display()
            )
            } else {
                format!(
                "Vorgang scheiterte ({cause}); privater Rückweg nicht bestätigt ({error:?}); Ziel: {}; Sicherung: {}",
                dst_path.display(), backup.display()
            )
            };
            let error = error.into_error();
            return failure(message, Some(&error), &[dst_path, backup]);
        }
    }
    if let Err(restore_error) = dst.rename_noreplace_if_matches(backup, dst_path, expected_backup) {
        return failure(
            if is_en() {
                format!(
                "The previous operation failed ({cause}). The rename back was rejected without changes ({restore_error}). No unrelated backup entry was moved. Recovery paths: destination name: {}; original destination moved aside: {}",
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der vorherige Vorgang scheiterte ({cause}). Das identitätsgebundene Zurückbenennen wurde mutationsfrei abgelehnt ({restore_error}); kein fremder Sicherungseintrag wurde bewegt. Recoverypfade: Zielname: {}; geparktes Altziel: {}",
                dst_path.display(),
                backup.display(),
            )
            },
            Some(&restore_error),
            &[dst_path, backup],
        );
    }
    match sync_rename_parents(dst, backup, dst_path) {
        Ok(()) => cause,
        Err(sync_error) => failure(
            if is_en() {
                format!(
                "The previous operation failed ({cause}). The bound original destination was renamed back to {}, but the directory sync failed ({sync_error}). Recovery paths: visible original destination: {}; former backup path: {}",
                dst_path.display(),
                dst_path.display(),
                backup.display(),
            )
            } else {
                format!(
                "Der vorherige Vorgang scheiterte ({cause}). Das gebundene Altziel wurde nach {} zurückbenannt, aber der Verzeichnis-Sync scheiterte ({sync_error}). Recoverypfade: sichtbares Altziel: {}; früherer Sicherungspfad: {}",
                dst_path.display(),
                dst_path.display(),
                backup.display(),
            )
            },
            Some(&sync_error),
            &[dst_path],
        ),
    }
}

/// Tauscht neue und alte Datei atomar aus und prüft anschließend die nun unter dem
/// Tempnamen festgehaltene Altdatei. So bleibt zwischen Identitätsprüfung und Commit
/// kein Rennen für einen dritten Prozess. Bei Drift bleibt der sichtbare Zustand
/// stehen: Ein zweiter, nur pfadgebundener Austausch könnte inzwischen fremde
/// Einträge bewegen.
///
/// Heute erreicht kein ausgelieferter Weg diese Funktion; außerhalb der Tests läuft
/// sie nicht. Sie verlangt beides zugleich: `FileReplaceClass::Assured` und einen
/// bestätigten Konfliktbeleg. `LocalVfs` meldet aber ausdrücklich `BestEffort`
/// (siehe `vfs.rs`), und bei einem Remote-Ziel mit `Assured` wandern die Konflikte
/// schon vor dem Commit in die Quarantäne, sodass dort kein Beleg mehr ankommt.
/// Wer den Zweig scharf schaltet, braucht deshalb zuerst einen echten Provider, der
/// `rename_exchange` beweist — der Default lehnt ihn als `Unsupported` ab.
// codereview-ok: 2026-09-12 — Der Zweig ist der absichtlich vorgehaltene Vertrag für
// einen künftigen Assured-Provider; Produktion kompiliert ihn, aber kein heutiger
// Provider kann die Kombination aus Assured und bestätigtem Restkonflikt liefern.
fn exchange_assured_replacement(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected: &FileConflictProof,
) -> Result<(), TempCommitFailure> {
    if expected.path != path_to_utf8(dst_path).map_err(TempCommitFailure::TempStillOwned)? {
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Konfliktbeleg gehört zu einem anderen Zielpfad",
                "The conflict record is for a different destination path",
            ),
        )));
    }
    dst.rename_exchange(temp_path, dst_path)
        .map_err(TempCommitFailure::TempStillOwned)?;
    if let Err(sync_error) = sync_parent(dst, dst_path) {
        return Err(restore_exchanged_target(temp_path, dst_path, sync_error));
    }

    let verify_old = (|| -> io::Result<ProofListEntry> {
        let parent = file_parent(temp_path).ok_or_else(|| {
            coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Temporäre Ersetzungsdatei besitzt keinen Elternordner",
                    "The temporary replacement file has no parent folder",
                ),
            )
        })?;
        let temp_name = file_name(temp_path).ok_or_else(|| {
            coded_error(
                io::ErrorKind::InvalidInput,
                ErrorCode::InvalidInput,
                tr(
                    "Temporäre Ersetzungsdatei besitzt keinen sicheren Namen",
                    "The temporary replacement file does not have a safe name",
                ),
            )
        })?;
        let listing = dst.list_complete(parent)?;
        require_complete_safe_listing(
            &listing,
            tr(
                "Atomare Ersetzungsbindung",
                "Atomic replacement identity verification",
            ),
        )?;
        let old = unique_named_proof(&listing, &temp_name, None)?;
        if !moved_proof_matches(expected, old) {
            return Err(coded_error(
                io::ErrorKind::AlreadyExists,
                ErrorCode::PlanDrift,
                if is_en() {
                    format!(
                    "The confirmed original destination “{}” was switched immediately before the commit",
                    dst_path.display()
                )
                } else {
                    format!(
                        "Das bestätigte Altziel „{}“ wurde unmittelbar vor dem Commit ausgetauscht",
                        dst_path.display()
                    )
                },
            ));
        }
        if let Some(expected_hash) = expected.content_hash {
            if hash_vfs_file(dst, temp_path)?.as_bytes() != &expected_hash {
                return Err(coded_error(
                    io::ErrorKind::AlreadyExists,
                    ErrorCode::PlanDrift,
                    if is_en() {
                        format!(
                        "The contents of the confirmed original destination “{}” changed immediately before the commit",
                        dst_path.display()
                    )
                    } else {
                        format!(
                        "Der Inhalt des bestätigten Altziels „{}“ änderte sich unmittelbar vor dem Commit",
                        dst_path.display()
                    )
                    },
                ));
            }
        }
        // Der unter dem Tempnamen geprüfte Providerbeleg muss bis zur bedingten
        // Entfernung mitreisen. Ein erneutes `stat` vor einem gewöhnlichen Löschen
        // würde nur ein weiteres Rennen zwischen Prüfung und Wirkung öffnen.
        Ok(old.clone())
    })();

    let verified_old = match verify_old {
        Ok(verified) => verified,
        Err(drift) => {
            return Err(restore_exchanged_target(temp_path, dst_path, drift));
        }
    };
    remove_verified_backup(dst, temp_path, &verified_old)
        .map_err(TempCommitFailure::TempMovedOrUnclear)
}

/// Eine vollständig geschriebene Temp-Datei atomar sichtbar machen. Reguläre Dateien
/// und Symlinks werden als Verzeichniseintrag ersetzt, ohne ihr Ziel zu öffnen. Ein
/// vorhandener Ordner wird erst geparkt; bei Commit-Fehler bleibt er wiederherstellbar.
pub(crate) struct TempFileCommitRequest<'a> {
    pub(crate) dst: &'a dyn Vfs,
    pub(crate) temp_path: &'a Path,
    pub(crate) dst_path: &'a Path,
    pub(crate) sandbox: &'a Option<PathBuf>,
    pub(crate) replace_existing: bool,
    pub(crate) expected_replacement: Option<&'a FileConflictProof>,
    pub(crate) expected_size: Option<u64>,
    pub(crate) expected_hash: Option<[u8; 32]>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TargetCommitEffect {
    Assured,
    BackupRetained(String),
    CopyNewBestEffort,
    ReplaceBestEffort,
}

pub(crate) fn commit_temp_file_with_phase(
    request: TempFileCommitRequest<'_>,
    name_verification: Option<&Cancel>,
) -> Result<TargetCommitEffect, TempCommitFailure> {
    let TempFileCommitRequest {
        dst,
        temp_path,
        dst_path,
        sandbox,
        replace_existing,
        expected_replacement,
        expected_size,
        expected_hash,
    } = request;
    guard_vfs(dst, sandbox, temp_path).map_err(TempCommitFailure::TempStillOwned)?;
    guard_vfs(dst, sandbox, dst_path).map_err(TempCommitFailure::TempStillOwned)?;

    let private_metadata = if dst.has_private_staging() {
        Some(
            dst.metadata_manifest(temp_path)
                .map_err(TempCommitFailure::TempStillOwned)?,
        )
    } else {
        None
    };

    // Wenn der Name beim Start frei war, muss er es bis zum atomaren Commit bleiben.
    // Ein spät auftauchender Eintrag ist kein stillschweigend genehmigter Konflikt.
    if !replace_existing {
        return commit_new_name(dst, temp_path, dst_path, expected_size, expected_hash);
    }

    match dst.stat(dst_path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            commit_new_name(dst, temp_path, dst_path, expected_size, expected_hash)
        }
        Err(error) => Err(TempCommitFailure::TempStillOwned(error)),
        Ok(target) if (target.is_dir && !target.is_symlink) || dst.has_private_staging() => {
            // Wie im Ordnerzweig von `copy_tree`: erst atomar parken, dann den
            // geparkten Eintrag gegen den Nachweis prüfen. Nur so kann kein
            // paralleler Lauf das Altziel zwischen Prüfung und Verschieben
            // austauschen und dadurch fremden Inhalt in die Sicherung bringen.
            let parked = park_existing_target(dst, dst_path, sandbox)
                .map_err(TempCommitFailure::TempStillOwned)?;
            let verified_parked = match expected_replacement {
                Some(expected) => {
                    match verify_parked_replacement(dst, &parked.path, dst_path, expected) {
                        Ok(verified) => Some(verified),
                        Err(drift) => {
                            return Err(TempCommitFailure::TempStillOwned(restore_parked_target(
                                dst,
                                &parked.path,
                                dst_path,
                                parked.removal_proof.as_ref(),
                                drift,
                            )));
                        }
                    }
                }
                None => parked.removal_proof.clone(),
            };
            match rename_noreplace_with_phase(dst, temp_path, dst_path) {
                Ok(()) => {}
                Err(SyncedRenameFailure::RenameUnchanged(commit_error)) => {
                    return Err(TempCommitFailure::TempStillOwned(restore_parked_target(
                        dst,
                        &parked.path,
                        dst_path,
                        verified_parked.as_ref(),
                        commit_error,
                    )));
                }
                Err(SyncedRenameFailure::RenameOutcomeUnclear(commit_error)) => {
                    return Err(TempCommitFailure::TempMovedOrUnclear(
                        with_recovery_context(
                            coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                            "The commit rename reported an error after it may have taken effect ({commit_error}). No path-based rollback was attempted. Recovery paths: possible new destination name: {}; possible temporary file: {}; original destination moved aside: {}",
                            dst_path.display(),
                            temp_path.display(),
                            parked.path.display(),
                        )
                                } else {
                                    format!(
                            "Das Commit-Rename meldete einen Fehler nach möglicher Wirkung ({commit_error}). Es wurde kein pfadbasierter Rückweg versucht. Recoverypfade: möglicher neuer Zielname: {}; möglicher Tempbestand: {}; geparktes Altziel: {}",
                            dst_path.display(),
                            temp_path.display(),
                            parked.path.display(),
                        )
                                },
                            ),
                            &[&commit_error],
                            &[temp_path, dst_path, &parked.path],
                        ),
                    ));
                }
                Err(SyncedRenameFailure::Sync(sync_error)) => {
                    return Err(TempCommitFailure::TempMovedOrUnclear(
                        with_recovery_context(
                            coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() {
                                    format!(
                            "The new file was renamed to {}, but the directory sync failed ({sync_error}). The new file is now visible at {} and the original destination remains at {}. Recovery paths: new file: {}; original destination moved aside: {}",
                            dst_path.display(),
                            dst_path.display(),
                            parked.path.display(),
                            dst_path.display(),
                            parked.path.display(),
                        )
                                } else {
                                    format!(
                            "Die neue Datei wurde nach {} umbenannt, aber der Verzeichnis-Sync scheiterte ({sync_error}). Die neue Datei ist jetzt sichtbar unter {}; das geparkte Altziel blieb unter {}. Recoverypfade: neue Datei: {}; geparktes Altziel: {}",
                            dst_path.display(),
                            dst_path.display(),
                            parked.path.display(),
                            dst_path.display(),
                            parked.path.display(),
                        )
                                },
                            ),
                            &[&sync_error],
                            &[dst_path, &parked.path],
                        ),
                    ));
                }
            }
            if dst.has_private_staging() {
                let verified_commit = (|| -> io::Result<()> {
                    let committed = dst.stat(dst_path)?;
                    if !committed.is_file
                        || committed.is_symlink
                        || expected_size.is_some_and(|size| committed.size != size)
                        || expected_hash.is_some_and(|hash| {
                            hash_vfs_file(dst, dst_path)
                                .map_or(true, |actual| actual.as_bytes() != &hash)
                        })
                    {
                        return Err(io::Error::other(
                            tr("Neues Ziel stimmt nach dem Commit nicht mit dem Tempinhalt überein", "The new destination does not match the temporary file contents after the commit"),
                        ));
                    }
                    if private_metadata.as_ref().is_some_and(|expected| {
                        dst.metadata_manifest(dst_path)
                            .map_or(true, |actual| &actual != expected)
                    }) {
                        return Err(io::Error::other(tr(
                            "Zielmetadaten änderten sich beim Commit",
                            "Destination metadata changed during the commit",
                        )));
                    }
                    Ok(())
                })();
                if let Err(error) = verified_commit {
                    return Err(TempCommitFailure::ParkedBackupCleanup(
                        coded_error(
                            io::ErrorKind::Other,
                            ErrorCode::OutcomeUnclear,
                            if is_en() {
                                format!(
                                "The destination commit could not be verified ({error}). The old version was kept."
                            )
                            } else {
                                format!(
                                "Zielcommit nicht bewiesen ({error}); Altversion blieb erhalten"
                            )
                            },
                        ),
                        parked.path.to_string_lossy().into_owned(),
                    ));
                }
            }
            if let Err(error) = remove_bound_backup(dst, &parked.path, verified_parked.as_ref()) {
                if verified_parked.as_ref().is_some_and(|proof| {
                    dst.staged_backup_is_retained(&parked.path, proof)
                        .unwrap_or(false)
                }) {
                    return Ok(TargetCommitEffect::BackupRetained(
                        parked.path.to_string_lossy().into_owned(),
                    ));
                }
                return Err(TempCommitFailure::ParkedBackupCleanup(
                    coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!("The destination was written, but backup cleanup or retention could not be confirmed ({error})")
                        } else {
                            format!("Ziel geschrieben, Sicherungs-Cleanup oder Erhaltung nicht bestätigt ({error})")
                        },
                    ),
                    parked.path.to_string_lossy().into_owned(),
                ));
            }
            Ok(TargetCommitEffect::Assured)
        }
        Ok(_) => match dst.file_replace_class() {
            FileReplaceClass::Assured => {
                if let Some(expected) = expected_replacement {
                    exchange_assured_replacement(dst, temp_path, dst_path, expected)?;
                } else {
                    // Der direkte API-Weg ohne persistierte Queue-Bindung behält
                    // seine bisherige atomare Replace-Semantik. Rename und Sync
                    // bleiben getrennt, damit ein bereits verschwundener Tempname
                    // nach einem Sync-Fehler niemals bereinigt wird.
                    match dst.rename(temp_path, dst_path) {
                        Err(error) => Err(TempCommitFailure::TempStillOwned(error)),
                        Ok(()) => sync_rename_parents(dst, temp_path, dst_path).map_err(|error| {
                            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(coded_error(
                                io::ErrorKind::Other,
                                ErrorCode::OutcomeUnclear,
                                if is_en() { format!(
                                    "The new file was renamed to {}, but the directory sync failed ({error}). Recovery paths: visible new file: {}; former temporary path, now free: {}",
                                    dst_path.display(),
                                    dst_path.display(),
                                    temp_path.display(),
                                ) } else { format!(
                                    "Die neue Datei wurde nach {} umbenannt, aber der Verzeichnis-Sync scheiterte ({error}). Recoverypfad: sichtbare neue Datei: {}; der frühere Temp-Pfad ist jetzt frei: {}",
                                    dst_path.display(),
                                    dst_path.display(),
                                    temp_path.display(),
                                ) },
                            ), &[&error], &[dst_path]))
                        }),
                    }?
                }
                Ok(TargetCommitEffect::Assured)
            }
            FileReplaceClass::BestEffort => {
                best_effort_replace_file_with_phase(
                    dst,
                    temp_path,
                    dst_path,
                    expected_replacement,
                    expected_size,
                    expected_hash,
                    name_verification,
                )
                .map_err(|failure| {
                    failure.with_best_effort_effect(UnclearBestEffortEffect::TargetReplace)
                })?;
                Ok(TargetCommitEffect::ReplaceBestEffort)
            }
        },
    }
}

/// Testzugang ohne Phaseninformation. Der Produktionsaufrufer verwendet immer die
/// Variante darüber, damit er nur einen nachweislich noch eigenen Tempnamen bereinigt.
#[cfg(test)]
fn commit_temp_file(request: TempFileCommitRequest<'_>) -> io::Result<()> {
    commit_temp_file_with_phase(request, Some(&Cancel::new()))
        .map(|_| ())
        .map_err(TempCommitFailure::into_error)
}

/// Ersetzt genau eine zuvor sichtbar bestätigte reguläre Datei ohne Quarantäne.
/// Der frische vollständige Elternbestand bindet Altziel und Temp-Datei unmittelbar
/// vor exakt einer Provider-Mutation. Danach belegen Temp-Verschwinden, Endname, Typ
/// sowie Inhalts-Hash den Ausgang. Bei Verbindungsverlust wird nur lesend neu verbunden.
#[cfg(test)]
fn best_effort_replace_file(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected_replacement: Option<&FileConflictProof>,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
) -> io::Result<()> {
    best_effort_replace_file_with_phase(
        dst,
        temp_path,
        dst_path,
        expected_replacement,
        expected_size,
        expected_hash,
        Some(&Cancel::new()),
    )
    .map_err(TempCommitFailure::into_error)
}

fn best_effort_replace_file_with_phase(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected_replacement: Option<&FileConflictProof>,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
    name_verification: Option<&Cancel>,
) -> Result<(), TempCommitFailure> {
    let parent = file_parent(dst_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Ersetzen benötigt einen Elternordner",
                "Replacement requires a parent folder",
            ),
        ))
    })?;
    let dst_name = file_name(dst_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Zielname ist nicht sicher dekodierbar",
                "The destination name cannot be decoded safely",
            ),
        ))
    })?;
    let temp_name = file_name(temp_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Tempname ist nicht sicher dekodierbar",
                "The temporary name cannot be decoded safely",
            ),
        ))
    })?;
    let listing = dst
        .list_complete(parent)
        .map_err(TempCommitFailure::TempStillOwned)?;
    require_complete_safe_listing(
        &listing,
        tr("Best-Effort-Ersetzen", "Best-effort replacement"),
    )
    .map_err(TempCommitFailure::TempStillOwned)?;
    let same_parent = file_parent(temp_path) == Some(parent);
    let excluded = same_parent.then_some(temp_name.as_str());
    let old_target = unique_named_proof(&listing, &dst_name, excluded)
        .map_err(TempCommitFailure::TempStillOwned)?;
    if !(old_target.entry.is_file || old_target.entry.is_symlink) {
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::Unsupported,
            ErrorCode::Unsupported,
            tr("Best-Effort-Ersetzen ist ausschließlich für eine vorhandene reguläre Datei oder einen bestätigten Symlink erlaubt", "Best-effort replacement requires an existing regular file or a confirmed symlink"),
        )));
    }
    if let Some(expected) = expected_replacement {
        verify_expected_replacement(dst, dst_path, expected, Some(old_target))
            .map_err(TempCommitFailure::TempStillOwned)?;
    }
    let temp_listing;
    let temp_parent_listing = if same_parent {
        &listing
    } else {
        temp_listing =
            commit_temp_listing(dst, temp_path).map_err(TempCommitFailure::TempStillOwned)?;
        &temp_listing
    };
    let temp = unique_named_proof(temp_parent_listing, &temp_name, None)
        .map_err(TempCommitFailure::TempStillOwned)?;
    if !temp.entry.is_file || temp.entry.is_symlink {
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            tr(
                "Best-Effort-Ersetzen fand keine reguläre Temp-Datei",
                "Best-effort replacement found no regular temporary file",
            ),
        )));
    }
    if expected_size.is_some_and(|expected| temp.entry.size != expected) {
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            tr(
                "Die Temp-Dateigröße driftete vor dem Best-Effort-Ersetzen",
                "The temporary file size changed before best-effort replacement",
            ),
        )));
    }

    let name_neighbors = match (
        expected_hash.is_some() || !dst.verify_copied_content(),
        name_verification,
    ) {
        (true, Some(cancel)) => {
            // Auch beim schnellen FTP-Upload kann der Server Namensvarianten
            // gleichsetzen. Der Beleg betrifft nur kollidierende Nachbareinträge.
            prepare_replace_name_neighbors(dst, parent, &listing, &dst_name, excluded, cancel)
                .map_err(TempCommitFailure::TempStillOwned)?
        }
        _ => None,
    };
    if name_neighbors.is_some() {
        let cancel = name_verification.expect("The name verification has a cancellation handle");
        if let Some(hash) = expected_replacement.and_then(|proof| proof.content_hash) {
            if hash_replace_name_neighbor(dst, dst_path, old_target.entry.size, cancel)
                .map_err(TempCommitFailure::TempStillOwned)?
                != hash
            {
                return Err(TempCommitFailure::TempStillOwned(replace_name_changed(
                    dst_path,
                )));
            }
        }
        if cancel.is_cancelled() {
            return Err(TempCommitFailure::TempStillOwned(io::Error::new(
                io::ErrorKind::Interrupted,
                tr(
                    "Ersetzen wurde vor dem Commit abgebrochen",
                    "Replacement was cancelled before the commit",
                ),
            )));
        }
    }

    match dst.rename_replace_plain_once(temp_path, dst_path) {
        Ok(()) => {}
        Err(error) if error_code(&error) == ErrorCode::ConnectionLost => {
            return classify_replace_after_connection_loss(
                dst,
                ReplaceReadbackContext {
                    parent,
                    temp_path,
                    dst_path,
                    temp_name: &temp_name,
                    dst_name: &dst_name,
                    expected_size,
                    expected_hash,
                    old_target,
                    name_neighbors: name_neighbors.as_deref(),
                    name_verification,
                },
                error,
            );
        }
        Err(error) => {
            return Err(TempCommitFailure::TempMovedOrUnclear(
                with_recovery_context(
                    coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                    "Best-effort replacement reported an error ({error}) and may have made changes. Recovery paths: possible temporary file: {}; possible destination: {}",
                    temp_path.display(),
                    dst_path.display(),
                )
                        } else {
                            format!(
                    "Das Best-Effort-Ersetzen meldete einen Fehler ({error}); seine Wirkung ist nicht sicher mutationsfrei. Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                    temp_path.display(),
                    dst_path.display(),
                )
                        },
                    ),
                    &[&error],
                    &[temp_path, dst_path],
                ),
            ))
        }
    }

    sync_rename_parents(dst, temp_path, dst_path).map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                        "The file was replaced, but syncing its parent directory failed ({error})"
                    )
                } else {
                    format!("Die Datei wurde ersetzt, aber der Eltern-Sync scheiterte ({error})")
                },
            ),
            &[&error],
            &[dst_path],
        ))
    })?;

    let mut readback = dst.list_complete(parent).map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The server confirmed the replacement, but readback verification failed ({error}). Recovery paths: possible temporary file: {}; possible destination: {}",
                temp_path.display(),
                dst_path.display(),
            ) } else { format!(
                "Der Server bestätigte das Ersetzen, der Rücklese-Beleg scheiterte aber ({error}). Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                temp_path.display(),
                dst_path.display(),
            ) },
        ), &[&error], &[temp_path, dst_path]))
    })?;
    let mut exact_names = dst.has_exact_names();
    if let (Some(neighbors), Some(cancel)) = (name_neighbors.as_deref(), name_verification) {
        readback = refresh_replace_name_readback(
            dst, parent, &readback, &dst_name, excluded, neighbors, cancel,
        )
        .map_err(|error| {
            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
                coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                            "The additional name verification for the replacement failed: {error}"
                        )
                    } else {
                        format!("Der zusätzliche Namensbeleg des Ersetzens scheiterte: {error}")
                    },
                ),
                &[&error],
                &[temp_path, dst_path],
            ))
        })?;
        exact_names = true;
    }
    let temp_present =
        commit_temp_present(dst, temp_path, dst_path, &readback).map_err(|error| {
            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
                error,
                &[],
                &[temp_path, dst_path],
            ))
        })?;
    classify_replace_readback(
        &readback,
        (if same_parent { &temp_name } else { "" }, temp_present),
        &dst_name,
        expected_size,
        old_target,
        None,
        exact_names,
    )
    .map_err(|failure| failure.with_readback_recovery(&readback, temp_path, dst_path, &[]))?;
    verify_replaced_content(dst, dst_path, expected_hash)
        .map_err(TempCommitFailure::TempMovedOrUnclear)
}

fn verify_replaced_content(
    dst: &dyn Vfs,
    dst_path: &Path,
    expected_hash: Option<[u8; 32]>,
) -> io::Result<()> {
    let Some(expected_hash) = expected_hash else {
        return Ok(());
    };
    let actual_hash = hash_vfs_file(dst, dst_path).map_err(|error| {
        with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                        "The contents of the destination file “{}” could not be read back: {error}",
                        dst_path.display()
                    )
                } else {
                    format!(
                        "Die Zieldatei „{}“ konnte nicht inhaltlich rückgelesen werden: {error}",
                        dst_path.display()
                    )
                },
            ),
            &[&error],
            &[dst_path],
        )
    })?;
    if actual_hash.as_bytes() != &expected_hash {
        return Err(with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() {
                    format!(
                    "The destination file “{}” does not match the hash of the fully transferred temporary file",
                    dst_path.display()
                )
                } else {
                    format!(
                    "Die Zieldatei „{}“ hat nicht den Hash der vollständig übertragenen Temp-Datei",
                    dst_path.display()
                )
                },
            ),
            &[],
            &[dst_path],
        ));
    }
    Ok(())
}

pub(crate) fn require_complete_safe_listing(
    listing: &crate::vfs::CompleteDirectoryListing,
    action: &str,
) -> io::Result<()> {
    require_complete_source_listing(listing, action, false)
}

fn require_complete_source_listing(
    listing: &crate::vfs::CompleteDirectoryListing,
    action: &str,
    allow_name_omissions: bool,
) -> io::Result<()> {
    if !listing.complete {
        return Err(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            if is_en() {
                format!("{action} requires a parent listing whose completeness can be verified")
            } else {
                format!("{action} benötigt ein nachweislich vollständiges Elternlisting")
            },
        ));
    }
    validate_copy_source_names(&listing.entries, action, allow_name_omissions)
}

struct CopySourceListing {
    entries: Vec<ProofListEntry>,
    omitted_names: Vec<Vec<u8>>,
}

fn copy_source_listing(
    vfs: &dyn Vfs,
    path: &Path,
    action: &str,
    allow_name_omissions: bool,
) -> io::Result<CopySourceListing> {
    let entries = if let Some(entries) = vfs.interactive_copy_children(path)? {
        validate_copy_source_names(&entries, action, allow_name_omissions)?;
        entries
    } else {
        let listing = vfs.list_complete(path)?;
        require_complete_source_listing(&listing, action, allow_name_omissions)?;
        listing.entries
    };
    let mut result = CopySourceListing {
        entries: Vec::with_capacity(entries.len()),
        omitted_names: Vec::new(),
    };
    for item in entries {
        if item.safely_decoded {
            result.entries.push(item);
        } else {
            result.omitted_names.push(item.raw_name);
        }
    }
    Ok(result)
}

fn validate_copy_source_names(
    entries: &[ProofListEntry],
    action: &str,
    allow_name_omissions: bool,
) -> io::Result<()> {
    if !allow_name_omissions {
        return require_safe_source_names(entries, action);
    }
    let mut raw_names = std::collections::HashSet::with_capacity(entries.len());
    for item in entries {
        // Auch ausgelassene Einträge müssen eindeutige einzelne rohe Namen sein.
        // Ihre Anzeigezeichenfolge wird dagegen niemals als Pfad interpretiert.
        if item.raw_name.is_empty()
            || item.raw_name.contains(&0)
            || item.raw_name.contains(&b'/')
            || item.raw_name == b"."
            || item.raw_name == b".."
            || !raw_names.insert(item.raw_name.as_slice())
        {
            return Err(coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!("{action} found an invalid or duplicate raw child name")
                } else {
                    format!("{action} traf einen ungültigen oder doppelten rohen Kindnamen")
                },
            ));
        }
        if item.safely_decoded && !is_safe_source_name(item) {
            return Err(coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!("{action} found an invalid or ambiguous child name")
                } else {
                    format!("{action} traf einen ungültigen oder mehrdeutigen Kindnamen")
                },
            ));
        }
    }
    Ok(())
}

fn require_safe_source_names(entries: &[ProofListEntry], action: &str) -> io::Result<()> {
    let mut raw_names = std::collections::HashSet::with_capacity(entries.len());
    for item in entries {
        if !is_safe_source_name(item) {
            return Err(coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!(
                    "{action} found an invalid or ambiguous child name, or a child name that could not be decoded safely"
                )
                } else {
                    format!(
                    "{action} traf einen ungültigen, mehrdeutigen oder nicht sicher dekodierbaren Kindnamen"
                )
                },
            ));
        }
        if !raw_names.insert(item.raw_name.as_slice()) {
            return Err(coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!("{action} found a duplicate raw child name")
                } else {
                    format!("{action} traf einen doppelten rohen Kindnamen")
                },
            ));
        }
    }
    Ok(())
}

fn is_safe_source_name(item: &ProofListEntry) -> bool {
    let name = item.entry.name.as_str();
    item.safely_decoded
        && !matches!(name, "" | "." | "..")
        && !name.contains(['\0', '/'])
        && item.raw_name == name.as_bytes()
}

/// Sucht den bestätigten Namen im frischen Providerbestand.
///
/// Ein byte-exakter Treffer ist eindeutig — auch dann, wenn daneben ein Name liegt,
/// den ein normalisierender Server gleichsetzen würde. Genau das ist auf einem
/// case-sensitiven Dateisystem der Normalfall: `datei.txt` und `Datei.txt` sind zwei
/// verschiedene Einträge, und `Ä.txt` darf in NFC und NFD nebeneinander liegen.
/// Ohne diesen Vorrang brach eine gewöhnliche lokale Kopie mit „Name nicht
/// eindeutig" ab, bevor irgendetwas passierte — für die gesamte Auswahl, nicht nur
/// für den betroffenen Namen. Die konservative Äquivalenz ist für Server gedacht,
/// die beide Schreibweisen tatsächlich zusammenfallen lassen, und greift deshalb
/// erst, wenn es keinen exakten Treffer gibt.
fn unique_named_proof<'a>(
    listing: &'a crate::vfs::CompleteDirectoryListing,
    name: &str,
    excluded: Option<&str>,
) -> io::Result<&'a ProofListEntry> {
    let mut exact = listing
        .entries
        .iter()
        .filter(|item| excluded != Some(item.entry.name.as_str()) && item.entry.name == name);
    if let Some(first) = exact.next() {
        if exact.next().is_some() {
            return Err(coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                if is_en() {
                    format!("The name “{name}” appears twice in the provider listing")
                } else {
                    format!("Der Name „{name}“ kommt im Providerbestand doppelt vor")
                },
            ));
        }
        return Ok(first);
    }
    let mut matches = listing.entries.iter().filter(|item| {
        excluded != Some(item.entry.name.as_str()) && names_may_collide(&item.entry.name, name)
    });
    let first = matches.next().ok_or_else(|| {
        coded_error(
            io::ErrorKind::NotFound,
            ErrorCode::PlanDrift,
            if is_en() {
                format!("The confirmed name “{name}” is missing immediately before the operation")
            } else {
                format!("Der bestätigte Name „{name}“ fehlt unmittelbar vor der Mutation")
            },
        )
    })?;
    if matches.next().is_some() {
        return Err(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            if is_en() {
                format!("The name “{name}” is ambiguous in the provider listing")
            } else {
                format!("Der Name „{name}“ ist im Providerbestand nicht eindeutig")
            },
        ));
    }
    Ok(first)
}

fn same_proof(left: &ProofListEntry, right: &ProofListEntry) -> bool {
    left.raw_name == right.raw_name
        && left.provider_token == right.provider_token
        && left.entry.name == right.entry.name
        && left.entry.is_dir == right.entry.is_dir
        && left.entry.is_file == right.entry.is_file
        && left.entry.is_symlink == right.entry.is_symlink
        && left.entry.size == right.entry.size
        && left.entry.mtime == right.entry.mtime
        && left.entry.mode == right.entry.mode
        && left.entry.device == right.entry.device
        && left.entry.inode == right.entry.inode
        && left.entry.inode_high == right.entry.inode_high
}

struct ReplaceNameNeighbor {
    proof: ProofListEntry,
    hash: [u8; 32],
}

fn replace_name_changed(path: &Path) -> io::Error {
    with_recovery_context(
        coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::PlanDrift,
            if is_en() {
                format!(
                    "The name or content verification record changed: {}",
                    path.display()
                )
            } else {
                format!(
                    "Der Namens- oder Inhaltsbeleg änderte sich: {}",
                    path.display()
                )
            },
        ),
        &[],
        &[path],
    )
}

fn hash_replace_name_neighbor(
    vfs: &dyn Vfs,
    path: &Path,
    size: u64,
    cancel: &Cancel,
) -> io::Result<[u8; 32]> {
    let result = (|| {
        // Das zusätzliche Byte erkennt Wachstum, ohne einen unbeschränkten
        // Serverstrom für einen bloßen Nachbarbeleg einzulesen.
        let limit = size
            .checked_add(1)
            .ok_or_else(|| replace_name_changed(path))?;
        if cancel.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                tr("Namensprüfung abgebrochen", "Name verification cancelled"),
            ));
        }
        let mut reader = vfs.open_read(path)?.take(limit);
        let mut hasher = blake3::Hasher::new();
        let mut buffer = vec![0_u8; 64 * 1024];
        let mut bytes = 0_u64;
        loop {
            if cancel.is_cancelled() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    tr("Namensprüfung abgebrochen", "Name verification cancelled"),
                ));
            }
            let count = reader.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            bytes += count as u64;
            hasher.update(&buffer[..count]);
        }
        if bytes != size {
            return Err(replace_name_changed(path));
        }
        Ok(*hasher.finalize().as_bytes())
    })();
    result.map_err(|error| {
        with_recovery_context(
            crate::error::with_context(
                error,
                if is_en() {
                    format!("Content record for colliding name {}", path.display())
                } else {
                    format!("Inhaltsbeleg für kollidierenden Namen {}", path.display())
                },
            ),
            &[],
            &[path],
        )
    })
}

fn verify_replace_name_neighbors(
    parent: &Path,
    listing: &crate::vfs::CompleteDirectoryListing,
    dst_name: &str,
    excluded: Option<&str>,
    neighbors: &[ReplaceNameNeighbor],
) -> io::Result<()> {
    require_complete_safe_listing(
        listing,
        tr("Namensbeleg des Ersetzens", "Replacement name verification"),
    )?;
    let current: std::collections::BTreeMap<_, _> = listing
        .entries
        .iter()
        .filter(|entry| {
            entry.entry.name != dst_name
                && excluded != Some(entry.entry.name.as_str())
                && names_may_collide(&entry.entry.name, dst_name)
        })
        .map(|entry| (entry.raw_name.as_slice(), entry))
        .collect();
    if current.len() != neighbors.len()
        || neighbors.iter().any(|known| {
            current
                .get(known.proof.raw_name.as_slice())
                .is_none_or(|entry| !same_proof(entry, &known.proof))
        })
    {
        let paths: Vec<_> = current
            .values()
            .map(|entry| &entry.entry.name)
            .chain(neighbors.iter().map(|known| &known.proof.entry.name))
            .map(|name| parent.join(name).to_string_lossy().into_owned())
            .collect();
        return Err(crate::error::with_recovery_paths(
            coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::PlanDrift,
                tr(
                    "Äquivalente Nachbarnamen änderten sich während des Ersetzens",
                    "Equivalent neighboring names changed during replacement",
                ),
            ),
            &paths,
        ));
    }
    Ok(())
}

fn prepare_replace_name_neighbors(
    dst: &dyn Vfs,
    parent: &Path,
    listing: &crate::vfs::CompleteDirectoryListing,
    dst_name: &str,
    excluded: Option<&str>,
    cancel: &Cancel,
) -> io::Result<Option<Vec<ReplaceNameNeighbor>>> {
    if dst.has_exact_names() {
        return Ok(None);
    }
    let target = unique_named_proof(listing, dst_name, excluded)?;
    if target.entry.name != dst_name {
        return Ok(None);
    }
    let colliding: Vec<_> = listing
        .entries
        .iter()
        .filter(|entry| {
            entry.entry.name != dst_name
                && excluded != Some(entry.entry.name.as_str())
                && names_may_collide(&entry.entry.name, dst_name)
        })
        .collect();
    if colliding.is_empty()
        || colliding
            .iter()
            .any(|entry| !entry.entry.is_file || entry.entry.is_symlink)
    {
        return Ok(None);
    }
    // Schwache Größen-/Zeitbelege reichen bei gleich langen Dateien nicht. Nur
    // tatsächlich kollidierende reguläre Nachbarn werden zusätzlich gehasht.
    let mut neighbors = Vec::with_capacity(colliding.len());
    for entry in colliding {
        neighbors.push(ReplaceNameNeighbor {
            hash: hash_replace_name_neighbor(
                dst,
                &parent.join(&entry.entry.name),
                entry.entry.size,
                cancel,
            )?,
            proof: entry.clone(),
        });
    }
    let current = dst.list_complete(parent)?;
    verify_replace_name_neighbors(parent, &current, dst_name, excluded, &neighbors)?;
    if !same_proof(target, unique_named_proof(&current, dst_name, excluded)?) {
        return Err(replace_name_changed(&parent.join(dst_name)));
    }
    if let Some(temp_name) = excluded {
        if !same_proof(
            unique_named_proof(listing, temp_name, None)?,
            unique_named_proof(&current, temp_name, None)?,
        ) {
            return Err(replace_name_changed(&parent.join(temp_name)));
        }
    }
    Ok(Some(neighbors))
}

fn refresh_replace_name_readback(
    dst: &dyn Vfs,
    parent: &Path,
    listing: &crate::vfs::CompleteDirectoryListing,
    dst_name: &str,
    excluded: Option<&str>,
    neighbors: &[ReplaceNameNeighbor],
    cancel: &Cancel,
) -> io::Result<crate::vfs::CompleteDirectoryListing> {
    verify_replace_name_neighbors(parent, listing, dst_name, excluded, neighbors)?;
    let target = unique_named_proof(listing, dst_name, excluded)?;
    if target.entry.name != dst_name {
        return Err(replace_name_changed(&parent.join(dst_name)));
    }
    for known in neighbors {
        let path = parent.join(&known.proof.entry.name);
        if hash_replace_name_neighbor(dst, &path, known.proof.entry.size, cancel)? != known.hash {
            return Err(replace_name_changed(&path));
        }
    }
    let current = dst.list_complete(parent)?;
    verify_replace_name_neighbors(parent, &current, dst_name, excluded, neighbors)?;
    if !same_proof(target, unique_named_proof(&current, dst_name, excluded)?) {
        return Err(replace_name_changed(&parent.join(dst_name)));
    }
    Ok(current)
}

/// Findet den bestätigten Zielnamen in einem Rücklese-Listing.
///
/// Bei einem Provider mit exakten Namen (`Vfs::has_exact_names`) ist ein byte-exakter
/// Treffer eindeutig, auch wenn daneben ein Name liegt, den ein normalisierender
/// Server gleichsetzen würde: Auf ext4 sind `datei.txt` und `Datei.txt` zwei
/// verschiedene Einträge, und ohne diesen Vorrang meldete der Rückleseweg dort „nicht
/// eindeutig" und stufte eine vollzogene, korrekte Ersetzung als unklaren Ausgang ein.
///
/// Für jeden anderen Provider bleibt die konservative Äquivalenz die Schranke: Ein
/// Server kann beim Schreiben normalisieren und trotzdem beide Schreibweisen listen;
/// ein exakter Treffer wäre dann kein Beweis, welches Objekt die Mutation getroffen
/// hat. Ein Mehrfachtreffer bleibt ohne weitere Belege mehrdeutig. Der Aufrufer
/// darf für diesen einen Lauf einen exakten Readback auch dann freigeben, wenn
/// vorherige äquivalente reguläre Nachbarn mit vollständigen Listings und ihren
/// unveränderten Inhaltshashes unabhängig bestätigt wurden.
///
/// Der zweite Rückgabewert sagt, ob der Treffer eindeutig ist.
fn readback_target<'a>(
    listing: &'a crate::vfs::CompleteDirectoryListing,
    temp_name: &str,
    dst_name: &str,
    exact_names: bool,
) -> (Option<&'a ProofListEntry>, bool) {
    if exact_names {
        let mut exact = listing
            .entries
            .iter()
            .filter(|item| item.entry.name != temp_name && item.entry.name == dst_name);
        if let Some(first) = exact.next() {
            return (Some(first), exact.next().is_none());
        }
    }
    let mut folded = listing.entries.iter().filter(|item| {
        item.entry.name != temp_name && names_may_collide(&item.entry.name, dst_name)
    });
    let first = folded.next();
    let unique = folded.next().is_none();
    (first, unique)
}

fn classify_replace_readback(
    listing: &crate::vfs::CompleteDirectoryListing,
    (temp_name, temp_present): (&str, bool),
    dst_name: &str,
    expected_size: Option<u64>,
    old_target: &ProofListEntry,
    lost: Option<&io::Error>,
    exact_names: bool,
) -> Result<(), TempCommitFailure> {
    require_complete_safe_listing(
        listing,
        tr(
            "Rücklese-Beleg des Ersetzens",
            "Replacement readback verification",
        ),
    )
    .map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            error.to_string(),
        ))
    })?;
    // Auf normalisierenden oder uneindeutigen Providerbeständen kann derselbe
    // bestätigte Zielname mehrfach erscheinen. Ein beliebiger erster Treffer ist
    // kein Commitbeleg: Ohne globale Exaktnamen oder den zusätzlichen, frischen
    // Nachbarbeleg bleibt bei mehreren Treffern unklar, welcher Eintrag ersetzt wurde.
    let (target, target_is_unique) = readback_target(listing, temp_name, dst_name, exact_names);
    if !target_is_unique {
        return Err(TempCommitFailure::TempMovedOrUnclear(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            tr(
                "Der Zielname ist im Rücklese-Listing nicht eindeutig",
                "The destination name is ambiguous in the readback listing",
            ),
        )));
    }
    match (temp_present, target) {
        (false, Some(target)) if target.entry.is_file && !target.entry.is_symlink => {
            if expected_size.is_some_and(|expected| target.entry.size != expected) {
                return Err(TempCommitFailure::TempMovedOrUnclear(coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    tr("Die ersetzte Zieldatei meldet eine unerwartete Größe", "The replaced destination file reports an unexpected size"),
                )));
            }
            Ok(())
        }
        (true, Some(target)) if same_proof(target, old_target) => {
            Err(TempCommitFailure::TempStillOwned(match lost {
                Some(lost) => coded_error(
                io::ErrorKind::ConnectionAborted,
                ErrorCode::ConnectionLost,
                if is_en() { format!(
                    "The connection dropped before the replacement took effect. The temporary file and bound original destination are unchanged ({lost})."
                ) } else { format!(
                    "Verbindung brach ab, bevor das Ersetzen wirkte; Temp-Datei und gebundenes Altziel sind unverändert ({lost})"
                ) },
            ),
                None => coded_error(
                io::ErrorKind::InvalidData,
                ErrorCode::InvalidData,
                tr("Der Server meldete Erfolg, Temp-Datei und Altziel blieben aber unverändert", "The server reported success, but the temporary file and original destination were unchanged"),
            ),
            }))
        }
        _ => Err(TempCommitFailure::TempMovedOrUnclear(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            tr("Temp- und Zielzustand erlauben keinen eindeutigen Beleg des Ersetzens", "The state of the temporary file and destination cannot establish whether the replacement took effect"),
        ))),
    }
}

struct ReplaceReadbackContext<'a> {
    parent: &'a Path,
    temp_path: &'a Path,
    dst_path: &'a Path,
    temp_name: &'a str,
    dst_name: &'a str,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
    old_target: &'a ProofListEntry,
    name_neighbors: Option<&'a [ReplaceNameNeighbor]>,
    name_verification: Option<&'a Cancel>,
}

fn classify_replace_after_connection_loss(
    dst: &dyn Vfs,
    context: ReplaceReadbackContext<'_>,
    lost: io::Error,
) -> Result<(), TempCommitFailure> {
    if let Err(reclaim_error) = dst.reclaim_verification_session() {
        return Err(TempCommitFailure::TempMovedOrUnclear(
            with_recovery_context(
                coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                "The connection dropped during replacement ({lost}), and the outcome could not be determined ({reclaim_error}). Recovery paths: possible temporary file: {}; possible destination: {}",
                context.temp_path.display(),
                context.dst_path.display(),
            )
                    } else {
                        format!(
                "Verbindung brach während des Ersetzens ab ({lost}); die Zustandsklärung scheiterte ({reclaim_error}). Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                context.temp_path.display(),
                context.dst_path.display(),
            )
                    },
                ),
                &[&lost, &reclaim_error],
                &[context.temp_path, context.dst_path],
            ),
        ));
    }
    let mut listing = dst.list_complete(context.parent).map_err(|listing_error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() { format!("The connection dropped during the commit ({lost}), and the listing to determine the outcome failed ({listing_error})") } else { format!("Verbindung brach während des Commits ab ({lost}); das klärende Listing scheiterte ({listing_error})") },
            ),
            &[&lost, &listing_error],
            &[context.temp_path, context.dst_path],
        ))
    })?;
    let mut exact_names = dst.has_exact_names();
    if let (Some(neighbors), Some(cancel)) = (context.name_neighbors, context.name_verification) {
        listing = refresh_replace_name_readback(
            dst, context.parent, &listing, context.dst_name,
            (file_parent(context.temp_path) == Some(context.parent)).then_some(context.temp_name),
            neighbors, cancel,
        ).map_err(|error| TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
            coded_error(io::ErrorKind::Other, ErrorCode::OutcomeUnclear,
                if is_en() { format!("The additional name verification after the connection dropped failed: {error}") } else { format!("Der zusätzliche Namensbeleg nach dem Verbindungsabbruch scheiterte: {error}") }),
            &[&lost, &error], &[context.temp_path, context.dst_path],
        )))?;
        exact_names = true;
    }
    let temp_present = commit_temp_present(dst, context.temp_path, context.dst_path, &listing)
        .map_err(|error| {
            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
                error,
                &[&lost],
                &[context.temp_path, context.dst_path],
            ))
        })?;
    classify_replace_readback(
        &listing,
        (
            if file_parent(context.temp_path) == Some(context.parent) {
                context.temp_name
            } else {
                ""
            },
            temp_present,
        ),
        context.dst_name,
        context.expected_size,
        context.old_target,
        Some(&lost),
        exact_names,
    )
    .map_err(|failure| {
        failure.with_readback_recovery(&listing, context.temp_path, context.dst_path, &[&lost])
    })?;
    verify_replaced_content(dst, context.dst_path, context.expected_hash).map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(error, &[&lost], &[]))
    })
}

fn target_file_commit_class(dst: &dyn Vfs, target: &Path) -> io::Result<FileCommitClass> {
    let parent = file_parent(target).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Ziel benötigt einen Elternordner",
                "The destination requires a parent folder",
            ),
        )
    })?;
    dst.file_commit_class_at(parent)
}

/// Hängt eine fertige Temp-Datei an einen als frei bestätigten Zielnamen — in der
/// stärksten Commit-Klasse, die das konkrete Ziel beweist.
pub(crate) fn commit_new_name(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
) -> Result<TargetCommitEffect, TempCommitFailure> {
    let parent = file_parent(dst_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Commit benötigt einen Elternordner",
                "The commit requires a parent folder",
            ),
        ))
    })?;
    match dst
        .file_commit_class_at(parent)
        .map_err(TempCommitFailure::TempStillOwned)?
    {
        FileCommitClass::Assured => match rename_noreplace_with_phase(dst, temp_path, dst_path) {
            Ok(()) => Ok(TargetCommitEffect::Assured),
            Err(SyncedRenameFailure::RenameUnchanged(error)) => {
                Err(TempCommitFailure::TempStillOwned(error))
            }
            Err(SyncedRenameFailure::RenameOutcomeUnclear(error)) => {
                let failure = coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The commit rename reported an error after it may have taken effect ({error}). No rollback was attempted. Recovery paths: possible temporary file: {}; possible destination: {}",
                        temp_path.display(),
                        dst_path.display(),
                    )
                    } else {
                        format!(
                        "Das Commit-Rename meldete einen Fehler nach möglicher Wirkung ({error}). Es wurde kein Rückweg versucht. Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                        temp_path.display(),
                        dst_path.display(),
                    )
                    },
                );
                Err(TempCommitFailure::TempMovedOrUnclear(
                    with_recovery_context(failure, &[&error], &[temp_path, dst_path]),
                ))
            }
            Err(SyncedRenameFailure::Sync(sync_error)) => {
                let failure = coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "The new file was renamed to {}, but the directory sync failed ({sync_error}). Recovery paths: visible new file: {}; former temporary path, now free: {}",
                        dst_path.display(),
                        dst_path.display(),
                        temp_path.display(),
                    )
                    } else {
                        format!(
                        "Die neue Datei wurde nach {} umbenannt, aber der Verzeichnis-Sync scheiterte ({sync_error}). Recoverypfad: sichtbare neue Datei: {}; der frühere Temp-Pfad ist jetzt frei: {}",
                        dst_path.display(),
                        dst_path.display(),
                        temp_path.display(),
                    )
                    },
                );
                Err(TempCommitFailure::TempMovedOrUnclear(
                    with_recovery_context(failure, &[&sync_error], &[dst_path]),
                ))
            }
        },
        FileCommitClass::BestEffort => {
            best_effort_commit_new_with_phase(
                dst,
                temp_path,
                dst_path,
                expected_size,
                expected_hash,
            )
            .map_err(|failure| {
                failure.with_best_effort_effect(UnclearBestEffortEffect::TargetCopyNew)
            })?;
            Ok(TargetCommitEffect::CopyNewBestEffort)
        }
    }
}

/// Gemeinsamer Commit des bestätigten lokalen Syncplans. Der Sync behält Transfer,
/// Quellhash und Zielvorzustand; nur die schon bewährte Datei-Commitmechanik wird
/// wiederverwendet. `None` bezeichnet ausschließlich eine bestätigte Addition.
pub(crate) fn commit_sync_file(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    size: u64,
    hash: Option<[u8; 32]>,
    replacement: Option<&FileConflictProof>,
) -> Result<(), TempCommitFailure> {
    if let Some(expected) = replacement {
        best_effort_replace_file_with_phase(
            dst,
            temp_path,
            dst_path,
            Some(expected),
            Some(size),
            hash,
            // Dieser versiegelte lokale Syncpfad hat exakte Namen und benötigt
            // keine zusätzlichen, abbrechbaren Remote-Nachbarbelege.
            None,
        )
    } else {
        commit_new_name(dst, temp_path, dst_path, Some(size), hash).map(|_| ())
    }
}

fn commit_temp_listing(
    dst: &dyn Vfs,
    temp_path: &Path,
) -> io::Result<crate::vfs::CompleteDirectoryListing> {
    let parent = file_parent(temp_path).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Tempdatei ohne Elternordner",
                "The temporary file has no parent folder",
            ),
        )
    })?;
    let listing = dst.list_complete(parent)?;
    require_complete_safe_listing(
        &listing,
        tr(
            "Temp-Elternbestand des Commits",
            "Temporary file’s parent listing for commit",
        ),
    )?;
    Ok(listing)
}

fn commit_temp_present(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    target_listing: &crate::vfs::CompleteDirectoryListing,
) -> io::Result<bool> {
    let result = (|| {
        let owned;
        let listing = if file_parent(temp_path) == file_parent(dst_path) {
            target_listing
        } else {
            owned = commit_temp_listing(dst, temp_path)?;
            &owned
        };
        require_complete_safe_listing(
            listing,
            tr(
                "Temp-Readback des Commits",
                "Temporary file readback for commit",
            ),
        )?;
        let name = file_name(temp_path).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Tempname ist nicht UTF-8",
                    "The temporary name is not UTF-8",
                ),
            )
        })?;
        if listing.entries.iter().any(|item| item.entry.name == name) {
            return Ok(true);
        }
        if !dst.has_exact_names() {
            let parent =
                file_parent(temp_path).expect("The temporary file listing has a parent folder");
            let possible: Vec<_> = listing
                .entries
                .iter()
                .filter(|item| names_may_collide(&item.entry.name, &name))
                .map(|item| {
                    dst.child_path(parent, &item.entry.name)
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            if !possible.is_empty() {
                // Ein nur normalisiert sichtbarer Name beweist weder Abwesenheit
                // noch Eigentum. Er darf deshalb auch keinen Temp-Cleanup freigeben.
                return Err(crate::error::with_recovery_paths(coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    tr("Der Tempname blieb möglicherweise unter normalisierter Schreibweise erhalten", "The temporary name may still exist in a normalized spelling"),
                ), &possible));
            }
        }
        Ok(false)
    })();
    result.map_err(|error: io::Error| {
        with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                error.to_string(),
            ),
            &[&error],
            &[temp_path, dst_path],
        )
    })
}

/// Best-Effort-Commit für Provider ohne jede starke lokale Garantie: frisches,
/// vollständiges Elternlisting mit konservativer Kollisionsprüfung, genau ein
/// gewöhnliches Rename, anschließend Listing-Readback. Das kann ein fehlender
/// No-Replace-Beweis oder — bei SFTP — fehlendes dauerhaftes Datei-Flush sein. Nach einem
/// Verbindungsverlust klärt höchstens ein weiteres Listing den Zustand — die
/// Mutation wird niemals wiederholt; ein offener Ausgang trägt `outcome_unclear`.
#[cfg(test)]
fn best_effort_commit_new(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected_size: Option<u64>,
) -> io::Result<()> {
    best_effort_commit_new_with_phase(dst, temp_path, dst_path, expected_size, None)
        .map_err(TempCommitFailure::into_error)
}

fn best_effort_commit_new_with_phase(
    dst: &dyn Vfs,
    temp_path: &Path,
    dst_path: &Path,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
) -> Result<(), TempCommitFailure> {
    let parent = file_parent(dst_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Commit benötigt einen Elternordner",
                "The commit requires a parent folder",
            ),
        ))
    })?;
    let dst_name = file_name(dst_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Zielname ist nicht sicher dekodierbar",
                "The destination name cannot be decoded safely",
            ),
        ))
    })?;
    // Die Anwesenheitsprüfung muss den wirklichen Tempnamen in dessen eigenem
    // Elternlisting suchen. Ein leerer Ersatzname wäre kein Abwesenheitsbeleg.
    let temp_name = file_name(temp_path).ok_or_else(|| {
        TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidInput,
            ErrorCode::InvalidInput,
            tr(
                "Tempname ist nicht sicher dekodierbar",
                "The temporary name cannot be decoded safely",
            ),
        ))
    })?;

    // Frische, nachweislich vollständige Bestandsprüfung: Sie allein trägt hier
    // das Verbot des stillen Ersetzens (siehe remote_rename für das Muster).
    let listing = dst
        .list_complete(parent)
        .map_err(TempCommitFailure::TempStillOwned)?;
    require_complete_safe_listing(
        &listing,
        tr(
            "Best-Effort-Neunamencommit",
            "Best-effort commit under a new name",
        ),
    )
    .map_err(TempCommitFailure::TempStillOwned)?;
    let same_parent = file_parent(temp_path) == Some(parent);
    let temp_listing;
    let temp_listing = if same_parent {
        &listing
    } else {
        temp_listing =
            commit_temp_listing(dst, temp_path).map_err(TempCommitFailure::TempStillOwned)?;
        &temp_listing
    };
    let temp = unique_named_proof(temp_listing, &temp_name, None)
        .map_err(TempCommitFailure::TempStillOwned)?;
    if !temp.entry.is_file
        || temp.entry.is_symlink
        || expected_size.is_some_and(|size| size != temp.entry.size)
    {
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::InvalidData,
            ErrorCode::InvalidData,
            tr(
                "Die reguläre Tempdatei fehlt oder ihre Größe driftete vor dem Commit",
                "The regular temporary file is missing or its size changed before the commit",
            ),
        )));
    }
    if let Some(existing) = listing.entries.iter().find(|item| {
        (!same_parent || item.entry.name != temp_name)
            && names_may_collide(&item.entry.name, &dst_name)
    }) {
        // Späte Kollision: sichtbar stoppen statt still zu ersetzen. Der Aufrufer
        // entfernt die Temp-Datei; das vorhandene Ziel bleibt unangetastet.
        return Err(TempCommitFailure::TempStillOwned(coded_error(
            io::ErrorKind::AlreadyExists,
            ErrorCode::AlreadyExists,
            if is_en() {
                format!(
                    "“{}” is now in use ({}). The new file was not committed.",
                    dst_name,
                    if existing.entry.is_dir {
                        tr("ein vorhandener Ordner", "an existing folder")
                    } else {
                        tr("eine vorhandene Datei", "an existing file")
                    }
                )
            } else {
                format!(
                    "„{}“ ist inzwischen belegt ({}); die neue Datei wurde nicht committet",
                    dst_name,
                    if existing.entry.is_dir {
                        tr("ein vorhandener Ordner", "an existing folder")
                    } else {
                        tr("eine vorhandene Datei", "an existing file")
                    }
                )
            },
        )));
    }

    // Genau eine Mutation — niemals ein blinder Wiederholversuch.
    match dst.rename_plain_once_with_phase(temp_path, dst_path) {
        Ok(()) => {}
        Err(MutationFailure::OutcomeUnclear(error))
            if error_code(&error) == ErrorCode::ConnectionLost =>
        {
            return classify_commit_after_connection_loss(
                dst,
                NewCommitReadbackContext {
                    parent,
                    temp_path,
                    temp_name: &temp_name,
                    dst_name: &dst_name,
                    dst_path,
                    expected_size,
                    expected_hash,
                },
                error,
            );
        }
        Err(MutationFailure::Unchanged(error)) => {
            return Err(TempCommitFailure::TempStillOwned(error))
        }
        Err(MutationFailure::OutcomeUnclear(error)) => {
            return Err(TempCommitFailure::TempMovedOrUnclear(
                with_recovery_context(
                    coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!(
                    "The best-effort commit reported an error ({error}) and may have made changes. Recovery paths: possible temporary file: {}; possible destination: {}",
                    temp_path.display(),
                    dst_path.display(),
                )
                        } else {
                            format!(
                    "Der Best-Effort-Commit meldete einen Fehler ({error}); seine Wirkung ist nicht sicher mutationsfrei. Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                    temp_path.display(),
                    dst_path.display(),
                )
                        },
                    ),
                    &[&error],
                    &[temp_path, dst_path],
                ),
            ))
        }
    }

    // Listing-Readback: Erst der frische Bestand macht die Serverantwort zum Beleg.
    let readback = dst.list_complete(parent).map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "The server confirmed the commit, but readback verification failed ({error}). Recovery paths: possible temporary file: {}; possible destination: {}",
                temp_path.display(),
                dst_path.display(),
            ) } else { format!(
                "Der Server bestätigte den Commit, der Rücklese-Beleg scheiterte aber ({error}). Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                temp_path.display(),
                dst_path.display(),
            ) },
        ), &[&error], &[temp_path, dst_path]))
    })?;
    let temp_present =
        commit_temp_present(dst, temp_path, dst_path, &readback).map_err(|error| {
            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
                error,
                &[],
                &[temp_path, dst_path],
            ))
        })?;
    classify_commit_readback(
        &readback,
        if same_parent { &temp_name } else { "" },
        temp_present,
        &dst_name,
        expected_size,
        None,
        dst.has_exact_names(),
    )
    .map_err(|failure| failure.with_readback_recovery(&readback, temp_path, dst_path, &[]))?;
    verify_replaced_content(dst, dst_path, expected_hash)
        .map_err(TempCommitFailure::TempMovedOrUnclear)
}

/// Ordnet den frischen Bestand nach dem Commit einem eindeutigen Ergebnis zu.
fn classify_commit_readback(
    listing: &crate::vfs::CompleteDirectoryListing,
    temp_name: &str,
    temp_present: bool,
    dst_name: &str,
    expected_size: Option<u64>,
    lost: Option<&io::Error>,
    exact_names: bool,
) -> Result<(), TempCommitFailure> {
    require_complete_safe_listing(
        listing,
        tr(
            "Rücklese-Beleg des Neunamencommits",
            "Readback verification after committing under a new name",
        ),
    )
    .map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            error.to_string(),
        ))
    })?;
    let (target, target_is_unique) = readback_target(listing, temp_name, dst_name, exact_names);
    match (temp_present, target, target_is_unique) {
        (false, Some(target), true) if target.entry.is_file && !target.entry.is_symlink => {
            // Zusätzlicher Beleg über die bekannte Bytezahl: Gerade nach einem
            // Verbindungsverlust gibt es keine Serverantwort — Name, Typ und
            // Größe zusammen machen den Erfolg erst belastbar.
            if let Some(expected) = expected_size {
                if target.entry.size != expected {
                    return Err(TempCommitFailure::TempMovedOrUnclear(coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() { format!(
                            "The destination name exists, but reports {} bytes instead of {}. Check the listing.",
                            target.entry.size, expected
                        ) } else { format!(
                            "Der Zielname existiert, meldet aber {} statt {} Byte; der Bestand muss geprüft werden",
                            target.entry.size, expected
                        ) },
                    )));
                }
            }
            Ok(())
        }
        (true, None, true) => {
            // Der Bestand ist eindeutig unverändert: Die Mutation wirkte nicht und
            // der gebundene Tempname darf deshalb noch bedingt bereinigt werden.
            Err(TempCommitFailure::TempStillOwned(match lost {
                Some(lost) => coded_error(
                    io::ErrorKind::ConnectionAborted,
                    ErrorCode::ConnectionLost,
                    if is_en() { format!(
                        "The connection dropped before the commit took effect. The fresh listing confirms that nothing changed ({lost})."
                    ) } else { format!(
                        "Verbindung brach ab, bevor der Commit wirkte; das frische Listing bestätigt den unveränderten Bestand ({lost})"
                    ) },
                ),
                None => coded_error(
                    io::ErrorKind::InvalidData,
                    ErrorCode::InvalidData,
                    tr("Das frische Listing zeigt den unveränderten Bestand — der Commit wurde nicht ausgeführt", "The fresh listing shows that nothing changed. The commit did not take place."),
                ),
            }))
        }
        _ => Err(TempCommitFailure::TempMovedOrUnclear(coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            tr("Temp- und Zielname erlauben keinen eindeutigen Commit-Beleg; der Bestand muss geprüft werden", "The temporary and destination names cannot establish whether the commit took effect. Check the listing."),
        ))),
    }
}

struct NewCommitReadbackContext<'a> {
    parent: &'a Path,
    temp_path: &'a Path,
    temp_name: &'a str,
    dst_name: &'a str,
    dst_path: &'a Path,
    expected_size: Option<u64>,
    expected_hash: Option<[u8; 32]>,
}

/// Klärt nach einem Verbindungsverlust ausschließlich den Zustand des Commits.
fn classify_commit_after_connection_loss(
    dst: &dyn Vfs,
    context: NewCommitReadbackContext<'_>,
    lost: io::Error,
) -> Result<(), TempCommitFailure> {
    // Höchstens ein identitätsgeprüfter Neuaufbau, ausschließlich für das
    // klärende Listing. Scheitert er, bleibt der Ausgang ehrlich unklar.
    if let Err(reclaim_error) = dst.reclaim_verification_session() {
        return Err(TempCommitFailure::TempMovedOrUnclear(
            with_recovery_context(
                coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                "The connection dropped during the commit ({lost}), and the outcome could not be determined ({reclaim_error}). Recovery paths: possible temporary file: {}; possible destination: {}",
                context.temp_path.display(),
                context.parent.join(context.dst_name).display(),
            )
                    } else {
                        format!(
                "Verbindung brach während des Commits ab ({lost}); die Zustandsklärung scheiterte ({reclaim_error}). Recoverypfade: möglicher Tempbestand: {}; mögliches Ziel: {}",
                context.temp_path.display(),
                context.parent.join(context.dst_name).display(),
            )
                    },
                ),
                &[&lost, &reclaim_error],
                &[context.temp_path, context.dst_path],
            ),
        ));
    }
    let listing = dst.list_complete(context.parent).map_err(|listing_error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
            coded_error(
                io::ErrorKind::Other,
                ErrorCode::OutcomeUnclear,
                if is_en() { format!("The connection dropped during the commit ({lost}), and the listing to determine the outcome failed ({listing_error})") } else { format!("Verbindung brach während des Commits ab ({lost}); das klärende Listing scheiterte ({listing_error})") },
            ),
            &[&lost, &listing_error],
            &[context.temp_path, context.dst_path],
        ))
    })?;
    let temp_present = commit_temp_present(dst, context.temp_path, context.dst_path, &listing)
        .map_err(|error| {
            TempCommitFailure::TempMovedOrUnclear(with_recovery_context(
                error,
                &[&lost],
                &[context.temp_path, context.dst_path],
            ))
        })?;
    classify_commit_readback(
        &listing,
        if file_parent(context.temp_path) == Some(context.parent) {
            context.temp_name
        } else {
            ""
        },
        temp_present,
        context.dst_name,
        context.expected_size,
        Some(&lost),
        dst.has_exact_names(),
    )
    .map_err(|failure| {
        failure.with_readback_recovery(&listing, context.temp_path, context.dst_path, &[&lost])
    })?;
    verify_replaced_content(dst, context.dst_path, context.expected_hash).map_err(|error| {
        TempCommitFailure::TempMovedOrUnclear(with_recovery_context(error, &[&lost], &[]))
    })
}

/// Pumpt eine einzelne Datei Byte für Byte in eine NEUE temporäre Nachbardatei, meldet
/// Fortschritt und reagiert auf Abbruch. Erst nach vollständigem Flush, mtime und
/// Datenträger-Sync wird atomar committed. Dadurch bleibt ein vorhandenes Ziel bei
/// Abbruch oder Fehler vollständig erhalten.
struct FileTransferRequest<'a> {
    src: &'a dyn Vfs,
    src_path: &'a Path,
    dst: &'a dyn Vfs,
    dst_path: &'a Path,
    sandbox: &'a Option<PathBuf>,
    replace_existing: bool,
    expected_replacement: Option<&'a FileConflictProof>,
    source_mtime: Option<crate::vfs::FileTimestamp>,
    source_mode: Option<u32>,
    source_created: Option<crate::vfs::FileCreationTime>,
    source_entry: &'a Entry,
}

fn apply_copy_metadata(
    source: Option<&crate::vfs::FileCopyMetadataSource>,
    target: Option<&crate::vfs::FileCopyMetadataTarget>,
    cancel: &Cancel,
) -> io::Result<crate::vfs::FileCopyMetadataReport> {
    let Some(source) = source else {
        return Ok(Default::default());
    };
    source.verify(cancel)?;
    match target {
        Some(target) => target.apply(source, cancel),
        None => Ok(source.omitted_report()),
    }
}
fn record_copy_metadata(
    stats: &mut OpStats,
    actuals: &mut FileOperationActuals,
    report: crate::vfs::FileCopyMetadataReport,
) {
    stats.incomplete_resource_forks += u64::from(report.resource_fork_incomplete);
    for note in report.limitations {
        if !stats.target_write_limitations.contains(&note) {
            stats.target_write_limitations.push(note.clone());
        }
        if !actuals.target_write_limitations.contains(&note) {
            actuals.target_write_limitations.push(note);
        }
    }
}
fn cancelled_copy_outcome(temp_recovery_path: Option<String>) -> FileCopyOutcome {
    FileCopyOutcome {
        complete: false,
        temp_recovery_path,
        target_copy_new_best_effort: false,
        target_replace_best_effort: false,
        creation_time_omitted: false,
        metadata_report: Default::default(),
        completion_error: None,
    }
}

fn record_creation_time_omission(stats: &mut OpStats, actuals: &mut FileOperationActuals) {
    let note = tr("Erstellungszeiten werden am Ziel nicht vollständig übernommen; ein bestätigter Schreibweg fehlt.", "Creation times are not fully preserved at the destination because no verified write method is available.");
    for notes in [
        &mut stats.target_write_limitations,
        &mut actuals.target_write_limitations,
    ] {
        if !notes.iter().any(|existing| existing == note) {
            notes.push(note.into());
        }
    }
}

fn finish_copy_flags(
    dst: &dyn Vfs,
    source: Option<&crate::vfs::FileCopyMetadataSource>,
    target: Option<&crate::vfs::FileCopyMetadataTarget>,
    path: &Path,
) -> io::Result<crate::vfs::FileCopyMetadataReport> {
    match (source, target) {
        (Some(source), Some(target)) => dst.finish_copy_metadata(path, source, target),
        _ => Ok(crate::vfs::FileCopyMetadataReport::default()),
    }
}

fn apply_copy_mtime(
    dst: &dyn Vfs,
    path: &Path,
    time: Option<crate::vfs::FileTimestamp>,
    report: &mut crate::vfs::FileCopyMetadataReport,
) -> io::Result<()> {
    if let Some(time) = time.filter(|_| dst.supports_mtime_write()) {
        match dst.set_copy_mtime(path, time) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                report.limitations.push(if is_en() {
                    format!("The destination modification time was not fully preserved: {error}")
                } else {
                    format!("Änderungszeit am Ziel nicht vollständig übernommen: {error}")
                });
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        if time.nanoseconds != 0 && !dst.supports_precise_copy_mtime() {
            report.limitations.push(
                tr(
                    "Änderungszeit am Ziel nur sekundengenau übernommen",
                    "The destination modification time was preserved only to the nearest second",
                )
                .into(),
            );
        }
    }
    Ok(())
}

fn apply_copy_creation_time(
    dst: &dyn Vfs,
    path: &Path,
    time: Option<crate::vfs::FileCreationTime>,
) -> io::Result<bool> {
    let Some(time) = time else {
        return Ok(false);
    };
    match dst.set_creation_time(path, time) {
        Ok(()) => Ok(false),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(true),
        Err(error) => Err(error),
    }
}

/// Legt einen kollisionsfreien Datei-Tempnachbarn an und übernimmt nur einen Beleg,
/// den der Provider untrennbar mit genau dieser Anlage verbunden hat.
pub(crate) struct CreatedFileopTemp {
    pub(crate) path: PathBuf,
    pub(crate) writer: Box<dyn io::Write + Send>,
    pub(crate) removal_proof: Option<ProofListEntry>,
    pub(crate) metadata: Option<crate::vfs::FileCopyMetadataTarget>,
}

pub(crate) fn create_fileop_temp(
    dst: &dyn Vfs,
    dst_path: &Path,
    sandbox: &Option<PathBuf>,
) -> Result<CreatedFileopTemp, FileCopyFailure> {
    create_fileop_temp_with_metadata(dst, dst_path, sandbox, false)
}

fn create_fileop_temp_with_metadata(
    dst: &dyn Vfs,
    dst_path: &Path,
    sandbox: &Option<PathBuf>,
    metadata: bool,
) -> Result<CreatedFileopTemp, FileCopyFailure> {
    for _ in 0..100 {
        let candidate = dst.staging_candidate(dst_path, "fileop-tmp")?;
        guard_vfs(dst, sandbox, &candidate)?;
        match dst.open_write_new_for_copy(&candidate, metadata) {
            Ok(created) => {
                let crate::vfs::FileCopyWriter {
                    writer,
                    removal_proof,
                    metadata,
                } = created;
                return Ok(CreatedFileopTemp {
                    path: candidate,
                    writer,
                    removal_proof,
                    metadata,
                });
            }
            Err(MutationFailure::Unchanged(error))
                if error.kind() == io::ErrorKind::AlreadyExists =>
            {
                continue;
            }
            Err(MutationFailure::Unchanged(error)) => return Err(error.into()),
            Err(MutationFailure::OutcomeUnclear(error)) => {
                let recovery_path = candidate.to_string_lossy().into_owned();
                let failure = coded_error(
                    io::ErrorKind::Other,
                    ErrorCode::OutcomeUnclear,
                    if is_en() {
                        format!(
                        "Exclusive creation of the temporary file reported an error after it may have taken effect ({error}). Without identity verification, the name was left untouched. Temporary recovery path: {}",
                        candidate.display(),
                    )
                    } else {
                        format!(
                        "Das exklusive Anlegen der Temp-Datei meldete erst nach möglicher Wirkung einen Fehler ({error}). Ohne gebundenen Beleg blieb der Name unangetastet. Temp-Recoverypfad: {}",
                        candidate.display(),
                    )
                    },
                );
                return Err(FileCopyFailure {
                    error: with_recovery_context(failure, &[&error], &[&candidate]),
                    unclear_effect: None,
                    temp_recovery_path: Some(recovery_path),
                });
            }
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        tr(
            "Kein freier temporärer Dateiname gefunden",
            "No unused temporary filename was found",
        ),
    )
    .into())
}

// codereview-ok: Die erste Rustdoc-Zeile beschreibt den Sicherheitsmechanismus;
// die kurze Aufräumzusammenfassung ergänzt denselben Absatz bewusst (2026-09-12).
/// Entfernt eine Dateioperations-Tempdatei ausschließlich über den bei ihrer Anlage
/// atomar gebundenen Besitzbeleg. Ein späteres Listing oder Hashen beweist nur den
/// gerade sichtbaren Inhalt; zwischen Prüfung und Wirkung könnte ein fremder Prozess
/// denselben Namen austauschen. Ohne Anlagebeleg bleibt der genaue Recoverypfad stehen.
/// Räumt die eigene Temp-Datei eines gescheiterten Kopierschritts auf.
///
/// Bewusst ohne Größe oder Hash: Die Entfernung hängt allein am bei der Anlage
/// gebundenen Beleg. Übertragene Bytes und der bis dahin gebildete Hash wären hier
/// kein Besitznachweis, sondern nur ein zweiter, schwächerer Anhaltspunkt — die
/// Signatur trug sie deshalb bislang ungenutzt mit sich.
pub(crate) fn cleanup_fileop_temp(
    dst: &dyn Vfs,
    temp_path: &Path,
    removal_proof: Option<&ProofListEntry>,
    reason: &str,
) -> Result<Option<String>, FileCopyFailure> {
    if dst.cleanup_owned_temp(temp_path)? {
        return Ok(None);
    }
    let Some(removal_proof) = removal_proof else {
        // Sicherheitsgrenze: Ein zufälliger eigener Name ist noch kein Besitzbeleg.
        // Darum gibt es hier absichtlich weder stat noch Listing noch Hash als
        // Ersatzbeweis und vor allem keinen pfadbasierten Löschversuch.
        return Ok(Some(temp_path.to_string_lossy().into_owned()));
    };
    let remove_result = dst.remove_if_matches(temp_path, removal_proof);
    if let Err(remove_error) = remove_result {
        let failure = coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() {
                format!(
                "{reason}. The temporary file’s identity could not be verified through removal ({remove_error}), so it was left untouched. Temporary recovery path: {}",
                temp_path.display()
            )
            } else {
                format!(
                "{reason}. Die Tempdatei konnte nicht bis zur Entfernung identitätsgebunden werden ({remove_error}) und blieb unangetastet. Temp-Recoverypfad: {}",
                temp_path.display()
            )
            },
        );
        return Err(FileCopyFailure {
            error: with_recovery_context(failure, &[&remove_error], &[temp_path]),
            unclear_effect: None,
            temp_recovery_path: Some(temp_path.to_string_lossy().into_owned()),
        });
    }
    sync_parent(dst, temp_path).map_err(|sync_error| {
        let failure = coded_error(
            io::ErrorKind::Other,
            ErrorCode::OutcomeUnclear,
            if is_en() { format!(
                "{reason}. The operation’s temporary file was removed, but the parent directory could not be confirmed as durable ({sync_error}). Former temporary path: {}",
                temp_path.display()
            ) } else { format!(
                "{reason}. Die eigene Tempdatei wurde entfernt, aber der Elternordner konnte nicht dauerhaft synchronisiert werden ({sync_error}). Früherer Temp-Pfad: {}",
                temp_path.display()
            ) },
        );
        FileCopyFailure::from(with_recovery_context(failure, &[&sync_error], &[temp_path]))
    })?;
    Ok(None)
}

struct FileCopyOutcome {
    complete: bool,
    temp_recovery_path: Option<String>,
    target_copy_new_best_effort: bool,
    target_replace_best_effort: bool,
    creation_time_omitted: bool,
    metadata_report: crate::vfs::FileCopyMetadataReport,
    // Inhalt/Commitklasse werden bilanziert, bevor ein später Flagabschlussfehler
    // den Lauf und damit jeden Move-Quellabbau stoppt.
    completion_error: Option<io::Error>,
}

pub(crate) struct FileCopyFailure {
    pub(crate) error: io::Error,
    unclear_effect: Option<UnclearBestEffortEffect>,
    temp_recovery_path: Option<String>,
}

impl From<io::Error> for FileCopyFailure {
    fn from(error: io::Error) -> Self {
        Self {
            error,
            unclear_effect: None,
            temp_recovery_path: None,
        }
    }
}

fn with_temp_recovery(error: io::Error, recovery_path: Option<&str>) -> io::Error {
    let Some(recovery_path) = recovery_path else {
        return error;
    };
    let failure = coded_error(
        error.kind(),
        error_code(&error),
        if is_en() {
            format!(
            "{error}. The confirmed destination was unchanged. The unverified temporary name was left in place and may now refer to an unrelated item. Possible temporary recovery path: {recovery_path}"
        )
        } else {
            format!(
            "{error}. Das bestätigte Ziel blieb unverändert; der unbelegte Tempname wurde nicht pfadbasiert entfernt und kann inzwischen einen fremden Eintrag bezeichnen. Möglicher Temp-Recoverypfad: {recovery_path}"
        )
        },
    );
    with_recovery_context(failure, &[&error], &[Path::new(recovery_path)])
}

pub(crate) fn fail_file_copy_before_commit(
    dst: &dyn Vfs,
    temp_path: &Path,
    removal_proof: Option<&ProofListEntry>,
    cause: io::Error,
    action: &str,
) -> FileCopyFailure {
    let reason = format!("{action}: {cause}");
    match cleanup_fileop_temp(dst, temp_path, removal_proof, &reason) {
        Ok(temp_recovery_path) => FileCopyFailure {
            error: with_temp_recovery(cause, temp_recovery_path.as_deref()),
            unclear_effect: None,
            temp_recovery_path,
        },
        Err(mut failure) => {
            failure.error = with_recovery_context(failure.error, &[&cause], &[]);
            failure
        }
    }
}

fn copy_file_stream(
    request: FileTransferRequest<'_>,
    cancel: &Cancel,
    prog: &mut Progress,
    on_progress: &mut dyn FnMut(&Progress),
) -> Result<FileCopyOutcome, FileCopyFailure> {
    let FileTransferRequest {
        src,
        src_path,
        dst,
        dst_path,
        sandbox,
        replace_existing,
        expected_replacement,
        source_mtime,
        source_mode,
        mut source_created,
        source_entry,
    } = request;
    let source_metadata = match src.read_copy_metadata(src_path, source_entry, cancel) {
        Ok(source) => source,
        Err(error) if cancel.is_cancelled() && error_code(&error) == ErrorCode::Interrupted => {
            return Ok(cancelled_copy_outcome(None))
        }
        Err(error) => return Err(error.into()),
    };
    if let Some(time) = source_metadata
        .as_ref()
        .and_then(|source| source.creation_time())
    {
        source_created = Some(time);
    }
    if let Some(parent) = file_parent(dst_path) {
        dst.create_dir_all(parent)?;
    }
    let mut reader = src.open_read(src_path)?;
    let CreatedFileopTemp {
        path: temp_path,
        mut writer,
        removal_proof: temp_removal_proof,
        metadata: target_metadata,
    } = create_fileop_temp_with_metadata(
        dst,
        dst_path,
        sandbox,
        source_metadata
            .as_ref()
            .is_some_and(|source| source.needs_copy()),
    )?;
    let phase = prog.phase.clone();
    let transfer = copy_stream(reader.as_mut(), writer.as_mut(), cancel, &mut |step| {
        match step {
            StreamCopyProgress::Bytes(bytes) => {
                prog.bytes_done = prog.bytes_done.saturating_add(bytes);
            }
            StreamCopyProgress::Flushing => {
                // FTP wartet bereits beim Flush auf die Serverantwort. Die Anzeige
                // muss vor diesem Aufruf von der Übertragung zum Abschluss wechseln.
                prog.phase = if phase == "move" {
                    "move_finalize"
                } else {
                    "copy_finalize"
                }
                .into();
            }
        }
        on_progress(prog);
    });
    prog.phase = phase;
    drop(writer);

    let transfer = match transfer {
        Ok(result) if !result.complete => {
            let temp_recovery_path = cleanup_fileop_temp(
                dst,
                &temp_path,
                temp_removal_proof.as_ref(),
                tr(
                    "Die Dateiübertragung wurde abgebrochen",
                    "The file transfer was cancelled",
                ),
            )?;
            return Ok(FileCopyOutcome {
                complete: false,
                temp_recovery_path,
                target_copy_new_best_effort: false,
                target_replace_best_effort: false,
                creation_time_omitted: false,
                metadata_report: Default::default(),
                completion_error: None,
            });
        }
        Ok(result) => result,
        Err(error) => {
            return Err(fail_file_copy_before_commit(
                dst,
                &temp_path,
                temp_removal_proof.as_ref(),
                error,
                tr(
                    "Die Dateiübertragung scheiterte",
                    "The file transfer failed",
                ),
            ));
        }
    };

    let transferred_hash = transfer.hash;
    let transferred_bytes = transfer.bytes;
    let verify_content = dst.verify_copied_content();
    let mut creation_time_omitted = false;
    let mut metadata_report = Default::default();
    let prepare = (|| -> io::Result<()> {
        if !verify_content && transferred_bytes != source_entry.size {
            return Err(crate::real_mode::plan_drift(tr(
                "Die Quellgröße änderte sich während des Kopierens",
                "The source size changed during copying",
            )));
        }
        #[cfg(windows)]
        let stream_note = copy_new_streams(
            src,
            src_path,
            source_entry,
            dst,
            &temp_path,
            target_metadata.as_ref(),
            cancel,
        )?;
        metadata_report =
            apply_copy_metadata(source_metadata.as_ref(), target_metadata.as_ref(), cancel)?;
        #[cfg(windows)]
        if let Some(note) = stream_note {
            metadata_report.limitations.push(note.into());
        }
        let mode_write =
            dst.supports_mode_write_at(file_parent(&temp_path).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Tempdatei benötigt einen Elternordner",
                        "The temporary file requires a parent folder",
                    ),
                )
            })?)?;
        apply_copy_mtime(dst, &temp_path, source_mtime, &mut metadata_report)?;
        // mtime kann auf macOS eine jüngere Erstellungszeit mit absenken. Die
        // gebundene Quellzeit wird deshalb danach und vor chmod gesetzt.
        creation_time_omitted = apply_copy_creation_time(dst, &temp_path, source_created)?;
        dst.sync_file(&temp_path)?;
        if verify_content && hash_vfs_file(dst, &temp_path)? != transferred_hash {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Kopierprüfung der temporären Zieldatei ist fehlgeschlagen",
                    "Verification of the temporary destination file failed",
                ),
            ));
        }
        // Erst nach dem Sync schreibschützende/ausführbare Rechte setzen; danach wird
        // die fertige Temp-Datei ohne erneutes Öffnen atomar an ihren Zielnamen gehängt.
        if mode_write {
            if let Some(mode) = source_mode {
                dst.set_mode(&temp_path, mode)?;
            }
        }
        if dst.has_private_staging() {
            let actual = dst.stat(&temp_path)?;
            if (mode_write && source_mode.is_some_and(|mode| actual.mode != Some(mode)))
                || (dst.supports_mtime_write()
                    && source_mtime.is_some_and(|mtime| actual.mtime != Some(mtime.seconds)))
            {
                return Err(io::Error::other(tr(
                    "Temp-Metadaten stimmen im Readback nicht überein",
                    "Temporary file metadata does not match on readback",
                )));
            }
        }
        src.verify_transferred_source(src_path, &transferred_hash)?;
        if src.read_copy_mtime(src_path, source_entry)? != source_mtime {
            return Err(crate::real_mode::plan_drift(tr(
                "Änderungszeit der Quelle während des Kopierens verändert",
                "The source modification time changed during copying",
            )));
        }
        // Auch die zuletzt gesetzten Rechte müssen vor dem Rename bestätigt sein.
        // Sonst könnte ein Move die Quelle schon entfernen, obwohl am Ziel nur der
        // Dateiinhalt, nicht aber das gewählte Metadatenprofil dauerhaft ist.
        dst.sync_file(&temp_path)?;
        Ok(())
    })();
    if let Err(error) = prepare {
        if cancel.is_cancelled() && error_code(&error) == ErrorCode::Interrupted {
            let recovery = cleanup_fileop_temp(
                dst,
                &temp_path,
                temp_removal_proof.as_ref(),
                tr(
                    "Metadatenübertragung abgebrochen",
                    "Metadata transfer cancelled",
                ),
            )?;
            return Ok(cancelled_copy_outcome(recovery));
        }
        return Err(fail_file_copy_before_commit(
            dst,
            &temp_path,
            temp_removal_proof.as_ref(),
            error,
            tr(
                "Die Vorbereitung der Temp-Datei scheiterte",
                "Preparing the temporary file failed",
            ),
        ));
    }

    if cancel.is_cancelled() {
        let temp_recovery_path = cleanup_fileop_temp(
            dst,
            &temp_path,
            temp_removal_proof.as_ref(),
            tr(
                "Die Dateiübertragung wurde vor dem Commit abgebrochen",
                "The file transfer was cancelled before the commit",
            ),
        )?;
        return Ok(FileCopyOutcome {
            complete: false,
            temp_recovery_path,
            target_copy_new_best_effort: false,
            target_replace_best_effort: false,
            creation_time_omitted: false,
            metadata_report: Default::default(),
            completion_error: None,
        });
    }

    let commit = commit_temp_file_with_phase(
        TempFileCommitRequest {
            dst,
            temp_path: &temp_path,
            dst_path,
            sandbox,
            replace_existing,
            expected_replacement,
            expected_size: Some(transferred_bytes),
            expected_hash: verify_content.then(|| *transferred_hash.as_bytes()),
        },
        Some(cancel),
    );
    match commit {
        Ok(effect) => {
            let flags_result = finish_copy_flags(
                dst,
                source_metadata.as_ref(),
                target_metadata.as_ref(),
                dst_path,
            );
            let completion_error = match flags_result {
                Ok(report) => {
                    metadata_report.limitations.extend(report.limitations);
                    None
                }
                Err(error) => {
                    let failure = coded_error(
                        io::ErrorKind::Other,
                        ErrorCode::OutcomeUnclear,
                        if is_en() {
                            format!("The file contents were transferred to {}, but the final lock status could not be confirmed: {error}", dst_path.display())
                        } else {
                            format!("Dateiinhalt nach {} übertragen, aber der abschließende Sperrstatus konnte nicht bestätigt werden: {error}", dst_path.display())
                        },
                    );
                    Some(with_recovery_context(failure, &[&error], &[dst_path]))
                }
            };
            Ok(FileCopyOutcome {
                complete: true,
                temp_recovery_path: match &effect {
                    TargetCommitEffect::BackupRetained(path) => Some(path.clone()),
                    _ => None,
                },
                target_copy_new_best_effort: effect == TargetCommitEffect::CopyNewBestEffort,
                target_replace_best_effort: effect == TargetCommitEffect::ReplaceBestEffort,
                creation_time_omitted,
                metadata_report,
                completion_error,
            })
        }
        Err(TempCommitFailure::TempStillOwned(error)) => {
            // Nur diese Phase beweist, dass der Tempname noch den bei seiner Anlage
            // gebundenen Eintrag bezeichnet. Die bedingte Entfernung schützt ihn
            // trotzdem gegen einen Austausch unmittelbar vor dem Aufräumen.
            Err(fail_file_copy_before_commit(
                dst,
                &temp_path,
                temp_removal_proof.as_ref(),
                error,
                tr("Die Dateioperation scheiterte", "The file operation failed"),
            ))
        }
        Err(TempCommitFailure::TempMovedOrUnclear(error)) => {
            // Nach einem sichtbaren Rename ist der Tempname frei oder hält beim
            // Exchange sogar die Altdatei. Jeder Cleanup-Versuch würde dann den
            // eigentlichen Fehler verfälschen oder fremde Daten gefährden.
            Err(FileCopyFailure {
                error: if crate::error::recovery_paths(&error).is_empty() {
                    with_recovery_context(error, &[], &[&temp_path, dst_path])
                } else {
                    error
                },
                unclear_effect: None,
                temp_recovery_path: None,
            })
        }
        Err(TempCommitFailure::ParkedBackupCleanup(error, recovery_path)) => Err(FileCopyFailure {
            error,
            unclear_effect: None,
            temp_recovery_path: Some(recovery_path),
        }),
        Err(TempCommitFailure::BestEffortMovedOrUnclear(error, effect)) => Err(FileCopyFailure {
            error,
            unclear_effect: Some(effect),
            temp_recovery_path: None,
        }),
    }
}

#[cfg(test)]
#[path = "fileops_recovery_tests.rs"]
mod recovery_tests;

#[cfg(test)]
#[path = "fileops/tests.rs"]
mod tests;
