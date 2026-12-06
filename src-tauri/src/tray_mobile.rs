//! 移动端（iOS / Android）托盘占位实现。
//!
//! 手机上没有系统托盘、也没有开机自启，这几个命令保留同名同签名，
//! 前端不用改，只是拿到「不支持」的结果。

use serde_json::{json, Value};
use tauri::AppHandle;

/// 手机端不做任何托盘初始化
pub fn init(_app: AppHandle) {}

/// 手机端没有"缩到托盘"这回事，永远返回 false（关闭即退出）
pub fn hide_to_tray(_app: &AppHandle) -> bool {
    false
}

#[tauri::command]
pub fn tray_get_autostart() -> bool {
    false
}

#[tauri::command]
pub fn tray_set_autostart(enable: bool) -> Value {
    json!({
        "ok": false,
        "message": "手机端由系统管理启动，无需设置开机自启",
        "data": enable
    })
}

#[tauri::command]
pub fn tray_hide(_app: AppHandle) -> bool {
    false
}

#[tauri::command]
pub fn tray_get_close_behavior() -> bool {
    false
}

#[tauri::command]
pub fn tray_set_close_behavior(enable: bool) -> Value {
    json!({
        "ok": false,
        "message": "手机端没有托盘，关闭即退出",
        "data": enable
    })
}
