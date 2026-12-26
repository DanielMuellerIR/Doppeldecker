//! Getrennte Wege für reine Typanfragen und lokale, sichtbare Listensymbole.
//! Nur das neu gerenderte PNG gelangt zur Oberfläche, nie die Originaldaten.
use crate::AppError;
use doppeldecker_core::i18n::tr;

fn valid_type(key: &str) -> bool {
    matches!(key, ":folder" | ":file")
        || (1..=24).contains(&key.len())
            && key.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'_')
            })
}

#[tauri::command]
pub(crate) async fn file_type_icons(
    app: tauri::AppHandle,
    keys: Vec<String>,
) -> Result<Vec<String>, AppError> {
    if keys.len() > 12 || !keys.iter().all(|key| valid_type(key)) {
        return Err(AppError::new(
            "invalid_input",
            tr("Ungültige Dateitypen", "Invalid file types"),
        ));
    }
    // GTK und AppKit bleiben auf dem Hauptthread. Der Webview hält den
    // begrenzten Cache und stellt maximal eine Gruppe gleichzeitig zu.
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let icons = keys
            .iter()
            .map(|key| icon(key).unwrap_or_default())
            .collect();
        let _ = sender.send(icons);
    })
    .map_err(|error| AppError::new("app", error.to_string()))?;
    receiver
        .await
        .map_err(|_| AppError::new("app", tr("Symbolabfrage beendet", "Icon lookup terminated")))
}

#[cfg(target_os = "macos")]
fn icon(key: &str) -> Option<String> {
    native_string(key, dd_file_icon)
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn dd_file_icon(key: *const libc::c_char, output: *mut u8, capacity: usize) -> usize;
    fn dd_system_folder_name(
        raw_name: *const libc::c_char,
        output: *mut u8,
        capacity: usize,
    ) -> usize;
    fn dd_preferred_languages(output: *mut u8, capacity: usize) -> usize;
    fn dd_localized_strings_lookup(
        bytes: *const u8,
        length: usize,
        key: *const libc::c_char,
        output: *mut u8,
        capacity: usize,
    ) -> usize;
    fn dd_thumbnail(bytes: *const u8, length: usize, output: *mut u8, capacity: usize) -> usize;
}

#[cfg(target_os = "macos")]
fn native_string(
    key: &str,
    render: unsafe extern "C" fn(*const libc::c_char, *mut u8, usize) -> usize,
) -> Option<String> {
    let key = std::ffi::CString::new(key).ok()?;
    let mut buffer = vec![0; 16384];
    // SAFETY: Beide Puffer leben bis zur Rückkehr. AppKit kopiert höchstens capacity
    // Bytes in den Ausgabepuffer und behält keine Zeiger.
    let len = unsafe { render(key.as_ptr(), buffer.as_mut_ptr(), buffer.len()) };
    if len == 0 {
        return None;
    }
    buffer.truncate(len);
    String::from_utf8(buffer).ok()
}

