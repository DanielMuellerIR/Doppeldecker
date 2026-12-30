//! Plattformneutrale Pfadhelfer mit strikter Trennung dreier Pfadklassen:
//! 1. Lokale Betriebssystempfade (POSIX `/…`, Windows `C:\…`, UNC `\\server\share\…`),
//! 2. Virtuelle Remote-POSIX-Pfade (immer `/`-getrennt, unabhängig vom Host-OS),
//! 3. Kanonische relative Manifest-/Planpfade (komponentenweise immer mit `/`).

use crate::i18n::{is_en, tr};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Component, Path, PathBuf};

/// Ermittelt das Benutzerverzeichnis aus der Prozessumgebung.
/// Auf Unix zählt `HOME`, auf Windows `USERPROFILE` (mit Fallback `HOMEDRIVE`+`HOMEPATH`
/// sowie `HOME` für isolierte Test-Sandboxes).
pub fn home_dir_from_env() -> Option<OsString> {
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(profile);
        }
        if let (Some(drive), Some(path)) = (
            std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty()),
            std::env::var_os("HOMEPATH").filter(|v| !v.is_empty()),
        ) {
            let mut combined = drive;
            combined.push(path);
            return Some(combined);
        }
        std::env::var_os("HOME").filter(|v| !v.is_empty())
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").filter(|v| !v.is_empty())
    }
}

/// Ersetzt nur die Shell-üblichen Formen `~` und `~/…` (bzw. `~\…` auf Windows)
/// durch das eigene Benutzerverzeichnis.
///
/// Namen wie `~archiv` bleiben absichtlich unverändert: Doppeldecker löst keine
/// fremden Benutzerkonten auf und darf daraus insbesondere nicht `$HOME/archiv`
/// machen. Nicht als Unicode darstellbare Pfade bleiben durch `OsStr` vollständig
/// erhalten.
pub fn expand_home_path(path: impl AsRef<Path>) -> PathBuf {
    let home = home_dir_from_env();
    expand_home_path_with(path.as_ref(), home.as_deref())
}

/// Prüft, ob ein lokaler kanonischer Pfad die oberste Wurzel eines Dateisystems
/// oder einer Freigabe bezeichnet (`/` auf Unix; `C:\`, `\\?\C:\`, `\\server\share\`
/// auf Windows).
pub fn is_filesystem_root(path: &Path) -> bool {
    if path == Path::new("/") {
        return true;
    }
    if path.parent().is_none() && path.is_absolute() {
        return true;
    }
    is_windows_root_str(&path.to_string_lossy())
}

fn is_windows_root_str(raw: &str) -> bool {
    let trimmed = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| raw.to_owned());
    let bytes = trimmed.as_bytes();
    // Laufwerkswurzel: `C:\` oder `C:/`
    if bytes.len() == 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // UNC-Freigabewurzel: `\\server\share` oder `\\server\share\`
    if let Some(rest) = trimmed.strip_prefix(r"\\") {
        let trimmed_end = rest.trim_end_matches(['\\', '/']);
        let mut parts = trimmed_end.split(['\\', '/']).filter(|p| !p.is_empty());
        if parts.next().is_some() && parts.next().is_some() && parts.next().is_none() {
            return true;
        }
    }
    false
}

/// Prüft, ob ein virtueller Remote-Pfad absolut im POSIX-Namensraum beginnt (`/`).
/// Auf Windows liefert `Path::new("/foo").is_absolute()` sonst fälschlich `false`.
pub fn is_remote_absolute(path: &Path) -> bool {
    path.to_str()
        .is_some_and(|text| text.starts_with('/') && !text.contains('\0'))
}

/// Prüft, ob ein Pfad entweder ein gültiger lokaler absoluter Pfad oder ein
/// absoluter virtueller Remote-POSIX-Pfad (`/…`) ist.
pub fn is_local_or_remote_absolute(path: &Path) -> bool {
    path.is_absolute() || is_remote_absolute(path)
}

/// Verbindet einen virtuellen Remote-POSIX-Pfad immer mit `/` (niemals mit `\` auf Windows).
pub fn join_remote_path(base: &Path, child: &str) -> PathBuf {
    let base_str = base.to_string_lossy();
    let trimmed = base_str.trim_end_matches('/');
    if trimmed.is_empty() {
        PathBuf::from(format!("/{child}"))
    } else {
        PathBuf::from(format!("{trimmed}/{child}"))
    }
}

