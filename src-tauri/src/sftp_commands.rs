//! Dünne Tauri-Anbindung des GUI-freien SFTP-Kerns.
//!
//! Auf Platte landen ausschließlich Verbindungsprofile mit öffentlichen Pins und
//! Schlüsselbundreferenzen. Entschlüsselte Werte, Sitzungen und Realmodus-Permits
//! bleiben kurzlebig im Arbeitsspeicher.

use crate::frontend_payload::FrontendQueueSnapshot;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use doppeldecker_core::{
    list_quarantine_entries_for_target, list_quarantine_runs,
    load_sftp_profiles as core_load_profiles, prepare_sftp_download, prepare_sftp_queue_entry,
    prepare_sftp_upload, purge_quarantine_run_for_target, restore_quarantine_entry_for_target,
    KeychainSecretReference, OperationQueue, Progress, ProviderEndpoint, QuarantineEntry,
    QuarantineRun, QueueEntry, QueueExecutionResult, QueueOperation, RealRunPreview,
    RemoteCapabilities, RemoteProfileBinding, RemoteProfileProtocol, SecretResolver, SecretString,
    SftpAuthenticationReference, SftpProfile, SftpPublicKeyIdentity, SftpQueueDirection,
    SftpQueuePreparation, SftpServerIdentity, SftpVfs, SyncOptions, VersionedProfile,
};
use tauri::{Manager, State, WebviewWindow};

use crate::quarantine_commands::{restore_response, QuarantineRestoreResponse};
use zeroize::{Zeroize, Zeroizing};

use crate::queue_runtime::{
    cached_remote_connection, enqueue_protocol_sync, CachedRemoteConnection,
    EnqueueRemoteSyncRequest, PendingRemoteRealRun, QueueTerminalEvent,
};
use crate::{
    app_config_dir, begin_profile_transaction, emit_queue_snapshot, finish_operation,
    operation_queue, reserve_operation, start_queue_worker, take_pending_for_operation,
    with_reserved_operation, AppError, AppState, MutexExt,
};

const PENDING_SECRET_LIFETIME: Duration = Duration::from_secs(10 * 60);

const PROFILE_FILE: &str = "sftp-profiles.json";
const AUDIT_FILE: &str = "sftp-real-runs.jsonl";

fn random_opaque_id(prefix: &str) -> Result<String, AppError> {
    let mut random = [0_u8; 32];
    getrandom::fill(&mut random).map_err(|_| {
        AppError::new(
            "randomness",
            doppeldecker_core::i18n::tr(
                "Kryptografischer Systemzufall ist momentan nicht verfügbar",
                "Cryptographic system randomness is currently unavailable",
            ),
        )
    })?;
    let mut id = String::with_capacity(prefix.len() + random.len() * 2);
    id.push_str(prefix);
    for byte in random {
        use std::fmt::Write as _;
        write!(id, "{byte:02x}").expect("Schreiben in String kann nicht fehlschlagen");
    }
    Ok(id)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CapturedConnectionSecret {
    secret_id: String,
}

fn store_captured_secret_using(
    state: &AppState,
    owner: &str,
    protocol: &str,
    profile_id: &str,
    capture: impl FnOnce() -> Result<Option<Zeroizing<String>>, AppError>,
) -> Result<CapturedConnectionSecret, AppError> {
    let Some(secret) = capture()? else {
        return Err(AppError::new(
            "cancelled",
            doppeldecker_core::i18n::tr(
                "Die sichere Passworteingabe wurde abgebrochen",
                "Secure password entry was cancelled",
            ),
        ));
    };
    if secret.is_empty() {
        return Err(AppError::new(
            "invalid_input",
            doppeldecker_core::i18n::tr(
                "Das Secret darf nicht leer sein",
                "Secret must not be empty",
            ),
        ));
    }
    let window = state.window(owner);
    let mut pending = state.pending_connection_secrets.lock_recover();
    // CloseRequested setzt `closing` vor seinem Purge. Beide Seiten prüfen bzw.
    // verändern den Zustand unter derselben Pending-Secret-Sperre: Entweder wird
    // dieser Eintrag zuerst angelegt und anschließend vom Close-Purge entfernt,
    // oder das gesetzte Gate verhindert ihn danach vollständig.
    if state
        .exit_in_progress
        .load(std::sync::atomic::Ordering::Acquire)
        || window.closing.load(std::sync::atomic::Ordering::Acquire)
    {
        return Err(AppError::new(
            "cancelled",
            doppeldecker_core::i18n::tr(
                "Das zugehörige Fenster oder die App wird bereits geschlossen",
                "The associated window or app is already closing",
            ),
        ));
    }
    pending.retain(|_, captured| captured.captured_at.elapsed() <= PENDING_SECRET_LIFETIME);
    for _ in 0..16 {
        let secret_id = random_opaque_id("connection-secret-")?;
        if let std::collections::hash_map::Entry::Vacant(slot) = pending.entry(secret_id.clone()) {
            slot.insert(crate::queue_runtime::PendingConnectionSecret {
                owner: owner.to_owned(),
                protocol: protocol.to_owned(),
                profile_id: profile_id.to_owned(),
                captured_at: Instant::now(),
                value: secret,
            });
            return Ok(CapturedConnectionSecret { secret_id });
        }
    }
    Err(AppError::new(
        "randomness",
        doppeldecker_core::i18n::tr(
            "Es konnte keine freie Secret-Einmal-ID erzeugt werden",
            "Could not generate a free one-time secret ID",
        ),
    ))
}

fn take_pending_connection_secret(
    state: &AppState,
    owner: &str,
    protocol: &str,
    profile_id: &str,
    secret_id: Option<String>,
) -> Result<Option<Zeroizing<String>>, AppError> {
    use doppeldecker_core::i18n::tr;
    secret_id
        .map(|secret_id| {
            let mut pending = state.pending_connection_secrets.lock_recover();
            let captured = pending.get(&secret_id).ok_or_else(|| {
                AppError::new(
                    "secret_expired",
                    tr(
                        "Die sichere Passworteingabe fehlt oder wurde bereits verbraucht",
                        "Secure password entry is missing or has already been used",
                    ),
                )
            })?;
            if captured.owner != owner {
                return Err(AppError::new(
                    "secret_owner_mismatch",
                    tr(
                        "Die sichere Passworteingabe gehört zu einem anderen Fenster",
                        "Secure password entry belongs to another window",
                    ),
                ));
            }
            if captured.protocol != protocol || captured.profile_id != profile_id {
                return Err(AppError::new(
                    "secret_purpose_mismatch",
                    tr(
                        "Die sichere Passworteingabe gehört zu einem anderen Profil oder Protokoll",
                        "Secure password entry belongs to another profile or protocol",
                    ),
                ));
            }
            if captured.captured_at.elapsed() > PENDING_SECRET_LIFETIME {
                pending.remove(&secret_id);
                return Err(AppError::new(
                    "secret_expired",
                    tr(
                        "Die sichere Passworteingabe ist abgelaufen",
                        "Secure password entry has expired",
                    ),
                ));
            }
            Ok(pending
                .remove(&secret_id)
                .expect("unmittelbar zuvor geprüft")
                .value)
        })
        .transpose()
}

fn expire_pending_connection_secret(state: &AppState, secret_id: &str) -> bool {
    state
        .pending_connection_secrets
        .lock_recover()
        .remove(secret_id)
        .is_some()
}

fn schedule_pending_secret_expiry(lifetime: Duration, expire: impl FnOnce() + Send + 'static) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(lifetime).await;
        expire();
    });
}

pub(crate) fn discard_connection_secrets_for_owner(state: &AppState, owner: &str) {
    state
        .pending_connection_secrets
        .lock_recover()
        .retain(|_, captured| captured.owner != owner);
}

struct SecretCaptureGuard<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for SecretCaptureGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

fn begin_secret_capture(state: &AppState) -> Result<SecretCaptureGuard<'_>, AppError> {
    state
        .secret_capture_active
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .map_err(|_| {
            AppError::new(
                "busy",
                doppeldecker_core::i18n::tr(
                    "In einem anderen Fenster ist bereits die sichere Passworteingabe geöffnet",
                    "Secure password entry is already open in another window",
                ),
            )
        })?;
    Ok(SecretCaptureGuard(&state.secret_capture_active))
}

#[cfg(target_os = "macos")]
fn native_connection_secret(
    language: crate::desktop_settings::ResolvedLanguage,
) -> Result<Option<Zeroizing<String>>, AppError> {
    use crate::desktop_settings::ResolvedLanguage;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSAlertStyle, NSSecureTextField};
    use objc2_foundation::{NSSize, NSString};

    let mtm = MainThreadMarker::new().ok_or_else(|| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "Die sichere Eingabe muss auf dem UI-Thread laufen",
                "Secure input must run on the UI thread",
            ),
        )
    })?;
    let (title, info, accept, cancel) = match language {
        ResolvedLanguage::De => (
            "Passwort sicher eingeben",
            "Die Eingabe bleibt außerhalb der Weboberfläche und wird nur einmal im Backend verwendet.",
            "Sicher übernehmen",
            "Abbrechen",
        ),
        ResolvedLanguage::En => (
            "Enter Password Securely",
            "Your input stays outside the web UI and is used once in the backend.",
            "Use Securely",
            "Cancel",
        ),
    };
    let alert = NSAlert::new(mtm);
    alert.setAlertStyle(NSAlertStyle::Informational);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(info));
    alert.addButtonWithTitle(&NSString::from_str(accept));
    alert.addButtonWithTitle(&NSString::from_str(cancel));
    let field = NSSecureTextField::new(mtm);
    field.setFrameSize(NSSize::new(340.0, 24.0));
    alert.setAccessoryView(Some(&field));
    let response = alert.runModal();
    let result = if response == NSAlertFirstButtonReturn {
        Some(Zeroizing::new(field.stringValue().to_string()))
    } else {
        None
    };
    // Auch den nativen Eingabepuffer leeren, bevor das Feld freigegeben wird.
    field.setStringValue(&NSString::from_str(""));
    Ok(result)
}

#[cfg(target_os = "linux")]
fn native_connection_secret(
    language: crate::desktop_settings::ResolvedLanguage,
) -> Result<Option<Zeroizing<String>>, AppError> {
    use crate::desktop_settings::ResolvedLanguage;
    use gtk::prelude::*;
    use gtk::{DialogFlags, ResponseType};

    let (title, cancel, accept) = match language {
        ResolvedLanguage::De => ("Passwort sicher eingeben", "Abbrechen", "Sicher übernehmen"),
        ResolvedLanguage::En => ("Enter Password Securely", "Cancel", "Use Securely"),
    };
    let dialog = gtk::Dialog::with_buttons(
        Some(title),
        None::<&gtk::Window>,
        DialogFlags::MODAL,
        &[
            (cancel, ResponseType::Cancel),
            (accept, ResponseType::Accept),
        ],
    );
    let entry = gtk::Entry::new();
    entry.set_visibility(false);
    entry.set_activates_default(true);
    dialog.set_default_response(ResponseType::Accept);
    dialog.content_area().add(&entry);
    dialog.show_all();
    let response = dialog.run();
    let result = if response == ResponseType::Accept {
        Some(Zeroizing::new(entry.text().to_string()))
    } else {
        None
    };
    entry.set_text("");
    dialog.close();
    Ok(result)
}

