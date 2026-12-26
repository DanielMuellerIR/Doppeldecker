//! Erneute Konfliktentscheidung erhält die bereits erzeugte, versiegelte Quelle.
use super::*;
use crate::generated_source::{GeneratedSourceStore, ResolvedGeneratedSource};
use crate::i18n::{is_en, tr};

pub struct GeneratedUploadPreparation {
    pub entry: QueueEntry,
    pub source: ResolvedGeneratedSource,
}
pub struct PreparedRemoteEditUpload<'a> {
    queue: &'a OperationQueue,
    store: GeneratedSourceStore,
    staged: Option<StagedRemoteEditUpload>,
}

struct StagedRemoteEditUpload {
    reference: crate::generated_source::GeneratedSourceReference,
    copy: crate::remote_edit::WorkingCopy,
    operation: Option<QueueOperation>,
    workspace: PathBuf,
}

impl PreparedRemoteEditUpload<'_> {
    pub fn enqueue(
        mut self,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        cancel: &Cancel,
    ) -> io::Result<(QueueEntry, crate::remote_edit::WorkingCopy)> {
        match self.try_enqueue(profile_bindings, cancel) {
            Ok(result) => Ok(result),
            Err(error) => {
                if let Some((workspace, cleanup)) = self.discard_inner() {
                    return Err(rollback_unqueued_source(error, cleanup, &workspace));
                }
                Err(error)
            }
        }
    }

    /// Schreibt den Queue-Eintrag, ohne im Fehlerfall Dateidaten zu bereinigen.
    /// Der Aufrufer verwirft den Zwischenstand nach Freigabe seiner Queue-Sperre.
    pub fn try_enqueue(
        &mut self,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        cancel: &Cancel,
    ) -> io::Result<(QueueEntry, crate::remote_edit::WorkingCopy)> {
        if cancel.is_cancelled() {
            return Err(crate::coded_error(
                io::ErrorKind::Interrupted,
                crate::ErrorCode::Interrupted,
                tr(
                    "Rückupload abgebrochen",
                    "Upload back to the original location was cancelled",
                ),
            ));
        }
        let already_submitted = || {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Rückupload wurde bereits eingereicht",
                    "Upload back to the original location has already been submitted",
                ),
            )
        };
        let staged = self.staged.as_mut().ok_or_else(already_submitted)?;
        let operation = staged.operation.take().ok_or_else(already_submitted)?;
        let result = self.queue.enqueue_bound_generated_upload(
            staged.reference.clone(),
            operation,
            profile_bindings,
        );
        match result {
            Ok(entry) => Ok((
                entry,
                self.staged.take().expect("gebundener Rückupload").copy,
            )),
            Err(error) if crate::error_code(&error) == crate::ErrorCode::OutcomeUnclear => {
                //DM 2026-12-07: Nach einem unklaren Journalcommit kann die Queue
                // auf die Quelle verweisen. Dann bleibt sie bewusst für Recovery.
                let staged = self.staged.take().expect("gebundener Rückupload");
                Err(crate::error::with_recovery_paths(
                    error,
                    &[staged.workspace.to_string_lossy().into_owned()],
                ))
            }
            Err(error) => Err(error),
        }
    }

    /// Bereinigt nur einen Zwischenstand ohne bestätigten Queue-Eintrag.
    pub fn discard(mut self) -> io::Result<()> {
        self.discard_with_context()
    }

    fn discard_inner(&mut self) -> Option<(PathBuf, io::Result<()>)> {
        self.staged.take().map(|staged| {
            let cleanup = self.store.remove_source(&staged.reference);
            (staged.workspace, cleanup)
        })
    }

    fn discard_with_context(&mut self) -> io::Result<()> {
        match self.discard_inner() {
            Some((workspace, Err(error))) if crate::error::recovery_paths(&error).is_empty() => {
                Err(crate::error::with_recovery_paths(
                    error,
                    &[workspace.to_string_lossy().into_owned()],
                ))
            }
            Some((_, cleanup)) => cleanup,
            None => Ok(()),
        }
    }
}

impl Drop for PreparedRemoteEditUpload<'_> {
    fn drop(&mut self) {
        if let Err(error) = self.discard_with_context() {
            if is_en() {
                eprintln!("Staged data for the return upload was kept: {error}");
            } else {
                eprintln!("Rückupload-Zwischenstand bleibt erhalten: {error}");
            }
        }
    }
}

fn rollback_unqueued_source(error: io::Error, cleanup: io::Result<()>, path: &Path) -> io::Error {
    match cleanup {
        Ok(()) => error,
        Err(cleanup) => {
            let recovery = crate::error::recovery_paths(&cleanup);
            let path = recovery.first().map(Path::new).unwrap_or(path);
            crate::error::with_recovery_path(error, path, &cleanup)
        }
    }
}

