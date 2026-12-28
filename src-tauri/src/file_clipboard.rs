//! Native Datei-Zwischenablage. Textfelder behalten ihre WebKit-/GTK-Bearbeitung.
//! Datei-URIs sind Übergabedaten, keine Ausführungsfreigaben; der Datei-Executor
//! prüft Quellen, Sandbox und Ziel unmittelbar vor jeder Wirkung erneut.

use crate::{AppError, MutexExt};
#[cfg(not(windows))]
use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

const MAX_FILES: usize = 100_000;
const MAX_BYTES: usize = 16 * 1024 * 1024;

// Die Systemzwischenablage ist fensterübergreifend. Eine große ältere Auswahl
// darf eine inzwischen neu angeforderte Auswahl nicht nachträglich ersetzen.
#[derive(Default)]
struct ClipboardWrites {
    generation: AtomicU64,
    pending: Mutex<Option<(u64, Option<bool>)>>,
    initial_version: Mutex<Option<(u64, String)>>,
}

impl ClipboardWrites {
    fn begin(&self) -> u64 {
        let mut pending = self.pending.lock_recover();
        let request = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        *pending = Some((request, None));
        request
    }

    fn complete(&self, request: u64, success: bool) {
        let mut pending = self.pending.lock_recover();
        if let Some((current, result)) = pending.as_mut() {
            if *current == request && result.is_none() {
                *result = Some(success);
            }
        }
    }

    fn bind_version(&self, request: u64, version: String) {
        let pending = self.pending.lock_recover();
        if pending.is_some_and(|(current, _)| current == request) {
            *self.initial_version.lock_recover() = Some((request, version));
        }
    }

    fn validate_read(&self, request: u64, version: &str) -> Result<(), AppError> {
        let pending = self.pending.lock_recover();
        if *pending == Some((request, Some(false))) {
            let initial = self.initial_version.lock_recover();
            // Ein neuer externer Clipboardstand ist wieder verwendbar. Ohne
            // gebundene Version darf eine abgebrochene Vorbereitung dagegen
            // keine möglicherweise alte Copy-/Cut-Auswahl freigeben.
            if !initial
                .as_ref()
                .is_some_and(|(current, initial)| *current == request && initial != version)
            {
                return Err(AppError::new(
                    "clipboard_copy_failed",
                    doppeldecker_core::i18n::tr(
                        "Die Kopierauswahl wurde nicht in die Zwischenablage übernommen. Bitte erneut kopieren; die alte Auswahl wurde nicht eingefügt.",
                        "The copied selection was not written to the clipboard. Please copy again; the previous selection was not pasted.",
                    ),
                ));
            }
        }
        Ok(())
    }

    async fn ready_to_read(&self) -> Result<u64, AppError> {
        let started = std::time::Instant::now();
        loop {
            let state = *self.pending.lock_recover();
            match state {
                None => return Ok(0),
                Some((request, Some(_))) => return Ok(request),
                Some((_, None)) => {}
            }
            if started.elapsed() >= std::time::Duration::from_secs(10) {
                return Err(AppError::new(
                    "busy",
                    doppeldecker_core::i18n::tr(
                        "Die Kopierauswahl wird noch vorbereitet. Es wurde nichts eingefügt.",
                        "The copied selection is still being prepared. Nothing was pasted.",
                    ),
                ));
            }
            // Kein Fenstergate und keine blockierte UI: Nur dieses Paste wartet
            // auf die jüngste eigene, prozessweite Dateiübergabe.
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    fn publish(
        &self,
        request: u64,
        expected_version: &str,
        current_version: impl FnOnce() -> String,
        write: impl FnOnce() -> Result<(), AppError>,
    ) -> Result<bool, AppError> {
        if self.generation.load(Ordering::SeqCst) != request
            || current_version() != expected_version
        {
            return Ok(false);
        }
        write()?;
        Ok(true)
    }
}

static CLIPBOARD_WRITES: LazyLock<ClipboardWrites> = LazyLock::new(ClipboardWrites::default);

struct ClipboardWriteCompletion<'a> {
    writes: &'a ClipboardWrites,
    request: u64,
}
impl Drop for ClipboardWriteCompletion<'_> {
    fn drop(&mut self) {
        self.writes.complete(self.request, false);
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileClipboard {
    paths: Vec<String>,
    cut: bool,
    version: String,
}

#[cfg(not(windows))]
fn file_uris(paths: &[String]) -> Result<Vec<String>, AppError> {
    use doppeldecker_core::i18n::tr;
    if paths.is_empty()
        || paths.len() > MAX_FILES
        || paths.iter().map(String::len).sum::<usize>() > MAX_BYTES
    {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Keine Dateien oder zu große Dateiauswahl",
                "No files or file selection is too large",
            ),
        ));
    }
    let uris = paths
        .iter()
        .map(|path| {
            let parsed = Path::new(path);
            if !parsed.is_absolute()
                || parsed.parent().is_none()
                || parsed.components().any(|part| {
                    matches!(
                        part,
                        std::path::Component::ParentDir | std::path::Component::CurDir
                    )
                })
                || path.as_bytes().contains(&0)
            {
                return Err(AppError::new(
                    "invalid_input",
                    tr("Ungültiger lokaler Dateipfad", "Invalid local file path"),
                ));
            }
            url::Url::from_file_path(parsed)
                .map(|url| url.to_string())
                .map_err(|_| {
                    AppError::new(
                        "invalid_input",
                        tr(
                            "Dateipfad ist nicht als Datei-URI darstellbar",
                            "File path cannot be represented as a file URI",
                        ),
                    )
                })
        })
        .collect::<Result<Vec<_>, _>>()?;
    if uris.iter().map(String::len).sum::<usize>() > MAX_BYTES {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Datei-URIs sind zu groß für die Zwischenablage",
                "File URIs are too large for the clipboard",
            ),
        ));
    }
    Ok(uris)
}