#[cfg(target_os = "windows")]
fn native_connection_secret(
    language: crate::desktop_settings::ResolvedLanguage,
) -> Result<Option<Zeroizing<String>>, AppError> {
    use crate::desktop_settings::ResolvedLanguage;
    use windows_sys::Win32::Foundation::{ERROR_CANCELLED, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::Security::Credentials::{
        CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUIWIN_GENERIC,
        CREDUI_INFOW,
    };
    use windows_sys::Win32::System::Com::CoTaskMemFree;

    let (caption_text, message_text) = match language {
        ResolvedLanguage::De => (
            "Doppeldecker — Passwort sicher eingeben",
            "Die Eingabe bleibt außerhalb der Weboberfläche und wird nur einmal im Backend verwendet.",
        ),
        ResolvedLanguage::En => (
            "Doppeldecker — Enter Password Securely",
            "Your input stays outside the web UI and is used once in the backend.",
        ),
    };
    let caption: Vec<u16> = caption_text
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let message: Vec<u16> = message_text
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let info = CREDUI_INFOW {
        cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
        hwndParent: std::ptr::null_mut(),
        pszMessageText: message.as_ptr(),
        pszCaptionText: caption.as_ptr(),
        hbmBanner: std::ptr::null_mut(),
    };
    let mut auth_package: u32 = 0;
    let mut out_buf: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut out_size: u32 = 0;
    let mut save: i32 = 0;
    // SAFETY: info enthält gültige nullterminierte UTF-16-Zeiger; alle Ausgabeparameter sind gültig.
    let err = unsafe {
        CredUIPromptForWindowsCredentialsW(
            &info,
            0,
            &mut auth_package,
            std::ptr::null(),
            0,
            &mut out_buf,
            &mut out_size,
            &mut save,
            CREDUIWIN_GENERIC,
        )
    };
    if err == ERROR_CANCELLED {
        return Ok(None);
    }
    if err != 0 || out_buf.is_null() {
        let os_err = std::io::Error::from_raw_os_error(err as i32);
        return Err(AppError::new(
            "app",
            if doppeldecker_core::i18n::is_en() {
                format!("Windows password dialog failed ({os_err})")
            } else {
                format!("Windows-Passwortdialog fehlgeschlagen ({os_err})")
            },
        ));
    }
    struct AuthBufGuard(*mut core::ffi::c_void, usize);
    impl Drop for AuthBufGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: self.0 wurde von CredUIPromptForWindowsCredentialsW via CoTaskMemAlloc
                // mit self.1 Bytes reserviert; write_volatile verhindert Wegoptimierung der Löschung.
                unsafe {
                    let ptr = self.0.cast::<u8>();
                    for i in 0..self.1 {
                        std::ptr::write_volatile(ptr.add(i), 0);
                    }
                    CoTaskMemFree(self.0);
                }
            }
        }
    }
    let _guard = AuthBufGuard(out_buf, out_size as usize);

    let mut user_len = 0u32;
    let mut domain_len = 0u32;
    let mut pass_len = 0u32;
    // SAFETY: out_buf ist gültig mit out_size Bytes; bei Null-Zielpuffern ermittelt Win32 die Längen.
    let ok = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            out_buf,
            out_size,
            std::ptr::null_mut(),
            &mut user_len,
            std::ptr::null_mut(),
            &mut domain_len,
            std::ptr::null_mut(),
            &mut pass_len,
        )
    };
    if ok == 0
        && std::io::Error::last_os_error().raw_os_error() != Some(ERROR_INSUFFICIENT_BUFFER as i32)
    {
        return Err(AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "Windows-Anmeldedaten konnten nicht entpackt werden",
                "Windows credentials could not be unpacked",
            ),
        ));
    }
    let mut user_buf = Zeroizing::new(vec![0u16; user_len.max(1) as usize]);
    let mut domain_buf = Zeroizing::new(vec![0u16; domain_len.max(1) as usize]);
    let mut pass_buf = Zeroizing::new(vec![0u16; pass_len.max(1) as usize]);
    // SAFETY: Alle Zielpuffer besitzen die zuvor ermittelte Kapazität in UTF-16-Einheiten.
    let ok = unsafe {
        CredUnPackAuthenticationBufferW(
            0,
            out_buf,
            out_size,
            user_buf.as_mut_ptr(),
            &mut user_len,
            domain_buf.as_mut_ptr(),
            &mut domain_len,
            pass_buf.as_mut_ptr(),
            &mut pass_len,
        )
    };
    let end = pass_buf
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(pass_buf.len());
    let password = if ok != 0 {
        Some(Zeroizing::new(String::from_utf16_lossy(&pass_buf[..end])))
    } else {
        None
    };
    if ok == 0 {
        return Err(AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "Windows-Anmeldedaten konnten nicht gelesen werden",
                "Windows credentials could not be read",
            ),
        ));
    }
    Ok(password)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn native_connection_secret(
    _language: crate::desktop_settings::ResolvedLanguage,
) -> Result<Option<Zeroizing<String>>, AppError> {
    Err(AppError::new(
        "unavailable",
        doppeldecker_core::i18n::tr(
            "Sichere native Passworteingabe wird auf dieser Plattform nicht unterstützt",
            "Secure native password entry is not supported on this platform",
        ),
    ))
}

#[tauri::command]
pub(crate) async fn capture_connection_secret(
    window: WebviewWindow,
    app: tauri::AppHandle,
    protocol: String,
    profile_id: String,
) -> Result<CapturedConnectionSecret, AppError> {
    use doppeldecker_core::i18n::tr;
    if !matches!(protocol.as_str(), "sftp" | "ftps" | "webdav" | "smb") || profile_id.is_empty() {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Sichere Eingabe braucht Protokoll und Profil-ID",
                "Secure input requires a protocol and profile ID",
            ),
        ));
    }
    let app_state = app.state::<AppState>();
    let _capture = begin_secret_capture(&app_state)?;
    let owner = window.label().to_owned();
    let language = crate::desktop_settings::active_language(&app);
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || {
        let _ = sender.send(native_connection_secret(language));
    })
    .map_err(|error| AppError::new("app", error.to_string()))?;
    let captured = tauri::async_runtime::spawn_blocking(move || receiver.recv())
        .await
        .map_err(|_| {
            AppError::new(
                "app",
                tr(
                    "Sichere Eingabe wurde unerwartet beendet",
                    "Secure input terminated unexpectedly",
                ),
            )
        })?
        .map_err(|_| {
            AppError::new(
                "app",
                tr(
                    "Sichere Eingabe lieferte keine Antwort",
                    "Secure input returned no response",
                ),
            )
        })?;
    if app.get_webview_window(&owner).is_none() {
        return Err(AppError::new(
            "cancelled",
            tr(
                "Das zugehörige Fenster wurde vor Abschluss der sicheren Eingabe geschlossen",
                "The associated window was closed before secure input completed",
            ),
        ));
    }
    let captured =
        store_captured_secret_using(&app_state, &owner, &protocol, &profile_id, || captured)?;
    let expiring_id = captured.secret_id.clone();
    let expiry_app = app.clone();
    schedule_pending_secret_expiry(PENDING_SECRET_LIFETIME, move || {
        expire_pending_connection_secret(&expiry_app.state::<AppState>(), &expiring_id);
    });
    Ok(captured)
}

#[tauri::command]
pub(crate) fn discard_connection_secret(
    window: WebviewWindow,
    state: State<AppState>,
    secret_id: String,
) -> Result<(), AppError> {
    use doppeldecker_core::i18n::tr;
    let mut pending = state.pending_connection_secrets.lock_recover();
    let captured = pending.get(&secret_id).ok_or_else(|| {
        AppError::new(
            "secret_expired",
            tr(
                "Die sichere Passworteingabe fehlt oder wurde bereits verbraucht",
                "Secure password entry is missing or has already been used",
            ),
        )
    })?;
    if captured.owner != window.label() {
        return Err(AppError::new(
            "secret_owner_mismatch",
            tr(
                "Die sichere Passworteingabe gehört zu einem anderen Fenster",
                "Secure password entry belongs to another window",
            ),
        ));
    }
    pending.remove(&secret_id);
    Ok(())
}

/// Der Resolver liest jeden Wert genau einmal für den Anmeldeversuch. Weder Fehlertext
/// noch Debug-Ausgabe enthalten den Wert.
pub(crate) struct KeyringResolver;

/// Kleine, testbare Grenze um den nativen Schlüsselbund. Sie nimmt niemals den
/// geheimen Wert in einen Fehlertext auf.
pub(crate) trait ProfileSecretStore {
    fn read(
        &self,
        reference: &KeychainSecretReference,
    ) -> Result<Option<Zeroizing<String>>, AppError>;
    fn write(&self, reference: &KeychainSecretReference, secret: &str) -> Result<(), AppError>;
    fn remove(&self, reference: &KeychainSecretReference) -> Result<(), AppError>;
}

struct SystemProfileSecretStore;

impl SystemProfileSecretStore {
    fn entry(reference: &KeychainSecretReference) -> Result<keyring::Entry, AppError> {
        keyring::Entry::new(&reference.service, &reference.account).map_err(|_| {
            AppError::new(
                "keyring",
                doppeldecker_core::i18n::tr(
                    "Schlüsselbundzugriff nicht verfügbar",
                    "Keychain access is not available",
                ),
            )
        })
    }
}

