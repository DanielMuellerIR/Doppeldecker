//! Native Freigabe für den eng begrenzten lokalen Metadatenhelfer.
use crate::AppError;
use doppeldecker_core::i18n::tr;
use doppeldecker_core::{
    file_properties::admin::{AdminMetadataRequest, AdminMetadataResult},
    Cancel,
};

#[cfg(target_os = "linux")]
#[path = "metadata_admin_linux.rs"]
mod linux;

// Mehrere Fenster dürfen gleichzeitig Metadaten ändern. Nur das Entfernen oder
// erneute Registrieren des gemeinsamen Dienstes ist währenddessen ausgeschlossen.
#[cfg(target_os = "macos")]
static SERVICE_ACCESS: std::sync::RwLock<()> = std::sync::RwLock::new(());

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AdminStatus {
    available: bool,
    state: &'static str,
    message: &'static str,
}

#[tauri::command]
pub(crate) async fn get_metadata_admin_status() -> Result<AdminStatus, AppError> {
    tauri::async_runtime::spawn_blocking(status)
        .await
        .map_err(|_| {
            AppError::new(
                "io",
                tr(
                    "Status des Administratorhelfers konnte nicht gelesen werden",
                    "Administrator helper status could not be read",
                ),
            )
        })
}

#[cfg(target_os = "macos")]
fn status() -> AdminStatus {
    let (state, message) = match native::service_status() {
        0 => (
            "notRegistered",
            tr(
                "Administratorhelfer noch nicht eingerichtet.",
                "Administrator helper is not set up yet.",
            ),
        ),
        1 => (
            "enabled",
            tr(
                "Administratorhelfer verfügbar. macOS prüft die Administratorfreigabe für jede Änderung.",
                "Administrator helper available. macOS checks administrator authorization for each change.",
            ),
        ),
        2 => (
            "requiresApproval",
            tr(
                "Administratorhelfer in Systemeinstellungen → Allgemein → Anmeldeobjekte erlauben.",
                "Allow the administrator helper in System Settings → General → Login Items.",
            ),
        ),
        3 => (
            "notFound",
            tr(
                "macOS kennt den vorhandenen Administratorhelfer noch nicht. Die Einrichtung prüft die Systemfreigabe.",
                "macOS does not recognize the existing administrator helper yet. Setup checks system approval.",
            ),
        ),
        -2 => (
            "invalidPackage",
            tr(
                "Administratorhelfer fehlt oder seine Signatur passt nicht zum App-Paket.",
                "Administrator helper is missing or its signature does not match the app bundle.",
            ),
        ),
        _ => (
            "unavailable",
            tr(
                "Administratorhelfer benötigt das signierte und notarisierte App-Paket.",
                "Administrator helper requires the signed and notarized app bundle.",
            ),
        ),
    };
    AdminStatus {
        available: true,
        state,
        message,
    }
}
#[cfg(target_os = "linux")]
fn status() -> AdminStatus {
    let available =
        linux::helper_path().is_ok() && std::path::Path::new("/usr/bin/pkexec").is_file();
    AdminStatus {
        available,
        state: if available { "polkit" } else { "unavailable" },
        message: if available {
            tr(
                "Polkit fragt die Systemfreigabe für jede Änderung an. Ein dauerhafter Dienst wird nicht eingerichtet.",
                "Polkit requests system authorization for each change. No persistent service is installed.",
            )
        } else {
            tr(
                "Administratorzugriff benötigt Polkit (pkexec) und den mitgelieferten Metadatenhelfer.",
                "Administrator access requires Polkit (pkexec) and the bundled metadata helper.",
            )
        },
    }
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn status() -> AdminStatus {
    AdminStatus {
        available: false,
        state: "unsupported",
        message: tr(
            "Administratorhelfer derzeit nur auf macOS verfügbar.",
            "Administrator helper is currently only available on macOS.",
        ),
    }
}

#[tauri::command]
pub(crate) async fn set_metadata_admin_service(enabled: bool) -> Result<AdminStatus, AppError> {
    #[cfg(target_os = "macos")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            // Registrierung ist eine ausdrückliche UI-Aktion; weder App-Start
            // noch ein gewöhnlicher Datei- oder Metadatenauftrag installiert sie.
            let _service = SERVICE_ACCESS.try_write().map_err(|_| {
                AppError::new(
                    "busy",
                    tr(
                        "Eine Administratoränderung läuft noch; Dienst danach ändern",
                        "An administrator edit is still running; change the service afterwards",
                    ),
                )
            })?;
            let value = native::service_change(enabled)?;
            decode(value)?;
            Ok(status())
        })
        .await
        .map_err(|_| {
            AppError::new(
                "outcome_unclear",
                tr(
                    "Status des Administratorhelfers unklar",
                    "Administrator helper status is unclear",
                ),
            )
        })?
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = enabled;
        Err(AppError::new("unsupported", status().message))
    }
}
#[tauri::command]
pub(crate) fn open_metadata_admin_settings() -> Result<(), AppError> {
    #[cfg(target_os = "macos")]
    {
        // SAFETY: Die native Funktion erwartet keine Eingaben und öffnet
        // ausschließlich die Systemeinstellungen über SMAppService.
        unsafe { native::dd_admin_open_settings() };
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(AppError::new("unsupported", status().message))
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn decode(value: serde_json::Value) -> Result<serde_json::Value, AppError> {
    if let Some(error) = value.get("error") {
        let code = error
            .get("code")
            .and_then(|value| value.as_str())
            .unwrap_or("outcome_unclear");
        let message = error
            .get("message")
            .and_then(|value| value.as_str())
            .unwrap_or(tr(
                "Administratorergebnis unklar; Teilwirkungen prüfen",
                "Administrator result unclear; check for partial effects",
            ));
        return Err(AppError::new(code, message));
    }
    value.get("ok").cloned().ok_or_else(|| {
        AppError::new(
            "outcome_unclear",
            tr(
                "Administratorergebnis unvollständig; Teilwirkungen prüfen",
                "Administrator result incomplete; check for partial effects",
            ),
        )
    })
}

pub(crate) fn execute(
    request: AdminMetadataRequest,
    cancel: &Cancel,
) -> Result<AdminMetadataResult, AppError> {
    #[cfg(target_os = "macos")]
    {
        let _service = SERVICE_ACCESS.try_read().map_err(|_| {
            AppError::new(
                "busy",
                tr(
                    "Administratorhelfer wird gerade eingerichtet oder entfernt",
                    "Administrator helper is currently being set up or removed",
                ),
            )
        })?;
        let bytes = serde_json::to_vec(&request).map_err(|_| {
            AppError::new(
                "invalid_input",
                tr(
                    "Administratorauftrag nicht darstellbar",
                    "Administrator request cannot be serialized",
                ),
            )
        })?;
        let result = native::perform(&bytes, cancel)?;
        serde_json::from_value(decode(result)?).map_err(|_| {
            AppError::new(
                "outcome_unclear",
                tr(
                    "Administratorergebnis nicht lesbar; Teilwirkungen prüfen",
                    "Administrator result cannot be read; check for partial effects",
                ),
            )
        })
    }
    #[cfg(target_os = "linux")]
    {
        let result = linux::perform(&request, cancel)?;
        serde_json::from_value(decode(result)?).map_err(|_| {
            AppError::new(
                "outcome_unclear",
                tr(
                    "Administratorergebnis nicht lesbar; Teilwirkungen prüfen",
                    "Administrator result cannot be read; check for partial effects",
                ),
            )
        })
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (request, cancel);
        Err(AppError::new("unsupported", status().message))
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::ffi::{c_char, c_void, CStr};
    unsafe extern "C" {
        fn dd_admin_service_status() -> i32;
        fn dd_admin_service_change(enabled: bool) -> *mut c_char;
        pub(super) fn dd_admin_open_settings();
        fn dd_admin_client_perform(
            bytes: *const c_char,
            length: usize,
            cancelled: unsafe extern "C" fn(*mut c_void) -> bool,
            context: *mut c_void,
        ) -> *mut c_char;
    }
    pub(super) fn service_status() -> i32 {
        // SAFETY: Der native Statusaufruf erwartet keine Eingaben und gibt
        // einen Integerwert zurück.
        unsafe { dd_admin_service_status() }
    }

    pub(super) fn service_change(enabled: bool) -> Result<serde_json::Value, AppError> {
        // SAFETY: Rust bool entspricht C bool. Der native Aufruf gibt NULL
        // oder einen per strdup neu angelegten C-String an take weiter.
        unsafe { take(dd_admin_service_change(enabled)) }
    }

    /// # Safety
    /// Ein Zeiger ungleich NULL muss auf einen nullterminierten, mit
    /// libc::free freigebbaren C-String in exklusivem Besitz zeigen.
    unsafe fn take(pointer: *mut c_char) -> Result<serde_json::Value, AppError> {
        if pointer.is_null() {
            return Err(AppError::new(
                "outcome_unclear",
                tr(
                    "Administratorergebnis fehlt; Teilwirkungen prüfen",
                    "Administrator result is missing; check for partial effects",
                ),
            ));
        }
        // SAFETY: Der Aufrufer garantiert einen gültigen nullterminierten
        // String. serde_json erzeugt daraus einen eigenen Wert.
        let reply = unsafe { CStr::from_ptr(pointer) };
        let parsed = serde_json::from_slice(reply.to_bytes());
        // SAFETY: Der Aufrufer hat die einzige Besitzreferenz für diese
        // libc-Allokation übertragen. Der Leseborrow ist abgeschlossen.
        unsafe { libc::free(pointer.cast()) };
        parsed.map_err(|_| {
            AppError::new(
                "outcome_unclear",
                tr(
                    "Administratorergebnis nicht lesbar; Teilwirkungen prüfen",
                    "Administrator result cannot be read; check for partial effects",
                ),
            )
        })
    }
    unsafe extern "C" fn cancelled(context: *mut c_void) -> bool {
        // SAFETY: perform übergibt einen lebenden &Cancel. Der native Code
        // verwendet den Zeiger nur synchron und schreibt nicht darüber.
        let cancel = unsafe { &*context.cast::<Cancel>() };
        cancel.is_cancelled()
    }
    pub(super) fn perform(bytes: &[u8], cancel: &Cancel) -> Result<serde_json::Value, AppError> {
        // SAFETY: Beide Borrows bleiben während des nativen Aufrufs gültig.
        // macos-admin.m kopiert die Bytes und ruft cancelled nur synchron auf.
        // Der Rückgabewert ist NULL oder ein per strdup angelegter C-String.
        unsafe {
            take(dd_admin_client_perform(
                bytes.as_ptr().cast(),
                bytes.len(),
                cancelled,
                (cancel as *const Cancel).cast_mut().cast(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_ipc_wire_admin_status_matches_frontend() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/file-property-wire.json"))
                .unwrap();
        let fixture = &fixture["administrator"];
        for (key, state, message) in [
            (
                "read",
                "notRegistered",
                "Administratorhelfer noch nicht eingerichtet.",
            ),
            ("toggled", "requiresApproval", "Systemfreigabe erforderlich"),
        ] {
            let status = AdminStatus {
                available: true,
                state,
                message,
            };
            assert_eq!(serde_json::to_value(status).unwrap(), fixture[key]);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn unsigned_test_app_refuses_elevation_before_any_system_prompt() {
        use doppeldecker_core::file_properties::admin::AdminMetadataAction;
        let area = tempfile::tempdir().unwrap();
        let root = area.path().canonicalize().unwrap();
        std::fs::write(root.join("file"), b"unchanged content").unwrap();
        assert_eq!(native::service_status(), -1);
        let request = AdminMetadataRequest::capture(
            "unsigned-test".into(),
            &root,
            vec!["file".into()],
            AdminMetadataAction::Permissions {
                mode: 0o640,
                recursive: false,
            },
            Some(&root),
            &Cancel::new(),
        )
        .unwrap();
        assert_eq!(
            execute(request, &Cancel::new()).unwrap_err().code,
            "unsupported"
        );
        assert_eq!(
            std::fs::read(root.join("file")).unwrap(),
            b"unchanged content"
        );
    }

    #[test]
    fn admin_transport_preserves_codes_and_rejects_missing_or_invalid_results() {
        let error = decode(
            serde_json::json!({"error":{"code":"interrupted","message":"Freigabe abgebrochen"}}),
        )
        .unwrap_err();
        assert_eq!(error.code, "interrupted");
        assert_eq!(error.message, "Freigabe abgebrochen");
        assert_eq!(
            decode(serde_json::json!({})).unwrap_err().code,
            "outcome_unclear"
        );
        assert!(decode(serde_json::json!({"ok":true}))
            .unwrap()
            .as_bool()
            .unwrap());
    }
}
