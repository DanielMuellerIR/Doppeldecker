//! Linux-Renderer im kurzlebigen, ressourcenbegrenzten Vorschauworker.

use super::*;
use crate::preview_commands::preview_process::bounded_child_output;
use gtk::{
    gdk_pixbuf::{InterpType, PixbufLoader},
    prelude::*,
};
use std::{
    cell::Cell,
    ffi::CString,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    process::{Command, Stdio},
    rc::Rc,
    time::{Duration, Instant},
};

// Die Ausgabe lässt auch bei nicht komprimierbarem RGBA Platz für PNG-Overhead.
const FALLBACK_SIDE: i32 = 768;
const MAX_SIDE: i32 = 1400;
const PIXELS: i64 = 64_000_000;

fn scale(w: i32, h: i32, side: i32) -> (i32, i32) {
    let factor = (f64::from(side) / f64::from(w.max(h))).min(1.0);
    (
        (f64::from(w) * factor).round().max(1.0) as i32,
        (f64::from(h) * factor).round().max(1.0) as i32,
    )
}

pub(super) fn raster(file: &File, format: Format) -> Option<Vec<u8>> {
    let types: &[&str] = match format {
        Format::Png => &["png"],
        Format::Jpeg => &["jpeg"],
        Format::Gif => &["gif"],
        Format::Webp => &["webp"],
        Format::Tiff => &["tiff"],
        Format::Heif => &["heif/avif", "heif", "avif"],
        Format::Pdf => return None,
    };
    let loader = types
        .iter()
        .find_map(|name| PixbufLoader::with_type(name).ok())?;
    let dimensions = Rc::new(Cell::new(None));
    let checked = dimensions.clone();
    loader.connect_size_prepared(move |loader, w, h| {
        let safe = w > 0 && h > 0 && i64::from(w) * i64::from(h) <= PIXELS;
        checked.set(Some(safe));
        let (w, h) = if safe { scale(w, h, MAX_SIDE) } else { (1, 1) };
        loader.set_size(w, h);
    });
    let length = file.metadata().ok()?.len();
    let mut offset = 0;
    let mut block = [0; 65_536];
    while offset < length {
        let end = (length - offset).min(block.len() as u64) as usize;
        let count = match os_io::read_at(file, &mut block[..end], offset) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result.ok()?,
        };
        if count == 0 || loader.write(&block[..count]).is_err() || dimensions.get() == Some(false) {
            let _ = loader.close();
            return None;
        }
        offset += count as u64;
    }
    loader.close().ok()?;
    if dimensions.get() != Some(true) {
        return None;
    }
    let mut pixbuf = loader.pixbuf()?.apply_embedded_orientation()?;
    if pixbuf.width().max(pixbuf.height()) > MAX_SIDE {
        let (w, h) = scale(pixbuf.width(), pixbuf.height(), MAX_SIDE);
        pixbuf = pixbuf.scale_simple(w, h, InterpType::Bilinear)?;
    }
    let png = pixbuf.save_to_bufferv("png", &[]).ok()?;
    if png.len() <= PAGE_BYTES {
        return Some(png);
    }
    let (w, h) = scale(pixbuf.width(), pixbuf.height(), FALLBACK_SIDE);
    let png = pixbuf
        .scale_simple(w, h, InterpType::Bilinear)?
        .save_to_bufferv("png", &[])
        .ok()?;
    (png.len() <= PAGE_BYTES).then_some(png)
}

pub(super) fn pdf(file: &File) -> (Vec<Vec<u8>>, Option<usize>) {
    const INPUT_FD: &str = "/proc/self/fd/0";
    let deadline = Instant::now() + Duration::from_secs(8);
    // Poppler öffnet seinen automatisch geerbten Quelldeskriptor mit einem
    // unabhängigen Suchzeiger. Die erlaubte Datei stammt nicht aus dem PDF.
    let output = |command: &mut Command, limit| {
        let parent = std::process::id() as libc::pid_t;
        // SAFETY: Vor exec läuft ausschließlich eine Kombination
        // async-signal-sicherer Systemaufrufe ohne Benutzereingaben.
        unsafe {
            command.pre_exec(move || {
                // Stirbt der äußere Worker etwa durch sein CPU-Limit, darf
                // Poppler nicht als selbständiger Hintergrundprozess überleben.
                if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL, 0, 0, 0) != 0 {
                    return Err(io::Error::last_os_error());
                }
                if libc::getppid() != parent {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            });
        }
        bounded_child_output(command, Stdio::from(file.try_clone()?), limit, deadline)
    };
    let total = output(Command::new("/usr/bin/pdfinfo").arg(INPUT_FD), 16_384)
        .ok()
        .and_then(|bytes| {
            String::from_utf8_lossy(&bytes)
                .lines()
                .find_map(|line| line.strip_prefix("Pages:")?.trim().parse::<usize>().ok())
        });
    let mut pages = Vec::new();
    let mut bytes = 0;
    for index in 1..=total.unwrap_or(1).min(PAGE_LIMIT) {
        let index = index.to_string();
        let page = |side: &str| {
            output(
                Command::new("/usr/bin/pdftoppm").args([
                    "-f",
                    &index,
                    "-l",
                    &index,
                    "-scale-to",
                    side,
                    "-png",
                    "-singlefile",
                    INPUT_FD,
                ]),
                PAGE_BYTES,
            )
        };
        let png = match page("1280") {
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => page("768"),
            result => result,
        };
        let Ok(png) = png else {
            break;
        };
        bytes += png.len();
        if bytes > MAX_PDF_BYTES {
            break;
        }
        pages.push(png);
    }
    (pages, total)
}