impl ProfileSecretStore for SystemProfileSecretStore {
    fn read(
        &self,
        reference: &KeychainSecretReference,
    ) -> Result<Option<Zeroizing<String>>, AppError> {
        match Self::entry(reference)?.get_password() {
            Ok(secret) => Ok(Some(Zeroizing::new(secret))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(AppError::new(
                "keyring",
                doppeldecker_core::i18n::tr(
                    "Vorhandener Schlüsselbundwert konnte nicht gelesen werden",
                    "Existing keychain item could not be read",
                ),
            )),
        }
    }

    fn write(&self, reference: &KeychainSecretReference, secret: &str) -> Result<(), AppError> {
        Self::entry(reference)?.set_password(secret).map_err(|_| {
            AppError::new(
                "keyring",
                doppeldecker_core::i18n::tr(
                    "Schlüsselbundwert konnte nicht gespeichert werden",
                    "Keychain item could not be saved",
                ),
            )
        })
    }

    fn remove(&self, reference: &KeychainSecretReference) -> Result<(), AppError> {
        Self::entry(reference)?.delete_credential().map_err(|_| {
            AppError::new(
                "keyring",
                doppeldecker_core::i18n::tr(
                    "Neu angelegter Schlüsselbundwert konnte nicht zurückgesetzt werden",
                    "Newly created keychain item could not be rolled back",
                ),
            )
        })
    }
}

fn fresh_secret_reference(
    store: &impl ProfileSecretStore,
    original: &KeychainSecretReference,
) -> Result<KeychainSecretReference, AppError> {
    original.validate().map_err(AppError::from)?;
    for _ in 0..16 {
        let candidate = KeychainSecretReference::new(
            original.service.clone(),
            random_opaque_id("doppeldecker-secret-")?,
        )
        .map_err(AppError::from)?;
        if store.read(&candidate)?.is_none() {
            return Ok(candidate);
        }
    }
    Err(AppError::new(
        "keyring",
        doppeldecker_core::i18n::tr(
            "Es konnte kein freier Schlüsselbundverweis reserviert werden",
            "Could not reserve a free keychain reference",
        ),
    ))
}

/// Geheimnisfreie Zweckbindung einer nativen Eingabe. Der eigentliche Wert bleibt
/// separat im Backend-Speicher und kann nur für genau diese drei Angaben gelten.
pub(crate) struct ConnectionSecretPurpose<'a> {
    pub(crate) owner: &'a str,
    pub(crate) protocol: &'a str,
    pub(crate) profile_id: &'a str,
}

pub(crate) struct ProfileSecretUpdate<'a> {
    pub(crate) reference: Option<&'a KeychainSecretReference>,
    pub(crate) secret_id: Option<String>,
}

/// Speichert Secret und Profil als einen Backendvertrag. Jeder tatsächliche
/// Secretwechsel bekommt einen frischen Schlüsselbundverweis; ein vorhandener Wert
/// wird dadurch niemals überschrieben. Meldet die Profildatei nach ihrem Rename
/// einen Fehler, entscheidet ein exakter Readback, ob der neue Eintrag sicher
/// entfernt werden darf oder als Recoveryzustand erhalten bleiben muss.
pub(crate) fn save_profile_with_secret<P, T>(
    state: &AppState,
    purpose: ConnectionSecretPurpose<'_>,
    secret_update: ProfileSecretUpdate<'_>,
    build_profile: impl FnOnce(Option<KeychainSecretReference>) -> P,
    save_profile: impl FnOnce(P) -> Result<T, AppError>,
    load_profile: impl FnMut() -> Result<Option<VersionedProfile<P>>, AppError>,
    invalidate: impl FnOnce(),
) -> Result<T, AppError>
where
    P: Clone + PartialEq,
{
    let owner_window = state.window(purpose.owner);
    let _transaction = begin_profile_transaction(state, purpose.owner, &owner_window)?;
    let secret = take_pending_connection_secret(
        state,
        purpose.owner,
        purpose.protocol,
        purpose.profile_id,
        secret_update.secret_id,
    )?;
    let attempt = save_profile_with_secret_under_transaction(
        &SystemProfileSecretStore,
        secret_update.reference,
        secret,
        build_profile,
        save_profile,
        load_profile,
    );
    finish_profile_save(attempt, invalidate)
}

/// Internes Ergebnis mit der einzigen Information, die der Aufrufer für seine
/// Cachegrenze braucht. Secretwerte und Einmal-IDs sind darin ausdrücklich nicht
/// enthalten.
pub(crate) struct ProfileSaveAttempt<T> {
    result: Result<T, AppError>,
    profile_effect_possible: bool,
}

impl<T> ProfileSaveAttempt<T> {
    fn failed_before_profile(error: AppError) -> Self {
        Self {
            result: Err(error),
            profile_effect_possible: false,
        }
    }
}

#[cfg(test)]
fn save_profile_with_secret_using<P, T>(
    state: &AppState,
    store: &impl ProfileSecretStore,
    reference: Option<&KeychainSecretReference>,
    secret: Option<String>,
    build_profile: impl FnOnce(Option<KeychainSecretReference>) -> P,
    save_profile: impl FnOnce(P) -> Result<T, AppError>,
    load_profile: impl FnMut() -> Result<Option<VersionedProfile<P>>, AppError>,
) -> Result<T, AppError>
where
    P: Clone + PartialEq,
{
    let owner_window = state.window("profile-test");
    let _transaction = begin_profile_transaction(state, "profile-test", &owner_window)?;
    save_profile_with_secret_under_transaction(
        store,
        reference,
        secret.map(Zeroizing::new),
        build_profile,
        save_profile,
        load_profile,
    )
    .result
}

fn save_profile_with_secret_under_transaction<P, T>(
    store: &impl ProfileSecretStore,
    reference: Option<&KeychainSecretReference>,
    secret: Option<Zeroizing<String>>,
    build_profile: impl FnOnce(Option<KeychainSecretReference>) -> P,
    save_profile: impl FnOnce(P) -> Result<T, AppError>,
    mut load_profile: impl FnMut() -> Result<Option<VersionedProfile<P>>, AppError>,
) -> ProfileSaveAttempt<T>
where
    P: Clone + PartialEq,
{
    // Der Vorzustand wird immer vor einer möglichen Profildateiwirkung gelesen,
    // auch wenn kein neues Secret gespeichert wird. Auch eine unveränderte
    // Profildatei-Nutzlast kann nach dem Rename bereits eine neue Revision tragen.
    let previous_profile = match load_profile() {
        Ok(profile) => profile,
        Err(error) => return ProfileSaveAttempt::failed_before_profile(error),
    };
    let Some(mut secret) = secret else {
        let desired_profile = build_profile(None);
        return classify_profile_save(
            save_profile(desired_profile.clone()),
            previous_profile,
            desired_profile,
            load_profile,
        );
    };
    let Some(reference) = reference else {
        return ProfileSaveAttempt::failed_before_profile(AppError::new(
            "invalid_input",
            doppeldecker_core::i18n::tr(
                "Das Profil besitzt keinen Schlüsselbundverweis für das übergebene Secret",
                "The profile has no keychain reference for the provided secret",
            ),
        ));
    };
    if secret.is_empty() {
        return ProfileSaveAttempt::failed_before_profile(AppError::new(
            "invalid_input",
            doppeldecker_core::i18n::tr(
                "Das Secret darf nicht leer sein",
                "Secret must not be empty",
            ),
        ));
    }

    let fresh_reference = match fresh_secret_reference(store, reference) {
        Ok(reference) => reference,
        Err(error) => return ProfileSaveAttempt::failed_before_profile(error),
    };
    let desired_profile = build_profile(Some(fresh_reference.clone()));
    if let Err(write_error) = store.write(&fresh_reference, secret.as_str()) {
        secret.zeroize();
        return ProfileSaveAttempt::failed_before_profile(match store.read(&fresh_reference) {
            Ok(None) => write_error,
            // Der Schlüsselbund bietet hier kein atomares „nur löschen, wenn
            // dieser Wert noch uns gehört“. Zwischen Readback und Remove könnte
            // ein anderer Prozess den Eintrag ersetzt haben. Jeder sichtbare oder
            // unlesbare Wert bleibt deshalb unangetastet und wird als unklar gemeldet.
            Ok(Some(_)) | Err(_) => AppError::new(
                "outcome_unclear",
                doppeldecker_core::i18n::tr(
                    "Der Schlüsselbund meldete beim Schreiben einen Fehler; der mögliche neue Eintrag konnte nicht sicher zurückgesetzt werden",
                    "The keychain reported a write error; the possible new entry could not be safely rolled back",
                ),
            ),
        });
    }
    let result = save_profile(desired_profile.clone());
    secret.zeroize();
    match result {
        Ok(value) => ProfileSaveAttempt {
            result: Ok(value),
            profile_effect_possible: true,
        },
        Err(profile_error) if profile_error.code == "plan_drift" => {
            // Der Core-CAS prüft unter demselben Profildatei-Lock und garantiert
            // bei Plan-Drift eine mutationsfreie Ablehnung. Der gerade unter einer
            // frischen Zufallsreferenz angelegte Secretwert gehört deshalb sicher
            // noch ausschließlich diesem fehlgeschlagenen Versuch.
            if store.remove(&fresh_reference).is_err() {
                return ProfileSaveAttempt::failed_before_profile(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Das veraltete Profil wurde nicht gespeichert, aber der neue Schlüsselbundwert konnte nicht sicher entfernt werden",
                        "The outdated profile was not saved, but the new keychain item could not be safely removed",
                    ),
                ));
            }
            ProfileSaveAttempt::failed_before_profile(profile_error)
        }
        Err(profile_error) => match load_profile() {
            Ok(current) if current == previous_profile => {
                if store.remove(&fresh_reference).is_err() {
                    return ProfileSaveAttempt::failed_before_profile(AppError::new(
                        "outcome_unclear",
                        doppeldecker_core::i18n::tr(
                            "Profil konnte nicht gespeichert und der neue Schlüsselbundwert nicht sicher entfernt werden; Profil und Zugangsdaten müssen geprüft werden",
                            "Profile could not be saved and the new keychain item could not be safely removed; check profile and credentials",
                        ),
                    ));
                }
                ProfileSaveAttempt::failed_before_profile(profile_error)
            }
            Ok(current) if current.as_ref().is_some_and(|current| current.profile == desired_profile) => ProfileSaveAttempt {
                result: Err(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Das Profil ist trotz Speicherfehler mit dem neuen Schlüsselbundverweis sichtbar; die Dauerhaftigkeit muss geprüft werden",
                        "Despite the save error, the profile is visible with the new keychain reference; verify persistence",
                    ),
                )),
                profile_effect_possible: true,
            },
            Ok(_) | Err(_) => ProfileSaveAttempt {
                result: Err(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Nach dem Profilspeicherfehler war kein eindeutiger Readback möglich; der neue Schlüsselbundwert bleibt für die Recovery erhalten",
                        "No unambiguous readback was possible after the profile save error; the new keychain item is kept for recovery",
                    ),
                )),
                profile_effect_possible: true,
            },
        },
    }
}

