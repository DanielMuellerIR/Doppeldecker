//! Medienerkennung auf einer bereits vom Aufrufer gebundenen Datei.

use std::io;

use super::{
    forbidden_iso_reference, id3_offset, iso_media_type, local_iso_reference, mpeg_audio_header,
    ogg_media_type,
};

const HEAD_BYTES: usize = 384;
const WINDOW_BYTES: usize = 4096;
const MAX_READS: usize = 32;
const MAX_HEADERS: usize = 1024;

type Check<T> = io::Result<Option<T>>;

/// Erkennt eine Medienart anhand kleiner Bereiche derselben, unveränderten Datei.
///
/// `read` liefert exakt die gewünschte Länge. Lese- und Längenfehler bleiben
/// Fehler. Ungeeignete Inhalte, externe ISO-Datenreferenzen, beschädigte
/// Struktur und ein ausgeschöpftes Prüfkontingent ergeben `Ok(None)`.
/// Die Prüfung liest höchstens 32 Bereiche mit je höchstens 4 KiB. Der
/// ISO-Container wird an berechneten Boxgrenzen geprüft, weshalb große Nutzlasten
/// und lange Sampletabellen zwischen den gesuchten Headern ausgelassen werden.
pub fn stream_mime(
    size: u64,
    read: impl FnMut(u64, usize) -> io::Result<Vec<u8>>,
) -> io::Result<Option<&'static str>> {
    if size < 4 {
        return Ok(None);
    }
    let mut probe = Probe {
        size,
        read,
        windows: Vec::new(),
        headers: 0,
    };
    let length = size.min(HEAD_BYTES as u64) as usize;
    let Some(head) = probe.bytes(0, length, length, size)? else {
        return Ok(None);
    };
    if head.get(8..12) == Some(b"WAVE") {
        return Ok(wave_header(head, size).then_some("audio/wav"));
    }
    if head.starts_with(b"fLaC") {
        return Ok((head.get(4).is_some_and(|byte| byte & 0x7f == 0)
            && head.get(5..8) == Some(&[0, 0, 34])
            && size >= 42)
            .then_some("audio/flac"));
    }
    if head.starts_with(b"OggS") {
        return Ok(ogg_media_type(head));
    }
    if head.starts_with(b"\x1a\x45\xdf\xa3") {
        let header = ebml_size(&head[4..]);
        return webm(&mut probe, header);
    }
    if head.starts_with(b"ID3") {
        let tag = head
            .get(3..10)
            .and_then(|header| <[u8; 7]>::try_from(header).ok());
        let next = id3_offset(head);
        return mp3_after_tag(&mut probe, tag, next);
    }
    if mpeg_audio_header(head) {
        return Ok(Some("audio/mpeg"));
    }
    if head.get(4..8).is_some_and(|kind| {
        matches!(
            kind,
            b"ftyp" | b"wide" | b"free" | b"skip" | b"mdat" | b"moov" | b"uuid"
        )
    }) {
        return iso_media(&mut probe);
    }
    Ok(None)
}

struct Window {
    offset: u64,
    bytes: Vec<u8>,
}

struct Probe<F> {
    size: u64,
    read: F,
    windows: Vec<Window>,
    headers: usize,
}