#[cfg(target_os = "linux")]
fn content_type(key: &str) -> Option<gtk::glib::GString> {
    use gtk::{gio, glib::translate::from_glib_full};
    let filename = std::ffi::CString::new(format!("file.{key}")).ok()?;
    // gio 0.18 reicht &[] als nicht-null weiter. GLib erkennt dann bei
    // mehrdeutiger Endung eine leere Datei statt nur den Namen auszuwerten.
    // SAFETY: Der Name bleibt gültig, beide optionalen Zeiger dürfen NULL sein.
    // GLib übergibt das Eigentum am Ergebnis an den Aufrufer.
    let mime: gtk::glib::GString = unsafe {
        from_glib_full(gio::ffi::g_content_type_guess(
            filename.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
        ))
    };
    (!gio::content_type_is_unknown(&mime)).then_some(mime)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn mime_guess_uses_only_the_filename() {
    assert_ne!(
        content_type("ogg").as_deref(),
        Some("application/x-zerosize")
    );
    assert!(content_type("ddunknownextension").is_none());
}

#[cfg(target_os = "linux")]
fn icon(key: &str) -> Option<String> {
    use base64::Engine;
    use gtk::{gio, prelude::*};
    let content_type = match key {
        ":folder" => "inode/directory".into(),
        ":file" => "application/octet-stream".into(),
        _ => content_type(key)?,
    };
    let theme = gtk::IconTheme::default()?;
    let info = theme.lookup_by_gicon(
        &gio::content_type_get_icon(&content_type),
        40,
        gtk::IconLookupFlags::FORCE_SIZE,
    )?;
    let png = info.load_icon().ok()?.save_to_bufferv("png", &[]).ok()?;
    Some(base64::engine::general_purpose::STANDARD.encode(png))
}

#[test]
fn icon_keys_accept_only_extensions_and_reserved_types() {
    for key in ["pdf", "7z", "c++", ":folder", ":file"] {
        assert!(valid_type(key));
    }
    for key in [
        "",
        "/",
        "../file",
        "a.txt",
        "a:b",
        "ab\0c",
        "a\\b",
        "1234567890123456789012345",
    ] {
        assert!(!valid_type(key));
    }
}

#[cfg(target_os = "macos")]
fn preferred_languages() -> Vec<String> {
    let mut buffer = vec![0u8; 4096];
    // SAFETY: Der Ausgabepuffer lebt bis zur Rückkehr von dd_preferred_languages.
    let len = unsafe { dd_preferred_languages(buffer.as_mut_ptr(), buffer.len()) };
    if len == 0 {
        return vec!["en".into()];
    }
    buffer.truncate(len);
    String::from_utf8(buffer)
        .map(|text| {
            text.lines()
                .filter(|line| !line.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_else(|_| vec!["en".into()])
}

#[cfg(target_os = "macos")]
fn resolve_folder_localization(
    localization: &doppeldecker_core::MacFolderLocalization,
) -> Option<String> {
    let (raw, label) = match localization {
        doppeldecker_core::MacFolderLocalization::SystemFolder { raw_name } => (
            raw_name.as_str(),
            native_string(raw_name, dd_system_folder_name)?,
        ),
        doppeldecker_core::MacFolderLocalization::LocalizedBundle {
            raw_name,
            stem,
            strings_bytes,
        } => {
            let label = strings_bytes
                .as_deref()
                .and_then(|bytes| localized_strings_lookup(bytes, stem))
                .unwrap_or_else(|| stem.clone());
            (raw_name.as_str(), label)
        }
    };
    (label != raw && !label.contains('/') && !label.chars().any(char::is_control)).then_some(label)
}

#[cfg(target_os = "macos")]
fn localized_strings_lookup(bytes: &[u8], key: &str) -> Option<String> {
    let key = std::ffi::CString::new(key).ok()?;
    let mut buffer = vec![0u8; 4096];
    // SAFETY: Beide Puffer und der C-String bleiben bis zur Rückkehr gültig.
    let len = unsafe {
        dd_localized_strings_lookup(
            bytes.as_ptr(),
            bytes.len(),
            key.as_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
        )
    };
    if len == 0 {
        return None;
    }
    buffer.truncate(len);
    String::from_utf8(buffer).ok()
}

#[cfg(target_os = "macos")]
pub(crate) fn folder_name(path: &std::path::Path) -> Option<String> {
    let langs = preferred_languages();
    let localization = doppeldecker_core::macos_folder_localization(path, &langs)?;
    resolve_folder_localization(&localization)
}

#[cfg(target_os = "macos")]
pub(crate) fn directory_display_names(
    path: &std::path::Path,
    children: &[(&str, Option<u64>, Option<u64>)],
) -> Vec<(String, String)> {
    let langs = preferred_languages();
    doppeldecker_core::macos_directory_localizations(path, children, &langs)
        .into_iter()
        .filter_map(|(entry_path, localization)| {
            Some((
                entry_path.to_str()?.to_owned(),
                resolve_folder_localization(&localization)?,
            ))
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut output = vec![0; 16384];
    // SAFETY: ImageIO arbeitet synchron innerhalb der beiden Puffergrenzen.
    let len = unsafe {
        dd_thumbnail(
            bytes.as_ptr(),
            bytes.len(),
            output.as_mut_ptr(),
            output.len(),
        )
    };
    output.truncate(len);
    (len > 0).then_some(output)
}

#[cfg(target_os = "linux")]
fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    use gtk::{gdk_pixbuf::PixbufLoader, prelude::*};
    // Nur Rasterdecoder nach Signatur auswählen. Optionale GTK-Module
    // (z.B. HEIF) können fehlen, dann bleibt das native Typsymbol.
    let decoder = match bytes {
        [0x89, b'P', b'N', b'G', ..] => "png",
        [0xff, 0xd8, ..] => "jpeg",
        [b'G', b'I', b'F', b'8', ..] => "gif",
        [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => "tiff",
        _ if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") => "webp",
        _ if bytes.get(4..8) == Some(b"ftyp") => "heif/avif",
        _ => return None,
    };
    let loader = if decoder == "heif/avif" {
        let alternate = match bytes.get(8..12)? {
            b"avif" | b"avis" => "avif",
            b"heic" | b"heix" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => "heif",
            _ => return None,
        };
        PixbufLoader::with_type(decoder)
            .or_else(|_| PixbufLoader::with_type(alternate))
            .ok()?
    } else {
        PixbufLoader::with_type(decoder).ok()?
    };
    let allowed = std::rc::Rc::new(std::cell::Cell::new(None));
    let checked = allowed.clone();
    let dimensions = |w: i32, h: i32| {
        let factor = (40.0 / f64::from(w.max(h))).min(1.0);
        (
            (f64::from(w) * factor).round().max(1.0) as i32,
            (f64::from(h) * factor).round().max(1.0) as i32,
        )
    };
    loader.connect_size_prepared(move |loader, w, h| {
        if w <= 0 || h <= 0 || i64::from(w) * i64::from(h) > 64_000_000 {
            checked.set(Some(false));
            loader.set_size(1, 1);
            return;
        }
        checked.set(Some(true));
        let (width, height) = dimensions(w, h);
        loader.set_size(width, height);
    });
    // Sobald der Decoder die Größe meldet, bei zu vielen Pixeln keine
    // weiteren Bilddaten nachreichen. Manche Module melden erst bei close.
    for block in bytes.chunks(8192) {
        if loader.write(block).is_err() || allowed.get() == Some(false) {
            let _ = loader.close();
            return None;
        }
    }
    loader.close().ok()?;
    if allowed.get() != Some(true) {
        return None;
    }
    let mut image = loader.pixbuf()?.apply_embedded_orientation()?;
    // Einige optionale Module übergehen die gewünschte Decodergröße.
    if image.width().max(image.height()) > 40 {
        let (width, height) = dimensions(image.width(), image.height());
        image = image.scale_simple(width, height, gtk::gdk_pixbuf::InterpType::Bilinear)?;
    }
    image.save_to_bufferv("png", &[]).ok()
}

#[cfg(target_os = "windows")]
fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() != (width as usize) * (height as usize) * 4 {
        return None;
    }
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().ok()?;
    writer.write_image_data(rgba).ok()?;
    drop(writer);
    Some(out)
}

#[cfg(target_os = "windows")]
fn hicon_to_png(hicon: windows_sys::Win32::UI::WindowsAndMessaging::HICON) -> Option<Vec<u8>> {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateCompatibleDC, DeleteDC, DeleteObject, GetDIBits, GetObjectW, BITMAP, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetIconInfo, ICONINFO};

    // SAFETY: ICONINFO ist eine POD-Win32-Struktur ohne Invarianten für Null-Initialisierung.
    let mut info: ICONINFO = unsafe { std::mem::zeroed() };
    // SAFETY: hicon ist ein gültiges HICON, info ist eine gültige Stackvariable.
    if unsafe { GetIconInfo(hicon, &mut info) } == 0 {
        return None;
    }
    struct IconBmpGuard(ICONINFO);
    impl Drop for IconBmpGuard {
        fn drop(&mut self) {
            // SAFETY: hbmColor/hbmMask wurden von GetIconInfo erzeugt und werden exakt einmal freigegeben.
            unsafe {
                if !self.0.hbmColor.is_null() {
                    DeleteObject(self.0.hbmColor);
                }
                if !self.0.hbmMask.is_null() {
                    DeleteObject(self.0.hbmMask);
                }
            }
        }
    }
    let _guard = IconBmpGuard(info);
    if info.hbmColor.is_null() {
        return None;
    }
    // SAFETY: BITMAP ist eine POD-Win32-Struktur.
    let mut bmp: BITMAP = unsafe { std::mem::zeroed() };
    // SAFETY: hbmColor ist ein gültiges GDI-Bitmap-Handle; bmp nimmt size_of::<BITMAP>() Bytes auf.
    if unsafe {
        GetObjectW(
            info.hbmColor,
            std::mem::size_of::<BITMAP>() as i32,
            (&mut bmp as *mut BITMAP).cast(),
        )
    } == 0
    {
        return None;
    }
    let width = u32::try_from(bmp.bmWidth).ok()?;
    let height = u32::try_from(bmp.bmHeight.abs()).ok()?;
    if width == 0 || height == 0 || width > 256 || height > 256 {
        return None;
    }
    // SAFETY: NULL erzeugt einen zum Bildschirm kompatiblen Speicher-DC.
    let hdc = unsafe { CreateCompatibleDC(std::ptr::null_mut()) };
    if hdc.is_null() {
        return None;
    }
    struct DcGuard(windows_sys::Win32::Graphics::Gdi::HDC);
    impl Drop for DcGuard {
        fn drop(&mut self) {
            // SAFETY: self.0 ist ein gültiger von CreateCompatibleDC erzeugter DC.
            unsafe { DeleteDC(self.0) };
        }
    }
    let _dc = DcGuard(hdc);
    // SAFETY: BITMAPINFO ist eine POD-Win32-Struktur.
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    // SAFETY: BITMAPINFOHEADER ist eine POD-Win32-Struktur.
    let mut header: BITMAPINFOHEADER = unsafe { std::mem::zeroed() };
    header.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    header.biWidth = width as i32;
    header.biHeight = -(height as i32); // Top-Down DIB
    header.biPlanes = 1;
    header.biBitCount = 32;
    header.biCompression = BI_RGB;
    bmi.bmiHeader = header;
    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    // SAFETY: hdc, hbmColor, bgra (width*height*4 Bytes) und bmi sind gültig.
    let lines = unsafe {
        GetDIBits(
            hdc,
            info.hbmColor,
            0,
            height,
            bgra.as_mut_ptr().cast(),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }
    // BGRA -> RGBA
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    encode_rgba_png(&bgra, width, height)
}

#[cfg(target_os = "windows")]
fn shgetfileinfo_icon(
    path_or_dummy: &std::ffi::OsStr,
    attrs: u32,
    use_attrs: bool,
) -> Option<String> {
    use base64::Engine;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::{
        SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON, SHGFI_USEFILEATTRIBUTES,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon;

    let wide: Vec<u16> = path_or_dummy
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: SHFILEINFOW ist eine POD-Win32-Struktur.
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let mut flags = SHGFI_ICON | SHGFI_LARGEICON;
    if use_attrs {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }
    // SAFETY: wide ist nullterminiertes UTF-16, info besitzt size_of::<SHFILEINFOW>() Bytes.
    let ok = unsafe {
        SHGetFileInfoW(
            wide.as_ptr(),
            attrs,
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };
    if ok == 0 || info.hIcon.is_null() {
        return None;
    }
    let png = hicon_to_png(info.hIcon);
    // SAFETY: info.hIcon stammt aus SHGetFileInfoW(SHGFI_ICON) und wird hier exakt einmal freigegeben.
    unsafe { DestroyIcon(info.hIcon) };
    Some(base64::engine::general_purpose::STANDARD.encode(png?))
}

#[cfg(target_os = "windows")]
fn icon(key: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL,
    };
    match key {
        ":folder" => shgetfileinfo_icon(
            std::ffi::OsStr::new("folder"),
            FILE_ATTRIBUTE_DIRECTORY,
            true,
        ),
        ":file" => shgetfileinfo_icon(std::ffi::OsStr::new("file"), FILE_ATTRIBUTE_NORMAL, true),
        ext => shgetfileinfo_icon(
            std::ffi::OsStr::new(&format!("file.{ext}")),
            FILE_ATTRIBUTE_NORMAL,
            true,
        ),
    }
}

#[cfg(target_os = "windows")]
fn thumbnail(bytes: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppRGBA, IWICImagingFactory,
        WICBitmapDitherTypeNone, WICBitmapInterpolationModeFant, WICBitmapPaletteTypeCustom,
        WICDecodeMetadataCacheOnDemand,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED,
    };

    // SAFETY: Initialisiert COM für den aktuellen Worker-Thread.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let need_uninit = hr.is_ok();
    struct ComUninit(bool);
    impl Drop for ComUninit {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: Entspricht genau dem erfolgreichen CoInitializeEx auf diesem Thread.
                unsafe { CoUninitialize() };
            }
        }
    }
    let _com = ComUninit(need_uninit);

    // SAFETY: Alle folgenden WIC-COM-Aufrufe laufen auf einem COM-initialisierten Thread
    // mit gültigen Schnittstellen und Slices (bytes bleibt während des gesamten Aufrufs gültig).
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let stream = factory.CreateStream().ok()?;
        stream.InitializeFromMemory(bytes).ok()?;
        let decoder = factory
            .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let mut w = 0u32;
        let mut h = 0u32;
        frame.GetSize(&mut w, &mut h).ok()?;
        if w == 0 || h == 0 || u64::from(w) * u64::from(h) > 64_000_000 {
            return None;
        }
        let factor = (40.0 / f64::from(w.max(h))).min(1.0);
        let tw = (f64::from(w) * factor).round().max(1.0) as u32;
        let th = (f64::from(h) * factor).round().max(1.0) as u32;
        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&frame, tw, th, WICBitmapInterpolationModeFant)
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
        let stride = tw.checked_mul(4)?;
        let mut rgba = vec![0u8; (stride as usize).checked_mul(th as usize)?];
        converter
            .CopyPixels(std::ptr::null(), stride, &mut rgba)
            .ok()?;
        encode_rgba_png(&rgba, tw, th)
    }
}

enum ListIcon {
    Thumbnail(String),
    #[cfg(target_os = "linux")]
    Application(String),
    #[cfg(target_os = "windows")]
    WindowsExecutable {
        path: std::path::PathBuf,
        identity: doppeldecker_core::os_io::FileHandleIdentity,
    },
}

fn prepare_icon(path: String, sandbox: Option<&std::path::Path>) -> Option<ListIcon> {
    use base64::Engine;
    use doppeldecker_core::{local_icon_source, LocalIconSource};
    match local_icon_source(std::path::Path::new(&path), sandbox)? {
        LocalIconSource::Image(bytes) => Some(ListIcon::Thumbnail(
            base64::engine::general_purpose::STANDARD.encode(thumbnail(&bytes)?),
        )),
        #[cfg(target_os = "linux")]
        LocalIconSource::Desktop(data) => {
            use gtk::glib::{KeyFile, KeyFileFlags};
            let file = KeyFile::new();
            file.load_from_data(&data, KeyFileFlags::NONE).ok()?;
            let name = file.string("Desktop Entry", "Icon").ok()?;
            // Keine Exec-Zeile und keine frei gewählten Bildpfade auswerten.
            (!name.is_empty() && !name.contains('/') && !name.contains(".."))
                .then(|| ListIcon::Application(name.to_string()))
        }
        #[cfg(target_os = "windows")]
        LocalIconSource::WindowsExecutable { path, identity } => {
            Some(ListIcon::WindowsExecutable { path, identity })
        }
    }
}

#[cfg(target_os = "linux")]
fn application_icon(name: &str) -> Option<String> {
    use base64::Engine;
    use gtk::prelude::*;
    let icon = gtk::IconTheme::default()?
        .load_icon(name, 40, gtk::IconLookupFlags::FORCE_SIZE)
        .ok()??;
    Some(base64::engine::general_purpose::STANDARD.encode(icon.save_to_bufferv("png", &[]).ok()?))
}

#[tauri::command]
pub(crate) async fn local_file_icons(
    app: tauri::AppHandle,
    paths: Vec<String>,
) -> Result<Vec<String>, AppError> {
    static DECODERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let sandbox = crate::sandbox_root()?
        .map(|root| doppeldecker_core::path::strip_windows_verbatim_prefix(&root));
    if paths.len() > 4
        || paths.iter().any(|text| {
            let clean =
                doppeldecker_core::path::strip_windows_verbatim_prefix(std::path::Path::new(text));
            !clean.is_absolute()
                || clean
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                || sandbox
                    .as_ref()
                    .is_some_and(|root| !clean.starts_with(root))
        })
    {
        return Err(AppError::new(
            "invalid_input",
            tr("Ungültige Symbolanfrage", "Invalid icon request"),
        ));
    }
    let permit = DECODERS
        .acquire()
        .await
        .map_err(|_| AppError::new("app", tr("Symbolabfrage beendet", "Icon lookup terminated")))?;
    let icons: Vec<_> = tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        let sandbox_ref = sandbox.as_deref();
        paths
            .into_iter()
            .map(|path| prepare_icon(path, sandbox_ref))
            .collect()
    })
    .await
    .map_err(|error| AppError::new("app", error.to_string()))?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.run_on_main_thread(move || {
        let _ = sender.send(
            icons
                .into_iter()
                .map(|icon| match icon {
                    Some(ListIcon::Thumbnail(png)) => png,
                    #[cfg(target_os = "linux")]
                    Some(ListIcon::Application(key)) => application_icon(&key).unwrap_or_default(),
                    #[cfg(target_os = "windows")]
                    Some(ListIcon::WindowsExecutable { path, identity }) => {
                        if !doppeldecker_core::verify_windows_icon_file_identity(&path, identity) {
                            return String::new();
                        }
                        let rendered = shgetfileinfo_icon(path.as_os_str(), 0, false);
                        if !doppeldecker_core::verify_windows_icon_file_identity(&path, identity) {
                            return String::new();
                        }
                        rendered.unwrap_or_default()
                    }
                    None => String::new(),
                })
                .collect(),
        );
    })
    .map_err(|error| AppError::new("app", error.to_string()))?;
    receiver
        .await
        .map_err(|_| AppError::new("app", tr("Symbolabfrage beendet", "Icon lookup terminated")))
}

#[test]
fn list_thumbnail_is_small_png_or_falls_back() {
    let png = thumbnail(include_bytes!("../icons/icon.png")).unwrap();
    assert!(png.starts_with(b"\x89PNG"));
    for dimension in [&png[16..20], &png[20..24]] {
        assert!((1..=40).contains(&u32::from_be_bytes(dimension.try_into().unwrap())));
    }
    assert!(thumbnail(b"kein Bild").is_none());
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn folder_name_resolves_bound_localized_bundles_and_rejects_parent_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let custom = root.join("Projekt.localized");
    std::fs::create_dir_all(custom.join(".localized")).unwrap();
    std::fs::write(
        custom.join(".localized/de.strings"),
        b"\"Projekt\" = \"Mein Projekt\";\n",
    )
    .unwrap();
    std::fs::write(
        custom.join(".localized/en.strings"),
        b"\"Projekt\" = \"My Project\";\n",
    )
    .unwrap();

    let resolved = folder_name(&custom).unwrap();
    assert!(resolved == "Mein Projekt" || resolved == "My Project");

    let link_parent = root.join("umweg");
    std::os::unix::fs::symlink(&root, &link_parent).unwrap();
    assert!(folder_name(&link_parent.join("Projekt.localized")).is_none());
}
