//! WIC läuft ausschließlich in einem Windows-Job mit festem Speicherbudget.

use super::*;
use std::{
    ffi::OsString,
    fs::OpenOptions,
    io::Read,
    mem::{size_of, zeroed},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsHandle, AsRawHandle, FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::PathBuf,
    process::{Child, Command, Stdio},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, HANDLE},
    Storage::FileSystem::{
        GetFinalPathNameByHandleW, FILE_FLAG_OPEN_REPARSE_POINT, FILE_NAME_NORMALIZED,
        FILE_SHARE_READ,
    },
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            JOB_OBJECT_LIMIT_PROCESS_TIME,
        },
        Pipes::PeekNamedPipe,
        Threading::CREATE_NO_WINDOW,
    },
};

const MEMORY: usize = 1024 * 1024 * 1024;
const CPU_TIME: i64 = 10 * 10_000_000;
const JOB_FLAGS: u32 = JOB_OBJECT_LIMIT_ACTIVE_PROCESS
    | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
    | JOB_OBJECT_LIMIT_PROCESS_MEMORY
    | JOB_OBJECT_LIMIT_PROCESS_TIME;

pub(super) fn render_path(path: &Path, cancel: &Cancel) -> io::Result<PreviewContent> {
    let source = os_io::open_regular_read_nofollow(path)?;
    let Some(format) = file_format(&source)?.filter(|format| *format != Format::Pdf) else {
        return Ok(unsupported());
    };
    let output = bounded_child(&source, cancel);
    check_cancel(cancel)?;
    Ok(output
        .ok()
        .and_then(|output| decode_output(format, &output))
        .unwrap_or_else(unsupported))
}

fn bounded_child(file: &File, cancel: &Cancel) -> io::Result<Vec<u8>> {
    check_cancel(cancel)?;
    let deadline = Instant::now() + Duration::from_secs(12);
    let job = job()?;
    // Integrationstests starten ebenfalls die fertige App. Das Testprogramm
    // selbst hat keinen frühen Worker-Einstieg.
    #[cfg(test)]
    let executable = option_env!("CARGO_BIN_EXE_doppeldecker")
        .map(PathBuf::from)
        .ok_or(io::ErrorKind::NotFound)?;
    #[cfg(not(test))]
    let executable = std::env::current_exe()?;
    let mut command = Command::new(&executable);
    if let Some(directory) = executable.parent() {
        command.current_dir(directory);
    }
    command.arg(WORKER_FLAG).env_clear();
    if let Some(system) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system);
    }
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::from(file.try_clone()?))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // SAFETY: job und child halten die beiden neu geöffneten Win32-Handles.
    let result = if unsafe {
        AssignProcessToJobObject(
            job.as_raw_handle() as HANDLE,
            child.as_raw_handle() as HANDLE,
        )
    } == 0
    {
        Err(io::Error::last_os_error())
    } else {
        read_output(&mut child, deadline, cancel)
    };
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn job() -> io::Result<OwnedHandle> {
    // SAFETY: Nullargumente erzeugen einen unbenannten Job mit Standardrechten.
    let raw = unsafe { CreateJobObjectW(null(), null()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Das Handle stammt aus einem erfolgreichen Create.
    let job = unsafe { OwnedHandle::from_raw_handle(raw.cast()) };
    // SAFETY: Die Win32-Struktur enthält nur skalare Felder und Zähler.
    let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
    limits.BasicLimitInformation.LimitFlags = JOB_FLAGS;
    limits.BasicLimitInformation.ActiveProcessLimit = 1;
    limits.BasicLimitInformation.PerProcessUserTimeLimit = CPU_TIME;
    limits.ProcessMemoryLimit = MEMORY;
    // SAFETY: Struktur und Jobhandle leben während des API-Aufrufs.
    if unsafe {
        SetInformationJobObject(
            job.as_raw_handle() as HANDLE,
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(job)
}

fn wait_for_job() -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        // SAFETY: Die Ausgabe besteht vollständig aus Zählern und Flags.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { zeroed() };
        // SAFETY: Ein Nullhandle fragt den Job des eigenen Prozesses ab. Der
        // beschreibbare Puffer und seine Länge entsprechen der Informationsklasse.
        let ready = unsafe {
            QueryInformationJobObject(
                null_mut(),
                JobObjectExtendedLimitInformation,
                (&mut limits as *mut JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                null_mut(),
            )
        } != 0;
        if ready
            && limits.BasicLimitInformation.LimitFlags & JOB_FLAGS == JOB_FLAGS
            && limits.BasicLimitInformation.ActiveProcessLimit == 1
            && (1..=CPU_TIME).contains(&limits.BasicLimitInformation.PerProcessUserTimeLimit)
            && (1..=MEMORY).contains(&limits.ProcessMemoryLimit)
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(12));
    }
    Err(io::ErrorKind::PermissionDenied.into())
}

fn read_output(child: &mut Child, deadline: Instant, cancel: &Cancel) -> io::Result<Vec<u8>> {
    let mut pipe = child.stdout.take().ok_or(io::ErrorKind::BrokenPipe)?;
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    let mut eof = false;
    loop {
        check_cancel(cancel)?;
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mut available = 0;
        if !eof {
            // SAFETY: Der lebende ChildStdout enthält den Pipe-Handle und
            // PeekNamedPipe liest nur die verfügbare Länge.
            if unsafe {
                PeekNamedPipe(
                    pipe.as_raw_handle() as HANDLE,
                    null_mut(),
                    0,
                    null_mut(),
                    &mut available,
                    null_mut(),
                )
            } == 0
            {
                let error = io::Error::last_os_error();
                if error.raw_os_error() != Some(ERROR_BROKEN_PIPE as i32) {
                    return Err(error);
                }
                eof = true;
            }
        }
        if eof {
            if let Some(status) = child.try_wait()? {
                return if status.success() {
                    Ok(output)
                } else {
                    Err(io::ErrorKind::InvalidData.into())
                };
            }
        } else if available != 0 {
            let end = (available as usize).min(buffer.len());
            let count = pipe.read(&mut buffer[..end])?;
            if count == 0 {
                eof = true;
            } else if output.len() + count > OUTPUT_BYTES {
                return Err(io::ErrorKind::FileTooLarge.into());
            } else {
                output.extend_from_slice(&buffer[..count]);
                continue;
            }
        }
        std::thread::sleep(Duration::from_millis(12));
    }
}

pub(super) fn run_worker() -> io::Result<()> {
    // Ein gestarteter Worker prüft die Ressourcen selbst und wartet auf die
    // Zuweisung. Kein Codec verarbeitet vorher Eingabedaten.
    wait_for_job()?;
    let source = File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let format = file_format(&source)?
        .filter(|format| *format != Format::Pdf)
        .ok_or(io::ErrorKind::Unsupported)?;
    let path = source_path(&source)?;
    // WIC öffnet einen Stream aus dem Pfad. Das gehaltene Handle ohne Write-/
    // Delete-Sharing sperrt dabei Austausch und Schreibzugriff auf die Kopie.
    let held = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)?;
    if !os_io::file_handle_identity(&held)?.same_object(os_io::file_handle_identity(&source)?) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    if format == Format::Heif {
        heif::check_local_references(&held)?;
    }
    let png = raster(&path, format).ok_or(io::ErrorKind::InvalidData)?;
    write_output(format, vec![png], None)
}

fn source_path(file: &File) -> io::Result<PathBuf> {
    let mut buffer = vec![0_u16; 32_768];
    // SAFETY: Das gehaltene Quellhandle und der Puffer sind gültig. Der
    // Dateiname wird nicht als Parameter von der Kommandozeile angenommen.
    let count = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle() as HANDLE,
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            FILE_NAME_NORMALIZED,
        )
    } as usize;
    if count == 0 {
        return Err(io::Error::last_os_error());
    }
    if count >= buffer.len() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(PathBuf::from(OsString::from_wide(&buffer[..count])))
}

