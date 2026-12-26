//! Fenster- und panegebundene Laufzeit für lesende Ordnergrößen.
//!
//! Die eigentliche Rekursion, Parallelisierung und der Sitzungscache leben im Core.
//! Diese Tauri-Schicht bindet einen Lauf an das auslösende Fenster und genau eine
//! Pane, prüft den sichtbaren Elternbestand frisch und sendet Resultate nur an dieses
//! Fenster. Sie benutzt absichtlich weder die Operations-Queue noch `active_cancel`:
//! Ordnergrößen sind reine Leseoperationen und dürfen Dateioperationen nicht sperren.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use doppeldecker_core::i18n::{is_en, tr};
use doppeldecker_core::vfs::CompleteDirectoryListing;
use doppeldecker_core::{
    Cancel, DirectorySizeMode, DirectorySizeResult, DirectorySizeSession, DirectorySizeStats, Vfs,
};
use tauri::{Manager, State};

use crate::bidirectional_commands::BidirectionalEndpointRequest;
use crate::read_endpoint::{
    endpoint_is_current, resolve_read_endpoint, EndpointContext, EndpointIdentity,
};
use crate::{AppError, AppState, MutexExt};

const RESULT_EVENT: &str = "directory-size-result";
const DONE_EVENT: &str = "directory-size-done";
const ERROR_EVENT: &str = "directory-size-error";
const MAX_REQUESTED_FOLDERS: usize = 20_000;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct PaneKey {
    window_label: String,
    side: String,
}

struct ActiveRun {
    run_id: u64,
    cancel: Cancel,
}

struct CachedSession {
    identity: EndpointIdentity,
    /// Zusätzlich zur Profil-ID bindet die Arc-Identität die konkrete lebende
    /// Provider-Verbindung. Nach Profiländerung oder Eject kann eine neue Sitzung
    /// wieder bei Generation 1 beginnen und darf dennoch nie den alten Cache nutzen.
    vfs: Arc<dyn Vfs>,
    session: Arc<DirectorySizeSession>,
}

#[derive(Default)]
struct PaneRuntime {
    cache: Option<CachedSession>,
    active: Option<ActiveRun>,
}

/// Eigene Laufzeit statt zusätzlicher Felder im prozessweiten Mutationszustand.
/// Der Schlüssel enthält bereits heute das Fensterlabel, damit ein zweites Fenster
/// weder Cache noch Abbruchsignal einer gleichnamigen Pane teilt.
pub(crate) struct DirectorySizeRuntime {
    panes: Mutex<HashMap<PaneKey, PaneRuntime>>,
    next_run_id: AtomicU64,
}

impl Default for DirectorySizeRuntime {
    fn default() -> Self {
        Self {
            panes: Mutex::new(HashMap::new()),
            next_run_id: AtomicU64::new(1),
        }
    }
}

impl DirectorySizeRuntime {
    fn reserve(&self, key: PaneKey) -> (u64, Cancel) {
        let run_id = self.next_run_id.fetch_add(1, Ordering::Relaxed);
        let cancel = Cancel::new();
        let mut panes = self.panes.lock_recover();
        let slot = panes.entry(key).or_default();
        if let Some(previous) = slot.active.replace(ActiveRun {
            run_id,
            cancel: cancel.clone(),
        }) {
            previous.cancel.cancel();
        }
        (run_id, cancel)
    }

    fn bind_session(
        &self,
        key: &PaneKey,
        run_id: u64,
        identity: EndpointIdentity,
        vfs: Arc<dyn Vfs>,
    ) -> Option<Arc<DirectorySizeSession>> {
        let mut panes = self.panes.lock_recover();
        let slot = panes.get_mut(key)?;
        if slot
            .active
            .as_ref()
            .is_none_or(|active| active.run_id != run_id)
        {
            return None;
        }
        if let Some(cache) = &slot.cache {
            if cache.identity == identity
                && (matches!(identity, EndpointIdentity::Local) || Arc::ptr_eq(&cache.vfs, &vfs))
            {
                return Some(Arc::clone(&cache.session));
            }
        }
        let session = Arc::new(DirectorySizeSession::new(Arc::clone(&vfs)));
        slot.cache = Some(CachedSession {
            identity,
            vfs,
            session: Arc::clone(&session),
        });
        Some(session)
    }

