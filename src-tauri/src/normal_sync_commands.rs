//! Wirkungsbezogener lokaler AddOnly-/Update-Start über die Fensterqueue.

use crate::frontend_payload::FrontendQueueSnapshot;
use std::path::PathBuf;

use doppeldecker_core::i18n::tr;
use doppeldecker_core::{
    Cancel, OperationQueue, PreparedLocalSyncRun, Progress, QueueEntry, QueueExecutionResult,
    QueueOperation, QueueOperationClass, RealRunPreview, SyncOptions,
};
use tauri::{Manager, WebviewWindow};

use crate::{
    app_config_dir, emit_queue_snapshot, operation_queue, sandbox_root, start_queue_worker,
    with_queue_extension, with_queue_extension_access, with_reserved_operation, AppError, AppState,
    MutexExt,
};

pub(crate) struct LocalSyncPreparation {
    prepared: PreparedLocalSyncRun,
    sandbox: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct LocalSyncPreparationSlot {
    generation: u64,
    preparation: Option<LocalSyncPreparation>,
}

impl LocalSyncPreparationSlot {
    fn begin(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.preparation = None;
        self.generation
    }

    fn finish(
        &mut self,
        generation: u64,
        preparation: LocalSyncPreparation,
    ) -> Result<(), AppError> {
        if generation != self.generation {
            return Err(AppError::new(
                "plan_drift",
                tr(
                    "Die lokale Vorbereitung wurde während der Prüfung verworfen",
                    "The local preparation was discarded during validation",
                ),
            ));
        }
        self.preparation = Some(preparation);
        Ok(())
    }
}

pub(crate) struct QueuedLocalSync {
    prepared: PreparedLocalSyncRun,
    replacements_confirmed: bool,
}

fn check_confirmation(prepared: &PreparedLocalSyncRun, confirmed: bool) -> Result<(), AppError> {
    let impact = &prepared.preview().impact;
    if !confirmed
        && (impact.replacements > 0
            || impact.metadata_changes > 0
            || prepared
                .preview()
                .local_execution
                .as_ref()
                .is_some_and(|p| p.is_best_effort()))
    {
        return Err(AppError::new(
            "confirmation_mismatch",
            tr(
                "Ersetzungen und Metadatenänderungen müssen bestätigt werden",
                "Replacements and metadata changes must be confirmed",
            ),
        ));
    }
    Ok(())
}

// RealRunPreview wird auch für andere Modi serialisiert. Nur diese Antwort ist
// die Vorschau für den gewöhnlichen lokalen Start.
pub(crate) type LocalSyncPreview = RealRunPreview;
pub(crate) type LocalSyncPreparationDigest = [u8; 32];

#[tauri::command]
pub(crate) async fn prepare_local_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    source: String,
    target: String,
    options: SyncOptions,
) -> Result<LocalSyncPreview, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        with_reserved_operation(&app, label, &window_state, || {
            let generation = window_state.pending_local_sync.lock_recover().begin();
            let (source, target) = doppeldecker_core::validate_local_sync_roots(
                &doppeldecker_core::expand_home_path(&source),
                &doppeldecker_core::expand_home_path(&target),
            )
            .map_err(AppError::from)?;
            let sandbox = sandbox_root()?;
            crate::local_sync_commands::local_sync_vfs(sandbox.as_deref(), &source, &target)?;
            let queue = operation_queue(&app, &window_state, label)?;
            let prepared = doppeldecker_core::prepare_local_sync_run_for_queue(
                &queue,
                &source,
                &target,
                options,
                sandbox.as_deref(),
            )
            .map_err(AppError::from)?;
            let preview = prepared.preview().clone();
            window_state
                .pending_local_sync
                .lock_recover()
                .finish(generation, LocalSyncPreparation { prepared, sandbox })?;
            Ok(preview)
        })
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Lokale Sync-Vorbereitung wurde unterbrochen",
                "Local sync preparation was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn discard_local_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
) -> Result<(), AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        app.state::<AppState>()
            .window(window.label())
            .pending_local_sync
            .lock_recover()
            .begin();
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Lokale Vorbereitung konnte nicht verworfen werden",
                "Local preparation could not be discarded",
            ),
        )
    })
}

