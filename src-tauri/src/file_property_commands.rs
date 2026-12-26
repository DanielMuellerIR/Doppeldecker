//! Gewöhnliche Metadatenänderungen im verursachenden Fenster.
use crate::bidirectional_commands::{
    resolve_endpoint, validate_registry_profile, BidirectionalEndpointRequest,
};
use crate::mutex::MutexExt;
use crate::{AppError, AppState, WindowState};
use doppeldecker_core::file_properties::{
    change_local_ownership, change_local_permissions_recursive, resolve_local_owner_edit,
    OwnerEditRow, PermissionEditRow,
};
use doppeldecker_core::i18n::tr;
use std::path::Path;
use std::{collections::VecDeque, sync::Arc};
use tauri::{Manager, WebviewWindow};

#[path = "file_flag_commands.rs"]
pub(crate) mod flags;

#[path = "file_comment_commands.rs"]
pub(crate) mod comments;
#[path = "file_tag_commands.rs"]
pub(crate) mod tags;
#[path = "file_visibility_commands.rs"]
pub(crate) mod visibility;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct PermissionEditRequest {
    request_id: String,
    provider: String,
    root: String,
    names: Vec<String>,
    mode: String,
    #[serde(default)]
    profile_id: Option<String>,
    #[serde(default)]
    profile_revision: Option<u64>,
    #[serde(default)]
    recursive: bool,
    #[serde(default)]
    administrator: bool,
}

#[derive(Default)]
pub(crate) struct PropertyEditCache {
    active: Option<(String, doppeldecker_core::Cancel)>,
    early_cancels: VecDeque<String>,
}
impl PropertyEditCache {
    fn begin(&mut self, id: &str) -> Result<(), AppError> {
        if self.active.is_some() {
            return Err(AppError::new(
                "busy",
                tr(
                    "Eine Metadatenänderung dieses Fensters läuft bereits",
                    "A metadata edit for this window is already running",
                ),
            ));
        }
        let cancel = doppeldecker_core::Cancel::new();
        if let Some(index) = self.early_cancels.iter().position(|value| value == id) {
            self.early_cancels.remove(index);
            cancel.cancel();
        }
        self.active = Some((id.to_owned(), cancel));
        Ok(())
    }
    fn bind(&mut self, id: &str, cancel: &doppeldecker_core::Cancel) -> Result<(), AppError> {
        let Some((current, pending)) = &mut self.active else {
            return Err(AppError::new(
                "interrupted",
                tr(
                    "Metadatenänderung nicht mehr aktiv",
                    "Metadata edit is no longer active",
                ),
            ));
        };
        if current != id {
            return Err(AppError::new(
                "interrupted",
                tr(
                    "Andere Metadatenänderung aktiv",
                    "Another metadata edit is active",
                ),
            ));
        }
        if pending.is_cancelled() {
            cancel.cancel();
        }
        *pending = cancel.clone();
        Ok(())
    }
    fn cancel(&mut self, id: &str) {
        if let Some((current, cancel)) = &self.active {
            if current == id {
                cancel.cancel();
                return;
            }
        }
        if !self.early_cancels.iter().any(|value| value == id) {
            if self.early_cancels.len() == 64 {
                self.early_cancels.pop_front();
            }
            self.early_cancels.push_back(id.to_owned());
        }
    }
}
struct PropertyEditGuard {
    owner: Arc<WindowState>,
    id: String,
}
impl Drop for PropertyEditGuard {
    fn drop(&mut self) {
        let mut cache = self.owner.property_edits.lock_recover();
        if cache.active.as_ref().is_some_and(|(id, _)| id == &self.id) {
            cache.active = None;
        }
    }
}
async fn run_cancellable_property_edit<T: Send + 'static>(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request_id: String,
    interrupted_message: &'static str,
    edit: impl FnOnce(Option<&Path>, &doppeldecker_core::Cancel) -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    validate_request_id(&request_id)?;
    let sandbox = crate::sandbox_root()?;
    let state = app.state::<AppState>().window(window.label());
    state.property_edits.lock_recover().begin(&request_id)?;
    let guard = PropertyEditGuard {
        owner: state.clone(),
        id: request_id.clone(),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        crate::queue_runtime::with_reserved_cancellable_operation(
            &app,
            window.label(),
            &state,
            |cancel| {
                state
                    .property_edits
                    .lock_recover()
                    .bind(&request_id, cancel)?;
                edit(sandbox.as_deref(), cancel)
            },
            |_| {},
        )?
    })
    .await
    .map_err(|_| AppError::new("outcome_unclear", interrupted_message))?
}

