//! Die Liste liest nur kleine, lokal vorhandene Dateien. Anders als bei F3
//! gibt es dafür weder eine Kopie auf Platte noch einen Provider-Download.
use std::io::Read;
use std::path::Path;
#[cfg(any(target_os = "macos", target_os = "windows"))]
use std::path::PathBuf;

#[cfg(unix)]
use rustix::fs::{fstat, FileType, Stat};

use super::*;

pub enum LocalIconSource {
    #[cfg(target_os = "linux")]
    Desktop(String),
    #[cfg(target_os = "windows")]
    WindowsExecutable {
        path: PathBuf,
        identity: crate::os_io::FileHandleIdentity,
    },
    Image(Vec<u8>),
}

/// Descriptor-gebundene Grundlage für einen lokalisierten macOS-Ordnernamen.
/// Alle Dateisystemzugriffe bleiben auf `openat`/`O_NOFOLLOW` und lokale,
/// materialisierte Volumes beschränkt; kein Benutzerpfad geht an AppKit.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq, Eq)]
pub enum MacFolderLocalization {
    /// Ordner enthält die reguläre Marker-Datei `.localized`; Übersetzung aus
    /// dem statischen System-Bundle `SystemFolderLocalizations` nachschlagen.
    SystemFolder { raw_name: String },
    /// Ordner `Name.localized` enthält ein lokales `.localized/`-Verzeichnis
    /// mit höchstens einer bereits passend ausgewählten `<Sprache>.strings`-Datei.
    LocalizedBundle {
        raw_name: String,
        stem: String,
        strings_bytes: Option<Vec<u8>>,
    },
}

#[cfg(target_os = "windows")]
fn open_icon_parent(parent: &Path, sandbox: Option<&Path>) -> Option<RootHandle> {
    let clean_parent = crate::path::strip_windows_verbatim_prefix(parent);
    if let Some(sb) = sandbox {
        let clean_sb = crate::path::strip_windows_verbatim_prefix(sb);
        let sandbox_root = RootHandle::open_nofollow(&clean_sb).ok()?;
        RootHandle::open_beneath_same_mount(&sandbox_root, &clean_parent).ok()
    } else {
        RootHandle::open_nofollow(&clean_parent).ok()
    }
}

#[cfg(target_os = "windows")]
pub fn verify_windows_icon_file_identity(
    path: &Path,
    expected: crate::os_io::FileHandleIdentity,
) -> bool {
    let clean_path = crate::path::strip_windows_verbatim_prefix(path);
    let Some(parent) = clean_path.parent() else {
        return false;
    };
    let Ok(root) = RootHandle::open_nofollow(parent) else {
        return false;
    };
    inspect_icon_file_beneath(&root, &clean_path)
        .map(|(current, _)| current.same_object(expected))
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub fn local_icon_source(path: &Path, sandbox: Option<&Path>) -> Option<LocalIconSource> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;

    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOVABLE: u32 = 2;

    let clean_path = crate::path::strip_windows_verbatim_prefix(path);
    if !clean_path.is_absolute() {
        return None;
    }
    let extension = clean_path.extension()?.to_str()?.to_ascii_lowercase();
    // Nur lokale Datenträger (kein Netzlaufwerk/UNC beim Scrollen lesen).
    let text = clean_path.to_string_lossy();
    let bytes = text.as_bytes();
    if bytes.len() < 3 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return None;
    }
    let drive_root: Vec<u16> = OsStr::new(&format!("{}:\\", bytes[0] as char))
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: drive_root ist NUL-terminiertes UTF-16.
    let drive_type = unsafe { GetDriveTypeW(drive_root.as_ptr()) };
    if !matches!(drive_type, DRIVE_FIXED | DRIVE_REMOVABLE) {
        return None;
    }
    let root = open_icon_parent(clean_path.parent()?, sandbox)?;
    let (expected_identity, len) = inspect_icon_file_beneath(&root, &clean_path).ok()?;
    if matches!(extension.as_str(), "exe" | "lnk" | "msi") {
        // SHGetFileInfoW löst Rohpfade erneut auf. In der Testsandbox bleibt
        // deshalb das generische Typsymbol ohne erneute Pfadauflösung aktiv.
        if sandbox.is_some() {
            return None;
        }
        return Some(LocalIconSource::WindowsExecutable {
            path: clean_path,
            identity: expected_identity,
        });
    }
    let max: u64 = match extension.as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "avif" | "webp" | "gif" | "tif" | "tiff"
        | "bmp" => 32 * 1024 * 1024,
        _ => return None,
    };
    if !(1..=max).contains(&len) {
        return None;
    }
    let mut file = open_read_beneath(&root, &clean_path).ok()?;
    let before = crate::os_io::file_handle_identity(&file).ok()?;
    if !expected_identity.same_object(before) {
        return None;
    }
    let mut data = Vec::with_capacity(len as usize);
    (&mut file).take(len + 1).read_to_end(&mut data).ok()?;
    let after = crate::os_io::file_handle_identity(&file).ok()?;
    if data.len() as u64 != len || !before.same_object(after) {
        return None;
    }
    Some(LocalIconSource::Image(data))
}

