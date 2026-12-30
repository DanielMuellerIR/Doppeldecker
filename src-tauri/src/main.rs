// Doppeldecker — Desktop-Einstiegspunkt.
// `windows_subsystem`-Attribut: auf Windows kein Konsolenfenster (schadet mac/linux nicht).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app_commands;
mod app_support;
#[cfg(target_os = "linux")]
mod appimage_update;
mod archive_extract_commands;
mod archive_pack_commands;
mod archive_read_commands;
mod archive_upload_commands;
mod batch_rename_commands;
mod bidirectional_commands;
mod browser_commands;
mod cli_setup;
mod connection_state_commands;
mod content_sync_commands;
mod content_sync_sandbox;
mod desktop_settings;
mod directory_size_commands;
mod duplicate_commands;
mod favorites_commands;
mod file_analysis_commands;
mod file_clipboard;
mod file_commands;
mod file_history;
mod file_icons;
mod file_intents;
mod file_property_commands;
#[cfg(target_os = "macos")]
mod finder_comments_native;
mod forward_bidirectional_commands;
mod frontend_payload;
mod ftps_commands;
#[cfg(target_os = "linux")]
mod linux_feed;
mod local_sync_commands;
mod menu;
mod metadata_admin;
mod mutex;
mod name_search_commands;
mod network_discovery_commands;
mod normal_sync_commands;
mod operation_events;
mod pane_tabs;
mod preview_commands;
mod preview_stream;
mod provider_sync_commands;
mod quarantine_commands;
mod queue_commands;
mod queue_runtime;
mod read_endpoint;
mod remote_edit_commands;
mod saved_sync_jobs;
mod sftp_commands;
mod smb_commands;
mod storage_commands;
mod system_mount_commands;
mod update_commands;
mod webdav_commands;
mod window_commands;

use std::sync::atomic::Ordering;

#[cfg(test)]
use app_support::validate_sandbox_root;
pub(crate) use app_support::{
    app_config_dir, sandbox_root, AppError, MAX_DELETE_ENTRIES, MAX_DELETE_FRACTION,
};
pub(crate) use mutex::MutexExt;
pub(crate) use queue_runtime::require_absolute_remote_parent;
pub(crate) use queue_runtime::{
    begin_profile_transaction, create_remote_folder, emit_queue_snapshot, emit_to_window,
    emit_to_window_label, finish_operation, operation_queue, profile_transaction_owned_by,
    reserve_operation, start_queue_worker, take_pending_for_operation, window_data_file_name,
    with_app_extension, with_queue_extension, with_queue_extension_access, with_reserved_operation,
    AppState, WindowState,
};
use tauri::{Manager, WebviewWindowBuilder};

fn exit_message_target(app: &tauri::AppHandle) -> Option<tauri::WebviewWindow> {
    app.webview_windows()
        .into_values()
        .find(|window| window.is_focused().unwrap_or(false))
        .or_else(|| app.get_webview_window("main"))
        .or_else(|| app.webview_windows().into_values().next())
}

fn report_exit_blockers(app: &tauri::AppHandle, activity: &app_commands::ExitActivity) {
    let Some(target) = exit_message_target(app) else {
        return;
    };
    let active_windows = activity.active_windows.len();
    if active_windows > 0 {
        let reason = if active_windows == 1 {
            doppeldecker_core::i18n::tr(
                "Eine Dateioperation oder Bereinigung läuft noch.",
                "A file operation or cleanup is still running.",
            )
            .into()
        } else if doppeldecker_core::i18n::is_en() {
            format!("File operations are still running in {active_windows} windows.")
        } else {
            format!("In {active_windows} Fenstern laufen noch Dateioperationen.")
        };
        let _ = crate::emit_to_window(&target, "window-close-blocked", reason);
    }
    if activity.profile_transaction_active {
        let _ = crate::emit_to_window(
            &target,
            "window-close-blocked",
            doppeldecker_core::i18n::tr(
                "Ein Verbindungsprofil wird gerade sicher gespeichert.",
                "A connection profile is currently being saved securely.",
            ),
        );
    }
    if activity.cli_install_active {
        let _ = crate::emit_to_window(
            &target,
            "window-close-blocked",
            doppeldecker_core::i18n::tr(
                "Die Einrichtung des Terminalbefehls läuft noch.",
                "Terminal command setup is still running.",
            ),
        );
    }
}

fn remaining_open_windows(app: &tauri::AppHandle, state: &AppState) -> usize {
    count_remaining_window_labels(app.webview_windows().into_keys(), state)
}

fn count_remaining_window_labels(
    labels: impl IntoIterator<Item = String>,
    state: &AppState,
) -> usize {
    labels
        .into_iter()
        .filter(|label| !state.window(label).closing.load(Ordering::Acquire))
        .count()
}

/// Führt den sicherheitsrelevanten Start strikt vor der ersten Webview aus. Die
/// injizierten Schritte halten diese Reihenfolge auch ohne echte GUI testbar.
fn run_startup_steps<T>(
    acquire_process_lock: impl FnOnce() -> Result<(), AppError>,
    prepare_queues: impl FnOnce() -> Result<T, AppError>,
    build_main_window: impl FnOnce() -> Result<(), AppError>,
    show_recovery_windows: impl FnOnce(T),
) -> Result<(), AppError> {
    acquire_process_lock()?;
    let recovery = prepare_queues()?;
    build_main_window()?;
    show_recovery_windows(recovery);
    Ok(())
}

fn build_main_window(app: &tauri::AppHandle) -> Result<(), AppError> {
    let config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .ok_or_else(|| {
            AppError::new(
                "window",
                doppeldecker_core::i18n::tr(
                    "Die Hauptfensterkonfiguration fehlt",
                    "The main window configuration is missing",
                ),
            )
        })?;
    if config.create {
        return Err(AppError::new(
            "window",
            doppeldecker_core::i18n::tr(
                "Das Hauptfenster muss bis nach ProcessLock und Recovery deaktiviert bleiben",
                "The main window must remain disabled until after ProcessLock and recovery",
            ),
        ));
    }
    // `from_config` übernimmt URL, Größen und plattformspezifische Titelleiste aus
    // genau demselben Objekt, das früher das automatische Fenster erzeugte.
    let window = WebviewWindowBuilder::from_config(app, config)
        .map_err(|error| AppError::new("window", error.to_string()))?
        .decorations(cfg!(target_os = "macos"))
        .build()
        .map_err(|error| AppError::new("window", error.to_string()))?;
    if let Err(error) = desktop_settings::apply_window_icon(&window) {
        let _ = app_support::record_app_error(app, "Fenstericon", Some(&error.code));
    }
    window_commands::configure_platform_webview(&window);
    window_commands::apply_restored_geometry(&window);
    Ok(())
}

