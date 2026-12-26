//! Lokale Sync-Vorschau, Queue-Enqueue und Realmodus-Assistent.

use std::path::Path;
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::sync::Mutex;
use std::time::Instant;

#[cfg(test)]
use doppeldecker_core::PreparedLocalRealRun;
use doppeldecker_core::{
    expand_home_path, validate_local_sync_roots, LocalVfs, QueueOperation, QueueState,
    RealRunPreview, SyncOptions, SyncPlan, QUARANTINE_RETENTION_DAYS,
};
use tauri::{Manager, State, WebviewWindow};

use crate::{
    app_config_dir, emit_queue_snapshot, finish_operation, operation_queue, sandbox_root,
    start_queue_worker, take_pending_for_operation, with_queue_extension_access,
    with_reserved_operation, AppError, AppState, MutexExt, MAX_DELETE_ENTRIES, MAX_DELETE_FRACTION,
};

#[tauri::command]
pub(crate) async fn plan_sync(
    source: String,
    target: String,
    options: SyncOptions,
) -> Result<SyncPlan, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let (source, target) =
            validate_local_sync_roots(&expand_home_path(&source), &expand_home_path(&target))
                .map_err(AppError::from)?;
        let sandbox = sandbox_root()?;
        let vfs = local_sync_vfs(sandbox.as_deref(), &source, &target)?;
        doppeldecker_core::plan(&vfs, &source, &vfs, &target, &options).map_err(AppError::from)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

