//! Dünne Tauri-Anbindung des GUI-freien WebDAV-Kerns.
//!
//! Profile enthalten nur öffentliche Zertifikat-Pins und Schlüsselbundreferenzen.
//! Passwortwerte, TLS-Sitzungen und Realmodus-Permits bleiben ausschließlich im RAM.

use crate::frontend_payload::FrontendQueueSnapshot;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use doppeldecker_core::{
    load_webdav_profiles as core_load_profiles, prepare_webdav_download,
    prepare_webdav_queue_entry, prepare_webdav_upload, OperationQueue, Progress, QueueEntry,
    QueueExecutionResult, QueueOperation, RealRunPreview, RemoteCapabilities, RemoteProfileBinding,
    RemoteProfileProtocol, SftpQueuePreparation, VersionedProfile, WebDavProfile,
    WebDavServerIdentity, WebDavVfs,
};
use tauri::{Manager, State, WebviewWindow};

use crate::queue_runtime::{
    cached_remote_connection, enqueue_protocol_sync, CachedRemoteConnection,
    EnqueueRemoteSyncRequest, PendingRemoteRealRun, QueueTerminalEvent,
};
use crate::sftp_commands::KeyringResolver;
use crate::{
    app_config_dir, finish_operation, operation_queue, take_pending_for_operation,
    with_reserved_operation, AppError, AppState, MutexExt,
};
use crate::{emit_queue_snapshot, start_queue_worker};

const PROFILE_FILE: &str = "webdav-profiles.json";
const AUDIT_FILE: &str = "webdav-real-runs.jsonl";

fn profile_path(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    Ok(app_config_dir(app)?.join(PROFILE_FILE))
}

fn audit_path(app: &tauri::AppHandle, label: &str) -> Result<PathBuf, AppError> {
    Ok(app_config_dir(app)?.join(crate::window_data_file_name(AUDIT_FILE, label)?))
}

pub(crate) fn find_profile(
    app: &tauri::AppHandle,
    profile_id: &str,
) -> Result<WebDavProfile, AppError> {
    core_load_profiles(&profile_path(app)?)
        .map_err(AppError::from)?
        .into_iter()
        .find(|profile| profile.id == profile_id)
        .ok_or_else(|| {
            AppError::new(
                "not_found",
                doppeldecker_core::i18n::tr(
                    "WebDAV-Profil wurde nicht gefunden",
                    "WebDAV profile was not found",
                ),
            )
        })
}

pub(crate) fn find_versioned_profile(
    app: &tauri::AppHandle,
    profile_id: &str,
) -> Result<VersionedProfile<WebDavProfile>, AppError> {
    doppeldecker_core::load_webdav_profiles_versioned(&profile_path(app)?)
        .map_err(AppError::from)?
        .into_iter()
        .find(|profile| profile.profile.id == profile_id)
        .ok_or_else(|| {
            AppError::new(
                "not_found",
                doppeldecker_core::i18n::tr(
                    "WebDAV-Profil wurde nicht gefunden",
                    "WebDAV profile was not found",
                ),
            )
        })
}

fn connect_fresh_bound(
    app: &tauri::AppHandle,
    profile_id: &str,
    profile_revision: Option<u64>,
) -> Result<(Arc<WebDavVfs>, VersionedProfile<WebDavProfile>), AppError> {
    let profile = find_versioned_profile(app, profile_id)?;
    let binding =
        RemoteProfileBinding::new(RemoteProfileProtocol::Webdav, profile_id, profile.revision)
            .map_err(AppError::from)?;
    crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &binding)?;
    let connection = WebDavVfs::connect(
        profile.profile.connection.clone(),
        Arc::new(KeyringResolver),
    )
    .map_err(AppError::from)?;
    Ok((Arc::new(connection), profile))
}

pub(crate) fn current_profile_revision(
    app: &tauri::AppHandle,
    profile_id: &str,
) -> Result<Option<u64>, AppError> {
    doppeldecker_core::latest_webdav_profile_revision(&profile_path(app)?, profile_id)
        .map_err(AppError::from)
}

pub(crate) fn cached_connection_bound(
    app: &tauri::AppHandle,
    state: &AppState,
    profile_id: &str,
    profile_revision: Option<u64>,
) -> Result<CachedRemoteConnection<WebDavVfs>, AppError> {
    cached_remote_connection(
        app,
        state,
        &state.webdav_connections,
        crate::queue_runtime::RemoteConnectionRequest {
            protocol: RemoteProfileProtocol::Webdav,
            profile_id,
            requested_revision: profile_revision,
        },
        || find_versioned_profile(app, profile_id),
        |profile| {
            WebDavVfs::connect(profile.connection, Arc::new(KeyringResolver))
                .map(Arc::new)
                .map_err(AppError::from)
        },
    )
    .map(|(cached, _)| cached)
}

