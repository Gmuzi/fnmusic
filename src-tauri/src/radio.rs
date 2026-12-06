/* =========================================================================
 * 第 9 项：网络电台
 * 内置清单写在代码里，远程搜索走 Radio Browser 公开 API
 * 自定义电台复用 cfg 的 ui 字段持久化，不另建存储
 * ========================================================================= */

use crate::cfg;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

const UA: &str = "FnMusic/1.0 (Tauri Desktop)";
const API_SEARCH: &str = "https://de1.api.radio-browser.info/json/stations/search";
const API_TOP: &str = "https://de1.api.radio-browser.info/json/stations/topclick/60";

/* ==== 数据结构 ==== */
/// 电台条目
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Station {
    pub id: String,
    pub name: String,
    pub url: String,
    pub country: String,
    pub genre: String,
    pub bitrate: u32,
    pub favicon: String,
}

/* ==== HTTP ==== */
fn client() -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(10))
            .connect_timeout(Duration::from_secs(6))
            .user_agent(UA)
            .build()
            .unwrap_or_default()
    })
}

fn md5hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

fn mk(name: &str, url: &str, country: &str, genre: &str, bitrate: u32) -> Station {
    Station {
        id: md5hex(url),
        name: name.to_string(),
        url: url.to_string(),
        country: country.to_string(),
        genre: genre.to_string(),
        bitrate: bitrate,
        favicon: String::new(),
    }
}

/* ==== 内置清单（公开直链流，mp3/aac，无需登录） ==== */
/// 内置电台清单，至少 30 个，覆盖流行 / 古典 / 爵士 / 新闻 / 电子
pub fn builtin() -> Vec<Station> {
    vec![
        // —— SomaFM（电子 / 氛围为主） ——
        mk("Groove Salad", "https://ice1.somafm.com/groovesalad-128-mp3", "美国", "电子", 128),
        mk("Drone Zone", "https://ice1.somafm.com/dronezone-128-mp3", "美国", "电子", 128),
        mk("Deep Space One", "https://ice1.somafm.com/deepspaceone-128-mp3", "美国", "电子", 128),
        mk("Lush", "https://ice1.somafm.com/lush-128-mp3", "美国", "流行", 128),
        mk("Indie Pop Rocks", "https://ice1.somafm.com/indiepop-128-mp3", "美国", "流行", 128),
        mk("Secret Agent", "https://ice1.somafm.com/secretagent-128-mp3", "美国", "电子", 128),
        mk("Beat Blender", "https://ice1.somafm.com/beatblender-128-mp3", "美国", "电子", 128),
        mk("Space Station Soma", "https://ice1.somafm.com/spacestation-128-mp3", "美国", "电子", 128),
        mk("The Trip", "https://ice1.somafm.com/thetrip-128-mp3", "美国", "电子", 128),
        mk("PopTron", "https://ice1.somafm.com/poptron-128-mp3", "美国", "流行", 128),
        mk("Underground 80s", "https://ice1.somafm.com/u80s-128-mp3", "美国", "流行", 128),
        mk("Boot Liquor", "https://ice1.somafm.com/bootliquor-128-mp3", "美国", "流行", 128),
        mk("Suburbs of Goa", "https://ice1.somafm.com/suburbsofgoa-128-mp3", "美国", "电子", 128),
        mk("Mission Control", "https://ice1.somafm.com/missioncontrol-128-mp3", "美国", "电子", 128),
        // —— Radio France ——
        mk("FIP", "https://icecast.radiofrance.fr/fip-midfi.mp3", "法国", "爵士", 128),
        mk("FIP Jazz", "https://icecast.radiofrance.fr/fipjazz-midfi.mp3", "法国", "爵士", 128),
        mk("France Musique", "https://icecast.radiofrance.fr/francemusique-midfi.mp3", "法国", "古典", 128),
        mk("France Inter", "https://icecast.radiofrance.fr/franceinter-midfi.mp3", "法国", "新闻", 128),
        mk("France Info", "https://icecast.radiofrance.fr/franceinfo-midfi.mp3", "法国", "新闻", 128),
        // —— 瑞士 SRG ——
        mk("Radio Swiss Jazz", "https://stream.srg-ssr.ch/m/rsj/mp3_128", "瑞士", "爵士", 128),
        mk("Radio Swiss Classic", "https://stream.srg-ssr.ch/m/rsc_de/mp3_128", "瑞士", "古典", 128),
        mk("Radio Swiss Pop", "https://stream.srg-ssr.ch/m/rsp/mp3_128", "瑞士", "流行", 128),
        // —— 181.FM ——
        mk("181.FM Classical", "https://listen.181fm.com/181-classical_128k.mp3", "美国", "古典", 128),
        mk("181.FM Jazz", "https://listen.181fm.com/181-jazz_128k.mp3", "美国", "爵士", 128),
        mk("181.FM Smooth Jazz", "https://listen.181fm.com/181-smoothjazz_128k.mp3", "美国", "爵士", 128),
        mk("181.FM Power", "https://listen.181fm.com/181-power_128k.mp3", "美国", "流行", 128),
        mk("181.FM Chillout", "https://listen.181fm.com/181-chillout_128k.mp3", "美国", "电子", 128),
        mk("181.FM The Beat", "https://listen.181fm.com/181-beat_128k.mp3", "美国", "电子", 128),
        mk("181.FM Oldies", "https://listen.181fm.com/181-oldies_128k.mp3", "美国", "流行", 128),
        mk("181.FM 80s", "https://listen.181fm.com/181-80s_128k.mp3", "美国", "流行", 128),
        // —— 其他公开流 ——
        mk("Radio Paradise", "https://stream.radioparadise.com/mp3-128", "美国", "流行", 128),
        mk("Radio Paradise Mellow", "https://stream.radioparadise.com/mellow-128", "美国", "流行", 128),
        mk("KEXP", "https://kexp-mp3-128.streamguys1.com/kexp128.mp3", "美国", "流行", 128),
        mk("SomaFM Groove Salad Classic", "https://ice1.somafm.com/gsclassic-128-mp3", "美国", "电子", 128),
        mk("SomaFM Fluid", "https://ice1.somafm.com/fluid-128-mp3", "美国", "电子", 128),
    ]
}