// Die Registrierung und der Test der Frontend-Namen verwenden dieselbe Liste.
macro_rules! with_frontend_commands {
    ($consumer:ident) => {
        $consumer! {
            menu::show_app_menu,
            menu::request_app_exit,
            window_commands::new_app_window,
            window_commands::take_window_start_state,
            window_commands::take_startup_queue_error,
            window_commands::take_startup_app_error,
            desktop_settings::desktop_preferences,
            desktop_settings::update_desktop_preferences,
            desktop_settings::sync_native_theme,
            desktop_settings::remember_window,
            desktop_settings::restored_pane_tabs,
            desktop_settings::restored_active_side,
            browser_commands::default_dirs,
            browser_commands::scan_dir,
            browser_commands::open_path,
            browser_commands::open_project_page,
            browser_commands::open_remote_snapshot,
            preview_commands::prepare_file_preview,
            preview_commands::inspect_file_information,
            preview_commands::release_file_preview,
            preview_commands::file_preview_range_failure,
            storage_commands::inspect_storage,
            storage_commands::cleanup_storage_cache,
            batch_rename_commands::prepare_batch_rename,
            metadata_admin::get_metadata_admin_status,
            metadata_admin::set_metadata_admin_service,
            metadata_admin::open_metadata_admin_settings,
            file_property_commands::change_file_permissions,
            file_property_commands::get_file_property_capabilities,
            file_property_commands::tags::get_file_finder_tags,
            file_property_commands::tags::change_file_finder_tags,
            file_property_commands::flags::get_file_flags,
            file_property_commands::flags::change_file_flag,
            file_property_commands::visibility::get_file_visibility,
            file_property_commands::visibility::change_file_visibility,
            file_property_commands::comments::get_file_finder_comments,
            file_property_commands::comments::change_file_finder_comments,
            file_property_commands::change_file_ownership,
            file_property_commands::cancel_file_property_edit,
            batch_rename_commands::execute_batch_rename,
            batch_rename_commands::cancel_batch_rename,
            batch_rename_commands::discard_batch_rename,
            remote_edit_commands::list_remote_edits,
            remote_edit_commands::save_remote_edit,
            remote_edit_commands::close_remote_edit,
            browser_commands::diff_tool_status,
            browser_commands::compare_files,
            system_mount_commands::list_system_mounts,
            system_mount_commands::eject_system_mount,
            network_discovery_commands::discover_network_services,
            file_analysis_commands::analyze_files_in_window,
            file_analysis_commands::cancel_file_analysis,
            name_search_commands::start_name_search,
            name_search_commands::cancel_name_search,
            name_search_commands::verify_name_search_hits,
            directory_size_commands::start_directory_sizes,
            directory_size_commands::cancel_directory_sizes,
            local_sync_commands::plan_sync,
            saved_sync_jobs::list_saved_sync_jobs,
            saved_sync_jobs::save_sync_job,
            normal_sync_commands::prepare_local_sync,
            normal_sync_commands::discard_local_sync,
            normal_sync_commands::enqueue_local_sync,
            normal_sync_commands::local_sync_queue_preview,
            content_sync_commands::prepare_content_sync,
            content_sync_commands::discard_content_sync,
            content_sync_commands::enqueue_content_sync,
            content_sync_commands::content_sync_queue_preview,
            content_sync_commands::approve_content_sync_queue_entry,
            content_sync_commands::acknowledge_directory_dacl_outcome,
            content_sync_commands::acknowledge_file_dacl_outcome,
            content_sync_commands::acknowledge_created_directory_dacl_outcome,
            normal_sync_commands::approve_local_sync_queue_entry,
            local_sync_commands::prepare_real_sync,
            local_sync_commands::discard_real_sync,
            local_sync_commands::run_real_sync,
            local_sync_commands::run_sync,
            queue_commands::cancel_sync,
            queue_commands::list_operation_queue,
            queue_commands::inspect_recovery,
            queue_commands::acknowledge_trash_journal,
            queue_commands::set_queue_paused,
            queue_commands::set_queue_stop_on_error,
            queue_commands::move_queue_entry,
            queue_commands::remove_queue_entry,
            queue_commands::discard_resumable_copy,
            queue_commands::dismiss_queue_failures,
            queue_commands::retry_queue_entry,
            queue_commands::discard_replan_required_queue_entry,
            queue_commands::close_failed_remote_edit_queue_entry,
            queue_commands::discard_queue_confirmation,
            queue_commands::acknowledge_legacy_webdav_delete,
            queue_commands::acknowledge_archive_extract_outcome,
            queue_commands::acknowledge_unclear_queue_outcome,
            queue_commands::approve_queue_entry,
            forward_bidirectional_commands::register_forward_bidirectional_pair,
            forward_bidirectional_commands::prepare_forward_bidirectional_sync,
            forward_bidirectional_commands::discard_forward_bidirectional_sync,
            forward_bidirectional_commands::enqueue_forward_bidirectional_sync,
            forward_bidirectional_commands::preview_forward_bidirectional_conflicts,
            forward_bidirectional_commands::forward_bidirectional_pair_status,
            forward_bidirectional_commands::finish_forward_bidirectional_pair_completion,
            forward_bidirectional_commands::forward_bidirectional_queue_preview,
            forward_bidirectional_commands::prepare_forward_bidirectional_queue_recovery,
            forward_bidirectional_commands::approve_forward_bidirectional_queue_entry,
            forward_bidirectional_commands::discard_forward_bidirectional_queue_preparation,
            forward_bidirectional_commands::finish_forward_bidirectional_queue_completion,
            bidirectional_commands::prepare_bidirectional_sync,
            bidirectional_commands::register_bidirectional_pair,
            bidirectional_commands::prepare_bidirectional_resume,
            bidirectional_commands::discard_bidirectional_recovery_preparation,
            bidirectional_commands::preview_bidirectional_conflicts,
            bidirectional_commands::discard_bidirectional_sync,
            bidirectional_commands::enqueue_bidirectional_sync,
            bidirectional_commands::run_bidirectional_sync,
            bidirectional_commands::approve_bidirectional_queue_entry,
            bidirectional_commands::prepare_bidirectional_rollback,
            bidirectional_commands::run_bidirectional_rollback,
            bidirectional_commands::finish_bidirectional_completion_recovery,
            provider_sync_commands::prepare_provider_sync,
            provider_sync_commands::discard_provider_sync,
            provider_sync_commands::run_provider_sync,
            provider_sync_commands::enqueue_provider_sync,
            provider_sync_commands::approve_provider_queue_entry,
            sftp_commands::discover_sftp_host_key,
            sftp_commands::list_sftp_agent_keys,
            sftp_commands::capture_connection_secret,
            sftp_commands::discard_connection_secret,
            sftp_commands::list_sftp_profiles,
            sftp_commands::save_sftp_profile,
            sftp_commands::remove_sftp_profile,
            sftp_commands::connect_sftp_profile,
            sftp_commands::scan_sftp_dir,
            sftp_commands::prepare_sftp_sync,
            sftp_commands::discard_sftp_sync,
            sftp_commands::run_sftp_sync,
            sftp_commands::enqueue_sftp_sync,
            sftp_commands::approve_sftp_queue_entry,
            sftp_commands::list_sftp_quarantine_runs,
            sftp_commands::list_sftp_quarantine_entries,
            sftp_commands::restore_sftp_quarantine_entry,
            sftp_commands::purge_sftp_quarantine_run,
            ftps_commands::discover_ftps_certificate,
            ftps_commands::verify_ftps_certificate,
            ftps_commands::list_ftps_profiles,
            ftps_commands::save_ftps_profile,
            ftps_commands::remove_ftps_profile,
            ftps_commands::connect_ftps_profile,
            ftps_commands::scan_ftps_dir,
            ftps_commands::prepare_ftps_sync,
            ftps_commands::discard_ftps_sync,
            ftps_commands::run_ftps_sync,
            ftps_commands::enqueue_ftps_sync,
            ftps_commands::approve_ftps_queue_entry,
            webdav_commands::discover_webdav_certificate,
            webdav_commands::list_webdav_profiles,
            webdav_commands::save_webdav_profile,
            webdav_commands::remove_webdav_profile,
            webdav_commands::connect_webdav_profile,
            webdav_commands::scan_webdav_dir,
            webdav_commands::prepare_webdav_sync,
            webdav_commands::discard_webdav_sync,
            webdav_commands::run_webdav_sync,
            webdav_commands::enqueue_webdav_sync,
            webdav_commands::approve_webdav_queue_entry,
            smb_commands::list_smb_profiles,
            smb_commands::discover_smb_server,
            smb_commands::save_smb_profile,
            smb_commands::remove_smb_profile,
            smb_commands::connect_smb_profile,
            smb_commands::scan_smb_dir,
            smb_commands::prepare_smb_sync,
            smb_commands::discard_smb_sync,
            smb_commands::run_smb_sync,
            smb_commands::enqueue_smb_sync,
            smb_commands::approve_smb_queue_entry,
            smb_commands::list_smb_quarantine_runs,
            smb_commands::list_smb_quarantine_entries,
            smb_commands::restore_smb_quarantine_entry,
            smb_commands::purge_smb_quarantine_run,
            local_sync_commands::safety_info,
            quarantine_commands::list_quarantine_runs,
            quarantine_commands::list_quarantine_entries,
            quarantine_commands::restore_quarantine_entry,
            quarantine_commands::quarantine_purge_phrase,
            quarantine_commands::purge_quarantine_run,
            quarantine_commands::list_provider_quarantine_runs,
            quarantine_commands::list_provider_quarantine_entries,
            quarantine_commands::restore_provider_quarantine_entry,
            quarantine_commands::purge_provider_quarantine_run,
            file_commands::check_conflicts,
            file_commands::check_local_file_operation,
            file_commands::check_provider_file_operation,
            file_commands::check_provider_delete,
            archive_extract_commands::prepare_archive_extract,
            archive_extract_commands::prepare_archive_extract_selection,
            archive_extract_commands::confirm_archive_extract,
            archive_extract_commands::discard_archive_extract,
            archive_pack_commands::prepare_archive_pack,
            archive_pack_commands::confirm_archive_pack,
            archive_pack_commands::discard_archive_pack,
            archive_upload_commands::generated_source_path,
            archive_read_commands::open_archive_read,
            archive_read_commands::list_archive_directory,
            archive_read_commands::preview_archive_entry,
            archive_read_commands::cancel_archive_read,
            archive_read_commands::close_archive_read,
            duplicate_commands::prepare_duplicate,
            duplicate_commands::confirm_duplicate,
            duplicate_commands::discard_duplicate,
            file_commands::copy_paths,
            file_commands::enqueue_resumable_copy,
            file_commands::cancel_resumable_copy_preparation,
            file_commands::move_paths,
            file_commands::enqueue_provider_file_operation,
            file_clipboard::write_file_clipboard,
            file_clipboard::read_file_clipboard,
            file_clipboard::clear_file_clipboard_if_unchanged,
            file_intents::enqueue_provider_file_intent,
            file_commands::enqueue_provider_delete,
            file_commands::trash_paths,
            file_commands::create_folder,
            file_commands::create_provider_folder,
            file_commands::provider_folder_contract,
            file_commands::rename_path,
            file_history::list_name_changes,
            file_history::undo_name_change,
            file_commands::rename_provider_path,
            file_commands::provider_rename_contract,
            favorites_commands::list_favorites,
            favorites_commands::add_favorite,
            favorites_commands::add_remote_favorite,
            favorites_commands::move_favorite,
            favorites_commands::remove_favorite,
            favorites_commands::import_finder_favorites,
            connection_state_commands::list_active_connections,
            connection_state_commands::disconnect_remote_profile,
            app_commands::app_version,
            file_icons::file_type_icons,
            file_icons::local_file_icons,
            app_commands::record_app_error,
            update_commands::check_for_update,
            update_commands::prepared_update_status,
            update_commands::install_update,
            cli_setup::cli_install_status,
            cli_setup::decline_cli_install,
            cli_setup::install_cli,
        }
    };
}