/// Virtuelle Pfade vergleichen Backslashes als Namensteil.
pub(crate) fn file_path_within(path: &Path, root: &Path) -> bool {
    if !path.is_absolute() && is_remote_absolute(path) {
        return path
            .to_str()
            .zip(root.to_str())
            .is_some_and(|(path, root)| {
                root == "/"
                    || path == root
                    || path
                        .strip_prefix(root)
                        .is_some_and(|tail| tail.starts_with('/'))
            });
    }
    path.starts_with(root)
}

/// Windows-Pfadmethoden würden einen wörtlichen Backslash als Trenner behandeln.
pub(crate) fn remote_parent_name(path: &Path) -> Option<(&Path, &str)> {
    let (parent, name) = path.to_str()?.rsplit_once('/')?;
    if name.is_empty() {
        return None;
    }
    let parent = Path::new(if parent.is_empty() { "/" } else { parent });
    Some((parent, name))
}

/// Behandelt einen virtuellen Remote-Pfad auch auf Windows als POSIX-Pfad.
pub(crate) fn file_parent(path: &Path) -> Option<&Path> {
    if !path.is_absolute() && is_remote_absolute(path) {
        remote_parent_name(path).map(|(parent, _)| parent)
    } else {
        path.parent()
    }
}

/// Entfernt das Win32-Verbatim-Präfix (`\\?\` / `\\?\UNC\`) für konsistente Anzeige
/// und Präfixvergleiche. Auf Unix eine unveränderte Kopie.
pub fn strip_windows_verbatim_prefix(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        // Pfade aus CF_HDROP und NTFS können ungepaarte Surrogate enthalten.
        // Ein Ersatzzeichen würde hier eine andere Datei bezeichnen.
        let raw: Vec<_> = path.as_os_str().encode_wide().collect();
        if let Some(unc) = raw.strip_prefix(&r"\\?\UNC\".encode_utf16().collect::<Vec<_>>()[..]) {
            let units: Vec<_> = r"\\".encode_utf16().chain(unc.iter().copied()).collect();
            return std::ffi::OsString::from_wide(&units).into();
        }
        if matches!(path.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::VerbatimDisk(_)))
        {
            let rest = &raw[4..];
            return std::ffi::OsString::from_wide(rest).into();
        }
    }
    path.to_path_buf()
}

/// CF_HDROP enthält native Pfade. Ein Umweg über Datei-URIs würde UNC-Hosts
/// wie fremde Datei-URIs behandeln und könnte einen Namen verändern.
/// Nur eine als Ganzes verlustfrei darstellbare Auswahl weitergeben.
#[cfg(windows)]
pub fn windows_clipboard_paths<'a>(
    paths: impl Iterator<Item = &'a Path>,
    max_files: usize,
    max_bytes: usize,
) -> Option<Vec<String>> {
    use std::collections::HashSet;
    use std::path::Prefix;
    let mut seen = HashSet::new();
    let mut bytes = 0usize;
    let mut result = Vec::new();
    for (index, path) in paths.enumerate() {
        let path = strip_windows_verbatim_prefix(path);
        let text = path.to_str()?;
        bytes = bytes.saturating_add(text.len());
        if index >= max_files
            || bytes > max_bytes
            || text.contains('\0')
            || !path.is_absolute()
            || path.parent().is_none()
            || !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::UNC(_, _)))
            || path.components().any(|c| match c {
                Component::Normal(name) => name
                    .to_str()
                    .is_none_or(|s| validate_windows_file_name(s).is_err()),
                Component::ParentDir | Component::CurDir => true,
                _ => false,
            })
        {
            return None;
        }
        if seen.insert(text.to_owned()) {
            result.push(text.to_owned());
        }
    }
    if result.is_empty() {
        return None;
    }
    Some(result)
}