pub(super) fn remote_edit_conflict() -> io::Error {
    crate::real_mode::plan_drift(tr(
        "Original beim Rückupload verändert. Auftrag verwerfen und das aktuelle Original neu prüfen.",
        "The original changed during upload. Discard this operation and check the current original again.",
    ))
}

impl OperationQueue {
    /// Übernimmt die genaue Editorfassung zur Vorbereitung. Die
    /// ursprüngliche Arbeitsdatei gehört weiterhin der externen Anwendung.
    pub fn prepare_remote_edit_upload(
        &self,
        source: &Path,
        name: &str,
        mode: u32,
        cancel: &Cancel,
        operation: impl FnOnce(&Path) -> QueueOperation,
    ) -> io::Result<PreparedRemoteEditUpload<'_>> {
        crate::remote_edit::validate_copy_name(name, cancel)?;
        let store = GeneratedSourceStore::for_queue(self)?;
        let work = store.begin()?;
        let copy = work
            .stage_remote_edit(source, name, mode, cancel)
            .map_err(|error| {
                rollback_unqueued_source(
                    error,
                    store.remove_empty_workspace(&work.reference()),
                    work.workspace_path(),
                )
            })?;
        let reference = work
            .seal_remote_edit(&copy, name, cancel)
            .map_err(|error| {
                rollback_unqueued_source(
                    error,
                    work.remove_unsealed_remote_edit(&copy),
                    work.workspace_path(),
                )
            })?;
        let operation = self
            .bind_generated_upload_operation(&reference, operation(&copy.path), cancel)
            .map_err(|error| {
                rollback_unqueued_source(
                    error,
                    store.remove_source(&reference),
                    work.workspace_path(),
                )
            })?;
        Ok(PreparedRemoteEditUpload {
            queue: self,
            store,
            staged: Some(StagedRemoteEditUpload {
                reference,
                copy,
                operation: Some(operation),
                workspace: work.workspace_path().to_path_buf(),
            }),
        })
    }

    /// Übergibt genau den versiegelten Ergebnisbaum an den normalen Uploadweg.
    /// Referenz und Dateiabsicht erreichen gemeinsam ihren ersten Journalcommit.
    pub fn enqueue_generated_upload(
        &self,
        reference: crate::generated_source::GeneratedSourceReference,
        target: BidirectionalQueueEndpoint,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        cancel: &Cancel,
    ) -> io::Result<QueueEntry> {
        target.validate()?;
        validate_profile_bindings(&profile_bindings)?;
        if matches!(target, BidirectionalQueueEndpoint::Local { .. }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Die erzeugte Uploadquelle benötigt ein entferntes Ziel",
                    "The generated upload source requires a remote target",
                ),
            ));
        }
        let operation = self.generated_upload_operation(&reference, target, cancel)?;
        self.enqueue_bound_generated_upload(reference, operation, profile_bindings)
    }

    fn generated_upload_operation(
        &self,
        reference: &crate::generated_source::GeneratedSourceReference,
        target: BidirectionalQueueEndpoint,
        cancel: &Cancel,
    ) -> io::Result<QueueOperation> {
        let store = crate::generated_source::GeneratedSourceStore::for_queue(self)?;
        let source = store.resolve(reference, cancel)?;
        let source_vfs = source.read_vfs(cancel)?;
        let root = crate::fileops::path_to_utf8(source.path())?;
        let items = source
            .items()
            .iter()
            .map(|path| crate::fileops::path_to_utf8(path))
            .collect::<io::Result<Vec<_>>>()?;
        let destination = target.root().to_string();
        Ok(QueueOperation::ProviderFile {
            kind: FileQueueKind::Copy,
            source: Box::new(BidirectionalQueueEndpoint::Local { root }),
            target: Box::new(target),
            items,
            destination,
            overwrite: false,
            expected_conflicts: Vec::new(),
            source_tree_expected: source_vfs.interactive_source_tree()?.map(Box::new),
            expected_conflict_proofs: Vec::new(),
            keep_both_targets: Vec::new(),
            best_effort_commit_expected: None,
            local_copy_new_best_effort_expected: None,
            copy_new_best_effort_expected: Some(true),
            replace_best_effort_expected: Some(false),
            remove_source_best_effort_expected: None,
        })
    }

    pub(super) fn transition_archive_upload(
        &self,
        previous: &QueueEntry,
        reference: crate::generated_source::GeneratedSourceReference,
        cancel: &Cancel,
    ) -> io::Result<QueueEntry> {
        self.transition_archive_upload_using(previous, reference, cancel, |path, snapshot| {
            write_snapshot_bound(
                &self._process_lock.root,
                path,
                snapshot,
                AtomicWriteMode::Replace,
            )
        })
    }

    pub(super) fn transition_archive_upload_using(
        &self,
        previous: &QueueEntry,
        reference: crate::generated_source::GeneratedSourceReference,
        cancel: &Cancel,
        write: impl FnOnce(&Path, &QueueSnapshot) -> io::Result<()>,
    ) -> io::Result<QueueEntry> {
        let QueueOperation::ArchiveUpload { target, .. } = &previous.operation else {
            return Err(invalid_transition(previous.state));
        };
        let operation = self.generated_upload_operation(&reference, *target.clone(), cancel)?;
        self.transact_using(
            |journal| {
                let entry = find_mut(journal, &previous.operation_id)?;
                require_state(entry, QueueState::Running)?;
                if entry.operation != previous.operation {
                    return Err(crate::real_mode::plan_drift(tr(
                        "Archivauftrag änderte sich während der Erzeugung",
                        "Archive operation changed while generating the archive",
                    )));
                }
                entry.operation = operation;
                entry.generated_source = Some(reference);
                entry.state = QueueState::Validating;
                entry.progress = Progress::default();
                entry.attention = None;
                entry.error = None;
                entry.error_code = None;
                entry.temp_recovery_paths.clear();
                validate_generated_entry(entry, self._process_lock.root.path())?;
                Ok(entry.clone())
            },
            write,
        )
    }

    /// Verwendet die normalen Zielkonfliktbelege und Aliasziele einer vorbereiteten
    /// Dateiaktion. Ausschließlich die Ergebnisquelle kommt aus dem versiegelten Lauf.
    pub fn enqueue_generated_upload_operation(
        &self,
        reference: crate::generated_source::GeneratedSourceReference,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        cancel: &Cancel,
    ) -> io::Result<QueueEntry> {
        validate_profile_bindings(&profile_bindings)?;
        let operation = self.bind_generated_upload_operation(&reference, operation, cancel)?;
        self.enqueue_bound_generated_upload(reference, operation, profile_bindings)
    }

    fn bind_generated_upload_operation(
        &self,
        reference: &crate::generated_source::GeneratedSourceReference,
        mut operation: QueueOperation,
        cancel: &Cancel,
    ) -> io::Result<QueueOperation> {
        validate_enqueue_operation(&operation)?;
        let (_held, vfs) = resolve_generated_operation_source(self, reference, &operation, cancel)?;
        let QueueOperation::ProviderFile {
            source_tree_expected,
            ..
        } = &mut operation
        else {
            unreachable!()
        };
        *source_tree_expected = vfs.interactive_source_tree()?.map(Box::new);
        Ok(operation)
    }

    fn enqueue_bound_generated_upload(
        &self,
        reference: crate::generated_source::GeneratedSourceReference,
        operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
    ) -> io::Result<QueueEntry> {
        self.enqueue_reconciled_source_using(
            operation,
            profile_bindings,
            Some(reference),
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

    /// Nur dauerhafter Erfolg gibt Ergebnisdaten automatisch frei. Bei Abbruch,
    /// Fehler oder Konflikt bleiben die gesicherten Bytes bis zur Bereinigung erhalten.
    pub(super) fn cleanup_completed_generated_source(&self, operation_id: &str) -> bool {
        let Some(entry) = self.snapshot().entries.into_iter().find(|entry| {
            entry.operation_id == operation_id && entry.state == QueueState::Completed
        }) else {
            return false;
        };
        let Some(reference) = &entry.generated_source else {
            return false;
        };
        let store = GeneratedSourceStore::for_queue(self);
        let Ok(content) = reference.path_in(self._process_lock.root.path()) else {
            return false;
        };
        let mut related = vec![content.clone(), content.parent().unwrap().to_path_buf()];
        if let Ok(store) = &store {
            if let Ok(claim) = store.cleanup_path(&reference.workspace_reference()) {
                related.push(claim);
            }
        }
        let result = store.and_then(|store| store.remove_source(reference));
        let mut recovery = result
            .as_ref()
            .err()
            .map(crate::error::recovery_paths)
            .unwrap_or_default();
        if result.is_err() && recovery.is_empty() {
            recovery.push(content.to_string_lossy().into_owned());
        }
        let related: Vec<_> = related
            .iter()
            .map(|path| path.to_string_lossy().into_owned())
            .collect();
        let mut desired: Vec<_> = entry
            .temp_recovery_paths
            .iter()
            .filter(|path| !related.contains(path))
            .cloned()
            .collect();
        for path in recovery {
            if !desired.contains(&path) {
                desired.push(path);
            }
        }
        if desired == entry.temp_recovery_paths {
            return result.is_ok();
        }
        // Nur die Pfade dieser Quelle abgleichen; fremde Prüfpfade bleiben erhalten.
        self.update(operation_id, |entry| {
            entry
                .temp_recovery_paths
                .retain(|path| !related.contains(path));
            for path in &desired {
                if !entry.temp_recovery_paths.contains(path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
            }
            Ok(())
        })
        .is_ok()
            && result.is_ok()
    }

    pub(super) fn cleanup_removed_generated_source(&self, entry: &QueueEntry) -> io::Result<()> {
        let reference = entry
            .generated_source
            .as_ref()
            .map(|source| source.workspace_reference())
            .or_else(|| match &entry.operation {
                QueueOperation::ArchiveUpload { workspace, .. } => Some(workspace.clone()),
                _ => None,
            });
        let Some(reference) = reference else {
            return Ok(());
        };
        let store = GeneratedSourceStore::for_queue(self)?;
        let result = if let Some(source) = &entry.generated_source {
            store.remove_source(source)
        } else {
            store.remove_empty_workspace(&reference)
        };
        result.map_err(|error| {
            let mut paths = crate::error::recovery_paths(&error);
            if paths.is_empty() {
                paths.push(reference.path_in(self._process_lock.root.path())
                    .unwrap_or_default().to_string_lossy().into_owned());
            }
            crate::error::with_recovery_paths(
                io::Error::new(
                    error.kind(),
                    if is_en() { format!("Operation was not removed; local staged data was kept for inspection: {error}") } else { format!("Auftrag nicht entfernt; lokaler Zwischenstand zur Prüfung erhalten: {error}") },
                ),
                &paths,
            )
        })
    }

    pub(super) fn recover_generated_cleanup(&self) -> io::Result<()> {
        let entries = self.snapshot().entries;
        for entry in entries {
            let reference = entry
                .generated_source
                .as_ref()
                .map(|source| source.workspace_reference())
                .or_else(|| match &entry.operation {
                    QueueOperation::ArchiveUpload { workspace, .. } => Some(workspace.clone()),
                    _ => None,
                });
            let Some(reference) = reference else {
                continue;
            };
            let store = GeneratedSourceStore::for_queue(self)?;
            let Some(path) = store.cleanup_recovery_path(&reference)? else {
                continue;
            };
            let path = path.to_string_lossy().into_owned();
            self.update(&entry.operation_id, |entry| {
                let content = reference.path_in(self._process_lock.root.path())?;
                let workspace = content.parent().unwrap();
                entry.temp_recovery_paths.retain(|item| Path::new(item) != content && Path::new(item) != workspace);
                if !entry.temp_recovery_paths.contains(&path) {
                    entry.temp_recovery_paths.push(path.clone());
                }
                if !matches!(entry.state, QueueState::Completed | QueueState::Cancelled) {
                    entry.state = QueueState::Failed;
                    entry.attention = None;
                    entry.error_code = Some(crate::ErrorCode::OutcomeUnclear);
                    entry.error = Some(tr("Unterbrochene Bereinigung; privaten Rest manuell prüfen, kein erneuter Upload", "Cleanup was interrupted. Inspect the remaining private files manually before any further upload.").into());
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn require_archive_resume(
        reference: &crate::generated_source::GeneratedSourceReference,
    ) -> io::Result<()> {
        if reference.kind == crate::generated_source::GeneratedSourceKind::RemoteEdit {
            return Err(remote_edit_conflict());
        }
        Ok(())
    }

    pub fn prepare_generated_upload(
        &self,
        operation_id: &str,
        cancel: &Cancel,
    ) -> io::Result<GeneratedUploadPreparation> {
        let entry = self
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == operation_id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    tr(
                        "Archivupload gehört nicht zu dieser Fensterqueue",
                        "Archive upload belongs to a different window queue",
                    ),
                )
            })?;
        require_state(&entry, QueueState::AwaitingConfirmation)?;
        if !matches!(
            entry.attention,
            Some(QueueAttention::ConflictsChanged { .. })
        ) {
            return Err(crate::real_mode::plan_drift(tr(
                "Keine offene Konfliktentscheidung für diesen Archivupload",
                "No pending conflict decision for this archive upload",
            )));
        }
        let reference = entry.generated_source.as_ref().ok_or_else(|| {
            crate::real_mode::plan_drift(tr(
                "Keine erzeugte Archivquelle",
                "No generated archive source",
            ))
        })?;
        Self::require_archive_resume(reference)?;
        let (source, _) =
            resolve_generated_operation_source(self, reference, &entry.operation, cancel)?;
        Ok(GeneratedUploadPreparation { entry, source })
    }

    pub fn resume_generated_upload(
        &self,
        previous: &QueueEntry,
        mut operation: QueueOperation,
        profile_bindings: Vec<crate::RemoteProfileBinding>,
        cancel: &Cancel,
    ) -> io::Result<QueueEntry> {
        require_state(previous, QueueState::AwaitingConfirmation)?;
        if !matches!(
            previous.attention,
            Some(QueueAttention::ConflictsChanged { .. })
        ) {
            return Err(crate::real_mode::plan_drift(tr(
                "Archivupload wartet nicht auf Zielkonflikte",
                "Archive upload is not waiting on target conflicts",
            )));
        }
        let reference = previous.generated_source.as_ref().ok_or_else(|| {
            crate::real_mode::plan_drift(tr("Ergebnisbeleg fehlt", "Result proof is missing"))
        })?;
        Self::require_archive_resume(reference)?;
        validate_enqueue_operation(&operation)?;
        validate_profile_bindings(&profile_bindings)?;
        if profile_bindings != previous.profile_bindings {
            return Err(crate::real_mode::plan_drift(tr(
                "Archivupload darf nicht auf ein anderes Profil wechseln",
                "Archive upload cannot switch to a different profile",
            )));
        }
        let (
            QueueOperation::ProviderFile {
                target: old_target,
                destination: old_destination,
                ..
            },
            QueueOperation::ProviderFile {
                target,
                destination,
                ..
            },
        ) = (&previous.operation, &operation)
        else {
            return Err(crate::real_mode::plan_drift(tr(
                "Keine gewöhnliche Uploadabsicht",
                "No ordinary upload intent",
            )));
        };
        if target != old_target || destination != old_destination {
            return Err(crate::real_mode::plan_drift(tr(
                "Archivupload darf nicht auf ein anderes Ziel wechseln",
                "Archive upload cannot switch to a different target",
            )));
        }
        let (_held, source_vfs) =
            resolve_generated_operation_source(self, reference, &operation, cancel)?;
        if let QueueOperation::ProviderFile {
            source_tree_expected,
            ..
        } = &mut operation
        {
            *source_tree_expected = source_vfs.interactive_source_tree()?.map(Box::new);
        }
        self.transact(|journal| {
            let entry = find_mut(journal, &previous.operation_id)?;
            require_state(entry, QueueState::AwaitingConfirmation)?;
            if entry.operation != previous.operation
                || entry.attention != previous.attention
                || entry.generated_source != previous.generated_source
                || entry.profile_bindings != previous.profile_bindings
            {
                return Err(crate::real_mode::plan_drift(tr(
                    "Archivupload änderte sich während der Konfliktentscheidung",
                    "Archive upload changed during conflict resolution",
                )));
            }
            entry.operation = operation;
            entry.profile_bindings = profile_bindings;
            entry.state = QueueState::Pending;
            entry.attention = None;
            entry.error = None;
            entry.error_code = None;
            entry.progress = Progress::default();
            validate_generated_entry(entry, self._process_lock.root.path())?;
            Ok(entry.clone())
        })
    }

    /// Zeigt nur einen bekannten privaten Arbeitsordner. Ein beschädigter Inhalt
    /// muss für diese Navigation nicht als ausführbare Uploadquelle gelten.
    pub fn generated_source_path(&self, operation_id: &str) -> io::Result<PathBuf> {
        let entry = self
            .snapshot()
            .entries
            .into_iter()
            .find(|entry| entry.operation_id == operation_id)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::NotFound,
                    tr("Auftrag mit erzeugter Uploadquelle gehört nicht zu dieser Fensterqueue", "Operation with a generated upload source belongs to a different window queue"),
                )
            })?;
        validate_generated_entry(&entry, self._process_lock.root.path())?;
        let reference = if let Some(reference) = &entry.generated_source {
            reference.workspace_reference()
        } else if let QueueOperation::ArchiveUpload { workspace, .. } = &entry.operation {
            workspace.clone()
        } else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr("Kein erzeugter Zwischenstand", "No generated staging data"),
            ));
        };
        let store = GeneratedSourceStore::for_queue(self)?;
        if let Some(path) = store.cleanup_recovery_path(&reference)? {
            return Ok(path);
        }
        let workspace = store.open_workspace(&reference)?;
        Ok(workspace.path().to_path_buf())
    }
}