macro_rules! frontend_invoke_handler {
    ($($commands:tt)*) => {
        tauri::generate_handler![$($commands)*]
    };
}

#[cfg(test)]
mod ipc_signature_contract;

#[cfg(test)]
#[test]
fn ipc_registry_matches_the_frontend_command_manifest() {
    macro_rules! paths {
        ($($command:path),* $(,)?) => {
            [$(stringify!($command)),*]
        };
    }
    let mut registered = with_frontend_commands!(paths)
        .iter()
        .map(|path| path.rsplit("::").next().unwrap().trim())
        .collect::<Vec<_>>();
    registered.sort_unstable();
    let actual = ipc_signature_contract::derive(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/main.rs"),
        &with_frontend_commands!(paths),
    );
    let expected: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>> =
        serde_json::from_str(include_str!("../../tools/tests/tauri-command-args.json")).unwrap();
    for (command, signature) in &actual {
        assert_eq!(
            Some(&signature.arguments),
            expected.get(command),
            "IPC-Argumente für {command}"
        );
    }
    assert_eq!(
        expected.keys().map(String::as_str).collect::<Vec<_>>(),
        registered
    );
    let generated = ipc_signature_contract::response_types(&actual);
    let output =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../frontend/ipc-results.d.ts");
    if std::env::var("DOPPELDECKER_UPDATE_IPC_TYPES").as_deref() == Ok("1") {
        std::fs::write(&output, &generated).unwrap();
    }
    assert_eq!(std::fs::read_to_string(output).unwrap(), generated);
}