impl<F: FnMut(u64, usize) -> io::Result<Vec<u8>>> Probe<F> {
    fn bytes(&mut self, offset: u64, length: usize, preferred: usize, end: u64) -> Check<&[u8]> {
        let available = end.min(self.size).saturating_sub(offset);
        if length == 0 || length > WINDOW_BYTES || length as u64 > available {
            return Ok(None);
        }

        // Überlappende Header aus einem Fenster brauchen keinen neuen
        // Providerzugriff, auch wenn der Parser nach einem Kind zur Elternbox
        // zurückkehrt. Das Lese- und Speicherbudget ist für alle Fenster gemeinsam.
        if let Some((index, start)) = self.windows.iter().enumerate().find_map(|(index, window)| {
            let start = usize::try_from(offset.checked_sub(window.offset)?).ok()?;
            (start <= window.bytes.len().checked_sub(length)?).then_some((index, start))
        }) {
            return Ok(Some(&self.windows[index].bytes[start..start + length]));
        }
        if self.windows.len() == MAX_READS {
            return Ok(None);
        }
        // Eine kurze Vorauslesung darf Nachbarheader miteinbeziehen. Die
        // eigentliche Antwort oben bleibt an die geprüfte Elternbox gebunden.
        let count =
            (self.size - offset).min(length.max(preferred).min(WINDOW_BYTES) as u64) as usize;
        let bytes = (self.read)(offset, count)?;
        if bytes.len() < count {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        if bytes.len() > count {
            return Err(io::Error::from(io::ErrorKind::InvalidData));
        }
        self.windows.push(Window { offset, bytes });
        Ok(Some(&self.windows.last().unwrap().bytes[..length]))
    }

    fn atom(&mut self, offset: u64, end: u64, top_level: bool) -> Check<Atom> {
        if self.headers == MAX_HEADERS {
            return Ok(None);
        }
        self.headers += 1;
        let Some(header) = self.bytes(offset, 8, WINDOW_BYTES, end)? else {
            return Ok(None);
        };
        let size = u32::from_be_bytes(header[..4].try_into().unwrap());
        let kind: [u8; 4] = header[4..8].try_into().unwrap();
        let (size, width) = match size {
            // Eine bis Dateiende reichende Box ist in dieser Medienklasse
            // nur als letzte, undurchsichtige Nutzlast eindeutig.
            0 if top_level && &kind == b"mdat" => (end - offset, 8),
            0 => return Ok(None),
            1 => {
                let Some(extended) = self.bytes(offset + 8, 8, WINDOW_BYTES, end)? else {
                    return Ok(None);
                };
                (u64::from_be_bytes(extended.try_into().unwrap()), 16)
            }
            size => (u64::from(size), 8),
        };
        let width = width + if &kind == b"uuid" { 16 } else { 0 };
        let Some(box_end) = offset.checked_add(size) else {
            return Ok(None);
        };
        if size < width || box_end > end {
            return Ok(None);
        }
        Ok(Some(Atom {
            kind,
            payload: offset + width,
            end: box_end,
        }))
    }
}

fn mp3_after_tag<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    tag: Option<[u8; 7]>,
    offset: Option<u64>,
) -> Check<&'static str> {
    let (Some(tag), Some(offset)) = (tag, offset) else {
        return Ok(None);
    };
    let allowed_flags = match tag[0] {
        2 => 0xc0,
        3 => 0xe0,
        4 => 0xf0,
        _ => return Ok(None),
    };
    if tag[1] == 0xff || tag[2] & !allowed_flags != 0 {
        return Ok(None);
    }
    // Ein großes Cover im ID3-Tag verursacht keinen Download seiner Daten.
    // Bei ID3v2.4 mit Footer binden Rückmarke und wiederholter Header den
    // errechneten Sprung. Der Footer und das Frame passen in denselben Read.
    let footer = usize::from(tag[0] == 4 && tag[2] & 0x10 != 0) * 10;
    let length = footer + 4;
    let Some(tail) = probe.bytes(offset - footer as u64, length, length, probe.size)? else {
        return Ok(None);
    };
    if footer > 0 && (&tail[..3] != b"3DI" || tail[3..10] != tag) {
        return Ok(None);
    }
    Ok(mpeg_audio_header(&tail[footer..]).then_some("audio/mpeg"))
}

fn wave_header(head: &[u8], size: u64) -> bool {
    let riff_size = u64::from(u32::from_le_bytes(head[4..8].try_into().unwrap()));
    if head.starts_with(b"RIFF") {
        return riff_size >= 4 && riff_size + 8 <= size;
    }
    // RF64 erlaubt WAV oberhalb der 32-Bit-RIFF-Größe. Seine echte Größe
    // und die des Datenchunks stehen im obligatorischen ersten ds64-Chunk.
    if head.starts_with(b"RF64")
        && riff_size == u64::from(u32::MAX)
        && head.get(12..16) == Some(b"ds64")
        && head.len() >= 48
    {
        let table = u64::from(u32::from_le_bytes(head[16..20].try_into().unwrap()));
        let span = u64::from_le_bytes(head[20..28].try_into().unwrap());
        let data = u64::from_le_bytes(head[28..36].try_into().unwrap());
        return table >= 28 && table + 12 <= span && data <= span && span <= size - 8;
    }
    false
}