#[cfg(unix)]
fn open_icon_parent(parent: &Path, sandbox: Option<&Path>) -> Option<RootHandle> {
    if let Some(sb) = sandbox {
        let sandbox_root = RootHandle::open_nofollow(sb).ok()?;
        RootHandle::open_beneath_same_mount(&sandbox_root, parent).ok()
    } else {
        RootHandle::open_nofollow(parent).ok()
    }
}

#[cfg(unix)]
pub fn local_icon_source(path: &Path, sandbox: Option<&Path>) -> Option<LocalIconSource> {
    if !path.is_absolute() {
        return None;
    }
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    let root = open_icon_parent(path.parent()?, sandbox)?;
    #[cfg(target_os = "macos")]
    if root.mount.mount_flags & libc::MNT_LOCAL as u64 == 0 {
        return None;
    }
    // Nur bekannte lokale Dateisysteme. Insbesondere keine Netzwerk- oder
    // FUSE-Mounts beim Scrollen lesen.
    #[cfg(target_os = "linux")]
    if !matches!(
        root.mount.fs_type.as_str(),
        "0xef53"
            | "0x58465342"
            | "0x9123683e"
            | "0x1021994"
            | "0x794c7630"
            | "0x4d44"
            | "0x2011bab0"
            | "0x5346544e"
            | "0xf2f52010"
            | "0x2fc12fc1"
    ) {
        return None;
    }
    let before = raw_stat_from(Some(&root), path).ok()?;
    if stat_identity(&before).0 != root.device {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        // SF_DATALESS aus sys/stat.h. Das Öffnen eines Platzhalters könnte
        // bereits den Download beim Cloud-Anbieter auslösen.
        if before.st_flags & 0x4000_0000 != 0 {
            return None;
        }
        if extension == "app" && FileType::from_raw_mode(before.st_mode).is_dir() {
            return application_image(&root, path, &before).map(LocalIconSource::Image);
        }
    }
    let max = match extension.as_str() {
        "jpg" | "jpeg" | "png" | "heic" | "heif" | "avif" | "webp" | "gif" | "tif" | "tiff" => {
            32 * 1024 * 1024
        }
        #[cfg(target_os = "linux")]
        "desktop" => 128 * 1024,
        _ => return None,
    };
    let bytes = read_materialized(&root, path, &before, max)?;
    #[cfg(target_os = "linux")]
    {
        if extension == "desktop" {
            return String::from_utf8(bytes).ok().map(LocalIconSource::Desktop);
        }
        if bytes.starts_with(b"\x89PNG") || bytes.starts_with(&[0xff, 0xd8]) {
            let (_, width, height) = crate::preview::image_dimensions(&bytes)?;
            if !(1..=64_000_000).contains(&(u64::from(width) * u64::from(height))) {
                return None;
            }
        }
    }
    Some(LocalIconSource::Image(bytes))
}

