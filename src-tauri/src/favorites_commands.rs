//! Tauri-Commands für die Schnellzugriff-Favoriten.

use std::path::PathBuf;
use std::sync::{Arc, LazyLock};

use doppeldecker_core::i18n::tr;
use doppeldecker_core::{Favorite, FavoriteProvider};
use tauri::async_runtime::Mutex;

use crate::{app_config_dir, AppError};

static FAVORITES_IO: LazyLock<Arc<Mutex<()>>> = LazyLock::new(|| Arc::new(Mutex::new(())));

/// Pfad der Favoriten-Ablage im App-Konfigurationsordner.
fn favorites_store(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    let dir = app_config_dir(app)?;
    Ok(dir.join("favorites.json"))
}

async fn run_favorites_io<T: Send + 'static>(
    action: impl FnOnce() -> Result<T, AppError> + Send + 'static,
) -> Result<T, AppError> {
    // Auch die Finder-Vorprüfung gehört zum Auftrag. Ein späterer Löschwunsch
    // muss nach dem Import wirksam werden, sonst könnte der Import ihn rückgängig machen.
    let guard = Arc::clone(&FAVORITES_IO).lock_owned().await;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = guard;
        action()
    })
    .await
    .map_err(|_| {
        AppError::new(
            "app",
            tr(
                "Worker für die Favoriten wurde unterbrochen",
                "Favorites worker was interrupted",
            ),
        )
    })?
}

async fn update_favorites(
    app: tauri::AppHandle,
    update: impl FnOnce(&mut Vec<Favorite>) -> bool + Send + 'static,
) -> Result<Vec<Favorite>, AppError> {
    run_favorites_io(move || {
        let store = favorites_store(&app)?;
        doppeldecker_core::favorites::update(&store, update).map_err(AppError::from)
    })
    .await
    .map(display_favorites)
}

fn display_favorites(favorites: Vec<Favorite>) -> Vec<Favorite> {
    let home = doppeldecker_core::path::home_dir_from_env().map(PathBuf::from);
    favorites
        .into_iter()
        .map(|mut favorite| {
            if favorite.provider != FavoriteProvider::Local {
                return favorite;
            }
            let path = std::path::Path::new(&favorite.path);
            // Nur die Vorgaben übersetzen. Gespeicherte Namen und Pfade bleiben
            // unverändert, auch nach einem Sprachwechsel des ganzen Programms.
            if Some(path) == home.as_deref()
                && matches!(favorite.name.as_str(), "Home" | "Benutzerordner")
            {
                favorite.name = tr("Benutzerordner", "Home").into();
            }
            #[cfg(target_os = "macos")]
            if path.file_name().and_then(|name| name.to_str()) == Some(favorite.name.as_str()) {
                // Finder liefert die Systemübersetzung auch bei ausdrücklich
                // englischer App. Die Standardfavoriten folgen der App-Sprache.
                if path.parent() == home.as_deref()
                    && matches!(
                        favorite.name.as_str(),
                        "Desktop" | "Documents" | "Downloads"
                    )
                {
                    favorite.name = match favorite.name.as_str() {
                        "Desktop" => tr("Schreibtisch", "Desktop"),
                        "Documents" => tr("Dokumente", "Documents"),
                        _ => "Downloads",
                    }
                    .into();
                } else if let Some(name) = crate::file_icons::folder_name(path) {
                    favorite.name = name;
                }
            }
            favorite
        })
        .collect()
}

/// Beim ersten Start den Benutzerordner und vorhandene Standardordner anbieten.
fn seed_favorites() -> Vec<Favorite> {
    let mut favorites = Vec::new();
    if let Some(home) = doppeldecker_core::path::home_dir_from_env() {
        let home = PathBuf::from(home);
        favorites.push(Favorite::local(
            tr("Benutzerordner", "Home"),
            home.to_string_lossy().into_owned(),
        ));
        for subdirectory in ["Desktop", "Documents", "Downloads"] {
            let path = home.join(subdirectory);
            if path.is_dir() {
                favorites.push(Favorite::local(
                    subdirectory,
                    path.to_string_lossy().into_owned(),
                ));
            }
        }
    }
    favorites
}

