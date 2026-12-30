//! Isolierte Rasterung. Der Unix-Kindprozess sieht nur den geerbten Quelldeskriptor
//! und Systemressourcen für Decoder und Fonts. Die App empfängt begrenzte PNGs.

use doppeldecker_core::preview::{self, PreviewContent};
use doppeldecker_core::{i18n::tr, os_io, Cancel};
use std::fs::File;
use std::io::{self, Write};
use std::path::Path;

#[path = "preview_platform_heif.rs"]
mod heif;

const MAX_PDF_BYTES: usize = 6 * 1024 * 1024;
#[cfg(any(unix, target_os = "windows"))]
const PAGE_LIMIT: usize = 6;
#[cfg(any(unix, target_os = "windows"))]
const PAGE_BYTES: usize = 3 * 1024 * 1024;
const WORKER_FLAG: &str = "--dd-private-preview";
#[cfg(any(unix, target_os = "windows"))]
const OUTPUT_BYTES: usize = MAX_PDF_BYTES + 9 + PAGE_LIMIT * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Png,
    Jpeg,
    Gif,
    Webp,
    Tiff,
    Heif,
    Pdf,
}

fn file_format(file: &File) -> io::Result<Option<Format>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Ok(None);
    }
    let mut header = [0; preview::RENDERED_HEADER_LIMIT];
    let mut count = 0;
    while count < header.len() {
        let read = match os_io::read_at(file, &mut header[count..], count as u64) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        if read == 0 {
            break;
        }
        count += read;
    }
    let header = &header[..count];
    Ok(match header {
        [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, ..] => Some(Format::Png),
        [0xff, 0xd8, 0xff, ..] => Some(Format::Jpeg),
        _ if header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a") => Some(Format::Gif),
        [b'R', b'I', b'F', b'F', a, b, c, d, b'W', b'E', b'B', b'P', ..]
            if u64::from(u32::from_le_bytes([*a, *b, *c, *d])) + 8 == metadata.len() =>
        {
            Some(Format::Webp)
        }
        _ if [b"II*\0", b"MM\0*", b"II+\0", b"MM\0+"]
            .iter()
            .any(|signature| header.starts_with(*signature)) =>
        {
            Some(Format::Tiff)
        }
        _ if preview::heif_brand(header) => Some(Format::Heif),
        _ if header.starts_with(b"%PDF-1.") || header.starts_with(b"%PDF-2.") => Some(Format::Pdf),
        _ => None,
    })
}

fn unsupported() -> PreviewContent {
    preview::unsupported(tr(
        "Die Datei konnte innerhalb der Vorschaugrenzen mit den verfügbaren Systemdecodern nicht gerastert werden.",
        "The file could not be rasterized within the preview limits with the available system decoders.",
    ))
}

