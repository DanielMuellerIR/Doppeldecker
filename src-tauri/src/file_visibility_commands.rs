//! Native Verstecktmarkierung über den gemeinsamen Fensterowner.
use super::*;
use doppeldecker_core::file_properties::{
    change_local_visibility, read_local_visibility, VisibilityEditRow, VisibilityReadRow,
};
use doppeldecker_core::i18n::tr;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VisibilityReadRequest {
    provider: String,
    root: String,
    names: Vec<String>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct VisibilityEditRequest {
    request_id: String,
    provider: String,
    root: String,
    names: Vec<String>,
    hidden: bool,
}

fn require_local(provider: &str) -> Result<(), AppError> {
    if provider != "local" {
        return Err(AppError::new(
            "unsupported",
            tr(
                "Verstecktmarkierungen benötigen lokale Dateien oder Ordner auf macOS",
                "Hidden flags require local files or folders on macOS",
            ),
        ));
    }
    Ok(())
}
#[tauri::command]
pub(crate) async fn get_file_visibility(
    request: VisibilityReadRequest,
) -> Result<Vec<VisibilityReadRow>, AppError> {
    require_local(&request.provider)?;
    let sandbox = crate::sandbox_root()?;
    tauri::async_runtime::spawn_blocking(move || {
        read_local_visibility(
            Path::new(&request.root),
            &request.names,
            sandbox.as_deref(),
            &doppeldecker_core::Cancel::new(),
        )
        .map_err(Into::into)
    })
    .await
    .map_err(|_| {
        AppError::new(
            "io",
            tr(
                "Verstecktmarkierungen konnten nicht gelesen werden",
                "Hidden flags could not be read",
            ),
        )
    })?
}
#[tauri::command]
pub(crate) async fn change_file_visibility(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: VisibilityEditRequest,
) -> Result<Vec<VisibilityEditRow>, AppError> {
    require_local(&request.provider)?;
    run_cancellable_property_edit(
        app,
        window,
        request.request_id.clone(),
        tr(
            "Sichtbarkeitsänderung unterbrochen; mögliche Teilwirkungen vor erneutem Versuch prüfen",
            "Visibility edit interrupted; check for possible partial effects before retrying",
        ),
        move |sandbox, cancel| {
            change_local_visibility(
                Path::new(&request.root),
                &request.names,
                request.hidden,
                sandbox,
                cancel,
            )
            .map_err(Into::into)
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn visibility_accepts_actual_nested_camelcase_request_and_rejects_extra_authority() {
        let value = serde_json::json!({"requestId":"visibility-edit","provider":"local","root":"/tmp/pane","names":["file"],"hidden":true});
        let request: VisibilityEditRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(request.request_id, "visibility-edit");
        assert!(request.hidden);
        let mut invalid = value;
        invalid["inode"] = serde_json::json!(7);
        assert!(serde_json::from_value::<VisibilityEditRequest>(invalid).is_err());
        assert!(require_local("sftp").is_err());
        let caps = doppeldecker_core::file_properties::property_capabilities(
            doppeldecker_core::ProviderKind::Local,
        );
        assert_eq!(caps.visibility, cfg!(target_os = "macos"));
        assert!(
            !doppeldecker_core::file_properties::property_capabilities(
                doppeldecker_core::ProviderKind::Sftp
            )
            .visibility
        );
    }

    #[test]
    fn file_property_wire_visibility() {
        use doppeldecker_core::file_properties::VisibilityState;
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/file-property-wire.json"))
                .unwrap();
        let fixture = &fixture["visibility"];
        let read: VisibilityReadRequest =
            serde_json::from_value(fixture["read"]["request"].clone()).unwrap();
        let edit: VisibilityEditRequest =
            serde_json::from_value(fixture["edit"]["request"].clone()).unwrap();
        assert_eq!(read.names, edit.names);
        let read = VisibilityReadRow {
            name: read.names[0].clone(),
            state: Some(VisibilityState {
                marked: false,
                by_name: true,
            }),
            code: None,
            message: String::new(),
        };
        let edit = VisibilityEditRow {
            name: edit.names[0].clone(),
            state: Some(VisibilityState {
                marked: edit.hidden,
                by_name: true,
            }),
            changed: true,
            code: None,
            message: "Markierung bestätigt".into(),
        };
        assert_eq!(
            serde_json::to_value([read]).unwrap(),
            fixture["read"]["rows"]
        );
        assert_eq!(
            serde_json::to_value([edit]).unwrap(),
            fixture["edit"]["rows"]
        );
    }
}
