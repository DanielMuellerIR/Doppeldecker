//! Startet den echten frühen App-Einstieg als Decoder, ohne Fenster oder Nutzerdaten.
#![cfg(any(target_os = "macos", target_os = "linux", windows))]

#[cfg(windows)]
#[path = "../src/preview_platform_worker.rs"]
#[allow(dead_code)]
mod worker;

#[cfg(unix)]
#[path = "../src/preview_process.rs"]
#[allow(dead_code)]
mod preview_process;

use doppeldecker_core::Cancel;
use std::fs::File;
use std::io::{self, Write};
#[cfg(unix)]
use std::io::{Seek, SeekFrom};
#[cfg(unix)]
use std::process::{Command, Stdio};
#[cfg(unix)]
use std::time::{Duration, Instant};

#[cfg(unix)]
fn renderer(file: &File) -> io::Result<Vec<u8>> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_doppeldecker"));
    command
        .arg("--dd-private-preview")
        .env_clear()
        .env("LC_ALL", "C");
    preview_process::bounded_preview_output(
        &mut command,
        Stdio::from(file.try_clone()?),
        6 * 1024 * 1024 + 33,
        Instant::now() + Duration::from_secs(12),
        &Cancel::new(),
    )
}

#[cfg(unix)]
fn pages(output: &[u8], pdf: bool, total: u64) -> Vec<(u32, u32)> {
    let (header, bytes) = output.split_at(9);
    assert_eq!(header[0], u8::from(pdf));
    assert_eq!(u64::from_le_bytes(header[1..].try_into().unwrap()), total);
    let mut bytes = bytes;
    let mut pages = Vec::new();
    while !bytes.is_empty() {
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let (png, rest) = bytes[4..].split_at(size);
        assert!(size <= 3 * 1024 * 1024);
        assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"));
        pages.push((
            u32::from_be_bytes(png[16..20].try_into().unwrap()),
            u32::from_be_bytes(png[20..24].try_into().unwrap()),
        ));
        bytes = rest;
    }
    pages
}

fn write_tiff(file: &mut File) -> io::Result<()> {
    const W: u32 = 3600;
    const H: u32 = 2400;
    const TAGS: u16 = 10;
    const BITS: u32 = 8 + 2 + 12 * TAGS as u32 + 4;
    const START: u32 = BITS + 6;
    file.write_all(b"II*\0\x08\0\0\0")?;
    file.write_all(&TAGS.to_le_bytes())?;
    for (tag, kind, count, value) in [
        (256_u16, 4_u16, 1_u32, W), // Breite und Höhe
        (257, 4, 1, H),
        (258, 3, 3, BITS), // drei Kanäle zu je acht Bit
        (259, 3, 1, 1),    // unkomprimiert
        (262, 3, 1, 2),    // RGB
        (273, 4, 1, START),
        (277, 3, 1, 3),
        (278, 4, 1, H),
        (279, 4, 1, 3 * W * H),
        (284, 3, 1, 1),
    ] {
        file.write_all(&tag.to_le_bytes())?;
        file.write_all(&kind.to_le_bytes())?;
        file.write_all(&count.to_le_bytes())?;
        file.write_all(&value.to_le_bytes())?;
    }
    file.write_all(&[0, 0, 0, 0, 8, 0, 8, 0, 8, 0])?;
    let mut row = vec![0; (3 * W) as usize];
    for y in 0..H {
        for (x, pixel) in row.chunks_exact_mut(3).enumerate() {
            pixel.copy_from_slice(&[(x / 16) as u8, (y / 16) as u8, 105]);
        }
        file.write_all(&row)?;
    }
    Ok(())
}

#[cfg(unix)]
#[test]
fn large_tiff_uses_a_held_handle_and_delivers_a_small_raster() {
    let mut named = tempfile::NamedTempFile::new().unwrap();
    let input = named.as_file_mut();
    write_tiff(input).unwrap();
    assert!(input.metadata().unwrap().len() > 24 * 1024 * 1024);
    // Der native Decoder darf den geteilten Dateizeiger nicht verstellen.
    input.seek(SeekFrom::Start(123)).unwrap();
    let result = renderer(input).unwrap();
    assert_eq!(input.stream_position().unwrap(), 123);
    let images = pages(&result, false, 0);
    assert_eq!(images.len(), 1);
    let (w, h) = images[0];
    assert!((700..=1400).contains(&w));
    assert!(w.abs_diff(h * 3 / 2) <= 2);
}