fn main() {
    if preview_commands::run_platform_preview_worker() {
        return;
    }
    // Schon Fehler beim Laden der Einstellungen oder Sperren der Queue
    // müssen ohne lesbare Sprachpräferenz in der Systemsprache erscheinen.
    desktop_settings::resolve_ui_language(
        desktop_settings::UiLanguage::Auto,
        desktop_settings::detect_system_ui_language().as_deref(),
    )
    .activate();
    let mut context = tauri::generate_context!();
    // Bei gesperrtem lokalem Listener bleiben Dateiarbeit und alle übrigen
    // Vorschauarten verfügbar. Nur die Playeransicht meldet den Fehler.
    let previews =
        preview_stream::Hub::start(&mut context.config_mut().app.security.csp).unwrap_or_default();
    tauri::Builder::default()
        .manage(previews)
        .on_page_load(|view, event| {
            if matches!(event.event(), tauri::webview::PageLoadEvent::Started) {
                view.state::<preview_stream::Hub>()
                    .release(view.label(), None);
            }
        })
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_menu_event(menu::handle_menu_event)
        .on_window_event(|window, event| {
            if matches!(event, tauri::WindowEvent::Destroyed) {
                window
                    .state::<preview_stream::Hub>()
                    .release(window.label(), None);
                window
                    .app_handle()
                    .state::<file_analysis_commands::FileAnalysisState>()
                    .cancel(window.label(), None);
                window
                    .app_handle()
                    .state::<archive_read_commands::ArchiveReadState>()
                    .destroy_window(window.label());
                window
                    .app_handle()
                    .state::<AppState>()
                    .name_searches
                    .cancel_window(window.label());
                window
                    .app_handle()
                    .state::<batch_rename_commands::BatchRenameState>()
                    .destroy(window.label());
                window
                    .app_handle()
                    .state::<AppState>()
                    .window(window.label())
                    .duplicate_preparation
                    .lock_recover()
                    .close();
                window
                    .app_handle()
                    .state::<AppState>()
                    .window(window.label())
                    .archive_pack_preparation
                    .lock_recover()
                    .close();
                window
                    .app_handle()
                    .state::<AppState>()
                    .window(window.label())
                    .archive_extract_preparation
                    .lock_recover()
                    .close();
                return;
            }
            let tauri::WindowEvent::CloseRequested { api, .. } = event else {
                return;
            };
            let app = window.app_handle();
            let app_state = app.state::<AppState>();
            let state = app_state.window(window.label());
            let _barrier = app_state.exit_barrier.lock_recover();
            state.closing.store(true, Ordering::Release);
            if cli_setup::cli_setup_owned_by(&app_state, window.label()) {
                api.prevent_close();
                queue_runtime::reopen_window_operation_gate(app, window.label(), &state);
                let _ = crate::emit_to_window_label(
                    app,
                    window.label(),
                    "window-close-blocked",
                    doppeldecker_core::i18n::tr(
                        "In diesem Fenster läuft noch die CLI-Einrichtung.",
                        "CLI setup is still running in this window.",
                    ),
                );
                return;
            }
            if state.has_active_operation() {
                api.prevent_close();
                queue_runtime::reopen_window_operation_gate(app, window.label(), &state);
                let _ = crate::emit_to_window_label(
                    app,
                    window.label(),
                    "window-close-blocked",
                    doppeldecker_core::i18n::tr(
                        "In diesem Fenster läuft noch eine Dateioperation oder Bereinigung.",
                        "A file operation or cleanup is still running in this window.",
                    ),
                );
                return;
            }
            if profile_transaction_owned_by(&app_state, window.label()) {
                api.prevent_close();
                queue_runtime::reopen_window_operation_gate(app, window.label(), &state);
                let _ = crate::emit_to_window_label(
                    app,
                    window.label(),
                    "window-close-blocked",
                    doppeldecker_core::i18n::tr(
                        "Dieses Fenster speichert gerade ein Verbindungsprofil.",
                        "This window is currently saving a connection profile.",
                    ),
                );
                return;
            }
            let last_window = remaining_open_windows(app, &app_state) == 0;
            // Ohne sichtbares Fenster wäre bei appweiter Arbeit keine Rückkehr
            // zur Fortschrittsanzeige möglich. Das Close-Gate hält neue Starts
            // dieses Fensters während der Prüfung zurück.
            if last_window {
                let activity = app_commands::assess_app_exit(&app_state);
                if activity.must_prevent_exit() {
                    api.prevent_close();
                    queue_runtime::reopen_window_operation_gate(app, window.label(), &state);
                    report_exit_blockers(app, &activity);
                    return;
                }
            }
            if let Err(error) = state.discard_journal_preparations() {
                api.prevent_close();
                queue_runtime::reopen_window_operation_gate(app, window.label(), &state);
                let _ = crate::emit_to_window_label(
                    app,
                    window.label(),
                    "window-close-blocked",
                    if doppeldecker_core::i18n::is_en() {
                        format!(
                            "Bidirectional preview could not be discarded: {}",
                            error.message
                        )
                    } else {
                        format!(
                            "Bidirektionale Vorschau konnte nicht verworfen werden: {}",
                            error.message
                        )
                    },
                );
                return;
            }
            state.discard_ram_preparations();
            // Ein geschlossenes Fenster darf keine von ihm erfasste Einmal-ID im
            // RAM zurücklassen. Noch laufende native Dialoge prüfen den Besitzer
            // zusätzlich unmittelbar vor dem Eintragen.
            sftp_commands::discard_connection_secrets_for_owner(&app_state, window.label());
            app_state.name_searches.cancel_window(window.label());
            // Auf macOS lässt das Schließen des letzten Fensters den Prozess
            // weiterlaufen; dieses Fenster soll aus der nächsten Sitzung
            // verschwinden. Auf Linux beendet derselbe Schritt die App. Ein bereits
            // laufender appweiter Exit erhält auf beiden Systemen den zuletzt
            // geschriebenen vollständigen Fensterstand.
            let preserve_for_exit = app_state.exit_in_progress.load(Ordering::Acquire)
                || (last_window && !cfg!(target_os = "macos"));
            desktop_settings::schedule_forget_closed_window(app, window.label(), preserve_for_exit);
        })
        .manage(AppState::default())
        .manage(file_analysis_commands::FileAnalysisState::default())
        .manage(batch_rename_commands::BatchRenameState::default())
        .manage(archive_read_commands::ArchiveReadState::default())
        .manage(desktop_settings::DesktopState::default())
        .manage(update_commands::UpdateState::default())
        .setup(|app| {
            run_startup_steps(
                || {
                    #[cfg(target_os = "macos")]
                    menu::install_native_exit_gate(app.handle())?;
                    queue_runtime::initialize_queue_process_lock(app.handle())?;
                    desktop_settings::initialize(app.handle())?;
                    let active_lang = desktop_settings::active_language(app.handle());
                    active_lang.activate();
                    #[cfg(target_os = "macos")]
                    {
                        let app_menu = menu::build_menu(app.handle(), active_lang, "")
                            .map_err(|error| AppError::new("window", error.to_string()))?;
                        app.set_menu(app_menu)
                            .map_err(|error| AppError::new("window", error.to_string()))?;
                    }
                    Ok(())
                },
                || {
                    // Erst die Recovery-Planung: Sie weiß, welche Nebenfenster noch
                    // eine offene Queue haben, und nur ein sicher beendetes darf
                    // zum neuen Hauptfenster werden.
                    let recovery = window_commands::prepare_incomplete_queue_windows(app.handle())?;
                    let unavailable = recovery.unavailable_labels();
                    let session =
                        window_commands::prepare_session_windows(app.handle(), &unavailable)?;
                    Ok((recovery, session))
                },
                || build_main_window(app.handle()),
                |(recovery, session)| {
                    window_commands::show_incomplete_queue_windows(app.handle(), recovery);
                    window_commands::show_session_windows(app.handle(), &session);
                },
            )
            .map_err(|error| {
                std::io::Error::other(if doppeldecker_core::i18n::is_en() {
                    format!(
                        "Doppeldecker stopped safely before creating windows: {}",
                        error.message
                    )
                } else {
                    format!(
                        "Doppeldecker wurde vor der Fenstererzeugung sicher gestoppt: {}",
                        error.message
                    )
                })
            })?;
            // Linux setzt das Icon bereits beim Bau jedes Fensters. Nur macOS hat
            // stattdessen ein prozessweites Dockicon, das einmal nach dem Start
            // aktualisiert werden muss.
            #[cfg(target_os = "macos")]
            {
                if let Err(error) = desktop_settings::apply_icon(app.handle()) {
                    window_commands::append_startup_app_error(
                        &app.state::<AppState>(),
                        if doppeldecker_core::i18n::is_en() {
                            format!("App icon could not be set: {}", error.message)
                        } else {
                            format!("App-Icon konnte nicht gesetzt werden: {}", error.message)
                        },
                    );
                }
            }
            Ok(())
        })
        .invoke_handler(with_frontend_commands!(frontend_invoke_handler))
        .build(context)
        .expect("Fehler beim Starten von Doppeldecker")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } = &event
            {
                let _ = window_commands::new_default_app_window(app);
                return;
            }
            if matches!(event, tauri::RunEvent::Exit) {
                app.state::<preview_stream::Hub>().shutdown();
                return;
            }
            let tauri::RunEvent::ExitRequested { code, api, .. } = event else {
                return;
            };
            // Tauri fordert auch nach dem letzten geschlossenen Fenster einen
            // Exit ohne Code an. Auf macOS bleibt die App dabei weiter nutzbar;
            // explizites Beenden läuft mit Code durch die vollständige Prüfung.
            #[cfg(target_os = "macos")]
            if code.is_none() {
                api.prevent_exit();
                return;
            }
            let state = app.state::<AppState>();
            // Das appweite Gate wird vor dem ersten Snapshot geschlossen. Dadurch
            // kann nach der Prüfung kein paralleler Command mehr eine neue
            // Operation reservieren und unbemerkt in den Prozess-Exit laufen.
            let _barrier = state.exit_barrier.lock_recover();
            state.exit_in_progress.store(true, Ordering::Release);
            if desktop_settings::defer_exit_for_session_writes(app, code) {
                api.prevent_exit();
                return;
            }
            let activity = app_commands::assess_app_exit(&state);
            if activity.must_prevent_exit() {
                api.prevent_exit();
                report_exit_blockers(app, &activity);
                queue_runtime::reopen_app_operation_gate(app, &state);
                return;
            }
            for label in state.window_labels() {
                if let Err(error) = state.window(&label).discard_journal_preparations() {
                    api.prevent_exit();
                    queue_runtime::reopen_app_operation_gate(app, &state);
                    if let Some(target) = app
                        .get_webview_window(&label)
                        .or_else(|| exit_message_target(app))
                    {
                        let _ = crate::emit_to_window(
                            &target,
                            "window-close-blocked",
                            if doppeldecker_core::i18n::is_en() {
                                format!(
                                    "Bidirectional preview could not be discarded: {}",
                                    error.message
                                )
                            } else {
                                format!(
                                    "Bidirektionale Vorschau konnte nicht verworfen werden: {}",
                                    error.message
                                )
                            },
                        );
                    }
                    return;
                }
            }
        });
}

