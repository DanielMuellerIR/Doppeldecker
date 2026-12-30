//! Gebundene Bereichsvorschau für Originaldateien und passive Darstellung kleiner Inhalte.

use std::io::{self, Read};
use std::path::Path;

use crate::i18n::tr;
use crate::{Cancel, ProviderEndpoint, SnapshotOptions};

#[path = "preview_formats.rs"]
mod formats;

pub use formats::{
    heif_brand, rendered_header_size, stream_mime, RenderedFormat, RENDERED_HEADER_LIMIT,
};

pub const PREVIEW_MAX_BYTES: u64 = 8 * 1024 * 1024;
const TEXT_MAX_BYTES: usize = 1024 * 1024;
const IMAGE_MAX_PIXELS: u64 = 24_000_000;

#[derive(Debug, serde::Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PreviewContent {
    Text {
        text: String,
    },
    Image {
        data_url: String,
        width: u32,
        height: u32,
    },
    Media {
        mime: &'static str,
        data: String,
    },
    /// Kurzlebige, widerrufbare Medienquelle für den Player des Fensters.
    Stream {
        id: String,
        url: String,
        mime: &'static str,
    },
    /// Vor einer zusätzlichen vollständigen Kopie wird die Größe angezeigt.
    Download {
        reason: String,
    },
    Pdf {
        pages: Vec<String>,
        total_pages: Option<usize>,
    },
    Unsupported {
        reason: String,
    },
}

#[derive(Debug, serde::Serialize)]
pub struct FilePreview {
    pub bytes: u64,
    pub content: PreviewContent,
    pub limitations: Vec<String>,
}

#[path = "preview_source.rs"]
mod source;
pub use source::{private_work, PreviewCopy, PreviewSource, StagedPreview};

/// Begrenzte, nach dem Snapshot-Readback verifizierte Eingabe für die Darstellung
/// und optionale Inspektion. Die Auswahl wird ausschließlich über den Provider
/// geöffnet. Aufrufer erhalten keinen frei verwendbaren Quellpfad.
pub struct PreviewInput {
    pub bytes: Vec<u8>,
    pub limitations: Vec<String>,
}

impl PreviewInput {
    pub fn finish(self, content: PreviewContent) -> FilePreview {
        FilePreview {
            bytes: self.bytes.len() as u64,
            content,
            limitations: self.limitations,
        }
    }
}

pub fn prepare_file_preview(
    endpoint: &ProviderEndpoint,
    source: &Path,
    cache: &Path,
    cancel: &Cancel,
) -> io::Result<FilePreview> {
    let input = read_preview_input(endpoint, source, cache, cancel, PREVIEW_MAX_BYTES)?;
    let content = classify_preview_bytes(&input.bytes);
    Ok(input.finish(content))
}

pub fn read_preview_input(
    endpoint: &ProviderEndpoint,
    source: &Path,
    cache: &Path,
    cancel: &Cancel,
    maximum_bytes: u64,
) -> io::Result<PreviewInput> {
    let normalized = crate::validate_file_operation_root(source)?;
    if normalized.as_os_str() != source.as_os_str()
        || source == endpoint.root()
        || !source.starts_with(endpoint.root())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Vorschaudatei muss innerhalb des gebundenen Pane-Roots liegen",
                "Preview file must lie inside the bound pane root",
            ),
        ));
    }
    let (vfs, _) = endpoint.interactive_file_read_context(&[source.to_path_buf()], cancel)?;
    let snapshot = crate::remote_snapshot::download_remote_snapshot_bounded(
        vfs.as_ref(),
        source,
        cache,
        cancel,
        SnapshotOptions::default(),
        maximum_bytes,
    )?;
    // Keine beliebige Frontend-Datei wird gelesen. Der Pfad stammt ausschließlich
    // aus dem gerade erzeugten privaten Snapshot; Hash und Längenlimit binden
    // auch die Übergabe vom Cache an den Betrachter.
    let mut bytes = Vec::new();
    crate::os_io::open_regular_read_nofollow(Path::new(&snapshot.path))?
        .take(maximum_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 != snapshot.bytes
        || blake3::hash(&bytes).to_hex().as_str() != snapshot.blake3
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            tr(
                "Vorschaumomentaufnahme wurde verändert",
                "Preview snapshot was modified",
            ),
        ));
    }
    if cancel.is_cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            tr("Vorschau wurde abgebrochen", "Preview was cancelled"),
        ));
    }
    Ok(PreviewInput {
        bytes,
        limitations: endpoint.interactive_file_read_limitations(),
    })
}