/// Prüft einen einzelnen Dateinamen gegen reservierte Windows-Gerätenamen,
/// verbotene Zeichen, ADS-Doppelpunkte und abschließende Punkte/Leerzeichen.
/// Nur für lokale Windows-Ziele verwenden — Remote-POSIX-Server behalten ihre
/// eigenen Namensregeln.
pub fn validate_windows_file_name(name: &str) -> io::Result<()> {
    if name.is_empty() || matches!(name, "." | "..") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr(
                "Dateiname darf nicht leer, „.“ oder „..“ sein",
                "File name must not be empty, \".\", or \"..\"",
            ),
        ));
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("Windows file name must not end with a dot or space: \"{name}\"")
            } else {
                format!("Windows-Dateiname darf nicht auf Punkt oder Leerzeichen enden: „{name}“")
            },
        ));
    }
    if name.chars().any(|ch| {
        ch.is_control() || matches!(ch, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
    }) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("File name contains a character not allowed on Windows: \"{name}\"")
            } else {
                format!("Dateiname enthält ein unter Windows unzulässiges Zeichen: „{name}“")
            },
        ));
    }
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("File name is a reserved Windows device name: \"{name}\"")
            } else {
                format!("Dateiname ist ein reservierter Windows-Gerätename: „{name}“")
            },
        ));
    }
    Ok(())
}

/// Prüft einen internen Plan-/Manifestpfad als echte Folge normaler relativer
/// Komponenten. Leere, absolute, Eltern- und Plattformpräfix-Pfade sind verboten.
/// Die Komponentenprüfung ist keine byteweise Kanonisierung: Rust normalisiert
/// interne `./`-Abschnitte und mehrfache Trenner, erhält aber jedes `..`.
pub(crate) fn validate_relative_path(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty()
        || path.is_absolute()
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            if is_en() {
                format!("Unsafe relative path: {}", path.display())
            } else {
                format!("Unsicherer relativer Pfad: {}", path.display())
            },
        ));
    }
    Ok(())
}

/// Hängt erst nach vollständiger Komponentenprüfung an eine gebundene Wurzel an.
pub(crate) fn checked_join(root: &Path, relative: impl AsRef<Path>) -> io::Result<PathBuf> {
    let relative = relative.as_ref();
    if !root.is_absolute() && is_remote_absolute(root) {
        return Ok(join_remote_path(root, &relative_path_string(relative)?));
    }
    validate_relative_path(relative)?;
    Ok(root.join(relative))
}

/// Validiert einen relativen Pfad und wandelt ihn verlustfrei in den kanonischen
/// `/`-getrennten Stringvertrag für JSON-Manifeste, Plan-Digests und Ausschlussmuster um.
pub(crate) fn relative_path_string(path: &Path) -> io::Result<String> {
    validate_relative_path(path)?;
    let mut parts = Vec::new();
    for component in path.components() {
        let Component::Normal(segment) = component else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!("Unsafe relative path: {}", path.display())
                } else {
                    format!("Unsicherer relativer Pfad: {}", path.display())
                },
            ));
        };
        let text = segment.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                if is_en() {
                    format!("Relative path is not valid UTF-8: {}", path.display())
                } else {
                    format!("Relativer Pfad ist kein gültiges UTF-8: {}", path.display())
                },
            )
        })?;
        parts.push(text);
    }
    Ok(parts.join("/"))
}

fn expand_home_path_with(path: &Path, home: Option<&OsStr>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    if path == Path::new("~") {
        return PathBuf::from(home);
    }
    match path.strip_prefix(Path::new("~")) {
        Ok(rest) if !rest.as_os_str().is_empty() => PathBuf::from(home).join(rest),
        _ => path.to_path_buf(),
    }
}