#[cfg(test)]
mod event_scope_tests {
    /// Tauri v2 stellt `Emitter` auch auf einem `WebviewWindow` über den prozessweiten
    /// `AppManager` zu — der Versand erreicht damit jeden Webview. Fortschritt,
    /// Abschluss, Fehler und Menüaktionen gehören aber ausschließlich zum
    /// verursachenden Fenster: Sonst entsperrt der Abschluss eines fremden Laufs die
    /// Oberfläche eines noch arbeitenden Fensters, und ein Menübefehl löst dieselbe
    /// Dateiaktion in jedem Fenster auf dessen eigener Auswahl aus. Der Test hält
    /// mechanisch fest, dass die App-Schicht nur noch fensterbezogen sendet.
    #[test]
    fn fensterereignisse_gehen_nie_als_rundruf_hinaus() {
        // Prozessweite Zustände dürfen und sollen alle Fenster erreichen; die
        // Begründung steht an der Funktion selbst.
        const RUNDRUF_ERLAUBT: &[&str] = &["connection_state_commands.rs"];
        // Zusammengesetzt, damit die Suchzeichenkette nicht im eigenen Quelltext steht
        // und der Test sich nicht selbst findet.
        let rundruf = format!(".{}(", "emit");

        let quellen = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut treffer = Vec::new();
        for eintrag in std::fs::read_dir(&quellen).unwrap() {
            let pfad = eintrag.unwrap().path();
            if pfad.extension().and_then(|endung| endung.to_str()) != Some("rs") {
                continue;
            }
            let name = pfad.file_name().unwrap().to_string_lossy().into_owned();
            if RUNDRUF_ERLAUBT.contains(&name.as_str()) {
                continue;
            }
            let inhalt = std::fs::read_to_string(&pfad).unwrap();
            for (nummer, zeile) in inhalt.lines().enumerate() {
                if zeile.contains(&rundruf) {
                    treffer.push(format!("{name}:{}: {}", nummer + 1, zeile.trim()));
                }
            }
        }
        assert!(
            treffer.is_empty(),
            "Rundruf statt fensterbezogenem Versand — crate::emit_to_window benutzen:\n{}",
            treffer.join("\n")
        );
    }
}

