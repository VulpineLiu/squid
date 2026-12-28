mod app;
mod autostart;
mod manage;
mod memory;
pub mod notifications;
mod permissions;
mod process;
pub mod security;
mod startup;
mod update;
mod widget;

use security::ScanTarget;
use squid_core::{Locale, Settings};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::{
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder, WindowEvent,
};

use tauri::RunEvent;

/// Routes requested while the main window is being rebuilt. A newly created
/// WebView mounts after the tray click, so a plain emit would be lost.
pub(crate) static PENDING_NAV: Mutex<Option<&'static str>> = Mutex::new(None);
pub(crate) static PENDING_OPEN_UPDATES: AtomicBool = AtomicBool::new(false);
/// The frontend flips this after its navigation listeners are registered.
pub(crate) static MAIN_READY: AtomicBool = AtomicBool::new(false);
pub(crate) static QUITTING: AtomicBool = AtomicBool::new(false);

pub(crate) fn show_main_window(app: &AppHandle) {
    let _opening = memory::begin_main_window_open();
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        // The page stops sampling while parked in the tray; wake it up.
        let _ = app.emit("squid://visible", true);
        return;
    }
    // Windows closes destroy the main WebView so its renderer and GPU pages
    // are released while Squid waits in the tray. Rebuild on demand with the
    // same window shape declared in tauri.conf.json.
    MAIN_READY.store(false, Ordering::SeqCst);
    let builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Squid")
        .inner_size(1220.0, 800.0)
        .min_inner_size(1000.0, 680.0)
        .center()
        .accept_first_mouse(true);
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true);
    match builder.build() {
        Ok(window) => {
            #[cfg(windows)]
            {
                // A background process normally cannot steal the foreground;
                // the window's own restore request is the documented workaround.
                let _ = window.minimize();
                let _ = window.unminimize();
            }
            let _ = window.set_focus();
            let _ = app.emit("squid://visible", true);
        }
        Err(error) => {
            eprintln!("main window rebuild failed: {error}");
        }
    }
}

pub(crate) fn navigate_to(app: &AppHandle, page: &'static str) {
    let live = MAIN_READY.load(Ordering::SeqCst) && app.get_webview_window("main").is_some();
    if !live {
        if let Ok(mut slot) = PENDING_NAV.lock() {
            *slot = Some(page);
        }
    }
    show_main_window(app);
    if live {
        let _ = app.emit("squid://navigate", page);
    }
}

/// The tray's update row lands on Settings > Updates, the one place a download can
/// be verified and run.
pub(crate) fn navigate_to_updates(app: &AppHandle) {
    let live = MAIN_READY.load(Ordering::SeqCst) && app.get_webview_window("main").is_some();
    if !live {
        PENDING_OPEN_UPDATES.store(true, Ordering::SeqCst);
    }
    show_main_window(app);
    if live {
        let _ = app.emit("squid://open-updates", ());
    }
}

fn tray_text(locale: Locale, en: &'static str, zh: &'static str) -> &'static str {
    if locale == Locale::Zh {
        zh
    } else {
        en
    }
}

