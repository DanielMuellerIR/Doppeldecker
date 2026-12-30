//! Vorschau und Datei-Informationen halten denselben Endpunktvertrag.
//! Der Player erhält nur eine widerrufbare URL. Hilfsprogramme sehen nur
//! gebundene Lesedeskriptoren oder ihre eigene private Eingabedatei.
use doppeldecker_core::{
    i18n::tr,
    preview::{
        self, FilePreview, PreviewContent, PreviewSource, RenderedFormat, StagedPreview,
        PREVIEW_MAX_BYTES,
    },
    vfs::PreviewRanges,
    Cancel, ProviderKind,
};
use std::io;
use std::path::Path;
use std::sync::Arc;

#[path = "preview_platform.rs"]
mod preview_platform;
pub(crate) use preview_platform::run_worker as run_platform_preview_worker;
#[cfg(unix)]
#[path = "preview_process.rs"]
mod preview_process;
#[path = "preview_tagx.rs"]
mod preview_tagx;
pub(crate) use preview_tagx::TagInspection;
use preview_tagx::TagInspectionResult;
use tauri::{Manager, WebviewWindow};

use crate::bidirectional_commands::{resolve_endpoint, BidirectionalEndpointRequest};
use crate::preview_stream::{Hub, Media, Ticket};
use crate::{AppError, AppState};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct FilePreviewRequest {
    endpoint: BidirectionalEndpointRequest,
    path: String,
    request_id: Option<String>,
    download_bytes: Option<u64>,
}

fn validate_request(request: &FilePreviewRequest) -> Result<(), AppError> {
    crate::bidirectional_commands::validate_endpoint_request_root(&request.endpoint)?;
    crate::browser_commands::validate_diff_path(request.endpoint.root(), &request.path)?;
    Ok(())
}

#[tauri::command]
pub(crate) fn release_file_preview(window: WebviewWindow, request_id: String) {
    window
        .state::<Hub>()
        .release(window.label(), Some(&request_id));
}

#[tauri::command]
pub(crate) fn file_preview_range_failure(
    window: WebviewWindow,
    request_id: String,
) -> Option<&'static str> {
    window.state::<Hub>().failure(window.label(), &request_id)
}

#[tauri::command]
pub(crate) async fn prepare_file_preview(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: FilePreviewRequest,
) -> Result<FilePreview, AppError> {
    with_preview_source(app, window, request, |job| {
        let content = job.content()?;
        Ok(FilePreview {
            bytes: job.source.size,
            content,
            limitations: job.source.limitations.clone(),
        })
    })
    .await
}

#[tauri::command]
pub(crate) async fn inspect_file_information(
    app: tauri::AppHandle,
    window: WebviewWindow,
    request: FilePreviewRequest,
) -> Result<TagInspectionResult, AppError> {
    validate_request(&request)?;
    let Some(tool) = preview_tagx::find_tool(&app) else {
        return Ok(TagInspectionResult::Unavailable);
    };
    with_preview_source(app, window, request, move |job| {
        let cache = cache_root(job.app)?;
        let input = match job.source.stage(&cache, job.confirmed, job.cancel)? {
            StagedPreview::Ready(path) => path,
            StagedPreview::Confirm(reason) => {
                return Ok(TagInspectionResult::Download {
                    bytes: job.source.size,
                    reason,
                })
            }
        };
        let report = preview_tagx::inspect(
            &tool,
            input.directory(),
            job.path,
            input.path(),
            job.cancel,
            None,
        )?;
        Ok(report.map_or(TagInspectionResult::Unsupported, |report| {
            TagInspectionResult::Report {
                report: Box::new(report),
                limitations: job.source.limitations.clone(),
            }
        }))
    })
    .await
}

struct Job<'a> {
    app: &'a tauri::AppHandle,
    source: &'a PreviewSource,
    path: &'a Path,
    ticket: &'a Ticket,
    confirmed: Option<u64>,
    cancel: &'a Cancel,
}

fn block(
    source: &dyn PreviewRanges,
    offset: u64,
    count: usize,
    cancel: &Cancel,
) -> io::Result<Vec<u8>> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let mut input = source.open(offset, count as u64)?;
    let mut bytes = vec![0; count];
    let mut used = 0;
    while used < count {
        if cancel.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let n = input.read(&mut bytes[used..])?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        used += n;
    }
    Ok(bytes)
}