fn classify_profile_save<P, T>(
    result: Result<T, AppError>,
    previous_profile: Option<VersionedProfile<P>>,
    desired_profile: P,
    mut load_profile: impl FnMut() -> Result<Option<VersionedProfile<P>>, AppError>,
) -> ProfileSaveAttempt<T>
where
    P: PartialEq,
{
    match result {
        Ok(value) => ProfileSaveAttempt {
            result: Ok(value),
            profile_effect_possible: true,
        },
        // `plan_drift` stammt ausschließlich aus dem mutationsfreien Core-CAS.
        // Ein neuerer Profilstand darf die Readback-Klassifikation deshalb nicht
        // fälschlich in einen unklaren Ausgang umdeuten.
        Err(error) if error.code == "plan_drift" => {
            ProfileSaveAttempt::failed_before_profile(error)
        }
        Err(error) => match load_profile() {
            Ok(current) if current == previous_profile => {
                ProfileSaveAttempt::failed_before_profile(error)
            }
            Ok(current) if current.as_ref().is_some_and(|current| current.profile == desired_profile) => ProfileSaveAttempt {
                result: Err(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Das Profil ist trotz Speicherfehler sichtbar; die Dauerhaftigkeit muss geprüft werden",
                        "Despite the save error, the profile is visible; verify persistence",
                    ),
                )),
                profile_effect_possible: true,
            },
            Ok(_) | Err(_) => ProfileSaveAttempt {
                result: Err(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Nach dem Profilspeicherfehler war kein eindeutiger Readback möglich",
                        "No unambiguous readback was possible after the profile save error",
                    ),
                )),
                profile_effect_possible: true,
            },
        },
    }
}

/// Cache und nicht gestartete Vorbereitungen werden auch auf dem Fehlerpfad vor der
/// Rückgabe verworfen. Ein später Profildateifehler kann nach dem Rename auftreten.
pub(crate) fn finish_profile_save<T>(
    attempt: ProfileSaveAttempt<T>,
    invalidate: impl FnOnce(),
) -> Result<T, AppError> {
    if attempt.profile_effect_possible {
        invalidate();
    }
    attempt.result
}

/// Entfernen besitzt dieselbe späte Fehlergrenze wie Speichern: Der atomare
/// Rename kann bereits sichtbar sein, bevor das Elternverzeichnis einen Fehler
/// meldet. Nur ein exakter Readback des Vorzustands belegt „keine Wirkung“.
pub(crate) fn remove_profile_with_readback<P, T>(
    state: &AppState,
    owner: &str,
    mut load_profile: impl FnMut() -> Result<Option<VersionedProfile<P>>, AppError>,
    remove_profile: impl FnOnce() -> Result<T, AppError>,
    invalidate: impl FnOnce(),
) -> Result<T, AppError>
where
    P: PartialEq,
{
    let owner_window = state.window(owner);
    let _transaction = begin_profile_transaction(state, owner, &owner_window)?;
    let previous = load_profile()?;
    let attempt = match remove_profile() {
        Ok(value) => ProfileSaveAttempt {
            result: Ok(value),
            profile_effect_possible: true,
        },
        Err(error) if error.code == "plan_drift" => {
            ProfileSaveAttempt::failed_before_profile(error)
        }
        Err(error) => match load_profile() {
            Ok(current) if current == previous => {
                ProfileSaveAttempt::failed_before_profile(error)
            }
            Ok(_) | Err(_) => ProfileSaveAttempt {
                result: Err(AppError::new(
                    "outcome_unclear",
                    doppeldecker_core::i18n::tr(
                        "Das Profil kann trotz Entfernen-Fehler bereits verschwunden sein; Verbindungen und Panes werden vorsorglich verworfen",
                        "Despite the removal error, the profile may already be gone; connections and panes are discarded as a precaution",
                    ),
                )),
                profile_effect_possible: true,
            },
        },
    };
    finish_profile_save(attempt, invalidate)
}

pub(crate) fn load_profile_for_readback<P>(
    path: &Path,
    load: impl FnOnce(&Path) -> io::Result<Vec<VersionedProfile<P>>>,
    mut matches: impl FnMut(&P) -> bool,
) -> Result<Option<VersionedProfile<P>>, AppError> {
    Ok(load(path)
        .map_err(AppError::from)?
        .into_iter()
        .find(|profile| matches(&profile.profile)))
}

impl SecretResolver for KeyringResolver {
    fn resolve(&self, reference: &KeychainSecretReference) -> io::Result<SecretString> {
        use doppeldecker_core::i18n::tr;
        reference.validate()?;
        let entry = keyring::Entry::new(&reference.service, &reference.account).map_err(|_| {
            keyring_io(
                io::ErrorKind::Other,
                tr(
                    "Schlüsselbundzugriff nicht verfügbar",
                    "Keychain access is not available",
                ),
            )
        })?;
        let secret = entry.get_password().map_err(|error| match error {
            keyring::Error::NoEntry => keyring_io(
                io::ErrorKind::NotFound,
                tr("Schlüsselbund-Eintrag fehlt", "Keychain entry is missing"),
            ),
            keyring::Error::NoStorageAccess(_) => keyring_io(
                io::ErrorKind::PermissionDenied,
                tr(
                    "Zugriff auf den System-Schlüsselbund wurde abgelehnt",
                    "Access to the system keychain was denied",
                ),
            ),
            _ => keyring_io(
                io::ErrorKind::Other,
                tr(
                    "Schlüsselbundwert konnte nicht gelesen werden",
                    "Keychain item could not be read",
                ),
            ),
        })?;
        SecretString::new(secret)
    }
}

fn keyring_io(kind: io::ErrorKind, message: &str) -> io::Error {
    io::Error::new(kind, message)
}

fn profile_path(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    Ok(app_config_dir(app)?.join(PROFILE_FILE))
}

fn audit_path(app: &tauri::AppHandle, label: &str) -> Result<PathBuf, AppError> {
    Ok(app_config_dir(app)?.join(crate::window_data_file_name(AUDIT_FILE, label)?))
}

pub(crate) fn find_profile(
    app: &tauri::AppHandle,
    profile_id: &str,
) -> Result<SftpProfile, AppError> {
    core_load_profiles(&profile_path(app)?)
        .map_err(AppError::from)?
        .into_iter()
        .find(|profile| profile.id == profile_id)
        .ok_or_else(|| {
            AppError::new(
                "not_found",
                doppeldecker_core::i18n::tr(
                    "SFTP-Profil wurde nicht gefunden",
                    "SFTP profile was not found",
                ),
            )
        })
}

pub(crate) fn find_versioned_profile(
    app: &tauri::AppHandle,
    profile_id: &str,
) -> Result<VersionedProfile<SftpProfile>, AppError> {
    doppeldecker_core::load_sftp_profiles_versioned(&profile_path(app)?)
        .map_err(AppError::from)?
        .into_iter()
        .find(|profile| profile.profile.id == profile_id)
        .ok_or_else(|| {
            AppError::new(
                "not_found",
                doppeldecker_core::i18n::tr(
                    "SFTP-Profil wurde nicht gefunden",
                    "SFTP profile was not found",
                ),
            )
        })
}

fn connect_fresh_bound(
    app: &tauri::AppHandle,
    profile_id: &str,
    profile_revision: Option<u64>,
) -> Result<(Arc<SftpVfs>, VersionedProfile<SftpProfile>), AppError> {
    let profile = find_versioned_profile(app, profile_id)?;
    let binding =
        RemoteProfileBinding::new(RemoteProfileProtocol::Sftp, profile_id, profile.revision)
            .map_err(AppError::from)?;
    crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &binding)?;
    let connection = SftpVfs::connect(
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
    doppeldecker_core::latest_sftp_profile_revision(&profile_path(app)?, profile_id)
        .map_err(AppError::from)
}

pub(crate) fn cached_connection_bound(
    app: &tauri::AppHandle,
    state: &AppState,
    profile_id: &str,
    profile_revision: Option<u64>,
) -> Result<CachedRemoteConnection<SftpVfs>, AppError> {
    cached_remote_connection(
        app,
        state,
        &state.sftp_connections,
        crate::queue_runtime::RemoteConnectionRequest {
            protocol: RemoteProfileProtocol::Sftp,
            profile_id,
            requested_revision: profile_revision,
        },
        || find_versioned_profile(app, profile_id),
        |profile| {
            SftpVfs::connect(profile.connection, Arc::new(KeyringResolver))
                .map(Arc::new)
                .map_err(AppError::from)
        },
    )
    .map(|(cached, _)| cached)
}