fn tray_menu(app: &AppHandle, locale: Locale) -> tauri::Result<Menu<tauri::Wry>> {
    let open = MenuItem::with_id(
        app,
        "open",
        tray_text(locale, "Open Squid", "打开 Squid"),
        true,
        None::<&str>,
    )?;
    // A status line, not a button: it is disabled because reading it is the only
    // thing it is for, and the actions that follow are where the acting happens.
    let protection = MenuItem::with_id(
        app,
        "protection",
        protection_line(app, locale),
        false,
        None::<&str>,
    )?;
    let scan = MenuItem::with_id(
        app,
        "scan",
        if security::scanning(app) {
            tray_text(locale, "Scanning…", "正在扫描…")
        } else {
            tray_text(locale, "Security scan", "安全扫描")
        },
        !security::scanning(app),
        None::<&str>,
    )?;
    let permissions = MenuItem::with_id(
        app,
        "permissions",
        tray_text(locale, "Startup manager", "启动项管理"),
        true,
        None::<&str>,
    )?;
    let space = MenuItem::with_id(
        app,
        "space",
        tray_text(locale, "Space cleaning", "空间清理"),
        true,
        None::<&str>,
    )?;
    let apps = MenuItem::with_id(
        app,
        "applications",
        tray_text(locale, "Uninstall apps", "应用卸载"),
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(
        app,
        "quit",
        tray_text(locale, "Quit Squid", "退出 Squid"),
        true,
        None::<&str>,
    )?;
    let first_separator = PredefinedMenuItem::separator(app)?;
    let last_separator = PredefinedMenuItem::separator(app)?;
    let update = match update::tray_title(app) {
        Some(title) => Some(MenuItem::with_id(app, "update", title, true, None::<&str>)?),
        None => None,
    };
    // Flips the widget master switch; its settings live in the floating toolbar.
    let widget_toggle = MenuItem::with_id(
        app,
        "widget",
        widget::tray_label(app, locale),
        true,
        None::<&str>,
    )?;
    widget::register_tray_item(app, widget_toggle.clone());
    let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = vec![
        &open,
        &protection,
        &scan,
        &permissions,
        &first_separator,
        &space,
        &apps,
        &widget_toggle,
    ];
    if let Some(update) = &update {
        items.push(update);
    }
    items.push(&last_separator);
    items.push(&quit);
    Menu::with_items(app, &items)
}

/// The one line that tells a person whether to open the app. It reports findings
/// squid has actually confirmed, and says "not scanned" rather than "normal" when
/// nothing has been looked at — a security tool that defaults to green is a
/// security tool that lies.
fn protection_line(app: &AppHandle, locale: Locale) -> String {
    if security::scanning(app) {
        return tray_text(locale, "Protection: scanning…", "保护状态：正在扫描").to_string();
    }
    let (confirmed, suspicious, scanned) = security::outstanding();
    if confirmed > 0 {
        return format!(
            "{} {}",
            tray_text(locale, "Protection: issues found", "保护状态：发现问题"),
            confirmed
        );
    }
    if !scanned {
        return tray_text(locale, "Protection: not scanned yet", "保护状态：尚未扫描").to_string();
    }
    if suspicious > 0 {
        return format!(
            "{} {}",
            tray_text(locale, "Protection: needs a look", "保护状态：有待检查项"),
            suspicious
        );
    }
    tray_text(
        locale,
        "Protection: nothing outstanding",
        "保护状态：没有待处理项",
    )
    .to_string()
}

/// The hover text. macOS hides the disabled menu row behind a click, so the
/// status has to be readable without opening anything.
fn tray_tooltip(app: &AppHandle, locale: Locale) -> String {
    format!("Squid — {}", protection_line(app, locale))
}

fn create_tray(app: &AppHandle, locale: Locale) -> tauri::Result<()> {
    let menu = tray_menu(app, locale)?;
    let tooltip = tray_tooltip(app, locale);
    // Windows uses a full-bleed color mark so the tray does not inherit the
    // Dock icon's transparent margin. macOS keeps the monochrome template so
    // the system can tint it for light/dark menu bars.
    #[cfg(target_os = "windows")]
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-color.png"))?;
    #[cfg(not(target_os = "windows"))]
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray-template.png"))?;

    TrayIconBuilder::with_id("squid-tray")
        .icon(icon)
        .icon_as_template(cfg!(target_os = "macos"))
        .tooltip(tooltip)
        .menu(&menu)
        // 左键和右键都弹出原生托盘菜单，与 Shift 的交互保持一致。
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => show_main_window(app),
            "update" => navigate_to_updates(app),
            "scan" => security::scan_in_background(app.clone(), ScanTarget::Quick),
            "permissions" => navigate_to(app, "permissions"),
            "space" => navigate_to(app, "space"),
            "applications" => navigate_to(app, "applications"),
            "widget" => {
                if let Err(error) = widget::toggle_from_tray(app) {
                    eprintln!("widget toggle failed: {error}");
                }
            }
            "quit" => {
                QUITTING.store(true, Ordering::SeqCst);
                app.exit(0);
            }
            _ => {}
        })
        .build(app)?;
    Ok(())
}