fn raster(path: &Path, format: Format) -> Option<Vec<u8>> {
    use ::windows::core::PCWSTR;
    use ::windows::Win32::{
        Foundation::GENERIC_READ,
        Graphics::Imaging::*,
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_MULTITHREADED,
        },
    };
    let container = match format {
        Format::Png => GUID_ContainerFormatPng,
        Format::Jpeg => GUID_ContainerFormatJpeg,
        Format::Gif => GUID_ContainerFormatGif,
        Format::Webp => GUID_ContainerFormatWebp,
        Format::Tiff => GUID_ContainerFormatTiff,
        Format::Heif => GUID_ContainerFormatHeif,
        Format::Pdf => return None,
    };
    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // SAFETY: Der Thread hat COM vor Erstellung der Wache initialisiert.
            unsafe { CoUninitialize() };
        }
    }
    // SAFETY: Initialisiert COM nur für den frischen Kindprozess-Thread.
    unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }
        .ok()
        .ok()?;
    let _com = Com;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // SAFETY: COM ist aktiv, die nullterminierte Pfadangabe stammt vom
    // gehaltenen Snapshot. Nur der konkrete Rastercodec erhält den Stream.
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream
            .InitializeFromFilename(PCWSTR(wide.as_ptr()), GENERIC_READ.0)
            .ok()?;
        let decoder = factory.CreateDecoder(&container, null()).ok()?;
        decoder
            .Initialize(&stream, WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let (mut width, mut height) = (0, 0);
        frame.GetSize(&mut width, &mut height).ok()?;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 64_000_000 {
            return None;
        }
        for side in [1400.0, 768.0] {
            let factor = (side / f64::from(width.max(height))).min(1.0);
            let w = (f64::from(width) * factor).round().max(1.0) as u32;
            let h = (f64::from(height) * factor).round().max(1.0) as u32;
            let scaler = factory.CreateBitmapScaler().ok()?;
            scaler
                .Initialize(&frame, w, h, WICBitmapInterpolationModeFant)
                .ok()?;
            let converter = factory.CreateFormatConverter().ok()?;
            converter
                .Initialize(
                    &scaler,
                    &GUID_WICPixelFormat32bppRGBA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .ok()?;
            let mut pixels = vec![0; (w * h * 4) as usize];
            converter.CopyPixels(null(), w * 4, &mut pixels).ok()?;
            let png = encode_png(&pixels, w, h)?;
            if png.len() <= PAGE_BYTES {
                return Some(png);
            }
        }
    }
    None
}

fn encode_png(pixels: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut png = Vec::new();
    let mut encoder = png::Encoder::new(&mut png, w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(pixels).ok()?;
    writer.finish().ok()?;
    Some(png)
}
