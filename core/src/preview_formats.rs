//! Signaturprüfung für passive Darstellung. Die Dateiendung legt keinen MIME-Typ fest.

#[path = "preview_media.rs"]
mod stream;
pub use stream::stream_mime;

const MAX_ANIMATION_PIXELS: u64 = 96_000_000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RenderedFormat {
    Pdf,
    Heif,
}

impl RenderedFormat {
    pub fn detect(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"%PDF-") {
            Some(Self::Pdf)
        } else if heif_brand(bytes) {
            Some(Self::Heif)
        } else {
            None
        }
    }
}

pub const RENDERED_HEADER_LIMIT: usize = 4096;

/// Beschränkt die Identifikation auf die erste vollständige ftyp-Box.
pub fn rendered_header_size(header: &[u8]) -> Option<usize> {
    if header.get(4..8)? != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(header.get(..4)?.try_into().ok()?) as usize;
    ((16..=RENDERED_HEADER_LIMIT).contains(&size) && size.is_multiple_of(4)).then_some(size)
}

pub fn heif_brand(header: &[u8]) -> bool {
    let Some(size) = rendered_header_size(header).filter(|size| *size <= header.len()) else {
        return false;
    };
    header[8..12]
        .chunks_exact(4)
        .chain(header[16..size].chunks_exact(4))
        .any(|brand| {
            matches!(
                brand,
                b"heic"
                    | b"heix"
                    | b"hevc"
                    | b"hevx"
                    | b"heim"
                    | b"heis"
                    | b"hevm"
                    | b"hevs"
                    | b"mif1"
                    | b"msf1"
                    | b"avif"
                    | b"avis"
            )
        })
}

pub(super) fn raster(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    if matches!(bytes.get(..6), Some(b"GIF87a" | b"GIF89a")) {
        let (width, height) = gif_dimensions(bytes)?;
        return Some(("image/gif", width, height));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        let (width, height) = webp_dimensions(bytes)?;
        return Some(("image/webp", width, height));
    }
    None
}

fn le16(bytes: &[u8], start: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(
        bytes.get(start..start + 2)?.try_into().ok()?,
    )))
}

fn le24(bytes: &[u8], start: usize) -> Option<u32> {
    let [a, b, c] = bytes.get(start..start + 3)?.try_into().ok()?;
    Some(u32::from_le_bytes([a, b, c, 0]))
}

fn gif_color_table(packed: u8) -> usize {
    if packed & 0x80 == 0 {
        0
    } else {
        3 * (2_usize << (packed & 7))
    }
}

fn gif_sub_blocks(bytes: &[u8], mut offset: usize) -> Option<usize> {
    loop {
        let length = usize::from(*bytes.get(offset)?);
        offset += length + 1;
        if length == 0 {
            return Some(offset);
        }
    }
}

fn gif_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let width = le16(bytes, 6)?;
    let height = le16(bytes, 8)?;
    let canvas = u64::from(width) * u64::from(height);
    if canvas == 0 || canvas > super::IMAGE_MAX_PIXELS {
        return None;
    }
    let mut offset = 13 + gif_color_table(*bytes.get(10)?);
    let mut frames = 0;
    loop {
        match *bytes.get(offset)? {
            0x3b => return (frames != 0 && offset + 1 == bytes.len()).then_some((width, height)),
            0x21 => offset = gif_sub_blocks(bytes, offset + 2)?,
            0x2c => {
                let left = le16(bytes, offset + 1)?;
                let top = le16(bytes, offset + 3)?;
                let frame_width = le16(bytes, offset + 5)?;
                let frame_height = le16(bytes, offset + 7)?;
                frames += 1;
                // Decoder können für jedes Animationsbild die ganze Leinwand halten.
                if frames > 256
                    || canvas * frames > MAX_ANIMATION_PIXELS
                    || frame_width == 0
                    || frame_height == 0
                    || left + frame_width > width
                    || top + frame_height > height
                {
                    return None;
                }
                let table = gif_color_table(*bytes.get(offset + 9)?);
                offset = gif_sub_blocks(bytes, offset + 11 + table)?;
            }
            _ => return None,
        }
    }
}

