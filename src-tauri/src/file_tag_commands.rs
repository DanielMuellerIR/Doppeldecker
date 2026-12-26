//! Paginierte Finder-Tags und direkte Änderungen über den gemeinsamen Fensterowner.
use super::*;
use doppeldecker_core::file_properties::{
    change_local_finder_tags, read_local_finder_tags, FinderTagEdit, FinderTagEditRow,
    FinderTagReadRow,
};
use doppeldecker_core::i18n::tr;

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FinderTagReadRequest {
    provider: String,
    root: String,
    names: Vec<String>,
}
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FinderTagEditRequest {
    request_id: String,
    provider: String,
    root: String,
    names: Vec<String>,
    edit: FinderTagEdit,
}

fn require_local(provider: &str) -> Result<(), AppError> {
    if provider != "local" {
        return Err(AppError::new(
            "unsupported",
            tr(
                "Finder-Tags benötigen lokale Dateien oder Ordner auf macOS",
                "Finder tags require local files or folders on macOS",
            ),
        ));
    }
    Ok(())
}
#[tauri::command]
pub(crate) async fn get_file_finder_tags(
    request: FinderTagReadRequest,
) -> Result<Vec<FinderTagReadRow>, AppError> {
    require_local(&request.provider)?;
    let sandbox = crate::sandbox_root()?;
    tauri::async_runtime::spawn_blocking(move || {
        read_local_finder_tags(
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
                "Finder-Tags konnten nicht gelesen werden",
                "Finder tags could not be read",
            ),
        )
    })?
}
#[tauri::command]
pub(crate) async fn change_file_finder_tags(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: FinderTagEditRequest,
) -> Result<Vec<FinderTagEditRow>, AppError> {
    request.edit.validate().map_err(AppError::from)?;
    require_local(&request.provider)?;
    run_cancellable_property_edit(
        app,
        window,
        request.request_id.clone(),
        tr(
            "Finder-Tagänderung unterbrochen; mögliche Teilwirkungen vor erneutem Versuch prüfen",
            "Finder tag edit interrupted; check for possible partial effects before retrying",
        ),
        move |sandbox, cancel| {
            change_local_finder_tags(
                Path::new(&request.root),
                &request.names,
                &request.edit,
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
    fn actual_nested_camelcase_tag_edit_payload_is_accepted_and_unknown_fields_rejected() {
        let value = serde_json::json!({"requestId":"tag-edit","provider":"local","root":"/tmp/pane","names":["file"],"edit":{"type":"upsert","tag":{"name":"Projekt","color":4},"previousName":"Alt"}});
        let request: FinderTagEditRequest = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(request.request_id, "tag-edit");
        request.edit.validate().unwrap();
        assert!(
            matches!(request.edit,FinderTagEdit::Upsert {previous_name:Some(name),..} if name=="Alt")
        );
        let mut invalid = value;
        invalid["edit"]["inode"] = serde_json::json!(7);
        assert!(serde_json::from_value::<FinderTagEditRequest>(invalid).is_err());
        assert!(require_local("sftp").is_err());
    }

    #[test]
    fn file_property_wire_tags() {
        use doppeldecker_core::file_properties::{FinderTag, FinderTagState};
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/file-property-wire.json"))
                .unwrap();
        let fixture = &fixture["tags"];
        let read: FinderTagReadRequest =
            serde_json::from_value(fixture["read"]["request"].clone()).unwrap();
        let edit: FinderTagEditRequest =
            serde_json::from_value(fixture["edit"]["request"].clone()).unwrap();
        assert_eq!(read.names, edit.names);
        let read = FinderTagReadRow {
            name: read.names[0].clone(),
            state: Some(FinderTagState {
                tags: vec![
                    FinderTag {
                        name: "Projekt <b>".into(),
                        color: 4,
                    },
                    FinderTag {
                        name: "Archiv".into(),
                        color: 0,
                    },
                ],
                legacy_color: 6,
            }),
            code: None,
            message: String::new(),
        };
        let edit = FinderTagEditRow {
            name: edit.names[0].clone(),
            changed: false,
            code: None,
            message: "Tags bestätigt".into(),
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