/* ==== 远程搜索 ==== */
/// 把 Radio Browser 返回项转成 Station
fn from_value(v: &Value) -> Option<Station> {
    let url = v
        .get("url_resolved")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("url").and_then(|x| x.as_str()))
        .unwrap_or("")
        .trim()
        .to_string();
    if url.is_empty() {
        return None;
    }
    // 工程播放器只能吃 mp3/aac 这类可寻址流，m3u8 之类跳过
    let low = url.to_lowercase();
    if low.contains(".m3u8") || low.contains(".pls") {
        return None;
    }
    let codec = v.get("codec").and_then(|x| x.as_str()).unwrap_or("").to_lowercase();
    if !codec.is_empty() && codec != "mp3" && codec != "aac" && codec != "aac+" && codec != "ogg" {
        return None;
    }
    Some(Station {
        id: md5hex(&url),
        name: v.get("name").and_then(|x| x.as_str()).unwrap_or("未命名电台").trim().to_string(),
        url: url,
        country: v.get("country").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        genre: {
            let tags = v.get("tags").and_then(|x| x.as_str()).unwrap_or("");
            tags.split(',').next().unwrap_or("").trim().to_string()
        },
        bitrate: v.get("bitrate").and_then(|x| x.as_u64()).unwrap_or(0) as u32,
        favicon: v.get("favicon").and_then(|x| x.as_str()).unwrap_or("").to_string(),
    })
}