#[tauri::command]
pub(crate) async fn discover_webdav_certificate(
    origin: String,
) -> Result<doppeldecker_core::WebDavCertificatePin, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        doppeldecker_core::discover_webdav_certificate(&origin).map_err(AppError::from)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn list_webdav_profiles(
    app: tauri::AppHandle,
) -> Result<Vec<VersionedProfile<WebDavProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        doppeldecker_core::load_webdav_profiles_versioned(&profile_path(&app)?)
            .map_err(AppError::from)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn save_webdav_profile(
    app: tauri::AppHandle,
    window: WebviewWindow,
    mut profile: WebDavProfile,
    secret_id: Option<String>,
    profile_revision: Option<u64>,
) -> Result<Vec<VersionedProfile<WebDavProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        profile.validate().map_err(AppError::from)?;
        let id = profile.id.clone();
        let reference = profile.connection.password_reference.clone();
        let path = profile_path(&app)?;
        let save_result = crate::sftp_commands::save_profile_with_secret(
            &state,
            crate::sftp_commands::ConnectionSecretPurpose {
                owner: window.label(),
                protocol: "webdav",
                profile_id: &id,
            },
            crate::sftp_commands::ProfileSecretUpdate {
                reference: Some(&reference),
                secret_id,
            },
            |fresh| {
                if let Some(fresh) = fresh {
                    profile.connection.password_reference = fresh;
                }
                profile
            },
            |profile| {
                doppeldecker_core::save_webdav_profile_versioned_if_current(
                    &path,
                    profile,
                    profile_revision,
                )
                .map_err(AppError::from)
            },
            || {
                crate::sftp_commands::load_profile_for_readback(
                    &path,
                    doppeldecker_core::load_webdav_profiles_versioned,
                    |profile| profile.id == id,
                )
            },
            || {
                state.webdav_connections.lock_recover().remove(&id);
                crate::queue_runtime::invalidate_remote_profile(
                    &app,
                    &state,
                    RemoteProfileProtocol::Webdav,
                    &id,
                );
                if let Ok(Some(revision)) = current_profile_revision(&app, &id) {
                    let binding =
                        RemoteProfileBinding::new(RemoteProfileProtocol::Webdav, &id, revision)
                            .expect("bereits validierte Profil-ID");
                    crate::connection_state_commands::emit_connection_update(
                        &app,
                        &binding,
                        crate::connection_state_commands::ConnectionChangeKind::Saved,
                    );
                }
            },
        );
        save_result.map(|mutation| mutation.profiles)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn remove_webdav_profile(
    app: tauri::AppHandle,
    window: WebviewWindow,
    profile_id: String,
    profile_revision: u64,
) -> Result<Vec<VersionedProfile<WebDavProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let path = profile_path(&app)?;
        let attempt = crate::sftp_commands::remove_profile_with_readback(
            &state,
            window.label(),
            || {
                crate::sftp_commands::load_profile_for_readback(
                    &path,
                    doppeldecker_core::load_webdav_profiles_versioned,
                    |profile| profile.id == profile_id,
                )
            },
            || {
                doppeldecker_core::remove_webdav_profile_versioned_if_current(
                    &path,
                    &profile_id,
                    profile_revision,
                )
                .map_err(AppError::from)
            },
            || {
                state.webdav_connections.lock_recover().remove(&profile_id);
                crate::queue_runtime::invalidate_remote_profile(
                    &app,
                    &state,
                    RemoteProfileProtocol::Webdav,
                    &profile_id,
                );
                let binding = RemoteProfileBinding::new(
                    RemoteProfileProtocol::Webdav,
                    &profile_id,
                    profile_revision,
                )
                .expect("bereits validierte Profil-ID");
                crate::connection_state_commands::emit_connection_update(
                    &app,
                    &binding,
                    crate::connection_state_commands::ConnectionChangeKind::Removed,
                );
            },
        );
        attempt.map(|mutation| mutation.profiles)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[derive(serde::Serialize)]
pub(crate) struct WebDavConnectionStatus {
    profile_revision: u64,
    identity: WebDavServerIdentity,
    capabilities: RemoteCapabilities,
    quarantine_capabilities:
        doppeldecker_core::remote_real_mode::ProviderQuarantineManagementCapabilities,
}