#[tauri::command]
pub(crate) async fn discover_sftp_host_key(
    host: String,
    port: u16,
) -> Result<doppeldecker_core::SftpHostKeyPin, AppError> {
    // „Hostkey ermitteln" ist der erste Klick im Profileditor und trifft
    // naturgemäss oft einen vertippten oder gefilterten Host. Synchron liefe der
    // Verbindungsaufbau auf dem Tauri-/AppKit-Thread; der Core begrenzt ihn jetzt
    // zwar auf 15 Sekunden, aber auch die darf das Fenster nicht stehen.
    tauri::async_runtime::spawn_blocking(move || {
        doppeldecker_core::discover_sftp_host_key(&host, port).map_err(AppError::from)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "io",
            doppeldecker_core::i18n::tr(
                "Hostkey-Worker wurde unterbrochen",
                "Host key worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn list_sftp_agent_keys() -> Result<Vec<SftpPublicKeyIdentity>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        doppeldecker_core::list_sftp_agent_keys().map_err(AppError::from)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) async fn list_sftp_profiles(
    app: tauri::AppHandle,
) -> Result<Vec<VersionedProfile<SftpProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        doppeldecker_core::load_sftp_profiles_versioned(&profile_path(&app)?)
            .map_err(AppError::from)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) async fn save_sftp_profile(
    app: tauri::AppHandle,
    window: WebviewWindow,
    mut profile: SftpProfile,
    secret_id: Option<String>,
    profile_revision: Option<u64>,
) -> Result<Vec<VersionedProfile<SftpProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        profile.validate().map_err(AppError::from)?;
        let id = profile.id.clone();
        let reference = match &profile.connection.authentication {
            SftpAuthenticationReference::Password { secret } => Some(secret.clone()),
            SftpAuthenticationReference::PrivateKey { passphrase, .. } => passphrase.clone(),
            SftpAuthenticationReference::SshAgent { .. } => None,
        };
        let path = profile_path(&app)?;
        let save_result = save_profile_with_secret(
            &state,
            ConnectionSecretPurpose {
                owner: window.label(),
                protocol: "sftp",
                profile_id: &id,
            },
            ProfileSecretUpdate {
                reference: reference.as_ref(),
                secret_id,
            },
            |fresh| {
                if let Some(fresh) = fresh {
                    match &mut profile.connection.authentication {
                        SftpAuthenticationReference::Password { secret } => *secret = fresh,
                        SftpAuthenticationReference::PrivateKey { passphrase, .. } => {
                            *passphrase = Some(fresh);
                        }
                        SftpAuthenticationReference::SshAgent { .. } => {}
                    }
                }
                profile
            },
            |profile| {
                doppeldecker_core::save_sftp_profile_versioned_if_current(
                    &path,
                    profile,
                    profile_revision,
                )
                .map_err(AppError::from)
            },
            || {
                load_profile_for_readback(
                    &path,
                    doppeldecker_core::load_sftp_profiles_versioned,
                    |profile| profile.id == id,
                )
            },
            || {
                // Auch ein Fehler nach dem atomaren Profil-Rename kann bereits den neuen
                // Endpunkt sichtbar gemacht haben. Deshalb wird der alte Cache vor der
                // Fehler-Rückgabe immer fail-closed verworfen.
                state.sftp_connections.lock_recover().remove(&id);
                crate::queue_runtime::invalidate_remote_profile(
                    &app,
                    &state,
                    RemoteProfileProtocol::Sftp,
                    &id,
                );
                if let Ok(Some(revision)) = current_profile_revision(&app, &id) {
                    let binding =
                        RemoteProfileBinding::new(RemoteProfileProtocol::Sftp, &id, revision)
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
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) async fn remove_sftp_profile(
    app: tauri::AppHandle,
    window: WebviewWindow,
    profile_id: String,
    profile_revision: u64,
) -> Result<Vec<VersionedProfile<SftpProfile>>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let path = profile_path(&app)?;
        let attempt = remove_profile_with_readback(
            &state,
            window.label(),
            || {
                load_profile_for_readback(
                    &path,
                    doppeldecker_core::load_sftp_profiles_versioned,
                    |profile| profile.id == profile_id,
                )
            },
            || {
                doppeldecker_core::remove_sftp_profile_versioned_if_current(
                    &path,
                    &profile_id,
                    profile_revision,
                )
                .map_err(AppError::from)
            },
            || {
                state.sftp_connections.lock_recover().remove(&profile_id);
                crate::queue_runtime::invalidate_remote_profile(
                    &app,
                    &state,
                    RemoteProfileProtocol::Sftp,
                    &profile_id,
                );
                let binding = RemoteProfileBinding::new(
                    RemoteProfileProtocol::Sftp,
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
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[derive(serde::Serialize)]
pub(crate) struct SftpConnectionStatus {
    profile_revision: u64,
    identity: SftpServerIdentity,
    capabilities: RemoteCapabilities,
    quarantine_capabilities:
        doppeldecker_core::remote_real_mode::ProviderQuarantineManagementCapabilities,
}

#[cfg(test)]
#[test]
fn connection_profile_wire_sftp() {
    crate::ipc_signature_contract::assert_connection_profile_wire::<SftpProfile, _, _>(
        "sftp",
        doppeldecker_core::ProviderKind::Sftp,
        |profile_revision, identity, capabilities, quarantine_capabilities| SftpConnectionStatus {
            profile_revision,
            identity,
            capabilities,
            quarantine_capabilities,
        },
    );
}

#[tauri::command]
pub(crate) async fn connect_sftp_profile(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
) -> Result<SftpConnectionStatus, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let connection = cached.connection;
        let status = SftpConnectionStatus {
            profile_revision: cached.binding.revision,
            identity: connection.identity(),
            capabilities: connection.capabilities(),
            quarantine_capabilities: doppeldecker_core::ProviderKind::Sftp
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
                "SFTP-Worker wurde unterbrochen",
                "SFTP worker was interrupted",
            ),
        )
    })?
}

#[derive(serde::Serialize)]
pub(crate) struct RemoteDirListing {
    profile_revision: u64,
    path: String,
    parent: Option<String>,
    entries: Vec<serde_json::Value>,
    omitted: Vec<doppeldecker_core::InteractiveListingOmission>,
    session_generation: u64,
    security: doppeldecker_core::sftp::SftpReadSecurity,
}

fn sftp_listing_response(
    profile_revision: u64,
    path: String,
    show_hidden: bool,
    listing: doppeldecker_core::sftp::SftpInteractiveDirectoryListing,
) -> Result<RemoteDirListing, AppError> {
    let mut entries = listing.entries;
    let mut omitted = listing.omitted;
    if !show_hidden {
        entries.retain(|listed| !listed.entry.name.starts_with('.'));
        omitted.retain(|item| !item.is_hidden);
    }
    entries.sort_by(|left, right| {
        right.entry.is_dir.cmp(&left.entry.is_dir).then_with(|| {
            left.entry
                .name
                .to_lowercase()
                .cmp(&right.entry.name.to_lowercase())
        })
    });
    let parent = Path::new(&path)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .filter(|parent| !parent.is_empty());
    Ok(RemoteDirListing {
        profile_revision,
        path,
        parent,
        entries: entries
            .iter()
            .map(|listed| listed.display_entry())
            .collect::<io::Result<Vec<_>>>()
            .map_err(AppError::from)?,
        omitted,
        session_generation: listing.session_generation,
        security: listing.security,
    })
}

#[tauri::command]
pub(crate) async fn scan_sftp_dir(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
    path: String,
    show_hidden: bool,
) -> Result<RemoteDirListing, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let binding = cached.binding.clone();
        let connection = cached.connection;
        let remote_path = Path::new(&path);
        let listing = crate::queue_runtime::retry_read_once(
            || connection.list_interactive_best_effort(remote_path),
            || connection.reconnect(),
        )
        .map_err(AppError::from)?;
        crate::queue_runtime::ensure_profile_bindings_current(
            &app,
            std::slice::from_ref(&binding),
        )?;
        sftp_listing_response(binding.revision, path, show_hidden, listing)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "SFTP-Worker wurde unterbrochen",
                "SFTP worker was interrupted",
            ),
        )
    })?
}

#[tauri::command]
pub(crate) async fn list_sftp_quarantine_runs(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
    target: String,
) -> Result<Vec<QuarantineRun>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let result = list_quarantine_runs(
            cached.connection.as_ref(),
            &crate::queue_runtime::remote_quarantine_base("SFTP", Path::new(&target))?,
            &None,
        )
        .map_err(AppError::from)?;
        crate::queue_runtime::ensure_profile_bindings_current(&app, &[cached.binding])?;
        Ok(result)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) async fn list_sftp_quarantine_entries(
    app: tauri::AppHandle,
    profile_id: String,
    profile_revision: Option<u64>,
    target: String,
    run_id: String,
) -> Result<Vec<QuarantineEntry>, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
        crate::queue_runtime::ensure_requested_profile_revision(profile_revision, &cached.binding)?;
        let result = list_quarantine_entries_for_target(
            cached.connection.as_ref(),
            &crate::queue_runtime::remote_quarantine_base("SFTP", Path::new(&target))?,
            &run_id,
            &None,
            Some(Path::new(&target)),
        )
        .map_err(AppError::from)?;
        crate::queue_runtime::ensure_profile_bindings_current(&app, &[cached.binding])?;
        Ok(result)
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
// Bestehende Top-Level-Argumente bleiben für ältere IPC-Aufrufer kompatibel; die
// zusätzliche Revision darf nicht zugunsten einer künstlichen Kürzung entfallen.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn restore_sftp_quarantine_entry(
    app: tauri::AppHandle,
    window: WebviewWindow,
    profile_id: String,
    profile_revision: Option<u64>,
    target: String,
    run_id: String,
    relative_path: String,
) -> Result<QuarantineRestoreResponse, AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let label = window.label();
        let window_state = state.window(label);
        operation_queue(&app, &window_state, label)?;
        reserve_operation(&window_state)?;
        let result = (|| {
            let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
            crate::queue_runtime::ensure_requested_profile_revision(
                profile_revision,
                &cached.binding,
            )?;
            let connection = cached.connection;
            connection
                .probe_add_only_capabilities_at(Path::new(&target))
                .map_err(AppError::from)?;
            restore_quarantine_entry_for_target(
                connection.as_ref(),
                &crate::queue_runtime::remote_quarantine_base("SFTP", Path::new(&target))?,
                &run_id,
                &relative_path,
                &None,
                Some(Path::new(&target)),
            )
            .map(restore_response)
            .map_err(AppError::from)
        })();
        let succeeded = result.is_ok();
        finish_operation(&app, label, || {
            let _ = crate::emit_to_window(&window, "quarantine-terminal", succeeded);
        });
        result
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
// Siehe `restore_sftp_quarantine_entry`: Der stabile Tauri-Vertrag ist absichtlich
// flach und bindet nun zusätzlich die Profilrevision.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn purge_sftp_quarantine_run(
    app: tauri::AppHandle,
    window: WebviewWindow,
    profile_id: String,
    profile_revision: Option<u64>,
    target: String,
    run_id: String,
    confirmation: String,
) -> Result<(), AppError> {
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        crate::quarantine_commands::verify_quarantine_purge_confirmation(
            &app,
            &run_id,
            &confirmation,
        )?;
        let label = window.label();
        let window_state = state.window(label);
        operation_queue(&app, &window_state, label)?;
        reserve_operation(&window_state)?;
        let result = (|| {
            let cached = cached_connection_bound(&app, &state, &profile_id, profile_revision)?;
            crate::queue_runtime::ensure_requested_profile_revision(
                profile_revision,
                &cached.binding,
            )?;
            let connection = cached.connection;
            connection
                .probe_delete_capability_at(Path::new(&target))
                .map_err(AppError::from)?;
            purge_quarantine_run_for_target(
                connection.as_ref(),
                &crate::queue_runtime::remote_quarantine_base("SFTP", Path::new(&target))?,
                &run_id,
                &None,
                Some(Path::new(&target)),
            )
            .map_err(AppError::from)
        })();
        let succeeded = result.is_ok();
        finish_operation(&app, label, || {
            let _ = crate::emit_to_window(&window, "quarantine-terminal", succeeded);
        });
        result
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

/// Gemeinsame verschachtelte Request-Struktur aller Einweg-Remoteprotokolle.
/// `camelCase` ist ausdrücklich gebunden, weil Tauri verschachtelte Felder nicht
/// zuverlässig wie Top-Level-Argumente umbenennt.
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RemoteSyncRequest {
    pub(crate) profile_id: String,
    #[serde(default)]
    pub(crate) profile_revision: Option<u64>,
    pub(crate) direction: SftpQueueDirection,
    pub(crate) local_root: String,
    pub(crate) remote_root: String,
    pub(crate) options: SyncOptions,
}

/// Bindet den lokalen Ordner und prüft den Remote-Root vollständig, bevor ein
/// Profilsecret gelesen oder ein Handshake gestartet wird. Der kanonische lokale
/// Pfad wird anschließend auch im Queueeintrag verwendet; damit planen und führen
/// spätere Schritte nicht gegen einen anderen bloß lexikalischen Alias aus.
pub(crate) fn prevalidate_remote_sync_roots(
    local_root: &str,
    remote_root: &str,
) -> Result<(String, String), AppError> {
    let local = ProviderEndpoint::local(Path::new(local_root)).map_err(AppError::from)?;
    let local_root =
        doppeldecker_core::fileops::path_to_utf8(local.root()).map_err(AppError::from)?;
    let remote = Path::new(remote_root);
    let normalized =
        doppeldecker_core::validate_file_operation_root(remote).map_err(AppError::from)?;
    if normalized != remote {
        return Err(AppError::new(
            "invalid_input",
            doppeldecker_core::i18n::tr(
                "Remote-Sync-Root muss absolut und lexikalisch normalisiert sein",
                "Remote sync root must be absolute and lexically normalized",
            ),
        ));
    }
    Ok((local_root, remote_root.to_owned()))
}

#[tauri::command]
pub(crate) async fn prepare_sftp_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: RemoteSyncRequest,
) -> Result<RealRunPreview, AppError> {
    let window_state = app.state::<AppState>().window(window.label());
    let generation = window_state
        .sftp_sync_generation
        .load(std::sync::atomic::Ordering::Acquire);
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        // Schon die Vorbereitung mutiert den gewählten Providerroot durch Capability-
        // und Restore-Proben. Queue-Prozessbesitz und Single-Flight müssen deshalb vor
        // dem Verbindungsaufbau gelten, nicht erst beim später bestätigten Lauf.
        let label = window.label();
        let RemoteSyncRequest {
            profile_id,
            profile_revision,
            direction,
            local_root,
            remote_root,
            options,
        } = request;
        options.validate().map_err(AppError::from)?;
        let (local_root, remote_root) = prevalidate_remote_sync_roots(&local_root, &remote_root)?;
        with_reserved_operation(&app, label, &window_state, || {
            let (connection, profile) = connect_fresh_bound(&app, &profile_id, profile_revision)?;
            let binding = RemoteProfileBinding::new(
                RemoteProfileProtocol::Sftp,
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
                SftpQueueDirection::Upload => prepare_sftp_upload(
                    Path::new(&local_root),
                    connection,
                    Path::new(&remote_root),
                    options.clone(),
                ),
                SftpQueueDirection::Download => prepare_sftp_download(
                    connection,
                    Path::new(&remote_root),
                    Path::new(&local_root),
                    options.clone(),
                ),
            }
            .map_err(AppError::from)?;
            let preview = prepared.preview().clone();
            let operation = QueueOperation::SftpSync {
                direction,
                connection: Box::new(profile.profile.connection),
                local_root,
                remote_root,
                options,
                expected_plan: Box::new(preview.plan.clone()),
            };
            let profile_bindings = vec![binding];
            crate::queue_runtime::store_profile_bound_pending_for_generation(
                &app,
                &state,
                &window_state.pending_sftp_real,
                &profile_bindings,
                PendingRemoteRealRun {
                    prepared,
                    operation,
                    profile_bindings: profile_bindings.clone(),
                },
                (&window_state.sftp_sync_generation, generation),
            )?;
            Ok(preview)
        })
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?
}