#[cfg(test)]
mod sandbox_tests {
    use super::*;
    use doppeldecker_core::{
        Cancel, FileQueueKind, LocalVfs, OperationQueue, QueueOperation, QueueState, SyncOptions,
        TEST_SANDBOX_MARKER, TEST_SANDBOX_MARKER_CONTENT,
    };
    #[cfg(unix)]
    use std::os::unix::fs::symlink;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    /// Exakten Marker schreiben; schon ein ähnlicher Text darf die Sandbox nicht
    /// freischalten, deshalb nutzen alle positiven Tests dieselbe Konstante wie die App.
    fn mark(root: &Path) {
        std::fs::write(root.join(TEST_SANDBOX_MARKER), TEST_SANDBOX_MARKER_CONTENT).unwrap();
    }

    fn local_queue_execution() -> doppeldecker_core::LocalQueueExecution {
        doppeldecker_core::LocalQueueExecution {
            sandbox: None,
            sync_quarantine: None,
            max_delete_entries: MAX_DELETE_ENTRIES,
            max_delete_fraction: MAX_DELETE_FRACTION,
        }
    }

    #[test]
    fn hauptfenster_bleibt_bis_nach_lock_und_recovery_deaktiviert() {
        let config: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        let window = &config["app"]["windows"][0];
        assert_eq!(window["label"], "main");
        assert_eq!(window["url"], "index.html");
        assert_eq!(window["create"], false);
        assert_eq!(window["width"], 1180);
        assert_eq!(window["height"], 760);
        assert_eq!(window["minWidth"], 760);
        assert_eq!(window["minHeight"], 480);
        assert_eq!(window["titleBarStyle"], "Overlay");
        assert_eq!(window["hiddenTitle"], true);
    }

    #[test]
    fn headless_startsequenz_baut_bei_lock_oder_recoveryfehler_kein_fenster() {
        use std::cell::RefCell;

        let calls = RefCell::new(Vec::new());
        let error = run_startup_steps(
            || {
                calls.borrow_mut().push("lock");
                Err(AppError::new("queue", "fremder Prozess"))
            },
            || {
                calls.borrow_mut().push("recovery");
                Ok(())
            },
            || {
                calls.borrow_mut().push("window");
                Ok(())
            },
            |_: ()| calls.borrow_mut().push("recovery-windows"),
        )
        .unwrap_err();
        assert_eq!(error.code, "queue");
        assert_eq!(*calls.borrow(), ["lock"]);

        calls.borrow_mut().clear();
        let error = run_startup_steps(
            || {
                calls.borrow_mut().push("lock");
                Ok(())
            },
            || {
                calls.borrow_mut().push("recovery");
                Err(AppError::new("queue", "Recoveryfehler"))
            },
            || {
                calls.borrow_mut().push("window");
                Ok(())
            },
            |_: ()| calls.borrow_mut().push("recovery-windows"),
        )
        .unwrap_err();
        assert_eq!(error.code, "queue");
        assert_eq!(*calls.borrow(), ["lock", "recovery"]);

        calls.borrow_mut().clear();
        run_startup_steps(
            || {
                calls.borrow_mut().push("lock");
                Ok(())
            },
            || {
                calls.borrow_mut().push("recovery");
                Ok(())
            },
            || {
                calls.borrow_mut().push("window");
                Ok(())
            },
            |_: ()| calls.borrow_mut().push("recovery-windows"),
        )
        .unwrap();
        assert_eq!(
            *calls.borrow(),
            ["lock", "recovery", "window", "recovery-windows"]
        );
    }

    #[test]
    fn neue_operation_bleibt_nach_begonnener_exitpruefung_gesperrt() {
        let state = AppState::default();
        let window = state.window("main");
        state.exit_in_progress.store(true, Ordering::Release);

        let error = match reserve_operation(&window) {
            Ok(_) => panic!("Exit-Gate ließ eine neue Operation zu"),
            Err(error) => error,
        };

        assert_eq!(error.code, "busy");
        state.exit_in_progress.store(false, Ordering::Release);
        assert!(reserve_operation(&window).is_ok());
    }