#[cfg(not(windows))]
fn decode_uris(uris: &[String], cut: bool, version: String) -> Result<FileClipboard, AppError> {
    use doppeldecker_core::i18n::tr;
    if uris.len() > MAX_FILES || uris.iter().map(String::len).sum::<usize>() > MAX_BYTES {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Datei-Zwischenablage ist zu groß",
                "File clipboard is too large",
            ),
        ));
    }
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    for uri in uris {
        let url = url::Url::parse(uri).map_err(|_| {
            AppError::new(
                "invalid_input",
                tr(
                    "Ungültige Datei-URI in der Zwischenablage",
                    "Invalid file URI in the clipboard",
                ),
            )
        })?;
        if url.scheme() != "file"
            || url.query().is_some()
            || url.fragment().is_some()
            || url.host_str().is_some_and(|host| host != "localhost")
        {
            return Err(AppError::new(
                "invalid_input",
                tr(
                    "Die Zwischenablage enthält keine lokalen Dateien",
                    "The clipboard does not contain local files",
                ),
            ));
        }
        let path = url
            .to_file_path()
            .ok()
            .and_then(|path| path.into_os_string().into_string().ok())
            .ok_or_else(|| {
                AppError::new(
                    "invalid_input",
                    tr(
                        "Dateiname ist nicht eindeutig darstellbar",
                        "Filename cannot be represented unambiguously",
                    ),
                )
            })?;
        if seen.insert(path.clone()) {
            paths.push(path);
        }
    }
    if !paths.is_empty() {
        file_uris(&paths)?;
    }
    Ok(FileClipboard {
        paths,
        cut,
        version,
    })
}

#[tauri::command]
pub(crate) async fn write_file_clipboard(
    app: tauri::AppHandle,
    paths: Vec<String>,
    cut: bool,
) -> Result<bool, AppError> {
    let request = CLIPBOARD_WRITES.begin();
    let _completion = ClipboardWriteCompletion {
        writes: &CLIPBOARD_WRITES,
        request,
    };
    let result = async {
        let initial_version = on_main(&app, |sender| {
            let _ = sender.send(Ok(native::current_version()));
        })
        .await?;
        CLIPBOARD_WRITES.bind_version(request, initial_version.clone());
        // Die Zwischenablage übergibt Referenzen. Erst Paste/Executor prüft die
        // Quellen frisch; Copy darf nicht auf tausende langsame Mount-Stats warten.
        let selection = tauri::async_runtime::spawn_blocking(move || {
            #[cfg(windows)]
            {
                native::validated_paths(paths.iter().map(Path::new))
            }
            #[cfg(not(windows))]
            {
                file_uris(&paths)
            }
        })
        .await
        .map_err(|error| AppError::new("app", error.to_string()))??;
        on_main(&app, move |sender| {
            let _ = sender.send(CLIPBOARD_WRITES.publish(
                request,
                &initial_version,
                native::current_version,
                || native::write(&selection, cut),
            ));
        })
        .await
    }
    .await;
    CLIPBOARD_WRITES.complete(request, matches!(result, Ok(true)));
    result
}

#[tauri::command]
pub(crate) async fn read_file_clipboard(app: tauri::AppHandle) -> Result<FileClipboard, AppError> {
    loop {
        let generation = CLIPBOARD_WRITES.ready_to_read().await?;
        let result = on_main(&app, move |sender| {
            if let Err(error) =
                CLIPBOARD_WRITES.validate_read(generation, &native::current_version())
            {
                let _ = sender.send(Err(error));
            } else {
                native::read(sender);
            }
        })
        .await;
        if CLIPBOARD_WRITES.generation.load(Ordering::SeqCst) == generation {
            return result;
        }
    }
}

#[tauri::command]
pub(crate) async fn clear_file_clipboard_if_unchanged(
    app: tauri::AppHandle,
    version: String,
) -> Result<bool, AppError> {
    on_main(&app, move |sender| {
        let _ = sender.send(native::clear(&version));
    })
    .await
}

