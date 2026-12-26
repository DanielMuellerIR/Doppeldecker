//! Validierung von Queue-Absichten, Journalzuständen und gebundenen Pfaden.

use super::*;
use crate::i18n::{is_en, tr};

fn validate_conflict_proofs(
    destination: &Path,
    expected_conflicts: &[String],
    proofs: &[FileConflictProof],
) -> io::Result<()> {
    // Leere Belege sind ausschließlich für migrierte Alteinträge zulässig. Der
    // Executor vergleicht sie mit frisch aufgenommenen Belegen und pausiert vor
    // jeder Mutation, falls tatsächlich Konflikte vorhanden sind.
    if proofs.is_empty() {
        return Ok(());
    }
    let mut conflicts = expected_conflicts.to_vec();
    conflicts.sort();
    conflicts.dedup();
    let mut proof_paths: Vec<_> = proofs.iter().map(|proof| proof.path.clone()).collect();
    proof_paths.sort();
    proof_paths.dedup();
    if proof_paths != conflicts
        || proofs.iter().any(|proof| {
            let path = Path::new(&proof.path);
            !crate::path::is_local_or_remote_absolute(path)
                || !path.starts_with(destination)
                || path == destination
                || proof.raw_name.is_empty()
                || (proof.is_file && !proof.is_symlink && proof.content_hash.is_none())
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Konfliktbelege passen nicht exakt zu den bestätigten Zielpfaden",
                "Conflict evidence does not exactly match the confirmed destination paths",
            ),
        ));
    }
    Ok(())
}

pub(super) fn has_legacy_unbound_webdav_delete(entry: &QueueEntry) -> bool {
    let QueueOperation::ProviderDelete {
        endpoint,
        expected_plan,
        ..
    } = &entry.operation
    else {
        return false;
    };
    if !matches!(endpoint.as_ref(), BidirectionalQueueEndpoint::WebDav { .. }) {
        return false;
    }
    let crate::RootIdentity::WebDav(identity) = &expected_plan.root_identity else {
        return false;
    };
    identity.root_etag == LEGACY_UNBOUND_WEBDAV_ETAG
}

pub(super) fn has_prior_execution_evidence(entry: &QueueEntry) -> bool {
    entry.attempts != 0
        || entry.progress != Progress::default()
        || !entry.temp_recovery_paths.is_empty()
        || !entry.retained_backup_paths.is_empty()
        || entry.recovery_available
        || entry.bidirectional_completion_recovery.is_some()
}

/// In welchem Zustand die Migration einen WebDAV-Löschaltstand hinterlassen hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LegacyUnboundWebDavDelete {
    /// Sicher vor der ersten Mutation gestoppt; er wird nur verworfen und neu geplant.
    SafeReplan,
    /// Beim letzten Prozess nicht mehr sicher mutationsfrei; verlangt manuelle Prüfung.
    PossiblePartialEffect,
    /// Terminale Datenwirkung samt Bilanz; sie bleibt unverändert erhalten.
    PreservedTerminal,
}

/// Ordnet einen migrierten WebDAV-Löschaltstand ausschließlich über Zustand,
/// Fortschritt und den maschinenlesbaren `ErrorCode` ein.
///
/// Bewusst **nicht** über den deutschen Fehlertext: Dieselbe Einordnung entscheidet
/// über `is_valid_legacy_unbound_webdav_delete` und damit darüber, ob
/// `open_with_process_lock` das gesamte Journal annimmt. Eine bloße Umformulierung
/// der Prosakonstante hätte den Vergleich verfehlt, `WebDavRootIdentity::validate`
/// hätte den Sentinel abgelehnt und das Öffnen wäre für jedes Fenster und die CLI
/// mit `InvalidData` gescheitert — samt aller übrigen Einträge.
pub(super) fn classify_legacy_unbound_webdav_delete(
    entry: &QueueEntry,
) -> Option<LegacyUnboundWebDavDelete> {
    if !has_legacy_unbound_webdav_delete(entry) {
        return None;
    }
    match entry.state {
        QueueState::Failed
            if !has_prior_execution_evidence(entry)
                && entry.error_code == Some(crate::ErrorCode::PlanDrift) =>
        {
            Some(LegacyUnboundWebDavDelete::SafeReplan)
        }
        QueueState::Interrupted
            if entry.progress.phase == "recovery"
                && entry.progress.current.is_empty()
                && entry.error_code == Some(crate::ErrorCode::OutcomeUnclear) =>
        {
            Some(LegacyUnboundWebDavDelete::PossiblePartialEffect)
        }
        QueueState::Completed | QueueState::Cancelled => {
            Some(LegacyUnboundWebDavDelete::PreservedTerminal)
        }
        _ => None,
    }
}

