/* ============ 文件级操作（真正删 NAS 上的文件，不动本地曲库逻辑） ============ */

use serde_json::{json, Value};

/// 删除飞牛 NAS 上的一个文件。path 是相对音源目录的路径，例如 `/王蓉/我不是黄蓉.flac`
#[tauri::command]
pub fn file_delete(sid: String, path: String) -> Value {
    if path.trim().is_empty() {
        return json!({ "ok": false, "message": "文件路径为空，已取消" });
    }
    let cfg = crate::cfg::read();
    let server = match cfg.find_server(&sid) {
        Some(s) => s,
        None => return json!({ "ok": false, "message": "没找到这个音源的配置，请先到设置里检查" }),
    };
    let url = crate::dav::abs_url(&server, &path);
    let resp = crate::dav::client()
        .delete(&url)
        .header(
            "Authorization",
            crate::dav::basic_auth(&server.username, &server.password),
        )
        .header("User-Agent", "FnMusic/1.0")
        .send();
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
    let cfg = crate::cfg::read();
    let server = match cfg.find_server(&sid) {
        Some(s) => s,
        None => return json!({ "ok": false, "message": "音源配置缺失" }),
    };
    let url = crate::dav::abs_url(&server, &path);
    let resp = crate::dav::client()
        .head(&url)
        .header(
            "Authorization",
            crate::dav::basic_auth(&server.username, &server.password),
        )
        .header("User-Agent", "FnMusic/1.0")
        .send();
    match resp {
        Ok(r) => {
            let code = r.status().as_u16();
            json!({ "ok": true, "message": "", "data": { "exists": (200..300).contains(&code) } })
        }
        Err(e) => json!({ "ok": false, "message": format!("探测失败：{}", e) }),
    }
}