fn validate_request_id(id: &str) -> Result<(), AppError> {
    if id.is_empty()
        || id.len() > 128
        || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Ungültige Metadatenänderungs-ID",
                "Invalid metadata edit ID",
            ),
        ));
    }
    Ok(())
}
#[tauri::command]
pub(crate) fn cancel_file_property_edit(
    window: WebviewWindow,
    state: tauri::State<AppState>,
    request_id: String,
) -> Result<(), AppError> {
    validate_request_id(&request_id)?;
    state
        .window(window.label())
        .property_edits
        .lock_recover()
        .cancel(&request_id);
    Ok(())
}

fn parse_mode(value: &str) -> Result<u32, AppError> {
    if value.len() != 3 || !value.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Berechtigungen benötigen genau drei Oktalziffern von 0 bis 7",
                "Permissions require exactly three octal digits from 0 to 7",
            ),
        ));
    }
    u32::from_str_radix(value, 8).map_err(|_| {
        AppError::new(
            "invalid_input",
            tr("Ungültige Oktalrechte", "Invalid octal permissions"),
        )
    })
}

fn property_provider(value: &str) -> Result<doppeldecker_core::ProviderKind, AppError> {
    use doppeldecker_core::ProviderKind;
    match value {
        "local" => Ok(ProviderKind::Local),
        "sftp" => Ok(ProviderKind::Sftp),
        "ftps" => Ok(ProviderKind::Ftps),
        "webdav" => Ok(ProviderKind::WebDav),
        "smb" => Ok(ProviderKind::Smb),
        _ => Err(AppError::new(
            "invalid_input",
            tr("Unbekannter Dateiprovider", "Unknown file provider"),
        )),
    }
}

#[tauri::command]
pub(crate) fn get_file_property_capabilities(
    provider: String,
) -> Result<doppeldecker_core::file_properties::FilePropertyCapabilities, AppError> {
    Ok(doppeldecker_core::file_properties::property_capabilities(
        property_provider(&provider)?,
    ))
}

fn permission_endpoint(
    request: &PermissionEditRequest,
) -> Result<BidirectionalEndpointRequest, AppError> {
    let kind = property_provider(&request.provider)?;
    if kind != doppeldecker_core::ProviderKind::Local
        && (request.profile_id.as_deref().is_none_or(str::is_empty)
            || request.profile_revision.is_none())
    {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Entfernte Rechteänderung benötigt Profil-ID und Revision der Pane",
                "Remote permission edit requires the pane's profile ID and revision",
            ),
        ));
    }
    serde_json::from_value(serde_json::json!({"provider":request.provider,"root":request.root,"profileId":request.profile_id,"profileRevision":request.profile_revision}))
        .map_err(|error| AppError::new("invalid_input", error.to_string()))
}