#[tauri::command]
pub(crate) fn discard_sftp_sync(window: WebviewWindow, state: State<AppState>) {
    let window_state = state.window(window.label());
    crate::queue_runtime::discard_sync_preparation(
        &window_state.pending_sftp_real,
        &window_state.sftp_sync_generation,
    );
}

#[tauri::command]
pub(crate) fn run_sftp_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    state: State<AppState>,
    effects_confirmed: bool,
) -> Result<(), AppError> {
    let label = window.label().to_owned();
    let window_state = state.window(&label);
    operation_queue(&app, &window_state, &label)?;
    let audit = audit_path(&app, &label)?;
    let (cancel, prepared, ()) = take_pending_for_operation(
        &state,
        &window_state,
        &window_state.pending_sftp_real,
        doppeldecker_core::i18n::tr(
            "Keine SFTP-Vorbereitung vorhanden",
            "No SFTP preparation available",
        ),
        |pending| {
            crate::queue_runtime::ensure_profile_bindings_current(&app, &pending.profile_bindings)?;
            validate_run_confirmation(pending.prepared.preview(), effects_confirmed)
        },
    )?;
    // Wie FTPS, WebDAV, SMB und Providersync läuft auch SFTP über den gemeinsamen
    // Ablauf: erneute Bindungsprüfung, Hintergrundthread, gedrosselter Fortschritt,
    // nachgereichtes Terminalevent und Freigabe der Single-Flight-Schranke. Eine
    // eigene Kopie hier würde bei jeder Änderung an dieser Reihenfolge auseinanderlaufen.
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
}

fn validate_run_confirmation(
    _preview: &doppeldecker_core::RealRunPreview,
    effects_confirmed: bool,
) -> Result<(), AppError> {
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
}

pub(crate) type EnqueueSftpRequest =
    EnqueueRemoteSyncRequest<doppeldecker_core::SftpConnectionConfig>;

#[tauri::command]
pub(crate) fn enqueue_sftp_sync(
    app: tauri::AppHandle,
    window: WebviewWindow,
    state: State<AppState>,
    request: EnqueueSftpRequest,
) -> Result<FrontendQueueSnapshot, AppError> {
    let label = window.label();
    let window_state = state.window(label);
    let queue = enqueue_protocol_sync(&app, label, &state, &window_state, request, |id| {
        find_profile(&app, id).map(|profile| profile.connection)
    })?;
    emit_queue_snapshot(&app, label, &queue);
    start_queue_worker(app, label.to_owned());
    Ok(queue.snapshot().into())
}