#[cfg(unix)]
fn write_pdf(file: &mut File) -> io::Result<()> {
    writeln!(file, "%PDF-1.4")?;
    let mut offsets = Vec::new();
    for (index, object) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 720 480] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 480 720] >>",
    ]
    .into_iter()
    .enumerate()
    {
        offsets.push(file.stream_position()?);
        writeln!(file, "{} 0 obj\n{object}\nendobj", index + 1)?;
    }
    offsets.push(file.stream_position()?);
    let paint = b"0.1 0.6 0.1 rg 0 0 720 480 re f\n";
    let iterations = 256;
    let spaces = [b' '; 64 * 1024];
    writeln!(
        file,
        "5 0 obj\n<< /Length {} >>\nstream",
        paint.len() + spaces.len() * iterations
    )?;
    for _ in 0..iterations {
        file.write_all(&spaces)?;
    }
    file.write_all(paint)?;
    writeln!(file, "endstream\nendobj")?;
    let xref = file.stream_position()?;
    writeln!(file, "xref\n0 6\n0000000000 65535 f ")?;
    for offset in offsets {
        writeln!(file, "{offset:010} 00000 n ")?;
    }
    writeln!(
        file,
        "trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    )
}

#[cfg(unix)]
#[test]
fn large_pdf_uses_a_held_handle_and_publishes_only_two_rasters() {
    #[cfg(target_os = "linux")]
    if !std::path::Path::new("/usr/bin/pdftoppm").is_file()
        || !std::path::Path::new("/usr/bin/pdfinfo").is_file()
    {
        eprintln!("Poppler fehlt auf diesem Linux-Testsystem");
        return;
    }
    let mut named = tempfile::NamedTempFile::new().unwrap();
    let input = named.as_file_mut();
    write_pdf(input).unwrap();
    assert!(input.metadata().unwrap().len() > 16 * 1024 * 1024);
    input.seek(SeekFrom::Start(123)).unwrap();
    let result = renderer(input).unwrap();
    assert_eq!(input.stream_position().unwrap(), 123);
    let images = pages(&result, true, 2);
    assert_eq!(images.len(), 2);
    assert!(images[0].0 > images[0].1);
    assert!(images[1].0 < images[1].1);
}

#[cfg(unix)]
#[test]
fn worker_rejects_non_passive_inputs_and_reads_no_file_path_arguments() {
    let mut input = tempfile::tempfile().unwrap();
    input
        .write_all(b"<svg xmlns='http://www.w3.org/2000/svg'/>")
        .unwrap();
    assert_eq!(
        renderer(&input).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    let output = Command::new(env!("CARGO_BIN_EXE_doppeldecker"))
        .args(["--dd-private-preview", "fixture.pdf"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

#[cfg(windows)]
#[test]
fn ntfs_vorschau_liefert_bereiche_und_ein_verkleinertes_wic_bild() {
    use doppeldecker_core::preview::{PreviewContent, PreviewSource, StagedPreview};
    use doppeldecker_core::ProviderEndpoint;
    use std::io::Read;
    let temp = tempfile::tempdir().unwrap();
    let dir = doppeldecker_core::path::strip_windows_verbatim_prefix(
        &temp.path().canonicalize().unwrap(),
    );
    let path = dir.join("Großes Bild.tif");
    write_tiff(&mut File::create(&path).unwrap()).unwrap();
    let cancel = Cancel::new();
    let endpoint = ProviderEndpoint::local(&dir).unwrap();
    let source = PreviewSource::bind(&endpoint, &path, &cancel).unwrap();
    let work = doppeldecker_core::preview::private_work(&dir).unwrap();
    let ranges = source.ranges(&cancel).unwrap();
    let mut head = Vec::new();
    ranges.open(0, 4).unwrap().read_to_end(&mut head).unwrap();
    assert_eq!(head, b"II*\0");
    assert!(matches!(
        source.stage(work.path(), None, &cancel).unwrap(),
        StagedPreview::Confirm(_)
    ));
    let StagedPreview::Ready(input) = source
        .stage(work.path(), Some(source.size), &cancel)
        .unwrap()
    else {
        panic!("Kopie fehlt")
    };
    let result = worker::render_path(&input, &cancel).unwrap();
    let PreviewContent::Image { width, height, .. } = result else {
        panic!("kein WIC-Bild")
    };
    assert!((700..=1400).contains(&width));
    assert!(width.abs_diff(height * 3 / 2) <= 2);
    work.close().unwrap();
    assert!(!input.exists());
}