fn raster_candidate(head: &[u8]) -> bool {
    RenderedFormat::detect(head).is_some()
        || head.starts_with(b"\x89PNG\r\n\x1a\n")
        || head.starts_with(b"\xff\xd8\xff")
        || matches!(head.get(..6), Some(b"GIF87a" | b"GIF89a"))
        || matches!(
            head.get(..4),
            Some(b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+")
        )
        || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP"))
}

enum PreviewInput {
    Original(Arc<dyn PreviewRanges>),
    Copy {
        ranges: Arc<dyn PreviewRanges>,
        copy: preview::PreviewCopy,
    },
}

impl PreviewInput {
    fn ranges(&self) -> &dyn PreviewRanges {
        match self {
            Self::Original(ranges) | Self::Copy { ranges, .. } => ranges.as_ref(),
        }
    }

    fn media(self) -> (Arc<dyn PreviewRanges>, Option<preview::PreviewCopy>) {
        match self {
            Self::Original(ranges) => (ranges, None),
            Self::Copy { ranges, copy } => (ranges, Some(copy)),
        }
    }
}

impl Job<'_> {
    fn content(&self) -> Result<PreviewContent, AppError> {
        // Kleine Serverdokumente benötigen nur einen einzigen lesenden Abruf.
        // Für große Objekte erfolgt der Vollabruf immer erst nach Zustimmung.
        let local = self.source.local().is_some();
        if local || (self.source.size > PREVIEW_MAX_BYTES && self.confirmed.is_none()) {
            match self
                .source
                .ranges(self.cancel)
                .and_then(|ranges| self.classify(PreviewInput::Original(ranges)))
            {
                Ok(content) => return Ok(content),
                Err(e) if e.kind() == io::ErrorKind::Unsupported => {}
                Err(e) => return Err(e.into()),
            }
        }
        let cache = cache_root(self.app)?;
        let copy = match self.source.stage(&cache, self.confirmed, self.cancel)? {
            StagedPreview::Confirm(reason) => return Ok(PreviewContent::Download { reason }),
            StagedPreview::Ready(copy) => copy,
        };
        let root = doppeldecker_core::ProviderEndpoint::local(copy.directory())?;
        let source = PreviewSource::bind(&root, copy.path(), self.cancel)?;
        if source.size != self.source.size {
            return Err(io::Error::from(io::ErrorKind::InvalidData).into());
        }
        let ranges = source.ranges(self.cancel)?;
        Ok(self.classify(PreviewInput::Copy { ranges, copy })?)
    }

    fn classify(&self, input: PreviewInput) -> io::Result<PreviewContent> {
        let ranges = input.ranges();
        let size = self.source.size;
        let mut head = Vec::new();
        let mime = preview::stream_mime(size, |offset, count| {
            let bytes = block(ranges, offset, count, self.cancel)?;
            if offset == 0 && head.is_empty() {
                head = bytes.clone();
            }
            Ok(bytes)
        })?;
        if let Some(mime) = mime {
            let (source, copy) = input.media();
            let url = self.ticket.publish(Media {
                source,
                size,
                mime,
                _work: copy,
            })?;
            return Ok(PreviewContent::Stream {
                url,
                mime,
                id: self.ticket.id.clone(),
            });
        }
        if let Some(needed) = preview::rendered_header_size(&head)
            .filter(|needed| *needed > head.len() && *needed as u64 <= size)
        {
            head.extend(block(
                ranges,
                head.len() as u64,
                needed - head.len(),
                self.cancel,
            )?);
        }
        // WIC rendert keine PDF-Seiten. Sobald die Kennung vorliegt, keine
        // unnötige vollständige Kopie oder zweite Serverabfrage anbieten.
        #[cfg(windows)]
        if RenderedFormat::detect(&head) == Some(RenderedFormat::Pdf) {
            return Ok(unsupported());
        }
        let raster = raster_candidate(&head);
        if size <= PREVIEW_MAX_BYTES
            && !(raster
                && (RenderedFormat::detect(&head).is_some()
                    || matches!(
                        head.get(..4),
                        Some(b"II*\0" | b"MM\0*" | b"II+\0" | b"MM\0+")
                    )))
        {
            let bytes = block(ranges, 0, size as usize, self.cancel)?;
            match preview::classify_preview_bytes(&bytes) {
                PreviewContent::Unsupported { .. } if raster => {}
                // Ein Container, den die Bereichsprüfung verwirft, wird auch
                // bei kleinen Dateien nicht über einen anderen Decoder geöffnet.
                PreviewContent::Media { .. } => return Ok(unsupported()),
                result => return Ok(result),
            }
        } else if !raster {
            return Ok(unsupported());
        }
        if let PreviewInput::Copy { copy, .. } = &input {
            return preview_platform::render_path(copy.path(), self.cancel);
        }
        #[cfg(unix)]
        if let Some(local) = self.source.local() {
            let file = local.try_clone_file()?;
            let result = preview_platform::render_file(&file, self.cancel);
            local.verify()?;
            return match result {
                Err(e) if e.kind() == io::ErrorKind::Unsupported => Ok(unsupported()),
                rendered => rendered,
            };
        }
        // Der plattformspezifische Decoder braucht einen Pfad. Der Aufrufer
        // kann eine private Kopie bereitstellen oder die Größe erfragen.
        Err(io::ErrorKind::Unsupported.into())
    }
}