#[tauri::command]
pub(crate) async fn list_favorites(app: tauri::AppHandle) -> Result<Vec<Favorite>, AppError> {
    run_favorites_io(move || {
        let store = favorites_store(&app)?;
        doppeldecker_core::favorites::load_or_initialize(&store, &seed_favorites())
            .map(display_favorites)
            .map_err(AppError::from)
    })
    .await
}

#[tauri::command]
pub(crate) async fn add_favorite(
    app: tauri::AppHandle,
    name: String,
    path: String,
) -> Result<Vec<Favorite>, AppError> {
    update_favorites(app, move |favorites| {
        doppeldecker_core::favorites::add(favorites, &name, &path)
    })
    .await
}

#[tauri::command]
pub(crate) async fn add_remote_favorite(
    app: tauri::AppHandle,
    name: String,
    provider: FavoriteProvider,
    profile_id: String,
    path: String,
) -> Result<Vec<Favorite>, AppError> {
    if provider == FavoriteProvider::Local {
        return Err(AppError::new(
            "invalid_input",
            tr(
                "Remote-Favorit benötigt einen Remote-Provider",
                "Remote favorite requires a remote provider",
            ),
        ));
    }
    update_favorites(app, move |favorites| {
        doppeldecker_core::favorites::add_endpoint(
            favorites,
            &name,
            provider,
            Some(&profile_id),
            &path,
        )
    })
    .await
}

/// Reihenfolge per Drag-Sortierung der Seitenleiste ändern.
#[tauri::command]
pub(crate) async fn move_favorite(
    app: tauri::AppHandle,
    provider: FavoriteProvider,
    profile_id: Option<String>,
    path: String,
    index: usize,
) -> Result<Vec<Favorite>, AppError> {
    update_favorites(app, move |favorites| {
        doppeldecker_core::favorites::move_endpoint(
            favorites,
            provider,
            profile_id.as_deref(),
            &path,
            index,
        )
    })
    .await
}

/// Ergebnisbilanz eines Finder-Imports Richtung Frontend. Übersprungenes wird
/// gezählt statt verschwiegen, damit die Oberfläche es sichtbar bilanzieren kann.
#[derive(serde::Serialize)]
pub(crate) struct FinderImportSummary {
    /// Neuer Gesamtbestand der Favoriten (zum direkten Neu-Rendern).
    favorites: Vec<Favorite>,
    added: usize,
    skipped_existing: usize,
    skipped_missing: usize,
    skipped_hidden: usize,
    skipped_unreadable: usize,
}

/// Obergrenze für die Finder-Favoritendatei; echte Dateien sind wenige KiB groß.
#[cfg(any(target_os = "macos", all(test, unix)))]
const MAX_FINDER_FILE_BYTES: u64 = 8 * 1024 * 1024;