pub(super) fn is_valid_legacy_unbound_webdav_delete(entry: &QueueEntry) -> bool {
    classify_legacy_unbound_webdav_delete(entry).is_some()
        && entry.attention.is_none()
        && !entry.recovery_available
        && entry.bidirectional_completion_recovery.is_none()
}

pub(super) fn validate_generated_entry(entry: &QueueEntry, config: &Path) -> io::Result<()> {
    if let QueueOperation::ArchiveUpload {
        generation,
        workspace,
        ..
    } = &entry.operation
    {
        if generation.target_dir() != workspace.path_in(config)? || entry.generated_source.is_some()
        {
            return Err(crate::real_mode::plan_drift(tr(
                "Archivphase besitzt keinen passenden privaten Zwischenstand",
                "The archive stage has no matching private intermediate state",
            )));
        }
    }
    if let QueueOperation::ProviderFile { source, .. } = &entry.operation {
        if matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
            && crate::generated_source::is_store_path(config, Path::new(source.root()))
            && entry.generated_source.is_none()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Interne Ergebnisquelle besitzt keine versiegelte Referenz",
                    "The generated source has no sealed reference",
                ),
            ));
        }
    }
    let Some(reference) = &entry.generated_source else {
        return Ok(());
    };
    validate_generated_operation(&entry.operation, reference, config)
}

fn validate_generated_operation(
    operation: &QueueOperation,
    reference: &crate::generated_source::GeneratedSourceReference,
    config: &Path,
) -> io::Result<()> {
    reference.validate()?;
    if let QueueOperation::ProviderFile { source, .. } = operation {
        if Path::new(source.root()) != reference.path_in(config)? {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Ergebnisquelle und Queueordner unterscheiden sich",
                    "The generated source directory and the queue directory differ",
                ),
            ));
        }
    }
    if !matches!(operation, QueueOperation::ProviderFile {
        kind:FileQueueKind::Copy,source,target,.. }
        if matches!(source.as_ref(),BidirectionalQueueEndpoint::Local {..})
        && !matches!(target.as_ref(),BidirectionalQueueEndpoint::Local {..}))
    {
        return Err(io::Error::new(io::ErrorKind::InvalidData,
            tr("Erzeugte Quelle darf ausschließlich einen lokalen Copy zu einem entfernten Ziel binden", "A generated source may only bind a local copy to a remote destination")));
    }
    Ok(())
}

pub(super) fn resolve_generated_operation_source(
    queue: &OperationQueue,
    reference: &crate::generated_source::GeneratedSourceReference,
    operation: &QueueOperation,
    cancel: &Cancel,
) -> io::Result<(
    crate::generated_source::ResolvedGeneratedSource,
    Arc<LocalVfs>,
)> {
    validate_generated_operation(operation, reference, queue._process_lock.root.path())?;
    let QueueOperation::ProviderFile { items, .. } = operation else {
        unreachable!()
    };
    let store = crate::generated_source::GeneratedSourceStore::for_queue(queue)?;
    let resolved = store.resolve(reference, cancel)?;
    let mut expected_items = resolved.items();
    expected_items.sort();
    let mut actual_items: Vec<_> = items.iter().map(PathBuf::from).collect();
    actual_items.sort();
    if expected_items != actual_items {
        return Err(crate::real_mode::plan_drift(tr(
            "Die erzeugte Auswahl darf nicht nachträglich verändert werden",
            "The generated selection cannot be changed afterwards",
        )));
    }
    let vfs = Arc::new(resolved.read_vfs(cancel)?);
    Ok((resolved, vfs))
}