fn unsupported() -> PreviewContent {
    preview::unsupported(tr(
        "Für dieses Format ist keine integrierte Vorschau verfügbar. Textvorschauen sind auf 1 MiB begrenzt.",
        "No built-in preview is available for this format. Text previews are limited to 1 MiB.",
    ))
}

fn private_work(app: &tauri::AppHandle) -> Result<tempfile::TempDir, AppError> {
    Ok(preview::private_work(&cache_root(app)?)?)
}

/// Stapelumbenennung hält bereits die Fensterreservierung. Es existiert
/// höchstens eine private Arbeitsdatei gleichzeitig, unabhängig von der Anzahl
/// markierter Namen. Die Originaldaten bleiben außerhalb der CLI.
pub(crate) fn inspect_local_for_rename(
    app: &tauri::AppHandle,
    endpoint: &doppeldecker_core::ProviderEndpoint,
    source: &Path,
    keys: &[&str],
    cancel: &Cancel,
) -> Result<Option<TagInspection>, AppError> {
    if endpoint.kind() != ProviderKind::Local {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Die Metadaten-Sammelumbenennung benötigt eine lokale Datei.",
                "Metadata batch rename requires a local file.",
            ),
        ));
    }
    let Some(tool) = preview_tagx::find_tool(app) else {
        return Ok(None);
    };
    let work = private_work(app)?;
    let input = doppeldecker_core::preview_file::stage_local(
        endpoint.root(),
        source,
        work.path(),
        true,
        cancel,
    )?;
    Ok(preview_tagx::inspect(
        &tool,
        work.path(),
        source,
        &input,
        cancel,
        Some(keys),
    )?)
}

// Schon während der Verbindungsauflösung muss das Trennen eines Profils
// diese Anfrage erreichen. Die hier gemeldete Revision ist kein Nachweis.
// Die tatsächliche Bindung liefern und prüfen ausschließlich resolve_endpoint
// und ensure_profile_bindings_current.
fn requested_profiles(
    endpoint: &BidirectionalEndpointRequest,
) -> Vec<doppeldecker_core::RemoteProfileBinding> {
    use doppeldecker_core::RemoteProfileProtocol as Protocol;
    use BidirectionalEndpointRequest::*;
    let (protocol, profile_id, revision) = match endpoint {
        Local { .. } => return Vec::new(),
        Sftp {
            profile_id,
            profile_revision,
            ..
        } => (Protocol::Sftp, profile_id, profile_revision),
        Ftps {
            profile_id,
            profile_revision,
            ..
        } => (Protocol::Ftps, profile_id, profile_revision),
        Webdav {
            profile_id,
            profile_revision,
            ..
        } => (Protocol::Webdav, profile_id, profile_revision),
        Smb {
            profile_id,
            profile_revision,
            ..
        } => (Protocol::Smb, profile_id, profile_revision),
    };
    revision
        .map(|revision| doppeldecker_core::RemoteProfileBinding {
            protocol,
            profile_id: profile_id.clone(),
            revision,
        })
        .into_iter()
        .collect()
}

async fn with_preview_source<T: Send + 'static>(
    app: tauri::AppHandle,
    window: WebviewWindow,
    mut request: FilePreviewRequest,
    operation: impl FnOnce(&Job<'_>) -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    validate_request(&request)?;
    let mut ticket = app
        .state::<Hub>()
        .register(window.label(), request.request_id.take())?;
    tauri::async_runtime::spawn_blocking(move || {
        let state = app.state::<AppState>();
        let window_state = state.window(window.label());
        crate::queue_runtime::with_reserved_cancellable_operation(
            &app,
            window.label(),
            &window_state,
            |cancel| {
                ticket.attach(cancel, requested_profiles(&request.endpoint))?;
                let (endpoint, _, bindings) = resolve_endpoint(&app, &state, &request.endpoint)?;
                ticket.attach(cancel, bindings.clone())?;
                crate::queue_runtime::ensure_profile_bindings_current(&app, &bindings)?;
                let path = Path::new(&request.path);
                let source = PreviewSource::bind(&endpoint, path, cancel)?;
                let response = operation(&Job {
                    app: &app,
                    path,
                    source: &source,
                    ticket: &ticket,
                    confirmed: request.download_bytes,
                    cancel,
                })?;
                crate::queue_runtime::ensure_profile_bindings_current(&app, &bindings)?;
                ticket.finish()?;
                Ok(response)
            },
            |_| {},
        )?
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Vorschau-Worker wurde unterbrochen",
                "Preview worker was interrupted",
            ),
        )
    })?
}

