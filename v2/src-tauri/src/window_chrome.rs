use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager,
};
pub fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    let icon =
        tauri::image::Image::new_owned(include_bytes!("../icons/icon.rgba").to_vec(), 64, 64);
    if let Some(window) = app.get_webview_window("main") {
        window.set_icon(icon.clone())?;
        window.set_title("CCA Manager")?;
        window.set_decorations(false)?;
    }
    let show = MenuItem::with_id(app, "show", "打开 CCA Manager", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "退出 CCA Manager", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    TrayIconBuilder::with_id("cca-running")
        .icon(icon)
        .tooltip("CCA Manager · 运行中")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_window(app),
            "quit" => {
                crate::claude_accounts::cancel_all();
                crate::codex_accounts::cancel_all();
                crate::antigravity_accounts::shutdown();
                crate::antigravity_popup::stop_all();
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                show_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
fn show_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