fn check_cancel(cancel: &Cancel) -> io::Result<()> {
    if cancel.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

pub(super) fn render_path(path: &Path, cancel: &Cancel) -> io::Result<PreviewContent> {
    check_cancel(cancel)?;
    #[cfg(unix)]
    return render_file(&os_io::open_regular_read_nofollow(path)?, cancel);
    #[cfg(windows)]
    return windows::render_path(path, cancel);
    #[cfg(not(any(unix, windows)))]
    Ok(unsupported())
}

#[cfg(unix)]
pub(super) fn render_file(file: &File, cancel: &Cancel) -> io::Result<PreviewContent> {
    use super::super::preview_process::bounded_preview_output;
    use std::{
        process::Command,
        time::{Duration, Instant},
    };

    check_cancel(cancel)?;
    let Some(format) = file_format(file)? else {
        return Ok(unsupported());
    };
    let mut command = Command::new(std::env::current_exe()?);
    command.arg(WORKER_FLAG).env_clear().env("LC_ALL", "C");
    let output = bounded_preview_output(
        &mut command,
        file.try_clone()?.into(),
        OUTPUT_BYTES,
        Instant::now() + Duration::from_secs(12),
        cancel,
    );
    check_cancel(cancel)?;
    Ok(output
        .ok()
        .and_then(|output| decode_output(format, &output))
        .unwrap_or_else(unsupported))
}

fn decode_output(format: Format, output: &[u8]) -> Option<PreviewContent> {
    let (&tag, rest) = output.split_first()?;
    let pdf = format == Format::Pdf;
    if tag != u8::from(pdf) {
        return None;
    }
    let total = u64::from_le_bytes(rest.get(..8)?.try_into().ok()?);
    let mut rest = rest.get(8..)?;
    let mut pages = Vec::new();
    let mut bytes = 0;
    while !rest.is_empty() {
        if pages.len() >= PAGE_LIMIT {
            return None;
        }
        let size = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
        bytes += size;
        if !(1..=PAGE_BYTES).contains(&size) || bytes > MAX_PDF_BYTES {
            return None;
        }
        let (png, remaining) = rest.get(4..)?.split_at_checked(size)?;
        rest = remaining;
        if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let content = preview::classify_preview_bytes(png);
        let PreviewContent::Image {
            data_url,
            width,
            height,
        } = content
        else {
            return None;
        };
        if width.max(height) > 1400 {
            return None;
        }
        if !pdf {
            return (rest.is_empty() && total == 0).then_some(PreviewContent::Image {
                data_url,
                width,
                height,
            });
        }
        pages.push(data_url);
    }
    if pages.is_empty() || (total != 0 && total < pages.len() as u64) {
        return None;
    }
    Some(PreviewContent::Pdf {
        pages,
        total_pages: usize::try_from(total).ok().filter(|total| *total != 0),
    })
}

fn write_output(format: Format, pages: Vec<Vec<u8>>, total: Option<usize>) -> io::Result<()> {
    let mut output = io::stdout().lock();
    output.write_all(&[u8::from(format == Format::Pdf)])?;
    output.write_all(&(total.unwrap_or_default() as u64).to_le_bytes())?;
    let mut bytes = 0;
    for png in pages.into_iter().take(PAGE_LIMIT) {
        bytes += png.len();
        if !(1..=PAGE_BYTES).contains(&png.len()) || bytes > MAX_PDF_BYTES {
            break;
        }
        output.write_all(&(png.len() as u32).to_le_bytes())?;
        output.write_all(&png)?;
    }
    output.flush()
}

/// Der frühe App-Einstieg aktiviert weder Tauri noch ein Fenster. Das Flag
/// öffnet keine Benutzerauswahl und kennt keinen frei anzugebenden Ausgabeweg.
pub(crate) fn run_worker() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|flag| flag != WORKER_FLAG) {
        return false;
    }
    #[cfg(unix)]
    let result = if args.next().is_none() {
        run_unix_worker()
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    };
    #[cfg(windows)]
    let result = if args.next().is_none() {
        windows::run_worker()
    } else {
        Err(io::ErrorKind::InvalidInput.into())
    };
    #[cfg(not(any(unix, windows)))]
    let result = Err::<(), io::Error>(io::ErrorKind::Unsupported.into());
    if result.is_err() {
        std::process::exit(2);
    }
    true
}

#[cfg(unix)]
fn run_unix_worker() -> io::Result<()> {
    use std::os::fd::AsFd;

    let file = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    // Erst Ressourcen und Umgebung begrenzen. Auch kopfbasierte Codec-Abfragen
    // bleiben anschließend im isolierten Kind statt im App-Prozess.
    unix_limits()?;
    let Some(format) = file_format(&file)? else {
        return Err(io::ErrorKind::Unsupported.into());
    };
    platform::sandbox(&file, format)?;
    if format == Format::Heif {
        heif::check_local_references(&file)?;
    }
    let (pages, total) = if format == Format::Pdf {
        platform::pdf(&file)
    } else {
        (platform::raster(&file, format).into_iter().collect(), None)
    };
    write_output(format, pages, total)
}

