//! Fenstereigener, lesender Analyseworker. Die Dateioperationsqueue bleibt unabhängig.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use doppeldecker_core::file_analysis::{
    analyze_files, AnalysisRequest, AnalysisResult, AnalysisStats,
};
use doppeldecker_core::i18n::tr;
use doppeldecker_core::Cancel;
use tauri::{State, WebviewWindow};

use crate::{sandbox_root, AppError, MutexExt};

type Runs = Arc<Mutex<HashMap<String, (u64, Cancel)>>>;

#[derive(Default)]
pub(crate) struct FileAnalysisState(Runs);

struct Lease {
    runs: Runs,
    label: String,
    cancel: Cancel,
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.runs.lock_recover().remove(&self.label);
    }
}

impl FileAnalysisState {
    fn reserve(&self, label: &str, token: u64) -> Result<Lease, AppError> {
        let mut runs = self.0.lock_recover();
        if runs.contains_key(label) {
            return Err(AppError::new(
                "busy",
                tr(
                    "Die vorherige Dateianalyse endet noch",
                    "The previous file analysis is still finishing",
                ),
            ));
        }
        let cancel = Cancel::new();
        runs.insert(label.to_owned(), (token, cancel.clone()));
        Ok(Lease {
            runs: self.0.clone(),
            label: label.to_owned(),
            cancel,
        })
    }

    pub(crate) fn cancel(&self, label: &str, token: Option<u64>) {
        if let Some((active, cancel)) = self.0.lock_recover().get(label) {
            if token.is_none_or(|token| token == *active) {
                cancel.cancel();
            }
        }
    }
}

#[derive(Clone, serde::Serialize)]
struct Progress {
    client_token: u64,
    stats: AnalysisStats,
}

#[tauri::command]
pub(crate) async fn analyze_files_in_window(
    window: WebviewWindow,
    state: State<'_, FileAnalysisState>,
    request: AnalysisRequest,
    client_token: u64,
) -> Result<AnalysisResult, AppError> {
    let lease = state.reserve(window.label(), client_token)?;
    tauri::async_runtime::spawn_blocking(move || {
        let sandbox = sandbox_root()?;
        let mut last_sent = None::<Instant>;
        let result = analyze_files(request, sandbox.as_deref(), &lease.cancel, &mut |stats| {
            let now = Instant::now();
            if last_sent
                .is_none_or(|previous| now.duration_since(previous) >= Duration::from_millis(180))
            {
                last_sent = Some(now);
                let _ = crate::emit_to_window(
                    &window,
                    "analysis-progress",
                    Progress {
                        client_token,
                        stats,
                    },
                );
            }
        });
        // Auch beim Panic verlässt der Lauf ausschließlich seinen eigenen Slot.
        drop(lease);
        result.map_err(AppError::from)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Hintergrundanalyse unerwartet beendet",
                "File analysis worker ended unexpectedly",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) fn cancel_file_analysis(
    window: WebviewWindow,
    state: State<'_, FileAnalysisState>,
    client_token: u64,
) {
    state.cancel(window.label(), Some(client_token));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn abbruch_und_slot_sind_fenster_und_laufgebunden() {
        let state = FileAnalysisState::default();
        let first = state.reserve("main", 1).unwrap();
        let other = state.reserve("window-1", 1).unwrap();
        assert!(state.reserve("main", 2).is_err());
        state.cancel("main", Some(2));
        assert!(!first.cancel.is_cancelled());
        state.cancel("main", Some(1));
        assert!(first.cancel.is_cancelled());
        assert!(!other.cancel.is_cancelled());
        drop(first);
        let replacement = state.reserve("main", 2).unwrap();
        state.cancel("main", Some(1));
        assert!(!replacement.cancel.is_cancelled());
    }
}