    #[test]
    fn zweite_profiltransaktion_wartet_nicht_mit_gehaltener_exit_barriere() {
        let state = Arc::new(AppState::default());
        let first = state.window("main");
        let transaction = begin_profile_transaction(&state, "main", &first).unwrap();
        let second_state = state.clone();
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let window = second_state.window("window-1");
            let result = begin_profile_transaction(&second_state, "window-1", &window)
                .map(|_| "ok".to_owned())
                .unwrap_or_else(|error| error.code);
            sender.send(result).unwrap();
        });
        let result = receiver.recv_timeout(std::time::Duration::from_millis(200));
        // Auch im roten Gegenlauf den blockierten Worker freigeben und ernten.
        drop(transaction);
        worker.join().unwrap();
        assert_eq!(result.unwrap(), "busy");
        assert!(state.exit_barrier.try_lock().is_ok());
        assert!(!state.profile_transaction_active.load(Ordering::Acquire));
    }

    #[test]
    fn profiltransaktion_blockiert_exit_und_startet_nicht_im_exit() {
        let state = AppState::default();
        let window = state.window("main");
        let transaction = begin_profile_transaction(&state, "main", &window).unwrap();
        assert!(profile_transaction_owned_by(&state, "main"));
        assert!(!profile_transaction_owned_by(&state, "window-1"));
        assert!(app_commands::assess_app_exit(&state).must_prevent_exit());
        drop(transaction);
        assert!(!app_commands::assess_app_exit(&state).must_prevent_exit());

        state.exit_in_progress.store(true, Ordering::Release);
        let error = match begin_profile_transaction(&state, "main", &window) {
            Ok(_) => panic!("Exit-Gate ließ eine neue Profiltransaktion zu"),
            Err(error) => error,
        };
        assert_eq!(error.code, "busy");
        assert!(!state.profile_transaction_active.load(Ordering::Acquire));
    }

    #[test]
    fn profiltransaktion_beginnt_nicht_hinter_dem_closing_gate() {
        let state = Arc::new(AppState::default());
        let window = state.window("main");
        let barrier = state.exit_barrier.lock_recover();
        let begin_state = state.clone();
        let begin_window = window.clone();
        let begin = std::thread::spawn(move || {
            begin_profile_transaction(&begin_state, "main", &begin_window)
                .map(|_| "ok".to_owned())
                .unwrap_or_else(|error| error.code)
        });

        // CloseRequested setzt dieses Gate unter derselben Barriere. Der bereits
        // wartende Profilstart darf nach ihrer Freigabe keine Schlüsselbundwirkung
        // mehr beginnen.
        window.closing.store(true, Ordering::Release);
        drop(barrier);
        assert_eq!(begin.join().unwrap(), "busy");
        assert!(!state.profile_transaction_active.load(Ordering::Acquire));
    }

    #[test]
    fn close_prueft_profilbesitz_ohne_auf_transaktionsmutex_zu_warten() {
        let state = Arc::new(AppState::default());
        let owner = state.window("window-1");
        let transaction = begin_profile_transaction(&state, "window-1", &owner).unwrap();
        let close_state = state.clone();
        let close_owner = owner.clone();
        let (checked_tx, checked_rx) = std::sync::mpsc::channel();

        let close = std::thread::spawn(move || {
            let _barrier = close_state.exit_barrier.lock_recover();
            close_owner.closing.store(true, Ordering::Release);
            checked_tx
                .send(profile_transaction_owned_by(&close_state, "window-1"))
                .unwrap();
        });

        assert!(checked_rx
            .recv_timeout(std::time::Duration::from_secs(1))
            .expect("Close-Prüfung wartete fälschlich auf die laufende Profiltransaktion"));
        drop(transaction);
        close.join().unwrap();
    }

    #[test]
    fn clean_exit_gewinnt_atomisch_gegen_reales_enqueue() {
        let temp = tempfile::tempdir().unwrap();
        let queue = Arc::new(OperationQueue::open(temp.path().join("queue.json")).unwrap());
        let state = Arc::new(AppState::default());
        let window = state.window("main");
        let (exit_ready_tx, exit_ready_rx) = std::sync::mpsc::channel();
        let (finish_exit_tx, finish_exit_rx) = std::sync::mpsc::channel();

        let exit_state = state.clone();
        let exit_queue = queue.clone();
        let exit = std::thread::spawn(move || {
            let _barrier = exit_state.exit_barrier.lock_recover();
            exit_state.exit_in_progress.store(true, Ordering::Release);
            exit_ready_tx.send(()).unwrap();
            finish_exit_rx.recv().unwrap();
            assert!(exit_queue.snapshot().entries.is_empty());
        });
        exit_ready_rx.recv().unwrap();

        let enqueue_state = state.clone();
        let enqueue_window = window.clone();
        let enqueue_queue = queue.clone();
        let enqueue = std::thread::spawn(move || {
            with_queue_extension(&enqueue_state, &enqueue_window, || {
                enqueue_queue
                    .enqueue(QueueOperation::File {
                        kind: FileQueueKind::Copy,
                        items: vec!["/tmp/quelle".into()],
                        destination: "/tmp/ziel".into(),
                        overwrite: false,
                        expected_conflicts: Vec::new(),
                        keep_both_targets: Vec::new(),
                        expected_conflict_proofs: Vec::new(),
                        local_replace_best_effort_expected: Some(false),
                        local_copy_new_best_effort_expected: None,
                    })
                    .map_err(AppError::from)
            })
        });
        finish_exit_tx.send(()).unwrap();
        exit.join().unwrap();
        assert_eq!(enqueue.join().unwrap().unwrap_err().code, "busy");
        assert!(queue.snapshot().entries.is_empty());
    }

    #[test]
    fn closing_gate_stoppt_start_und_erkennt_zwei_gleichzeitige_fenster() {
        let state = AppState::default();
        let first = state.window("main");
        let second = state.window("window-1");
        {
            let _barrier = state.exit_barrier.lock_recover();
            first.closing.store(true, Ordering::Release);
        }
        let error = match reserve_operation(&first) {
            Ok(_) => panic!("Closing-Gate ließ eine neue Operation zu"),
            Err(error) => error,
        };
        assert_eq!(error.code, "busy");
        assert_eq!(
            count_remaining_window_labels(vec!["main".into(), "window-1".into()], &state),
            1
        );

        {
            let _barrier = state.exit_barrier.lock_recover();
            second.closing.store(true, Ordering::Release);
        }
        assert_eq!(
            count_remaining_window_labels(vec!["main".into(), "window-1".into()], &state),
            0
        );
    }

    #[test]
    fn markierter_temp_ordner_wird_akzeptiert() {
        let root = tempfile::tempdir().unwrap();
        mark(root.path());
        assert_eq!(
            validate_sandbox_root(root.path().to_str().unwrap()).unwrap(),
            std::fs::canonicalize(root.path()).unwrap()
        );
    }

    #[test]
    fn fehlender_oder_falscher_marker_wird_abgelehnt() {
        let root = tempfile::tempdir().unwrap();
        assert!(validate_sandbox_root(root.path().to_str().unwrap()).is_err());
        std::fs::write(root.path().join(TEST_SANDBOX_MARKER), "fast richtig\n").unwrap();
        assert!(validate_sandbox_root(root.path().to_str().unwrap()).is_err());
    }

    #[test]
    fn git_und_cloud_ordner_werden_trotz_marker_abgelehnt() {
        let git_root = tempfile::tempdir().unwrap();
        std::fs::create_dir(git_root.path().join(".git")).unwrap();
        mark(git_root.path());
        assert!(validate_sandbox_root(git_root.path().to_str().unwrap()).is_err());

        let parent = tempfile::tempdir().unwrap();
        let cloud_root = parent.path().join("Nextcloud-Test");
        std::fs::create_dir(&cloud_root).unwrap();
        mark(&cloud_root);
        assert!(validate_sandbox_root(cloud_root.to_str().unwrap()).is_err());
    }

    #[test]
    fn sync_vorschau_und_lauf_verlangen_sandbox_unterordner() {
        let sandbox = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(sandbox.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();

        let vfs = local_sync_commands::local_sync_vfs(Some(&root), &source, &target).unwrap();
        std::fs::rename(&target, root.join("altes-ziel")).unwrap();
        std::fs::create_dir(&target).unwrap();
        assert!(!doppeldecker_core::Vfs::anchor_is_current(&vfs).unwrap());
        assert!(local_sync_commands::local_sync_vfs(Some(&root), &root, &target).is_err());

        let outside = tempfile::tempdir().unwrap();
        let outside = std::fs::canonicalize(outside.path()).unwrap();
        let error = match local_sync_commands::local_sync_vfs(Some(&root), &outside, &target) {
            Ok(_) => panic!("Ordner außerhalb der Sandbox wurde akzeptiert"),
            Err(error) => error,
        };
        assert_eq!(error.code, "sandbox_violation");
    }

    #[cfg(unix)]
    #[test]
    fn system_app_oeffnet_nur_regulaere_dateien_ohne_shell() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("Datei mit Leerzeichen.txt");
        let folder = root.path().join("ordner");
        let link = root.path().join("link");
        std::fs::write(&file, b"inhalt").unwrap();
        std::fs::create_dir(&folder).unwrap();
        symlink(&file, &link).unwrap();

        let validated = browser_commands::validate_openable_file(&file).unwrap();
        let command = browser_commands::system_open_command(&validated).unwrap();
        assert_eq!(
            command.get_args().collect::<Vec<_>>(),
            vec![validated.as_os_str()]
        );
        assert!(browser_commands::validate_openable_file(&folder).is_err());
        assert!(browser_commands::validate_openable_file(&link).is_err());
        assert!(browser_commands::validate_openable_file(&root.path().join("fehlt")).is_err());
    }

    #[test]
    fn realmodus_ohne_backend_vorbereitung_kann_nicht_erfunden_werden() {
        let pending = Mutex::new(None);
        assert!(local_sync_commands::take_pending_real(&pending).is_err());
    }

    #[test]
    fn queue_dateikopie_laeuft_bis_completed() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(temp.path().join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        doppeldecker_core::execute_local_queue_entry(
            &queue,
            claimed,
            &local_queue_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Completed);
        assert_eq!(std::fs::read(target.join("quelle.txt")).unwrap(), b"inhalt");
    }

    #[test]
    fn queue_spaete_ersetzungskollision_stoppt_vor_mutation() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"neu").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(temp.path().join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: true,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        // Die Kollision entsteht absichtlich erst nach dem persistenten Claim.
        std::fs::write(target.join("quelle.txt"), b"fremd").unwrap();
        doppeldecker_core::execute_local_queue_entry(
            &queue,
            claimed,
            &local_queue_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert_eq!(std::fs::read(target.join("quelle.txt")).unwrap(), b"fremd");
    }

    #[test]
    fn queue_abbruch_entfernt_keine_fremden_ziele() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle.txt");
        let target = root.join("ziel");
        std::fs::write(&source, b"inhalt").unwrap();
        std::fs::create_dir(&target).unwrap();
        let queue = OperationQueue::open(temp.path().join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::File {
                kind: FileQueueKind::Copy,
                items: vec![source.to_string_lossy().into_owned()],
                destination: target.to_string_lossy().into_owned(),
                overwrite: false,
                expected_conflicts: Vec::new(),
                keep_both_targets: Vec::new(),
                expected_conflict_proofs: Vec::new(),
                local_replace_best_effort_expected: Some(false),
                local_copy_new_best_effort_expected: None,
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        let cancel = Cancel::new();
        cancel.cancel();
        doppeldecker_core::execute_local_queue_entry(
            &queue,
            claimed,
            &local_queue_execution(),
            &cancel,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(queue.snapshot().entries[0].state, QueueState::Cancelled);
        assert!(!target.join("quelle.txt").exists());
        assert_eq!(std::fs::read(source).unwrap(), b"inhalt");
    }

    #[test]
    fn queue_sync_drift_stoppt_vor_ausfuehrung() {
        let temp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(temp.path()).unwrap();
        let source = root.join("quelle");
        let target = root.join("ziel");
        std::fs::create_dir(&source).unwrap();
        std::fs::create_dir(&target).unwrap();
        let options = SyncOptions::default();
        let vfs = LocalVfs::new();
        let expected = doppeldecker_core::plan(&vfs, &source, &vfs, &target, &options).unwrap();
        let queue = OperationQueue::open(temp.path().join("state/queue.json")).unwrap();
        queue
            .enqueue(QueueOperation::Sync {
                source: source.to_string_lossy().into_owned(),
                target: target.to_string_lossy().into_owned(),
                sandbox: None,
                options: options.clone(),
                expected_plan: Box::new(expected.clone()),
            })
            .unwrap();
        let claimed = queue.claim_next().unwrap().unwrap();
        std::fs::write(source.join("spaet.txt"), b"drift").unwrap();
        doppeldecker_core::execute_local_queue_entry(
            &queue,
            claimed,
            &local_queue_execution(),
            &Cancel::new(),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            queue.snapshot().entries[0].state,
            QueueState::AwaitingConfirmation
        );
        assert!(std::fs::read_dir(target).unwrap().next().is_none());
    }
}