pub fn unsupported(reason: &str) -> PreviewContent {
    PreviewContent::Unsupported {
        reason: reason.into(),
    }
}

/// Klassifiziert ausschließlich bereits verifizierte Bytes für passive Darstellung.
pub fn classify_preview_bytes(bytes: &[u8]) -> PreviewContent {
    if bytes.len() as u64 > PREVIEW_MAX_BYTES {
        return unsupported(tr(
            "Der Inhalt überschreitet die Vorschaugrenze von 8 MiB.",
            "Content exceeds the 8 MiB preview limit.",
        ));
    }
    if let Some((mime, width, height)) = image_dimensions(bytes).or_else(|| formats::raster(bytes))
    {
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > IMAGE_MAX_PIXELS {
            return unsupported(tr(
                "Das Bild überschreitet die Vorschaugrenze von 24 Millionen Pixeln oder hat ungültige Abmessungen.",
                "Image exceeds the 24 million pixel preview limit or has invalid dimensions.",
            ));
        }
        return PreviewContent::Image {
            data_url: format!("data:{mime};base64,{}", base64(bytes)),
            width,
            height,
        };
    }
    if let Some(content) = media_preview(bytes) {
        return content;
    }
    if bytes.len() > TEXT_MAX_BYTES {
        return unsupported(tr(
            "Textvorschauen sind auf 1 MiB begrenzt. Für diese Datei wurde kein unterstütztes Bild-, Audio- oder Videoformat erkannt.",
            "Text previews are limited to 1 MiB. No supported image, audio, or video format was detected for this file.",
        ));
    }
    let bytes = bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes);
    match std::str::from_utf8(bytes) {
        Ok(text)
            if !text.chars().any(|character| {
                character.is_control() && !matches!(character, '\n' | '\r' | '\t')
            }) =>
        {
            PreviewContent::Text { text: text.into() }
        }
        _ => unsupported(tr(
            "Für dieses Dateiformat ist keine integrierte Vorschau verfügbar.",
            "No built-in preview is available for this file format.",
        )),
    }
}

fn media_preview(bytes: &[u8]) -> Option<PreviewContent> {
    let mime = formats::media(bytes)?;
    Some(PreviewContent::Media {
        mime,
        data: base64(bytes),
    })
}

// Nur Rasterformate werden dem Browserdecoder übergeben. Dateiendungen bestimmen
// keinen MIME-Typ; HTML und SVG bleiben ausschließlich inert dargestellter Text.
pub(crate) fn image_dimensions(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        if bytes.get(8..16) != Some(b"\0\0\0\rIHDR") {
            return None;
        }
        let width = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
        let height = u32::from_be_bytes(bytes.get(20..24)?.try_into().ok()?);
        // APNG kann trotz kleiner Leinwand viele Frames halten. Diese erste
        // Vorschau unterstützt deshalb ausschließlich statische PNG-Dateien.
        let mut offset = 8;
        let mut image_data = false;
        while offset < bytes.len() {
            let length =
                u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize;
            let kind = bytes.get(offset + 4..offset + 8)?;
            let next = offset.checked_add(length)?.checked_add(12)?;
            if next > bytes.len()
                || matches!(kind, b"acTL" | b"fcTL" | b"fdAT")
                || (offset != 8 && kind == b"IHDR")
            {
                return None;
            }
            image_data |= kind == b"IDAT";
            if kind == b"IEND" {
                return (length == 0 && next == bytes.len() && image_data).then_some((
                    "image/png",
                    width,
                    height,
                ));
            }
            offset = next;
        }
        return None;
    }
    if !bytes.starts_with(&[0xff, 0xd8]) {
        return None;
    }
    let mut offset = 2;
    while offset < bytes.len() {
        if *bytes.get(offset)? != 0xff {
            return None;
        }
        while *bytes.get(offset)? == 0xff {
            offset += 1;
        }
        let marker = *bytes.get(offset)?;
        offset += 1;
        if marker == 0xda || marker == 0xd9 {
            return None;
        }
        if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            continue;
        }
        let length = usize::from(u16::from_be_bytes(
            bytes.get(offset..offset + 2)?.try_into().ok()?,
        ));
        if length < 2 || offset.checked_add(length)? > bytes.len() {
            return None;
        }
        if matches!(marker, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
            if length < 8 {
                return None;
            }
            let height = u32::from(u16::from_be_bytes(
                bytes.get(offset + 3..offset + 5)?.try_into().ok()?,
            ));
            let width = u32::from(u16::from_be_bytes(
                bytes.get(offset + 5..offset + 7)?.try_into().ok()?,
            ));
            return Some(("image/jpeg", width, height));
        }
        offset += length;
    }
    None
}