    fn cancel(&self, key: &PaneKey) {
        if let Some(active) = self
            .panes
            .lock_recover()
            .get_mut(key)
            .and_then(|slot| slot.active.take())
        {
            active.cancel.cancel();
        }
    }

    fn is_current(&self, key: &PaneKey, run_id: u64) -> bool {
        self.panes
            .lock_recover()
            .get(key)
            .and_then(|slot| slot.active.as_ref())
            .is_some_and(|active| active.run_id == run_id)
    }

    /// Entfernt nur den Lauf, der tatsächlich endet. Ein inzwischen gestarteter
    /// Nachfolger behält sein eigenes Abbruchsignal und seine eigene Lauf-ID.
    fn finish(&self, key: &PaneKey, run_id: u64) -> bool {
        let mut panes = self.panes.lock_recover();
        let Some(slot) = panes.get_mut(key) else {
            return false;
        };
        if slot
            .active
            .as_ref()
            .is_none_or(|active| active.run_id != run_id)
        {
            return false;
        }
        slot.active.take();
        true
    }
}

#[derive(Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct DirectorySizeRequest {
    side: String,
    endpoint: BidirectionalEndpointRequest,
    names: Vec<String>,
    session_generation: Option<u64>,
    recalculate: bool,
    client_token: u64,
}

#[derive(serde::Serialize)]
pub(crate) struct DirectorySizeStarted {
    run_id: u64,
}

#[derive(Clone, serde::Serialize)]
struct DirectorySizeResultEvent {
    side: String,
    run_id: u64,
    client_token: u64,
    parent: String,
    name: String,
    result: DirectorySizeResult,
}

#[derive(Clone, serde::Serialize)]
struct DirectorySizeDoneEvent {
    side: String,
    run_id: u64,
    client_token: u64,
    parent: String,
    stats: DirectorySizeStats,
}

#[derive(Clone, serde::Serialize)]
struct DirectorySizeErrorEvent {
    side: String,
    run_id: u64,
    client_token: u64,
    parent: String,
    error: AppError,
}

fn validate_side(side: &str) -> Result<(), AppError> {
    if matches!(side, "left" | "right") {
        Ok(())
    } else {
        Err(AppError::new(
            "invalid_input",
            tr(
                "Ordnergrößen benötigen die Pane 'left' oder 'right'",
                "Folder sizes require the 'left' or 'right' pane",
            ),
        ))
    }
}

fn validate_requested_name(name: &str) -> bool {
    !name.is_empty()
        && !name.contains('\0')
        && Path::new(name).file_name().and_then(|value| value.to_str()) == Some(name)
}

fn select_requested_folders(
    parent: &Path,
    names: &[String],
    listing: CompleteDirectoryListing,
) -> Result<Vec<(String, PathBuf)>, AppError> {
    if names.is_empty() || names.len() > MAX_REQUESTED_FOLDERS {
        return Err(AppError::new(
            "invalid_input",
            if is_en() {
                format!("A folder size run requires 1 to {MAX_REQUESTED_FOLDERS} folders")
            } else {
                format!("Ein Ordnergrößenlauf braucht 1 bis {MAX_REQUESTED_FOLDERS} Ordner")
            },
        ));
    }
    let mut requested = HashSet::new();
    for name in names {
        if !validate_requested_name(name) {
            return Err(AppError::new(
                "invalid_input",
                tr(
                    "Ordnergrößen akzeptieren nur einzelne, eindeutig dekodierte Namen",
                    "Folder sizes only accept single, uniquely decoded names",
                ),
            ));
        }
        requested.insert(name.clone());
    }

    let mut found = HashMap::new();
    for listed in listing.entries {
        if !requested.contains(&listed.entry.name) || !listed.safely_decoded {
            continue;
        }
        if !listed.entry.is_dir || listed.entry.is_symlink {
            return Err(AppError::new(
                "invalid_input",
                if is_en() {
                    format!("{} is not a real folder", listed.entry.name)
                } else {
                    format!("{} ist kein echter Ordner", listed.entry.name)
                },
            ));
        }
        let child = if doppeldecker_core::path::is_remote_absolute(parent) && !parent.is_absolute()
        {
            doppeldecker_core::path::join_remote_path(parent, &listed.entry.name)
        } else {
            parent.join(&listed.entry.name)
        };
        if found.insert(listed.entry.name.clone(), child).is_some() {
            return Err(AppError::new(
                "invalid_data",
                if is_en() {
                    format!(
                        "Folder name {} is not unique in the listing",
                        listed.entry.name
                    )
                } else {
                    format!(
                        "Ordnername {} ist im Listing nicht eindeutig",
                        listed.entry.name
                    )
                },
            ));
        }
    }
    if found.len() != requested.len() {
        return Err(AppError::new(
            "plan_drift",
            tr(
                "Mindestens ein angeforderter Ordner fehlt im frischen Elternlisting",
                "At least one requested folder is missing from the fresh parent listing",
            ),
        ));
    }
    let mut selected: Vec<_> = requested
        .into_iter()
        .map(|name| {
            let path = found
                .remove(&name)
                .expect("geprüfter Ordner fehlt in der Ergebnismenge");
            (name, path)
        })
        .collect();
    selected.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(selected)
}