#[tauri::command]
pub(crate) async fn change_file_permissions(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: PermissionEditRequest,
) -> Result<Vec<PermissionEditRow>, AppError> {
    validate_request_id(&request.request_id)?;
    let mode = parse_mode(&request.mode)?;
    doppeldecker_core::file_properties::validate_permission_selection(
        Path::new(&request.root),
        &request.names,
        mode,
        property_provider(&request.provider)?,
    )
    .map_err(AppError::from)?;
    if request.administrator && request.provider != "local" {
        return Err(AppError::new(
            "unsupported",
            tr(
                "Administratorfreigabe gilt ausschließlich für lokale Metadaten",
                "Administrator authorization applies only to local metadata",
            ),
        ));
    }
    let endpoint_request = permission_endpoint(&request)?;
    if !doppeldecker_core::file_properties::property_capabilities(endpoint_request.provider_kind())
        .permissions
    {
        return Err(AppError::new(
            "unsupported",
            tr(
                "Dieser Provider bietet keinen interaktiven Unix-Rechteeditor",
                "This provider does not offer an interactive Unix permissions editor",
            ),
        ));
    }
    let sandbox = crate::sandbox_root()?;
    let state = app.state::<AppState>().window(window.label());
    state
        .property_edits
        .lock_recover()
        .begin(&request.request_id)?;
    let guard = PropertyEditGuard {
        owner: state.clone(),
        id: request.request_id.clone(),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        crate::queue_runtime::with_reserved_cancellable_operation(
            &app,
            window.label(),
            &state,
            |cancel| {
                state
                    .property_edits
                    .lock_recover()
                    .bind(&request.request_id, cancel)?;
                if request.provider != "local" {
                    validate_registry_profile(&app, &endpoint_request)?;
                    let app_state = app.state::<AppState>();
                    let (endpoint, _, _) = resolve_endpoint(&app, &app_state, &endpoint_request)?;
                    let queue = crate::operation_queue(&app, &state, window.label())?;
                    let endpoint = queue
                        .bind_provider_preparation_with_cancel(&endpoint, cancel)
                        .map_err(AppError::from)?;
                    return doppeldecker_core::file_properties::change_provider_permissions(
                        &endpoint,
                        &request.names,
                        mode,
                        request.recursive,
                        cancel,
                        &|| {
                            validate_registry_profile(&app, &endpoint_request).map_err(|error| {
                                doppeldecker_core::coded_error(
                                    std::io::ErrorKind::Interrupted,
                                    doppeldecker_core::ErrorCode::PlanDrift,
                                    error.message,
                                )
                            })
                        },
                    )
                    .map_err(Into::into);
                }
                if request.administrator {
                    use doppeldecker_core::file_properties::admin::{
                        AdminMetadataAction, AdminMetadataRequest, AdminMetadataResult,
                    };
                    let bound = AdminMetadataRequest::capture(
                        request.request_id.clone(),
                        Path::new(&request.root),
                        request.names.clone(),
                        AdminMetadataAction::Permissions {
                            mode,
                            recursive: request.recursive,
                        },
                        sandbox.as_deref(),
                        cancel,
                    )?;
                    return match crate::metadata_admin::execute(bound, cancel)? {
                        AdminMetadataResult::Permissions(rows) => Ok(rows),
                        _ => Err(AppError::new(
                            "outcome_unclear",
                            tr(
                                "Falsche Administratorantwort; Teilwirkungen prüfen",
                                "Invalid administrator response; check for partial effects",
                            ),
                        )),
                    };
                }
                change_local_permissions_recursive(
                    Path::new(&request.root),
                    &request.names,
                    mode,
                    request.recursive,
                    sandbox.as_deref(),
                    cancel,
                )
                .map_err(Into::into)
            },
            |_| {},
        )?
    })
    .await
    .map_err(|_| {
        AppError::new(
            "outcome_unclear",
            tr(
                "Rechteänderung unterbrochen; mögliche Teilwirkungen vor einem neuen Versuch prüfen",
                "Permission edit interrupted; check for possible partial effects before retrying",
            ),
        )
    })?
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct OwnerEditRequest {
    request_id: String,
    provider: String,
    root: String,
    names: Vec<String>,
    owner: String,
    group: String,
    #[serde(default)]
    administrator: bool,
}
#[tauri::command]
pub(crate) async fn change_file_ownership(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: OwnerEditRequest,
) -> Result<Vec<OwnerEditRow>, AppError> {
    validate_request_id(&request.request_id)?;
    if request.provider != "local" {
        return Err(AppError::new(
            "unsupported",
            tr(
                "Eigentümer/Gruppe lassen sich derzeit für lokale Dateien und Ordner bearbeiten",
                "Owner/group can currently only be edited for local files and folders",
            ),
        ));
    }
    let sandbox = crate::sandbox_root()?;
    let state = app.state::<AppState>().window(window.label());
    state
        .property_edits
        .lock_recover()
        .begin(&request.request_id)?;
    let guard = PropertyEditGuard {
        owner: state.clone(),
        id: request.request_id.clone(),
    };
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        crate::queue_runtime::with_reserved_cancellable_operation(
            &app,
            window.label(),
            &state,
            |cancel| {
                state
                    .property_edits
                    .lock_recover()
                    .bind(&request.request_id, cancel)?;
                let edit = resolve_local_owner_edit(&request.owner, &request.group)?;
                if request.administrator {
                    use doppeldecker_core::file_properties::admin::{
                        AdminMetadataAction, AdminMetadataRequest, AdminMetadataResult,
                    };
                    let bound = AdminMetadataRequest::capture(
                        request.request_id.clone(),
                        Path::new(&request.root),
                        request.names.clone(),
                        AdminMetadataAction::Ownership {
                            uid: edit.uid,
                            gid: edit.gid,
                        },
                        sandbox.as_deref(),
                        cancel,
                    )?;
                    return match crate::metadata_admin::execute(bound, cancel)? {
                        AdminMetadataResult::Ownership(rows) => Ok(rows),
                        _ => Err(AppError::new(
                            "outcome_unclear",
                            tr(
                                "Falsche Administratorantwort; Teilwirkungen prüfen",
                                "Invalid administrator response; check for partial effects",
                            ),
                        )),
                    };
                }
                change_local_ownership(
                    Path::new(&request.root),
                    &request.names,
                    edit,
                    sandbox.as_deref(),
                    cancel,
                )
                .map_err(Into::into)
            },
            |_| {},
        )?
    })
    .await
    .map_err(|_| {
        AppError::new(
            "outcome_unclear",
            tr(
                "Eigentümeränderung unterbrochen; mögliche Teilwirkungen vor erneutem Versuch prüfen",
                "Ownership edit interrupted; check for possible partial effects before retrying",
            ),
        )
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_ipc_wire_matches_frontend() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/file-property-wire.json"))
                .unwrap();
        let permission: PermissionEditRequest =
            serde_json::from_value(fixture["permissions"]["request"].clone()).unwrap();
        assert_eq!(permission.request_id, "bound");
        assert_eq!(permission.provider, "local");
        assert_eq!(permission.root, "/mock/quelle");
        assert!(!permission.recursive);
        assert!(permission.administrator);
        assert_eq!(permission.profile_id, None);
        assert_eq!(permission.profile_revision, None);
        let permission_row = PermissionEditRow {
            name: permission.names[0].clone(),
            mode: Some(parse_mode(&permission.mode).unwrap()),
            changed: true,
            code: None,
            message: "Änderung bestätigt".into(),
        };
        assert_eq!(
            serde_json::to_value([permission_row]).unwrap(),
            fixture["permissions"]["rows"]
        );

        let owner: OwnerEditRequest =
            serde_json::from_value(fixture["ownership"]["request"].clone()).unwrap();
        assert_eq!(owner.request_id, "bound");
        assert_eq!(owner.provider, "local");
        assert_eq!(owner.root, "/mock/quelle");
        assert!(owner.administrator);
        assert!(owner.group.is_empty());
        let owner_row = OwnerEditRow {
            name: owner.names[0].clone(),
            owner: Some(owner.owner),
            group: Some("wheel".into()),
            uid: Some(0),
            gid: Some(0),
            special_bits_changed: Some(false),
            changed: true,
            code: None,
            message: "Änderung bestätigt".into(),
        };
        assert_eq!(
            serde_json::to_value([owner_row]).unwrap(),
            fixture["ownership"]["rows"]
        );

        let capabilities = get_file_property_capabilities("smb".into()).unwrap();
        let capabilities = serde_json::to_value(capabilities).unwrap();
        crate::browser_commands::assert_wire_object(&capabilities, &fixture["capabilities"]);
        assert_eq!(capabilities["permissions"], false);
        assert_eq!(capabilities["administration"], false);
    }

    #[test]
    fn request_accepts_actual_frontend_payload_and_only_three_octal_digits() {
        let request: PermissionEditRequest = serde_json::from_value(serde_json::json!({
            "requestId":"direct", "provider": "local", "root": "/tmp/pane", "names": [" a "], "mode": "640"
        }))
        .unwrap();
        assert_eq!(parse_mode(&request.mode).unwrap(), 0o640);
        assert!(!request.recursive);
        let recursive: PermissionEditRequest = serde_json::from_value(serde_json::json!({
            "requestId":"recursive", "provider":"local", "root":"/tmp/pane", "names":["tree"], "mode":"750", "recursive":true
        }))
        .unwrap();
        assert!(recursive.recursive);
        for invalid in ["", "64", "0640", "7777", "888", " 640", "640 ", "rwx"] {
            assert!(parse_mode(invalid).is_err(), "{invalid}");
        }
    }
    #[test]
    fn cancel_is_bound_to_request_and_window_even_before_worker_reservation() {
        let mut first = PropertyEditCache::default();
        let mut other = PropertyEditCache::default();
        first.cancel("pending");
        first.begin("pending").unwrap();
        other.begin("pending").unwrap();
        let a = doppeldecker_core::Cancel::new();
        let b = doppeldecker_core::Cancel::new();
        first.bind("pending", &a).unwrap();
        other.bind("pending", &b).unwrap();
        assert!(a.is_cancelled());
        assert!(!b.is_cancelled());
        other.cancel("different");
        assert!(!b.is_cancelled());
        assert!(other.begin("new").is_err());
        other.cancel("pending");
        assert!(b.is_cancelled());
        for index in 0..100 {
            first.cancel(&format!("early-{index}"));
        }
        assert_eq!(first.early_cancels.len(), 64);
    }
    #[test]
    fn guard_releases_only_its_request_and_invalid_ids_are_rejected() {
        let owner = Arc::new(WindowState::default());
        owner.property_edits.lock_recover().begin("one").unwrap();
        drop(PropertyEditGuard {
            owner: owner.clone(),
            id: "another".into(),
        });
        assert!(owner.property_edits.lock_recover().active.is_some());
        drop(PropertyEditGuard {
            owner: owner.clone(),
            id: "one".into(),
        });
        assert!(owner.property_edits.lock_recover().active.is_none());
        for id in ["", "path/slash", "line\n", &"a".repeat(129)] {
            assert!(validate_request_id(id).is_err());
        }
    }
    #[test]
    fn ownership_request_accepts_real_camelcase_payload_and_rejects_identity_fields() {
        let request: OwnerEditRequest = serde_json::from_value(serde_json::json!({
            "requestId":"owner-request", "provider":"local", "root":"/tmp/pane", "names":["file"], "owner":"", "group":"20"
        })).unwrap();
        assert_eq!(request.request_id, "owner-request");
        assert_eq!(
            resolve_local_owner_edit(&request.owner, &request.group)
                .unwrap()
                .gid,
            Some(20)
        );
        assert!(serde_json::from_value::<OwnerEditRequest>(serde_json::json!({
            "requestId":"owner-request", "provider":"local", "root":"/tmp/pane", "names":["file"], "owner":"", "group":"20", "inode":42
        })).is_err());
    }
    #[test]
    fn remote_permissions_require_actual_pane_profile_revision() {
        let mut value = serde_json::json!({"requestId":"remote", "provider":"sftp", "root":"/pane", "names":["file"], "mode":"640", "profileId":"server", "profileRevision":11});
        let request: PermissionEditRequest = serde_json::from_value(value.clone()).unwrap();
        assert!(matches!(
            permission_endpoint(&request).unwrap(),
            BidirectionalEndpointRequest::Sftp {
                profile_revision: Some(11),
                ..
            }
        ));
        value.as_object_mut().unwrap().remove("profileRevision");
        let request: PermissionEditRequest = serde_json::from_value(value).unwrap();
        assert_eq!(
            permission_endpoint(&request).unwrap_err().code,
            "invalid_input"
        );
        assert!(property_provider("arbitrary").is_err());
    }
}