/// Weist einen Pfad ab, der eine `..`-Komponente enthält.
///
/// Die Sandbox-Schranken lösen einen Zielpfad über den nächsten **vorhandenen**
/// Vorfahren auf und verwerfen den Rest. Ein `..` nach einer noch nicht
/// existierenden Komponente käme dadurch ungeprüft durch: Bei
/// `<sandbox>/fehlt/../../draussen.txt` ist der nächste vorhandene Vorfahre die
/// Sandbox selbst, und sobald `fehlt` später entsteht, zeigt derselbe Pfad nach
/// draußen. Ein rechtmäßiges Ziel braucht nie ein `..`; die Prüfung sitzt deshalb
/// vor der Auflösung und gilt für beide Schranken gleichermaßen.
pub(crate) fn reject_parent_traversal(
    target: &Path,
    describe: impl FnOnce() -> String,
) -> io::Result<()> {
    if target
        .components()
        .any(|component| matches!(component, Component::ParentDir))
    {
        return Err(crate::error::coded_error(
            io::ErrorKind::PermissionDenied,
            crate::error::ErrorCode::SandboxViolation,
            describe(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expandiert_nur_eigenes_home_kuerzel() {
        let home = OsStr::new("/home/tester");
        assert_eq!(
            expand_home_path_with(Path::new("~"), Some(home)),
            PathBuf::from("/home/tester")
        );
        assert_eq!(
            expand_home_path_with(Path::new("~/Daten/Plan"), Some(home)),
            PathBuf::from("/home/tester/Daten/Plan")
        );
        assert_eq!(
            expand_home_path_with(Path::new("~archiv"), Some(home)),
            PathBuf::from("~archiv")
        );
        assert_eq!(
            expand_home_path_with(Path::new("relativ/Datei"), Some(home)),
            PathBuf::from("relativ/Datei")
        );
    }

    #[test]
    fn fehlendes_home_laesst_eingabe_unveraendert() {
        assert_eq!(
            expand_home_path_with(Path::new("~/Daten"), None),
            PathBuf::from("~/Daten")
        );
    }

    #[test]
    fn relativer_join_blockt_traversal_und_punktpfade() {
        let root = Path::new("/sicher");
        assert_eq!(
            checked_join(root, Path::new("unter/datei")).unwrap(),
            PathBuf::from("/sicher/unter/datei")
        );
        for unsafe_path in ["", "/absolut", "../raus", "./mehrdeutig", "a/../../raus"] {
            assert!(checked_join(root, Path::new(unsafe_path)).is_err());
        }
    }

    #[test]
    fn erkennt_unix_und_windows_dateisystemwurzeln() {
        for root in [
            "/",
            r"C:\",
            r"d:\",
            r"\\?\C:\",
            r"\\server\share",
            r"\\server\share\",
            r"\\?\UNC\server\share\",
        ] {
            assert!(is_filesystem_root(Path::new(root)), "{root}");
        }
        for non_root in [
            "/tmp",
            r"C:\Users",
            r"\\?\C:\Users",
            r"\\server\share\ordner",
        ] {
            assert!(!is_filesystem_root(Path::new(non_root)), "{non_root}");
        }
    }

    #[test]
    fn virtuelle_remote_pfade_bleiben_posix_getrennt() {
        assert!(is_remote_absolute(Path::new("/")));
        assert!(is_remote_absolute(Path::new("/daten/ordner")));
        assert!(!is_remote_absolute(Path::new("relativ")));
        assert_eq!(
            join_remote_path(Path::new("/"), "datei.txt"),
            PathBuf::from("/datei.txt")
        );
        assert_eq!(
            join_remote_path(Path::new("/daten"), "datei.txt"),
            PathBuf::from("/daten/datei.txt")
        );
        assert_eq!(
            join_remote_path(Path::new("/daten/"), "datei.txt"),
            PathBuf::from("/daten/datei.txt")
        );
    }

    #[test]
    fn windows_dateinamen_sperren_reservierte_namen_ads_und_sonderzeichen() {
        for ok in ["bericht.txt", "Überblick 2026", "con2.txt", ".hidden"] {
            assert!(validate_windows_file_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "CON",
            "con.txt",
            "NUL",
            "nul.tar.gz",
            "COM1",
            "lpt9.log",
            "datei.txt.",
            "datei ",
            "a:stream",
            "a\\b",
            "a/b",
            "a?b",
            "a*b",
            "a<b",
            "a|b",
            "a\"b",
        ] {
            assert!(validate_windows_file_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn relative_path_string_nutzt_immer_posix_trenner() {
        let rel = PathBuf::from("ordner").join("unter").join("datei.txt");
        assert_eq!(
            relative_path_string(&rel).unwrap(),
            "ordner/unter/datei.txt"
        );
    }

    #[cfg(unix)]
    #[test]
    fn manifest_string_ist_nie_verlustbehaftet() {
        use std::os::unix::ffi::OsStrExt;

        let path = Path::new(OsStr::from_bytes(b"ungueltig-\xff"));
        assert!(relative_path_string(path).is_err());
    }
}