pub(super) fn validate_persisted_entry_state(entry: &QueueEntry, config: &Path) -> io::Result<()> {
    validate_resumable_copy_profiles(&entry.operation, &entry.profile_bindings)?;
    validate_generated_entry(entry, config)?;
    if let QueueOperation::RenameCycleRecovery { record } = &entry.operation {
        let valid_state = if record.finished {
            entry.state == QueueState::Completed && entry.error_code.is_none()
        } else {
            matches!(entry.state, QueueState::Interrupted | QueueState::Cancelled)
                && entry.error_code == Some(crate::ErrorCode::OutcomeUnclear)
        };
        if !valid_state
            || entry.operation_id != record.id
            || !entry.profile_bindings.is_empty()
            || entry.attention.is_some()
            || entry.recovery_available
            || entry.bidirectional_completion_recovery.is_some()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Namenstausch-Recovery darf kein ausführbarer Queueauftrag werden",
                    "Rename swap recovery cannot become an executable queue operation",
                ),
            ));
        }
    }
    if matches!(entry.operation, QueueOperation::FtpsRecovery { .. })
        && (!matches!(entry.state, QueueState::Interrupted | QueueState::Cancelled)
            || entry.error_code != Some(crate::ErrorCode::OutcomeUnclear)
            || entry.attention.is_some()
            || entry.recovery_available
            || entry.bidirectional_completion_recovery.is_some()
            || !entry.profile_bindings.is_empty())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "FTPS-Recovery darf keine ausführbare Operation werden",
                "FTPS recovery cannot become an executable operation",
            ),
        ));
    }

    let awaits_confirmation = entry.state == QueueState::AwaitingConfirmation;
    if awaits_confirmation != entry.attention.is_some() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Bestätigungszustand und Bestätigungsdaten passen nicht zusammen",
                "The confirmation state and confirmation data do not match",
            ),
        ));
    }
    if let Some(attention) = &entry.attention {
        if attention_reason(attention).trim().is_empty()
            || attention_confirmation(attention).trim().is_empty()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                tr(
                    "Bestätigungsdaten enthalten keinen Grund oder keine Phrase",
                    "The confirmation data lacks a reason or a phrase",
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_persisted_entry_operation(entry: &QueueEntry) -> io::Result<()> {
    validate_operation(&entry.operation)?;
    if is_valid_legacy_unbound_webdav_delete(entry) {
        return Ok(());
    }
    validate_webdav_delete_identity(&entry.operation)
}

fn validate_webdav_delete_identity(operation: &QueueOperation) -> io::Result<()> {
    let QueueOperation::ProviderDelete { expected_plan, .. } = operation else {
        return Ok(());
    };
    let crate::RootIdentity::WebDav(identity) = &expected_plan.root_identity else {
        return Ok(());
    };
    identity.validate()
}

pub(super) fn validate_enqueue_operation(operation: &QueueOperation) -> io::Result<()> {
    if matches!(
        operation,
        QueueOperation::FtpsRecovery { .. } | QueueOperation::RenameCycleRecovery { .. }
    ) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            tr(
                "Ein Recovery-Eintrag kann nur aus einem dauerhaften Intent entstehen",
                "A recovery entry can only be created from a persisted intent",
            ),
        ));
    }
    if matches!(
        operation,
        QueueOperation::ResumableCopy {
            checkpoint: Some(_),
            ..
        }
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Neuer Auftrag darf keinen alten Teilkopiebeleg übernehmen",
                "A new operation cannot reuse evidence from an earlier partial copy",
            ),
        ));
    }
    validate_operation(operation)?;
    validate_webdav_delete_identity(operation)
}

fn validate_archive_extract(
    request: &crate::archive_extract::ArchiveExtractRequest,
    expected: &crate::archive_extract::ArchiveExtractBinding,
) -> io::Result<()> {
    request.validate()?;
    if expected.digest == [0; 32]
        || expected.preview.selection != request.selection
        || expected.preview.format != request.format
        || expected.preview.source_root != request.source_root
        || expected.preview.source_path != request.source_path
        || expected.preview.snapshot != request.snapshot
        || expected.preview.target_dir != request.target_dir
        || (!expected.preview.catalog_complete && !request.options.allow_partial)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Entpackabsicht und bestätigter Umfang passen nicht zusammen",
                "The extraction request and the confirmed scope do not match",
            ),
        ));
    }
    Ok(())
}