const EXECUTE: u64 = 1 << 0;
const READ_FILE: u64 = 1 << 2;
const READ_DIR: u64 = 1 << 3;

fn syscall_ok(status: libc::c_long) -> io::Result<libc::c_long> {
    if status < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(status)
    }
}

pub(super) fn sandbox(file: &File, _: Format) -> io::Result<()> {
    // SAFETY: Unprivilegierter Modus ausschließlich im eigenen Worker. Der
    // feste Code wird nicht aus der Eingabe erzeugt.
    syscall_ok(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) }.into())?;
    filesystem_sandbox(file)?;
    deny_sockets()
}

fn filesystem_sandbox(file: &File) -> io::Result<()> {
    // SAFETY: Abfrage ohne Struktur, Flag 1 fragt ausschließlich die ABI ab.
    let abi = syscall_ok(unsafe { libc::syscall(libc::SYS_landlock_create_ruleset, 0, 0, 1) })?;
    // Vom ersten ABI erkannte Rechte, inklusive Schreiben, Anlegen und Löschen.
    // Neuere Kernel vermitteln zusätzlich Umhängen und direkte Trunkierung.
    let mut handled = (1_u64 << 13) - 1;
    if abi >= 2 {
        handled |= 1 << 13;
    }
    if abi >= 3 {
        handled |= 1 << 14;
    }
    // SAFETY: Die Version-1-Struktur besteht aus genau einem u64. Die Kernel-ABI
    // akzeptiert ihre Größe weiterhin und ignoriert keine gesetzten Rechte.
    let fd = syscall_ok(unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            &handled,
            size_of::<u64>(),
            0,
        )
    })? as RawFd;
    // SAFETY: Der erfolgreiche Systemaufruf hat den Deskriptor neu erzeugt.
    let ruleset = unsafe { OwnedFd::from_raw_fd(fd) };
    allow_fd(&ruleset, file.as_raw_fd(), READ_FILE)?;
    for path in ["/lib", "/lib64", "/usr/lib", "/usr/lib64"] {
        allow_path(&ruleset, path, READ_FILE | READ_DIR | EXECUTE)?;
    }
    for path in [
        "/etc/fonts",
        "/usr/share/fonts",
        "/usr/share/fontconfig",
        "/usr/local/share/fonts",
        "/usr/share/poppler",
        "/var/cache/fontconfig",
    ] {
        allow_path(&ruleset, path, READ_FILE | READ_DIR)?;
    }
    allow_path(&ruleset, "/etc/ld.so.cache", READ_FILE)?;
    for path in ["/usr/bin/pdfinfo", "/usr/bin/pdftoppm"] {
        allow_path(&ruleset, path, READ_FILE | EXECUTE)?;
    }
    // SAFETY: Der eigene Prozess unterwirft sich dauerhaft dem fertigen Regelwerk.
    syscall_ok(unsafe { libc::syscall(libc::SYS_landlock_restrict_self, ruleset.as_raw_fd(), 0) })?;
    Ok(())
}

fn allow_path(ruleset: &OwnedFd, path: &str, access: u64) -> io::Result<()> {
    let path = CString::new(Path::new(path).as_os_str().as_bytes())?;
    // SAFETY: Der feste Systempfad ist nullterminiert. O_PATH liest keine Daten.
    let raw = unsafe { libc::open(path.as_ptr(), libc::O_PATH | libc::O_CLOEXEC) };
    if raw < 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::NotFound {
            Ok(())
        } else {
            Err(error)
        };
    }
    // SAFETY: open hat raw neu erzeugt. Die Regel hält die Kernelreferenz.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    allow_fd(ruleset, fd.as_raw_fd(), access)
}

fn allow_fd(ruleset: &OwnedFd, fd: RawFd, allowed_access: u64) -> io::Result<()> {
    #[repr(C, packed)]
    struct PathRule {
        allowed_access: u64,
        parent_fd: libc::c_int,
    }
    let rule = PathRule {
        allowed_access,
        parent_fd: fd,
    };
    // SAFETY: Der gepackte Typ entspricht landlock_path_beneath_attr. Beide
    // Deskriptoren bleiben während des Systemaufrufs im Kind geöffnet.
    syscall_ok(unsafe {
        libc::syscall(
            libc::SYS_landlock_add_rule,
            ruleset.as_raw_fd(),
            1,
            &rule,
            0,
        )
    })?;
    Ok(())
}

fn deny_sockets() -> io::Result<()> {
    // BPF liest die Syscallnummer und verbietet das Öffnen neuer Netzwerk- und
    // Unix-Sockets. Der Filter gilt auch nach exec für die PDF-Helfer.
    let mut code = [
        libc::sock_filter {
            code: 0x20,
            jt: 0,
            jf: 0,
            k: 0,
        },
        libc::sock_filter {
            code: 0x15,
            jt: 0,
            jf: 1,
            k: libc::SYS_socket as u32,
        },
        libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: libc::SECCOMP_RET_ERRNO | libc::EPERM as u32,
        },
        libc::sock_filter {
            code: 0x06,
            jt: 0,
            jf: 0,
            k: libc::SECCOMP_RET_ALLOW,
        },
    ];
    let program = libc::sock_fprog {
        len: code.len() as u16,
        filter: code.as_mut_ptr(),
    };
    syscall_ok(
        // SAFETY: Programm und Anweisungen bleiben gültig, bis der Kernel den
        // statischen Filter geprüft und für diesen Worker übernommen hat.
        unsafe {
            libc::prctl(
                libc::PR_SET_SECCOMP,
                libc::SECCOMP_MODE_FILTER,
                &program,
                0,
                0,
            )
        }
        .into(),
    )?;
    Ok(())
}
