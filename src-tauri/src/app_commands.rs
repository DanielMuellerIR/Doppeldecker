//! Allgemeine App-Metadaten und laufende Arbeiten beim Beenden.

use std::sync::atomic::Ordering;

use crate::AppState;

pub(crate) struct ExitActivity {
    pub(crate) active_windows: Vec<String>,
    pub(crate) profile_transaction_active: bool,
    pub(crate) cli_install_active: bool,
}

impl ExitActivity {
    pub(crate) fn must_prevent_exit(&self) -> bool {
        self.profile_transaction_active
            || self.cli_install_active
            || !self.active_windows.is_empty()
    }
}

/// Unter dem geschlossenen Exit-Gate zählen die laufenden Worker. Persistierte
/// Queue-Einträge, ruhende Vorschauen und Provider-Sitzungen besitzen keinen Worker.
pub(crate) fn assess_app_exit(state: &AppState) -> ExitActivity {
    let mut active_windows: Vec<_> = state
        .window_labels()
        .into_iter()
        .filter(|label| state.window(label).has_active_operation())
        .collect();
    active_windows.sort();
    ExitActivity {
        active_windows,
        profile_transaction_active: state.profile_transaction_active.load(Ordering::Acquire),
        cli_install_active: crate::cli_setup::cli_install_active(state),
    }
}

/// Produktversion (aus `Cargo.toml`), damit die Oberfläche sie anzeigen kann, ohne
/// die Nummer doppelt zu pflegen. Das Frontend zeigt sie klein im Fensterkopf.
#[tauri::command]
pub(crate) fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// Persistiert eine geheimnisfreie Fehlerklasse für spätere Diagnose. Der eigentliche
/// Fehlertext bleibt bewusst draußen, weil Providerantworten sensible Werte enthalten
/// können.
#[tauri::command]
pub(crate) fn record_app_error(
    app: tauri::AppHandle,
    context: String,
    code: Option<String>,
) -> Result<(), crate::AppError> {
    crate::app_support::record_app_error(&app, &context, code.as_deref())
}