/// Sucht die Finder-Favoritendatei, neueste Formatvariante zuerst (macOS schreibt
/// je nach Version .sfl4, .sfl3 oder .sfl2 — alle mit derselben Grundstruktur).
#[cfg(target_os = "macos")]
fn finder_favorites_file(app: &tauri::AppHandle) -> Result<PathBuf, AppError> {
    use tauri::Manager;
    finder_favorites_file_at_home(&app.path().home_dir()?)
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn finder_favorites_file_at_home(home: &std::path::Path) -> Result<PathBuf, AppError> {
    let base = home.join("Library/Application Support/com.apple.sharedfilelist");
    for extension in ["sfl4", "sfl3", "sfl2"] {
        let candidate = base.join(format!(
            "com.apple.LSSharedFileList.FavoriteItems.{extension}"
        ));
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    Err(AppError::new(
        "app",
        tr(
            "Die Finder-Favoritendatei wurde nicht gefunden.",
            "The Finder favorites file was not found.",
        ),
    ))
}

#[cfg(any(target_os = "macos", all(test, unix)))]
fn read_finder_favorites_file(file: &std::path::Path) -> Result<Vec<u8>, AppError> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    // Genau EINMAL öffnen (ohne Symlinkfolgen) und Metadaten wie Inhalt vom
    // gehaltenen Handle lesen. Eine getrennte Pfadprüfung vor `fs::read`
    // ließe sich zwischen beiden Zugriffen durch Austausch oder Wachstum
    // unterlaufen (Symlink-Umlenkung, unbegrenztes Lesen).
    let mut options = std::fs::OpenOptions::new();
    // O_NONBLOCK verhindert schon beim Öffnen, dass ein nach der Auswahl
    // eingewechselter FIFO vor der Handle-Typprüfung auf einen Schreiber wartet.
    options
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let handle = match options.open(file) {
        Ok(handle) => handle,
        // macOS schützt diesen Ordner per TCC: ohne Festplattenvollzugriff
        // liefert das Öffnen „permission denied“. Dann klar sagen, was fehlt,
        // statt einen nackten I/O-Fehler zu zeigen.
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            return Err(AppError::new(
                "app",
                tr(
                    "macOS verweigert den Zugriff auf die Finder-Konfiguration. \
                     Bitte Doppeldecker unter Systemeinstellungen → Datenschutz & \
                     Sicherheit → Festplattenvollzugriff erlauben und erneut versuchen.",
                    "macOS denied access to the Finder configuration. \
                     Please grant Doppeldecker Full Disk Access under System Settings → \
                     Privacy & Security → Full Disk Access and try again.",
                ),
            ));
        }
        Err(error) => return Err(AppError::from(error)),
    };
    let metadata = handle.metadata().map_err(AppError::from)?;
    if !metadata.is_file() || metadata.len() > MAX_FINDER_FILE_BYTES {
        return Err(AppError::new(
            "app",
            tr(
                "Die Finder-Favoritendatei ist keine reguläre Datei oder unplausibel groß.",
                "The Finder favorites file is not a regular file or is unexpectedly large.",
            ),
        ));
    }
    // Höchstens Grenze + 1 Byte lesen: Wächst die Datei nach der Prüfung
    // weiter, wird das sichtbar abgelehnt statt unbegrenzt gepuffert.
    let mut bytes = Vec::new();
    handle
        .take(MAX_FINDER_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(AppError::from)?;
    if bytes.len() as u64 > MAX_FINDER_FILE_BYTES {
        return Err(AppError::new(
            "app",
            tr(
                "Die Finder-Favoritendatei ist keine reguläre Datei oder unplausibel groß.",
                "The Finder favorites file is not a regular file or is unexpectedly large.",
            ),
        ));
    }
    Ok(bytes)
}

/// Übernimmt die Ordner aus der Finder-Seitenleiste als Favoriten — rein additiv:
/// vorhandene Favoriten bleiben unverändert, Duplikate (nach Pfad) werden
/// übersprungen, entfernt wird nie etwas. Nur existierende Ordner werden
/// übernommen; im Finder ausgeblendete oder unlesbare Einträge werden gezählt.
#[tauri::command]
pub(crate) async fn import_finder_favorites(
    app: tauri::AppHandle,
) -> Result<FinderImportSummary, AppError> {
    run_favorites_io(move || import_finder_favorites_blocking(&app)).await
}

fn import_finder_favorites_blocking(
    app: &tauri::AppHandle,
) -> Result<FinderImportSummary, AppError> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = app;
        Err(AppError::new(
            "app",
            tr(
                "Finder-Favoriten gibt es nur auf macOS.",
                "Finder favorites are only available on macOS.",
            ),
        ))
    }
    #[cfg(target_os = "macos")]
    {
        let bytes = read_finder_favorites_file(&finder_favorites_file(app)?)?;
        let parsed = doppeldecker_core::finder_favorites::parse_favorite_items(&bytes)
            .map_err(AppError::from)?;

        let mut skipped_hidden = 0usize;
        let mut skipped_missing = 0usize;
        let mut candidates: Vec<Favorite> = Vec::new();
        for item in parsed.items {
            if item.hidden {
                skipped_hidden += 1;
                continue;
            }
            let path = std::path::Path::new(&item.path);
            // Nur real existierende Ordner werden Favoriten; Dateien und
            // verwaiste Einträge fallen sichtbar in die Bilanz.
            if !path.is_dir() {
                skipped_missing += 1;
                continue;
            }
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| item.path.clone());
            candidates.push(Favorite::local(name, item.path));
        }

        let mut added = 0usize;
        let mut skipped_existing = 0usize;
        let store = favorites_store(app)?;
        let favorites = doppeldecker_core::favorites::update(&store, |favorites| {
            let mut changed = false;
            for candidate in &candidates {
                if doppeldecker_core::favorites::add(favorites, &candidate.name, &candidate.path) {
                    added += 1;
                    changed = true;
                } else {
                    skipped_existing += 1;
                }
            }
            changed
        })
        .map_err(AppError::from)?;

        Ok(FinderImportSummary {
            favorites: display_favorites(favorites),
            added,
            skipped_existing,
            skipped_missing,
            skipped_hidden,
            skipped_unreadable: parsed.skipped_unreadable,
        })
    }
}