fn emit_error(
    window: &tauri::WebviewWindow,
    key: &PaneKey,
    run_id: u64,
    client_token: u64,
    parent: &str,
    error: AppError,
) {
    let _ = crate::emit_to_window(
        window,
        ERROR_EVENT,
        DirectorySizeErrorEvent {
            side: key.side.clone(),
            run_id,
            client_token,
            parent: parent.to_string(),
            error,
        },
    );
}

fn run_measurement(
    window: tauri::WebviewWindow,
    key: PaneKey,
    request: DirectorySizeRequest,
    context: EndpointContext,
    run_id: u64,
    session: Arc<DirectorySizeSession>,
    cancel: Cancel,
) {
    let app = window.app_handle().clone();
    let parent_display = context.parent.to_string_lossy().into_owned();
    let selected = if context.sftp.is_some() {
        let paths = request
            .names
            .iter()
            .map(|name| doppeldecker_core::path::join_remote_path(&context.parent, name))
            .collect::<Vec<_>>();
        doppeldecker_core::sftp::validate_interactive_content_selection(&context.parent, &paths)
            .map(|_| request.names.iter().cloned().zip(paths).collect())
            .map_err(AppError::from)
    } else {
        context
            .vfs
            .list_complete(&context.parent)
            .map_err(AppError::from)
            .and_then(|listing| select_requested_folders(&context.parent, &request.names, listing))
    };
    let selected = match selected {
        Ok(selected) => selected,
        Err(error) => {
            let state = app.state::<AppState>();
            let endpoint_current = endpoint_is_current(&state, &context.identity, &context.vfs);
            if state.directory_sizes.finish(&key, run_id) {
                emit_error(
                    &window,
                    &key,
                    run_id,
                    request.client_token,
                    &parent_display,
                    if endpoint_current {
                        error
                    } else {
                        AppError::new(
                            "plan_drift",
                            tr(
                                "Die Remote-Sitzung wechselte während der Ordnerauswahl",
                                "The remote session changed while selecting folders",
                            ),
                        )
                    },
                );
            }
            return;
        }
    };

    let state = app.state::<AppState>();
    if !endpoint_is_current(&state, &context.identity, &context.vfs) {
        if state.directory_sizes.finish(&key, run_id) {
            emit_error(
                &window,
                &key,
                run_id,
                request.client_token,
                &parent_display,
                AppError::new(
                    "plan_drift",
                    tr(
                        "Die Remote-Sitzung wechselte während der Ordnerauswahl",
                        "The remote session changed while selecting folders",
                    ),
                ),
            );
        }
        return;
    }
    let names_by_path: HashMap<_, _> = selected
        .iter()
        .map(|(name, path)| (path.clone(), name.clone()))
        .collect();
    let paths: Vec<_> = selected.into_iter().map(|(_, path)| path).collect();
    let mode = if request.recalculate {
        DirectorySizeMode::Recalculate
    } else {
        DirectorySizeMode::UseCache
    };
    let mut generation_drift = false;
    let mut on_result = |result: &DirectorySizeResult| {
        let state = app.state::<AppState>();
        if !state.directory_sizes.is_current(&key, run_id) {
            return;
        }
        if !endpoint_is_current(&state, &context.identity, &context.vfs) {
            generation_drift = true;
            cancel.cancel();
            return;
        }
        let Some(name) = names_by_path.get(&result.path) else {
            return;
        };
        let _ = crate::emit_to_window(
            &window,
            RESULT_EVENT,
            DirectorySizeResultEvent {
                side: key.side.clone(),
                run_id,
                client_token: request.client_token,
                parent: parent_display.clone(),
                name: name.clone(),
                result: result.clone(),
            },
        );
    };
    let measured = if let Some(sftp) = &context.sftp {
        sftp.measure_interactive_directory_sizes(
            &context.parent,
            &request.names,
            &cancel,
            &mut on_result,
        )
        .map_err(AppError::from)
    } else {
        Ok(session.measure(&paths, mode, &cancel, &mut on_result))
    };
    let stats = match measured {
        Ok(stats) => stats,
        Err(error) => {
            let state = app.state::<AppState>();
            if state.directory_sizes.finish(&key, run_id) {
                emit_error(
                    &window,
                    &key,
                    run_id,
                    request.client_token,
                    &parent_display,
                    error,
                );
            }
            return;
        }
    };
    let state = app.state::<AppState>();
    if !state.directory_sizes.finish(&key, run_id) {
        return;
    }
    if generation_drift || !endpoint_is_current(&state, &context.identity, &context.vfs) {
        emit_error(
            &window,
            &key,
            run_id,
            request.client_token,
            &parent_display,
            AppError::new(
                "plan_drift",
                tr(
                    "Die Remote-Sitzung wechselte während der Größenberechnung",
                    "The remote session changed while calculating folder sizes",
                ),
            ),
        );
        return;
    }
    let _ = crate::emit_to_window(
        &window,
        DONE_EVENT,
        DirectorySizeDoneEvent {
            side: key.side,
            run_id,
            client_token: request.client_token,
            parent: parent_display,
            stats,
        },
    );
}