#[tauri::command]
pub(crate) async fn enqueue_local_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    preparation_digest: LocalSyncPreparationDigest,
    replacements_confirmed: bool,
) -> Result<String, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        let (queue, entry) = with_queue_extension_access(&state, &window_state, |extension| {
            let mut pending = window_state.pending_local_sync.lock_recover();
            let preparation = pending.preparation.as_ref().ok_or_else(|| {
                AppError::new(
                    "plan_drift",
                    tr(
                        "Lokale Sync-Vorbereitung fehlt; bitte neu vorbereiten",
                        "Local sync preparation is missing; please prepare again",
                    ),
                )
            })?;
            let preview = preparation.prepared.preview();
            if preparation_digest != preview.plan_digest || preparation.sandbox != sandbox_root()? {
                return Err(AppError::new(
                    "plan_drift",
                    tr(
                        "Die lokale Sync-Vorbereitung wurde inzwischen geändert",
                        "The local sync preparation has changed in the meantime",
                    ),
                ));
            }
            check_confirmation(&preparation.prepared, replacements_confirmed)?;
            let (
                doppeldecker_core::RootIdentity::Local(source),
                doppeldecker_core::RootIdentity::Local(target),
            ) = (&preview.source_identity, &preview.target_identity)
            else {
                unreachable!()
            };
            let operation = QueueOperation::LocalSync {
                execution_hint: preview.local_execution.clone(),
                source: source.display_path.to_string_lossy().into_owned(),
                target: target.display_path.to_string_lossy().into_owned(),
                sandbox: preparation
                    .sandbox
                    .as_ref()
                    .map(|root| root.to_string_lossy().into_owned()),
                options: preview.options.clone(),
                expected_plan: Box::new(preview.plan.clone()),
            };
            // Den RAM-Beleg unter derselben Transaktion vor dem Workerstart ablegen.
            // Ein fehlgeschlagener Journalcommit lässt die Vorbereitung erhalten.
            let mut runs = window_state.local_sync_runs.lock_recover();
            let (queue, entry) = extension.enqueue_with_readback(&app, label, &operation)?;
            let prepared = pending
                .preparation
                .take()
                .expect("unmittelbar zuvor geprüft")
                .prepared;
            runs.insert(
                entry.operation_id.clone(),
                QueuedLocalSync {
                    prepared,
                    replacements_confirmed,
                },
            );
            Ok((queue, entry))
        })?;
        emit_queue_snapshot(&app, label, &queue);
        start_queue_worker(app, label.to_owned());
        Ok(entry.operation_id)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Lokaler Queue-Worker wurde unterbrochen",
                "Local queue worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn local_sync_queue_preview(
    app: tauri::AppHandle,
    window: WebviewWindow,
    operation_id: String,
) -> Result<LocalSyncPreview, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        state
            .window(window.label())
            .local_sync_runs
            .lock_recover()
            .get(&operation_id)
            .map(|pending| pending.prepared.preview().clone())
            .ok_or_else(|| {
                AppError::new(
                    "plan_drift",
                    tr(
                        "Die lokale Queue-Vorbereitung fehlt; Auftrag neu prüfen",
                        "The local queue preparation is missing; review the job again",
                    ),
                )
            })
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Lokaler Queue-Worker wurde unterbrochen",
                "Local queue worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn approve_local_sync_queue_entry(
    app: tauri::AppHandle,
    window: WebviewWindow,
    operation_id: String,
    preparation_digest: LocalSyncPreparationDigest,
    replacements_confirmed: bool,
) -> Result<FrontendQueueSnapshot, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        let queue = operation_queue(&app, &window_state, label)?;
        with_queue_extension(&state, &window_state, || {
            let mut runs = window_state.local_sync_runs.lock_recover();
            let pending = runs.get_mut(&operation_id).ok_or_else(|| {
                AppError::new(
                    "plan_drift",
                    tr(
                        "Lokale Queue-Vorbereitung fehlt",
                        "Local queue preparation is missing",
                    ),
                )
            })?;
            if pending.prepared.preview().plan_digest != preparation_digest {
                return Err(AppError::new(
                    "plan_drift",
                    tr(
                        "Eine neuere lokale Queue-Vorschau muss bestätigt werden",
                        "A newer local queue preview must be confirmed",
                    ),
                ));
            }
            check_confirmation(&pending.prepared, replacements_confirmed)?;
            queue
                .approve_local_sync_preparation(&operation_id, &pending.prepared)
                .map_err(AppError::from)?;
            pending.replacements_confirmed = replacements_confirmed;
            Ok(())
        })?;
        emit_queue_snapshot(&app, label, &queue);
        start_queue_worker(app, label.to_owned());
        Ok(queue.snapshot().into())
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Lokaler Queue-Worker wurde unterbrochen",
                "Local queue worker was interrupted",
            ),
        )
    })?
}