fn require_sandbox_child(root: &Path, path: &Path, role: &str) -> Result<(), AppError> {
    if path == root || !path.starts_with(root) {
        return Err(AppError::new(
            "sandbox_violation",
            if doppeldecker_core::i18n::is_en() {
                format!(
                    "{role} \"{}\" must be a subfolder of the test sandbox \"{}\"",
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

pub(crate) fn local_sync_vfs(
    sandbox: Option<&Path>,
    source: &Path,
    target: &Path,
) -> Result<LocalVfs, AppError> {
    match sandbox {
        Some(root) => {
            require_sandbox_child(
                root,
                source,
                doppeldecker_core::i18n::tr("Quelle", "Source"),
            )?;
            require_sandbox_child(root, target, doppeldecker_core::i18n::tr("Ziel", "Target"))?;
            let vfs = LocalVfs::rooted(root).map_err(AppError::from)?;
            let target = LocalVfs::rooted(target).map_err(AppError::from)?;
            Ok(vfs.with_file_commit_root(&target))
        }
        None => LocalVfs::new()
            .with_sync_scope(source, target)
            .map_err(AppError::from),
    }
}

#[tauri::command]
pub(crate) async fn run_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    source: String,
    target: String,
    options: SyncOptions,
    expected_plan: SyncPlan,
    simulation: Option<bool>,
) -> Result<String, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let (source, target) =
            validate_local_sync_roots(&expand_home_path(&source), &expand_home_path(&target))
                .map_err(AppError::from)?;
        let sandbox = sandbox_root()?;
        let vfs = local_sync_vfs(sandbox.as_deref(), &source, &target)?;
        let current = doppeldecker_core::plan(&vfs, &source, &vfs, &target, &options)
            .map_err(AppError::from)?;
        if current != expected_plan {
            return Err(AppError::new(
                "plan_drift",
                doppeldecker_core::i18n::tr(
                    "Quelle oder Ziel hat sich seit der Vorschau geändert; bitte neu bestätigen",
                    "Source or target has changed since the preview; please confirm again",
                ),
            ));
        }
        let label = window.label();
        let window_state = state.window(label);
        let (queue, entry) = with_queue_extension_access(&state, &window_state, |extension| {
            let operation = QueueOperation::Sync {
                source: source.to_string_lossy().into_owned(),
                target: target.to_string_lossy().into_owned(),
                sandbox: if simulation == Some(true) {
                    None
                } else {
                    sandbox.map(|root| root.to_string_lossy().into_owned())
                },
                options,
                expected_plan: Box::new(expected_plan),
            };
            extension.enqueue_with_readback(&app, label, &operation)
        })?;
        emit_queue_snapshot(&app, label, &queue);
        start_queue_worker(app, label.to_owned());
        Ok(entry.operation_id)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[derive(serde::Serialize)]
pub(crate) struct SafetyInfo {
    real_enabled: bool,
    real_mode_available: bool,
    real_mode_pending: bool,
    sandbox: Option<String>,
    max_delete_entries: u64,
    max_delete_fraction: f64,
    quarantine_retention_days: u64,
}

#[tauri::command]
pub(crate) fn safety_info(
    window: WebviewWindow,
    state: State<AppState>,
) -> Result<SafetyInfo, AppError> {
    let sandbox = sandbox_root()?;
    let window_state = state.window(window.label());
    let real_mode_pending = window_state.pending_real.lock_recover().is_some();
    Ok(describe_sync_safety(
        sandbox.map(|path| path.to_string_lossy().into_owned()),
        real_mode_pending,
    ))
}

fn describe_sync_safety(sandbox: Option<String>, real_mode_pending: bool) -> SafetyInfo {
    SafetyInfo {
        real_enabled: sandbox.is_some(),
        real_mode_available: true,
        real_mode_pending,
        sandbox,
        max_delete_entries: MAX_DELETE_ENTRIES,
        max_delete_fraction: MAX_DELETE_FRACTION,
        quarantine_retention_days: QUARANTINE_RETENTION_DAYS,
    }
}

#[cfg(test)]
#[test]
fn sync_sicherheit_serialisiert_sandbox_und_testmodus_konsistent() {
    let fixture: serde_json::Value =
        serde_json::from_str(include_str!("../../tools/tests/startup-wire.json")).unwrap();
    for sandbox in [None, Some("/mock".to_owned())] {
        let value = serde_json::to_value(describe_sync_safety(sandbox.clone(), false)).unwrap();
        crate::browser_commands::assert_wire_object(&value, &fixture["safety"]);
        assert_eq!(value["real_enabled"], sandbox.is_some());
        assert_eq!(value["sandbox"], serde_json::json!(sandbox));
    }
}

#[tauri::command]
pub(crate) async fn prepare_real_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    source: String,
    target: String,
    options: SyncOptions,
) -> Result<RealRunPreview, AppError> {
    let window_state = app.state::<AppState>().window(window.label());
    let generation = window_state.real_sync_generation.load(Ordering::Acquire);
    tauri::async_runtime::spawn_blocking(move || {
        let sandbox = sandbox_root()?;
        // Auch der lokale Realmodus schreibt und entfernt eine zufällige Restore-Probe.
        // Die bisherige Vorab-Abfrage ließ zwischen Prüfung und Probe ein Rennen offen.
        let label = window.label();
        with_reserved_operation(&app, label, &window_state, || {
            let queue = operation_queue(&app, &window_state, label)?;
            if queue.snapshot().entries.iter().any(|entry| {
                matches!(
                    entry.state,
                    QueueState::Pending
                        | QueueState::Validating
                        | QueueState::Running
                        | QueueState::AwaitingConfirmation
                        | QueueState::Interrupted
                )
            }) {
                return Err(AppError::new(
                    "busy",
                    doppeldecker_core::i18n::tr(
                        "Realmodus verlangt eine abgearbeitete Queue; offene Einträge zuerst behandeln",
                        "Real mode requires an empty queue; handle open entries first",
                    ),
                ));
            }
            {
                let mut pending = window_state.pending_real.lock_recover();
                if window_state.real_sync_generation.load(Ordering::Acquire) != generation {
                    return Err(AppError::new(
                        "plan_drift",
                        doppeldecker_core::i18n::tr(
                            "Die Realmodus-Vorbereitung wurde inzwischen verworfen",
                            "The real-mode preparation has since been discarded",
                        ),
                    ));
                }
                pending.take();
            }
            let prepared = doppeldecker_core::prepare_local_real_run_for_queue(
                &queue,
                &expand_home_path(&source),
                &expand_home_path(&target),
                options,
                sandbox.as_deref(),
            )
            .map_err(AppError::from)?;
            let preview = prepared.preview().clone();
            let mut pending = window_state.pending_real.lock_recover();
            if window_state.real_sync_generation.load(Ordering::Acquire) != generation {
                return Err(AppError::new(
                    "plan_drift",
                    doppeldecker_core::i18n::tr(
                        "Die Realmodus-Vorbereitung wurde inzwischen verworfen",
                        "The real-mode preparation has since been discarded",
                    ),
                ));
            }
            *pending = Some(prepared);
            Ok(preview)
        })
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) fn discard_real_sync(window: WebviewWindow, state: State<AppState>) {
    let window_state = state.window(window.label());
    crate::queue_runtime::discard_sync_preparation(
        &window_state.pending_real,
        &window_state.real_sync_generation,
    );
}

#[cfg(test)]
pub(crate) fn take_pending_real(
    pending: &Mutex<Option<PreparedLocalRealRun>>,
) -> Result<PreparedLocalRealRun, AppError> {
    pending.lock_recover().take().ok_or_else(|| {
        AppError::new(
            "app",
            "Keine backend-gehaltene Realmodus-Vorbereitung vorhanden",
        )
    })
}

#[tauri::command]
pub(crate) fn run_real_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    state: State<AppState>,
    effects_confirmed: bool,
) -> Result<(), AppError> {
    let label = window.label().to_owned();
    let window_state = state.window(&label);
    // Der Auditpfad kann durch ein ungeeignetes Fensterlabel oder einen
    // Konfigurationsfehler scheitern. Er wird deshalb vollständig bestimmt, bevor
    // die Einmalvorbereitung unter der zentralen Starttransaktion entnommen wird.
    let audit_path =
        app_config_dir(&app)?.join(crate::window_data_file_name("real-runs.jsonl", &label)?);
    operation_queue(&app, &window_state, &label)?;
    let (cancel, prepared, ()) = take_pending_for_operation(
        &state,
        &window_state,
        &window_state.pending_real,
        doppeldecker_core::i18n::tr(
            "Keine backend-gehaltene Realmodus-Vorbereitung vorhanden",
            "No backend-held real-mode preparation available",
        ),
        |_prepared| {
            if !effects_confirmed {
                return Err(AppError::new(
                    "confirmation_mismatch",
                    doppeldecker_core::i18n::tr(
                        "Die angezeigte Sync-Wirkung wurde nicht bestätigt",
                        "The displayed sync effects were not confirmed",
                    ),
                ));
            }
            Ok(())
        },
    )?;
    std::thread::spawn(move || {
        let progress_window = window.clone();
        let mut last = Instant::now();
        let mut terminal_progress = None;
        let result = prepared.confirm_effects(effects_confirmed).and_then(|run| {
            run.execute_with_audit(&audit_path, &cancel, &mut |progress| {
                let terminal = progress.phase == "done" || progress.phase == "cancelled";
                if terminal {
                    terminal_progress = Some(progress.clone());
                } else if last.elapsed().as_millis() >= 50 {
                    last = Instant::now();
                    let _ = crate::emit_to_window(&progress_window, "sync-progress", progress);
                }
            })
        });
        finish_operation(&app, &label, || {
            if let Some(progress) = terminal_progress {
                let _ = crate::emit_to_window(&window, "sync-progress", progress);
            }
            match result {
                Ok(stats) => {
                    let _ = crate::emit_to_window(&window, "sync-done", stats);
                }
                Err(error) => {
                    let _ = crate::emit_to_window(&window, "sync-error", AppError::from(error));
                }
            }
        });
    });
    Ok(())
}