#[cfg(unix)]
fn read_materialized(root: &RootHandle, path: &Path, before: &Stat, max: i64) -> Option<Vec<u8>> {
    if stat_identity(before).0 != root.device {
        return None;
    }
    #[cfg(target_os = "macos")]
    if before.st_flags & 0x4000_0000 != 0 {
        return None;
    }
    if !FileType::from_raw_mode(before.st_mode).is_file() || !(1..=max).contains(&before.st_size) {
        return None;
    }
    let file_fd = rustix::fd::OwnedFd::from(open_read_beneath(root, path).ok()?);
    // Auch Einzeldatei-Bind-Mounts desselben Dateisystems (Linux) abweisen.
    if mount_identity_from_fd(&file_fd).ok()? != root.mount {
        return None;
    }
    let mut file = std::fs::File::from(file_fd);
    let unchanged = |stat: Stat| {
        stat_identity(&stat) == stat_identity(before)
            && stat.st_size == before.st_size
            && stat.st_mtime == before.st_mtime
            && stat.st_mtime_nsec == before.st_mtime_nsec
    };
    if !unchanged(fstat(&file).ok()?) {
        return None;
    }
    let mut bytes = Vec::with_capacity(before.st_size as usize);
    (&mut file)
        .take(before.st_size as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() != before.st_size as usize || !unchanged(fstat(&file).ok()?) {
        return None;
    }
    Some(bytes)
}

// Ein Paket darf keine Pfade zu fremden Ressourcen einschleusen. Info.plist
// und Bild bleiben relativ zum gehaltenen Paket, auch wenn es umbenannt wird.
#[cfg(target_os = "macos")]
fn application_image(parent: &RootHandle, path: &Path, expected: &Stat) -> Option<Vec<u8>> {
    let bundle = RootHandle::open_beneath(parent, path).ok()?;
    if (bundle.device, bundle.inode) != stat_identity(expected) || bundle.mount != parent.mount {
        return None;
    }
    let read = |child: PathBuf, max| {
        let stat = raw_stat_from(Some(&bundle), &child).ok()?;
        read_materialized(&bundle, &child, &stat, max)
    };
    let bytes = read(path.join("Contents/Info.plist"), 2 * 1024 * 1024)?;
    let plist = plist::Value::from_reader(std::io::Cursor::new(bytes)).ok()?;
    let info = plist.as_dictionary()?;
    let key = |name| {
        info.get(name)
            .and_then(plist::Value::as_string)
            .filter(|text| !text.is_empty())
    };
    let icon = key("CFBundleIconFile")
        .or_else(|| key("CFBundleIconName"))
        .unwrap_or("AppIcon");
    if icon.contains('/') || icon == "." || icon == ".." {
        return None;
    }
    let name = if icon.to_ascii_lowercase().ends_with(".icns") {
        icon.to_owned()
    } else {
        format!("{icon}.icns")
    };
    let data = read(path.join("Contents/Resources").join(name), 16 * 1024 * 1024)?;
    data.starts_with(b"icns").then_some(data)
}

/// Liest die Lokalisierungsgrundlage eines bereits descriptor-gebundenen
/// lokalen macOS-Ordners ohne Symlinkfolge und ohne Cloud-Hydratation.
/// Für `.localized`-Ordner wird höchstens eine zur bevorzugten Sprachliste
/// passende `.strings`-Datei innerhalb des gemeinsamen Gesamtbudgets gelesen.
#[cfg(target_os = "macos")]
fn inspect_localized_dir(
    dir: &RootHandle,
    raw_name: &str,
    preferred_languages: &[String],
    remaining_budget: &mut usize,
) -> Option<MacFolderLocalization> {
    use rustix::fs::{statat, AtFlags};

    const SF_DATALESS: u32 = 0x4000_0000;
    const MAX_STRINGS_BYTES: i64 = 32 * 1024;

    if dir.mount.mount_flags & libc::MNT_LOCAL as u64 == 0 {
        return None;
    }
    let dir_stat = fstat(dir.fd()).ok()?;
    if !FileType::from_raw_mode(dir_stat.st_mode).is_dir()
        || dir_stat.st_flags & SF_DATALESS != 0
        || stat_identity(&dir_stat).0 != dir.device
    {
        return None;
    }
    if Path::new(raw_name)
        .extension()
        .is_some_and(|ext| ext != "localized")
    {
        return None;
    }
    if let Some(stem) = raw_name.strip_suffix(".localized") {
        if stem.is_empty() {
            return None;
        }
        let loc_dir =
            RootHandle::open_beneath_same_mount(dir, &dir.path().join(".localized")).ok()?;
        let loc_stat = fstat(loc_dir.fd()).ok()?;
        if !FileType::from_raw_mode(loc_stat.st_mode).is_dir()
            || loc_stat.st_flags & SF_DATALESS != 0
        {
            return None;
        }
        let mut strings_bytes = None;
        if *remaining_budget > 0 {
            let max_bytes = MAX_STRINGS_BYTES.min(*remaining_budget as i64);
            for lang in preferred_languages {
                if lang.is_empty() || lang.contains('/') || lang == "." || lang == ".." {
                    continue;
                }
                let file_name = format!("{lang}.strings");
                let Ok(file_stat) =
                    statat(loc_dir.fd(), file_name.as_str(), AtFlags::SYMLINK_NOFOLLOW)
                else {
                    continue;
                };
                let child_path = loc_dir.path().join(&file_name);
                if let Some(bytes) = read_materialized(&loc_dir, &child_path, &file_stat, max_bytes)
                {
                    *remaining_budget = remaining_budget.saturating_sub(bytes.len());
                    strings_bytes = Some(bytes);
                    break;
                }
            }
        }
        return Some(MacFolderLocalization::LocalizedBundle {
            raw_name: raw_name.to_owned(),
            stem: stem.to_owned(),
            strings_bytes,
        });
    }
    let marker = statat(dir.fd(), ".localized", AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if !FileType::from_raw_mode(marker.st_mode).is_file()
        || stat_identity(&marker).0 != dir.device
        || marker.st_flags & SF_DATALESS != 0
    {
        return None;
    }
    Some(MacFolderLocalization::SystemFolder {
        raw_name: raw_name.to_owned(),
    })
}

/// Prüft einen einzelnen macOS-Ordnerpfad ohne Symlinkfolge in irgendeiner
/// Elternkomponente und liefert die descriptor-gebundene Lokalisierungsgrundlage.
#[cfg(target_os = "macos")]
pub fn macos_folder_localization(
    path: &Path,
    preferred_languages: &[String],
) -> Option<MacFolderLocalization> {
    let raw_name = path.file_name()?.to_str()?;
    if path.extension().is_some_and(|ext| ext != "localized") {
        return None;
    }
    let dir = RootHandle::open_nofollow(path).ok()?;
    let mut budget = 32 * 1024;
    inspect_localized_dir(&dir, raw_name, preferred_languages, &mut budget)
}

/// Ermittelt die descriptor-gebundenen Lokalisierungen für einen geöffneten
/// macOS-Ordner, bis zu zwei Elternordner sowie dessen gelistete Unterordner.
/// Jedes Kind wird direkt relativ zum gehaltenen Verzeichnisdeskriptor ohne
/// Symlinkfolge geöffnet und gegen die Listing-Identität `(device, inode)` geprüft.
#[cfg(target_os = "macos")]
pub fn macos_directory_localizations(
    path: &Path,
    children: &[(&str, Option<u64>, Option<u64>)],
    preferred_languages: &[String],
) -> Vec<(PathBuf, MacFolderLocalization)> {
    const MAX_TOTAL_STRINGS_BYTES: usize = 256 * 1024;
    let mut results = Vec::new();
    let Ok(dir_root) = RootHandle::open_nofollow(path) else {
        return results;
    };
    let mut remaining_budget = MAX_TOTAL_STRINGS_BYTES;
    for ancestor in path.ancestors().take(3) {
        let Some(raw_name) = ancestor.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let localization = if ancestor == path {
            inspect_localized_dir(
                &dir_root,
                raw_name,
                preferred_languages,
                &mut remaining_budget,
            )
        } else {
            RootHandle::open_nofollow(ancestor).ok().and_then(|dir| {
                inspect_localized_dir(&dir, raw_name, preferred_languages, &mut remaining_budget)
            })
        };
        if let Some(localization) = localization {
            results.push((ancestor.to_path_buf(), localization));
        }
    }
    for &(child_name, expected_device, expected_inode) in children {
        if child_name.is_empty()
            || child_name.contains('/')
            || child_name == "."
            || child_name == ".."
            || Path::new(child_name)
                .extension()
                .is_some_and(|ext| ext != "localized")
        {
            continue;
        }
        let child_path = path.join(child_name);
        let Ok(child_root) = RootHandle::open_beneath(&dir_root, &child_path) else {
            continue;
        };
        if expected_device.is_some_and(|device| child_root.device != device)
            || expected_inode.is_some_and(|inode| child_root.inode != inode)
        {
            continue;
        }
        if let Some(localization) = inspect_localized_dir(
            &child_root,
            child_name,
            preferred_languages,
            &mut remaining_budget,
        ) {
            results.push((child_path, localization));
        }
    }
    results
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::unix::fs::symlink;

    #[cfg(target_os = "macos")]
    #[test]
    fn list_icons_bind_bundle_resources_without_following_links() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let app = root.join("Beispiel.app");
        let contents = app.join("Contents");
        let resources = contents.join("Resources");
        std::fs::create_dir_all(&resources).unwrap();
        let info = contents.join("Info.plist");
        let save = |name: &str| {
            std::fs::write(&info,format!("<plist><dict><key>CFBundleIconFile</key><string>{name}</string></dict></plist>")).unwrap()
        };
        save("Test");
        let icon = resources.join("Test.icns");
        std::fs::write(&icon, b"icns").unwrap();
        assert!(local_icon_source(&app, None).is_some());
        std::fs::rename(&icon, root.join("Test.icns")).unwrap();
        symlink(root.join("Test.icns"), &icon).unwrap();
        assert!(local_icon_source(&app, None).is_none());
        save("../../../Test.icns");
        assert!(local_icon_source(&app, None).is_none());
    }

    #[test]
    fn list_icons_skip_links_special_files_and_oversized_images() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let image = root.join("image.png");
        std::fs::write(&image, [0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0, 50, 0, 100, 0]).unwrap();
        assert!(matches!(
            local_icon_source(&image, None),
            Some(LocalIconSource::Image(_))
        ));
        #[cfg(target_os = "linux")]
        {
            let disguised = root.join("zu-gross.gif");
            std::fs::write(
                &disguised,
                [0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0xff, 0xff, 0xff, 0xff, 0],
            )
            .unwrap();
            assert!(local_icon_source(&disguised, None).is_none());
        }
        symlink(&image, root.join("link.png")).unwrap();
        symlink(&root, root.join("parent")).unwrap();
        for path in [
            "link.png",
            "parent/image.png",
            "folder.png",
            "large.png",
            "text.txt",
        ] {
            let path = root.join(path);
            if path.ends_with("folder.png") {
                std::fs::create_dir(&path).unwrap();
            }
            if path.ends_with("large.png") {
                File::create(&path)
                    .unwrap()
                    .set_len(33 * 1024 * 1024)
                    .unwrap();
            }
            if path.ends_with("text.txt") {
                std::fs::write(&path, "text").unwrap();
            }
            assert!(local_icon_source(&path, None).is_none());
        }
    }

    #[test]
    fn list_icons_enforce_sandbox_root_without_following_symlinks() {
        let temp = tempfile::tempdir().unwrap();
        let base = temp.path().canonicalize().unwrap();
        let sandbox = base.join("sandbox");
        let outside = base.join("outside");
        std::fs::create_dir_all(sandbox.join("sub")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let inside_image = sandbox.join("sub/ok.png");
        let outside_image = outside.join("secret.png");
        let jpeg = [0xff, 0xd8, 0xff, 0xc0, 0, 8, 8, 0, 50, 0, 100, 0];
        std::fs::write(&inside_image, jpeg).unwrap();
        std::fs::write(&outside_image, jpeg).unwrap();
        symlink(&outside, sandbox.join("escape")).unwrap();

        assert!(matches!(
            local_icon_source(&inside_image, Some(&sandbox)),
            Some(LocalIconSource::Image(_))
        ));
        assert!(local_icon_source(&outside_image, Some(&sandbox)).is_none());
        assert!(local_icon_source(&sandbox.join("escape/secret.png"), Some(&sandbox)).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_folder_localization_rejects_parent_symlinks_and_verifies_identity() {
        use std::os::unix::fs::MetadataExt;

        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let desktop = root.join("Desktop");
        std::fs::create_dir(&desktop).unwrap();
        std::fs::write(desktop.join(".localized"), b"").unwrap();
        let langs = vec!["de".to_owned(), "en".to_owned()];
        assert_eq!(
            macos_folder_localization(&desktop, &langs),
            Some(MacFolderLocalization::SystemFolder {
                raw_name: "Desktop".into(),
            })
        );

        // Eltern-Symlink darf niemals lokalisiert werden.
        let alias_parent = root.join("alias");
        symlink(&root, &alias_parent).unwrap();
        assert!(macos_folder_localization(&alias_parent.join("Desktop"), &langs).is_none());

        // Symlink statt regulärer .localized-Datei wird abgelehnt.
        let fake = root.join("Documents");
        std::fs::create_dir(&fake).unwrap();
        symlink(desktop.join(".localized"), fake.join(".localized")).unwrap();
        assert!(macos_folder_localization(&fake, &langs).is_none());

        // Custom .localized-Bundle liest Strings-Dateien descriptor-relativ und gezielt.
        let custom = root.join("Custom.localized");
        std::fs::create_dir_all(custom.join(".localized")).unwrap();
        std::fs::write(
            custom.join(".localized/de.strings"),
            b"\"Custom\" = \"Eigener Ordner\";\n",
        )
        .unwrap();
        let meta = std::fs::symlink_metadata(&desktop).unwrap();
        let ok = macos_directory_localizations(
            &root,
            &[
                ("Desktop", Some(meta.dev()), Some(meta.ino())),
                ("Custom.localized", None, None),
            ],
            &langs,
        );
        assert!(ok.iter().any(|(p, _)| p == &desktop));
        assert!(ok.iter().any(|(p, loc)| {
            p == &custom
                && matches!(
                    loc,
                    MacFolderLocalization::LocalizedBundle {
                        stem,
                        strings_bytes: Some(bytes),
                        ..
                    } if stem == "Custom" && !bytes.is_empty()
                )
        }));

        // Abweichende Inode aus dem Listing wird abgewiesen (Pfadtausch nach Listing).
        let drifted = macos_directory_localizations(
            &root,
            &[(
                "Desktop",
                Some(meta.dev()),
                Some(meta.ino().wrapping_add(1)),
            )],
            &langs,
        );
        assert!(drifted.iter().all(|(p, _)| p != &desktop));
    }
}