fn cache_root(app: &tauri::AppHandle) -> Result<std::path::PathBuf, AppError> {
    let cache = crate::browser_commands::snapshot_cache(app, "preview-snapshots")?;
    // Im Normalbetrieb legt der bestehende Cacheweg erst seinen Elternordner an.
    // Das abschließende Verzeichnis darf weder ein Symlink noch eine Datei sein.
    let parent = cache.parent().ok_or_else(|| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "Elternordner für den Vorschaucache fehlt",
                "Preview cache parent is missing",
            ),
        )
    })?;
    std::fs::create_dir_all(parent).map_err(AppError::from)?;
    let parent = std::fs::canonicalize(parent).map_err(AppError::from)?;
    let parent = doppeldecker_core::path::strip_windows_verbatim_prefix(&parent);
    crate::app_support::prepare_direct_directory(&parent, "preview-snapshots")
        .map_err(AppError::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dateivorschau_verwendet_dieselbe_wireform_wie_die_browserfaelle() {
        use doppeldecker_core::preview::{FilePreview, PreviewContent};
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../tools/tests/file-preview-wire.json")).unwrap();
        let request: FilePreviewRequest =
            serde_json::from_value(fixture["request"].clone()).unwrap();
        validate_request(&request).unwrap();
        assert_eq!(request.path, "/remote.txt");
        let profiles = requested_profiles(&request.endpoint);
        assert_eq!(profiles[0].profile_id, "mock_sftp");
        assert_eq!(profiles[0].revision, 11);
        for (kind, content) in [
            (
                "text",
                PreviewContent::Text {
                    text: "Probe".into(),
                },
            ),
            (
                "image",
                PreviewContent::Image {
                    data_url: "data:image/png;base64,AA==".into(),
                    width: 1,
                    height: 1,
                },
            ),
            (
                "media",
                PreviewContent::Media {
                    mime: "audio/wav",
                    data: "AA==".into(),
                },
            ),
            (
                "stream",
                PreviewContent::Stream {
                    id: "1".repeat(32),
                    url: format!("http://127.0.0.1:1234/{}", "a".repeat(64)),
                    mime: "video/mp4",
                },
            ),
            (
                "download",
                PreviewContent::Download {
                    reason: "Temporäre Kopie".into(),
                },
            ),
            (
                "pdf",
                PreviewContent::Pdf {
                    pages: vec!["data:image/png;base64,AA==".into()],
                    total_pages: Some(1),
                },
            ),
            (
                "unsupported",
                PreviewContent::Unsupported {
                    reason: "Kein passives Format".into(),
                },
            ),
        ] {
            let preview = serde_json::to_value(FilePreview {
                bytes: 5,
                content,
                limitations: vec![],
            })
            .unwrap();
            crate::browser_commands::assert_wire_object(&preview, &fixture["response"]);
            crate::browser_commands::assert_wire_object(&preview["content"], &fixture[kind]);
            assert_eq!(preview["content"]["kind"], kind);
        }
    }

    #[test]
    fn preview_request_liest_camelcase_und_prueft_pfade_vor_providerzugriff() {
        let request: FilePreviewRequest = serde_json::from_value(serde_json::json!({
            "endpoint": { "provider": "sftp", "profileId": "test", "profileRevision": 11, "root": "/daten" },
            "path": "/daten/file.txt"
        })).unwrap();
        validate_request(&request).unwrap();
        for path in [
            "/fremd/file.txt",
            "/daten/../file.txt",
            "/daten/./file.txt",
            "/daten",
        ] {
            let invalid = FilePreviewRequest {
                endpoint: request.endpoint.clone(),
                path: path.into(),
                request_id: None,
                download_bytes: None,
            };
            assert!(validate_request(&invalid).is_err(), "{path}");
        }
    }
}