#[tauri::command]
pub(crate) fn start_directory_sizes(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    state: State<AppState>,
    request: DirectorySizeRequest,
) -> Result<DirectorySizeStarted, AppError> {
    validate_side(&request.side)?;
    let key = PaneKey {
        window_label: window.label().to_string(),
        side: request.side.clone(),
    };
    // Die Reservierung folgt der IPC-Reihenfolge. Auch ein noch auf seinen
    // Endpunkt wartender Start ist dadurch sofort abbrechbar.
    let (run_id, cancel) = state.directory_sizes.reserve(key.clone());
    let thread_key = key.clone();
    let spawn = std::thread::Builder::new()
        .name(format!("directory-size-{}-{run_id}", request.side))
        .spawn(move || {
            if cancel.is_cancelled() {
                return;
            }
            let state = app.state::<AppState>();
            let context = match resolve_read_endpoint(
                &app,
                &state,
                &request.endpoint,
                request.session_generation,
            ) {
                Ok(context) => context,
                Err(error) => {
                    if state.directory_sizes.finish(&thread_key, run_id) {
                        emit_error(
                            &window,
                            &thread_key,
                            run_id,
                            request.client_token,
                            request.endpoint.root(),
                            error,
                        );
                    }
                    return;
                }
            };
            let Some(session) = state.directory_sizes.bind_session(
                &thread_key,
                run_id,
                context.identity.clone(),
                Arc::clone(&context.vfs),
            ) else {
                return;
            };
            run_measurement(
                window, thread_key, request, context, run_id, session, cancel,
            )
        });
    if let Err(error) = spawn {
        state.directory_sizes.finish(&key, run_id);
        return Err(AppError::new(
            "io",
            if is_en() {
                format!("Could not start the folder size thread: {error}")
            } else {
                format!("Ordnergrößen-Thread konnte nicht gestartet werden: {error}")
            },
        ));
    }
    Ok(DirectorySizeStarted { run_id })
}