pub fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let value = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        output.push(TABLE[((value >> 18) & 63) as usize] as char);
        output.push(TABLE[((value >> 12) & 63) as usize] as char);
        output.push(if chunk.len() > 1 {
            TABLE[((value >> 6) & 63) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            TABLE[(value & 63) as usize] as char
        } else {
            '='
        });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ProviderEndpoint;

    #[test]
    fn preview_text_bleibt_passiv_und_binaerdateien_werden_abgelehnt() {
        let text = "<svg onload='evil()'></svg>";
        assert!(
            matches!(classify_preview_bytes(text.as_bytes()), PreviewContent::Text { text: actual } if actual == text)
        );
        assert!(matches!(
            classify_preview_bytes(b"a\0b"),
            PreviewContent::Unsupported { .. }
        ));
        assert!(matches!(
            classify_preview_bytes(&[0xff, 0xfe]),
            PreviewContent::Unsupported { .. }
        ));
        assert!(matches!(
            classify_preview_bytes(&vec![b'a'; TEXT_MAX_BYTES + 1]),
            PreviewContent::Unsupported { .. }
        ));
        assert!(
            matches!(classify_preview_bytes(b""), PreviewContent::Text { text } if text.is_empty())
        );
    }

    #[test]
    fn klassifikation_begrenzt_bytes_vor_text_oder_base64() {
        let mut jpeg = vec![0; PREVIEW_MAX_BYTES as usize + 1];
        jpeg[..12].copy_from_slice(&[0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0, 50, 0, 100, 0]);
        assert!(
            matches!(classify_preview_bytes(&jpeg), PreviewContent::Unsupported { reason } if reason.contains("8 MiB"))
        );
    }

    #[test]
    fn preview_bilder_pruefen_signatur_dimensionen_und_pixelbudget() {
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(100_u32.to_be_bytes());
        png.extend(50_u32.to_be_bytes());
        png.extend([8, 2, 0, 0, 0, 0, 0, 0, 0]);
        png.extend(b"\0\0\0\0IDAT\0\0\0\0");
        png.extend(b"\0\0\0\0IEND\0\0\0\0");
        let mut animated = png.clone();
        animated.splice(33..33, *b"\0\0\0\0acTL\0\0\0\0");
        assert_eq!(image_dimensions(&animated), None);
        assert!(matches!(
            classify_preview_bytes(&png),
            PreviewContent::Image {
                width: 100,
                height: 50,
                ..
            }
        ));
        png[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(
            classify_preview_bytes(&png),
            PreviewContent::Unsupported { .. }
        ));
        let jpeg = [0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0, 50, 0, 100, 0];
        assert_eq!(image_dimensions(&jpeg), Some(("image/jpeg", 100, 50)));
        for end in 0..jpeg.len() {
            assert_eq!(image_dimensions(&jpeg[..end]), None);
        }
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
    }

    #[test]
    fn preview_liest_gebundene_datei_und_verweigert_grosse_dateien_vor_cacheanlage() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let source = std::fs::canonicalize(source).unwrap();
        let file = source.join("file.txt");
        std::fs::write(&file, b"hello").unwrap();
        let cache = temp.path().join("cache");
        let endpoint = ProviderEndpoint::local(&source).unwrap();
        let result = prepare_file_preview(&endpoint, &file, &cache, &Cancel::new()).unwrap();
        assert!(matches!(result.content, PreviewContent::Text { text } if text == "hello"));
        let large = source.join("large");
        let large_file = std::fs::File::create(&large).unwrap();
        large_file.set_len(PREVIEW_MAX_BYTES + 1).unwrap();
        let unused = temp.path().join("unused");
        assert!(prepare_file_preview(&endpoint, &large, &unused, &Cancel::new()).is_err());
        assert!(!unused.exists());
        let link = source.join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(prepare_file_preview(&endpoint, &link, &unused, &Cancel::new()).is_err());
        let outside = temp.path().join("outside");
        std::fs::write(&outside, b"private").unwrap();
        assert!(prepare_file_preview(&endpoint, &outside, &unused, &Cancel::new()).is_err());
    }
}