/// Der normale Queue-Worker führt bei Remote-Einträgen nur die frische, lesende
/// Vorbereitung aus. Die zufällige Phrase muss danach separat bestätigt werden.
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
    match prepare_sftp_queue_entry(queue, entry, Arc::new(KeyringResolver)) {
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
                &window_state.pending_sftp_queue,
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
                        "SFTP-Lauf ist geprüft; Queue öffnen und die angezeigte Wirkung bestätigen",
                        "SFTP run is verified; open the queue and confirm the displayed effects",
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
pub(crate) fn approve_sftp_queue_entry(
    app: tauri::AppHandle,
    window: WebviewWindow,
    state: State<AppState>,
    operation_id: String,
    effects_confirmed: bool,
) -> Result<FrontendQueueSnapshot, AppError> {
    let label = window.label().to_owned();
    let window_state = state.window(&label);
    let queue = operation_queue(&app, &window_state, &label)?;
    let audit = audit_path(&app, &label)?;
    crate::queue_runtime::ensure_queue_pending_current_or_reset(
        &app,
        &label,
        &queue,
        &window_state.pending_sftp_queue,
        &operation_id,
        |pending| &pending.profile_bindings,
        |pending| pending.prepared.operation_id(),
    )?;
    let (cancel, prepared, ()) = take_pending_for_operation(
        &state,
        &window_state,
        &window_state.pending_sftp_queue,
        doppeldecker_core::i18n::tr(
            "SFTP-Queue-Vorbereitung fehlt im RAM",
            "SFTP queue preparation is missing in RAM",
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
                        "SFTP-Queue-Vorbereitung gehört zu einem anderen Eintrag",
                        "SFTP queue preparation belongs to another entry",
                    ),
                ));
            }
            validate_run_confirmation(prepared.prepared.preview(), effects_confirmed)
        },
    )?;
    let queue_for_worker = queue.clone();
    let operation_for_worker = operation_id.clone();
    std::thread::spawn(move || {
        if let Err(error) =
            crate::queue_runtime::ensure_profile_bindings_current(&app, &prepared.profile_bindings)
        {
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
                                "SFTP-Queue lieferte einen unerwarteten Ergebnistyp",
                                "SFTP queue returned an unexpected result type",
                            ),
                        ),
                    );
                }
                Err(error) => {
                    let mut error = AppError::from(error);
                    // Fehler vor `Running` (Ablauf, Reconnect oder Drift) lassen den
                    // Eintrag noch auf RemoteRun stehen. Ohne das RAM-Objekt muss er
                    // wieder Pending werden, damit der Worker vollständig neu prüft.
                    let still_waiting = queue_for_worker.snapshot().entries.iter().any(|entry| {
                        entry.operation_id == operation_for_worker
                            && entry.state == doppeldecker_core::QueueState::AwaitingConfirmation
                    });
                    if still_waiting {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connection_editor_wire_matches_frontend_fixture() {
        let fixture: serde_json::Value = serde_json::from_str(include_str!(
            "../../tools/tests/connection-editor-wire.json"
        ))
        .unwrap();
        macro_rules! assert_reply {
            ($name:literal, $value:expr) => {
                assert_eq!(
                    serde_json::to_value($value).unwrap(),
                    fixture[$name]["reply"]
                )
            };
        }
        assert_reply!(
            "discover_sftp_host_key",
            doppeldecker_core::SftpHostKeyPin {
                algorithm: "ssh-ed25519".into(),
                sha256: [11; 32],
            }
        );
        assert_reply!(
            "discover_ftps_certificate",
            doppeldecker_core::FtpsCertificatePin { sha256: [7; 32] }
        );
        assert_reply!(
            "verify_ftps_certificate",
            doppeldecker_core::FtpsCertificatePin { sha256: [9; 32] }
        );
        assert_reply!(
            "discover_webdav_certificate",
            doppeldecker_core::WebDavCertificatePin { sha256: [5; 32] }
        );
        assert_reply!(
            "discover_smb_server",
            doppeldecker_core::SmbServerDiscovery {
                server_guid: [6; 16],
                dialect: 785,
                encryption_capable: true,
                signing_required: true,
            }
        );
        assert_reply!(
            "list_sftp_agent_keys",
            [SftpPublicKeyIdentity {
                comment: "Asynchroner Testschlüssel".into(),
                algorithm: "ssh-ed25519".into(),
                sha256: [23; 32],
            }]
        );
        assert_reply!(
            "capture_connection_secret",
            CapturedConnectionSecret {
                secret_id: "mock-pending-secret-1".into(),
            }
        );
        assert_reply!("discard_connection_secret", ());
    }

    use std::collections::HashMap;
    use std::sync::atomic::Ordering;

    #[test]
    fn sftp_listing_payload_bindet_generation_und_sicherheitsklasse_atomar() {
        let payload = sftp_listing_response(
            11,
            "/".into(),
            false,
            doppeldecker_core::sftp::SftpInteractiveDirectoryListing {
                entries: Vec::new(),
                omitted: vec![doppeldecker_core::InteractiveListingOmission {
                    display_name: r"Zeile\nneu.txt".into(),
                    is_hidden: false,
                    reason: "Dateityp nicht belegt".into(),
                }],
                session_generation: 7,
                security: doppeldecker_core::sftp::SftpReadSecurity::SftpPathBestEffort,
            },
        )
        .unwrap();
        let json = serde_json::to_value(payload).unwrap();
        let contract = crate::browser_commands::remote_dir_wire_contract();
        let mut shape = contract["listing"].clone();
        shape
            .as_object_mut()
            .unwrap()
            .extend(contract["sftp"].as_object().unwrap().clone());
        crate::browser_commands::assert_wire_object(&json, &shape);
        crate::browser_commands::assert_wire_object(&json["omitted"][0], &contract["omission"]);
        assert_eq!(json["profile_revision"], 11);
        assert_eq!(json["session_generation"], 7);
        assert_eq!(json["security"], contract["sftpSecurity"][0]);
        assert_eq!(json["omitted"][0]["display_name"], "Zeile\\nneu.txt");
        let unknown = RemoteDirListing {
            profile_revision: 11,
            path: "/".into(),
            parent: None,
            entries: {
                use doppeldecker_core::{LocalVfs, ProviderInteractiveEntry, Vfs};
                let area = tempfile::tempdir().unwrap();
                std::fs::write(area.path().join("datei.txt"), b"Inhalt").unwrap();
                let entry = LocalVfs::new()
                    .list_complete(&area.path().canonicalize().unwrap())
                    .unwrap()
                    .entries
                    .remove(0)
                    .entry;
                [false, true]
                    .into_iter()
                    .map(|size_known| {
                        ProviderInteractiveEntry {
                            entry: entry.clone(),
                            safely_decoded: true,
                            size_known,
                        }
                        .display_entry()
                        .unwrap()
                    })
                    .collect()
            },
            omitted: Vec::new(),
            session_generation: 7,
            security: doppeldecker_core::sftp::SftpReadSecurity::SftpPathBestEffort,
        };
        let json = serde_json::to_value(unknown).unwrap();
        let mut entry_shape = contract["entry"].clone();
        entry_shape["size"] = serde_json::json!("number|null");
        for entry in json["entries"].as_array().unwrap() {
            crate::browser_commands::assert_wire_object(entry, &entry_shape);
        }
        assert!(json["entries"][0]["size"].is_null());
        assert_eq!(json["entries"][1]["size"], 6);
    }

    #[derive(Default)]
    struct FakeSecretStore {
        values: std::sync::Mutex<HashMap<(String, String), String>>,
    }

    #[derive(Default)]
    struct WriteActsThenFailsStore {
        inner: FakeSecretStore,
    }

    impl ProfileSecretStore for WriteActsThenFailsStore {
        fn read(
            &self,
            reference: &KeychainSecretReference,
        ) -> Result<Option<Zeroizing<String>>, AppError> {
            self.inner.read(reference)
        }

        fn write(
            &self,
            reference: &KeychainSecretReference,
            _secret: &str,
        ) -> Result<(), AppError> {
            // Simuliert einen fremden Austausch zwischen unserem Write und dem
            // Readback. Ohne atomaren Eigentumsbeleg darf der Fehlerpfad diesen
            // inzwischen fremden Wert keinesfalls entfernen.
            self.inner.write(reference, "fremder-austausch")?;
            Err(AppError::new(
                "keyring",
                "Schreiben wirkte, meldete aber einen Fehler",
            ))
        }

        fn remove(&self, reference: &KeychainSecretReference) -> Result<(), AppError> {
            self.inner.remove(reference)
        }
    }

    impl FakeSecretStore {
        fn value(&self, reference: &KeychainSecretReference) -> Option<String> {
            self.values
                .lock_recover()
                .get(&(reference.service.clone(), reference.account.clone()))
                .cloned()
        }

        fn len(&self) -> usize {
            self.values.lock_recover().len()
        }
    }

    impl ProfileSecretStore for FakeSecretStore {
        fn read(
            &self,
            reference: &KeychainSecretReference,
        ) -> Result<Option<Zeroizing<String>>, AppError> {
            Ok(self.value(reference).map(Zeroizing::new))
        }

        fn write(&self, reference: &KeychainSecretReference, secret: &str) -> Result<(), AppError> {
            self.values.lock_recover().insert(
                (reference.service.clone(), reference.account.clone()),
                secret.to_owned(),
            );
            Ok(())
        }

        fn remove(&self, reference: &KeychainSecretReference) -> Result<(), AppError> {
            self.values
                .lock_recover()
                .remove(&(reference.service.clone(), reference.account.clone()));
            Ok(())
        }
    }

    #[test]
    fn remote_sync_request_akzeptiert_verschachtelte_frontend_feldnamen() {
        let request: RemoteSyncRequest = serde_json::from_value(serde_json::json!({
            "profileId": "server",
            "profileRevision": 21,
            "direction": "Upload",
            "localRoot": "/lokal",
            "remoteRoot": "/remote",
            "options": serde_json::to_value(SyncOptions::default()).unwrap()
        }))
        .unwrap();

        assert_eq!(request.profile_id, "server");
        assert_eq!(request.profile_revision, Some(21));
        assert_eq!(request.local_root, "/lokal");
        assert_eq!(request.remote_root, "/remote");
        assert_eq!(request.direction, SftpQueueDirection::Upload);
    }

    #[test]
    fn remote_sync_roots_werden_vor_jedem_providerzugriff_vollstaendig_geprueft() {
        let local = tempfile::tempdir().unwrap();
        let (bound_local, bound_remote) =
            prevalidate_remote_sync_roots(local.path().to_str().unwrap(), "/remote").unwrap();
        assert_eq!(
            Path::new(&bound_local),
            local.path().canonicalize().unwrap()
        );
        assert_eq!(bound_remote, "/remote");

        let error = prevalidate_remote_sync_roots(
            local.path().to_str().unwrap(),
            "/remote/../anderes-ziel",
        )
        .unwrap_err();
        assert_eq!(error.code, "invalid_input");

        let missing = local.path().join("fehlt");
        assert!(prevalidate_remote_sync_roots(missing.to_str().unwrap(), "/remote").is_err());
    }

    #[test]
    fn profilfehler_laesst_altes_secret_fuer_alle_protokolle_unveraendert() {
        for protocol in ["sftp", "ftps", "webdav", "smb"] {
            let reference = KeychainSecretReference::new("Doppeldecker-Test", protocol).unwrap();
            let store = FakeSecretStore::default();
            store.write(&reference, "vorher").unwrap();
            let state = AppState::default();
            let mut reads = 0;

            let error = save_profile_with_secret_using(
                &state,
                &store,
                Some(&reference),
                Some("neu".into()),
                |fresh| fresh.unwrap().account,
                |_| Err::<(), _>(AppError::new("io", "Profildatei absichtlich gesperrt")),
                || {
                    reads += 1;
                    Ok(Some(VersionedProfile {
                        profile: "altes-profil".to_owned(),
                        revision: 1,
                    }))
                },
            )
            .unwrap_err();

            assert_eq!(error.code, "io", "Protokoll {protocol}");
            assert_eq!(store.value(&reference).as_deref(), Some("vorher"));
            assert_eq!(
                store.len(),
                1,
                "Der neue Eintrag wurde entfernt ({protocol})"
            );
        }
    }

    #[test]
    fn profilfehler_entfernt_neues_secret_fuer_alle_protokolle() {
        for protocol in ["sftp", "ftps", "webdav", "smb"] {
            let reference = KeychainSecretReference::new("Doppeldecker-Test", protocol).unwrap();
            let store = FakeSecretStore::default();
            let state = AppState::default();
            let mut reads = 0;

            let error = save_profile_with_secret_using(
                &state,
                &store,
                Some(&reference),
                Some("neu".into()),
                |fresh| fresh.unwrap().account,
                |_| Err::<(), _>(AppError::new("io", "Profildatei absichtlich gesperrt")),
                || {
                    reads += 1;
                    Ok(None::<VersionedProfile<String>>)
                },
            )
            .unwrap_err();

            assert_eq!(error.code, "io", "Protokoll {protocol}");
            assert_eq!(store.value(&reference), None);
            assert_eq!(store.len(), 0);
        }
    }

    #[test]
    fn plan_drift_rollt_frisches_secret_ohne_profilinvalidierung_zurueck() {
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "geteilt").unwrap();
        let store = FakeSecretStore::default();
        store.write(&reference, "vorher").unwrap();
        let state = AppState::default();
        let mut readbacks = 0;

        let error = save_profile_with_secret_using(
            &state,
            &store,
            Some(&reference),
            Some("neu".into()),
            |fresh| fresh.unwrap().account,
            |_| Err::<(), _>(AppError::new("plan_drift", "neuerer Profilstand")),
            || {
                readbacks += 1;
                Ok(Some(VersionedProfile {
                    profile: "neuerer-stand".to_owned(),
                    revision: 2,
                }))
            },
        )
        .unwrap_err();

        assert_eq!(error.code, "plan_drift");
        assert_eq!(
            readbacks, 1,
            "nach mutationsfreiem CAS-Fehler ist kein Readback nötig"
        );
        assert_eq!(store.value(&reference).as_deref(), Some("vorher"));
        assert_eq!(store.len(), 1, "frischer Zufallseintrag muss entfernt sein");
    }

    #[test]
    fn spaeter_speicherfehler_mit_neuer_revision_invalidiert_unveraendertes_profil() {
        for revision_changed in [false, true] {
            let store = FakeSecretStore::default();
            let profile = "gleiches-profil";
            let revision = std::cell::Cell::new(1);
            let mut invalidated = false;
            let attempt = save_profile_with_secret_under_transaction(
                &store,
                None,
                None,
                |_| profile,
                |saved| {
                    assert_eq!(saved, profile);
                    if revision_changed {
                        revision.set(2);
                    }
                    Err::<(), _>(AppError::new("io", "Eltern-fsync fehlgeschlagen"))
                },
                || {
                    Ok(Some(VersionedProfile {
                        profile,
                        revision: revision.get(),
                    }))
                },
            );
            let error = finish_profile_save(attempt, || invalidated = true).unwrap_err();

            assert_eq!(invalidated, revision_changed);
            if revision_changed {
                assert_eq!(error.code, "outcome_unclear");
            } else {
                assert_eq!(error.code, "io");
                assert_eq!(error.message, "Eltern-fsync fehlgeschlagen");
            }
            assert_eq!(store.len(), 0);
        }
    }

    #[test]
    fn sichtbarer_profilcommit_mit_spaetem_fehler_behaelt_neues_secret() {
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "alt").unwrap();
        let store = FakeSecretStore::default();
        store.write(&reference, "vorher").unwrap();
        let state = AppState::default();
        let desired = std::sync::Mutex::new(None::<String>);
        let mut reads = 0;

        let error = save_profile_with_secret_using(
            &state,
            &store,
            Some(&reference),
            Some("neu".into()),
            |fresh| {
                let profile = fresh.unwrap().account;
                *desired.lock_recover() = Some(profile.clone());
                profile
            },
            |_| Err::<(), _>(AppError::new("io", "Eltern-fsync fehlgeschlagen")),
            || {
                reads += 1;
                if reads == 1 {
                    Ok(Some(VersionedProfile {
                        profile: "altes-profil".to_owned(),
                        revision: 1,
                    }))
                } else {
                    Ok(desired
                        .lock_recover()
                        .clone()
                        .map(|profile| VersionedProfile {
                            profile,
                            revision: 2,
                        }))
                }
            },
        )
        .unwrap_err();

        assert_eq!(error.code, "outcome_unclear");
        assert_eq!(store.value(&reference).as_deref(), Some("vorher"));
        assert_eq!(
            store.len(),
            2,
            "Der sichtbar referenzierte neue Wert muss bleiben"
        );
    }

    #[test]
    fn direkter_ipc_secretwechsel_ueberschreibt_keine_alte_referenz() {
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "alt").unwrap();
        let store = FakeSecretStore::default();
        store.write(&reference, "vorher").unwrap();
        let state = AppState::default();

        let saved_reference = save_profile_with_secret_using(
            &state,
            &store,
            Some(&reference),
            Some("neu".into()),
            |fresh| fresh.unwrap(),
            Ok,
            || {
                Ok(Some(VersionedProfile {
                    profile: reference.clone(),
                    revision: 1,
                }))
            },
        )
        .unwrap();

        assert_ne!(saved_reference, reference);
        assert_eq!(store.value(&reference).as_deref(), Some("vorher"));
        assert_eq!(store.value(&saved_reference).as_deref(), Some("neu"));
    }

    #[test]
    fn unklar_wirkender_schluesselbund_schreibfehler_loescht_nie_blind() {
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "alt").unwrap();
        let store = WriteActsThenFailsStore::default();
        let state = AppState::default();

        let error = save_profile_with_secret_using(
            &state,
            &store,
            Some(&reference),
            Some("neu".into()),
            |fresh| fresh.unwrap().account,
            |_| Ok::<(), AppError>(()),
            || Ok(None::<VersionedProfile<String>>),
        )
        .unwrap_err();

        assert_eq!(error.code, "outcome_unclear");
        assert_eq!(
            store.inner.len(),
            1,
            "Ohne atomaren Eigentumsbeleg darf der sichtbare Wert nicht gelöscht werden"
        );
        assert!(store
            .inner
            .values
            .lock_recover()
            .values()
            .any(|value| value == "fremder-austausch"));
    }

    #[test]
    fn frische_schluesselbundreferenz_hat_256_bit_systemzufall() {
        let original = KeychainSecretReference::new("Doppeldecker-Test", "alt").unwrap();
        let store = FakeSecretStore::default();

        let first = fresh_secret_reference(&store, &original).unwrap();
        let second = fresh_secret_reference(&store, &original).unwrap();
        let first_random = first.account.strip_prefix("doppeldecker-secret-").unwrap();

        assert_eq!(first_random.len(), 64);
        assert!(first_random.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn exit_bleibt_zwischen_secretwirkung_und_profilspeicherung_gesperrt() {
        let reference = KeychainSecretReference::new("Doppeldecker-Test", "alt").unwrap();
        let store = FakeSecretStore::default();
        let state = AppState::default();
        let exit_was_blocked = std::sync::atomic::AtomicBool::new(false);

        save_profile_with_secret_using(
            &state,
            &store,
            Some(&reference),
            Some("neu".into()),
            |fresh| fresh.unwrap().account,
            |saved_profile| {
                // Zu diesem Zeitpunkt ist der neue Schlüsselbundwert bereits
                // wirksam, die Profildatei aber noch nicht geschrieben. Genau hier
                // darf ein nativer Exit den Prozess nicht beenden.
                assert!(store.len() > 0);
                let assessment = crate::app_commands::assess_app_exit(&state);
                exit_was_blocked.store(assessment.must_prevent_exit(), Ordering::Release);
                Ok::<_, AppError>(saved_profile)
            },
            || Ok(None::<VersionedProfile<String>>),
        )
        .unwrap();

        assert!(exit_was_blocked.load(Ordering::Acquire));
        assert!(!state.profile_transaction_active.load(Ordering::Acquire));
        let after = crate::app_commands::assess_app_exit(&state);
        assert!(!after.must_prevent_exit());
    }

    #[test]
    fn profilfehler_invalidiert_cache_vor_der_rueckgabe() {
        let invalidated = std::sync::atomic::AtomicBool::new(false);
        let result = finish_profile_save(
            ProfileSaveAttempt::<()> {
                result: Err(AppError::new(
                    "outcome_unclear",
                    "Commit möglicherweise sichtbar",
                )),
                profile_effect_possible: true,
            },
            || invalidated.store(true, Ordering::Release),
        );

        assert!(invalidated.load(Ordering::Acquire));
        assert_eq!(result.unwrap_err().code, "outcome_unclear");
    }

    #[test]
    fn fehler_vor_jeder_profilwirkung_invalidiert_keinen_cache() {
        let invalidated = std::sync::atomic::AtomicBool::new(false);
        let result = finish_profile_save(
            ProfileSaveAttempt::<()>::failed_before_profile(AppError::new(
                "io",
                "Schreiben begann nicht",
            )),
            || invalidated.store(true, Ordering::Release),
        );

        assert!(!invalidated.load(Ordering::Acquire));
        assert_eq!(result.unwrap_err().code, "io");
    }

    #[test]
    fn wirkendes_remove_mit_spaetem_fehler_invalidiert_alle_protokolle() {
        for protocol in ["sftp", "ftps", "webdav", "smb"] {
            let state = AppState::default();
            let current = std::sync::Mutex::new(Some(VersionedProfile {
                profile: "profil".to_owned(),
                revision: 1,
            }));
            let mut invalidated = false;
            let mut invalidated_while_transaction_active = false;
            let error = remove_profile_with_readback(
                &state,
                "main",
                || Ok(current.lock_recover().clone()),
                || {
                    current.lock_recover().take();
                    Err::<(), _>(AppError::new("io", "Eltern-fsync fehlgeschlagen"))
                },
                || {
                    invalidated = true;
                    invalidated_while_transaction_active =
                        state.profile_transaction_active.load(Ordering::Acquire);
                },
            )
            .unwrap_err();

            assert_eq!(error.code, "outcome_unclear", "Protokoll {protocol}");
            assert!(invalidated, "Protokoll {protocol}");
            assert!(
                invalidated_while_transaction_active,
                "Protokoll {protocol}: Invalidierung lag außerhalb der Profiltransaktion"
            );
        }
    }

    #[test]
    fn native_secret_ids_sind_single_flight_einmalig_und_fenstergebunden() {
        let state = AppState::default();
        let capture = begin_secret_capture(&state).unwrap();
        let second = match begin_secret_capture(&state) {
            Ok(_) => panic!("Zweiter nativer Prompt wurde parallel zugelassen"),
            Err(error) => error,
        };
        assert_eq!(second.code, "busy");
        drop(capture);

        let captured = store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
            Ok(Some(Zeroizing::new("nur-im-test".to_owned())))
        })
        .unwrap();
        assert_eq!(
            take_pending_connection_secret(
                &state,
                "window-1",
                "sftp",
                "profil-1",
                Some(captured.secret_id.clone())
            )
            .unwrap_err()
            .code,
            "secret_owner_mismatch"
        );
        let window = state.window("main");
        let _transaction = begin_profile_transaction(&state, "main", &window).unwrap();
        let secret = take_pending_connection_secret(
            &state,
            "main",
            "sftp",
            "profil-1",
            Some(captured.secret_id.clone()),
        )
        .unwrap()
        .unwrap();
        assert_eq!(secret.as_str(), "nur-im-test");
        assert_eq!(
            take_pending_connection_secret(
                &state,
                "main",
                "sftp",
                "profil-1",
                Some(captured.secret_id)
            )
            .unwrap_err()
            .code,
            "secret_expired"
        );
    }

    #[test]
    fn native_secret_id_kann_nicht_fuer_fremden_zweck_verbraucht_werden() {
        let state = AppState::default();
        let captured = store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
            Ok(Some(Zeroizing::new("nur-im-test".to_owned())))
        })
        .unwrap();

        for (protocol, profile_id) in [("smb", "profil-1"), ("sftp", "profil-2")] {
            assert_eq!(
                take_pending_connection_secret(
                    &state,
                    "main",
                    protocol,
                    profile_id,
                    Some(captured.secret_id.clone()),
                )
                .unwrap_err()
                .code,
                "secret_purpose_mismatch"
            );
        }
        assert!(expire_pending_connection_secret(
            &state,
            &captured.secret_id
        ));
        assert!(!expire_pending_connection_secret(
            &state,
            &captured.secret_id
        ));
    }

    #[test]
    fn fensterschluss_verwirft_nur_eigene_pending_secret_ids() {
        let state = AppState::default();
        let main = store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
            Ok(Some(Zeroizing::new("main-test".to_owned())))
        })
        .unwrap();
        let other = store_captured_secret_using(&state, "window-1", "smb", "profil-2", || {
            Ok(Some(Zeroizing::new("window-test".to_owned())))
        })
        .unwrap();

        discard_connection_secrets_for_owner(&state, "main");

        assert!(!state
            .pending_connection_secrets
            .lock_recover()
            .contains_key(&main.secret_id));
        assert!(state
            .pending_connection_secrets
            .lock_recover()
            .contains_key(&other.secret_id));
    }

    #[test]
    fn close_purge_kann_keine_verspaetete_secret_erfassung_hinterlassen() {
        let state = AppState::default();
        let window = state.window("main");

        let error = match store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
            // Deterministische Nachbildung des kritischen Interleavings: Der
            // native Dialog hat seinen Wert schon geliefert. Danach setzt
            // CloseRequested das Gate und leert die bisherige Map, bevor die
            // Capture-Seite ihren neuen Eintrag anlegen kann.
            window.closing.store(true, Ordering::Release);
            discard_connection_secrets_for_owner(&state, "main");
            Ok(Some(Zeroizing::new("zu-spaet".to_owned())))
        }) {
            Ok(_) => panic!("Verspätetes Secret wurde nach dem Close-Purge eingetragen"),
            Err(error) => error,
        };

        assert_eq!(error.code, "cancelled");
        assert!(state.pending_connection_secrets.lock_recover().is_empty());

        window.closing.store(false, Ordering::Release);
        state.exit_in_progress.store(true, Ordering::Release);
        let exit_error =
            match store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
                Ok(Some(Zeroizing::new("im-exit".to_owned())))
            }) {
                Ok(_) => panic!("Secret wurde während der Exit-Prüfung eingetragen"),
                Err(error) => error,
            };
        assert_eq!(exit_error.code, "cancelled");
        assert!(state.pending_connection_secrets.lock_recover().is_empty());
    }

    #[test]
    fn pending_secret_wird_durch_den_hintergrundablauf_real_entfernt() {
        let state = Arc::new(AppState::default());
        let captured = store_captured_secret_using(&state, "main", "sftp", "profil-1", || {
            Ok(Some(Zeroizing::new("ablauf-test".to_owned())))
        })
        .unwrap();
        let expiring_state = state.clone();
        let expiring_id = captured.secret_id.clone();

        tauri::async_runtime::block_on(async move {
            schedule_pending_secret_expiry(Duration::from_millis(1), move || {
                expire_pending_connection_secret(&expiring_state, &expiring_id);
            });
            tokio::time::sleep(Duration::from_millis(20)).await;
        });

        assert!(state.pending_connection_secrets.lock_recover().is_empty());
    }
}