fn ebml_width(first: u8, maximum: usize) -> Option<usize> {
    let width = first.leading_zeros() as usize + 1;
    (width <= maximum).then_some(width)
}

fn ebml_size(bytes: &[u8]) -> Option<(u64, usize)> {
    let width = ebml_width(*bytes.first()?, 8)?;
    let first = bytes[0] & (0x7f >> (width - 1));
    let value = bytes
        .get(1..width)?
        .iter()
        .fold(u64::from(first), |value, &byte| {
            (value << 8) | u64::from(byte)
        });
    // Der EBML-Header besitzt stets eine bekannte, endliche Größe.
    (value != (1_u64 << (7 * width)) - 1).then_some((value, width))
}

fn webm<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    header: Option<(u64, usize)>,
) -> Check<&'static str> {
    let Some((length, width)) = header else {
        return Ok(None);
    };
    let start = 4 + width as u64;
    let end = start + length;
    if length > WINDOW_BYTES as u64 {
        return Ok(None);
    }
    let Some(bytes) = probe.bytes(start, length as usize, length as usize, end)? else {
        return Ok(None);
    };
    Ok(webm_doc_type(bytes).then_some("video/webm"))
}

fn webm_doc_type(mut bytes: &[u8]) -> bool {
    let mut found = false;
    while !bytes.is_empty() {
        let Some(width) = ebml_width(bytes[0], 4) else {
            return false;
        };
        let Some((length, size_width)) = bytes.get(width..).and_then(ebml_size) else {
            return false;
        };
        let Ok(length) = usize::try_from(length) else {
            return false;
        };
        let Some(payload) = bytes.get(width + size_width..) else {
            return false;
        };
        let Some(value) = payload.get(..length) else {
            return false;
        };
        if &bytes[..width] == b"\x42\x82" {
            if found || value != b"webm" {
                return false;
            }
            found = true;
        }
        bytes = &payload[length..];
    }
    found
}

#[derive(Clone, Copy)]
struct Atom {
    kind: [u8; 4],
    payload: u64,
    end: u64,
}

fn iso_media<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
) -> Check<&'static str> {
    let size = probe.size;
    let mut offset = 0;
    let mut mime = None;
    let mut checked_movie = false;
    let mut has_data = false;
    while offset < size {
        let Some(atom) = probe.atom(offset, size, true)? else {
            return Ok(None);
        };
        if forbidden_iso_reference(&atom.kind) {
            return Ok(None);
        }
        match &atom.kind {
            b"ftyp" => {
                let length = atom.end - atom.payload;
                if mime.is_some() || !(8..=4096).contains(&length) || !length.is_multiple_of(4) {
                    return Ok(None);
                }
                mime = probe
                    .bytes(atom.payload, 4, WINDOW_BYTES, atom.end)?
                    .and_then(iso_media_type);
                if mime.is_none() {
                    return Ok(None);
                }
            }
            b"moov" => {
                if checked_movie || verify_tracks(probe, atom)?.is_none() {
                    return Ok(None);
                }
                checked_movie = true;
            }
            b"mdat" => has_data |= atom.end > atom.payload,
            b"meta" | b"udta" => {
                if inspect_metadata(probe, atom)?.is_none() {
                    return Ok(None);
                }
            }
            b"moof" => {
                if verify_fragment(probe, atom)?.is_none() {
                    return Ok(None);
                }
            }
            // Index- und Paddingboxen tragen auf dieser Ebene keine
            // Datenreferenzen. Ihre Payload wird nicht durchsucht.
            b"wide" | b"free" | b"skip" | b"uuid" | b"mfra" | b"pdin" | b"sidx" | b"ssix"
            | b"styp" | b"emsg" | b"prft" | b"pnot" => {}
            _ => return Ok(None),
        }
        offset = atom.end;
    }
    // Ältere QuickTime-Dateien besitzen noch keine ftyp-Box. Hier gelten
    // dieselben Struktur- und Referenzprüfungen wie für modernes MOV.
    Ok((checked_movie && has_data).then_some(mime.unwrap_or("video/quicktime")))
}

