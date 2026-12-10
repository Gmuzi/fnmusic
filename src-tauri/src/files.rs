/* ============ 文件级操作（真正删 NAS 上的文件，不动本地曲库逻辑） ============ */

use serde_json::{json, Value};

/// 只接受音源目录内的相对路径：不允许绝对 URL（防止把账号密码和删除动作送到别的主机），
/// 也不允许 `..` 跳级（防止越过音源根目录删到别处）。
fn safe_rel(path: &str) -> Result<(), &'static str> {
    let p = path.trim();
    if p.is_empty() {
        return Err("文件路径为空，已取消");
    }
    let lower = p.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || p.contains("://") {
        return Err("只接受音源目录内的相对路径，已取消");
    }
    if p.split('/').any(|seg| seg == "..") {
        return Err("路径不能包含 ..，已取消");
    }
    Ok(())
}

/// 删除飞牛 NAS 上的一个文件。path 是相对音源目录的路径，例如 `/王蓉/我不是黄蓉.flac`
#[tauri::command]
pub fn file_delete(sid: String, path: String) -> Value {
    if let Err(msg) = safe_rel(&path) {
        return json!({ "ok": false, "message": msg });
    }
    let cfg = crate::cfg::read();
    let server = match cfg.find_server(&sid) {
        Some(s) => s,
        None => return json!({ "ok": false, "message": "没找到这个音源的配置，请先到设置里检查" }),
    };
    let url = crate::dav::abs_url(&server, &path);
    let mut rb = crate::dav::client_for(&server).delete(&url).header("User-Agent", "FnMusic/1.0");
    if let Some(a) = crate::dav::auth_for(&server, &url) {
        rb = rb.header("Authorization", a);
    }
    let resp = rb.send();
    match resp {
        Ok(r) => {
            let code = r.status().as_u16();
            if (200..300).contains(&code) || code == 204 {
                json!({ "ok": true, "message": "已从 NAS 删除", "data": { "path": path } })
            } else if code == 401 || code == 403 {
                json!({ "ok": false, "message": format!("NAS 拒绝删除（{}），检查账号是否有写权限", code) })
            } else {
                json!({ "ok": false, "message": format!("删除失败，NAS 返回 {}", code) })
            }
        }
        Err(e) => json!({ "ok": false, "message": format!("删除失败：{}", e) }),
    }
}

/// 给界面用：确认某个文件还在不在（删除后校验一次）
#[tauri::command]
pub fn file_exists(sid: String, path: String) -> Value {
    if let Err(msg) = safe_rel(&path) {
        return json!({ "ok": false, "message": msg });
    }
    let cfg = crate::cfg::read();
    let server = match cfg.find_server(&sid) {
        Some(s) => s,
        None => return json!({ "ok": false, "message": "音源配置缺失" }),
    };
    let url = crate::dav::abs_url(&server, &path);
    let mut rb = crate::dav::client_for(&server).head(&url).header("User-Agent", "FnMusic/1.0");
    if let Some(a) = crate::dav::auth_for(&server, &url) {
        rb = rb.header("Authorization", a);
    }
    let resp = rb.send();
    match resp {
        Ok(r) => {
            let code = r.status().as_u16();
            json!({ "ok": true, "message": "", "data": { "exists": (200..300).contains(&code) } })
        }
        Err(e) => json!({ "ok": false, "message": format!("探测失败：{}", e) }),
    }
}