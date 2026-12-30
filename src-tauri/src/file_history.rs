//! Der Verlauf lebt im ausführenden Fenster. Die WebView erhält nur die
//! Anzeige und eine laufende ID, nie beschreibbare Pfadparameter.
use crate::{AppError, AppState, MutexExt, WindowState};
use doppeldecker_core::{
    file_history::{NameChange, UndoNameChange},
    i18n::tr,
    FileQueueKind, QueueOperation,
};
use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use tauri::{Manager, WebviewWindow};

#[derive(Default)]
pub(crate) struct History(VecDeque<(u64, UndoNameChange)>);

#[derive(serde::Serialize)]
pub(crate) struct UndoSummary {
    id: String,
    original: String,
    current: String,
}

pub(crate) fn remember(window: &WindowState, change: Option<NameChange>) {
    static SEQUENCE: AtomicU64 = AtomicU64::new(1);
    if let Some(record) = change.and_then(NameChange::confirmed) {
        let mut history = window.name_changes.lock_recover();
        history
            .0
            .push_front((SEQUENCE.fetch_add(1, Ordering::Relaxed), record));
        history.0.truncate(20);
    }
}

pub(crate) fn before_move(operation: &QueueOperation) -> Option<NameChange> {
    let QueueOperation::File {
        kind: FileQueueKind::Move,
        items,
        destination,
        expected_conflicts,
        keep_both_targets,
        ..
    } = operation
    else {
        return None;
    };
    // Für Zusammenführungen und teilweise erfolgreiche Stapel gibt es keinen
    // einzelnen verlässlichen Gegenauftrag. Echte Transfers über Volumes erhalten
    // eine neue Objekt-ID und fallen ebenfalls aus der Auswahl.
    let [single] = items.as_slice() else {
        return None;
    };
    if !expected_conflicts.is_empty() || !keep_both_targets.is_empty() {
        return None;
    }
    let from = Path::new(single);
    NameChange::capture(
        from,
        &Path::new(destination).join(from.file_name()?),
        &crate::sandbox_root().ok()?,
    )
}

#[tauri::command]
pub(crate) fn list_name_changes(
    window: WebviewWindow,
    state: tauri::State<'_, AppState>,
) -> Vec<UndoSummary> {
    state
        .window(window.label())
        .name_changes
        .lock_recover()
        .0
        .iter()
        .map(|(id, item)| UndoSummary {
            id: id.to_string(),
            original: item.original().to_string_lossy().into_owned(),
            current: item.current().to_string_lossy().into_owned(),
        })
        .collect()
}

#[tauri::command]
pub(crate) async fn undo_name_change(
    app: tauri::AppHandle,
    window: WebviewWindow,
    id: String,
) -> Result<(), AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let label = window.label();
        let state = app.state::<AppState>().window(label);
        crate::with_reserved_operation(&app, label, &state, || {
            // Entnahme vor dem Schreibversuch. Ein unklarer Ausgang ist nie
            // die Erlaubnis für einen zweiten Versuch mit derselben ID.
            let record = {
                let mut history = state.name_changes.lock_recover();
                let index = history.0.iter().position(|(key, _)| key.to_string() == id);
                index.and_then(|i| history.0.remove(i))
            }
            .ok_or_else(|| {
                AppError::new(
                    "not_found",
                    tr(
                        "Dieser Rückweg ist abgelaufen.",
                        "This undo action expired.",
                    ),
                )
            })?;
            record
                .1
                .restore(&crate::sandbox_root()?)
                .map_err(AppError::from)
        })
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}
