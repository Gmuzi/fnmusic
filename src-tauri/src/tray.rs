/* =========================================================================
 * 第 7 项：托盘常驻 + 开机自启 + 全局热键
 * 说明：本文件是独立新增模块，不修改 main.rs / smtc.rs。
 *      main.rs 只需要 `mod tray;` 与 setup 里 `tray::init(app.handle().clone());`
 * ========================================================================= */

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

/* ==== 常量 ==== */

const TRAY_ID: &str = "fnm-tray";

/* ==== 窗口辅助 ==== */
/// 显示并聚焦主窗口（从托盘或热键唤起）
fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.unminimize();
        let _ = w.set_focus();
    }
}

/// 把播放动作发给前端，Rust 侧不直接操作播放器
fn emit_action(app: &AppHandle, action: &str) {
    let _ = app.emit("tray-action", action);
}

/* ==== 初始化：托盘 + 热键插件 ==== */
/// 在 tauri::Builder::setup() 中调用一次，安装托盘图标与全局热键
pub fn init(app: AppHandle) {
    // 全局热键：运行时挂载官方插件，避免改 Builder 链
    let hk_app = app.clone();
    let _ = app.plugin(
        tauri_plugin_global_shortcut::Builder::new()
            .with_handler(move |_app, shortcut, event| {
                if event.state() != ShortcutState::Pressed {
                    return;
                }
                match shortcut_key(shortcut).as_str() {
                    "space" => emit_action(&hk_app, "play-pause"),
                    "left" => emit_action(&hk_app, "prev"),
                    "right" => emit_action(&hk_app, "next"),
                    _ => {}
                }
            })
            .build(),
    );

    // 托盘图标：复用工程自带的应用图标
    let icon = app.default_window_icon().cloned();

    // 右键菜单
    let mut items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> = Vec::new();
    if let Ok(it) = MenuItem::with_id(&app, "show", "显示主窗口", true, None::<&str>) {
        items.push(Box::new(it));
    }
    if let Ok(sep) = PredefinedMenuItem::separator(&app) {
        items.push(Box::new(sep));
    }
    if let Ok(it) = MenuItem::with_id(&app, "play-pause", "播放 / 暂停", true, None::<&str>) {
        items.push(Box::new(it));
    }
    if let Ok(it) = MenuItem::with_id(&app, "prev", "上一首", true, None::<&str>) {
        items.push(Box::new(it));
    }
    if let Ok(it) = MenuItem::with_id(&app, "next", "下一首", true, None::<&str>) {
        items.push(Box::new(it));
    }
    if let Ok(sep2) = PredefinedMenuItem::separator(&app) {
        items.push(Box::new(sep2));
    }
    if let Ok(it) = MenuItem::with_id(&app, "dlyric", "桌面歌词", true, None::<&str>) {
        items.push(Box::new(it));
    }
    if let Ok(it) = MenuItem::with_id(&app, "quit", "退出", true, None::<&str>) {
        items.push(Box::new(it));
    }

    let refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = items.iter().map(|b| b.as_ref()).collect();
    let menu = Menu::with_items(&app, refs.as_slice()).ok();

    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("飞牛音乐")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "show" => show_main(app),
            "play-pause" => emit_action(app, "play-pause"),
            "prev" => emit_action(app, "prev"),
            "next" => emit_action(app, "next"),
            "dlyric" => {
                let _ = if crate::dlyric::is_open(app) {
                    crate::dlyric::close(app)
                } else {
                    crate::dlyric::open(app)
                };
            }
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });

    if let Some(img) = icon {
        builder = builder.icon(img);
    }
    if let Some(m) = menu {
        builder = builder.menu(&m);
    }
    let _ = builder.build(&app);

    // 首次启动把热键注册上，失败不阻塞启动
    let _ = register_hotkeys(&app);
}