pub(crate) fn sync_tray(app: &AppHandle, locale: Locale) {
    let Some(tray) = app.tray_by_id("squid-tray") else {
        return;
    };
    if let Ok(menu) = tray_menu(app, locale) {
        let _ = tray.set_menu(Some(menu));
    }
    let _ = tray.set_tooltip(Some(tray_tooltip(app, locale)));
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_notification::init())
        .on_window_event(|window, event| {
            if window.label() != "main" {
                return;
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Windows: close destroys the whole renderer; the tray rebuilds
                // it on demand. macOS keeps the hidden window for Dock reopen.
                #[cfg(target_os = "macos")]
                {
                    api.prevent_close();
                    let _ = window.hide();
                }
                #[cfg(not(target_os = "macos"))]
                {
                    let _ = api;
                    MAIN_READY.store(false, Ordering::SeqCst);
                }
                // A hidden window must not keep sampling the whole machine;
                // the page pauses its polling on this signal.
                let _ = window.emit("squid://visible", false);
                // Closing keeps the process alive in the tray, and a process that
                // stays alive keeps the pages it had touched. Hand them back once
                // the page has had time to settle.
                memory::schedule_trim(&window.app_handle(), std::time::Duration::from_millis(1500));
            }
        })
        .manage(app::AppState::default())
        .manage(update::UpdateState::default())
        .manage(security::SecurityState::default())
        .manage(manage::ManageState::default())
        .manage(widget::WidgetState::default())
        .invoke_handler(tauri::generate_handler![
            app::main_ready,
            app::bootstrap,
            app::cancel_job,
            app::cleanup_scan,
            app::cleanup_delete,
            app::cleanup_preflight,
            app::purge_scan,
            app::purge_delete,
            app::duplicates_scan,
            app::duplicates_delete,
            app::large_files_scan,
            app::large_files_delete,
            app::maintenance_tasks,
            app::maintenance_run,
            app::privacy_scan,
            app::privacy_delete,
            app::tweaks_states,
            app::tweaks_set,
            app::tweaks_restore_all,
            app::apps_scan,
            app::app_plan,
            app::app_uninstall,
            app::app_remove_record,
            app::app_icon,
            app::storage_explore,
            app::storage_insights,
            app::write_text_file,
            app::storage_largest_files,
            app::system_snapshot,
            app::stop_process,
            app::history_list,
            app::history_undo,
            app::settings_save,
            app::whitelist_add,
            app::whitelist_remove,
            app::whitelist_audit,
            autostart::autostart_status,
            autostart::set_autostart,
            app::reveal_path,
            app::open_trash,
            permissions::permission_status,
            permissions::open_full_disk_access_settings,
            manage::manage_scan,
            manage::startup_set_enabled,
            manage::startup_remove_entry,
            manage::advanced_scan,
            manage::advanced_set_enabled,
            manage::extension_set_registered,
            manage::popup_list,
            manage::popup_close,
            manage::popup_add_rule,
            manage::popup_rule_update,
            manage::popup_rule_remove,
            manage::popup_watcher_set,
            widget::widget_get,
            widget::widget_set,
            widget::widget_hide,
            update::update_check,
            update::update_status,
            update::update_download,
            update::update_install,
            update::update_clear,
            update::set_update_check_enabled,
            security::security_status,
            security::security_scan,
            security::security_cancel,
            security::security_open,
            security::security_quarantine,
            security::security_restore,
            security::security_delete_quarantine,
            security::security_ignore,
            security::security_trust,
            security::security_untrust,
            security::security_exclusions,
            security::security_settings_save,
            security::security_update_rules,
            security::security_rollback_rules,
            security::open_quarantine_folder,
            startup::process_inventory,
            startup::process_detail,
            startup::process_stop,
        ])
        .setup(|app| {
            let (settings, _) = Settings::load();
            // Before the tray is built, so a release noticed on an earlier run also
            // brings back its tray row and not just the banner.
            update::restore_notice(app.handle());
            notifications::register_actions(app.handle());
            create_tray(app.handle(), Locale::detect(&settings))?;
            update::spawn_startup_check(app.handle());
            security::spawn_scheduler(app.handle(), &settings);
            manage::spawn_watcher(app.handle().clone());
            widget::spawn_startup(app.handle());
            widget::spawn_desktop_watch(app.handle());
            memory::spawn_idle_trims(app.handle());
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running Squid");

    app.run(|app_handle, event| {
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } = event
        {
            show_main_window(app_handle);
        }
        #[cfg(not(target_os = "macos"))]
        if let RunEvent::ExitRequested { api, .. } = event {
            if !QUITTING.load(Ordering::SeqCst) {
                api.prevent_exit();
            }
        }
        let _ = app_handle;
    });
}
