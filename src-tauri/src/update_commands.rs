use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use tauri::{Manager, State, WebviewWindow};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{finish_operation, operation_queue, reserve_operation, AppError, AppState, MutexExt};

const UPDATE_TIMEOUT: Duration = Duration::from_secs(30);

/// Ein geprüfter Release bleibt absichtlich nur im Speicher und gehört genau dem
/// Fenster, das ihn angefordert hat. Download-URL, Signatur und Zielart können so
/// weder vom Frontend erfunden noch über einen Neustart hinweg wiederverwendet werden.
#[derive(Default)]
pub(crate) struct UpdateState {
    inner: Mutex<UpdateStateInner>,
}

#[derive(Default)]
struct UpdateStateInner {
    pending: HashMap<String, PreparedUpdate>,
    busy: HashSet<String>,
    /// Download und Austausch betreffen dieselbe installierte App. Deshalb darf
    /// unabhängig vom Fensterlabel genau ein Installationslauf aktiv sein.
    installing_owner: Option<String>,
    /// Jede erfolgreiche Installation entwertet alle früher ausgegebenen Funde.
    /// Die Generation macht diese Grenze auch für verspätete Fensterantworten
    /// eindeutig, selbst wenn deren lokale Dialoge noch sichtbar sind.
    generation: u64,
}

struct PreparedUpdate {
    generation: u64,
    #[cfg(not(target_os = "linux"))]
    update: Update,
    #[cfg(target_os = "linux")]
    offer: crate::linux_feed::Offer,
    #[cfg(target_os = "linux")]
    deb_update: Option<Update>,
}

impl PreparedUpdate {
    fn version(&self) -> &str {
        #[cfg(not(target_os = "linux"))]
        return &self.update.version;
        #[cfg(target_os = "linux")]
        return &self.offer.version;
    }
}