fn webp_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let riff_size = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
    if riff_size.checked_add(8)? != bytes.len() {
        return None;
    }
    let mut offset = 12;
    let mut canvas = None;
    let mut image = None;
    while offset < bytes.len() {
        let kind = bytes.get(offset..offset + 4)?;
        let length =
            u32::from_le_bytes(bytes.get(offset + 4..offset + 8)?.try_into().ok()?) as usize;
        let start = offset + 8;
        let end = start.checked_add(length)?;
        offset = end.checked_add(length % 2)?;
        let chunk = bytes.get(start..end)?;
        match kind {
            b"VP8X" if start == 20 && length == 10 && chunk[0] & 2 == 0 => {
                canvas = Some((1 + le24(chunk, 4)?, 1 + le24(chunk, 7)?));
            }
            b"VP8L" if chunk.first() == Some(&0x2f) && image.is_none() => {
                let bits = u32::from_le_bytes(chunk.get(1..5)?.try_into().ok()?);
                image = Some((1 + (bits & 0x3fff), 1 + ((bits >> 14) & 0x3fff)));
            }
            b"VP8 " if chunk.get(3..6) == Some(b"\x9d\x01\x2a") && image.is_none() => {
                image = Some((le16(chunk, 6)? & 0x3fff, le16(chunk, 8)? & 0x3fff));
            }
            b"ANIM" | b"ANMF" | b"VP8X" | b"VP8L" | b"VP8 " => return None,
            _ => {}
        }
    }
    if offset != bytes.len() || canvas.is_some_and(|size| Some(size) != image) {
        return None;
    }
    image
}

fn iso_brand(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.get(4..8)? != b"ftyp" {
        return None;
    }
    let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    (16..=bytes.len()).contains(&size).then(|| &bytes[8..12])
}

// Lokale MP4-/MOV-Spuren müssen ausschließlich aus dem gebundenen Inhalt
// lesen. QuickTime-Referenzfilme und externe url-/urn-/Alias-Referenzen
// könnten sonst einen zweiten Lesezugriff aus dem Mediendecoder auslösen.
fn local_media_tracks(bytes: &[u8]) -> Option<()> {
    let movie = unique_box(bytes, b"moov")?;
    let mut tracks = 0;
    scan_boxes(movie, |kind, payload| {
        if forbidden_iso_reference(kind) {
            return None;
        }
        if kind != b"trak" {
            return Some(());
        }
        tracks += 1;
        let media = unique_box(payload, b"mdia")?;
        let info = unique_box(media, b"minf")?;
        let data = unique_box(info, b"dinf")?;
        let references = unique_box(data, b"dref")?;
        if references.get(..4)? != [0; 4] {
            return None;
        }
        let count = u32::from_be_bytes(references.get(4..8)?.try_into().ok()?);
        let mut seen = 0;
        scan_boxes(references.get(8..)?, |kind, entry| {
            seen += 1;
            // Die Ein-Bit-Markierung mit leerer Nutzlast bezeichnet
            // ausschließlich die Daten in dieser Datei.
            local_iso_reference(kind, entry).then_some(())
        })?;
        (count != 0 && count == seen).then_some(())
    })?;
    (tracks != 0).then_some(())
}

fn unique_box<'a>(bytes: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    let mut result = None;
    scan_boxes(bytes, |kind, payload| {
        if kind == wanted && result.replace(payload).is_some() {
            return None;
        }
        Some(())
    })?;
    result
}