fn for_children<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    parent: Atom,
    mut check: impl FnMut(&mut Probe<F>, Atom) -> Check<()>,
) -> Check<()> {
    let mut offset = parent.payload;
    while offset < parent.end {
        // QuickTime kann den udta-Inhalt durch ein einzelnes Nullwort
        // abschließen. Nur genau vier abschließende Nullbytes übergehen.
        if &parent.kind == b"udta" && parent.end - offset == 4 {
            return Ok(probe
                .bytes(offset, 4, 4, parent.end)?
                .filter(|word| *word == [0; 4])
                .map(|_| ()));
        }
        let Some(atom) = probe.atom(offset, parent.end, false)? else {
            return Ok(None);
        };
        if forbidden_iso_reference(&atom.kind)
            || &atom.kind == b"moov"
            || check(probe, atom)?.is_none()
        {
            return Ok(None);
        }
        offset = atom.end;
    }
    Ok(Some(()))
}

fn verify_fragment<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    fragment: Atom,
) -> Check<()> {
    // Trackfragmente verwenden die Datenreferenzen ihres bereits gebundenen
    // Filmtracks. Eine neue Filmspur oder ein dref im Fragment wäre mehrdeutig.
    for_children(probe, fragment, |probe, atom| match &atom.kind {
        b"traf" => for_children(probe, atom, |_, part| {
            Ok(matches!(
                &part.kind,
                b"tfhd"
                    | b"tfdt"
                    | b"trun"
                    | b"saiz"
                    | b"saio"
                    | b"senc"
                    | b"sbgp"
                    | b"sgpd"
                    | b"subs"
                    | b"sdtp"
                    | b"padb"
                    | b"trik"
                    | b"sstd"
                    | b"free"
                    | b"skip"
                    | b"uuid"
            )
            .then_some(()))
        }),
        b"mfhd" | b"prft" | b"free" | b"skip" | b"uuid" => Ok(Some(())),
        _ => Ok(None),
    })
}

fn verify_tracks<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    movie: Atom,
) -> Check<()> {
    let mut tracks = 0;
    let all_local = for_children(probe, movie, |probe, track| match &track.kind {
        b"trak" => {
            tracks += 1;
            let Some(references) =
                nested_atom(probe, track, &[*b"mdia", *b"minf", *b"dinf", *b"dref"])?
            else {
                return Ok(None);
            };
            verify_references(probe, references)
        }
        b"meta" | b"udta" => inspect_metadata(probe, track),
        b"dref" | b"dinf" => Ok(None),
        _ => Ok(Some(())),
    })?;
    Ok(all_local.filter(|()| tracks > 0))
}

fn nested_atom<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    mut parent: Atom,
    path: &[[u8; 4]],
) -> Check<Atom> {
    for expected in path {
        let mut found = None;
        let valid = for_children(probe, parent, |probe, atom| {
            if atom.kind == *expected {
                return Ok(found.replace(atom).is_none().then_some(()));
            }
            match &atom.kind {
                b"meta" | b"udta" if &parent.kind == b"trak" => inspect_metadata(probe, atom),
                b"meta" | b"udta" | b"dref" | b"dinf" => Ok(None),
                _ => Ok(Some(())),
            }
        })?;
        let (Some(()), Some(atom)) = (valid, found) else {
            return Ok(None);
        };
        parent = atom;
    }
    Ok(Some(parent))
}

fn verify_references<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    mut references: Atom,
) -> Check<()> {
    let Some(header) = probe.bytes(references.payload, 8, WINDOW_BYTES, references.end)? else {
        return Ok(None);
    };
    if header[..4] != [0; 4] {
        return Ok(None);
    }
    let expected = u32::from_be_bytes(header[4..8].try_into().unwrap());
    references.payload += 8;
    let mut count = 0;
    let checked = for_children(probe, references, |probe, entry| {
        if entry.end - entry.payload != 4 {
            return Ok(None);
        }
        count += 1;
        Ok(probe
            .bytes(entry.payload, 4, WINDOW_BYTES, entry.end)?
            .filter(|payload| local_iso_reference(&entry.kind, payload))
            .map(|_| ()))
    })?;
    Ok(checked.filter(|()| count > 0 && count == expected))
}

