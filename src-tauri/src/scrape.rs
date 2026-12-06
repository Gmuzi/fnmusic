/* ================= 第 22 项：自动刮削（对接 music-tag-web） =================
 * 走 HTTP 接口调 NAS 上的 music-tag-web 容器，不把它的代码链进来（它是 GPL-3.0）。
 * 默认「只入库不写盘」：先拿到候选给用户看，确认后才写回文件标签。
 * 歌名本身错乱时，用 audio fingerprint（acoustid）按声纹认歌，不依赖文件名。
 */

use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Cfg {
    pub base: String,
    pub user: String,
    pub pass: String,
}

fn cfg_path() -> PathBuf {
    crate::platform::data_dir().join("scrape.json")
}

pub fn load_cfg() -> Result<Cfg, String> {
    let p = cfg_path();
    if !p.exists() {
        let _ = std::fs::write(
            &p,
            serde_json::to_string_pretty(&json!({
                "base": "http://127.0.0.1:8001",
                "user": "admin",
                "pass": "",
                "note": "music-tag-web 的地址与账号；base 改成你自己的地址，pass 填你自己的"
            }))
            .unwrap_or_default(),
        );
        return Err(format!("首次使用，请先填这个文件：{}", p.display()));
    }
    let txt = std::fs::read_to_string(&p).map_err(|e| e.to_string())?;
    let v: Value = serde_json::from_str(&txt).map_err(|e| format!("配置格式错: {e}"))?;
    Ok(Cfg {
        base: v["base"].as_str().unwrap_or("").trim_end_matches('/').to_string(),
        user: v["user"].as_str().unwrap_or("").to_string(),
        pass: v["pass"].as_str().unwrap_or("").to_string(),
    })
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("HTTP 初始化失败: {e}"))
}

/// music-tag-web 用 rest_framework_jwt：POST /api/token/ 换 token，后续带 Authorization: JWT xxx
pub fn login(c: &Cfg) -> Result<String, String> {
    let cl = client()?;
    let url = format!("{}/api/token/", c.base);
    let r = cl
        .post(&url)
        .json(&json!({"username": c.user, "password": c.pass}))
        .send()
        .map_err(|e| format!("连不上 {}: {e}", c.base))?;
    let code = r.status().as_u16();
    let body = r.text().unwrap_or_default();
    if !(200..300).contains(&code) {
        return Err(format!("登录失败 HTTP {code}: {}", body.chars().take(160).collect::<String>()));
    }
    let v: Value = serde_json::from_str(&body).map_err(|e| format!("登录返回不是 JSON: {e}"))?;
    v["token"].as_str().map(|s| s.to_string()).ok_or("登录返回里没有 token".into())
}

fn post(c: &Cfg, token: &str, path: &str, body: Value) -> Result<Value, String> {
    let cl = client()?;
    let url = format!("{}{}", c.base, path);
    let r = cl
        .post(&url)
        .header("Authorization", format!("JWT {token}"))
        .json(&body)
        .send()
        .map_err(|e| format!("请求失败: {e}"))?;
    let code = r.status().as_u16();
    let txt = r.text().unwrap_or_default();
    if !(200..300).contains(&code) {
        return Err(format!("HTTP {code}: {}", txt.chars().take(200).collect::<String>()));
    }
    Ok(serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "raw": txt })))
}

/// 按平台找候选：resource = netease / migu / qmusic / kugou / acoustid / smart_tag
pub fn fetch_by_title(c: &Cfg, token: &str, resource: &str, full_path: &str, title: &str) -> Result<Value, String> {
    post(
        c,
        token,
        "/api/fetch_id3_by_title",
        json!({"resource": resource, "full_path": full_path, "title": title}),
    )
}

/// 智能刮削：容器内并行跑 migu/qmusic/netease，自己挑最优
pub fn smart_tag(c: &Cfg, token: &str, full_path: &str, title: &str) -> Result<Value, String> {
    fetch_by_title(c, token, "smart_tag", full_path, title)
}

/// 声纹识别：resource==acoustid 时容器会把 title 当文件路径走指纹
pub fn acoustid(c: &Cfg, token: &str, full_path: &str) -> Result<Value, String> {
    fetch_by_title(c, token, "acoustid", full_path, full_path)
}

/// 写回文件标签（只有明确调用才执行）
pub fn apply_id3(c: &Cfg, token: &str, full_path: &str, music_info: Value) -> Result<Value, String> {
    post(
        c,
        token,
        "/api/update_id3",
        json!({"file_full_path": full_path, "music_info": music_info}),
    )
}

// ---------------- Tauri 命令 ----------------

#[tauri::command]
pub fn scrape_probe() -> Value {
    match load_cfg() {
        Err(e) => json!({"ok": false, "msg": e}),
        Ok(c) => match login(&c) {
            Ok(_) => json!({"ok": true, "msg": format!("连通 {}", c.base)}),
            Err(e) => json!({"ok": false, "msg": e}),
        },
    }
}

/// 单首试刮（不写盘）：先智能匹配，空了再用声纹兜底
#[tauri::command]
pub fn scrape_preview(song_id: String) -> Value {
    let c = match load_cfg() {
        Ok(c) => c,
        Err(e) => return json!({"ok": false, "msg": e}),
    };
    let song = match crate::db::get_song(&song_id) {
        Some(s) => s,
        None => return json!({"ok": false, "msg": "库里找不到这首歌"}),
    };
    let full = if !song.url.is_empty() { song.url.clone() } else { song.local_path.clone() };
    let title = if song.title.is_empty() { song.file_name.clone() } else { song.title.clone() };
    let token = match login(&c) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "msg": e}),
    };
    let mut v = smart_tag(&c, &token, &full, &title).unwrap_or(json!({}));
    let empty = v.as_array().map(|a| a.is_empty()).unwrap_or(true);
    let mut from = "smart_tag";
    if empty {
        v = acoustid(&c, &token, &full).unwrap_or(json!({}));
        from = "acoustid";
    }
    json!({"ok": true, "source": from, "candidates": v, "path": full})
}

/// 确认后写回这一首
#[tauri::command]
pub fn scrape_apply_one(song_id: String, music_info: Value) -> Value {
    let c = match load_cfg() {
        Ok(c) => c,
        Err(e) => return json!({"ok": false, "msg": e}),
    };
    let song = match crate::db::get_song(&song_id) {
        Some(s) => s,
        None => return json!({"ok": false, "msg": "库里找不到这首歌"}),
    };
    let full = if !song.url.is_empty() { song.url.clone() } else { song.local_path.clone() };
    let token = match login(&c) {
        Ok(t) => t,
        Err(e) => return json!({"ok": false, "msg": e}),
    };
    match apply_id3(&c, &token, &full, music_info) {
        Ok(_) => json!({"ok": true, "msg": "已写回文件标签"}),
        Err(e) => json!({"ok": false, "msg": e}),
    }
}
