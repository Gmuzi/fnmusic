//! 移动端（iOS / Android）桌面歌词占位实现。
//!
//! 手机上不存在"悬浮在其他 App 之上的歌词窗口"，所以这里保留全部命令名与签名，
//! 统一返回「不支持」，前端据此隐藏桌面歌词入口即可。

use serde_json::{json, Value};
use tauri::AppHandle;

fn unsupported() -> Value {
    json!({ "ok": false, "message": "手机端不支持桌面歌词（可用 App 内的歌词页）" })
}

pub fn cfg_of() -> Value {
    // 只给前端读的字段，保持和桌面端结构一致，值固定为"关闭"
    json!({
        "on": false,
        "highlight": "#00ff6a",
        "fontSize": 42,
        "bgAlpha": 0.12,
        "karaoke": true,
        "top": true,
        "lock": false
    })
}

pub fn is_open(_app: &AppHandle) -> bool {
    false
}

pub fn ensure(_app: &AppHandle) {}

pub fn open(_app: &AppHandle) -> Result<(), String> {
    Err("手机端不支持桌面歌词".into())
}

pub fn close(_app: &AppHandle) -> Result<(), String> {
    Ok(())
}

pub fn remember_geometry(_app: &AppHandle) {}

#[tauri::command]
pub async fn dlyric_open(_app: AppHandle) -> Value {
    unsupported()
}

#[tauri::command]
pub async fn dlyric_close(_app: AppHandle) -> Value {
    json!({ "ok": true })
}

#[tauri::command]
pub async fn dlyric_toggle(_app: AppHandle) -> Value {
    unsupported()
}

#[tauri::command]
pub async fn dlyric_is_open(_app: AppHandle) -> bool {
    false
}

#[tauri::command]
pub fn dlyric_cfg() -> Value {
    cfg_of()
}

#[tauri::command]
pub async fn dlyric_set(_app: AppHandle, patch: Value) -> Value {
    let _ = patch;
    unsupported()
}

#[tauri::command]
pub fn dlyric_push(_app: AppHandle, ev: String, payload: Value) -> bool {
    let _ = (ev, payload);
    false
}

#[tauri::command]
pub fn dlyric_fetch(_st: tauri::State<'_, std::sync::Mutex<crate::player::Player>>) -> Value {
    json!({})
}

#[tauri::command]
pub fn dlyric_drag_begin(_app: AppHandle) -> Value {
    json!({ "ok": false })
}

#[tauri::command]
pub fn dlyric_drag_to(_app: AppHandle, dx: f64, dy: f64) {
    let _ = (dx, dy);
}

#[tauri::command]
pub fn dlyric_drag_end(_app: AppHandle) {}
