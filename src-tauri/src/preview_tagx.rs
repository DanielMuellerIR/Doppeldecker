//! Optionale, schreibgeschützte Tag-Explosion-Integration.

use doppeldecker_core::Cancel;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(crate) enum TagInspectionResult {
    Unavailable,
    Unsupported,
    Download {
        bytes: u64,
        reason: String,
    },
    Report {
        report: Box<TagInspection>,
        limitations: Vec<String>,
    },
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TagInspection {
    format_display_name: String,
    format_version: Option<String>,
    detection_note: Option<String>,
    is_truncated: bool,
    warnings: Vec<Warning>,
    sections: Vec<Section>,
    tables: Vec<Table>,
    text_previews: Vec<TextPreview>,
    embedded_items: Vec<EmbeddedItem>,
}

#[derive(Deserialize, Serialize)]
struct Warning {
    message: String,
}

#[derive(Deserialize, Serialize)]
struct Section {
    title: String,
    fields: Vec<Field>,
}

#[derive(Deserialize, Serialize)]
struct Field {
    key: Option<String>,
    label: String,
    value: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Table {
    id: String,
    title: String,
    columns: Vec<String>,
    first_page: TablePage,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct TablePage {
    rows: Vec<Vec<String>>,
    has_more: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct TextPreview {
    title: String,
    text: String,
    is_truncated: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct EmbeddedItem {
    display_name: String,
    byte_size: Option<u64>,
    mime_type: Option<String>,
}

impl TagInspection {
    /// Schlüssel aus den Metadaten. Tags und EXIF kommen bei Tag Explosion
    /// als Tabellen, während einzelne Dokumentformate strukturierte Felder liefern.
    pub(crate) fn field(&self, key: &str) -> Option<&str> {
        let value = self.tables.iter().find_map(|table| {
            let column = match table.id.as_str() {
                "tags" => 0,
                "exiftool" => 1,
                _ => return None,
            };
            table.first_page.rows.iter().find_map(|row| {
                if column == 1 && row.first().is_some_and(|group| group == "System") {
                    return None;
                }
                row.get(column)?
                    .eq_ignore_ascii_case(key)
                    .then(|| row.get(column + 1))
                    .flatten()
                    .map(String::as_str)
                    .filter(|value| !value.trim().is_empty())
            })
        });
        value.or_else(|| {
            self.sections
                .iter()
                .flat_map(|section| &section.fields)
                .find_map(|field| {
                    (field
                        .key
                        .as_deref()
                        .unwrap_or(&field.label)
                        .eq_ignore_ascii_case(key)
                        && !field.value.trim().is_empty())
                    .then_some(field.value.as_str())
                })
        })
    }
}

#[cfg(unix)]
fn decode_report<T: serde::de::DeserializeOwned>(
    output: &[u8],
    work: &Path,
    input: &Path,
    original: &Path,
) -> serde_json::Result<T> {
    // Fremde Werte bleiben grundsätzlich erhalten. Vom CLI-Helfer erzeugte
    // Pfade zeigen in der UI jedoch weder den privaten Cache noch dessen Namen.
    fn rewrite(value: &mut serde_json::Value, work: &str, input: &str, name: &str) {
        use serde_json::Value;
        match value {
            Value::String(text) if text.contains(work) => {
                *text = text.replace(input, name).replace(work, ".");
            }
            Value::Array(values) => values
                .iter_mut()
                .for_each(|value| rewrite(value, work, input, name)),
            Value::Object(object) => object
                .values_mut()
                .for_each(|value| rewrite(value, work, input, name)),
            _ => {}
        }
    }
    let mut value = serde_json::from_slice(output)?;
    let name = original
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or_default();
    rewrite(
        &mut value,
        &work.to_string_lossy(),
        &input.to_string_lossy(),
        name,
    );
    serde_json::from_value(value)
}

#[cfg(unix)]
pub(super) fn find_tool(app: &tauri::AppHandle) -> Option<PathBuf> {
    use tauri::Manager;
    let standard = [
        "/usr/local/bin/tagx",
        "/opt/homebrew/bin/tagx",
        "/usr/bin/tagx",
        "/Applications/TagExplosion.app/Contents/MacOS/tagx",
    ];
    let user = app
        .path()
        .home_dir()
        .ok()
        .map(|path| path.join(".local/bin/tagx"));
    standard
        .into_iter()
        .map(PathBuf::from)
        .chain(user)
        .chain(std::env::var_os("PATH").into_iter().flat_map(|paths| {
            std::env::split_paths(&paths)
                .filter(|path| path.is_absolute())
                .map(|path| path.join("tagx"))
                .collect::<Vec<_>>()
        }))
        .find(|path| {
            use std::os::unix::fs::PermissionsExt;
            path.metadata().is_ok_and(|metadata| {
                metadata.is_file() && metadata.permissions().mode() & 0o111 != 0
            })
        })
}

#[cfg(not(unix))]
pub(super) fn find_tool(_app: &tauri::AppHandle) -> Option<PathBuf> {
    None
}

#[cfg(unix)]
pub(super) fn inspect(
    tool: &Path,
    work: &Path,
    source: &Path,
    path: &Path,
    cancel: &Cancel,
    rename_keys: Option<&[&str]>,
) -> std::io::Result<Option<TagInspection>> {
    use super::preview_process;
    use std::{
        io,
        process::Command,
        time::{Duration, Instant},
    };
    let inspect_command = || {
        let mut command = Command::new(tool);
        // Nur die installierte CLI erhält den lokalen, isolierten Schnappschuss.
        // Online-Modi und aus der Aufrufumgebung gesetzte Tool-Overrides gelten hier nicht.
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("TAGX_") {
                command.env_remove(key);
            }
        }
        command
            .current_dir(work)
            .arg("inspect")
            .arg(path)
            .args(["--json", "--max-text", "4000"]);
        command
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    let response =
        preview_process::bounded_output(&mut inspect_command(), 2 * 1024 * 1024, deadline, cancel);
    let output = match response {
        Ok(output) => output,
        Err(error) if error.kind() == io::ErrorKind::InvalidData && rename_keys.is_none() => {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let mut report: TagInspection =
        decode_report(&output, work, path, source).map_err(io::Error::other)?;
    let mut remaining = 2 * 1024 * 1024 - output.len();
    drop(output);
    let mut incomplete = false;
    if let Some(keys) = rename_keys {
        // Die Filter gelten für den einzelnen angeforderten Schlüssel.
        // Treffer aus den ersten Seiten bleiben für Alternativen verfügbar.
        for key in keys {
            if report.field(key).is_some() {
                break;
            }
            for index in 0..report.tables.len() {
                let table = &report.tables[index];
                if !table.first_page.has_more || !matches!(table.id.as_str(), "exiftool" | "tags") {
                    continue;
                }
                let id = table.id.clone();
                let mut offset = 0;
                loop {
                    if remaining == 0 || Instant::now() >= deadline {
                        incomplete = true;
                        break;
                    }
                    let mut command = inspect_command();
                    command.args([
                        "--table",
                        &id,
                        "--filter",
                        key,
                        "--offset",
                        &offset.to_string(),
                        "--limit",
                        "64",
                    ]);
                    let data = match preview_process::bounded_output(
                        &mut command,
                        remaining,
                        deadline,
                        cancel,
                    ) {
                        Ok(data) => data,
                        Err(error) if cancel.is_cancelled() => return Err(error),
                        Err(_) => {
                            incomplete = true;
                            break;
                        }
                    };
                    remaining = remaining.saturating_sub(data.len());
                    let Ok(page) = decode_report::<TablePage>(&data, work, path, source) else {
                        incomplete = true;
                        break;
                    };
                    if page.rows.len() > 64 || (page.rows.is_empty() && page.has_more) {
                        incomplete = true;
                        break;
                    }
                    offset += page.rows.len();
                    report.tables[index].first_page.rows.extend(page.rows);
                    if !page.has_more || report.field(key).is_some() {
                        break;
                    }
                }
                if report.field(key).is_some() {
                    break;
                }
            }
        }
    } else {
        for table in &mut report.tables {
            while table.first_page.has_more && remaining > 0 && Instant::now() < deadline {
                let offset = table.first_page.rows.len();
                let mut command = inspect_command();
                command.args([
                    "--table",
                    &table.id,
                    "--offset",
                    &offset.to_string(),
                    "--limit",
                    "64",
                ]);
                let data = match preview_process::bounded_output(
                    &mut command,
                    remaining,
                    deadline,
                    cancel,
                ) {
                    Ok(bytes) => bytes,
                    Err(error) if cancel.is_cancelled() => return Err(error),
                    Err(_) => break,
                };
                remaining = remaining.saturating_sub(data.len());
                let Ok(page) = decode_report::<TablePage>(&data, work, path, source) else {
                    break;
                };
                if page.rows.is_empty() || page.rows.len() > 64 {
                    break;
                }
                table.first_page.rows.extend(page.rows);
                table.first_page.has_more = page.has_more;
            }
        }
    }
    for table in &mut report.tables {
        if table.id == "exiftool" {
            // ExifTool nennt hier Rechte, Dateinamen und Zeiten der
            // temporären Kopie. Diese Daten gehören zum Original-Listing.
            table
                .first_page
                .rows
                .retain(|row| row.first().is_none_or(|group| group != "System"));
        }
    }
    if let Some(keys) = rename_keys {
        if keys.iter().all(|key| report.field(key).is_none()) && (incomplete || report.is_truncated)
        {
            return Err(io::Error::other(doppeldecker_core::i18n::tr(
                "Metadatenabfrage für dieses Feld blieb unvollständig.",
                "The metadata query for this field could not be completed.",
            )));
        }
    }
    Ok(Some(report))
}

#[cfg(not(unix))]
pub(super) fn inspect(
    _tool: &Path,
    _work: &Path,
    _source: &Path,
    _path: &Path,
    _cancel: &Cancel,
    _rename_keys: Option<&[&str]>,
) -> std::io::Result<Option<TagInspection>> {
    Ok(None)
}

#[cfg(all(test, unix))]
#[test]
fn preview_tagx_liefert_metadaten_und_maskiert_pfade_des_schnappschusses() {
    let report: TagInspection = decode_report(
        br#"{
        "formatDisplayName":"FLAC", "isTruncated":false,
        "warnings":[{"message":"Could not read /private/inspection-1/input.flac"}],
        "sections":[{"title":"Test","fields":[{"key":"sampleRate","label":"Rate","value":"8000"}]}],
        "tables":[{"id":"tags","title":"Tags","columns":["Tag","Wert"],
                   "firstPage":{"hasMore":false,"rows":[["TITLE","Probe"],["ARTIST","Versuch"]]}}],
        "textPreviews":[], "embeddedItems":[]
    }"#,
        Path::new("/private/inspection-1"),
        Path::new("/private/inspection-1/input.flac"),
        Path::new("/source/Probe.flac"),
    )
    .unwrap();
    assert_eq!(report.field("title"), Some("Probe"));
    assert_eq!(report.field("ARTIST"), Some("Versuch"));
    assert_eq!(report.field("sampleRate"), Some("8000"));
    assert_eq!(report.field("album"), None);
    assert_eq!(report.warnings[0].message, "Could not read Probe.flac");
}

#[cfg(all(test, unix))]
#[test]
#[ignore = "benötigt den absoluten Pfad einer installierten CLI in DOPPELDECKER_TEST_TAGX"]
fn preview_tagx_laesst_keine_zeilen_zwischen_tabellenseiten_aus() {
    use std::fmt::Write;
    let tool = PathBuf::from(std::env::var_os("DOPPELDECKER_TEST_TAGX").unwrap());
    assert!(tool.is_absolute());
    let work = tempfile::tempdir().unwrap();
    // Länger als die erste Seite und zwei volle Folgeabfragen. Ein versetzter
    // Offset würde auch bei gleicher Gesamtzahl einen Titel doppelt anzeigen.
    let mut list = String::from("#EXTM3U\n");
    for index in 0..170 {
        writeln!(list, "#EXTINF:42,Title {index}\nDatei-{index}.flac").unwrap();
    }
    let input = work.path().join("input.m3u");
    std::fs::write(&input, list).unwrap();
    let report = inspect(
        &tool,
        work.path(),
        Path::new("Liste.m3u"),
        &input,
        &Cancel::new(),
        None,
    )
    .unwrap()
    .unwrap();
    let entries = report
        .tables
        .iter()
        .find(|table| table.id == "entries")
        .unwrap();
    assert!(!entries.first_page.has_more);
    assert_eq!(entries.first_page.rows.len(), 170);
    for (index, row) in entries.first_page.rows.iter().enumerate() {
        assert!(row.contains(&format!("Datei-{index}.flac")));
    }
}

#[cfg(all(test, unix))]
#[test]
#[ignore = "benötigt den absoluten Pfad einer installierten CLI in DOPPELDECKER_TEST_TAGX"]
fn preview_tagx_grosse_wav_liefert_titel_fuer_information_und_stapelnamen() {
    use std::{fs, io::Write, os::unix::fs::PermissionsExt};
    let tool = PathBuf::from(std::env::var_os("DOPPELDECKER_TEST_TAGX").unwrap());
    assert!(tool.is_absolute());
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().canonicalize().unwrap();
    let source = dir.join("Titel.wav");
    let samples = 64_u32 * 1024 * 1024;
    // PCM, mono, RIFF-INFO mit Titel. Der leere Nutzdatenbereich entsteht
    // ausschließlich durch set_len. Weder Test noch App puffern die Audiodaten.
    let mut wav = fs::File::create(&source).unwrap();
    wav.write_all(b"RIFF").unwrap();
    wav.write_all(&(samples + 70).to_le_bytes()).unwrap();
    wav.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x44\xac\0\0\x88\x58\x01\0\x02\0\x10\0")
        .unwrap();
    wav.write_all(b"LIST\x1a\0\0\0INFOINAM\x0e\0\0\0Bereichstest\0\0data")
        .unwrap();
    wav.write_all(&samples.to_le_bytes()).unwrap();
    assert_eq!(wav.metadata().unwrap().len(), 78);
    wav.set_len(u64::from(samples) + 78).unwrap();
    drop(wav);
    let cancel = Cancel::new();
    let work = tempfile::Builder::new()
        .permissions(fs::Permissions::from_mode(0o700))
        .tempdir_in(&dir)
        .unwrap();
    let input =
        doppeldecker_core::preview_file::stage_local(&dir, &source, work.path(), true, &cancel)
            .unwrap();
    for rename_keys in [None, Some(["TITLE"].as_slice())] {
        let report = inspect(&tool, work.path(), &source, &input, &cancel, rename_keys)
            .unwrap()
            .unwrap();
        assert_eq!(report.field("title"), Some("Bereichstest"));
        assert!(!serde_json::to_string(&report)
            .unwrap()
            .contains(&*dir.to_string_lossy()));
    }
    work.close().unwrap();
    assert!(!input.exists());
    assert_eq!(fs::metadata(source).unwrap().len(), u64::from(samples) + 78);
}

#[cfg(all(test, unix))]
#[test]
fn preview_tagx_laesst_spaete_feldwerte_und_fruehe_alternativen_verfuegbar() {
    use std::{fs, os::unix::fs::PermissionsExt};
    let temp = tempfile::tempdir().unwrap();
    let tool = temp.path().join("tagx-fixture");
    let source = temp.path().join("test.fixture");
    fs::write(&source, b"synthetisch").unwrap();
    fs::write(&tool, r#"#!/bin/sh
case "$*" in
  *"--table exiftool --filter ARTIST"*)
    printf '%s' '{"rows":[["Exif","Artist","Späte Angabe"]],"hasMore":false}' ;;
  *"--table tags --filter TITLE"*)
    printf '%s' '{"rows":[["TITLE","Später Titel"]],"hasMore":false}' ;;
  *)
    printf '%s' '{"formatDisplayName":"Test","isTruncated":false,"warnings":[],"sections":[],"tables":[{"id":"exiftool","title":"Exif","columns":[],"firstPage":{"rows":[["Exif","CreateDate","2026:12:30"]],"hasMore":true}},{"id":"tags","title":"Tags","columns":[],"firstPage":{"rows":[],"hasMore":true}}],"textPreviews":[],"embeddedItems":[]}' ;;
esac
"#).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let cancel = Cancel::new();
    let artist = inspect(
        &tool,
        temp.path(),
        &source,
        &source,
        &cancel,
        Some(&["ARTIST"]),
    )
    .unwrap()
    .unwrap();
    assert_eq!(artist.field("ARTIST"), Some("Späte Angabe"));
    assert_eq!(artist.field("CreateDate"), Some("2026:12:30"));
    let title = inspect(
        &tool,
        temp.path(),
        &source,
        &source,
        &cancel,
        Some(&["TITLE"]),
    )
    .unwrap()
    .unwrap();
    assert_eq!(title.field("TITLE"), Some("Später Titel"));
}