/// 远程搜索：关键词为空时返回热门；失败重试一次
pub fn search(keyword: &str, limit: usize) -> Result<Vec<Station>, String> {
    let lim = limit.clamp(1, 100).to_string();
    let kw = keyword.trim().to_string();
    let mut last = String::from("未知错误");
    for _ in 0..2 {
        let resp = if kw.is_empty() {
            client().get(API_TOP).send()
        } else {
            client()
                .get(API_SEARCH)
                .query(&[
                    ("name", kw.clone()),
                    ("limit", lim.clone()),
                    ("hidebroken", "true".to_string()),
                    ("order", "clickcount".to_string()),
                    ("reverse", "true".to_string()),
                ])
                .send()
        };
        match resp {
            Ok(r) if r.status().is_success() => match r.json::<Value>() {
                Ok(Value::Array(arr)) => {
                    let out: Vec<Station> = arr.iter().filter_map(from_value).collect();
                    return Ok(out);
                }
                _ => last = "返回格式不是数组".to_string(),
            },
            Ok(r) => last = format!("服务返回状态 {}", r.status().as_u16()),
            Err(e) => last = format!("网络错误：{}", e),
        }
    }
    Err(last)
}

/* ==== 自定义电台（cfg.ui.radios） ==== */
fn read_custom(c: &cfg::Cfg) -> Vec<Station> {
    c.ui
        .get("radios")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<Station>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

fn write_custom(list: &[Station]) -> Result<(), String> {
    let mut c = cfg::read();
    if !c.ui.is_object() {
        c.ui = json!({});
    }
    let arr: Vec<Value> = list
        .iter()
        .map(|s| serde_json::to_value(s).unwrap_or_else(|_| json!({})))
        .collect();
    if let Some(obj) = c.ui.as_object_mut() {
        obj.insert("radios".into(), Value::Array(arr));
    }
    cfg::write(&c)
}

/// 列出用户自己添加的电台
pub fn list_custom() -> Vec<Station> {
    read_custom(&cfg::read())
}

/// 添加自定义电台
pub fn add_custom(name: &str, url: &str) -> Result<Station, String> {
    let n = name.trim().to_string();
    let u = url.trim().to_string();
    if n.is_empty() {
        return Err("请填写电台名称".into());
    }
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err("流地址必须是 http:// 或 https:// 开头".into());
    }
    let mut list = list_custom();
    if list.iter().any(|s| s.url == u) {
        return Err("这个流地址已经在列表里了".into());
    }
    let st = Station {
        id: md5hex(&u),
        name: n,
        url: u,
        country: "自定义".into(),
        genre: "自定义".into(),
        bitrate: 0,
        favicon: String::new(),
    };
    list.push(st.clone());
    write_custom(&list)?;
    Ok(st)
}

/// 移除自定义电台
pub fn remove_custom(id: &str) -> Result<(), String> {
    let list = list_custom();
    let next: Vec<Station> = list.into_iter().filter(|s| s.id != id).collect();
    write_custom(&next)
}

/* ==== 前端命令 ==== */
/// 内置电台清单
#[tauri::command]
pub fn radio_builtin() -> Value {
    json!({ "ok": true, "message": "", "data": builtin() })
}

/// 远程搜索电台
#[tauri::command]
pub async fn radio_search(keyword: String, limit: Option<u32>) -> Value {
    let lim = limit.unwrap_or(30) as usize;
    tauri::async_runtime::spawn_blocking(move || match search(&keyword, lim) {
        Ok(list) => json!({ "ok": true, "message": format!("找到 {} 个电台", list.len()), "data": list }),
        Err(e) => json!({ "ok": false, "message": format!("搜索失败：{}", e) }),
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("搜索线程异常：{}", e) }))
}

/// 自定义电台列表
#[tauri::command]
pub fn radio_custom_list() -> Value {
    json!({ "ok": true, "message": "", "data": list_custom() })
}

/// 添加自定义电台
#[tauri::command]
pub fn radio_custom_add(name: String, url: String) -> Value {
    match add_custom(&name, &url) {
        Ok(st) => json!({ "ok": true, "message": "已添加", "data": st }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 移除自定义电台
#[tauri::command]
pub fn radio_custom_remove(id: String) -> Value {
    match remove_custom(&id) {
        Ok(_) => json!({ "ok": true, "message": "已删除" }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}