fn scan_boxes<'a>(
    mut bytes: &'a [u8],
    mut visit: impl FnMut(&[u8; 4], &'a [u8]) -> Option<()>,
) -> Option<()> {
    while !bytes.is_empty() {
        let size = u32::from_be_bytes(bytes.get(..4)?.try_into().ok()?);
        let kind = bytes.get(4..8)?.try_into().ok()?;
        let (header, end) = match size {
            0 => (8, bytes.len()),
            1 => (
                16,
                usize::try_from(u64::from_be_bytes(bytes.get(8..16)?.try_into().ok()?)).ok()?,
            ),
            ordinary => (8, ordinary as usize),
        };
        let payload = bytes.get(header..end)?;
        visit(kind, payload)?;
        bytes = bytes.get(end..)?;
    }
    Some(())
}

fn iso_media_type(brand: &[u8]) -> Option<&'static str> {
    match brand {
        b"M4A " | b"M4B " | b"F4A " => Some("audio/mp4"),
        b"qt  " => Some("video/quicktime"),
        b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"avc1"
        | b"dash" | b"M4V " | b"MSNV" => Some("video/mp4"),
        _ => None,
    }
}

fn local_iso_reference(kind: &[u8; 4], entry: &[u8]) -> bool {
    matches!(kind, b"url " | b"alis") && entry == [0, 0, 0, 1]
}

fn forbidden_iso_reference(kind: &[u8; 4]) -> bool {
    matches!(
        kind,
        b"rmra" | b"rmda" | b"rdrf" | b"cmov" | b"dcom" | b"cmvd"
    )
}

fn id3_offset(bytes: &[u8]) -> Option<u64> {
    let size = bytes.get(6..10)?.iter().try_fold(0_u64, |size, &byte| {
        (byte < 128).then_some((size << 7) + u64::from(byte))
    })?;
    let footer = u64::from(bytes[3] == 4 && bytes[5] & 0x10 != 0) * 10;
    Some(10 + size + footer)
}

fn mpeg_audio_header(bytes: &[u8]) -> bool {
    matches!(bytes, [0xff, version_layer, rates, _, ..]
        if version_layer & 0xe6 == 0xe2
            && version_layer & 0x18 != 0x08
            && !matches!(rates >> 4, 0 | 15)
            && rates & 0x0c != 0x0c)
}

fn ogg_media_type(bytes: &[u8]) -> Option<&'static str> {
    if !matches!(bytes.get(..6), Some(b"OggS\0\x02" | b"OggS\0\x06")) {
        return None;
    }
    let segments = usize::from(*bytes.get(26)?);
    if segments == 0 {
        return None;
    }
    let first_segment = usize::from(*bytes.get(27)?);
    let payload = bytes.get(27 + segments..)?;
    // Die Signatur darf weder in eine Folge-Page noch in ein zweites Paket
    // reichen. Der erste Lacing-Wert umfasst alle hier benötigten Kennungen.
    let payload = &payload[..first_segment.min(payload.len())];
    if payload.starts_with(b"OpusHead")
        || payload.starts_with(b"\x01vorbis")
        || (payload.starts_with(b"\x7fFLAC\x01\x00") && payload.get(9..13) == Some(b"fLaC"))
    {
        Some("audio/ogg")
    } else if payload.starts_with(b"\x80theora") {
        Some("video/ogg")
    } else {
        None
    }
}

