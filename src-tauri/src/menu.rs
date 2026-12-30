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
    owner: &str,
) -> tauri::Result<tauri::menu::Menu<R>> {
    use tauri::menu::{AboutMetadata, MenuBuilder, SubmenuBuilder};

    // Tauri verteilt Menüereignisse prozessweit. Das Popup kann dem Webview
    // den Fokus nehmen, daher bindet die ID die Aktion an ihr Ursprungsfenster.
    let action = |id: &str| format!("{owner}:{id}");
    let about = AboutMetadata {
        name: Some("Doppeldecker".into()),
        version: Some(env!("CARGO_PKG_VERSION").into()),
        ..Default::default()
    };

    let app_menu = SubmenuBuilder::new(app, "Doppeldecker")
        .about(Some(about))
        .separator()
        .text(
            action("preferences"),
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
            action("check_updates"),
            tr(lang, "Nach Updates suchen …", "Check for Updates…"),
        )
        .separator();
    #[cfg(target_os = "macos")]
    let app_menu = app_menu.hide().quit();
    #[cfg(not(target_os = "macos"))]
    let app_menu = app_menu.text(
        action("quit"),
        tr(lang, "Beenden  (Strg+Q)", "Quit  (Ctrl+Q)"),
    );
    let app_menu = app_menu.build()?;

    // Datei- und Pane-Kürzel liegen im Frontend, damit Menü und Tastatur sich
    // nicht doppelt auslösen. Außerhalb von macOS gilt das auch für Fensterkürzel.
    let file = SubmenuBuilder::new(app, tr(lang, "Datei", "File"))
        .text(
            action("open"),
            shortcut_label(tr(lang, "Öffnen", "Open"), "⌘↓", "Strg+↓", "Ctrl+↓", lang),
        )
        .text(
            action("information"),
            shortcut_label(
                tr(lang, "Informationen", "Get Info"),
                "⌘I",
                "Strg+I",
                "Ctrl+I",
                lang,
            ),
        )
        .text(
            action("file_preview"),
            tr(lang, "Vorschau  (F3)", "Preview  (F3)"),
        )
        .text(
            action("compare_files"),
            tr(lang, "Dateien vergleichen", "Compare Files"),
        )
        .text(
            action("checksum_compare"),
            tr(lang, "Prüfsummen vergleichen …", "Compare Checksums…"),
        )
        .separator()
        .text(
            action("new_folder"),
            shortcut_label(
                tr(lang, "Neuer Ordner", "New Folder"),
                "⌘⇧N",
                "Strg+Umschalt+N",
                "Ctrl+Shift+N",
                lang,
            ),
        )
        .separator()
        .text(
            action("files_copy"),
            tr(lang, "Dateien kopieren", "Copy Files"),
        )
        .text(
            action("files_paste"),
            tr(lang, "Dateien einfügen", "Paste Files"),
        );
    #[cfg(not(target_os = "macos"))]
    let file = file.text(
        action("files_cut"),
        tr(lang, "Dateien ausschneiden", "Cut Files"),
    );
    #[cfg(target_os = "macos")]
    let file = file.text(
        action("files_move"),
        tr(
            lang,
            "Dateien hierher bewegen  (⌥⌘V)",
            "Move Files Here  (⌥⌘V)",
        ),
    );
    let file = file.separator().text(
        action("trash"),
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
        action("import_finder_favorites"),
        tr(
            lang,
            "Finder-Favoriten übernehmen",
            "Import Finder Favorites",
        ),
    );
    let file = file.build()?;

    let edit = SubmenuBuilder::new(app, tr(lang, "Bearbeiten", "Edit"))
        .text(
            action("file_history"),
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
        action("paste_move"),
        tr(
            lang,
            "Dateien hierher bewegen  (⌥⌘V)",
            "Move Files Here  (⌥⌘V)",
        ),
    );
    let edit = edit.build()?;

    let view = SubmenuBuilder::new(app, tr(lang, "Darstellung", "View"))
        .text(
            action("commands"),
            shortcut_label(
                tr(lang, "Befehl suchen …", "Find Command…"),
                "⌘⇧K",
                "Strg+Umschalt+K",
                "Ctrl+Shift+K",
                lang,
            ),
        )
        .text(
            action("help_topics"),
            tr(
                lang,
                "Hilfe und Tastenkürzel  (F1)",
                "Help and Shortcuts  (F1)",
            ),
        )
        .separator()
        .text(
            action("sidebar"),
            tr(lang, "Seitenleiste ein/aus", "Toggle Sidebar"),
        )
        .text(
            action("compare_folders"),
            tr(lang, "Ordner vergleichen", "Compare Folders"),
        )
        .text(
            action("link_folders"),
            tr(lang, "Navigation koppeln/lösen", "Toggle Linked Navigation"),
        )
        .text(
            action("save_pair"),
            tr(lang, "Ordnerpaar speichern …", "Save Folder Pair…"),
        )
        .text(
            action("view_options"),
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
            action("inspector"),
            shortcut_label(
                tr(lang, "Inspektor ein/aus", "Toggle Inspector"),
                "⌘⇧P",
                "Strg+Umschalt+P",
                "Ctrl+Shift+P",
                lang,
            ),
        )
        .text(
            action("quick_filter"),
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
            action("theme_auto"),
            tr(lang, "Darstellung: Automatisch", "Appearance: Automatic"),
        )
        .text(
            action("theme_light"),
            tr(lang, "Darstellung: Hell", "Appearance: Light"),
        )
        .text(
            action("theme_dark"),
            tr(lang, "Darstellung: Dunkel", "Appearance: Dark"),
        )
        .separator()
        // Reine Anzeigewahl: dieselben rohen Bytes, andere Schreibweise. Die
        // Voreinstellung setzt das Frontend nach Plattform (macOS dezimal, Linux
        // binär); der Einstellungsdienst merkt jede Änderung prozessweit.
        .text(
            action("units_decimal"),
            tr(
                lang,
                "Größen: Dezimal (KB, MB, GB)",
                "Sizes: Decimal (KB, MB, GB)",
            ),
        )
        .text(
            action("units_binary"),
            tr(
                lang,
                "Größen: Binär (KiB, MiB, GiB)",
                "Sizes: Binary (KiB, MiB, GiB)",
            ),
        )
        .separator()
        .text(
            action("toggle_hidden"),
            shortcut_label(
                tr(lang, "Versteckte Dateien ein/aus", "Toggle Hidden Files"),
                "⌘⇧.",
                "Strg+Umschalt+.",
                "Ctrl+Shift+.",
                lang,
            ),
        )
        .text(
            action("refresh"),
            shortcut_label(
                tr(lang, "Aktualisieren", "Refresh"),
                "⌘R",
                "Strg+R",
                "Ctrl+R",
                lang,
            ),
        )
        .separator()
        .text(
            action("sort_name"),
            tr(lang, "Sortieren nach Name", "Sort by Name"),
        )
        .text(
            action("sort_size"),
            tr(lang, "Sortieren nach Größe", "Sort by Size"),
        )
        .text(
            action("sort_date"),
            tr(lang, "Sortieren nach Datum", "Sort by Date"),
        )
        .separator()
        .text(
            action("swap_panes"),
            tr(lang, "Panes tauschen", "Swap Panes"),
        )
        .build()?;

    // „Befehle" bündelt die Aktionen zwischen den Panes an einer festen Stelle.
    // Der Sync ist bewusst nur hier (und per Kürzel) erreichbar: Er öffnet einen
    // eigenen Modus mit Vorschau statt dauerhafter Kopfleisten-Steuerung.
    let commands = SubmenuBuilder::new(app, tr(lang, "Befehle", "Commands"))
        .text(
            action("duplicate"),
            shortcut_label(
                tr(lang, "Duplizieren", "Duplicate"),
                "⌘D",
                "Strg+D",
                "Ctrl+D",
                lang,
            ),
        )
        .text(
            action("find_duplicates"),
            tr(lang, "Duplikate suchen …", "Find Duplicates…"),
        )
        .text(
            action("disk_usage"),
            tr(lang, "Speicherplatz analysieren …", "Analyze Disk Usage…"),
        )
        .separator()
        .text(
            action("archive_pack"),
            tr(lang, "ZIP-Archiv erstellen …", "Create ZIP Archive…"),
        )
        .text(
            action("archive_extract"),
            tr(lang, "Archiv entpacken …", "Extract Archive…"),
        )
        .text(
            action("archive_read"),
            tr(lang, "Archivinhalt anzeigen …", "Inspect Archive…"),
        )
        .text(
            action("copy_over"),
            tr(
                lang,
                "Ins andere Pane kopieren  (F5)",
                "Copy to Other Pane  (F5)",
            ),
        )
        .text(
            action("resumable_copy"),
            tr(
                lang,
                "Dateiinhalt fortsetzbar kopieren",
                "Resumable File Copy",
            ),
        )
        .text(
            action("move_over"),
            tr(
                lang,
                "Ins andere Pane verschieben  (F6)",
                "Move to Other Pane  (F6)",
            ),
        )
        .text(
            action("rename"),
            tr(lang, "Umbenennen  (F2)", "Rename  (F2)"),
        )
        .text(
            action("batch_rename"),
            tr(lang, "Stapelumbenennen …", "Batch Rename…"),
        )
        .separator()
        .text(
            action("sync_mode"),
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
            action("back"),
            shortcut_label(tr(lang, "Zurück", "Back"), "⌘[", "Strg+[", "Ctrl+[", lang),
        )
        .text(
            action("forward"),
            shortcut_label(tr(lang, "Vor", "Forward"), "⌘]", "Strg+]", "Ctrl+]", lang),
        )
        .text(
            action("up"),
            shortcut_label(
                tr(lang, "Übergeordneter Ordner", "Enclosing Folder"),
                "⌘↑",
                "Strg+↑",
                "Ctrl+↑",
                lang,
            ),
        )
        .separator()
        .text(action("home"), tr(lang, "Benutzerordner", "Home"))
        .text(
            action("goto"),
            shortcut_label(
                tr(lang, "Gehe zu Ordner…", "Go to Folder…"),
                "⌘⇧G",
                "Strg+Umschalt+G",
                "Ctrl+Shift+G",
                lang,
            ),
        )
        .text(
            action("saved_connections"),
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
            action("quarantine"),
            tr(
                lang,
                "Frühere Versionen wiederherstellen…",
                "Restore Previous Versions…",
            ),
        )
        .text(
            action("recovery"),
            tr(lang, "Wiederherstellung …", "Recovery…"),
        )
        .build()?;

    let window = SubmenuBuilder::new(app, tr(lang, "Fenster", "Window"))
        .text(
            action("new_window"),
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
        .text(
            action("minimize_window"),
            tr(lang, "Minimieren  (Strg+M)", "Minimize  (Ctrl+M)"),
        )
        .separator()
        .text(
            action("close_window"),
            tr(
                lang,
                "Fenster schließen  (Strg+W)",
                "Close Window  (Ctrl+W)",
            ),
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

#[tauri::command]
pub(crate) async fn show_app_menu(
    window: tauri::WebviewWindow,
    x: f64,
    y: f64,
) -> Result<(), crate::AppError> {
    use tauri::Manager;

    let app = window.app_handle();
    let menu = build_menu(
        app,
        crate::desktop_settings::active_language(app),
        window.label(),
    )
    .map_err(|error| crate::AppError::new("window", error.to_string()))?;
    window
        .popup_menu_at(&menu, tauri::LogicalPosition::new(x, y))
        .map_err(|error| crate::AppError::new("window", error.to_string()))
}

/// Wie beim Menüpunkt „Beenden“ prüft ExitRequested zuerst alle Fensterqueues.
#[tauri::command]
pub(crate) fn request_app_exit(app: tauri::AppHandle) {
    app.exit(0);
}

pub(crate) fn handle_menu_event(app: &tauri::AppHandle, event: tauri::menu::MenuEvent) {
    use tauri::Manager;

    let Some((owner, id)) = event.id().0.split_once(':') else {
        return;
    };
    #[cfg(not(target_os = "macos"))]
    if id == "quit" {
        request_app_exit(app.clone());
        return;
    }
    // Menüaktionen gehören ausschließlich zum aktiven Fenster. Ein Rundruf
    // würde beispielsweise F5 in mehreren Panes zugleich auslösen.
    // Unser Helfer bindet das Webview-Ziel: Tauris gleichnamiger Fensterversand
    // erreicht dagegen alle Webviews des Prozesses.
    let target = if owner.is_empty() {
        // Nur das macOS-Systemmenü hat kein eigenes Fenster.
        app.webview_windows()
            .into_values()
            .find(|window| window.is_focused().unwrap_or(false))
            .or_else(|| app.get_webview_window("main"))
    } else {
        app.get_webview_window(owner)
    };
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
    } else if owner.is_empty() && id == "new_window" {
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