#[cfg(test)]
#[test]
fn connection_profile_wire_webdav() {
    crate::ipc_signature_contract::assert_connection_profile_wire::<WebDavProfile, _, _>(
        "webdav",
        doppeldecker_core::ProviderKind::WebDav,
        |profile_revision, identity, capabilities, quarantine_capabilities| {
            WebDavConnectionStatus {
                profile_revision,
                identity,
                capabilities,
                quarantine_capabilities,
            }
        },
    );
}

#[tauri::command]
pub(crate) async fn connect_webdav_profile(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
) -> Result<WebDavConnectionStatus, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let connection = cached.connection;
        let status = WebDavConnectionStatus {
            profile_revision: cached.binding.revision,
            identity: connection.identity(),
            capabilities: connection.capabilities(),
            quarantine_capabilities: doppeldecker_core::ProviderKind::WebDav
                .quarantine_management_capabilities(),
        };
        crate::queue_runtime::ensure_profile_bindings_current(
            &app,
            std::slice::from_ref(&cached.binding),
        )?;
        Ok(status)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

pub(crate) type WebDavDirListing = crate::browser_commands::RemoteDirListing;

#[tauri::command]
pub(crate) async fn scan_webdav_dir(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
    path: String,
    show_hidden: bool,
) -> Result<WebDavDirListing, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let binding = cached.binding.clone();
        let connection = cached.connection;
        let remote_path = Path::new(&path);
        // Listing und Generation stammen aus demselben gehaltenen Zustand. Getrennt
        // gelesen könnte ein Reconnect aus einem anderen Fenster dazwischenliegen und
        // die Einträge der alten Sitzung mit der neuen Generation etikettieren.
        let listing = crate::queue_runtime::retry_read_once(
            || connection.list_interactive(remote_path),
            || connection.reconnect(),
        )
        .map_err(AppError::from)?;
        let listing = crate::browser_commands::RemoteDirListing::from_interactive(
            binding.revision,
            path,
            show_hidden,
            listing,
        );
        crate::queue_runtime::ensure_profile_bindings_current(
            &app,
            std::slice::from_ref(&binding),
        )?;
        Ok(listing)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn prepare_webdav_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: crate::sftp_commands::RemoteSyncRequest,
) -> Result<RealRunPreview, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        let crate::sftp_commands::RemoteSyncRequest {
            profile_id,
            profile_revision,
            direction,
            local_root,
            remote_root,
            options,
        } = request;
        options.validate().map_err(AppError::from)?;
        let (local_root, remote_root) =
            crate::sftp_commands::prevalidate_remote_sync_roots(&local_root, &remote_root)?;
        with_reserved_operation(&app, label, &window_state, || {
            let (connection, profile) = connect_fresh_bound(&app, &profile_id, profile_revision)?;
            let binding = RemoteProfileBinding::new(
                RemoteProfileProtocol::Webdav,
                &profile_id,
                profile.revision,
            )
            .map_err(AppError::from)?;
            crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &binding)?;
            crate::queue_runtime::ensure_profile_bindings_current(
                &app,
                std::slice::from_ref(&binding),
            )?;
            let prepared = match direction {
                doppeldecker_core::SftpQueueDirection::Upload => prepare_webdav_upload(
                    Path::new(&local_root),
                    connection,
                    Path::new(&remote_root),
                    options.clone(),
                ),
                doppeldecker_core::SftpQueueDirection::Download => prepare_webdav_download(
                    connection,
                    Path::new(&remote_root),
                    Path::new(&local_root),
                    options.clone(),
                ),
            }
            .map_err(AppError::from)?;
            let preview = prepared.preview().clone();
            let operation = QueueOperation::WebDavSync {
                direction,
                connection: Box::new(profile.profile.connection),
                local_root,
                remote_root,
                options,
                expected_plan: Box::new(preview.plan.clone()),
            };
            let profile_bindings = vec![binding];
            crate::queue_runtime::store_profile_bound_pending(
                &app,
                &state,
                &window_state.pending_webdav_real,
                &profile_bindings,
                PendingRemoteRealRun {
                    prepared,
                    operation,
                    profile_bindings: profile_bindings.clone(),
                },
            )?;
            Ok(preview)
        })
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) fn discard_webdav_sync(window: WebviewWindow, state: State<AppState>) {
    state
        .window(window.label())
        .pending_webdav_real
        .lock_recover()
        .take();
}