#[cfg(unix)]
fn unix_limits() -> io::Result<()> {
    for (resource, maximum) in [
        #[cfg(target_os = "linux")]
        (libc::RLIMIT_AS, 1024 * 1024 * 1024),
        #[cfg(target_os = "linux")]
        (libc::RLIMIT_DATA, 1024 * 1024 * 1024),
        (libc::RLIMIT_CPU, 10),
        (libc::RLIMIT_CORE, 0),
        (libc::RLIMIT_FSIZE, 0),
    ] {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: Der eingegebene Ressourcentyp ist fest. Der Puffer lebt und
        // ist für die Ausgabe des Systemaufrufs beschreibbar.
        if unsafe { libc::getrlimit(resource, &mut limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
        limit.rlim_max = limit.rlim_max.min(maximum);
        limit.rlim_cur = limit.rlim_cur.min(limit.rlim_max);
        // SAFETY: Der eigene Prozess senkt nur seine Ressourcengrenzen. Der
        // Wert ist initialisiert und lebt während des Systemaufrufs.
        if unsafe { libc::setrlimit(resource, &limit) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::{ffi::c_void, os::fd::AsRawFd, ptr::NonNull};

    unsafe extern "C" {
        fn dd_preview_sandbox(heif: libc::c_int) -> libc::c_int;
        fn dd_preview_fd_raster(
            fd: libc::c_int,
            length: libc::off_t,
            output: *mut u8,
            capacity: usize,
        ) -> usize;
        fn dd_preview_fd_pdf_open(fd: libc::c_int, length: libc::off_t) -> *mut c_void;
        fn dd_preview_fd_pdf_page(
            pdf: *mut c_void,
            index: usize,
            total: *mut usize,
            output: *mut u8,
            capacity: usize,
        ) -> usize;
        fn dd_preview_fd_pdf_close(pdf: *mut c_void);
    }

    pub(super) fn sandbox(_: &File, format: Format) -> io::Result<()> {
        // SAFETY: Der Kindprozess hat noch keinen Decoder geöffnet. Die
        // statische Systemrichtlinie sperrt weitere Dateizugriffe.
        if unsafe { dd_preview_sandbox(libc::c_int::from(format == Format::Heif)) } == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    pub(super) fn raster(file: &File, _: Format) -> Option<Vec<u8>> {
        let length = libc::off_t::try_from(file.metadata().ok()?.len()).ok()?;
        let mut output = vec![0; PAGE_BYTES];
        // SAFETY: file bleibt offen. Der native Adapter liest positioniert und
        // gibt maximal die Größe des gültigen Ausgabepuffers zurück.
        let length = unsafe {
            dd_preview_fd_raster(file.as_raw_fd(), length, output.as_mut_ptr(), output.len())
        };
        output.truncate(length);
        (!output.is_empty()).then_some(output)
    }

    pub(super) fn pdf(file: &File) -> (Vec<Vec<u8>>, Option<usize>) {
        struct Pdf(NonNull<c_void>);
        impl Drop for Pdf {
            fn drop(&mut self) {
                // SAFETY: Der Adapter hat die Dokumentreferenz einmal erzeugt.
                unsafe { dd_preview_fd_pdf_close(self.0.as_ptr()) };
            }
        }
        let Ok(length) = file
            .metadata()
            .and_then(|metadata| libc::off_t::try_from(metadata.len()).map_err(io::Error::other))
        else {
            return (Vec::new(), None);
        };
        // SAFETY: Der geerbte Deskriptor bleibt bis nach Drop des PDF gültig.
        let Some(document) =
            NonNull::new(unsafe { dd_preview_fd_pdf_open(file.as_raw_fd(), length) }).map(Pdf)
        else {
            return (Vec::new(), None);
        };
        let mut pages = Vec::new();
        let mut total = 0;
        let mut bytes = 0;
        for index in 1..=PAGE_LIMIT {
            let mut output = vec![0; PAGE_BYTES];
            // SAFETY: Der Dokumentbeleg lebt. Beide Ausgabeparameter sind
            // gültig und die native Seite schreibt nur bis zur Kapazität.
            let length = unsafe {
                dd_preview_fd_pdf_page(
                    document.0.as_ptr(),
                    index,
                    &mut total,
                    output.as_mut_ptr(),
                    output.len(),
                )
            };
            bytes += length;
            if length == 0 || bytes > MAX_PDF_BYTES {
                break;
            }
            output.truncate(length);
            pages.push(output);
            if index >= total {
                break;
            }
        }
        (pages, (total != 0).then_some(total))
    }
}

#[cfg(target_os = "linux")]
#[path = "preview_platform_linux.rs"]
mod platform;

#[cfg(target_os = "windows")]
#[path = "preview_platform_windows.rs"]
mod windows;