type Sender<T> = std::sync::mpsc::SyncSender<Result<T, AppError>>;
async fn on_main<T: Send + 'static>(
    app: &tauri::AppHandle,
    action: impl FnOnce(Sender<T>) + Send + 'static,
) -> Result<T, AppError> {
    let (sender, receiver) = std::sync::mpsc::sync_channel(1);
    app.run_on_main_thread(move || action(sender))
        .map_err(|error| AppError::new("app", error.to_string()))?;
    tauri::async_runtime::spawn_blocking(move || {
        receiver.recv_timeout(std::time::Duration::from_secs(5))
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            doppeldecker_core::i18n::tr(
                "Zwischenablage-Auftrag wurde beendet",
                "Clipboard job terminated",
            ),
        )
    })?
    .map_err(|_| {
        AppError::new(
            "busy",
            doppeldecker_core::i18n::tr(
                "Systemzwischenablage antwortet nicht",
                "System clipboard is not responding",
            ),
        )
    })?
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use objc2::runtime::ProtocolObject;
    use objc2_app_kit::{NSPasteboard, NSPasteboardItem, NSPasteboardWriting};
    use objc2_foundation::{NSArray, NSString, NSURL};
    const FILE: &str = "public.file-url";
    const ACTION: &str = "org.doppeldecker.file-operation";
    pub(super) fn write(uris: &[String], cut: bool) -> Result<(), AppError> {
        write_to(&NSPasteboard::generalPasteboard(), uris, cut)
    }
    fn write_to(board: &NSPasteboard, uris: &[String], cut: bool) -> Result<(), AppError> {
        let items = uris
            .iter()
            .map(|uri| {
                let item = NSPasteboardItem::new();
                if !item.setString_forType(&NSString::from_str(uri), &NSString::from_str(FILE))
                    || !item.setString_forType(
                        &NSString::from_str(if cut { "cut" } else { "copy" }),
                        &NSString::from_str(ACTION),
                    )
                {
                    return Err(AppError::new(
                        "app",
                        doppeldecker_core::i18n::tr(
                            "Dateien konnten nicht in die Zwischenablage geschrieben werden",
                            "Files could not be written to the clipboard",
                        ),
                    ));
                }
                Ok(item)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let refs: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
            .iter()
            .map(|item| ProtocolObject::from_ref(&**item))
            .collect();
        board.clearContents();
        if !board.writeObjects(&NSArray::from_slice(&refs)) {
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Systemzwischenablage hat die Dateien abgelehnt",
                    "System clipboard rejected the files",
                ),
            ));
        }
        Ok(())
    }
    pub(super) fn read(sender: Sender<FileClipboard>) {
        let _ = sender.send(read_from(&NSPasteboard::generalPasteboard()));
    }
    pub(super) fn current_version() -> String {
        NSPasteboard::generalPasteboard().changeCount().to_string()
    }
    fn read_from(board: &NSPasteboard) -> Result<FileClipboard, AppError> {
        let version = board.changeCount();
        let mut uris = Vec::new();
        let mut cut = false;
        if let Some(items) = board.pasteboardItems() {
            for item in items.iter() {
                if let Some(uri) = item.stringForType(&NSString::from_str(FILE)) {
                    let uri = uri.to_string();
                    // Finder darf eine volumegebundene File-Reference-URL statt
                    // eines Pfads liefern. Foundation löst sie zum echten Namen
                    // auf; sonst würde der Executor „id=…“ als Dateiname verwenden.
                    let uri = if uri.starts_with("file:///.file/") {
                        NSURL::URLWithString(&NSString::from_str(&uri))
                            .and_then(|url| url.filePathURL())
                            .and_then(|url| url.absoluteString())
                            .map(|value| value.to_string())
                            .ok_or_else(|| {
                                AppError::new(
                                    "not_found",
                                    doppeldecker_core::i18n::tr(
                                        "Finder-Dateireferenz ist nicht mehr verfügbar",
                                        "Finder file reference is no longer available",
                                    ),
                                )
                            })?
                    } else {
                        uri
                    };
                    uris.push(uri);
                }
                cut |= item
                    .stringForType(&NSString::from_str(ACTION))
                    .is_some_and(|action| action.to_string() == "cut");
            }
        }
        if version != board.changeCount() {
            Err(AppError::new(
                "busy",
                doppeldecker_core::i18n::tr(
                    "Zwischenablage wurde während des Lesens geändert",
                    "Clipboard changed while reading",
                ),
            ))
        } else {
            decode_uris(&uris, cut, version.to_string())
        }
    }
    pub(super) fn clear(version: &str) -> Result<bool, AppError> {
        clear_from(&NSPasteboard::generalPasteboard(), version)
    }
    fn clear_from(board: &NSPasteboard, version: &str) -> Result<bool, AppError> {
        if board.changeCount().to_string() != version {
            return Ok(false);
        }
        board.clearContents();
        Ok(true)
    }
    #[test]
    fn zehntausend_native_dateireferenzen_bleiben_vollstaendig() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths: Vec<_> = (0..10_000)
            .map(|index| format!("/tmp/Grosse Auswahl/Datei-{index:05}.txt"))
            .collect();
        write_to(&board, &file_uris(&paths).unwrap(), false).unwrap();
        assert_eq!(read_from(&board).unwrap().paths, paths);
        board.clearContents();
    }

    #[test]
    fn gescheiterte_neue_copyauswahl_sperrt_alten_nativen_cut_auch_in_fenster_b() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let writes = ClipboardWrites::default();
        write_to(
            &board,
            &file_uris(&["/tmp/Alter Cut.txt".into()]).unwrap(),
            true,
        )
        .unwrap();
        assert!(read_from(&board).unwrap().cut);
        let request = writes.begin();
        writes.bind_version(request, board.changeCount().to_string());
        assert!(file_uris(&[format!("/tmp/{}", "ü".repeat(MAX_BYTES / 2))]).is_err());
        writes.complete(request, false);
        let paste = tauri::async_runtime::block_on(writes.ready_to_read()).unwrap();
        assert_eq!(
            writes
                .validate_read(paste, &board.changeCount().to_string())
                .unwrap_err()
                .code,
            "clipboard_copy_failed"
        );
        write_to(
            &board,
            &file_uris(&["/tmp/Externe Auswahl.txt".into()]).unwrap(),
            false,
        )
        .unwrap();
        writes
            .validate_read(paste, &board.changeCount().to_string())
            .unwrap();
        assert_eq!(
            read_from(&board).unwrap().paths,
            ["/tmp/Externe Auswahl.txt"]
        );
        board.clearContents();
    }

    #[test]
    fn fenster_b_paste_wartet_auf_grosse_ausstehende_copyauswahl_in_fenster_a() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let old = vec!["/tmp/Alte Auswahl.txt".into()];
        write_to(&board, &file_uris(&old).unwrap(), false).unwrap();
        let writes = std::sync::Arc::new(ClipboardWrites::default());
        let request = writes.begin();
        let name = board.name().to_string();
        let new_paths = (0..10_000)
            .map(|index| format!("/tmp/Neue Auswahl/Datei-{index:05}.txt"))
            .collect::<Vec<_>>();
        let expected = new_paths.clone();
        let writer = writes.clone();
        let thread = std::thread::spawn(move || {
            let uris = file_uris(&new_paths).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(80));
            let board = NSPasteboard::pasteboardWithName(&NSString::from_str(&name));
            let initial = board.changeCount().to_string();
            let published = writer
                .publish(
                    request,
                    &initial,
                    || board.changeCount().to_string(),
                    || write_to(&board, &uris, false),
                )
                .unwrap();
            writer.complete(request, published);
        });
        tauri::async_runtime::block_on(writes.ready_to_read()).unwrap();
        let actual = read_from(&board).unwrap().paths;
        thread.join().unwrap();
        board.clearContents();
        assert_eq!(
            actual.len(),
            expected.len(),
            "Paste in Fenster B darf die alte native Auswahl nicht übernehmen"
        );
        assert_eq!(actual, expected);
    }

    #[test]
    fn spaete_appkit_auswahl_ueberschreibt_keine_neuere() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let writes = ClipboardWrites::default();
        let old = writes.begin();
        let newer = writes.begin();
        let old_uris = file_uris(&["/tmp/Alte Auswahl.txt".into()]).unwrap();
        let new_paths = vec!["/tmp/Neue Auswahl.txt".into()];
        let new_uris = file_uris(&new_paths).unwrap();
        let version = board.changeCount().to_string();
        writes
            .publish(
                newer,
                &version,
                || board.changeCount().to_string(),
                || write_to(&board, &new_uris, false),
            )
            .unwrap();
        let published_old = writes
            .publish(
                old,
                &version,
                || board.changeCount().to_string(),
                || write_to(&board, &old_uris, true),
            )
            .unwrap();
        assert_eq!(read_from(&board).unwrap().paths, new_paths);
        assert!(!published_old);
        board.clearContents();
    }

    #[test]
    fn spaete_dateiauswahl_erhaelt_inzwischen_kopierten_text() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let writes = ClipboardWrites::default();
        let request = writes.begin();
        let initial = board.changeCount().to_string();
        let text_type = NSString::from_str("public.utf8-plain-text");
        board.clearContents();
        assert!(board.setString_forType(&NSString::from_str("Neu kopierter Text"), &text_type));
        let uris = file_uris(&["/tmp/Alte Dateiauswahl.txt".into()]).unwrap();
        let published = writes
            .publish(
                request,
                &initial,
                || board.changeCount().to_string(),
                || write_to(&board, &uris, false),
            )
            .unwrap();
        assert_eq!(
            board.stringForType(&text_type).map(|text| text.to_string()),
            Some("Neu kopierter Text".into())
        );
        assert!(!published);
        board.clearContents();
    }

    #[test]
    fn echte_appkit_datei_zwischenablage_ohne_nutzerclipboard() {
        let board = NSPasteboard::pasteboardWithUniqueName();
        let paths = vec!["/tmp/A B.txt".into(), "/tmp/literal%2F.txt".into()];
        let uris = file_uris(&paths).unwrap();
        write_to(&board, &uris, true).unwrap();
        let captured = read_from(&board).unwrap();
        assert_eq!(captured.paths, paths);
        assert!(captured.cut);
        assert_eq!(board.pasteboardItems().unwrap().len(), 2);
        write_to(&board, &uris, false).unwrap();
        assert!(!clear_from(&board, &captured.version).unwrap());
        let newer = read_from(&board).unwrap();
        assert!(!newer.cut);
        assert!(clear_from(&board, &newer.version).unwrap());
        assert!(read_from(&board).unwrap().paths.is_empty());
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Finder Grüße.txt");
        std::fs::write(&path, b"test").unwrap();
        let reference = NSURL::fileURLWithPath(&NSString::from_str(path.to_str().unwrap()))
            .fileReferenceURL()
            .unwrap()
            .absoluteString()
            .unwrap()
            .to_string();
        write_to(&board, &[reference], false).unwrap();
        assert_eq!(
            read_from(&board).unwrap().paths,
            vec![std::fs::canonicalize(&path).unwrap().to_str().unwrap()]
        );
        board.clearContents();
    }
}