#[tauri::command]
pub(crate) async fn run_webdav_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    effects_confirmed: bool,
) -> Result<(), AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label().to_owned();
        let window_state = state.window(&label);
        operation_queue(&app, &window_state, &label)?;
        let audit = audit_path(&app, &label)?;
        let (cancel, prepared, ()) = take_pending_for_operation(
            &state,
            &window_state,
            &window_state.pending_webdav_real,
            doppeldecker_core::i18n::tr(
                "Keine WebDAV-Vorbereitung vorhanden",
                "No WebDAV preparation available",
            ),
            |pending| {
                crate::queue_runtime::ensure_profile_bindings_current(
                    &app,
                    &pending.profile_bindings,
                )?;
                if !effects_confirmed {
                    return Err(AppError::new(
                        "confirmation_mismatch",
                        doppeldecker_core::i18n::tr(
                            "WebDAV-Sync-Wirkung wurde nicht bestätigt",
                            "WebDAV sync effects were not confirmed",
                        ),
                    ));
                }
                Ok(())
            },
        )?;
        crate::queue_runtime::spawn_confirmed_remote_run(
            app,
            window,
            label,
            prepared.profile_bindings.clone(),
            move |on_progress| {
                prepared
                    .prepared
                    .confirm_effects(effects_confirmed)?
                    .execute_with_audit(&audit, &cancel, on_progress)
            },
        );
        Ok(())
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

pub(crate) type EnqueueWebDavRequest =
    EnqueueRemoteSyncRequest<doppeldecker_core::WebDavConnectionConfig>;

#[tauri::command]
pub(crate) async fn enqueue_webdav_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: EnqueueWebDavRequest,
) -> Result<FrontendQueueSnapshot, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        let queue = enqueue_protocol_sync(&app, label, &state, &window_state, request, |id| {
            find_profile(&app, id).map(|profile| profile.connection)
        })?;
        emit_queue_snapshot(&app, label, &queue);
        start_queue_worker(app, label.to_owned());
        Ok(queue.snapshot().into())
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}

/// Der Worker hält die frisch aufgebaute WebDAV-Sitzung samt Permit nur im RAM. Nach
/// einem Neustart wird der Eintrag erneut vollständig geprüft und braucht eine neue Phrase.
pub(crate) fn prepare_remote_queue_entry(
    app: &tauri::AppHandle,
    label: &str,
    queue: &OperationQueue,
    entry: QueueEntry,
) -> QueueTerminalEvent {
    let operation_id = entry.operation_id.clone();
    let profile_bindings = entry.profile_bindings.clone();
    if let Err(error) =
        crate::queue_runtime::ensure_profile_bindings_current(app, &profile_bindings)
    {
        let _ = queue.fail(&operation_id, Progress::default(), error.message.clone());
        return QueueTerminalEvent::error("sync-error", error);
    }
    match prepare_webdav_queue_entry(queue, entry, Arc::new(KeyringResolver)) {
        Ok(SftpQueuePreparation::Ready(prepared)) => {
            let state = app.state::<AppState>();
            let window_state = state.window(label);
            let pending = crate::queue_runtime::PendingRemoteQueueRun {
                prepared: *prepared,
                profile_bindings: profile_bindings.clone(),
            };
            if let Err(error) = crate::queue_runtime::store_profile_bound_pending(
                app,
                &state,
                &window_state.pending_webdav_queue,
                &profile_bindings,
                pending,
            ) {
                let error = crate::queue_runtime::reset_consumed_remote_preparation(
                    queue,
                    &operation_id,
                    error,
                );
                return QueueTerminalEvent::error("sync-error", error);
            }
            QueueTerminalEvent::error(
                "sync-error",
                AppError::new(
                    "app",
                    doppeldecker_core::i18n::tr(
                        "WebDAV-Lauf ist geprüft; Queue öffnen und die angezeigte Wirkung bestätigen",
                        "WebDAV run is verified; open the queue and confirm the displayed effects",
                    ),
                ),
            )
        }
        Ok(SftpQueuePreparation::AwaitingConfirmation { reason }) => {
            QueueTerminalEvent::error("sync-error", AppError::new("app", reason))
        }
        Err(error) => {
            let _ = queue.fail_coded(&operation_id, Progress::default(), &error);
            QueueTerminalEvent::error("sync-error", AppError::from(error))
        }
    }
}