#[tauri::command]
pub(crate) async fn remove_favorite(
    app: tauri::AppHandle,
    provider: FavoriteProvider,
    profile_id: Option<String>,
    path: String,
) -> Result<Vec<Favorite>, AppError> {
    update_favorites(app, move |favorites| {
        doppeldecker_core::favorites::remove_endpoint(
            favorites,
            provider,
            profile_id.as_deref(),
            &path,
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaeterer_loeschwunsch_wird_nach_dem_import_verarbeitet() {
        use doppeldecker_core::favorites::{add, load, remove_endpoint, update};
        use std::future::Future;
        use std::sync::mpsc::channel;
        use std::task::{Context, Poll, Waker};
        use std::time::Duration;

        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("favorites.json");
        let (started_tx, started_rx) = channel();
        let (release_tx, release_rx) = channel();
        let import_store = store.clone();
        let import = tauri::async_runtime::spawn(run_favorites_io(move || {
            started_tx.send(()).unwrap();
            release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            update(&import_store, |favorites| add(favorites, "Fotos", "/fotos"))
                .map_err(AppError::from)
        }));
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let removal_store = store.clone();
        let mut remove = Box::pin(run_favorites_io(move || {
            update(&removal_store, |favorites| {
                remove_endpoint(favorites, FavoriteProvider::Local, None, "/fotos")
            })
            .map_err(AppError::from)
        }));
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(remove.as_mut().poll(&mut context), Poll::Pending));
        assert!(!store.exists());
        release_tx.send(()).unwrap();
        tauri::async_runtime::block_on(async {
            assert_eq!(import.await.unwrap().unwrap().len(), 1);
            assert!(remove.await.unwrap().is_empty());
        });
        assert!(load(&store).unwrap().is_empty());
    }

    #[test]
    fn default_home_name_follows_language_without_overwriting_custom_names() {
        use doppeldecker_core::i18n::{with_language, UiLang};
        let Some(home) = doppeldecker_core::path::home_dir_from_env().map(PathBuf::from) else {
            return;
        };
        let favorite = |name: &str| Favorite::local(name, home.to_string_lossy().into_owned());
        let shown = with_language(UiLang::En, || {
            display_favorites(vec![
                favorite("Benutzerordner"),
                favorite("Persönlich"),
                Favorite::local(
                    "Documents",
                    home.join("Documents").to_string_lossy().into_owned(),
                ),
            ])
        });
        assert_eq!(shown[0].name, "Home");
        assert_eq!(shown[1].name, "Persönlich");
        assert_eq!(shown[2].name, "Documents");
        let german = with_language(UiLang::De, || display_favorites(shown));
        assert_eq!(german[0].name, "Benutzerordner");
        #[cfg(target_os = "macos")]
        assert_eq!(german[2].name, "Dokumente");
    }

    #[test]
    fn favoriten_serialisieren_denselben_vertrag_wie_die_browserbruecke() {
        use crate::browser_commands::assert_wire_object;
        use serde_json::{json, to_value, Value};

        let wire: Value =
            serde_json::from_str(include_str!("../../tools/tests/favorite-wire.json")).unwrap();
        let providers = [
            FavoriteProvider::Local,
            FavoriteProvider::Sftp,
            FavoriteProvider::Ftps,
            FavoriteProvider::Webdav,
            FavoriteProvider::Smb,
        ];
        assert_eq!(to_value(providers).unwrap(), wire["providers"]);
        assert!(serde_json::from_value::<FavoriteProvider>(json!("SFTP")).is_err());
        let local = Favorite::local("Dokumente", "/daten");
        let remote = Favorite {
            provider: FavoriteProvider::Sftp,
            profile_id: Some("profil".into()),
            ..local.clone()
        };
        let summary = FinderImportSummary {
            favorites: vec![local, remote],
            added: 1,
            skipped_existing: 1,
            skipped_missing: 0,
            skipped_hidden: 0,
            skipped_unreadable: 0,
        };
        let value = to_value(summary).unwrap();
        assert_wire_object(&value, &wire["finderImport"]);
        assert_wire_object(&value["favorites"][0], &wire["local"]);
        assert_wire_object(&value["favorites"][1], &wire["remote"]);
        assert_eq!(value["favorites"][1]["profile_id"], json!("profil"));
    }

    #[cfg(unix)]
    #[test]
    #[ignore = "nur im isolierten Gegenlauf nach Austausch der ausgewählten Testdatei"]
    fn finder_fifo_child() {
        let root = PathBuf::from(std::env::var_os("DOPPELDECKER_FINDER_FIFO_ROOT").unwrap());
        assert!(root
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("doppeldecker-finder-fifo-"));
        assert_eq!(
            std::fs::read(root.join("marker")).unwrap(),
            b"finder-fifo-v1"
        );
        let selected = std::fs::read_to_string(root.join("selected")).unwrap();
        let selected = PathBuf::from(selected);
        assert!(selected.starts_with(&root));
        std::fs::write(root.join("ready"), b"ready").unwrap();
        assert_eq!(
            read_finder_favorites_file(&selected).unwrap_err().code,
            "app"
        );
    }

    #[cfg(unix)]
    #[test]
    fn qa_local_finder_austausch_durch_fifo_blockiert_nicht() {
        use std::os::unix::ffi::OsStrExt;
        use std::process::{Child, Command, Stdio};
        use std::time::{Duration, Instant};
        struct ChildGuard(Child);
        impl Drop for ChildGuard {
            fn drop(&mut self) {
                if self.0.try_wait().ok().flatten().is_none() {
                    let _ = self.0.kill();
                    let _ = self.0.wait();
                }
            }
        }
        let area = tempfile::Builder::new()
            .prefix("doppeldecker-finder-fifo-")
            .tempdir()
            .unwrap();
        std::fs::write(area.path().join("marker"), b"finder-fifo-v1").unwrap();
        let base = area
            .path()
            .join("Library/Application Support/com.apple.sharedfilelist");
        std::fs::create_dir_all(&base).unwrap();
        let path = base.join("com.apple.LSSharedFileList.FavoriteItems.sfl4");
        let original = b"kuenstliche Finder-Testdatei";
        std::fs::write(&path, original).unwrap();
        let selected = finder_favorites_file_at_home(area.path()).unwrap();
        assert_eq!(selected, path);
        assert_eq!(read_finder_favorites_file(&selected).unwrap(), original);
        let preserved = base.join("preserved-original");
        std::fs::rename(&selected, &preserved).unwrap();
        let fifo = std::ffi::CString::new(selected.as_os_str().as_bytes()).unwrap();
        // SAFETY: fifo hält den nullterminierten Pfad bis mkfifo zurückkehrt.
        let created = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
        assert_eq!(created, 0);
        std::fs::write(area.path().join("selected"), selected.to_str().unwrap()).unwrap();
        let name = "favorites_commands::tests::finder_fifo_child";
        let binary = std::env::current_exe().unwrap();
        let list = Command::new(&binary)
            .args(["--list", "--exact", name])
            .output()
            .unwrap();
        assert!(list.status.success());
        assert_eq!(
            String::from_utf8(list.stdout)
                .unwrap()
                .lines()
                .filter(|line| *line == format!("{name}: test"))
                .count(),
            1
        );
        let mut child = ChildGuard(
            Command::new(binary)
                .args(["--exact", name, "--ignored"])
                .env("DOPPELDECKER_FINDER_FIFO_ROOT", area.path())
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let startup = Instant::now() + Duration::from_secs(15);
        while !area.path().join("ready").exists() {
            if child.0.try_wait().unwrap().is_some() {
                assert!(
                    area.path().join("ready").exists(),
                    "FIFO-Kind endete vor seiner Lesebereitschaft"
                );
                break;
            }
            assert!(Instant::now() < startup, "FIFO-Kind wurde nicht bereit");
            std::thread::sleep(Duration::from_millis(5));
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        let status = loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break Some(status);
            }
            if Instant::now() >= deadline {
                break None;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(std::fs::read(preserved).unwrap(), original);
        assert!(
            status.is_some_and(|status| status.success()),
            "Finder-Leser blockiert nach dem Austausch an einem FIFO ohne Schreiber"
        );
    }
}