fn validate_archive_pack(
    request: &crate::archive_pack::ArchivePackRequest,
    expected: &crate::archive_pack::ArchivePackBinding,
) -> io::Result<()> {
    request.validate()?;
    if expected.digest == [0; 32]
        || expected.preview.source_root != request.source_root
        || expected.preview.target != request.target_dir.join(&request.target_name)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "ZIP-Queueabsicht und bestätigte Wirkung passen nicht zusammen",
                "The queued ZIP request and the confirmed effects do not match",
            ),
        ));
    }
    Ok(())
}

fn validate_remote_sync_roots(local_root: &str, remote_root: &str, label: &str) -> io::Result<()> {
    if local_root.trim().is_empty()
        || remote_root.trim().is_empty()
        || !crate::path::is_remote_absolute(Path::new(remote_root))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("The {label} queue entry requires valid local and remote roots")
            } else {
                format!("{label}-Queue-Eintrag braucht gültige lokale und entfernte Roots")
            },
        ));
    }
    Ok(())
}

pub(super) fn validate_operation(operation: &QueueOperation) -> io::Result<()> {
    if matches!(operation,QueueOperation::BidirectionalForward {expected_unresolved_digest,expected_preview_digest,..} if *expected_unresolved_digest==[0;32] || *expected_preview_digest==[0;32])
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Forwardqueue benötigt vollständige Vorschau- und Konfliktdigests",
                "The forward queue requires complete preview and conflict digests",
            ),
        ));
    }
    match operation {
        QueueOperation::ResumableCopy { plan, checkpoint } => plan.validate(checkpoint.as_deref()),
        QueueOperation::ArchiveUpload {
            generation,
            workspace,
            target,
        } => {
            workspace.validate()?;
            target.validate()?;
            if matches!(target.as_ref(), BidirectionalQueueEndpoint::Local { .. }) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Archivupload benötigt ein entferntes Ziel",
                        "Archive upload requires a remote destination",
                    ),
                ));
            }
            match generation.as_ref() {
                crate::archive_upload::ArchiveGeneration::Pack { request, expected } => {
                    validate_archive_pack(request, expected)
                }
                crate::archive_upload::ArchiveGeneration::Extract { request, expected } => {
                    validate_archive_extract(request, expected)
                }
            }
        }
        QueueOperation::RenameCycleRecovery { record } => record.validate(),
        QueueOperation::ArchiveExtract { request, expected } => {
            validate_archive_extract(request, expected)
        }
        QueueOperation::ArchivePack { request, expected } => {
            validate_archive_pack(request, expected)
        }
        QueueOperation::FtpsRecovery {
            identity,
            account_digest,
        } => {
            identity.validate()?;
            validate_normalized_absolute_path(
                &identity.virtual_root,
                tr("FTPS-Recoveryroot", "FTPS recovery root"),
            )?;
            if account_digest == &[0; 32] || account_digest == blake3::hash(&[]).as_bytes() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    tr(
                        "FTPS-Recovery fehlt die Kontobindung",
                        "FTPS recovery lacks an account binding",
                    ),
                ));
            }
            Ok(())
        }
        QueueOperation::File {
            items,
            destination,
            overwrite,
            expected_conflicts,
            expected_conflict_proofs,
            keep_both_targets,
            local_replace_best_effort_expected,
            ..
        } => {
            if items.is_empty() || destination.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Dateioperation braucht Quellen und Zielordner",
                        "The file operation requires source items and a destination folder",
                    ),
                ));
            }
            if local_replace_best_effort_expected == &Some(true)
                && (!overwrite || expected_conflicts.is_empty())
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Lokale Best-Effort-Ersetzung ist ohne bestätigten Zielkonflikt unzulässig",
                        "Local best-effort replacement requires a confirmed destination conflict",
                    ),
                ));
            }
            let item_paths = items.iter().map(PathBuf::from).collect::<Vec<_>>();
            crate::fileops::validate_file_operation_paths(&item_paths, Path::new(destination))?;
            if !keep_both_targets.is_empty() && *overwrite {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Beide behalten darf keine Ersetzung erlauben",
                        "Keep Both cannot allow replacement",
                    ),
                ));
            }
            crate::fileops::validate_keep_both_targets(
                &item_paths,
                Path::new(destination),
                keep_both_targets,
            )?;
            validate_conflict_proofs(
                Path::new(destination),
                expected_conflicts,
                expected_conflict_proofs,
            )
        }
        QueueOperation::Sync {
            source,
            target,
            options,
            ..
        }
        | QueueOperation::LocalSync {
            source,
            target,
            options,
            ..
        } => {
            options.validate()?;
            if matches!(operation, QueueOperation::LocalSync { .. })
                && options.mode == crate::SyncMode::Mirror
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    tr(
                        "Mirror verwendet den getrennten Assistenten",
                        "Mirror uses the separate wizard",
                    ),
                ));
            }
            if source.trim().is_empty() || target.trim().is_empty() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Sync-Operation braucht Quelle und Ziel",
                        "A sync operation requires a source and a destination",
                    ),
                ));
            }
            Ok(())
        }
        QueueOperation::SftpSync {
            connection,
            local_root,
            remote_root,
            options,
            ..
        } => {
            connection.validate()?;
            options.validate()?;
            validate_remote_sync_roots(local_root, remote_root, "SFTP")
        }
        QueueOperation::FtpsSync {
            connection,
            local_root,
            remote_root,
            options,
            ..
        } => {
            connection.validate()?;
            options.validate()?;
            validate_remote_sync_roots(local_root, remote_root, "FTPS")
        }
        QueueOperation::WebDavSync {
            connection,
            local_root,
            remote_root,
            options,
            ..
        } => {
            connection.validate()?;
            options.validate()?;
            validate_remote_sync_roots(local_root, remote_root, "WebDAV")
        }
        QueueOperation::SmbSync {
            connection,
            local_root,
            remote_root,
            options,
            ..
        } => {
            connection.validate()?;
            options.validate()?;
            validate_remote_sync_roots(local_root, remote_root, "SMB")
        }
        QueueOperation::ProviderFile {
            kind,
            source,
            target,
            items,
            destination,
            overwrite,
            expected_conflicts,
            expected_conflict_proofs,
            keep_both_targets,
            ..
        } => {
            validate_bidirectional_endpoint(source)?;
            validate_bidirectional_endpoint(target)?;
            if let QueueOperation::ProviderFile {
                source_tree_expected: Some(tree),
                ..
            } = operation
            {
                let additive_remote_download =
                    matches!(
                        source.as_ref(),
                        BidirectionalQueueEndpoint::Ftps { .. }
                            | BidirectionalQueueEndpoint::WebDav { .. }
                            | BidirectionalQueueEndpoint::Smb { .. }
                    ) && matches!(target.as_ref(), BidirectionalQueueEndpoint::Local { .. })
                        && *kind == FileQueueKind::Copy
                        && !*overwrite;
                let supported = additive_remote_download
                    || matches!(source.as_ref(), BidirectionalQueueEndpoint::Sftp { .. })
                    || (matches!(source.as_ref(), BidirectionalQueueEndpoint::Local { .. })
                        && matches!(
                            target.as_ref(),
                            BidirectionalQueueEndpoint::Sftp { .. }
                                | BidirectionalQueueEndpoint::WebDav { .. }
                                | BidirectionalQueueEndpoint::Ftps { .. }
                                | BidirectionalQueueEndpoint::Smb { .. }
                        )
                        && *kind == FileQueueKind::Copy
                        // Vollständig versiegelte Archivbäume besitzen keine
                        // Auslassungen. Ihr Beleg gilt auch beim bestätigten
                        // Ersetzen; unvollständige Quellen bleiben additiv.
                        && (!*overwrite || tree.omitted.is_empty()));
                if !supported {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        tr("Baumbeleg benötigt eine Kopie mit passendem Vollständigkeitsvertrag", "Tree evidence requires a copy operation with a matching completeness contract"),
                    ));
                }
                tree.validate()?;
                for omission in &tree.omitted {
                    if !items.iter().any(|item| {
                        Path::new(&omission.path).starts_with(item)
                            && (&omission.path != item
                                || additive_remote_download
                                || matches!(
                                    source.as_ref(),
                                    BidirectionalQueueEndpoint::Local { .. }
                                )
                                || (matches!(
                                    source.as_ref(),
                                    BidirectionalQueueEndpoint::Sftp { .. }
                                ) && *kind == FileQueueKind::Copy
                                    && !*overwrite))
                    }) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            tr(
                                "Ausgelassener Quellpfad verlässt die ausgewählten Teilbäume",
                                "An omitted source path is outside the selected subtrees",
                            ),
                        ));
                    }
                    validate_normalized_absolute_path(
                        &omission.path,
                        tr("Ausgelassener Quellbaumpfad", "Omitted source tree path"),
                    )?;
                }
            }
            if matches!(source.as_ref(), BidirectionalQueueEndpoint::Sftp { .. }) {
                crate::sftp::validate_interactive_write_selection(
                    Path::new(source.root()),
                    &items.iter().map(PathBuf::from).collect::<Vec<_>>(),
                )?;
            }
            let source_root = validate_normalized_absolute_path(
                source.root(),
                tr("Provider-Quellroot", "Provider source root"),
            )?;
            let target_root = validate_normalized_absolute_path(
                target.root(),
                tr("Provider-Zielroot", "Provider destination root"),
            )?;
            let destination_path = validate_normalized_absolute_path(
                destination,
                tr("Provider-Zielordner", "Provider destination folder"),
            )?;
            if items.is_empty() || destination_path != target_root {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Provider-Dateioperation besitzt ungebundene Quellen oder Zielpfade",
                        "The provider file operation has unbound source or destination paths",
                    ),
                ));
            }
            for item in items {
                validate_normalized_scoped_child(
                    &source_root,
                    item,
                    tr("Provider-Dateiquelle", "Provider source item"),
                )?;
            }
            let item_paths = items.iter().map(PathBuf::from).collect::<Vec<_>>();
            let (validated_root, validated_items) =
                crate::fileops::validate_file_operation_scope(&source_root, &item_paths)?;
            if validated_root != source_root || validated_items != item_paths {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Provider-Dateiauswahl ist nicht eindeutig normalisiert",
                        "The provider file selection is not unambiguously normalized",
                    ),
                ));
            }
            for conflict in expected_conflicts {
                validate_normalized_scoped_child(
                    &destination_path,
                    conflict,
                    tr("Provider-Konfliktziel", "Conflicting provider destination"),
                )?;
            }
            if !keep_both_targets.is_empty() && *overwrite {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Beide behalten darf keine Ersetzung erlauben",
                        "Keep Both cannot allow replacement",
                    ),
                ));
            }
            crate::fileops::validate_keep_both_targets(
                &item_paths,
                Path::new(destination),
                keep_both_targets,
            )?;
            validate_conflict_proofs(
                &destination_path,
                expected_conflicts,
                expected_conflict_proofs,
            )
        }
        QueueOperation::ProviderDelete {
            endpoint,
            expected_plan,
            ..
        } => {
            validate_bidirectional_endpoint(endpoint)?;
            let root = validate_normalized_absolute_path(
                endpoint.root(),
                tr("Provider-Löschroot", "Provider deletion root"),
            )?;
            let plan_root = validate_normalized_absolute_path(
                &expected_plan.root,
                tr("Provider-Löschplanroot", "Provider deletion plan root"),
            )?;
            if root != plan_root
                || endpoint.root() != expected_plan.root
                || expected_plan.items.is_empty()
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Provider-Löschoperation besitzt keinen gebundenen Plan",
                        "The provider deletion operation has no bound plan",
                    ),
                ));
            }
            for item in &expected_plan.items {
                let item_path = validate_normalized_scoped_child(
                    &root,
                    &item.path,
                    tr("Provider-Löschauswahl", "Provider deletion selection"),
                )?;
                if item_path.parent() != Some(root.as_path())
                    || item.records.is_empty()
                    || item.records[0].path != item.path
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        tr("Provider-Löschplan enthält keine direkte, vollständige Auswahl", "The provider deletion plan lacks a complete selection of direct children"),
                    ));
                }
                for record in &item.records {
                    let record_path = validate_normalized_absolute_path(
                        &record.path,
                        tr("Provider-Löschplanpfad", "Provider deletion plan path"),
                    )?;
                    if !record_path.starts_with(&item_path) {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            tr(
                                "Provider-Löschplanpfad verlässt seine gebundene Auswahl",
                                "The provider deletion plan path is outside its bound selection",
                            ),
                        ));
                    }
                }
            }
            Ok(())
        }
        QueueOperation::ProviderSync {
            source,
            target,
            options,
            ..
        }
        | QueueOperation::ContentSync {
            source,
            target,
            options,
            ..
        } => {
            validate_bidirectional_endpoint(source)?;
            validate_bidirectional_endpoint(target)?;
            if let QueueOperation::ContentSync {
                skip_local_backup, ..
            } = operation
            {
                crate::validate_content_sync_options(options)?;
                crate::content_sync::validate_backup_choice(
                    *skip_local_backup,
                    matches!(target.as_ref(), BidirectionalQueueEndpoint::Local { .. }),
                    options.mode,
                )?;
            } else {
                options.validate()?;
            }
            Ok(())
        }
        QueueOperation::BidirectionalForward {
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            expected_baseline_digest,
            expected_plan_digest,
            ..
        }
        | QueueOperation::Bidirectional {
            pair_id,
            pair_name,
            left,
            right,
            baseline_path,
            resolutions,
            expected_baseline_digest,
            expected_plan_digest,
        } => {
            let baseline = validate_normalized_absolute_path(
                baseline_path,
                tr("Bidirektionaler Baseline-Pfad", "Two-way baseline path"),
            )?;
            validate_bidirectional_resolutions(resolutions)?;
            if pair_id.0 == [0; 16]
                || pair_name.trim() != pair_name
                || pair_name.is_empty()
                || pair_name.len() > 80
                || pair_name.chars().any(char::is_control)
                || expected_baseline_digest == &Some([0; 32])
                || expected_plan_digest == &[0; 32]
                || validate_bidirectional_endpoint(left).is_err()
                || validate_bidirectional_endpoint(right).is_err()
                || local_endpoint_contains(left, &baseline)
                || local_endpoint_contains(right, &baseline)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    tr(
                        "Bidirektionaler Queue-Eintrag besitzt ungültige Paar- oder Digestdaten",
                        "The two-way queue entry has invalid pair or digest data",
                    ),
                ));
            }
            Ok(())
        }
    }
}

