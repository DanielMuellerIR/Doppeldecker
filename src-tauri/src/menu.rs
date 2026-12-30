use crate::desktop_settings::ResolvedLanguage;

fn shortcut_label(
    label: &str,
    macos: &str,
    other_de: &str,
    other_en: &str,
    lang: ResolvedLanguage,
) -> String {
    let shortcut = if cfg!(target_os = "macos") {
        macos
    } else if lang == ResolvedLanguage::En {
        other_en
    } else {
        other_de
    };
    format!("{label}  ({shortcut})")
}

#[inline]
fn tr(lang: ResolvedLanguage, de: &'static str, en: &'static str) -> &'static str {
    match lang {
        ResolvedLanguage::De => de,
        ResolvedLanguage::En => en,
    }
}

/// Datei- und Pane-Einträge senden ihre `id` als `menu`-Event ans Frontend.
/// Fensteraktionen werden nativ behandelt und behalten ihre Close-/Exitprüfung.
/// Vordefinierte Einträge bringen ihr natives Verhalten selbst mit.
pub(crate) fn build_menu<R: tauri::Runtime>(
    app: &tauri::AppHandle<R>,
    lang: ResolvedLanguage,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{AboutMetadata, MenuBuilder, SubmenuBuilder};

    let about = AboutMetadata {
        name: Some("Doppeldecker".into()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        ..Default::default()
    };

    let app_menu = SubmenuBuilder::new(app, "Doppeldecker")
        .about(Some(about))
        .separator()
        .text(
            "preferences",
            shortcut_label(
                tr(lang, "Einstellungen …", "Settings…"),
                "⌘,",
                "Strg+,",
                "Ctrl+,",
                lang,
            ),
        )
        .separator()
        .text(
            "check_updates",
            tr(lang, "Nach Updates suchen …", "Check for Updates…"),
        )
        .separator();
    #[cfg(target_os = "macos")]
    let app_menu = app_menu.hide().quit();
    #[cfg(not(target_os = "macos"))]
    let app_menu = app_menu.item(
        &tauri::menu::MenuItemBuilder::with_id("quit", tr(lang, "Beenden", "Quit"))
            .accelerator("Ctrl+Q")
            .build(app)?,
    );
    let app_menu = app_menu.build()?;

    // Datei- und Pane-Kürzel liegen im Frontend, damit Menü und Tastatur sich
    // nicht doppelt auslösen. Reine Fensteraktionen behandelt das native Menü.
    let file = SubmenuBuilder::new(app, tr(lang, "Datei", "File"))
        .text(
            "open",
            shortcut_label(tr(lang, "Öffnen", "Open"), "⌘↓", "Strg+↓", "Ctrl+↓", lang),
        )
        .text(
            "information",
            shortcut_label(
                tr(lang, "Informationen", "Get Info"),
                "⌘I",
                "Strg+I",
                "Ctrl+I",
                lang,
            ),
        )
        .text("file_preview", tr(lang, "Vorschau  (F3)", "Preview  (F3)"))
        .text(
            "compare_files",
            tr(lang, "Dateien vergleichen", "Compare Files"),
        )
        .text(
            "checksum_compare",
            tr(lang, "Prüfsummen vergleichen …", "Compare Checksums…"),
        )
        .separator()
        .text(
            "new_folder",
            shortcut_label(
                tr(lang, "Neuer Ordner", "New Folder"),
                "⌘⇧N",
                "Strg+Umschalt+N",
                "Ctrl+Shift+N",
                lang,
            ),
        )
        .separator()
        .text("files_copy", tr(lang, "Dateien kopieren", "Copy Files"))
        .text("files_paste", tr(lang, "Dateien einfügen", "Paste Files"));
    #[cfg(not(target_os = "macos"))]
    let file = file.text("files_cut", tr(lang, "Dateien ausschneiden", "Cut Files"));
    #[cfg(target_os = "macos")]
    let file = file.text(
        "files_move",
        tr(
            lang,
            "Dateien hierher bewegen  (⌥⌘V)",
            "Move Files Here  (⌥⌘V)",
        ),
    );
    let file = file.separator().text(
        "trash",
        shortcut_label(
            tr(lang, "Löschen …", "Delete…"),
            "⌘⌫",
            "Strg+Rücktaste",
            "Ctrl+Backspace",
            lang,
        ),
    );
    // Nur macOS hat einen Finder; auf Linux gäbe der Eintrag keinen Sinn.
    #[cfg(target_os = "macos")]
    let file = file.separator().text(
        "import_finder_favorites",
        tr(
            lang,
            "Finder-Favoriten übernehmen",
            "Import Finder Favorites",
        ),
    );
    let file = file.build()?;

    let edit = SubmenuBuilder::new(app, tr(lang, "Bearbeiten", "Edit"))
        .text(
            "file_history",
            tr(
                lang,
                "Dateiaktionen rückgängig machen …",
                "Undo File Actions…",
            ),
        )
        .separator()
        .undo()
        .redo()
        .separator()
        .cut()
        .copy()
        .paste()
        .select_all();
    #[cfg(target_os = "macos")]
    let edit = edit.separator().text(
        "paste_move",
        tr(
            lang,
            "Dateien hierher bewegen  (⌥⌘V)",
            "Move Files Here  (⌥⌘V)",
        ),
    );
    let edit = edit.build()?;

    let view = SubmenuBuilder::new(app, tr(lang, "Darstellung", "View"))
        .text(
            "commands",
            shortcut_label(
                tr(lang, "Befehl suchen …", "Find Command…"),
                "⌘⇧K",
                "Strg+Umschalt+K",
                "Ctrl+Shift+K",
                lang,
            ),
        )
        .text(
            "help_topics",
            tr(
                lang,
                "Hilfe und Tastenkürzel  (F1)",
                "Help and Shortcuts  (F1)",
            ),
        )
        .separator()
        .text(
            "sidebar",
            tr(lang, "Seitenleiste ein/aus", "Toggle Sidebar"),
        )
        .text(
            "compare_folders",
            tr(lang, "Ordner vergleichen", "Compare Folders"),
        )
        .text(
            "link_folders",
            tr(lang, "Navigation koppeln/lösen", "Toggle Linked Navigation"),
        )
        .text(
            "save_pair",
            tr(lang, "Ordnerpaar speichern …", "Save Folder Pair…"),
        )
        .text(
            "view_options",
            shortcut_label(
                tr(lang, "Darstellungsoptionen …", "View Options…"),
                "⌘J",
                "Strg+J",
                "Ctrl+J",
                lang,
            ),
        )
        .separator()
        .text(
            "inspector",
            shortcut_label(
                tr(lang, "Inspektor ein/aus", "Toggle Inspector"),
                "⌘⇧P",
                "Strg+Umschalt+P",
                "Ctrl+Shift+P",
                lang,
            ),
        )
        .text(
            "quick_filter",
            shortcut_label(
                tr(lang, "Aktuellen Ordner filtern", "Filter Current Folder"),
                "⌘F",
                "Strg+F",
                "Ctrl+F",
                lang,
            ),
        )
        .separator()
        .text(
            "theme_auto",
            tr(lang, "Darstellung: Automatisch", "Appearance: Automatic"),
        )
        .text(
            "theme_light",
            tr(lang, "Darstellung: Hell", "Appearance: Light"),
        )
        .text(
            "theme_dark",
            tr(lang, "Darstellung: Dunkel", "Appearance: Dark"),
        )
        .separator()
        // Reine Anzeigewahl: dieselben rohen Bytes, andere Schreibweise. Die
        // Voreinstellung setzt das Frontend nach Plattform (macOS dezimal, Linux
        // binär); der Einstellungsdienst merkt jede Änderung prozessweit.
        .text(
            "units_decimal",
            tr(
                lang,
                "Größen: Dezimal (KB, MB, GB)",
                "Sizes: Decimal (KB, MB, GB)",
            ),
        )
        .text(
            "units_binary",
            tr(
                lang,
                "Größen: Binär (KiB, MiB, GiB)",
                "Sizes: Binary (KiB, MiB, GiB)",
            ),
        )
        .separator()
        .text(
            "toggle_hidden",
            shortcut_label(
                tr(lang, "Versteckte Dateien ein/aus", "Toggle Hidden Files"),
                "⌘⇧.",
                "Strg+Umschalt+.",
                "Ctrl+Shift+.",
                lang,
            ),
        )
        .text(
            "refresh",
            shortcut_label(
                tr(lang, "Aktualisieren", "Refresh"),
                "⌘R",
                "Strg+R",
                "Ctrl+R",
                lang,
            ),
        )
        .separator()
        .text("sort_name", tr(lang, "Sortieren nach Name", "Sort by Name"))
        .text(
            "sort_size",
            tr(lang, "Sortieren nach Größe", "Sort by Size"),
        )
        .text(
            "sort_date",
            tr(lang, "Sortieren nach Datum", "Sort by Date"),
        )
        .separator()
        .text("swap_panes", tr(lang, "Panes tauschen", "Swap Panes"))
        .build()?;

    // „Befehle" bündelt die Aktionen zwischen den Panes an einer festen Stelle.
    // Der Sync ist bewusst nur hier (und per Kürzel) erreichbar: Er öffnet einen
    // eigenen Modus mit Vorschau statt dauerhafter Kopfleisten-Steuerung.
    let commands = SubmenuBuilder::new(app, tr(lang, "Befehle", "Commands"))
        .text(
            "duplicate",
            shortcut_label(
                tr(lang, "Duplizieren", "Duplicate"),
                "⌘D",
                "Strg+D",
                "Ctrl+D",
                lang,
            ),
        )
        .text(
            "find_duplicates",
            tr(lang, "Duplikate suchen …", "Find Duplicates…"),
        )
        .text(
            "disk_usage",
            tr(lang, "Speicherplatz analysieren …", "Analyze Disk Usage…"),
        )
        .separator()
        .text(
            "archive_pack",
            tr(lang, "ZIP-Archiv erstellen …", "Create ZIP Archive…"),
        )
        .text(
            "archive_extract",
            tr(lang, "Archiv entpacken …", "Extract Archive…"),
        )
        .text(
            "archive_read",
            tr(lang, "Archivinhalt anzeigen …", "Inspect Archive…"),
        )
        .text(
            "copy_over",
            tr(
                lang,
                "Ins andere Pane kopieren  (F5)",
                "Copy to Other Pane  (F5)",
            ),
        )
        .text(
            "resumable_copy",
            tr(
                lang,
                "Dateiinhalt fortsetzbar kopieren",
                "Resumable File Copy",
            ),
        )
        .text(
            "move_over",
            tr(
                lang,
                "Ins andere Pane verschieben  (F6)",
                "Move to Other Pane  (F6)",
            ),
        )
        .text("rename", tr(lang, "Umbenennen  (F2)", "Rename  (F2)"))
        .text(
            "batch_rename",
            tr(lang, "Stapelumbenennen …", "Batch Rename…"),
        )
        .separator()
        .text(
            "sync_mode",
            shortcut_label(
                tr(lang, "Synchronisieren …", "Synchronize…"),
                "⇧⌘S",
                "Strg+Umschalt+S",
                "Ctrl+Shift+S",
                lang,
            ),
        )
        .build()?;

    let go = SubmenuBuilder::new(app, tr(lang, "Gehe zu", "Go"))
        .text(
            "back",
            shortcut_label(tr(lang, "Zurück", "Back"), "⌘[", "Strg+[", "Ctrl+[", lang),
        )
        .text(
            "forward",
            shortcut_label(tr(lang, "Vor", "Forward"), "⌘]", "Strg+]", "Ctrl+]", lang),
        )
        .text(
            "up",
            shortcut_label(
                tr(lang, "Übergeordneter Ordner", "Enclosing Folder"),
                "⌘↑",
                "Strg+↑",
                "Ctrl+↑",
                lang,
            ),
        )
        .separator()
        .text("home", tr(lang, "Benutzerordner", "Home"))
        .text(
            "goto",
            shortcut_label(
                tr(lang, "Gehe zu Ordner…", "Go to Folder…"),
                "⌘⇧G",
                "Strg+Umschalt+G",
                "Ctrl+Shift+G",
                lang,
            ),
        )
        .text(
            "saved_connections",
            shortcut_label(
                tr(lang, "Gespeicherte Verbindungen", "Saved Connections"),
                "⌘K",
                "Strg+K",
                "Ctrl+K",
                lang,
            ),
        )
        .separator()
        .text(
            "quarantine",
            tr(
                lang,
                "Frühere Versionen wiederherstellen…",
                "Restore Previous Versions…",
            ),
        )
        .text("recovery", tr(lang, "Wiederherstellung …", "Recovery…"))
        .build()?;

    let window = SubmenuBuilder::new(app, tr(lang, "Fenster", "Window"))
        .text(
            "new_window",
            shortcut_label(
                tr(lang, "Neues Fenster", "New Window"),
                "⌘N",
                "Strg+N",
                "Ctrl+N",
                lang,
            ),
        )
        .separator();
    #[cfg(target_os = "macos")]
    let window = window.minimize().separator().close_window();
    // Auf Linux und Windows verwenden eigene Einträge weiterhin die normalen Exitgates.
    #[cfg(not(target_os = "macos"))]
    let window = window
        .item(
            &tauri::menu::MenuItemBuilder::with_id(
                "minimize_window",
                tr(lang, "Minimieren", "Minimize"),
            )
            .accelerator("Ctrl+M")
            .build(app)?,
        )
        .separator()
        .item(
            &tauri::menu::MenuItemBuilder::with_id(
                "close_window",
                tr(lang, "Fenster schließen", "Close Window"),
            )
            .accelerator("Ctrl+W")
            .build(app)?,
        );
    let window = window.build()?;

    MenuBuilder::new(app)
        .item(&app_menu)
        .item(&file)
        .item(&edit)
        .item(&commands)
        .item(&view)
        .item(&go)
        .item(&window)
        .build()
}

pub(crate) fn handle_menu_event(app: &tauri::AppHandle, event: tauri::menu::MenuEvent) {
    use tauri::Manager;

    let id = event.id().0.as_str();
    #[cfg(not(target_os = "macos"))]
    if id == "quit" {
        app.exit(0);
        return;
    }
    // Menüaktionen gehören ausschließlich zum aktiven Fenster. Ein Rundruf
    // würde beispielsweise F5 in mehreren Panes zugleich auslösen.
    // Unser Helfer bindet das Webview-Ziel: Tauris gleichnamiger Fensterversand
    // erreicht dagegen alle Webviews des Prozesses.
    let target = app
        .webview_windows()
        .into_values()
        .find(|window| window.is_focused().unwrap_or(false))
        .or_else(|| app.get_webview_window("main"));
    if let Some(window) = target {
        #[cfg(not(target_os = "macos"))]
        match id {
            "minimize_window" => {
                let _ = window.minimize();
                return;
            }
            "close_window" => {
                let _ = window.close();
                return;
            }
            _ => {}
        }
        let _ = crate::emit_to_window(&window, "menu", id);
    } else if id == "new_window" {
        let _ = crate::window_commands::new_default_app_window(app);
    }
}

/// AppKit fragt auch bei Cmd-Q und regulären macOS-Beendenereignissen hier nach.
/// Der verwendete Tao-Delegate meldet bislang erst das unabwendbare WillTerminate;
/// die verhinderbare Tauri-Exitprüfung muss vorher erreicht werden.
#[cfg(target_os = "macos")]
pub(crate) fn install_native_exit_gate(app: &tauri::AppHandle) -> Result<(), crate::AppError> {
    use objc2::runtime::{AnyObject, ClassBuilder, Sel};
    use objc2::{sel, MainThreadMarker};
    use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
    use std::sync::OnceLock;

    static APP: OnceLock<tauri::AppHandle> = OnceLock::new();
    extern "C-unwind" fn should_terminate(
        _delegate: &AnyObject,
        _selector: Sel,
        _sender: &AnyObject,
    ) -> NSApplicationTerminateReply {
        if let Some(app) = APP.get() {
            app.exit(0);
        }
        NSApplicationTerminateReply::TerminateCancel
    }

    let mtm = MainThreadMarker::new().ok_or_else(|| {
        crate::AppError::new("app", "Native Exitprüfung benötigt den Hauptthread")
    })?;
    let delegate = NSApplication::sharedApplication(mtm)
        .delegate()
        .ok_or_else(|| crate::AppError::new("app", "Nativer App-Delegate fehlt"))?;
    let delegate_object: &AnyObject = (*delegate).as_ref();
    let parent = delegate_object.class();
    let mut builder = ClassBuilder::new(c"DoppeldeckerExitDelegate", parent)
        .ok_or_else(|| crate::AppError::new("app", "Native Exitklasse ist bereits registriert"))?;
    // SAFETY: applicationShouldTerminate: erwartet einen Delegate-Empfänger,
    // den Selektor und genau ein NSApplication-Argument. Die C-unwind-Funktion
    // nimmt die Objektargumente per Referenz und liefert NSApplicationTerminateReply.
    unsafe {
        builder.add_method(
            sel!(applicationShouldTerminate:),
            should_terminate as extern "C-unwind" fn(_, _, _) -> _,
        );
    }
    let class = builder.register();
    assert_eq!(class.instance_size(), parent.instance_size());
    APP.set(app.clone())
        .map_err(|_| crate::AppError::new("app", "Native Exitprüfung ist bereits gebunden"))?;
    // SAFETY: class ist die direkte Unterklasse der aktuellen Delegate-Klasse,
    // hat keine zusätzlichen Ivars und dieselbe geprüfte Instanzgröße. Die
    // einzige ersetzte Methode hat dieselbe ABI. Die Installation läuft einmalig
    // mit MainThreadMarker vor der Fenstererzeugung.
    let previous = unsafe { AnyObject::set_class(delegate_object, class) };
    assert!(std::ptr::eq(previous, parent));
    Ok(())
}