fn inspect_metadata<F: FnMut(u64, usize) -> io::Result<Vec<u8>>>(
    probe: &mut Probe<F>,
    mut metadata: Atom,
) -> Check<()> {
    if &metadata.kind == b"udta" {
        return for_children(probe, metadata, |probe, child| match &child.kind {
            b"meta" => inspect_metadata(probe, child),
            b"udta" | b"dinf" | b"dref" => Ok(None),
            _ => Ok(Some(())),
        });
    }
    // ISO-meta ist eine FullBox mit Versions-/Flagfeld vor den Kindern.
    // QuickTime-meta beginnt mit der ersten Kinderbox.
    let Some(header) = probe.bytes(metadata.payload, 4, WINDOW_BYTES, metadata.end)? else {
        return Ok(None);
    };
    if header == [0; 4] {
        metadata.payload += 4;
    }
    let mut found_data_info = false;
    for_children(probe, metadata, |probe, atom| match &atom.kind {
        b"dinf" if !found_data_info => {
            found_data_info = true;
            let Some(references) = nested_atom(probe, atom, &[*b"dref"])? else {
                return Ok(None);
            };
            verify_references(probe, references)
        }
        b"dinf" | b"dref" | b"meta" | b"udta" => Ok(None),
        _ => Ok(Some(())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom_header(kind: &[u8; 4], bytes: u64) -> Vec<u8> {
        let mut header = u32::try_from(bytes).unwrap_or(1).to_be_bytes().to_vec();
        header.extend(kind);
        if bytes > u64::from(u32::MAX) {
            header.extend(bytes.to_be_bytes());
        }
        header
    }

    fn boxed(kind: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut bytes = atom_header(kind, 8 + payload.len() as u64);
        bytes.extend(payload);
        bytes
    }

    fn track(entries: &[Vec<u8>], declared: u32) -> Vec<u8> {
        let mut payload = vec![0; 4];
        payload.extend(declared.to_be_bytes());
        payload.extend(entries.iter().flatten());
        for kind in [b"dref", b"dinf", b"minf", b"mdia", b"trak"] {
            payload = boxed(kind, &payload);
        }
        payload
    }

    fn local_track() -> Vec<u8> {
        track(&[boxed(b"url ", &[0, 0, 0, 1])], 1)
    }

    fn ftyp(brand: &[u8; 4]) -> Vec<u8> {
        let mut payload = brand.to_vec();
        payload.extend([0; 4]);
        boxed(b"ftyp", &payload)
    }

    #[test]
    fn quicktime_akzeptiert_nur_ein_abschliessendes_nullwort_in_udta() {
        for (ending, expected) in [
            ([0, 0, 0, 0], Some("video/quicktime")),
            ([0, 0, 0, 1], None),
        ] {
            let mut tags = boxed(b"name", b"Film");
            tags.extend(ending);
            let mut movie = local_track();
            movie.extend(boxed(b"udta", &tags));
            let mut file = ftyp(b"qt  ");
            file.extend(boxed(b"moov", &movie));
            file.extend(boxed(b"mdat", &[0; 8]));
            assert_eq!(stream_from(&file).unwrap(), expected);
        }
    }

    fn iso_file(movie: &[u8]) -> Vec<u8> {
        let mut file = ftyp(b"isom");
        file.extend(boxed(b"moov", movie));
        file.extend(boxed(b"mdat", &[0; 8]));
        file
    }

    fn stream_from(bytes: &[u8]) -> Check<&'static str> {
        stream_mime(bytes.len() as u64, |offset, count| {
            let start = usize::try_from(offset).unwrap();
            Ok(bytes[start..start + count].to_vec())
        })
    }

    // Die Testdatei besteht aus belegten Headern und virtuellen Nullbereichen.
    // Das prüft Offsets oberhalb 4 GiB ohne große Testdatei oder Speicherbelegung.
    fn sparse_probe(
        size: u64,
        segments: &[(u64, Vec<u8>)],
    ) -> (Option<&'static str>, Vec<(u64, usize)>) {
        let mut reads = Vec::new();
        let mime = stream_mime(size, |offset, count| {
            assert!(offset + count as u64 <= size);
            reads.push((offset, count));
            let mut result = vec![0; count];
            for (position, bytes) in segments {
                let start = offset.max(*position);
                let end = (offset + count as u64).min(position + bytes.len() as u64);
                if start < end {
                    result[(start - offset) as usize..(end - offset) as usize].copy_from_slice(
                        &bytes[(start - position) as usize..(end - position) as usize],
                    );
                }
            }
            Ok(result)
        })
        .unwrap();
        (mime, reads)
    }

    #[test]
    fn stream_mime_findet_mp4_und_mov_hinter_mehr_als_vier_gib_mit_zwei_reads() {
        let media_size = (6_u64 << 30) + 32;
        for (brand, expected) in [(b"M4V ", "video/mp4"), (b"qt  ", "video/quicktime")] {
            let mut head = ftyp(brand);
            let movie_start = head.len() as u64 + media_size;
            head.extend(atom_header(b"mdat", media_size));
            let movie = boxed(b"moov", &local_track());
            let expected_reads = vec![(0, HEAD_BYTES), (movie_start, movie.len())];
            let (mime, reads) = sparse_probe(
                movie_start + movie.len() as u64,
                &[(0, head), (movie_start, movie)],
            );
            assert_eq!(mime, Some(expected));
            assert_eq!(reads, expected_reads);
        }
    }

    #[test]
    fn stream_mime_erkennt_aelteres_quicktime_ohne_dateitypbox() {
        let bytes = [
            boxed(b"wide", &[]),
            boxed(b"mdat", &[0; 8]),
            boxed(b"moov", &local_track()),
        ]
        .concat();
        assert_eq!(stream_from(&bytes).unwrap(), Some("video/quicktime"));
        let unknown_file_type = [ftyp(b"test"), bytes].concat();
        assert_eq!(stream_from(&unknown_file_type).unwrap(), None);
    }

    #[test]
    fn stream_mime_laesst_grosse_sampletabellen_aus() {
        let mut references = vec![0; 4];
        references.extend(1_u32.to_be_bytes());
        references.extend(boxed(b"url ", &[0, 0, 0, 1]));
        let data_info = boxed(b"dinf", &boxed(b"dref", &references));
        let table = boxed(b"stbl", &vec![0; 2 * 1024 * 1024]);
        let mut media = table.clone();
        media.extend(data_info);
        for kind in [b"minf", b"mdia", b"trak"] {
            media = boxed(kind, &media);
        }
        let bytes = iso_file(&media);
        let mut reads = Vec::new();
        let mime = stream_mime(bytes.len() as u64, |offset, count| {
            reads.push((offset, count));
            Ok(bytes[offset as usize..offset as usize + count].to_vec())
        })
        .unwrap();
        assert_eq!(mime, Some("video/mp4"));
        assert_eq!(reads.len(), 2);
        assert!(reads.iter().map(|(_, size)| size).sum::<usize>() < 1024);
        assert!(reads
            .iter()
            .skip(1)
            .all(|(offset, _)| *offset >= table.len() as u64));
    }

    #[test]
    fn stream_mime_verweigert_alle_externen_und_unklaren_iso_referenzen() {
        assert_eq!(
            stream_from(&iso_file(&local_track())).unwrap(),
            Some("video/mp4")
        );
        for entry in [
            boxed(b"url ", b"\0\0\0\0relative.mov\0"),
            boxed(b"url ", b"\0\0\0\x01extra"),
            boxed(b"alis", b"\0\0\0\0"),
            boxed(b"urn ", b"\0\0\0\0"),
        ] {
            let mut movie = local_track();
            movie.extend(track(&[boxed(b"url ", &[0, 0, 0, 1]), entry], 2));
            assert_eq!(stream_from(&iso_file(&movie)).unwrap(), None);
        }
        let malformed = [
            track(&[], 1),
            track(&[boxed(b"url ", &[0, 0, 0, 1])], 2),
            boxed(b"trak", &[]),
            [local_track(), boxed(b"rmra", &[])].concat(),
            [local_track(), boxed(b"cmov", &[])].concat(),
        ];
        for movie in malformed {
            assert_eq!(stream_from(&iso_file(&movie)).unwrap(), None);
        }

        let mut malformed = iso_file(&local_track());
        malformed.extend(boxed(b"moov", &local_track()));
        assert_eq!(stream_from(&malformed).unwrap(), None);
        let mut bad_atom = ftyp(b"isom");
        bad_atom.extend(atom_header(b"mdat", u64::MAX));
        assert_eq!(
            stream_mime(bad_atom.len() as u64, |offset, count| {
                Ok(bad_atom[offset as usize..offset as usize + count].to_vec())
            })
            .unwrap(),
            None
        );
    }

    #[test]
    fn stream_mime_verweigert_datenreferenzen_in_iso_fragmenten() {
        let mut bytes = iso_file(&local_track());
        let ordinary_fragment = boxed(b"moof", &boxed(b"traf", &boxed(b"trun", &[0; 8])));
        bytes.extend(ordinary_fragment);
        assert_eq!(stream_from(&bytes).unwrap(), Some("video/mp4"));
        let references = boxed(b"dref", b"\0\0\0\0\0\0\0\x01");
        bytes.extend(boxed(b"moof", &boxed(b"traf", &references)));
        assert_eq!(stream_from(&bytes).unwrap(), None);
    }

    #[test]
    fn stream_mime_gibt_io_fehler_und_kurze_reads_weiter() {
        let error = stream_mime(4096, |_, _| {
            Err(io::Error::other("Lesefehler vom Provider"))
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "Lesefehler vom Provider");
        let mut reads = 0;
        let error = stream_mime(4096, |offset, count| {
            reads += 1;
            if offset > 0 {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            let mut bytes = ftyp(b"isom");
            bytes.extend(atom_header(b"mdat", 1024));
            bytes.resize(count, 0);
            Ok(bytes)
        })
        .unwrap_err();
        assert_eq!(reads, 2);
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(
            stream_mime(384, |_, length| Ok(vec![0; length - 1]))
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof,
        );
        assert_eq!(
            stream_mime(384, |_, length| Ok(vec![0; length + 1]))
                .unwrap_err()
                .kind(),
            io::ErrorKind::InvalidData,
        );
    }

    #[test]
    fn stream_mime_begrenzt_anzahl_und_groesse_der_fernreads() {
        let mut header = ftyp(b"isom");
        let padding = 1024 * 1024;
        let prefix = header.len() as u64;
        header.extend(atom_header(b"free", padding));
        let mut segments = vec![(0, header)];
        for index in 1..40 {
            segments.push((prefix + padding * index, atom_header(b"free", padding)));
        }
        let (mime, reads) = sparse_probe(prefix + padding * 40, &segments);
        assert_eq!(mime, None);
        assert_eq!(reads.len(), MAX_READS);
        assert!(reads.iter().all(|&(_, count)| count <= WINDOW_BYTES));

        // Viele kleine Header innerhalb weniger Fenster sind unabhängig vom
        // Providerbudget begrenzt.
        let mut boxes = ftyp(b"isom");
        for _ in 0..MAX_HEADERS {
            boxes.extend(boxed(b"free", &[]));
        }
        boxes.extend(boxed(b"moov", &local_track()));
        boxes.extend(boxed(b"mdat", &[0]));
        assert_eq!(stream_from(&boxes).unwrap(), None);
    }

    #[test]
    fn stream_mime_erkennt_audio_mit_kleinen_praefixen_und_grossen_id3_tags() {
        let wav = b"RIFF\x0c\0\0\0WAVE\0\0\0\0\0\0\0\0";
        assert_eq!(stream_from(wav).unwrap(), Some("audio/wav"));
        assert_eq!(stream_from(&wav[..18]).unwrap(), None);
        let mut rf64 = b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0".to_vec();
        let rf64_size = 5_u64 << 30;
        rf64.extend((rf64_size - 8).to_le_bytes());
        rf64.extend((rf64_size - 88).to_le_bytes());
        rf64.extend([0; 12]);
        let (mime, reads) = sparse_probe(rf64_size, &[(0, rf64)]);
        assert_eq!(mime, Some("audio/wav"));
        assert_eq!(reads, [(0, HEAD_BYTES)]);

        let mut flac = b"fLaC\0\0\0\x22".to_vec();
        flac.extend([0; 34]);
        assert_eq!(stream_from(&flac).unwrap(), Some("audio/flac"));
        assert_eq!(stream_from(&flac[..41]).unwrap(), None);

        let mut ogg = b"OggS\0\x02".to_vec();
        ogg.extend([0; 20]);
        ogg.extend_from_slice(b"\x01\x08OpusHead");
        assert_eq!(stream_from(&ogg).unwrap(), Some("audio/ogg"));
        ogg[27] = 0;
        assert_eq!(stream_from(&ogg).unwrap(), None);
        ogg.truncate(27);
        ogg.extend_from_slice(b"\x0d\x7fFLAC\x01\x00\0\x01fLaC");
        assert_eq!(stream_from(&ogg).unwrap(), Some("audio/ogg"));

        let frame = vec![0xff, 0xfb, 0x90, 0x40];
        assert_eq!(stream_from(&frame).unwrap(), Some("audio/mpeg"));
        let tag_size = 32 * 1024 * 1024;
        let offset = tag_size + 10;
        let (mime, reads) = sparse_probe(
            offset + 65536,
            &[(0, b"ID3\x04\0\0\x10\0\0\0".to_vec()), (offset, frame)],
        );
        assert_eq!(mime, Some("audio/mpeg"));
        assert_eq!(reads, [(0, HEAD_BYTES), (offset, 4)]);
    }

    #[test]
    fn stream_mime_prueft_id3_header_und_footer_vor_dem_mpeg_frame() {
        let header = b"ID3\x04\0\x10\0\0\0\x01";
        let footer = b"3DI\x04\0\x10\0\0\0\x01";
        let mut bytes = header.to_vec();
        bytes.extend([0]);
        bytes.extend(footer);
        bytes.extend([0xff, 0xfb, 0x90, 0x40]);
        assert_eq!(stream_from(&bytes).unwrap(), Some("audio/mpeg"));
        bytes[11] = b'4';
        assert_eq!(stream_from(&bytes).unwrap(), None);
        let (mime, reads) = sparse_probe(20_u64 << 30, &[(0, b"ID3\xff\0\0\x1f\0\0\0".to_vec())]);
        assert_eq!(mime, None);
        assert_eq!(reads, [(0, HEAD_BYTES)]);
    }

    #[test]
    fn stream_mime_prueft_ebml_elemente_statt_nach_webm_text_zu_suchen() {
        let valid = b"\x1a\x45\xdf\xa3\x87\x42\x82\x84webm";
        assert_eq!(stream_from(valid).unwrap(), Some("video/webm"));
        assert_eq!(
            stream_from(b"\x1a\x45\xdf\xa3\x89\xec\x87\x42\x82\x84webm").unwrap(),
            None,
        );
        assert_eq!(
            stream_from(b"\x1a\x45\xdf\xa3\x8b\x42\x82\x88matroska").unwrap(),
            None,
        );
        assert_eq!(
            stream_from(b"\x1a\x45\xdf\xa3\xff\x42\x82\x84webm").unwrap(),
            None,
        );
        let mut wrapped = b"\x1a\x45\xdf\xa3\x41\xea\xec\x41\xe0".to_vec();
        wrapped.extend([0; 480]);
        wrapped.extend_from_slice(&valid[5..]);
        let (mime, reads) = sparse_probe(wrapped.len() as u64, &[(0, wrapped)]);
        assert_eq!(mime, Some("video/webm"));
        assert_eq!(reads, [(0, HEAD_BYTES), (6, 490)]);
    }

    #[test]
    fn stream_mime_startet_bei_fremden_dateien_keine_suche_nach_eingebetteten_medien() {
        // Die Daten nach der Anfangsprobe werden bei einem nicht erkannten
        // Dokument selbst dann nicht angefordert, wenn die Datei riesig ist.
        let (mime, reads) = sparse_probe(20_u64 << 30, &[(0, b"#EXTM3U\n".to_vec())]);
        assert_eq!(mime, None);
        assert_eq!(reads, [(0, HEAD_BYTES)]);
    }
}
