//! Lesende Bestandsaufnahme und gezielte Ablaufbereinigung für die Einstellungen.
//! Bereinigung von Queue, Sicherungen und Arbeitskopien bleibt in ihren Fachdialogen.

use std::{path::PathBuf, time::SystemTime};

use doppeldecker_core::{
    i18n::tr,
    remote_snapshot::{cleanup_snapshot_cache, inspect_snapshot_cache, SnapshotCacheUsage},
};
use serde::{Deserialize, Serialize};
use tauri::{Manager, WebviewWindow};

use crate::{sandbox_root, AppError, AppState, MutexExt};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StorageCacheKind {
    Opened,
    Diff,
    Preview,
    Archive,
}

impl StorageCacheKind {
    const ALL: [Self; 4] = [Self::Opened, Self::Diff, Self::Preview, Self::Archive];

    fn dir(self) -> &'static str {
        match self {
            Self::Opened => "remote-snapshots",
            Self::Diff => "diff-snapshots",
            Self::Preview => "preview-snapshots",
            Self::Archive => "archive-snapshots",
        }
    }

    fn require_cleanup(self) -> Result<(), AppError> {
        if matches!(self, Self::Archive) {
            // Die Queue kann diese Dateien nach dem Beenden und einem Neustart
            // referenzieren, also auch in Abwesenheit eines laufenden Lesers.
            return Err(AppError::new(
                "unsupported",
                tr(
                    "Archivkopien werden zusammen mit ihren Aufträgen verwaltet.",
                    "Archive snapshots are managed with their transfers.",
                ),
            ));
        }
        Ok(())
    }
}

struct CacheLocation {
    root: PathBuf,
    sandbox: Option<PathBuf>,
}

fn cache_location(app: &tauri::AppHandle) -> Result<CacheLocation, AppError> {
    let sandbox = sandbox_root()?;
    let root = match sandbox.as_ref() {
        Some(anchor) => anchor.join("app-config/cache"),
        None => app.path().app_cache_dir().map_err(AppError::from)?,
    };
    Ok(CacheLocation { root, sandbox })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StorageCacheRow {
    kind: StorageCacheKind,
    usage: Result<SnapshotCacheUsage, AppError>,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct QueueUsage {
    review_operations: usize,
    temp_paths: usize,
    backup_paths: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StorageOverview {
    caches: Vec<StorageCacheRow>,
    remote_edits: usize,
    queue: Option<QueueUsage>,
}

#[tauri::command]
pub(crate) async fn inspect_storage(
    app: tauri::AppHandle,
    window: WebviewWindow,
) -> Result<StorageOverview, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let location = cache_location(&app)?;
        let window_state = app.state::<AppState>().window(window.label());
        // Der abrufende Dialog startet keine Queue und öffnet keinen Server.
        let remote_edits = window_state.remote_edits.lock_recover().len();
        let queue = crate::queue_runtime::ready_queue_snapshot(&window_state).map(|snapshot| {
            let mut usage = QueueUsage::default();
            for entry in snapshot.entries {
                if entry.recovery_reason().is_some() {
                    usage.review_operations += 1;
                    usage.temp_paths += entry.temp_recovery_paths.len();
                    usage.backup_paths += entry.retained_backup_paths.len();
                }
            }
            usage
        });
        let now = SystemTime::now();
        let caches = StorageCacheKind::ALL
            .into_iter()
            .map(|kind| StorageCacheRow {
                kind,
                usage: inspect_snapshot_cache(
                    &location.root.join(kind.dir()),
                    location.sandbox.as_deref(),
                    now,
                )
                .map_err(AppError::from),
            })
            .collect();
        Ok(StorageOverview {
            caches,
            remote_edits,
            queue,
        })
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) async fn cleanup_storage_cache(
    app: tauri::AppHandle,
    kind: StorageCacheKind,
) -> Result<u64, AppError> {
    kind.require_cleanup()?;
    tauri::async_runtime::spawn_blocking(move || {
        let location = cache_location(&app)?;
        cleanup_snapshot_cache(
            &location.root.join(kind.dir()),
            location.sandbox.as_deref(),
            SystemTime::now(),
        )
        .map_err(AppError::from)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bereinigung_akzeptiert_nur_zugeordnete_cache_kategorien() {
        for kind in ["opened", "diff", "preview"] {
            let category: StorageCacheKind =
                serde_json::from_value(serde_json::json!(kind)).unwrap();
            assert!(category.require_cleanup().is_ok());
        }
        assert_eq!(
            StorageCacheKind::Archive
                .require_cleanup()
                .unwrap_err()
                .code,
            "unsupported"
        );
        assert!(
            serde_json::from_value::<StorageCacheKind>(serde_json::json!("../remote-edits"))
                .is_err()
        );
    }
}