pub(super) fn media(bytes: &[u8]) -> Option<&'static str> {
    if let Some(brand) = iso_brand(bytes) {
        local_media_tracks(bytes)?;
        return iso_media_type(brand);
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return Some("audio/wav");
    }
    if bytes.starts_with(b"fLaC") && bytes.get(4).is_some_and(|byte| byte & 0x7f == 0) {
        return Some("audio/flac");
    }
    if let Some(mime) = ogg_media_type(bytes) {
        return Some(mime);
    }
    if bytes.starts_with(b"\x1a\x45\xdf\xa3")
        && bytes
            .get(..bytes.len().min(128))?
            .windows(7)
            .any(|part| part == b"\x42\x82\x84webm")
    {
        return Some("video/webm");
    }
    let audio = if bytes.starts_with(b"ID3") {
        bytes.get(usize::try_from(id3_offset(bytes)?).ok()?..)?
    } else {
        bytes
    };
    mpeg_audio_header(audio).then_some("audio/mpeg")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rastervorschau_erkennt_gif_und_webp_nur_mit_passender_struktur() {
        let gif =
            b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x01D\0;";
        assert_eq!(raster(gif), Some(("image/gif", 1, 1)));
        assert_eq!(raster(&gif[..gif.len() - 1]), None);
        let mut wrong_frame = gif.to_vec();
        wrong_frame[24] = 2;
        assert_eq!(raster(&wrong_frame), None);
        let webp = b"RIFF\x12\0\0\0WEBPVP8L\x05\0\0\0/\0\0\0\0\0";
        assert_eq!(raster(webp), Some(("image/webp", 1, 1)));
        assert_eq!(raster(&webp[..webp.len() - 1]), None);
        assert!(
            RenderedFormat::detect(b"%PDF-1.7").is_some_and(|format| format == RenderedFormat::Pdf)
        );
        assert!(RenderedFormat::detect(b"\0\0\0\x10ftypheic\0\0\0\0")
            .is_some_and(|format| format == RenderedFormat::Heif));
    }

    #[test]
    fn audiovorschau_erkennt_wav_flac_und_mp3_statt_dateiendungen() {
        assert_eq!(media(b"RIFF\x24\0\0\0WAVEfmt "), Some("audio/wav"));
        assert_eq!(media(b"fLaC\0"), Some("audio/flac"));
        assert_eq!(media(&[0xff, 0xfb, 0x90, 0x40]), Some("audio/mpeg"));
        assert_eq!(media(b"ID3\x04\0\0\0\0\0\0<html>"), None);
        assert_eq!(media(b"#EXTM3U\nhttps://example.invalid/video.mp4"), None);
    }

    #[test]
    fn videovorschau_verweigert_iso_dateien_mit_externen_datenreferenzen() {
        fn encapsulate(kind: &[u8; 4], bytes: &[u8]) -> Vec<u8> {
            let mut output = ((8 + bytes.len()) as u32).to_be_bytes().to_vec();
            output.extend(kind);
            output.extend(bytes);
            output
        }
        let file = |entry: &[u8]| {
            let mut dref = b"\0\0\0\0\0\0\0\x01".to_vec();
            dref.extend(encapsulate(b"url ", entry));
            let mut payload = encapsulate(b"dref", &dref);
            for kind in [b"dinf", b"minf", b"mdia", b"trak", b"moov"] {
                payload = encapsulate(kind, &payload);
            }
            let mut result = encapsulate(b"ftyp", b"isom\0\0\0\0");
            result.extend(payload);
            result
        };
        assert_eq!(media(&file(b"\0\0\0\x01")), Some("video/mp4"));
        assert_eq!(
            media(&file(b"\0\0\0\0https://example.invalid/video.mp4\0")),
            None
        );
        assert_eq!(media(&file(b"\0\0\0\x01ignored")), None);
        let mut malformed = file(b"\0\0\0\x01");
        malformed.pop();
        assert_eq!(media(&malformed), None);
    }
}

#[test]
fn heif_erkennt_kompatible_kennung_jenseits_des_ersten_blocks() {
    let mut box_bytes = vec![0; 512];
    box_bytes[..4].copy_from_slice(&512_u32.to_be_bytes());
    box_bytes[4..12].copy_from_slice(b"ftyp    ");
    box_bytes[508..512].copy_from_slice(b"hevs");
    assert_eq!(rendered_header_size(&box_bytes[..384]), Some(512));
    assert!(!heif_brand(&box_bytes[..384]));
    assert!(matches!(
        RenderedFormat::detect(&box_bytes),
        Some(RenderedFormat::Heif)
    ));
    box_bytes[508..512].copy_from_slice(b"mime");
    assert!(!heif_brand(&box_bytes));
}