#[derive(Serialize)]
pub(crate) struct UpdateCheck {
    available: bool,
    current_version: String,
    version: Option<String>,
    notes: Option<String>,
    date: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct PreparedUpdateStatus {
    available: bool,
    version: Option<String>,
}

#[derive(Clone, Serialize)]
struct UpdateProgress {
    downloaded: u64,
    total: Option<u64>,
}

fn updater_error(context: &str, error: impl std::fmt::Display) -> AppError {
    AppError::new("update_failed", format!("{context}: {error}"))
}

fn begin(state: &UpdateState, label: &str) -> Result<u64, AppError> {
    let mut inner = state.inner.lock_recover();
    if inner.installing_owner.is_some() || !inner.busy.is_empty() {
        return Err(AppError::new(
            "busy",
            doppeldecker_core::i18n::tr(
                "In einem anderen Fenster läuft bereits eine Update-Aktion",
                "An update action is already running in another window",
            ),
        ));
    }
    inner.busy.insert(label.to_owned());
    Ok(inner.generation)
}

fn begin_install(state: &UpdateState, label: &str) -> Result<u64, AppError> {
    let mut inner = state.inner.lock_recover();
    if !inner.busy.is_empty() {
        return Err(AppError::new(
            "busy",
            doppeldecker_core::i18n::tr(
                "In einem Fenster läuft noch eine Updateprüfung",
                "An update check is still running in a window",
            ),
        ));
    }
    if inner.installing_owner.is_some() {
        return Err(AppError::new(
            "busy",
            doppeldecker_core::i18n::tr(
                "In einem anderen Fenster wird Doppeldecker bereits aktualisiert",
                "Doppeldecker is already being updated in another window",
            ),
        ));
    }
    inner.busy.insert(label.to_owned());
    inner.installing_owner = Some(label.to_owned());
    Ok(inner.generation)
}

fn finish_install(state: &UpdateState, label: &str) {
    let mut inner = state.inner.lock_recover();
    if inner.installing_owner.as_deref() == Some(label) {
        inner.installing_owner = None;
    }
    inner.busy.remove(label);
}

fn require_current_generation(generation: u64, expected: u64) -> Result<(), AppError> {
    if generation == expected {
        Ok(())
    } else {
        Err(AppError::new(
            "plan_drift",
            doppeldecker_core::i18n::tr(
                "Eine erfolgreich installierte Version hat diese verspätete Updateprüfung entwertet",
                "A newly installed version has invalidated this delayed update check",
            ),
        ))
    }
}

fn invalidate_pending<T>(pending: &mut HashMap<String, T>, generation: &mut u64) {
    pending.clear();
    *generation = generation.wrapping_add(1);
}

fn invalidate_installed_update(state: &UpdateState) {
    let mut inner = state.inner.lock_recover();
    let UpdateStateInner {
        pending,
        generation,
        ..
    } = &mut *inner;
    invalidate_pending(pending, generation);
}

#[cfg(target_os = "linux")]
fn update_key(window: &WebviewWindow) -> Result<&str, AppError> {
    use doppeldecker_core::i18n::tr;
    window
        .config()
        .plugins
        .0
        .get("updater")
        .and_then(|config| config["pubkey"].as_str())
        .ok_or_else(|| {
            updater_error(
                tr("Updatekonfiguration", "Update configuration"),
                tr("Öffentlicher Schlüssel fehlt", "Public key is missing"),
            )
        })
}

async fn prepare_update(
    window: &WebviewWindow,
    generation: u64,
) -> Result<Option<PreparedUpdate>, AppError> {
    use doppeldecker_core::i18n::tr;
    let builder = window.updater_builder().timeout(UPDATE_TIMEOUT);
    #[cfg(target_os = "linux")]
    let (builder, offer) = {
        use tauri::utils::{config::BundleType, platform::bundle_type};
        let package = match bundle_type() {
            Some(BundleType::AppImage) => "appimage",
            Some(BundleType::Deb) => "deb",
            _ => return Ok(None),
        };
        let current = window.package_info().version.to_string();
        let Some(offer) = crate::linux_feed::check(update_key(window)?, &current, package)
            .await
            .map_err(|error| {
                updater_error(
                    tr(
                        "Signierter Linux-Feed konnte nicht geprüft werden",
                        "Signed Linux feed could not be verified",
                    ),
                    error,
                )
            })?
        else {
            return Ok(None);
        };
        if package == "appimage" {
            return Ok(Some(PreparedUpdate {
                generation,
                offer,
                deb_update: None,
            }));
        }
        let endpoint = offer.tauri_feed_url().parse().map_err(|error| {
            updater_error(
                tr(
                    "Ungültige Adresse des Release-Manifests",
                    "Invalid release manifest URL",
                ),
                error,
            )
        })?;
        let builder = builder
            .target(offer.target)
            .endpoints(vec![endpoint])
            .map_err(|error| {
                updater_error(
                    tr(
                        "Ungültige Updatekonfiguration",
                        "Invalid update configuration",
                    ),
                    error,
                )
            })?;
        (builder, offer)
    };
    let update = builder
        .build()
        .map_err(|error| {
            updater_error(
                tr(
                    "Updatekonfiguration ist unvollständig",
                    "Update configuration is incomplete",
                ),
                error,
            )
        })?
        .check()
        .await
        .map_err(|error| {
            updater_error(
                tr("Updateprüfung fehlgeschlagen", "Update check failed"),
                error,
            )
        })?;
    #[cfg(target_os = "linux")]
    if !update.as_ref().is_some_and(|update| {
        update.version == offer.version
            && update.download_url.as_str() == offer.url
            && update.signature == offer.signature
    }) {
        return Err(updater_error(
            tr("Updateprüfung fehlgeschlagen", "Update check failed"),
            tr(
                "Release stimmt nicht mit dem signierten Linux-Feed überein",
                "Release does not match the signed Linux feed",
            ),
        ));
    }
    Ok(update.map(|update| PreparedUpdate {
        generation,
        #[cfg(not(target_os = "linux"))]
        update,
        #[cfg(target_os = "linux")]
        deb_update: Some(update),
        #[cfg(target_os = "linux")]
        offer,
    }))
}

/// Prüft den Kanal. Vor einem Installationsaufruf bleibt ein bestätigter Fund
/// an die aktuelle Fenstergeneration gebunden.
#[tauri::command]
pub(crate) async fn check_for_update(
    window: WebviewWindow,
    state: State<'_, UpdateState>,
) -> Result<UpdateCheck, AppError> {
    let label = window.label().to_owned();
    let check_generation = begin(&state, &label)?;
    let result = prepare_update(&window, check_generation).await;

    let current_version = window.app_handle().package_info().version.to_string();
    let mut inner = state.inner.lock_recover();
    inner.busy.remove(&label);
    require_current_generation(inner.generation, check_generation)?;
    match result? {
        Some(prepared) => {
            #[cfg(target_os = "linux")]
            let notes = Some(prepared.offer.notes.clone());
            #[cfg(not(target_os = "linux"))]
            let notes = prepared.update.body.clone();
            let response = UpdateCheck {
                available: true,
                current_version,
                version: Some(prepared.version().to_owned()),
                notes,
                #[cfg(not(target_os = "linux"))]
                date: prepared.update.date.map(|date| date.to_string()),
                #[cfg(target_os = "linux")]
                date: None,
            };
            inner.pending.insert(label, prepared);
            Ok(response)
        }
        None => {
            inner.pending.remove(&label);
            Ok(UpdateCheck {
                available: false,
                current_version,
                version: None,
                notes: None,
                date: None,
            })
        }
    }
}

/// Klärt nach einem abgebrochenen IPC-Aufruf ausschließlich, ob der zuvor
/// vorbereitete Handle im Backend noch vorhanden ist. Das Frontend darf aus
/// einem Transportfehler allein nicht ableiten, ob `install_update` bereits lief.
#[tauri::command]
pub(crate) fn prepared_update_status(
    window: WebviewWindow,
    state: State<'_, UpdateState>,
) -> PreparedUpdateStatus {
    let inner = state.inner.lock_recover();
    let update = inner
        .pending
        .get(window.label())
        .filter(|prepared| prepared.generation == inner.generation);
    PreparedUpdateStatus {
        available: update.is_some(),
        version: update.map(|prepared| prepared.version().to_owned()),
    }
}

#[cfg(target_os = "linux")]
fn replace_appimage(current: &std::path::Path, version: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::{
        fs,
        io::{self, Write},
        os::unix::fs::{MetadataExt, PermissionsExt},
    };

    if !bytes.starts_with(b"\x7fELF") || bytes.get(8..11) != Some(&b"AI\x02"[..]) {
        return Err(io::Error::other(doppeldecker_core::i18n::tr(
            "Die signierte Nutzlast ist kein AppImage",
            "The signed payload is not an AppImage",
        )));
    }
    let filename = current
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    let active = fs::symlink_metadata(current)?;
    // SAFETY: geteuid liest die effektive Benutzer-ID ohne Argumente oder Zeiger.
    let uid = unsafe { libc::geteuid() };
    if !current.is_absolute()
        || filename.ends_with(".previous.AppImage")
        || !active.is_file()
        || active.uid() != uid
    {
        return Err(io::Error::other(doppeldecker_core::i18n::tr(
            "Die aktive AppImage-Datei gehört keinem aktualisierbaren Benutzerpaket",
            "The active AppImage file does not belong to an updatable user package",
        )));
    }
    let directory = current.parent().ok_or_else(|| {
        io::Error::other(doppeldecker_core::i18n::tr(
            "AppImage-Ordner fehlt",
            "AppImage folder is missing",
        ))
    })?;
    let mut staged = tempfile::NamedTempFile::new_in(directory)?;
    staged.write_all(bytes)?;
    staged
        .as_file()
        .set_permissions(fs::Permissions::from_mode(active.mode() & 0o777))?;
    staged.as_file().sync_all()?;

    let previous = current.with_file_name(format!("Doppeldecker-{version}.previous.AppImage"));
    if let Err(error) = fs::hard_link(current, &previous) {
        if error.kind() != io::ErrorKind::AlreadyExists {
            return Err(error);
        }
        let saved = fs::symlink_metadata(&previous)?;
        if !saved.is_file() || saved.dev() != active.dev() || saved.ino() != active.ino() {
            return Err(error);
        }
    }
    // Erst wenn die vorige Fassung erreichbar ist, wird der aktive Dateiname
    // in einem atomaren Schritt auf das fertig geschriebene Paket umgelegt.
    staged.persist(current).map_err(|error| error.error)?;
    Ok(())
}

/// Der Windows-Installer beendet den ganzen Prozess ohne das normale
/// ExitRequested-Ereignis. Erst nach der Signaturprüfung alle Fenster sperren
/// und dieselben laufenden Arbeiten wie beim regulären Beenden berücksichtigen.
#[cfg(any(windows, test))]
fn with_windows_install_gate(
    state: &AppState,
    label: &str,
    session_busy: impl FnOnce() -> bool,
    install: impl FnOnce() -> Result<(), AppError>,
    reopen: impl FnOnce(),
) -> Result<(), AppError> {
    use std::sync::atomic::Ordering;
    let busy = || {
        AppError::new("busy", doppeldecker_core::i18n::tr(
        "Bitte warte, bis alle Fenster ihre Arbeit beendet haben, und prüfe erneut auf Updates.",
        "Wait for all windows to finish their work, then check for updates again.",
    ))
    };
    let _barrier = state.exit_barrier.lock_recover();
    if state.exit_in_progress.swap(true, Ordering::AcqRel) {
        return Err(busy());
    }
    // Nur die eigene Downloadreservierung aus der Zählung nehmen. Solange
    // das Gate geschlossen ist, kann niemand den freien Platz belegen.
    let owner = state.window(label);
    let reservation = owner.active_cancel.lock_recover().take();
    let blocked = crate::app_commands::assess_app_exit(state).must_prevent_exit() || session_busy();
    *owner.active_cancel.lock_recover() = reservation;
    let result = (|| {
        if blocked {
            return Err(busy());
        }
        for label in state.window_labels() {
            state.window(&label).discard_journal_preparations()?;
        }
        install()
    })();
    // Bei erfolgreicher Übergabe kehrt der Windows-Updater nicht zurück.
    reopen();
    result
}

/// Lädt und installiert ausschließlich den zuvor in demselben Fenster geprüften
/// Release. Die Versionswiederholung bindet die sichtbare Bestätigung an genau
/// diesen Stand. Währenddessen hält die normale Fenster-Single-Flight-Schranke
/// Queue- und Dateioperationen fern; andere Fenster bleiben unabhängig bedienbar.
#[tauri::command]
pub(crate) async fn install_update(
    window: WebviewWindow,
    state: State<'_, UpdateState>,
    app_state: State<'_, AppState>,
    expected_version: String,
) -> Result<(), AppError> {
    let label = window.label().to_owned();
    let install_generation = begin_install(&state, &label)?;
    {
        let inner = state.inner.lock_recover();
        match inner.pending.get(&label) {
            Some(prepared)
                if prepared.generation == install_generation
                    && prepared.version() == expected_version => {}
            Some(_) => {
                drop(inner);
                finish_install(&state, &label);
                return Err(AppError::new(
                    "plan_drift",
                    doppeldecker_core::i18n::tr(
                        "Die bestätigte Updateversion stimmt nicht mehr mit der geprüften Version überein",
                        "The confirmed update version no longer matches the verified version",
                    ),
                ));
            }
            None => {
                drop(inner);
                finish_install(&state, &label);
                return Err(AppError::new(
                    "plan_drift",
                    doppeldecker_core::i18n::tr(
                        "Vor der Installation muss die Updateprüfung erneut ausgeführt werden",
                        "Please check for updates again before installing",
                    ),
                ));
            }
        }
    };

    let window_state = app_state.window(&label);
    // Das Öffnen der Queue bindet zugleich den gemeinsamen externen Prozesslock.
    // Erst danach darf die Installation die fenstereigene Schranke reservieren.
    if let Err(error) = operation_queue(window.app_handle(), &window_state, &label)
        .and_then(|_| reserve_operation(&window_state).map(|_| ()))
    {
        finish_install(&state, &label);
        return Err(error);
    }

    // Erst die erfolgreich reservierte Installation verbraucht den Handle. Ein
    // Queue-/Single-Flight-Fehler davor lässt die sichtbare Vorbereitung intakt.
    let update = {
        let mut inner = state.inner.lock_recover();
        match inner.pending.remove(&label) {
            Some(prepared)
                if prepared.generation == install_generation
                    && prepared.version() == expected_version =>
            {
                prepared
            }
            Some(prepared) => {
                inner.pending.insert(label.clone(), prepared);
                drop(inner);
                let message = doppeldecker_core::i18n::tr(
                    "Die vorbereitete Updateversion hat sich unerwartet geändert",
                    "The prepared update version changed unexpectedly",
                );
                finish_operation(window.app_handle(), &label, || {
                    let _ = crate::emit_to_window(&window, "update-error", message);
                });
                finish_install(&state, &label);
                return Err(AppError::new("plan_drift", message));
            }
            None => {
                drop(inner);
                let message = doppeldecker_core::i18n::tr(
                    "Der vorbereitete Updatefund ist nicht mehr vorhanden",
                    "The prepared update is no longer available",
                );
                finish_operation(window.app_handle(), &label, || {
                    let _ = crate::emit_to_window(&window, "update-error", message);
                });
                finish_install(&state, &label);
                return Err(AppError::new("plan_drift", message));
            }
        }
    };

    let prepared = update;
    #[cfg(target_os = "linux")]
    let result = async {
        use doppeldecker_core::i18n::tr;
        let bytes = prepared
            .offer
            .download(update_key(&window)?, |downloaded, total| {
                let _ = crate::emit_to_window(
                    &window,
                    "update-progress",
                    UpdateProgress {
                        downloaded: downloaded as u64,
                        total: Some(total as u64),
                    },
                );
            })
            .await
            .map_err(|error| {
                updater_error(
                    tr(
                        "Linux-Paketprüfung fehlgeschlagen",
                        "Linux package verification failed",
                    ),
                    error,
                )
            })?;
        if prepared.offer.target == "linux-x86_64-appimage" {
            let active = std::env::var_os("APPIMAGE").ok_or_else(|| {
                updater_error(
                    tr(
                        "AppImage konnte nicht installiert werden",
                        "AppImage could not be installed",
                    ),
                    tr("AppImage-Pfad fehlt", "AppImage path is missing"),
                )
            })?;
            let current = window.package_info().version.to_string();
            return tauri::async_runtime::spawn_blocking(move || {
                replace_appimage(std::path::Path::new(&active), &current, &bytes)
            })
            .await
            .map_err(|error| {
                updater_error(
                    tr(
                        "AppImage-Installation unterbrochen",
                        "AppImage installation interrupted",
                    ),
                    error,
                )
            })?
            .map_err(|error| {
                updater_error(
                    tr(
                        "AppImage konnte nicht atomar ersetzt werden",
                        "AppImage could not be replaced atomically",
                    ),
                    error,
                )
            });
        }
        let update = prepared.deb_update.ok_or_else(|| {
            updater_error(
                tr(
                    "DEB konnte nicht installiert werden",
                    "DEB could not be installed",
                ),
                tr("Geprüftes Release fehlt", "Verified release is missing"),
            )
        })?;
        tauri::async_runtime::spawn_blocking(move || update.install(bytes))
            .await
            .map_err(|error| {
                updater_error(
                    tr(
                        "DEB-Installation unterbrochen",
                        "DEB installation interrupted",
                    ),
                    error,
                )
            })?
            .map_err(|error| {
                updater_error(
                    tr(
                        "Signierter Release konnte nicht installiert werden",
                        "Signed release could not be installed",
                    ),
                    error,
                )
            })
    }
    .await;
    #[cfg(not(target_os = "linux"))]
    let result = async {
        let progress_window = window.clone();
        let mut downloaded = 0_u64;
        let bytes = prepared
            .update
            .download(
                move |chunk, total| {
                    downloaded = downloaded.saturating_add(chunk as u64);
                    let _ = crate::emit_to_window(
                        &progress_window,
                        "update-progress",
                        UpdateProgress { downloaded, total },
                    );
                },
                || {},
            )
            .await
            .map_err(|error| {
                updater_error(
                    doppeldecker_core::i18n::tr(
                        "Signiertes Update konnte nicht geladen werden",
                        "Signed update could not be downloaded",
                    ),
                    error,
                )
            })?;
        let install = || {
            prepared.update.install(bytes).map_err(|error| {
                updater_error(
                    doppeldecker_core::i18n::tr(
                        "Signiertes Update konnte nicht installiert werden",
                        "Signed update could not be installed",
                    ),
                    error,
                )
            })
        };
        #[cfg(windows)]
        return with_windows_install_gate(
            &app_state,
            &label,
            || crate::desktop_settings::session_writes_pending(window.app_handle()),
            install,
            || crate::queue_runtime::reopen_app_operation_gate(window.app_handle(), &app_state),
        );
        #[cfg(not(windows))]
        install()
    }
    .await;

    finish_operation(window.app_handle(), &label, || match &result {
        Ok(()) => {
            let _ = crate::emit_to_window(&window, "update-done", ());
        }
        Err(error) => {
            let _ = crate::emit_to_window(&window, "update-error", error.message.clone());
        }
    });
    if result.is_ok() {
        // Die installierte App ist prozessweit. Ein in einem anderen Fenster noch
        // sichtbarer alter Fund darf danach niemals einen zweiten Installstart
        // auslösen; sein Backend-Handle und seine Generation sind hier verbraucht.
        invalidate_installed_update(&state);
    }
    finish_install(&state, &label);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_install_waits_for_other_windows_and_reopens_on_failure() {
        use std::sync::atomic::Ordering;
        let state = AppState::default();
        let owner = state.window("main");
        let other = state.window("second");
        reserve_operation(&owner).unwrap();
        reserve_operation(&other).unwrap();
        let reopen = || state.exit_in_progress.store(false, Ordering::Release);
        let never = || panic!("unexpected installation");
        assert!(with_windows_install_gate(&state, "main", || false, never, reopen).is_err());
        assert!(owner.has_active_operation());
        assert!(!state.exit_in_progress.load(Ordering::Acquire));
        other.active_cancel.lock_recover().take();
        assert!(with_windows_install_gate(&state, "main", || true, never, reopen).is_err());
        let error = with_windows_install_gate(
            &state,
            "main",
            || false,
            || {
                assert!(reserve_operation(&other).is_err());
                Err(AppError::new("test", "installer failed"))
            },
            reopen,
        )
        .unwrap_err();
        assert_eq!(error.code, "test");
        assert!(reserve_operation(&other).is_ok());
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn atomic_appimage_install_retains_original_and_rejects_bad_payloads() {
        let work = tempfile::tempdir().unwrap();
        let current = work.path().join("Doppeldecker.AppImage");
        let previous = work.path().join("Doppeldecker-1.0.3.previous.AppImage");
        let new = b"\x7fELF\x00\x00\x00\x00AI\x02updated";
        std::fs::write(&current, b"original").unwrap();
        assert!(replace_appimage(&current, "1.0.3", b"invalid").is_err());
        assert_eq!(std::fs::read(&current).unwrap(), b"original");
        assert!(!previous.exists());
        replace_appimage(&current, "1.0.3", new).unwrap();
        assert_eq!(std::fs::read(&previous).unwrap(), b"original");
        assert_eq!(std::fs::read(&current).unwrap(), new);
        assert!(replace_appimage(&current, "1.0.3", new).is_err());
        assert_eq!(std::fs::read(&previous).unwrap(), b"original");
    }

    #[test]
    fn update_responses_and_progress_match_the_browser_wire_fixture() {
        let wire: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/small-control-wire.json"))
                .unwrap();
        let wire = &wire["update"];
        let available = UpdateCheck {
            available: true,
            current_version: "0.1.123".into(),
            version: Some("0.1.124".into()),
            notes: Some("Sicherheitskorrektur <img src=x onerror=alert(1)>".into()),
            date: Some("2026-08-06T12:00:00Z".into()),
        };
        let unchanged = UpdateCheck {
            available: false,
            current_version: "0.1.123".into(),
            version: None,
            notes: None,
            date: None,
        };
        let prepared = PreparedUpdateStatus {
            available: true,
            version: available.version.clone(),
        };
        let missing = PreparedUpdateStatus {
            available: false,
            version: None,
        };
        let progress = [
            UpdateProgress {
                downloaded: 5,
                total: Some(10),
            },
            UpdateProgress {
                downloaded: 10,
                total: Some(10),
            },
        ];
        for (field, value) in [
            ("available", serde_json::to_value(available)),
            ("unchanged", serde_json::to_value(unchanged)),
            ("prepared", serde_json::to_value(prepared)),
            ("missing", serde_json::to_value(missing)),
            ("progress", serde_json::to_value(progress)),
        ] {
            assert_eq!(value.unwrap(), wire[field], "{field}");
        }
    }

    #[test]
    fn update_schranke_ist_appweit_und_wird_freigegeben() {
        let state = UpdateState::default();
        begin(&state, "main").unwrap();
        assert_eq!(begin(&state, "main").unwrap_err().code, "busy");
        assert_eq!(begin(&state, "window-1").unwrap_err().code, "busy");

        state.inner.lock_recover().busy.remove("main");
        begin(&state, "main").unwrap();
    }

    #[test]
    fn pruefung_und_installation_sind_gemeinsam_appweit_single_flight() {
        let state = UpdateState::default();
        begin(&state, "window-1").unwrap();
        assert_eq!(begin_install(&state, "main").unwrap_err().code, "busy");
        state.inner.lock_recover().busy.remove("window-1");

        begin_install(&state, "main").unwrap();
        assert_eq!(begin_install(&state, "window-1").unwrap_err().code, "busy");
        assert_eq!(begin(&state, "window-1").unwrap_err().code, "busy");

        finish_install(&state, "main");
        begin_install(&state, "window-1").unwrap();
    }

    #[test]
    fn erfolgreiche_installation_entwertet_alle_alten_generationen() {
        let state = UpdateState::default();
        let late_generation = begin(&state, "verspaetetes-fenster").unwrap();
        state
            .inner
            .lock_recover()
            .busy
            .remove("verspaetetes-fenster");
        invalidate_installed_update(&state);
        let current = state.inner.lock_recover().generation;
        assert_eq!(
            require_current_generation(current, late_generation)
                .unwrap_err()
                .code,
            "plan_drift"
        );

        // Derselbe Produktionshelfer entfernt nicht nur den installierenden
        // Handle, sondern jeden Fund anderer Fenster in einem Schritt.
        let mut foreign_handles =
            HashMap::from([("window-1".to_owned(), ()), ("window-2".to_owned(), ())]);
        let mut generation = 7;
        invalidate_pending(&mut foreign_handles, &mut generation);
        assert!(foreign_handles.is_empty());
        assert_eq!(generation, 8);
    }
}