#[tauri::command]
pub(crate) fn cancel_directory_sizes(
    window: tauri::WebviewWindow,
    state: State<AppState>,
    side: String,
) -> Result<(), AppError> {
    validate_side(&side)?;
    state.directory_sizes.cancel(&PaneKey {
        window_label: window.label().to_string(),
        side,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_endpoint::provider_connection_is_current;
    use doppeldecker_core::vfs::ProofListEntry;
    use doppeldecker_core::{Entry, LocalVfs};

    fn directory(name: &str) -> ProofListEntry {
        ProofListEntry {
            raw_name: name.as_bytes().to_vec(),
            entry: Entry {
                name: name.to_string(),
                is_dir: true,
                is_file: false,
                is_symlink: false,
                size: 0,
                mtime: Some(0),
                created: None,
                extension: None,
                owner: None,
                group: None,
                mode: None,
                device: None,
                inode: None,
                inode_high: None,
                hard_links: None,
            },
            safely_decoded: true,
            provider_token: None,
        }
    }

    #[test]
    fn directory_size_requests_match_the_browser_wire_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/directory-size-wire.json"))
                .unwrap();
        let local: DirectorySizeRequest = serde_json::from_value(fixture["local"].clone()).unwrap();
        assert_eq!(local.side, "left");
        assert_eq!(
            local.endpoint,
            BidirectionalEndpointRequest::Local {
                root: "/mock/quelle".into(),
            }
        );
        assert_eq!(local.names, ["Bilder"]);
        assert_eq!(local.session_generation, None);
        assert!(!local.recalculate);
        assert_eq!(local.client_token, 3);

        let remote: DirectorySizeRequest =
            serde_json::from_value(fixture["remote"].clone()).unwrap();
        assert_eq!(remote.side, "left");
        assert_eq!(
            remote.endpoint,
            BidirectionalEndpointRequest::Sftp {
                profile_id: "mock_sftp".into(),
                profile_revision: Some(11),
                root: "/".into(),
            }
        );
        assert_eq!(remote.names, ["remote"]);
        assert_eq!(remote.session_generation, Some(1));
        assert!(!remote.recalculate);
        assert_eq!(remote.client_token, 4);

        // Serde akzeptiert die beiden Option-Felder auch ohne Wert. Die
        // Remote-Sitzungsbindung verlangt anschließend weiterhin beides.
        for provider in ["sftp", "ftps", "webdav", "smb"] {
            for explicit_null in [false, true] {
                let mut value = fixture["remote"].clone();
                value["endpoint"]["provider"] = provider.into();
                for (object, field) in [("/endpoint", "profileRevision"), ("", "sessionGeneration")]
                {
                    let fields = value.pointer_mut(object).unwrap().as_object_mut().unwrap();
                    if explicit_null {
                        fields.insert(field.into(), serde_json::Value::Null);
                    } else {
                        fields.remove(field);
                    }
                }
                let request: DirectorySizeRequest = serde_json::from_value(value).unwrap();
                let endpoint = serde_json::to_value(request.endpoint).unwrap();
                assert_eq!(endpoint["provider"], provider);
                assert_eq!(endpoint["profileId"], "mock_sftp");
                assert_eq!(endpoint["profileRevision"], serde_json::Value::Null);
                assert_eq!(request.session_generation, None);
            }
        }

        let mut malformed = fixture["remote"].clone();
        let fields = malformed["endpoint"].as_object_mut().unwrap();
        let id = fields.remove("profileId").unwrap();
        fields.insert("profile_id".into(), id);
        assert!(serde_json::from_value::<DirectorySizeRequest>(malformed).is_err());

        let mut additional_fields = fixture["local"].clone();
        additional_fields["endpoint"]["profileId"] = "ignoriert".into();
        additional_fields["extraField"] = true.into();
        let request: DirectorySizeRequest = serde_json::from_value(additional_fields).unwrap();
        assert_eq!(request.endpoint, local.endpoint);
    }

    #[test]
    fn auswahl_nimmt_nur_frisch_belegte_echte_ordner() {
        let listing = CompleteDirectoryListing {
            entries: vec![directory("B"), directory("A")],
            provider_token: None,
            complete: true,
        };
        let selected = select_requested_folders(
            Path::new("/daten"),
            &["B".to_string(), "A".to_string()],
            listing,
        )
        .unwrap();

        assert_eq!(
            selected,
            vec![
                ("A".to_string(), PathBuf::from("/daten/A")),
                ("B".to_string(), PathBuf::from("/daten/B")),
            ]
        );
    }

    #[test]
    fn auswahl_lehnt_pfadbestandteile_und_unsichere_namen_ab() {
        let mut unsafe_entry = directory("Fotos");
        unsafe_entry.safely_decoded = false;
        let listing = CompleteDirectoryListing {
            entries: vec![unsafe_entry],
            provider_token: None,
            complete: true,
        };
        assert!(select_requested_folders(
            Path::new("/daten"),
            &["../Fotos".to_string()],
            listing.clone(),
        )
        .is_err());
        assert!(
            select_requested_folders(Path::new("/daten"), &["Fotos".to_string()], listing,)
                .is_err()
        );
    }

    #[test]
    fn neue_provider_verbindung_verwirft_cache_auch_bei_gleicher_generation() {
        let runtime = DirectorySizeRuntime::default();
        let key = PaneKey {
            window_label: "fenster-1".to_string(),
            side: "left".to_string(),
        };
        let identity = EndpointIdentity::Sftp {
            profile_id: "profil-1".to_string(),
            generation: 1,
        };
        let first_vfs: Arc<dyn Vfs> = Arc::new(LocalVfs::new());
        let second_vfs: Arc<dyn Vfs> = Arc::new(LocalVfs::new());

        let (first_id, _) = runtime.reserve(key.clone());
        let first_session = runtime
            .bind_session(&key, first_id, identity.clone(), Arc::clone(&first_vfs))
            .unwrap();
        let (reused_id, _) = runtime.reserve(key.clone());
        let reused_session = runtime
            .bind_session(&key, reused_id, identity.clone(), first_vfs)
            .unwrap();
        assert!(Arc::ptr_eq(&first_session, &reused_session));

        let (replaced_id, _) = runtime.reserve(key.clone());
        let replaced_session = runtime
            .bind_session(&key, replaced_id, identity, second_vfs)
            .unwrap();
        assert!(!Arc::ptr_eq(&first_session, &replaced_session));
    }

    #[test]
    fn spaete_endpunktaufloesung_kann_keinen_neuen_lauf_verdraengen() {
        let runtime = DirectorySizeRuntime::default();
        let key = PaneKey {
            window_label: "fenster-1".to_string(),
            side: "left".to_string(),
        };
        let (cancelled_id, cancelled) = runtime.reserve(key.clone());
        runtime.cancel(&key);
        let (replaced_id, replaced) = runtime.reserve(key.clone());
        let (current_id, current) = runtime.reserve(key.clone());
        let vfs: Arc<dyn Vfs> = Arc::new(LocalVfs::new());
        for run_id in [cancelled_id, replaced_id] {
            assert!(runtime
                .bind_session(&key, run_id, EndpointIdentity::Local, Arc::clone(&vfs))
                .is_none());
            assert!(!runtime.finish(&key, run_id));
        }
        assert!(cancelled.is_cancelled());
        assert!(replaced.is_cancelled());
        assert!(!current.is_cancelled());
        assert!(runtime
            .bind_session(&key, current_id, EndpointIdentity::Local, vfs)
            .is_some());
        assert!(runtime.finish(&key, current_id));
    }

    #[test]
    fn neue_provider_verbindung_ist_auch_bei_gleicher_generation_nicht_aktuell() {
        let first = Arc::new(LocalVfs::new());
        let replacement = Arc::new(LocalVfs::new());
        let held_vfs: Arc<dyn Vfs> = first.clone();

        assert!(provider_connection_is_current(
            Some(first.clone()),
            &held_vfs,
            1,
            |_| 1,
        ));
        assert!(!provider_connection_is_current(
            Some(replacement),
            &held_vfs,
            1,
            |_| 1,
        ));
        assert!(!provider_connection_is_current(
            Some(first),
            &held_vfs,
            1,
            |_| 2,
        ));
    }
}