#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use gtk::prelude::*;
    use gtk::{gdk, Clipboard, TargetEntry, TargetFlags};
    use std::cell::Cell;
    const GNOME: &str = "x-special/gnome-copied-files";
    const URI: &str = "text/uri-list";
    const KDE: &str = "application/x-kde-cutselection";
    thread_local! {
        static VERSION: Cell<u64> = const { Cell::new(0) };
        static BOARD: Clipboard = {
            let board = Clipboard::get(&gdk::SELECTION_CLIPBOARD);
            board.connect_local("owner-change", false, |_| {
                VERSION.with(|value| value.set(value.get().wrapping_add(1)));
                None
            });
            board
        };
    }
    fn version() -> String {
        VERSION.with(|value| value.get().to_string())
    }
    pub(super) fn current_version() -> String {
        BOARD.with(|_| version())
    }
    pub(super) fn write(uris: &[String], cut: bool) -> Result<(), AppError> {
        let uris = uris.join("\r\n");
        let gnome = format!(
            "{}\n{}",
            if cut { "cut" } else { "copy" },
            uris.replace("\r\n", "\n")
        );
        let targets = [
            TargetEntry::new(URI, TargetFlags::empty(), 0),
            TargetEntry::new(GNOME, TargetFlags::empty(), 1),
            TargetEntry::new(KDE, TargetFlags::empty(), 2),
        ];
        BOARD.with(|board| {
            if !board.set_with_data(&targets, move |_, selection, info| {
                let value = match info {
                    1 => gnome.as_bytes(),
                    2 => {
                        if cut {
                            b"1"
                        } else {
                            b"0"
                        }
                    }
                    _ => uris.as_bytes(),
                };
                selection.set(&selection.target(), 8, value);
            }) {
                return Err(AppError::new(
                    "app",
                    doppeldecker_core::i18n::tr(
                        "Systemzwischenablage hat die Dateien abgelehnt",
                        "System clipboard rejected the files",
                    ),
                ));
            }
            // Ein vorhandener Clipboard-Manager darf die Übergabe beim Beenden
            // erhalten. Ohne Manager bleibt der normale GTK-Ownervertrag gültig.
            // SAFETY: board hält die GtkClipboard-Referenz auf dem GTK-Hauptthread.
            // GTK akzeptiert NULL bei null Targets als Vorgabe für alle Formate.
            unsafe {
                gtk::ffi::gtk_clipboard_set_can_store(board.to_glib_none().0, std::ptr::null(), 0);
            }
            Ok(())
        })
    }
    fn lines(data: &[u8]) -> Result<Vec<String>, AppError> {
        if data.len() > MAX_BYTES {
            return Err(AppError::new(
                "invalid_input",
                doppeldecker_core::i18n::tr(
                    "Datei-Zwischenablage ist zu groß",
                    "File clipboard is too large",
                ),
            ));
        }
        let text = std::str::from_utf8(data).map_err(|_| {
            AppError::new(
                "invalid_input",
                doppeldecker_core::i18n::tr(
                    "Ungültige Datei-Zwischenablage",
                    "Invalid file clipboard data",
                ),
            )
        })?;
        Ok(text
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .map(str::to_owned)
            .collect())
    }
    fn data(selection: &gtk::SelectionData) -> Result<Vec<u8>, AppError> {
        let length = selection.length();
        if length > MAX_BYTES as i32 {
            return Err(AppError::new(
                "invalid_input",
                doppeldecker_core::i18n::tr(
                    "Datei-Zwischenablage ist zu groß",
                    "File clipboard is too large",
                ),
            ));
        }
        if length <= 0 {
            return Ok(Vec::new());
        }
        Ok(selection.data())
    }
    pub(super) fn read(sender: Sender<FileClipboard>) {
        BOARD.with(|board| {
            let initial = version();
            board.request_contents(&gdk::Atom::intern(GNOME), move |board, selection| {
                let bytes = match data(selection) {
                    Ok(data) => data,
                    Err(error) => {
                        let _ = sender.send(Err(error));
                        return;
                    }
                };
                if !bytes.is_empty() {
                    let result = lines(&bytes).and_then(|mut values| {
                        if values
                            .first()
                            .is_none_or(|action| action != "copy" && action != "cut")
                        {
                            return Err(AppError::new(
                                "invalid_input",
                                doppeldecker_core::i18n::tr(
                                    "Ungültige Dateiaktion in der Zwischenablage",
                                    "Invalid file action in the clipboard",
                                ),
                            ));
                        }
                        let cut = values.remove(0) == "cut";
                        finish(&values, cut, initial)
                    });
                    let _ = sender.send(result);
                } else {
                    board.request_contents(&gdk::Atom::intern(URI), move |board, selection| {
                        let values = data(selection).and_then(|data| lines(&data));
                        board.request_contents(&gdk::Atom::intern(KDE), move |_, selection| {
                            let result = data(selection).and_then(|data| {
                                values.and_then(|uris| finish(&uris, data == b"1", initial))
                            });
                            let _ = sender.send(result);
                        });
                    });
                }
            });
        });
    }
    fn finish(uris: &[String], cut: bool, initial: String) -> Result<FileClipboard, AppError> {
        if initial != version() {
            return Err(AppError::new(
                "busy",
                doppeldecker_core::i18n::tr(
                    "Zwischenablage wurde während des Lesens geändert",
                    "Clipboard changed while reading",
                ),
            ));
        }
        decode_uris(uris, cut, initial)
    }
    pub(super) fn clear(expected: &str) -> Result<bool, AppError> {
        BOARD.with(|board| {
            if version() != expected {
                return Ok(false);
            }
            board.clear();
            Ok(true)
        })
    }
    #[test]
    #[ignore = "benötigt isolierten Xvfb-Display und DOPPELDECKER_NATIVE_CLIPBOARD_TEST=1"]
    fn echte_gtk_datei_zwischenablage_gnome_kde_und_uri() {
        assert_eq!(
            std::env::var("DOPPELDECKER_NATIVE_CLIPBOARD_TEST").as_deref(),
            Ok("1")
        );
        gtk::init().unwrap();
        fn drain() {
            let context = gtk::glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
        }
        fn snapshot() -> FileClipboard {
            drain();
            let (sender, receiver) = std::sync::mpsc::sync_channel(1);
            read(sender);
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                drain();
                if let Ok(value) = receiver.try_recv() {
                    return value.unwrap();
                }
                assert!(std::time::Instant::now() < until);
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        let paths = vec!["/tmp/A B.txt".into(), "/tmp/literal%2F.txt".into()];
        let uris = file_uris(&paths).unwrap();
        let writes = ClipboardWrites::default();
        let old_request = writes.begin();
        let newer_request = writes.begin();
        let initial = current_version();
        writes
            .publish(newer_request, &initial, current_version, || {
                write(&uris[..1], false)
            })
            .unwrap();
        let published_old = writes
            .publish(old_request, &initial, current_version, || {
                write(&uris[1..], true)
            })
            .unwrap();
        assert_eq!(snapshot().paths, paths[..1]);
        assert!(!published_old);
        let request = writes.begin();
        let initial = current_version();
        BOARD.with(|board| board.set_text("Neu kopierter Text"));
        drain();
        assert!(!writes
            .publish(request, &initial, current_version, || write(&uris, false))
            .unwrap());
        assert_eq!(
            BOARD.with(|board| board.wait_for_text().map(|text| text.to_string())),
            Some("Neu kopierter Text".into())
        );
        write(&uris, true).unwrap();
        let own = snapshot();
        assert_eq!(own.paths, paths);
        assert!(own.cut);
        BOARD.with(|board| {
            let value = uris.join("\r\n");
            assert!(board.set_with_data(
                &[
                    TargetEntry::new(URI, TargetFlags::empty(), 0),
                    TargetEntry::new(KDE, TargetFlags::empty(), 1)
                ],
                move |_, selection, info| {
                    selection.set(
                        &selection.target(),
                        8,
                        if info == 1 { b"1" } else { value.as_bytes() },
                    );
                }
            ));
        });
        let kde = snapshot();
        assert_eq!(kde.paths, paths);
        assert!(kde.cut);
        assert!(!clear(&own.version).unwrap());
        BOARD.with(|board| {
            let value = uris.join("\r\n");
            assert!(board.set_with_data(
                &[TargetEntry::new(URI, TargetFlags::empty(), 0)],
                move |_, selection, _| selection.set(&selection.target(), 8, value.as_bytes())
            ));
        });
        let plain = snapshot();
        assert_eq!(plain.paths, paths);
        assert!(!plain.cut);
        assert!(!clear(&kde.version).unwrap());
        assert!(clear(&plain.version).unwrap());
        assert!(snapshot().paths.is_empty());
        let temp = tempfile::tempdir().unwrap();
        let foreign = temp.path().join("foreign %2F.txt");
        std::fs::write(&foreign, b"fixture").unwrap();
        struct Peer(std::process::Child);
        impl Drop for Peer {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let mut peer = Peer(
            std::process::Command::new(std::env::current_exe().unwrap())
                .arg("file_clipboard::native::gtk_clipboard_peer")
                .args(["--exact", "--ignored"])
                .env("DOPPELDECKER_NATIVE_CLIPBOARD_PEER", temp.path())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap(),
        );
        fn wait_file(path: &Path) {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !path.is_file() {
                drain();
                assert!(
                    std::time::Instant::now() < until,
                    "Gegenprozess liefert keinen Beleg"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
        }
        std::fs::write(temp.path().join("command"), b"publish").unwrap();
        wait_file(&temp.path().join("ready"));
        let received = snapshot();
        assert_eq!(received.paths, vec![foreign.to_str().unwrap()]);
        assert!(received.cut);
        write(&uris, false).unwrap();
        drain();
        assert!(
            !clear(&received.version).unwrap(),
            "Ein neuer Besitzer darf nicht mit dem alten Stand geleert werden"
        );
        std::fs::write(temp.path().join("command"), b"read").unwrap();
        wait_file(&temp.path().join("received.json"));
        let external: Vec<String> =
            serde_json::from_slice(&std::fs::read(temp.path().join("received.json")).unwrap())
                .unwrap();
        assert_eq!(external, uris);
        std::fs::remove_file(temp.path().join("ready")).unwrap();
        std::fs::write(temp.path().join("command"), b"publish").unwrap();
        wait_file(&temp.path().join("ready"));
        let foreign_cut = snapshot();
        assert!(foreign_cut.cut);
        assert!(clear(&foreign_cut.version).unwrap());
        assert!(
            snapshot().paths.is_empty(),
            "Auch ein fremder Cut-Clipboard-Stand muss nach erfolgreichem Move verbraucht sein"
        );
        std::fs::write(temp.path().join("command"), b"stop").unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(status) = peer.0.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            assert!(std::time::Instant::now() < until);
            drain();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
    #[test]
    #[ignore = "nur als isolierter GTK-Clipboard-Gegenprozess gestartet"]
    fn gtk_clipboard_peer() {
        assert_eq!(
            std::env::var("DOPPELDECKER_NATIVE_CLIPBOARD_TEST").as_deref(),
            Ok("1")
        );
        let root =
            std::path::PathBuf::from(std::env::var("DOPPELDECKER_NATIVE_CLIPBOARD_PEER").unwrap());
        gtk::init().unwrap();
        let board = Clipboard::get(&gdk::SELECTION_CLIPBOARD);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(15);
        let mut previous = String::new();
        while std::time::Instant::now() < until {
            let command = std::fs::read_to_string(root.join("command")).unwrap_or_default();
            if command != previous {
                previous = command.clone();
                if command == "stop" {
                    return;
                }
                if command == "publish" {
                    let uri = url::Url::from_file_path(root.join("foreign %2F.txt"))
                        .unwrap()
                        .to_string();
                    // Der Gegenprozess publiziert das fremde GNOME-Format direkt,
                    // ohne den zu prüfenden Encoder oder Writer zu verwenden.
                    let payload = format!("cut\n{uri}\n");
                    assert!(board.set_with_data(
                        &[TargetEntry::new(GNOME, TargetFlags::empty(), 0)],
                        move |_, selection, _| selection.set(
                            &selection.target(),
                            8,
                            payload.as_bytes()
                        )
                    ));
                    std::fs::write(root.join("ready"), b"published").unwrap();
                } else if command == "read" {
                    let output = root.join("received.json");
                    board.request_uris(move |_, uris| {
                        let values: Vec<String> = uris.iter().map(|uri| uri.to_string()).collect();
                        std::fs::write(output, serde_json::to_vec(&values).unwrap()).unwrap();
                    });
                }
            }
            let context = gtk::glib::MainContext::default();
            while context.pending() {
                context.iteration(false);
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("Clipboard-Gegenprozess wurde nicht rechtzeitig beendet");
    }
    use gtk::glib::translate::ToGlibPtr;
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;
    #[test]
    fn native_dateiauswahl_serialisiert_den_browservertrag() {
        let paths = vec!["/tmp/Fotos A".to_owned()];
        let clipboard = decode_uris(&file_uris(&paths).unwrap(), true, "Version A".into()).unwrap();
        let actual = serde_json::to_value(clipboard).unwrap();
        let contract =
            serde_json::from_str(include_str!("../../tools/tests/file-clipboard-wire.json"))
                .unwrap();
        crate::browser_commands::assert_wire_object(&actual, &contract);
        assert_eq!(actual["paths"], serde_json::json!(paths));
        assert_eq!(actual["cut"], true);
        assert_eq!(actual["version"], "Version A");
    }

    #[test]
    fn grosse_ordnerauswahl_bleibt_vollstaendig_und_geordnet() {
        let paths: Vec<_> = (0..10_000)
            .map(|index| format!("/tmp/grosser-ordner/Datei-{index:05}.txt"))
            .collect();
        let mut uris = file_uris(&paths).unwrap();
        uris.push(uris[0].clone());
        assert_eq!(
            decode_uris(&uris, false, "bulk".into()).unwrap().paths,
            paths
        );
    }

    #[test]
    fn native_datei_uris_erhalten_sonderzeichen_und_mehrfachauswahl() {
        let paths = vec![
            "/tmp/A B/literal%2F.txt".into(),
            "/tmp/Grüße\nneu.txt".into(),
        ];
        let uris = file_uris(&paths).unwrap();
        assert!(uris[0].contains("%252F"));
        assert_eq!(decode_uris(&uris, true, "7".into()).unwrap().paths, paths);
        assert!(decode_uris(&uris, true, "7".into()).unwrap().cut);
    }
    #[test]
    fn fremde_und_ungueltige_datei_uris_scheitern_sichtbar() {
        for uri in [
            "https://example.test/file",
            "file://server/share/file",
            "file:///tmp/file?secret=1",
            "file:///tmp/%FF",
        ] {
            assert!(
                decode_uris(&[uri.into()], false, "1".into()).is_err(),
                "{uri}"
            );
        }
        assert!(file_uris(&["relative/file".into()]).is_err());
        assert!(file_uris(&["/".into()]).is_err());
        assert!(file_uris(&[format!("/tmp/{}", "ü".repeat(MAX_BYTES / 2 - 10))]).is_err());
    }
}

#[cfg(test)]
mod ordering_tests {
    use super::*;

    #[test]
    fn paste_wartet_auf_die_juengste_auswahl_und_verbraucht_keine_fehlgeschlagene() {
        for success in [false, true] {
            let writes = std::sync::Arc::new(ClipboardWrites::default());
            let old = writes.begin();
            let latest = writes.begin();
            writes.bind_version(latest, "old-cut".into());
            writes.complete(old, true);
            let worker = writes.clone();
            let thread = std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(30));
                worker.complete(latest, success);
            });
            let result = tauri::async_runtime::block_on(writes.ready_to_read());
            thread.join().unwrap();
            assert_eq!(result.unwrap(), latest);
            assert_eq!(writes.validate_read(latest, "old-cut").is_ok(), success);
        }
    }

    #[test]
    fn copyfehler_vor_fensteruebergreifendem_paste_sperrt_alten_cut_bis_neuer_version() {
        let writes = ClipboardWrites::default();
        let request = writes.begin();
        writes.bind_version(request, "old-cut".into());
        writes.complete(request, false);
        let paste = tauri::async_runtime::block_on(writes.ready_to_read()).unwrap();
        assert_eq!(
            writes.validate_read(paste, "old-cut").unwrap_err().code,
            "clipboard_copy_failed"
        );
        assert!(writes.validate_read(paste, "external-copy").is_ok());
        let next = writes.begin();
        writes.bind_version(next, "external-copy".into());
        writes.complete(next, true);
        assert!(writes.validate_read(next, "own-copy").is_ok());
    }

    #[test]
    fn abgebrochene_copyvorbereitung_laesst_keine_ewige_pastesperre_zurueck() {
        let writes = ClipboardWrites::default();
        let request = writes.begin();
        {
            let _completion = ClipboardWriteCompletion {
                writes: &writes,
                request,
            };
        }
        assert_eq!(*writes.pending.lock_recover(), Some((request, Some(false))));
    }
}

#[cfg(target_os = "windows")]
mod native {
    use super::*;
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
        OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::System::Ole::CF_HDROP;
    use windows_sys::Win32::UI::Shell::{DragQueryFileW, DROPFILES, HDROP};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };

    const DROPEFFECT_COPY: u32 = 1;
    const DROPEFFECT_MOVE: u32 = 2;

    fn drop_effect_format() -> u32 {
        let name: Vec<u16> = "Preferred DropEffect"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: name ist nullterminiertes UTF-16.
        unsafe { RegisterClipboardFormatW(name.as_ptr()) }
    }

    struct MessageOwnerWindow(HWND);
    impl MessageOwnerWindow {
        fn create() -> Result<Self, AppError> {
            let class: Vec<u16> = "STATIC".encode_utf16().chain(std::iter::once(0)).collect();
            // SAFETY: Eingebaute Win32-Klasse "STATIC" als unsichtbares HWND_MESSAGE-Fenster
            // für zuverlässige Zwischenablage-Eigentümerschaft bei EmptyClipboard/SetClipboardData.
            let hwnd = unsafe {
                CreateWindowExW(
                    0,
                    class.as_ptr(),
                    std::ptr::null(),
                    0,
                    0,
                    0,
                    0,
                    0,
                    HWND_MESSAGE,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                )
            };
            if hwnd.is_null() {
                return Err(AppError::new(
                    "app",
                    doppeldecker_core::i18n::tr(
                        "Zwischenablage-Besitzerfenster konnte nicht angelegt werden",
                        "Clipboard owner window could not be created",
                    ),
                ));
            }
            Ok(Self(hwnd))
        }
    }
    impl Drop for MessageOwnerWindow {
        fn drop(&mut self) {
            // SAFETY: self.0 ist ein von CreateWindowExW erzeugtes Fensterhandle dieses Threads.
            unsafe { DestroyWindow(self.0) };
        }
    }

    fn open_clipboard_retry(owner: HWND) -> Result<(), AppError> {
        for _ in 0..10 {
            // SAFETY: owner ist entweder NULL (nur Lesen) oder ein gültiges HWND dieses Threads.
            if unsafe { OpenClipboard(owner) } != 0 {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Err(AppError::new(
            "busy",
            doppeldecker_core::i18n::tr(
                "Windows-Zwischenablage wird momentan von einer anderen Anwendung verwendet",
                "Windows clipboard is currently in use by another application",
            ),
        ))
    }

    struct ClipboardGuard;
    impl Drop for ClipboardGuard {
        fn drop(&mut self) {
            // SAFETY: Schließt die zuvor erfolgreich geöffnete Zwischenablage.
            unsafe { CloseClipboard() };
        }
    }

    pub(super) fn current_version() -> String {
        // SAFETY: GetClipboardSequenceNumber hat keine Vorbedingungen.
        unsafe { GetClipboardSequenceNumber() }.to_string()
    }

    fn alloc_global(bytes: &[u8]) -> Result<HGLOBAL, AppError> {
        // SAFETY: Reserviert beweglichen globalen Win32-Speicher der angeforderten Größe.
        let hmem = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) };
        if hmem.is_null() {
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Speicher für Windows-Zwischenablage konnte nicht reserviert werden",
                    "Memory for Windows clipboard could not be allocated",
                ),
            ));
        }
        // SAFETY: hmem ist ein gültiges, eben reserviertes HGLOBAL.
        let ptr = unsafe { GlobalLock(hmem) };
        if ptr.is_null() {
            // SAFETY: hmem konnte nicht gesperrt werden und wird sofort freigegeben.
            unsafe { GlobalFree(hmem) };
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Zwischenablage-Speicher konnte nicht gesperrt werden",
                    "Clipboard memory could not be locked",
                ),
            ));
        }
        // SAFETY: ptr zeigt auf bytes.len() beschreibbare Bytes; danach wird hmem entsperrt.
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr.cast::<u8>(), bytes.len());
            GlobalUnlock(hmem);
        }
        Ok(hmem)
    }

    fn invalid_selection() -> AppError {
        AppError::new("invalid_input", doppeldecker_core::i18n::tr(
            "Ungültiger oder nicht eindeutig darstellbarer Windows-Dateipfad in der Zwischenablage",
            "Invalid or unrepresentable Windows file path in the clipboard",
        ))
    }

    pub(super) fn validated_paths<'a>(
        paths: impl Iterator<Item = &'a Path>,
    ) -> Result<Vec<String>, AppError> {
        doppeldecker_core::path::windows_clipboard_paths(paths, MAX_FILES, MAX_BYTES)
            .ok_or_else(invalid_selection)
    }

    pub(super) fn write(paths: &[String], cut: bool) -> Result<(), AppError> {
        let mut wide_list: Vec<u16> = Vec::new();
        for path in paths {
            wide_list.extend(path.encode_utf16());
            wide_list.push(0);
        }
        wide_list.push(0); // Doppel-NUL-Abschluss für CF_HDROP

        let header = DROPFILES {
            pFiles: std::mem::size_of::<DROPFILES>() as u32,
            pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 },
            fNC: 0,
            fWide: 1,
        };
        let mut hdrop_bytes =
            Vec::with_capacity(std::mem::size_of::<DROPFILES>() + wide_list.len() * 2);
        // SAFETY: DROPFILES ist eine vollständig initialisierte POD-Struktur ohne Padding-Lücken.
        let header_slice = unsafe {
            std::slice::from_raw_parts(
                (&header as *const DROPFILES).cast::<u8>(),
                std::mem::size_of::<DROPFILES>(),
            )
        };
        hdrop_bytes.extend_from_slice(header_slice);
        for unit in &wide_list {
            hdrop_bytes.extend_from_slice(&unit.to_le_bytes());
        }

        let owner = MessageOwnerWindow::create()?;
        open_clipboard_retry(owner.0)?;
        let _guard = ClipboardGuard;
        // SAFETY: Die Zwischenablage ist mit gültigem Besitzerfenster geöffnet.
        if unsafe { EmptyClipboard() } == 0 {
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Windows-Zwischenablage konnte nicht geleert werden",
                    "Windows clipboard could not be cleared",
                ),
            ));
        }
        let hdrop = alloc_global(&hdrop_bytes)?;
        // SAFETY: Überträgt den Besitz von hdrop bei Erfolg an die geöffnete Zwischenablage.
        if unsafe { SetClipboardData(u32::from(CF_HDROP), hdrop as HANDLE) }.is_null() {
            // SAFETY: Bei Fehler bleibt der Besitz bei uns; hdrop wird freigegeben.
            unsafe { GlobalFree(hdrop) };
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "CF_HDROP konnte nicht in die Windows-Zwischenablage geschrieben werden",
                    "CF_HDROP could not be written to the Windows clipboard",
                ),
            ));
        }
        let fmt = drop_effect_format();
        if fmt == 0 {
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Zwischenablageformat Preferred DropEffect konnte nicht registriert werden",
                    "Preferred DropEffect clipboard format could not be registered",
                ),
            ));
        }
        let effect: u32 = if cut {
            DROPEFFECT_MOVE
        } else {
            DROPEFFECT_COPY
        };
        let heffect = alloc_global(&effect.to_le_bytes())?;
        // SAFETY: Überträgt den Besitz von heffect bei Erfolg an die geöffnete Zwischenablage.
        if unsafe { SetClipboardData(fmt, heffect as HANDLE) }.is_null() {
            // SAFETY: Bei Fehler bleibt der Besitz bei uns; heffect wird freigegeben.
            unsafe { GlobalFree(heffect) };
            return Err(AppError::new(
                "app",
                doppeldecker_core::i18n::tr(
                    "Preferred DropEffect konnte nicht in die Windows-Zwischenablage geschrieben werden",
                    "Preferred DropEffect could not be written to the Windows clipboard",
                ),
            ));
        }
        Ok(())
    }

    pub(super) fn read(sender: Sender<FileClipboard>) {
        let result = (|| -> Result<FileClipboard, AppError> {
            let version = current_version();
            open_clipboard_retry(std::ptr::null_mut())?;
            let _guard = ClipboardGuard;
            // SAFETY: Zwischenablage ist geöffnet; Rückgabehandle bleibt im Besitz des Systems.
            let raw = unsafe { GetClipboardData(u32::from(CF_HDROP)) };
            if raw.is_null() {
                return Ok(FileClipboard {
                    paths: Vec::new(),
                    cut: false,
                    version,
                });
            }
            let hdrop = raw as HDROP;
            // SAFETY: hdrop ist ein gültiges CF_HDROP-Handle während offener Zwischenablage.
            let count = unsafe { DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0) };
            if count as usize > MAX_FILES {
                return Err(AppError::new(
                    "invalid_input",
                    doppeldecker_core::i18n::tr(
                        "Datei-Zwischenablage enthält zu viele Einträge",
                        "File clipboard contains too many entries",
                    ),
                ));
            }
            let mut paths = Vec::with_capacity(count as usize);
            let mut units = 0usize;
            for idx in 0..count {
                // SAFETY: Abfrage der Zeichenlänge für Eintrag idx ohne Pufferzugriff.
                let len = unsafe { DragQueryFileW(hdrop, idx, std::ptr::null_mut(), 0) };
                units = units.saturating_add(len as usize);
                if len == 0 || len > 32_768 || units > MAX_BYTES {
                    return Err(invalid_selection());
                }
                let mut buf = vec![0u16; len as usize + 1];
                // SAFETY: Der Puffer fasst den abgefragten Pfad samt Abschluss.
                let copied =
                    unsafe { DragQueryFileW(hdrop, idx, buf.as_mut_ptr(), buf.len() as u32) };
                if copied != len {
                    return Err(invalid_selection());
                }
                paths.push(OsString::from_wide(&buf[..copied as usize]));
            }
            let mut cut = false;
            let fmt = drop_effect_format();
            if fmt != 0 {
                // SAFETY: Liest optionales Preferred-DropEffect-Handle bei offener Zwischenablage.
                let raw_eff = unsafe { GetClipboardData(fmt) };
                if !raw_eff.is_null() {
                    // SAFETY: GlobalSize prüft die tatsächlich allokierte Blockgröße vor dem Lesen.
                    let byte_size = unsafe { GlobalSize(raw_eff as HGLOBAL) };
                    if byte_size >= std::mem::size_of::<u32>() {
                        // SAFETY: Sperrt das Clipboard-HGLOBAL, liest ein unaligned u32 und entsperrt sofort.
                        let ptr = unsafe { GlobalLock(raw_eff as HGLOBAL) };
                        if !ptr.is_null() {
                            // SAFETY: GlobalSize >= 4 Bytes wurde unmittelbar zuvor geprüft.
                            let effect = unsafe { std::ptr::read_unaligned(ptr as *const u32) };
                            // SAFETY: Entspricht dem vorherigen GlobalLock.
                            unsafe { GlobalUnlock(raw_eff as HGLOBAL) };
                            cut =
                                (effect & DROPEFFECT_MOVE) != 0 && (effect & DROPEFFECT_COPY) == 0;
                        }
                    }
                }
            }
            Ok(FileClipboard {
                paths: validated_paths(paths.iter().map(Path::new))?,
                cut,
                version,
            })
        })();
        let _ = sender.send(result);
    }

    pub(super) fn clear(expected_version: &str) -> Result<bool, AppError> {
        if current_version() != expected_version {
            return Ok(false);
        }
        let owner = MessageOwnerWindow::create()?;
        open_clipboard_retry(owner.0)?;
        let _guard = ClipboardGuard;
        if current_version() != expected_version {
            return Ok(false);
        }
        // SAFETY: Die Zwischenablage ist durch open_clipboard_retry geöffnet.
        Ok(unsafe { EmptyClipboard() } != 0)
    }
}