#[tauri::command]
pub(crate) async fn approve_webdav_queue_entry(
    app: tauri::AppHandle,
    window: WebviewWindow,
    operation_id: String,
    effects_confirmed: bool,
) -> Result<FrontendQueueSnapshot, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label().to_owned();
        let window_state = state.window(&label);
        let queue = operation_queue(&app, &window_state, &label)?;
        let audit = audit_path(&app, &label)?;
        crate::queue_runtime::ensure_queue_pending_current_or_reset(
            &app,
            &label,
            &queue,
            &window_state.pending_webdav_queue,
            &operation_id,
            |pending| &pending.profile_bindings,
            |pending| pending.prepared.operation_id(),
        )?;
        let (cancel, prepared, ()) = take_pending_for_operation(
            &state,
            &window_state,
            &window_state.pending_webdav_queue,
            doppeldecker_core::i18n::tr(
                "WebDAV-Queue-Vorbereitung fehlt im RAM",
                "WebDAV queue preparation is missing in RAM",
            ),
            |prepared| {
                crate::queue_runtime::ensure_profile_bindings_current(
                    &app,
                    &prepared.profile_bindings,
                )?;
                if prepared.prepared.operation_id() != operation_id {
                    return Err(AppError::new(
                        "app",
                        doppeldecker_core::i18n::tr(
                            "WebDAV-Queue-Vorbereitung gehört zu einem anderen Eintrag",
                            "WebDAV queue preparation belongs to another entry",
                        ),
                    ));
                }
                if !effects_confirmed {
                    return Err(AppError::new(
                        "confirmation_mismatch",
                        doppeldecker_core::i18n::tr(
                            "WebDAV-Queue-Wirkung wurde nicht bestätigt",
                            "WebDAV queue effects were not confirmed",
                        ),
                    ));
                }
                Ok(())
            },
        )?;
        let queue_for_worker = queue.clone();
        let operation_for_worker = operation_id.clone();
        std::thread::spawn(move || {
            if let Err(error) = crate::queue_runtime::ensure_profile_bindings_current(
                &app,
                &prepared.profile_bindings,
            ) {
                let error = crate::queue_runtime::reset_consumed_remote_preparation(
                    &queue_for_worker,
                    &operation_for_worker,
                    error,
                );
                finish_operation(&app, &label, || {
                    let _ = crate::emit_to_window(&window, "sync-error", error);
                });
                return;
            }
            let events = window.clone();
            let mut last = Instant::now() - Duration::from_secs(1);
            let mut terminal_progress = None;
            let result = doppeldecker_core::execute_prepared_sftp_queue_entry_effects(
                &queue_for_worker,
                prepared.prepared,
                effects_confirmed,
                &audit,
                &cancel,
                &mut |progress| {
                    let terminal = matches!(progress.phase.as_str(), "done" | "cancelled");
                    if terminal {
                        terminal_progress = Some(progress.clone());
                    } else if last.elapsed() >= Duration::from_millis(50) {
                        last = Instant::now();
                        let _ = crate::emit_to_window(&events, "sync-progress", progress);
                    }
                },
            );
            finish_operation(&app, &label, || {
                if let Some(progress) = terminal_progress {
                    let _ = crate::emit_to_window(&window, "sync-progress", progress);
                }
                match result {
                    Ok(QueueExecutionResult::Sync(stats)) => {
                        emit_queue_snapshot(&app, &label, &queue_for_worker);
                        let _ = crate::emit_to_window(&window, "sync-done", stats);
                    }
                    Ok(_) => {
                        emit_queue_snapshot(&app, &label, &queue_for_worker);
                        let _ = crate::emit_to_window(
                            &window,
                            "sync-error",
                            AppError::new(
                                "app",
                                doppeldecker_core::i18n::tr(
                                    "WebDAV-Queue lieferte einen unerwarteten Ergebnistyp",
                                    "WebDAV queue returned an unexpected result type",
                                ),
                            ),
                        );
                    }
                    Err(error) => {
                        let mut error = AppError::from(error);
                        let waiting = queue_for_worker.snapshot().entries.iter().any(|entry| {
                            entry.operation_id == operation_for_worker
                                && entry.state
                                    == doppeldecker_core::QueueState::AwaitingConfirmation
                        });
                        if waiting {
                            error = crate::queue_runtime::reset_consumed_remote_preparation(
                                &queue_for_worker,
                                &operation_for_worker,
                                error,
                            );
                        }
                        emit_queue_snapshot(&app, &label, &queue_for_worker);
                        let _ = crate::emit_to_window(&window, "sync-error", error);
                    }
                }
            });
        });
        Ok(queue.snapshot().into())
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "WEBDAV-Worker wurde unterbrochen",
                "WebDAV worker was interrupted",
            ),
        )
    })?
}