fn validate_bidirectional_resolutions(resolutions: &[ConflictResolution]) -> io::Result<()> {
    let mut decision_paths = std::collections::BTreeSet::new();
    let mut conflict_paths = Vec::new();
    for resolution in resolutions {
        validate_binary_relative_path(&resolution.path)?;
        if !decision_paths.insert(&resolution.path) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Bidirektionale Konfliktentscheidung enthält einen Pfad mehrfach",
                    "A two-way conflict decision contains a duplicate path",
                ),
            ));
        }
        if let crate::ConflictDecision::KeepBoth { conflict_path, .. } = &resolution.decision {
            validate_binary_relative_path(conflict_path)?;
            conflict_paths.push(conflict_path);
        }
    }
    let decisions = decision_paths.iter().copied().collect::<Vec<_>>();
    for (index, path) in decisions.iter().enumerate() {
        if decisions[index + 1..].iter().any(|other| {
            binary_relative_path_contains(path, other) || binary_relative_path_contains(other, path)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Eltern- und Kindkonflikt dürfen nicht gemeinsam entschieden werden",
                    "Parent and child conflicts must be resolved separately",
                ),
            ));
        }
    }
    for (index, path) in conflict_paths.iter().enumerate() {
        if decisions.iter().any(|decision| {
            *decision == *path
                || binary_relative_path_contains(decision, path)
                || binary_relative_path_contains(path, decision)
        }) || conflict_paths[index + 1..].iter().any(|other| {
            *other == *path
                || binary_relative_path_contains(other, path)
                || binary_relative_path_contains(path, other)
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Bidirektionaler Konfliktname kollidiert mit einer anderen Entscheidung",
                    "A two-way conflict name collides with another decision",
                ),
            ));
        }
    }
    Ok(())
}