/// 从热键对象里取出方向标识，用于映射到播放动作
fn shortcut_key(s: &Shortcut) -> String {
    let text = s.to_string().to_lowercase();
    if text.ends_with("space") {
        return "space".into();
    }
    if text.ends_with("left") || text.ends_with("arrowleft") {
        return "left".into();
    }
    if text.ends_with("right") || text.ends_with("arrowright") {
        return "right".into();
    }
    String::new()
}

/* ==== 关闭窗口缩到托盘 ==== */
/// 读取「关闭窗口时缩到托盘」开关（存 cfg.ui.trayHideOnClose，默认开）
pub fn hide_on_close() -> bool {
    crate::cfg::read()
        .ui
        .get("trayHideOnClose")
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// 写入「关闭窗口时缩到托盘」开关
pub fn set_hide_on_close(enable: bool) -> Result<(), String> {
    let mut c = crate::cfg::read();
    if !c.ui.is_object() {
        c.ui = serde_json::json!({});
    }
    if let Some(obj) = c.ui.as_object_mut() {
        obj.insert("trayHideOnClose".into(), serde_json::Value::Bool(enable));
    }
    crate::cfg::write(&c)
}

/// 关闭窗口时调用：返回 true 表示已缩到托盘、不要退出进程
pub fn hide_to_tray(app: &AppHandle) -> bool {
    if !hide_on_close() {
        return false;
    }
    match app.get_webview_window("main") {
        Some(w) => {
            let _ = w.hide();
            true
        }
        None => false,
    }
}

/* ==== 全局热键 ==== */
/// 注册 Ctrl+Alt+Space / Ctrl+Alt+Left / Ctrl+Alt+Right 三组全局热键
pub fn register_hotkeys(app: &AppHandle) -> Result<(), String> {
    let gs = app.global_shortcut();
    let list = ["ctrl+alt+space", "ctrl+alt+left", "ctrl+alt+right"];
    for key in list {
        match key.parse::<Shortcut>() {
            Ok(sc) => {
                // 已注册过会返回错误，忽略即可
                let _ = gs.register(sc);
            }
            Err(e) => return Err(format!("热键 {} 解析失败：{}", key, e)),
        }
    }
    Ok(())
}

/* ==== 开机自启：具体实现已挪到 platform 层（win=注册表 / mac=LaunchAgents / linux=autostart） ==== */
pub fn get_autostart() -> bool {
    crate::platform::autostart().is_enabled()
}

pub fn set_autostart(enable: bool) -> Result<(), String> {
    crate::platform::autostart().set_enabled(enable)
}
/* ==== 前端可调用的命令（Marvis 只需把下面三个登记进 generate_handler!） ==== */
/// 读取开机自启状态
#[tauri::command]
pub fn tray_get_autostart() -> bool {
    get_autostart()
}

/// 设置开机自启，返回统一 JSON 结构
#[tauri::command]
pub fn tray_set_autostart(enable: bool) -> serde_json::Value {
    match set_autostart(enable) {
        Ok(_) => serde_json::json!({
            "ok": true,
            "message": if enable { "已设置为开机启动" } else { "已取消开机启动" },
            "data": enable
        }),
        Err(e) => serde_json::json!({ "ok": false, "message": format!("设置失败：{}", e) }),
    }
}

/// 主动缩到托盘（设置页「立即隐藏」按钮用）
#[tauri::command]
pub fn tray_hide(app: AppHandle) -> bool {
    hide_to_tray(&app)
}

/// 读取「关闭窗口时缩到托盘」开关
#[tauri::command]
pub fn tray_get_close_behavior() -> bool {
    hide_on_close()
}

/// 设置「关闭窗口时缩到托盘」，返回统一 JSON 结构
#[tauri::command]
pub fn tray_set_close_behavior(enable: bool) -> serde_json::Value {
    match set_hide_on_close(enable) {
        Ok(_) => serde_json::json!({
            "ok": true,
            "message": if enable { "关闭窗口将缩到托盘，音乐继续播放" } else { "关闭窗口将退出程序" },
            "data": enable
        }),
        Err(e) => serde_json::json!({ "ok": false, "message": format!("保存失败：{}", e) }),
    }
}