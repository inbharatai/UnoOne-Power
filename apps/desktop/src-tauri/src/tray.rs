//! System tray (brief §3 + §4): the background assistant lives in the
//! BACKGROUND, so closing the main window must not end the process — the app
//! hides to the tray and the gated assistant sweep stays alive. Menu:
//! Open UnoOne / Pause-Resume background assistant / Quit. The item label
//! names BOTH words deliberately: a click switches the pause state, and the
//! panel (and its chips) always show the authoritative current state.

use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager,
};

/// Build the tray once at startup. Left-click on the icon opens the main
/// window; the right-click opens the menu.
pub fn build(app: &tauri::App) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "tray-open", "Open UnoOne", true, None::<&str>)?;
    let assistant_toggle = MenuItem::with_id(
        app,
        "tray-assistant",
        "Pause / resume background assistant",
        true,
        None::<&str>,
    )?;
    let quit = MenuItem::with_id(app, "tray-quit", "Quit", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &assistant_toggle, &quit])?;

    // A new launcher cannot relabel a process still running in the tray.
    let mut tooltip = "UnoOne Power — private background assistant".to_owned();
    if app.config().identifier == "com.unoone.power.rc09lab" {
        if let Some(build) = option_env!("UNOONE_RC09_BUILD").filter(|tag|
            (1..=24).contains(&tag.len()) && tag.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')) {
            tooltip = format!("UnoOne Power — RC09 Lab · {build}");
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.set_title(&tooltip);
            }
        }
    }
    let tray = TrayIconBuilder::with_id("unoone-tray")
        .icon(
            app.default_window_icon()
                .expect("bundle window icon")
                .clone(),
        )
        .tooltip(tooltip)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .build(app)?;
    // The icon must survive setup returning — a stored TrayIcon is kept
    // forever, exactly like every other managed state.
    app.manage(tray);
    Ok(())
}

pub(crate) fn show_main(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        // A hidden-to-tray main window can also be minimized. `show` alone
        // leaves that window minimized, which made the tray Open command look
        // successful while the user still could not see the app.
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}

/// Menu actions + the tray click behaviour, registered once.
pub fn attach_events(app: tauri::AppHandle) {
    app.on_menu_event(move |app, event| match event.id().as_ref() {
        "tray-open" => show_main(app),
        "tray-assistant" => {
            // Honest reuse of the SAME command the panel button calls — the
            // returned status and its emitted event update every surface.
            // The whole toggle — status_now's vault read included — runs on
            // the async runtime (wedge cure 2026-11-13): the event loop
            // never blocks on the vault mutex.
            let app2 = app.clone();
            tauri::async_runtime::spawn(async move {
                let current = crate::assistant::status_now(&app2);
                if let Err(err) =
                    crate::assistant::assistant_set_paused(app2.clone(), !current.paused).await
                {
                    // Locked vault etc.: the panel carries the error; the tray
                    // stays silent rather than showing a fake success.
                    eprintln!("[tray] assistant toggle failed: {err}");
                }
            });
        }
        "tray-quit" => {
            // RunEvent::Exit below performs the full teardown.
            app.exit(0);
        }
        _ => {}
    });
    if let Some(tray) = app.tray_by_id("unoone-tray") {
        tray.on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    }
}