fn validate_binary_relative_path(path: &crate::BinaryRelativePath) -> io::Result<()> {
    if path.0.is_empty()
        || path.0.len() > 256
        || path.0.iter().any(|component| {
            component.is_empty()
                || component == b"."
                || component == b".."
                || component.contains(&0)
                || component.contains(&b'/')
        })
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Bidirektionale Konfliktentscheidung enthält einen ungültigen relativen Pfad",
                "A two-way conflict decision contains an invalid relative path",
            ),
        ));
    }
    Ok(())
}

fn binary_relative_path_contains(
    parent: &crate::BinaryRelativePath,
    child: &crate::BinaryRelativePath,
) -> bool {
    parent != child && parent.0.len() < child.0.len() && child.0.starts_with(parent.0.as_slice())
}

pub(super) fn validate_resumable_copy_profiles(
    operation: &QueueOperation,
    bindings: &[crate::RemoteProfileBinding],
) -> io::Result<()> {
    if let QueueOperation::ResumableCopy { plan, .. } = operation {
        let valid = match plan.remote_endpoint() {
            Some(BidirectionalQueueEndpoint::WebDav { .. }) => {
                matches!(bindings, [binding] if binding.protocol == crate::RemoteProfileProtocol::Webdav)
            }
            Some(BidirectionalQueueEndpoint::Ftps { .. }) => {
                matches!(bindings, [binding] if binding.protocol == crate::RemoteProfileProtocol::Ftps)
            }
            Some(BidirectionalQueueEndpoint::Sftp { .. }) => {
                matches!(bindings, [binding] if binding.protocol == crate::RemoteProfileProtocol::Sftp)
            }
            None => bindings.is_empty(),
            _ => false,
        };
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Auftrag für Teilkopie besitzt keine passende Profilbindung",
                    "The partial copy operation has no matching profile binding",
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_profile_bindings(
    bindings: &[crate::RemoteProfileBinding],
) -> io::Result<()> {
    let mut identities = HashSet::new();
    for binding in bindings {
        binding.validate()?;
        if !identities.insert((binding.protocol, binding.profile_id.as_str())) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                tr(
                    "Queue-Eintrag enthält dieselbe Profilbindung mehrfach",
                    "The queue entry contains a duplicate profile binding",
                ),
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_bidirectional_endpoint(
    endpoint: &BidirectionalQueueEndpoint,
) -> io::Result<()> {
    validate_normalized_absolute_path(
        endpoint.root(),
        tr(
            "Bidirektionaler Queue-Endpunktroot",
            "Two-way queue endpoint root",
        ),
    )?;
    match endpoint {
        BidirectionalQueueEndpoint::Local { .. } => Ok(()),
        BidirectionalQueueEndpoint::Sftp { connection, .. } => connection.validate(),
        BidirectionalQueueEndpoint::Ftps { connection, .. } => connection.validate(),
        BidirectionalQueueEndpoint::WebDav { connection, .. } => connection.validate(),
        BidirectionalQueueEndpoint::Smb { connection, .. } => connection.validate(),
    }
}

fn validate_normalized_absolute_path(path: &str, role: &str) -> io::Result<PathBuf> {
    let original = Path::new(path);
    let normalized = crate::fileops::validate_file_operation_root(original).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("{role} is invalid: {error}")
            } else {
                format!("{role} ist ungültig: {error}")
            },
        )
    })?;
    let normalized_text = crate::fileops::path_to_utf8(&normalized)?;
    if path.trim() != path || path != normalized_text {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("{role} must be absolute and lexically normalized")
            } else {
                format!("{role} muss absolut und lexikalisch normalisiert sein")
            },
        ));
    }
    Ok(normalized)
}

fn validate_normalized_scoped_child(root: &Path, path: &str, role: &str) -> io::Result<PathBuf> {
    let path = validate_normalized_absolute_path(path, role)?;
    if path == root || !path.starts_with(root) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("{role} is outside the bound root")
            } else {
                format!("{role} verlässt den gebundenen Root")
            },
        ));
    }
    Ok(path)
}

fn local_endpoint_contains(endpoint: &BidirectionalQueueEndpoint, path: &Path) -> bool {
    matches!(endpoint, BidirectionalQueueEndpoint::Local { root } if path.starts_with(root))
}