pub(crate) fn execute_queue_entry(
    app: &tauri::AppHandle,
    label: &str,
    queue: &OperationQueue,
    entry: &QueueEntry,
    cancel: &Cancel,
    on_progress: &mut dyn FnMut(&Progress),
) -> std::io::Result<QueueExecutionResult> {
    let state = app.state::<AppState>();
    let window_state = state.window(label);
    let sandbox = sandbox_root().map_err(core_error)?;
    let QueueOperation::LocalSync {
        sandbox: expected, ..
    } = &entry.operation
    else {
        unreachable!()
    };
    if expected.as_deref().map(std::path::Path::new) != sandbox.as_deref() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            tr(
                "Der markierte Testbereich änderte sich seit der Vorschau",
                "The marked test sandbox changed since the preview",
            ),
        ));
    }
    let pending = window_state
        .local_sync_runs
        .lock_recover()
        .remove(&entry.operation_id);
    let Some(pending) = pending else {
        let prepared = doppeldecker_core::queue::prepare_local_sync_queue_entry(
            queue,
            entry,
            sandbox.as_deref(),
        )?;
        window_state.local_sync_runs.lock_recover().insert(
            entry.operation_id.clone(),
            QueuedLocalSync {
                prepared,
                replacements_confirmed: false,
            },
        );
        return Ok(QueueExecutionResult::AwaitingConfirmation {
            class: QueueOperationClass::Sync,
            reason: tr(
                "Lokaler Sync ist frisch vorbereitet; die sichtbare Wirkung in der Queue bestätigen",
                "Local sync is freshly prepared; confirm the visible effects in the queue",
            )
            .into(),
        });
    };
    let audit = app_config_dir(app)
        .map_err(core_error)?
        .join(crate::window_data_file_name("local-sync-runs.jsonl", label).map_err(core_error)?);
    doppeldecker_core::queue::execute_prepared_local_sync_queue_entry(
        queue,
        entry,
        pending.prepared,
        pending.replacements_confirmed,
        &audit,
        cancel,
        on_progress,
    )
}

fn core_error(error: AppError) -> std::io::Error {
    let code = serde_json::from_value(serde_json::Value::String(error.code))
        .unwrap_or(doppeldecker_core::ErrorCode::Io);
    doppeldecker_core::coded_error(std::io::ErrorKind::Other, code, error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_sync_plan_and_preparation_match_the_browser_wire_fixture() {
        use doppeldecker_core::{
            real_mode::LocalSyncExecution, vfs::FileCommitClass, Action, ListingProof,
            LocalMountIdentity, LocalRootIdentity, RealRunImpact, RootIdentity, SyncPlan,
        };

        let wire: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/local-sync-wire.json")).unwrap();
        let options: SyncOptions =
            serde_json::from_value(wire["request"]["options"].clone()).unwrap();
        assert_eq!(options, SyncOptions::default());
        let plan = SyncPlan {
            actions: vec![Action::CopyFile {
                path: "Planbeleg.txt".into(),
                size: 12,
                source_mtime: Some(1),
                source_mode: Some(420),
                source_hash: None,
                metadata: None,
            }],
            copy_count: 1,
            source_count: 1,
            bytes_to_transfer: 12,
            ..SyncPlan::default()
        };
        assert_eq!(serde_json::to_value(&plan).unwrap(), wire["plan"]);
        assert_eq!(
            serde_json::from_value::<SyncPlan>(wire["plan"].clone()).unwrap(),
            plan
        );

        let identity = |path: &str, inode| {
            RootIdentity::Local(LocalRootIdentity {
                device: 1,
                inode,
                inode_high: None,
                is_directory: true,
                display_path: path.into(),
                mount: LocalMountIdentity {
                    mount_id: 42,
                    unique_mount_id: true,
                    fsid: vec![1, 2, 3, 4],
                    volume_id: Some([7; 16]),
                    fs_type: "mockfs".into(),
                    mount_flags: 0,
                },
            })
        };
        let listing = |root_identity, entries_seen, digest| ListingProof {
            root_identity,
            directories_started: 1,
            directories_completed: 1,
            entries_seen,
            listing_digest: [digest; 32],
            provider_token: None,
            errors: Vec::new(),
            complete: true,
        };
        let source_identity = identity("/mock/quelle", 10);
        let target_identity = identity("/mock/ziel", 11);
        let preview = LocalSyncPreview {
            source_listing: listing(source_identity.clone(), 1, 3),
            target_listing: listing(target_identity.clone(), 0, 4),
            source_identity,
            target_identity,
            quarantine_identity: identity("/mock/.doppeldecker-quarantine", 12),
            plan,
            options,
            impact: RealRunImpact {
                new_files: 1,
                new_bytes: 12,
                required_available_bytes: 4108,
                available_bytes: 1_000_000,
                available_bytes_known: true,
                ..RealRunImpact::default()
            },
            plan_digest: [23; 32],
            confirmation_phrase: "REAL ziel ABC123".into(),
            scope_warnings: vec!["Künstlicher Bereichshinweis".into()],
            prepared_at_unix_ms: 42,
            expires_at_unix_ms: 600_042,
            restore_probe_ok: false,
            backup_confirmation_required: false,
            provider_capabilities: None,
            local_execution: Some(LocalSyncExecution {
                new_file_commit: FileCommitClass::Assured,
                file_flush: true,
                directory_flush: true,
                irreversible_replacements: 0,
            }),
        };
        let mut expected = wire["preview"].clone();
        expected["plan"] = wire["plan"].clone();
        assert_eq!(serde_json::to_value(&preview).unwrap(), expected);
        let digest: LocalSyncPreparationDigest =
            serde_json::from_value(expected["plan_digest"].clone()).unwrap();
        assert_eq!(digest, preview.plan_digest);
    }

    #[test]
    fn verworfene_lokale_vorbereitung_kann_keinen_neueren_slot_ersetzen() {
        let builder = tempfile::Builder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::PermissionsExt;
            let mut builder = builder;
            builder.permissions(std::fs::Permissions::from_mode(0o700));
            builder
        };
        let temp = builder.tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let queue = OperationQueue::open(root.join("operations-queue.json")).unwrap();
        let make = |name: &str| {
            let source = root.join(format!("quelle-{name}"));
            let target = root.join(format!("ziel-{name}"));
            std::fs::create_dir(&source).unwrap();
            std::fs::create_dir(&target).unwrap();
            LocalSyncPreparation {
                prepared: doppeldecker_core::prepare_local_sync_run_for_queue(
                    &queue,
                    &source,
                    &target,
                    SyncOptions::default(),
                    None,
                )
                .unwrap(),
                sandbox: None,
            }
        };
        let mut slot = LocalSyncPreparationSlot::default();
        let old = slot.begin();
        let current = slot.begin();
        let fresh = make("neu");
        let digest = fresh.prepared.preview().plan_digest;
        slot.finish(current, fresh).unwrap();
        assert_eq!(
            slot.finish(old, make("alt")).unwrap_err().code,
            "plan_drift"
        );
        assert_eq!(
            slot.preparation
                .as_ref()
                .unwrap()
                .prepared
                .preview()
                .plan_digest,
            digest
        );
        slot.begin();
        assert!(slot.preparation.is_none());
    }

    #[test]
    fn lokale_sync_vorbereitungen_und_fehlercodes_bleiben_fenstergebunden() {
        let app = AppState::default();
        let a = app.window("main");
        let b = app.window("window-2");
        a.pending_local_sync.lock_recover().begin();
        a.pending_local_sync.lock_recover().begin();
        assert_eq!(a.pending_local_sync.lock_recover().generation, 2);
        assert_eq!(b.pending_local_sync.lock_recover().generation, 0);
        let error = core_error(AppError::new(
            "sandbox_violation",
            "Außerhalb des Testbereichs",
        ));
        assert_eq!(
            doppeldecker_core::error_code(&error),
            doppeldecker_core::ErrorCode::SandboxViolation
        );
    }
}
