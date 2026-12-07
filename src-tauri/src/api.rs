use crate::{cfg, dav, db, lyric, player};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::{Emitter, State, Window};

#[tauri::command]
pub fn cfg_get() -> Value {
    let c = cfg::read();
    serde_json::to_value(&c).unwrap_or_else(|_| json!({}))
}

#[tauri::command]
pub fn cfg_save(payload: Value) -> Value {
    let cur = cfg::read();
    let pick_arr = |key: &str, fallback: Vec<Value>| -> Vec<Value> {
        payload
            .get(key)
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or(fallback)
    };
    let pick_obj = |key: &str, fallback: Value| -> Value {
        match payload.get(key) {
            Some(v) if v.is_object() => v.clone(),
            _ => fallback,
        }
    };
    // ui 必须「合并」而不是「整体替换」：
    // 前端只缓存了自己关心的几个键（主题/歌词颜色），而 dlyric（桌面歌词字号/颜色/坐标/尺寸）
    // 和 gapless 是后端自己写的。以前整体替换 = 前端随便存一次，就把用户刚调好的
    // 桌面上歌词大小位置冲回旧值，重启后看着就像"设置没保存"。
    // 这里再加一道保险：这两个键只认后端，前端传来的同名字段直接忽略。
    let mut ui = cur.ui.clone();
    if !ui.is_object() {
        ui = json!({});
    }
    if let Some(src) = payload.get("ui").and_then(|v| v.as_object()) {
        if let Some(dst) = ui.as_object_mut() {
            for (k, v) in src {
                if k == "dlyric" || k == "gapless" || k == "gaplessMode" || k == "uiAt" {
                    continue;
                }
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    // uiAt = 「本机外观最后一次被改」的时间戳，账号云同步靠它做最后写入者优先。
    // 只接受前端传来的、且比现有更新的值：别让一份旧快照把时间戳往回拨。
    let incoming_at = payload
        .get("ui")
        .and_then(|v| v.get("uiAt"))
        .and_then(|v| v.as_u64())
        .unwrap_or(0);
    let cur_at = ui.get("uiAt").and_then(|v| v.as_u64()).unwrap_or(0);
    if incoming_at > cur_at {
        if let Some(dst) = ui.as_object_mut() {
            dst.insert("uiAt".into(), json!(incoming_at));
        }
    }
    let next = cfg::Cfg {
        servers: pick_arr("servers", cur.servers),
        folders: pick_arr("folders", cur.folders),
        ui,
        name_fixes: pick_obj("nameFixes", cur.name_fixes),
        cloud: cur.cloud.clone(),
    };
    match cfg::write(&next) {
        Ok(_) => json!({ "ok": true, "cfg": serde_json::to_value(&next).unwrap_or(json!({})) }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub async fn dav_test(server: Value) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let s = cfg::Server::from_value(&server);
        if s.base_url.is_empty() {
            return json!({ "ok": false, "message": "请先填写 WebDAV 地址" });
        }
        let path = if s.music_path.trim().is_empty() {
            "/".to_string()
        } else {
            s.music_path.clone()
        };
        match dav::dav_request(&s, "PROPFIND", &path, Some("0"), Some(
            "<?xml version=\"1.0\" encoding=\"utf-8\" ?><d:propfind xmlns:d=\"DAV:\"><d:prop><d:resourcetype/></d:prop></d:propfind>",
        )) {
            Ok((401, _)) => json!({ "ok": false, "message": "认证失败：用户名或密码不正确" }),
            Ok((404, _)) => json!({ "ok": false, "message": "目录不存在，请检查「音乐目录」" }),
            Ok((code, _)) if code >= 400 => json!({ "ok": false, "message": format!("服务器返回状态 {}", code) }),
            Ok((code, _)) => json!({ "ok": true, "message": format!("连接成功（HTTP {}）", code) }),
            Err(e) => json!({ "ok": false, "message": format!("连接失败：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("测试线程异常：{}", e) }))
}

#[tauri::command]
pub async fn dav_scan(app: tauri::AppHandle, id: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = cfg::read();
        let server = match c.find_server(&id) {
            Some(s) => s,
            None => return json!({ "ok": false, "message": "服务器配置不存在" }),
        };
        let app2 = app.clone();
        let cb = move |n: usize| {
            let _ = app2.emit("scan-progress", json!({ "done": false, "count": n }));
        };
        match dav::scan_dav(&server, &cb) {
            Ok(list) => {
                let _ = app.emit(
                    "scan-progress",
                    json!({ "done": true, "count": list.len() }),
                );
                json!({
                    "ok": true,
                    "songs": list,
                    "message": format!("扫描完成，共 {} 首", list.len())
                })
            }
            Err(e) => json!({ "ok": false, "message": format!("扫描失败：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("扫描线程异常：{}", e) }))
}

#[tauri::command]
pub async fn local_pick() -> Value {
    #[cfg(desktop)]
    {
        return tauri::async_runtime::spawn_blocking(move || {
            match rfd::FileDialog::new()
                .set_title("选择本地音乐文件夹")
                .pick_folder()
            {
                Some(p) => json!({ "ok": true, "dir": p.to_string_lossy() }),
                None => json!({ "ok": false }),
            }
        })
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    }
    #[cfg(not(desktop))]
    {
        json!({ "ok": false, "message": "手机端不支持选择本地文件夹，请用飞牛云音源" })
    }
}

#[tauri::command]
pub async fn local_scan(dir: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        if dir.trim().is_empty() {
            return json!({ "ok": false, "message": "文件夹路径为空" });
        }
        if !std::path::Path::new(&dir).exists() {
            return json!({ "ok": false, "message": "文件夹不存在" });
        }
        let list = dav::scan_local(&dir, &|_n: usize| {});
        json!({
            "ok": true,
            "songs": list,
            "message": format!("扫描完成，共 {} 首", list.len())
        })
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("扫描线程异常：{}", e) }))
}

#[tauri::command]
pub async fn lyric_get(song: Value) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        if !song.is_object() {
            return json!({ "ok": false, "lrc": "" });
        }
        lyric::get(&song)
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "lrc": "", "message": format!("歌词线程异常：{}", e) }))
}

#[tauri::command]
pub fn name_fix(id: String, title: String, artist: String) -> Value {
    if id.is_empty() || title.is_empty() {
        return json!({ "ok": false });
    }
    let mut c = cfg::read();
    if let Some(obj) = c.name_fixes.as_object_mut() {
        obj.insert(id, json!({ "title": title, "artist": artist }));
    }
    match cfg::write(&c) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn net_identify() -> Value {
    let user_data = cfg::config_path()
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();
    json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": crate::platform::OS,
        "userData": user_data
    })
}

#[tauri::command]
pub fn win_action(window: Window, action: String) {
    match action.as_str() {
        "min" => {
            // 最小化/最大化是桌面窗口概念，iOS 上这些方法根本不存在
            #[cfg(desktop)]
            {
                let _ = window.minimize();
            }
            #[cfg(not(desktop))]
            {
                let _ = &window;
            }
        }
        "max" => {
            #[cfg(desktop)]
            {
                if window.is_maximized().unwrap_or(false) {
                    let _ = window.unmaximize();
                } else {
                    let _ = window.maximize();
                }
            }
        }
        "close" => {
            let _ = window.close();
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// 播放器（Rust 侧音频引擎）
// ---------------------------------------------------------------------------
#[tauri::command]
pub fn player_play(st: State<'_, Mutex<player::Player>>, src: String) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Play(src));
    }
}

#[tauri::command]
pub fn player_play_at(st: State<'_, Mutex<player::Player>>, src: String, pos: f64) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::PlayAt(src, pos));
    }
}

/// 淡出但保持解码（接管撤销的 3 秒）
#[tauri::command]
pub fn player_duck(st: State<'_, Mutex<player::Player>>, on: bool) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Duck(on));
    }
}

#[tauri::command]
pub fn player_pause(st: State<'_, Mutex<player::Player>>) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Pause);
    }
}

#[tauri::command]
pub fn player_resume(st: State<'_, Mutex<player::Player>>) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Resume);
    }
}

#[tauri::command]
pub fn player_toggle(st: State<'_, Mutex<player::Player>>) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Toggle);
    }
}

#[tauri::command]
pub fn player_stop(st: State<'_, Mutex<player::Player>>) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Stop);
    }
}

#[tauri::command]
pub fn js_note(msg: String) {
    player::plog(&format!("JS {}", msg));
}

#[tauri::command]
pub fn player_seek(st: State<'_, Mutex<player::Player>>, pos: f64) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Seek(pos));
    }
}

#[tauri::command]
pub fn player_volume(st: State<'_, Mutex<player::Player>>, v: f64) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Volume(v as f32));
    }
}

#[tauri::command]
pub fn player_mute(st: State<'_, Mutex<player::Player>>, m: bool) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Mute(m));
    }
}

/// 无缝切歌三态：mode = "off" / "hard" / "fade"；不传参数 = 只查询。
/// `on` 是老接口（云端账号同步的 gapless 布尔还在用）：true→fade、false→off。
/// 落盘到 config.ui.gaplessMode（另写一份 gapless 布尔给老逻辑读），
/// 这样关机重启后保持上次选择，不用每次开软件都点一遍。
#[tauri::command]
pub fn player_gapless(on: Option<bool>, mode: Option<String>) -> Value {
    let mut cfg = cfg::read();
    let cur_on = cfg
        .ui
        .get("gapless")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let cur_mode = cfg
        .ui
        .get("gaplessMode")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .unwrap_or_else(|| if cur_on { "fade".into() } else { "off".into() });

    let want: Option<&str> = match (mode.as_deref(), on) {
        (Some(m), _) => Some(match m {
            "off" => "off",
            "hard" => "hard",
            _ => "fade",
        }),
        (None, Some(true)) => Some("fade"),
        (None, Some(false)) => Some("off"),
        (None, None) => None,
    };

    let out_mode = match want {
        Some(m) => {
            if !cfg.ui.is_object() {
                cfg.ui = json!({});
            }
            if let Some(obj) = cfg.ui.as_object_mut() {
                obj.insert("gaplessMode".into(), json!(m));
                // 老布尔同步写一份：关掉=关，硬接/淡化都算"在无缝"
                obj.insert("gapless".into(), json!(m != "off"));
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                obj.insert("uiAt".into(), json!(now));
            }
            let _ = cfg::write(&cfg);
            m.to_string()
        }
        None => cur_mode,
    };

    let v = player::set_switch_mode(match out_mode.as_str() {
        "off" => player::SW_OFF,
        "hard" => player::SW_HARD,
        _ => player::SW_FADE,
    });
    let name = match v {
        player::SW_OFF => "off",
        player::SW_HARD => "hard",
        _ => "fade",
    };
    json!({ "ok": true, "on": v != player::SW_OFF, "mode": name })
}

/// 交叉淡化时长：前端按两首歌的过渡评分下发（毫秒），0~12000 之间夹住。
/// 0 是合法的：硬接模式完全不淡化，靠它把淡化段关掉。
#[tauri::command]
pub fn player_fade(ms: u32) -> Value {
    player::set_fade_ms(ms);
    json!({ "ok": true, "ms": ms.min(12000) })
}

#[tauri::command]
pub fn player_state(st: State<'_, Mutex<player::Player>>) -> Value {    match st.lock() {
        Ok(p) => serde_json::to_value(p.status()).unwrap_or_else(|_| json!({})),
        Err(_) => json!({}),
    }
}

// ---------------------------------------------------------------------------
// 曲库（第 1 项）：SQLite 数据层命令
// ---------------------------------------------------------------------------
#[tauri::command]
pub fn lib_all() -> Value {
    let songs = db::load_all();
    json!({ "ok": true, "songs": songs })
}

#[tauri::command]
pub fn lib_stats() -> Value {
    db::stats()
}

#[tauri::command]
pub fn lib_sync_source(sid: String, songs: Vec<dav::Song>) -> Value {
    match db::sync_source(&sid, &songs) {
        Ok(removed) => json!({ "ok": true, "count": songs.len(), "removed": removed }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_sync_folder(dir: String, songs: Vec<dav::Song>) -> Value {
    match db::sync_folder(&dir, &songs) {
        Ok(removed) => json!({ "ok": true, "count": songs.len(), "removed": removed }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_forget_source(sid: String) -> Value {
    match db::forget_source(&sid) {
        Ok(n) => json!({ "ok": true, "removed": n }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_forget_folder(dir: String) -> Value {
    match db::forget_folder(&dir) {
        Ok(n) => json!({ "ok": true, "removed": n }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 第 3 项：标签编辑（手工改过的标签，重扫不覆盖）
#[tauri::command]
pub fn lib_tag_save(id: String, title: String, artist: String, album: String) -> Value {
    if id.is_empty() {
        return json!({ "ok": false, "message": "缺少歌曲 id" });
    }
    let t = if title.trim().is_empty() {
        "未知歌曲".to_string()
    } else {
        title.trim().to_string()
    };
    match db::update_tags(&id, &t, artist.trim(), album.trim()) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 只清本地可重建的镜像缓存（收藏/歌单/次数），绝不动 outbox
/// —— 退出登录/清缓存走这里，不能靠「逐个取消收藏」，那会把服务端数据一起删了
#[tauri::command]
pub fn lib_clear_cache() -> Value {
    db::clear_cache();
    json!({ "ok": true, "pending": db::outbox_count() })
}

#[tauri::command]
pub fn lib_play(id: String, finished: bool) -> Value {
    let _ = db::mark_played(&id, finished);
    json!({ "ok": true })
}

#[tauri::command]
pub fn lib_recent(limit: Option<usize>) -> Value {
    let ids = db::recent_ids(limit.unwrap_or(100));
    let mut songs = Vec::new();
    for id in ids {
        if let Some(s) = db::get_song(&id) {
            songs.push(s);
        }
    }
    json!({ "ok": true, "songs": songs })
}

/// 界面偏好（主题/歌词配色/音质…）读服务端：跨端一套设置，重启不再复原
#[tauri::command]
pub async fn cloud_prefs_get() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        match cli
            .get(format!("{}/api/prefs", c.base_url))
            .bearer_auth(&c.token)
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 写界面偏好：只传要改的键，服务端做顶层合并并按 at 判新旧
#[tauri::command]
pub async fn cloud_prefs_put(prefs: Value, at: Option<i64>) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        let at = at.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        });
        match cli
            .put(format!("{}/api/prefs", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "prefs": prefs, "at": at }))
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 播放现场（队列/当前曲/进度）读服务端：和网页端共用一张 session 表，
/// 主屏 App、Safari、这台 Windows 机器都接着同一首。
/// 服务端是唯一数据源 —— 本机不存现场，避免重装/换机就断档。
#[tauri::command]
pub async fn cloud_session_get() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        match cli
            .get(format!("{}/api/session", c.base_url))
            .bearer_auth(&c.token)
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 写播放现场：客户端带 client_ts 做 last-write-wins，服务端返回最终那一份
#[tauri::command]
pub async fn cloud_session_put(session: Value, client_ts: Option<i64>, device: Option<String>) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        let ts = client_ts.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0)
        });
        let dev = device.unwrap_or_else(|| "desktop".to_string());
        match cli
            .put(format!("{}/api/session", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "session": session, "client_ts": ts, "device": dev }))
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 听歌统计的「时长明细」：读服务端那一份。
/// 和 play_counts 分工不同 —— 那边是次数，这边是秒数/歌手榜/歌曲榜。
/// 启动登录成功后拉一次，与本机同键取大合并，就不会再出现「重装/启动后时长归零」。
#[tauri::command]
pub async fn cloud_stats_get() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        match cli
            .get(format!("{}/api/stats/blob", c.base_url))
            .bearer_auth(&c.token)
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 听歌统计的「时长明细」：整份写回服务端（合并由客户端做，服务端只存最新）
#[tauri::command]
pub async fn cloud_stats_put(stats: Value) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(15))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        match cli
            .put(format!("{}/api/stats/blob", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "stats": stats }))
            .send()
        {
            Ok(r) => match r.json::<Value>() {
                Ok(j) => j,
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            },
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 一键清零播放数据：先清服务端（次数/时长/最近播放/中间表），再清本机（次数、历史）。
/// 顺序不能反 —— 客户端只会往上合并，先清本机的话下一次心跳就把旧数推回服务端了。
#[tauri::command]
pub async fn stats_wipe_all() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let mut remote = json!({ "ok": false, "message": "未登录服务端，只清了本机" });
        let cloud = cfg::read().cloud();
        let cloud_ready = match &cloud {
            Some(c) if c.ready() => Some(c.clone()),
            _ => None,
        };
        if let Some(c) = cloud_ready {
            let cli = reqwest::blocking::Client::builder()
                .danger_accept_invalid_certs(true)
                .timeout(std::time::Duration::from_secs(20))
                .build();
            remote = match cli {
                Ok(cli) => match cli
                    .post(format!("{}/api/stats/reset", c.base_url))
                    .bearer_auth(&c.token)
                    .send()
                {
                    Ok(r) => r
                        .json::<Value>()
                        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("服务端返回无法解析：{}", e) })),
                    Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
                },
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            };
        }
        let local_counts = db::counts_clear();
        let local_hist = db::history_clear();
        let remote_ok = remote.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
        json!({
            "ok": remote_ok && local_counts.is_ok() && local_hist.is_ok(),
            "remoteOk": remote_ok,
            "remote": remote,
            "deletedCounts": remote.get("deleted_counts").and_then(|v| v.as_i64()).unwrap_or(0),
            "localMessage": if local_counts.is_err() || local_hist.is_err() { "本机统计清理失败" } else { "" }
        })
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 从老版本账号档案里把「时长明细」翻出来。
/// 为什么需要这条：老版把统计只存在 users-local.json，迁移到服务端账号后这份档案
/// 被改名成 .legacy-bak，界面就读不到了。取各账号里 total 最大的那份返回。
#[tauri::command]
pub fn stats_legacy_read() -> Value {
    let dir = std::path::Path::new(&db::db_path())
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    for name in ["users-local.json.legacy-bak", "users-local.json", "users-cache.json.legacy-bak"] {
        let p = dir.join(name);
        let raw = match std::fs::read_to_string(&p) {
            Ok(s) => s,
            Err(_) => continue,
        };
        let j: Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let users: Vec<Value> = match j.get("users") {
            Some(Value::Object(m)) => m.values().cloned().collect(),
            Some(Value::Array(a)) => a.clone(),
            _ => vec![j.clone()],
        };
        let mut best: Option<Value> = None;
        let mut best_total = 0i64;
        for u in users {
            let s = u
                .get("data")
                .and_then(|d| d.get("stats"))
                .or_else(|| u.get("stats"))
                .cloned();
            if let Some(s) = s {
                let t = s.get("total").and_then(|v| v.as_i64()).unwrap_or(0);
                if t > best_total {
                    best_total = t;
                    best = Some(s);
                }
            }
        }
        if let Some(s) = best {
            return json!({ "ok": true, "file": name, "stats": s, "total": best_total });
        }
    }
    json!({ "ok": false, "message": "档案里没有统计" })
}

/// 本机放一首歌就记一条播放历史：界面立刻能看到，服务端那条进度也已经被 cloudTick 推上去
#[tauri::command]
pub fn lib_hist_add(song_id: String, at: Option<i64>) -> Value {
    let ts = at.unwrap_or_else(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    });
    match db::history_put(&[(song_id, ts, false)]) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/* ---------- 切换账号用：播放次数 / 播放历史的导出与灌入 ---------- */

#[tauri::command]
pub fn lib_counts_dump(limit_rows: Option<usize>) -> Value {
    match db::counts_dump(limit_rows.unwrap_or(20000)) {
        Ok(rows) => {
            let out: Vec<Value> = rows
                .into_iter()
                .map(|(i, d, c)| json!({ "i": i, "d": d, "c": c }))
                .collect();
            json!({ "ok": true, "rows": out })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_counts_clear() -> Value {
    match db::counts_clear() {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_counts_put(rows: Vec<Value>) -> Value {
    let parsed: Vec<(String, String, i64)> = rows
        .iter()
        .filter_map(|r| {
            Some((
                r.get("i")?.as_str()?.to_string(),
                r.get("d")?.as_str()?.to_string(),
                r.get("c").and_then(|x| x.as_i64()).unwrap_or(1),
            ))
        })
        .collect();
    match db::counts_put(&parsed) {
        Ok(n) => json!({ "ok": true, "n": n }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_hist_dump(limit: Option<usize>) -> Value {
    match db::history_dump(limit.unwrap_or(1000)) {
        Ok(rows) => {
            let out: Vec<Value> = rows
                .into_iter()
                .map(|(i, t, f)| json!({ "i": i, "t": t, "f": f }))
                .collect();
            json!({ "ok": true, "rows": out })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_hist_clear() -> Value {
    match db::history_clear() {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_hist_put(rows: Vec<Value>) -> Value {
    let parsed: Vec<(String, i64, bool)> = rows
        .iter()
        .filter_map(|r| {
            Some((
                r.get("i")?.as_str()?.to_string(),
                r.get("t").and_then(|x| x.as_i64()).unwrap_or(0),
                r.get("f").and_then(|x| x.as_bool()).unwrap_or(false),
            ))
        })
        .collect();
    match db::history_put(&parsed) {
        Ok(n) => json!({ "ok": true, "n": n }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn lib_recommend(limit: Option<usize>) -> Value {    json!({ "ok": true, "songs": db::recommend(limit.unwrap_or(30)) })
}

/// 冷却窗口内听过的歌：前端「接歌防重复」用。
/// 数据来自本地 play_history（每首开播就写一条），窗口内出现过的不再接。
#[tauri::command]
pub fn lib_recent_played(hours: Option<f64>) -> Value {
    let h = hours.unwrap_or(5.0).clamp(0.0, 72.0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let since = now - (h * 3_600_000.0) as i64;
    let items: Vec<Value> = if h <= 0.0 {
        Vec::new()
    } else {
        db::recent_played_since(since)
            .into_iter()
            .map(|(id, at)| json!({ "id": id, "at": at }))
            .collect()
    };
    json!({
        "ok": true,
        "hours": h,
        "since": since,
        "count": items.len(),
        "items": items
    })
}

/// 第 5 项：重复歌曲分组
#[tauri::command]
pub fn lib_dupes(limit: Option<usize>) -> Value {
    let v = db::dupe_groups(limit.unwrap_or(200));
    json!({ "ok": true, "groups": v })
}

#[tauri::command]
pub fn lib_remove(id: String) -> Value {
    match db::remove_song(&id) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 第 4 项：整理归档预览
#[tauri::command]
pub fn lib_organize_plan(by: String) -> Value {
    json!({ "ok": true, "groups": db::organize_plan(&by) })
}

fn sanitize_name(s: &str) -> String {
    let bad = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let mut out: String = s
        .chars()
        .map(|c| if bad.contains(&c) || (c as u32) < 32 { '_' } else { c })
        .collect();
    out = out.trim().trim_matches('.').to_string();
    if out.is_empty() {
        out = "未知".to_string();
    }
    if out.chars().count() > 60 {
        out = out.chars().take(60).collect();
    }
    out
}

fn move_file(src: &std::path::Path, dst: &std::path::Path) -> std::io::Result<()> {
    match std::fs::rename(src, dst) {
        Ok(_) => Ok(()),
        Err(_) => {
            std::fs::copy(src, dst)?;
            let _ = std::fs::remove_file(src);
            Ok(())
        }
    }
}

/// 第 4 项：整理归档执行（dry_run 只返回计划，不动文件）
#[tauri::command]
pub async fn lib_organize_run(by: String, root: String, dry_run: bool) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        if root.trim().is_empty() {
            return json!({ "ok": false, "message": "请先选择归档根目录" });
        }
        let base = std::path::PathBuf::from(&root);
        if !base.exists() {
            return json!({ "ok": false, "message": "归档目录不存在" });
        }
        let songs = db::load_all();
        let mut plan: Vec<(String, std::path::PathBuf, std::path::PathBuf)> = Vec::new();
        for s in songs {
            if s.local_path.is_empty() {
                continue;
            }
            let src = std::path::PathBuf::from(&s.local_path);
            if !src.is_file() {
                continue;
            }
            let artist = if s.artist.trim().is_empty() { "未知歌手" } else { s.artist.trim() };
            let album = if s.album.trim().is_empty() { "未知专辑" } else { s.album.trim() };
            let mut dir = base.join(sanitize_name(artist));
            if by == "album" {
                dir = dir.join(sanitize_name(album));
            }
            let fname = src
                .file_name()
                .map(|x| x.to_os_string())
                .unwrap_or_default();
            if fname.is_empty() {
                continue;
            }
            let dst = dir.join(fname);
            if dst == src {
                continue;
            }
            plan.push((s.id.clone(), src, dst));
        }
        if dry_run {
            let items: Vec<Value> = plan
                .iter()
                .map(|(_, a, b)| json!({ "from": a.to_string_lossy(), "to": b.to_string_lossy() }))
                .collect();
            return json!({ "ok": true, "dryRun": true, "count": items.len(), "items": items });
        }
        let mut moved = 0usize;
        let mut failed = 0usize;
        for (id, src, dst) in plan {
            if dst.exists() {
                failed += 1;
                continue;
            }
            if let Some(p) = dst.parent() {
                let _ = std::fs::create_dir_all(p);
            }
            match move_file(&src, &dst) {
                Ok(_) => {
                    let _ = db::update_path(&id, &dst.to_string_lossy());
                    moved += 1;
                }
                Err(_) => failed += 1,
            }
        }
        json!({ "ok": true, "moved": moved, "failed": failed })
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("整理线程异常：{}", e) }))
}

// ---------------------------------------------------------------------------
// 歌单（第 2 项）
// ---------------------------------------------------------------------------
/* ============ 服务端优先写：本地库只是缓存 ============
   铁律：服务端是唯一数据源。收藏 / 歌单 / 次数 / 进度的写操作先打服务端，
   成功后再回写本地缓存；服务端不可达时先写缓存并记 pending，下次 cloud_sync_state 补推。
   ==================================================== */

fn cloud_post_json(c: &cfg::Cloud, path: &str, body: Value) -> Result<Value, String> {
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    let r = cli
        .post(format!("{}{}", c.base_url, path))
        .bearer_auth(&c.token)
        .json(&body)
        .send()
        .map_err(|e| format!("连不上服务端：{}", e))?;
    if !r.status().is_success() {
        return Err(format!("服务端 {}", r.status()));
    }
    Ok(r.json().unwrap_or_else(|_| json!({})))
}

fn cloud_get_json(c: &cfg::Cloud, path: &str) -> Result<Value, String> {
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    let r = cli
        .get(format!("{}{}", c.base_url, path))
        .bearer_auth(&c.token)
        .send()
        .map_err(|e| format!("连不上服务端：{}", e))?;
    if !r.status().is_success() {
        return Err(format!("服务端 {}", r.status()));
    }
    Ok(r.json().unwrap_or_else(|_| json!({})))
}

fn cloud_ready() -> Option<cfg::Cloud> {
    match cfg::read().cloud() {
        Some(c) if c.ready() => Some(c),
        _ => None,
    }
}

/// 本地歌单 id → 服务端歌单 id 的映射（存在 meta，删歌单时清掉）
fn pl_remote_id(local_id: i64) -> i64 {
    db::meta_get(&format!("cloud.plid.{}", local_id)).parse().unwrap_or(0)
}
fn pl_remote_set(local_id: i64, remote: i64) {
    db::meta_set(&format!("cloud.plid.{}", local_id), &remote.to_string());
}
fn pl_remote_clear(local_id: i64) {
    db::meta_set(&format!("cloud.plid.{}", local_id), "");
}

/* ---------- outbox 刷写（write-behind） ---------- */

fn cloud_delete(c: &cfg::Cloud, path: &str) -> Result<(), String> {
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(12))
        .build()
        .map_err(|e| e.to_string())?;
    let r = cli
        .delete(format!("{}{}", c.base_url, path))
        .bearer_auth(&c.token)
        .send()
        .map_err(|e| e.to_string())?;
    if r.status().is_success() {
        Ok(())
    } else {
        Err(format!("服务端 {}", r.status()))
    }
}

/// 按入队顺序执行；遇到第一条失败的（多半是断网）就停下，保持顺序不被打乱
fn outbox_flush_inner() -> (usize, i64) {
    let c = match cloud_ready() {
        Some(c) => c,
        None => return (0, db::outbox_count()),
    };
    let items = db::outbox_list(200);
    let mut done = 0usize;
    for (id, kind, p, _tries) in items {
        let local = p.get("local").and_then(|x| x.as_i64()).unwrap_or(0);
        let rid = if local != 0 { pl_remote_id(local) } else { 0 };
        let ok = match kind.as_str() {
            "fav" => cloud_post_json(
                &c,
                "/api/fav",
                json!({
                    "song_id": p.get("song_id").cloned().unwrap_or(json!("")),
                    "on": p.get("on").cloned().unwrap_or(json!(true))
                }),
            )
            .is_ok(),
            "pl_create" => match cloud_post_json(
                &c,
                "/api/playlist",
                json!({ "name": p.get("name").cloned().unwrap_or(json!("")) }),
            ) {
                Ok(v) => {
                    let r = v.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
                    if r != 0 {
                        pl_remote_set(local, r);
                    }
                    true
                }
                Err(_) => false,
            },
            "pl_rename" => {
                if rid == 0 {
                    true
                } else {
                    cloud_post_json(
                        &c,
                        &format!("/api/playlist/{}", rid),
                        json!({ "name": p.get("name").cloned().unwrap_or(json!("")) }),
                    )
                    .is_ok()
                }
            }
            "pl_add" => {
                if rid == 0 {
                    true
                } else {
                    cloud_post_json(
                        &c,
                        &format!("/api/playlist/{}/add", rid),
                        json!({ "song_id": p.get("song_id").cloned().unwrap_or(json!("")) }),
                    )
                    .is_ok()
                }
            }
            "pl_remove" => {
                if rid == 0 {
                    true
                } else {
                    cloud_post_json(
                        &c,
                        &format!("/api/playlist/{}/remove", rid),
                        json!({ "song_id": p.get("song_id").cloned().unwrap_or(json!("")) }),
                    )
                    .is_ok()
                }
            }
            "pl_delete" => {
                if rid == 0 {
                    true
                } else {
                    match cloud_delete(&c, &format!("/api/playlist/{}", rid)) {
                        Ok(_) => {
                            pl_remote_clear(local);
                            true
                        }
                        Err(_) => false,
                    }
                }
            }
            _ => true,
        };
        if ok {
            db::outbox_done(id);
            done += 1;
        } else {
            db::outbox_fail(id);
            break;
        }
    }
    (done, db::outbox_count())
}

/// 后台静默刷一次队列，UI 不等它
fn outbox_flush_async() {
    tauri::async_runtime::spawn_blocking(|| {
        let _ = outbox_flush_inner();
    });
}

#[tauri::command]
pub fn cloud_outbox_flush() -> Value {
    let (done, left) = outbox_flush_inner();
    json!({ "ok": true, "done": done, "left": left })
}

#[tauri::command]
pub fn cloud_outbox_count() -> Value {
    json!({ "ok": true, "count": db::outbox_count() })
}

/* ---------- 收藏 ---------- */

/// 收藏：先落本地 + 入 outbox，立刻返回；联网由后台补推（离线也能点）
#[tauri::command]
pub fn fav_toggle(song_id: String) -> Value {
    let on = !db::fav_ids().iter().any(|x| x == &song_id);
    if let Err(e) = db::fav_set_cached(&song_id, on) {
        return json!({ "ok": false, "message": e });
    }
    db::outbox_add("fav", &json!({ "song_id": song_id, "on": on }));
    outbox_flush_async();
    json!({ "ok": true, "fav": on, "pending": true })
}

/* ---------- 歌单 ---------- */

#[tauri::command]
pub fn pl_create(name: String) -> Value {
    match db::pl_create(&name) {
        Ok(id) => {
            db::outbox_add("pl_create", &json!({ "local": id, "name": name }));
            outbox_flush_async();
            json!({ "ok": true, "id": id, "pending": true })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn pl_rename(id: i64, name: String) -> Value {
    match db::pl_rename(id, &name) {
        Ok(_) => {
            db::outbox_add("pl_rename", &json!({ "local": id, "name": name }));
            outbox_flush_async();
            json!({ "ok": true })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn pl_delete(id: i64) -> Value {
    match db::pl_delete(id) {
        Ok(_) => {
            db::outbox_add("pl_delete", &json!({ "local": id }));
            outbox_flush_async();
            json!({ "ok": true })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn pl_add(id: i64, song_id: String) -> Value {
    match db::pl_add(id, &song_id) {
        Ok(_) => {
            db::outbox_add("pl_add", &json!({ "local": id, "song_id": song_id }));
            outbox_flush_async();
            json!({ "ok": true })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn pl_remove(id: i64, song_id: String) -> Value {
    match db::pl_remove(id, &song_id) {
        Ok(_) => {
            db::outbox_add("pl_remove", &json!({ "local": id, "song_id": song_id }));
            outbox_flush_async();
            json!({ "ok": true })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}


/* ---------- 播放进度 / 次数 ---------- */

/// 播放进度上报（前端每 15 秒 / 暂停 / 切歌时调用）
#[tauri::command]
pub async fn cloud_push_progress(song_id: String, pos_ms: i64) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cloud_ready() {
            Some(c) => c,
            None => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        if song_id.is_empty() || pos_ms <= 0 {
            return json!({ "ok": false, "message": "空参数" });
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(10))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        let r = cli
            .put(format!("{}/api/progress", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "song_id": song_id, "pos_ms": pos_ms, "at": now }))
            .send();
        match r {
            Ok(x) if x.status().is_success() => json!({ "ok": true }),
            Ok(x) => json!({ "ok": false, "message": format!("服务端 {}", x.status()) }),
            Err(e) => json!({ "ok": false, "message": e.to_string() }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

#[tauri::command]
pub fn pl_list() -> Value {
    json!({ "ok": true, "playlists": db::pl_list() })
}

#[tauri::command]
pub fn pl_songs(id: i64) -> Value {
    json!({ "ok": true, "songs": db::pl_songs(id) })
}

#[tauri::command]
pub fn fav_songs() -> Value {
    json!({ "ok": true, "songs": db::fav_songs() })
}

#[tauri::command]
pub fn fav_ids() -> Value {
    json!({ "ok": true, "ids": db::fav_ids() })
}

#[tauri::command]
pub fn stats_count(song_id: String, device: String, day: String, n: i64) -> Value {
    match db::count_play(&song_id, &device, &day, n) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub fn rank_list(range: String) -> Value {
    json!({ "ok": true, "list": db::rank_list(&range, 500) })
}

/// 听歌统计读服务端：两端（桌面 / 网页）必须看同一份聚合，否则永远对不上。
/// 服务端 /api/stats 是跨设备 SUM；本地 rank_list 只在离线时兜底。
#[tauri::command]
pub async fn stats_remote(range: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let (c, cli) = match cloud_client() {
            Ok(v) => v,
            Err(e) => return json!({ "ok": false, "message": e }),
        };
        let q = if range == "week" || range == "month" {
            format!("&range={}", range)
        } else {
            String::new()
        };
        let url = format!("{}/api/stats?limit=500{}", c.base_url, q);
        match cli.get(url).bearer_auth(&c.token).send() {
            Ok(r) => {
                if !r.status().is_success() {
                    return json!({ "ok": false, "message": format!("服务端返回 {}", r.status()) });
                }
                match r.json::<Value>() {
                    Ok(v) => {
                        let items = v.get("items").and_then(|x| x.as_array()).cloned().unwrap_or_default();
                        let list: Vec<Value> = items
                            .iter()
                            .map(|it| {
                                json!({
                                    "id": it.get("song_id").and_then(|x| x.as_str()).unwrap_or(""),
                                    "count": it.get("plays").and_then(|x| x.as_i64()).unwrap_or(0),
                                })
                            })
                            .collect();
                        json!({
                            "ok": true,
                            "src": "server",
                            "list": list,
                            "total": v.get("total").and_then(|x| x.as_i64()).unwrap_or(0),
                        })
                    }
                    Err(e) => json!({ "ok": false, "message": format!("解析失败：{}", e) }),
                }
            }
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("任务失败：{}", e) }))
}

/// 本机记一次播放（前端判定"听满 20 秒"后调用），日粒度累加，排行榜立刻有数
#[tauri::command]
pub fn rank_inc(song_id: String, day: String) -> Value {
    match db::count_play_inc(&song_id, "pc", &day) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

// ================= 第 18 项：无缝接歌 / 相似选曲 =================

/// 分析一首歌（同步，单首约 2~5 秒）
#[tauri::command]
pub fn analyze_song(song_id: String) -> Value {
    let song = match db::get_song(&song_id) {
        Some(s) => s,
        None => return json!({"ok": false, "msg": "库里找不到这首歌"}),
    };
    let src = play_src_of(&song);
    match crate::analyze::analyze_src(&src) {
        Ok(f) => {
            let _ = db::save_features(&song_id, &f);
            json!({"ok": true, "bpm": f.bpm, "key": f.key_name(),
                   "keyConf": f.key_conf, "loud": f.loud_db})
        }
        Err(e) => json!({"ok": false, "msg": e}),
    }
}

/// 后台全库分析：起一个线程自己跑，界面只轮询进度。
/// 这样切走设置页、甚至关掉窗口缩托盘，分析都不会断。
static ANALYZE_RUN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn analyze_wanted() -> bool {
    ANALYZE_RUN.load(std::sync::atomic::Ordering::Relaxed)
}

#[tauri::command]
pub fn analyze_start() -> Value {
    if ANALYZE_RUN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return json!({"ok": true, "running": true, "msg": "已经在跑了"});
    }
    std::thread::spawn(|| {
        let mut since_sync = 0usize;
        loop {
            if !analyze_wanted() {
                break;
            }
            let ids = db::ids_without_features(4);
            if ids.is_empty() {
                break;
            }
            for id in ids {
                if !analyze_wanted() {
                    break;
                }
                if let Some(song) = db::get_song(&id) {
                    let src = play_src_of(&song);
                    if let Ok(f) = crate::analyze::analyze_src(&src) {
                        let _ = db::save_features(&id, &f);
                    }
                }
                since_sync += 1;
                // 每 50 首上云一次：中途断电/关软件也不至于全白跑
                if since_sync >= 50 {
                    since_sync = 0;
                    let _ = crate::feats::push();
                }
            }
        }
        let _ = crate::feats::push();
        ANALYZE_RUN.store(false, std::sync::atomic::Ordering::Relaxed);
    });
    json!({"ok": true, "running": true})
}

#[tauri::command]
pub fn analyze_stop() -> Value {
    ANALYZE_RUN.store(false, std::sync::atomic::Ordering::Relaxed);
    json!({"ok": true, "running": false})
}

/// 批量分析进度：返回 (已完成, 总数, 剩余)
#[tauri::command]
pub fn analyze_progress() -> Value {
    let (done, total) = db::feature_stats();
    let running = ANALYZE_RUN.load(std::sync::atomic::Ordering::Relaxed);
    json!({"done": done, "total": total, "left": (total - done).max(0), "running": running})
}

/// 分析一批（前端循环调用，每次 N 首，避免长阻塞）
/// 每 50 首和全部跑完时各上云一次，避免中途关软件白跑
#[tauri::command]
pub fn analyze_batch(n: usize) -> Value {
    let ids = db::ids_without_features(n);
    let mut ok = 0;
    let mut fail = 0;
    for id in &ids {
        if let Some(song) = db::get_song(id) {
            let src = play_src_of(&song);
            match crate::analyze::analyze_src(&src) {
                Ok(f) => {
                    let _ = db::save_features(id, &f);
                    ok += 1;
                }
                Err(_) => fail += 1,
            }
        }
    }
    let (done, total) = db::feature_stats();
    let left = (total - done).max(0);
    let mut synced = false;
    if left == 0 || (done > 0 && done % 50 == 0) {
        synced = crate::feats::push().is_ok();
    }
    json!({"ok": ok, "fail": fail, "done": done, "total": total,
           "left": left, "synced": synced})
}

/// 手动同步：先把云端特征灌回本地（缺的才补），再把本地整体合并上云
#[tauri::command]
pub fn feat_sync() -> Value {
    let pulled = crate::feats::pull().map_err(|e| e);
    let pushed = crate::feats::push();
    let (done, total) = db::feature_stats();
    let cloud = crate::feats::cloud_count();
    json!({
        "ok": pushed.is_ok(),
        "pulled": pulled.as_ref().map(|x| *x).unwrap_or(0),
        "pullMsg": pulled.err().unwrap_or_default(),
        "pushed": pushed.as_ref().map(|x| x.0).unwrap_or(0),
        "pushMsg": pushed.err().unwrap_or_default(),
        "done": done, "total": total,
        "cloud": cloud
    })
}

/// 本地 / 云端 / 待补 三行数
#[tauri::command]
pub fn feat_stats() -> Value {
    let (done, total) = db::feature_stats();
    json!({
        "done": done, "total": total, "left": (total - done).max(0),
        "cloud": crate::feats::cloud_count()
    })
}

/// 给当前歌挑下一首：全库算分，取 Top-3 按分加权随机，最高分 < 0.72 返回 none
#[tauri::command]
pub fn next_similar(song_id: String, hours: Option<f64>) -> Value {
    let cur = match db::features_of(&song_id) {
        Some(f) => f,
        None => return json!({"ok": false, "msg": "这首歌还没分析"}),
    };
    // 冷却窗口内的歌直接出局：只按相似度排，前 3 名会一直转，
    // 旋律不一样的永远轮不到。
    let h = hours.unwrap_or(5.0).clamp(0.0, 72.0);
    let block: std::collections::HashSet<String> = if h > 0.0 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        db::recent_played_since(now - (h * 3_600_000.0) as i64)
            .into_iter()
            .map(|(id, _)| id)
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let mut scored: Vec<(f32, String, crate::analyze::Plan)> = Vec::new();
    for (id, f) in db::features_all() {
        if id == song_id || block.contains(&id) {
            continue;
        }
        let plan = crate::analyze::plan_between(&cur, &f);
        scored.push((plan.score, id, plan));
    }
    if scored.is_empty() {
        return json!({"ok": false, "msg": "曲库还没有分析数据"});
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    if scored[0].0 < 0.72 {
        return json!({"ok": true, "id": "", "score": scored[0].0, "msg": "没有足够相似的歌"});
    }
    // Top-3 里按分数加权随机：避免每次都死板地跳同一首，又不至于像 Top-8 那样摊薄精度
    let n = scored.len().min(3);
    let total_w: f32 = scored[..n].iter().map(|x| (x.0 - 0.6).max(0.01)).sum();
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as f32 / 1e9)
        .unwrap_or(0.0);
    let mut pick = 0usize;
    let mut acc = 0f32;
    let target = seed * total_w;
    for i in 0..n {
        acc += (scored[i].0 - 0.6).max(0.01);
        if acc >= target {
            pick = i;
            break;
        }
    }
    let p = &scored[pick].2;
    json!({"ok": true, "id": scored[pick].1, "score": p.score,
           "fade": p.fade, "beatAligned": p.beat_aligned, "vocalClash": p.vocal_clash,
           "bpm": cur.bpm, "key": cur.key_name()})
}

/// 两首具体歌的过渡参数（界面在 preload 前调它来定淡化时长）
#[tauri::command]
pub fn mix_plan(a: String, b: String) -> Value {
    match (db::features_of(&a), db::features_of(&b)) {
        (Some(fa), Some(fb)) => {
            let p = crate::analyze::plan_between(&fa, &fb);
            json!({"ok": true, "score": p.score, "fade": p.fade,
                   "beatAligned": p.beat_aligned, "vocalClash": p.vocal_clash})
        }
        _ => json!({"ok": false, "msg": "有歌还没分析"}),
    }
}

/// 两首歌的相似度（调试/界面用）
#[tauri::command]
pub fn sim_between(a: String, b: String) -> Value {
    match (db::features_of(&a), db::features_of(&b)) {
        (Some(fa), Some(fb)) => {
            let p = crate::analyze::plan_between(&fa, &fb);
            json!({"ok": true, "score": p.score, "fade": p.fade,
                "beatAligned": p.beat_aligned,
                "bpmA": fa.bpm, "bpmB": fb.bpm, "keyA": fa.key_name(), "keyB": fb.key_name(),
                "tailDbA": fa.tail_db, "headDbB": fb.head_db, "v2": fa.is_v2() && fb.is_v2()})
        }
        _ => json!({"ok": false, "msg": "有歌还没分析"}),
    }
}

/// 把曲库里的 Song 还原成播放地址（与前端 songUrl 保持同一格式）
fn play_src_of(song: &dav::Song) -> String {
    if song.url.starts_with("http://") || song.url.starts_with("https://") {
        return song.url.clone();
    }
    if song.source == "webdav" {
        format!(
            "fnaudio://play/?sid={}&u={}",
            pct(&song.sid),
            pct(&song.url)
        )
    } else {
        format!("localaudio://play/?p={}", pct(&song.local_path))
    }
}

fn pct(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(*b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 第 18 项：预告下一首，后端在结尾前 3 秒无缝交接
#[tauri::command]
pub fn player_preload(st: State<'_, Mutex<player::Player>>, src: Option<String>) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::Preload(src));
    }
}

/// 前端错误上报：写进 player.log，便于定位界面侧异常
#[tauri::command]
pub fn ui_log(msg: String) {
    crate::player::plog(&format!("UI-ERR: {}", msg.chars().take(400).collect::<String>()));
}

#[tauri::command]
pub fn player_play_paused(st: State<'_, Mutex<player::Player>>, src: String, pos: f64) {
    if let Ok(p) = st.lock() {
        p.send(player::Cmd::PlayPaused(src, pos));
    }
}

/// 读上次听到的位置（断点续播）；没有记录返回空串
#[tauri::command]
pub fn resume_get() -> String {
    let path = crate::platform::data_dir().join("resume.json");
    let raw = std::fs::read_to_string(path).unwrap_or_default();
    if raw.trim().is_empty() {
        return String::new();
    }
    if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(&raw) {
        let src = v.get("src").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let (t, a) = player::media_title(&src);
        v["title"] = serde_json::json!(t);
        v["artist"] = serde_json::json!(a);
        return v.to_string();
    }
    String::new()
}

/// 主动清掉断点（用户点了"从头开始"之类）
#[tauri::command]
pub fn resume_clear() {
    let path = crate::platform::data_dir().join("resume.json");
    let _ = std::fs::remove_file(path);
}

/* ================= 版本 / 更新检查（轻量，不做静默替换） ================= */

/// 当前程序版本（取自 Cargo.toml / tauri.conf.json 的 version）
#[tauri::command]
pub fn app_version(app: tauri::AppHandle) -> String {
    app.package_info().version.to_string()
}

/// 用系统默认浏览器打开链接（更新说明、下载页用）
#[tauri::command]
pub fn open_url(url: String) -> serde_json::Value {
    let u = url.trim().to_string();
    if u.is_empty() || !(u.starts_with("http://") || u.starts_with("https://")) {
        return serde_json::json!({ "ok": false, "message": "只允许 http/https 链接" });
    }
    match crate::platform::opener().open(&u) {
        Ok(_) => serde_json::json!({ "ok": true }),
        Err(e) => serde_json::json!({ "ok": false, "message": e }),
    }
}

/// 在资源管理器里定位文件（本地曲库用）。NAS 上的歌没有本地路径，前端不会调这个。
#[tauri::command]
pub fn reveal_path(path: String) -> serde_json::Value {
    let raw = path.trim().to_string();
    if raw.is_empty() {
        return serde_json::json!({ "ok": false, "message": "路径为空" });
    }
    let p = std::path::PathBuf::from(&raw);
    if !p.exists() {
        return serde_json::json!({ "ok": false, "message": "文件已不在这个位置" });
    }
    #[cfg(windows)]
    {
        use std::process::Command;
        let mut c = Command::new("explorer.exe");
        if p.is_dir() {
            c.arg(&p);
        } else {
            // explorer 要求 /select,<完整路径> 作为同一个参数
            c.arg(format!("/select,{}", p.display()));
        }
        match c.spawn() {
            Ok(_) => serde_json::json!({ "ok": true }),
            Err(e) => serde_json::json!({ "ok": false, "message": e.to_string() }),
        }
    }
    #[cfg(not(windows))]
    {
        serde_json::json!({ "ok": false, "message": "当前平台不支持定位文件" })
    }
}

/* ================= 跨端状态同步：收藏 / 歌单 / 听歌次数 / 播放进度 =================
   桌面端本地 SQLite 是工作库，服务端是共享总线。
   pull = 把服务端的新东西并进本地；push = 把本地的并回服务端（幂等）。
   这样 Windows 桌面端 ↔ 网页端 的收藏、歌单、统计、最近播放保持一致。
   ================================================================= */

fn cloud_client() -> Result<(cfg::Cloud, reqwest::blocking::Client), String> {
    let c = match cfg::read().cloud() {
        Some(c) if c.ready() => c,
        _ => return Err("请先在设置里登录服务端".into()),
    };
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(25))
        .build()
        .map_err(|e| e.to_string())?;
    Ok((c, cli))
}

fn cloud_pull(c: &cfg::Cloud, cli: &reqwest::blocking::Client) -> Result<(usize, usize, usize, usize), String> {
    let resp = cli
        .get(format!("{}/api/snapshot?songs=0&since=0", c.base_url))
        .bearer_auth(&c.token)
        .send()
        .map_err(|e| format!("连不上服务端：{}", e))?;
    if !resp.status().is_success() {
        return Err(format!("服务端返回 {}", resp.status()));
    }
    let snap: Value = resp.json().unwrap_or_else(|_| json!({}));
    let arr = |k: &str| snap.get(k).and_then(|v| v.as_array()).cloned().unwrap_or_default();

    // 1) 收藏
    let mut fav_added = 0;
    let local_fav: std::collections::HashSet<String> = db::fav_ids().into_iter().collect();
    for v in arr("favorites") {
        if let Some(id) = v.as_str() {
            if !local_fav.contains(id) {
                db::fav_set(id, true);
                fav_added += 1;
            }
        }
    }

    // 2) 歌单（按名字对齐；本地没有就建，缺歌就补）
    let mut pl_added = 0;
    let mut locals = db::playlists_detail();
    for v in arr("playlists") {
        let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
        if name.is_empty() {
            continue;
        }
        let songs: Vec<String> = v
            .get("songs")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.to_string()).collect())
            .unwrap_or_default();
        let idx = locals.iter().position(|(_, n, _)| n == name);
        let pid = match idx {
            Some(i) => locals[i].0,
            None => match db::pl_create(name) {
                Ok(id) => {
                    locals.push((id, name.to_string(), songs.clone()));
                    pl_added += 1;
                    id
                }
                Err(_) => continue,
            },
        };
        let have: std::collections::HashSet<String> = locals
            .iter()
            .find(|(i, _, _)| *i == pid)
            .map(|(_, _, s)| s.iter().cloned().collect())
            .unwrap_or_default();
        for sid in &songs {
            if !have.contains(sid) {
                if db::pl_add(pid, sid).is_ok() {
                    pl_added += 1;
                }
            }
        }
    }

    // 3) 听歌次数（服务端按 song+day+device 记，MAX 幂等）
    let mut cnt_rows: Vec<(String, String, i64)> = Vec::new();
    for v in arr("counts") {
        let song = v.get("song_id").and_then(|x| x.as_str()).unwrap_or("");
        let day = v.get("day").and_then(|x| x.as_str()).unwrap_or("");
        let _dev = v.get("device").and_then(|x| x.as_str()).unwrap_or("web");
        let cnt = v.get("cnt").and_then(|x| x.as_i64()).unwrap_or(0);
        if song.is_empty() || day.is_empty() || cnt <= 0 {
            continue;
        }
        // 本地 device 用 web 侧设备名，避免覆盖本机计数（MAX 语义下只会补大值）
        cnt_rows.push((song.to_string(), day.to_string(), cnt));
    }
    let cnt_put = db::counts_put(&cnt_rows).unwrap_or(0);

    // 4) 播放进度 → 最近播放
    // 服务端 progress 表就是「最近播放」的权威记录，整段灌进 play_history（同一首歌同一时间戳幂等），
    // 不再用「只取比上次更新」的过滤：以前 mark 一旦被本机推送推进，就再也导不进任何一条，
    // 结果最近播放一直是空的。
    let mark: i64 = db::meta_get("cloud.progAt").parse().unwrap_or(0);
    let mut newest = mark;
    let mut hist: Vec<(String, i64, bool)> = Vec::new();
    for v in arr("progress") {
        let song = v.get("song_id").and_then(|x| x.as_str()).unwrap_or("");
        let at = v.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
        if song.is_empty() || at <= 0 {
            continue;
        }
        if at > newest {
            newest = at;
        }
        hist.push((song.to_string(), at, false));
    }
    let hist_put = db::history_put(&hist).unwrap_or(0);
    if newest > mark {
        db::meta_set("cloud.progAt", &newest.to_string());
    }

    Ok((fav_added, pl_added, cnt_put, hist_put))
}

fn cloud_push(c: &cfg::Cloud, cli: &reqwest::blocking::Client) -> Result<(usize, usize, usize), String> {
    // 1) 收藏：与上次推送做差集，新增 on=true、移除 on=false
    let local: Vec<String> = db::fav_ids();
    let prev: std::collections::HashSet<String> = db::meta_get("cloud.favs")
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect();
    let cur: std::collections::HashSet<String> = local.iter().cloned().collect();
    let mut fav_ops = 0;
    for id in &cur {
        if !prev.contains(id) {
            let _ = cli
                .post(format!("{}/api/fav", c.base_url))
                .bearer_auth(&c.token)
                .json(&json!({ "song_id": id, "on": true }))
                .send();
            fav_ops += 1;
        }
    }
    for id in &prev {
        if !cur.contains(id) {
            let _ = cli
                .post(format!("{}/api/fav", c.base_url))
                .bearer_auth(&c.token)
                .json(&json!({ "song_id": id, "on": false }))
                .send();
            fav_ops += 1;
        }
    }
    db::meta_set("cloud.favs", &local.join(","));

    // 2) 歌单：本地为准，按名字找远程 id（没有就建），再整表覆盖顺序
    let remote: Value = cli
        .get(format!("{}/api/playlists", c.base_url))
        .bearer_auth(&c.token)
        .send()
        .ok()
        .and_then(|r| r.json().ok())
        .unwrap_or_else(|| json!({}));
    let mut map: std::collections::HashMap<String, i64> = std::collections::HashMap::new();
    if let Some(a) = remote.get("playlists").and_then(|v| v.as_array()) {
        for p in a {
            let id = p.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("");
            if id != 0 && !name.is_empty() {
                map.insert(name.to_string(), id);
            }
        }
    }
    let mut pl_ops = 0;
    for (_, name, songs) in db::playlists_detail() {
        let pid = match map.get(&name).copied() {
            Some(id) => id,
            None => {
                let r: Value = cli
                    .post(format!("{}/api/playlist", c.base_url))
                    .bearer_auth(&c.token)
                    .json(&json!({ "name": name }))
                    .send()
                    .ok()
                    .and_then(|x| x.json().ok())
                    .unwrap_or_else(|| json!({}));
                match r.get("id").and_then(|v| v.as_i64()) {
                    Some(id) => id,
                    None => continue,
                }
            }
        };
        let _ = cli
            .post(format!("{}/api/playlist/{}/set", c.base_url, pid))
            .bearer_auth(&c.token)
            .json(&json!({ "songs": songs }))
            .send();
        pl_ops += 1;
    }

    // 3) 听歌次数：只推「本机自己听的增量」，服务端 MAX 幂等。
    //    以前推的是 MAX(服务端回灌的 acct 快照, 本机新增)，等于把别的设备听的次数
    //    署到 desktop 名下；两台各听 1 次，展示出来会变成 2 次都算桌面端。
    //    现在 play_counts 里 device_id='acct' 的行只当本地快照用，不再上传。
    //    顺带带上歌名/歌手：曲目将来被移出曲库，服务端统计页还能显示名字而不是一串哈希。
    let rows = db::counts_dump(50000).unwrap_or_default();
    let names: std::collections::HashMap<String, (String, String)> = db::load_all()
        .into_iter()
        .map(|s| (s.id.clone(), (s.title.clone(), s.artist.clone())))
        .collect();
    let payload: Vec<Value> = rows
        .iter()
        .map(|(song, day, cnt)| {
            let (t, a) = names.get(song).cloned().unwrap_or_default();
            json!({ "song_id": song, "day": day, "device": "desktop", "cnt": cnt, "title": t, "artist": a })
        })
        .collect();
    let cnt_n = payload.len();
    if !payload.is_empty() {
        let _ = cli
            .post(format!("{}/api/counts", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "rows": payload }))
            .send();
    }

    Ok((fav_ops, pl_ops, cnt_n))
}

/// 双向同步一次：先拉（把网页端的改动并进本地），再推（把本地改动并回服务端）
#[tauri::command]
pub async fn cloud_sync_state() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let (c, cli) = match cloud_client() {
            Ok(v) => v,
            Err(e) => return json!({ "ok": false, "message": e }),
        };
        // 先 flush 本地未上传的写操作，再拉再推 —— 顺序不能反，
        // 否则本地新建的歌单还没上去，拉回来的快照里就没有它。
        let _ = outbox_flush_inner();
        let flushed = db::outbox_count();
        let pull = cloud_pull(&c, &cli);
        let push = cloud_push(&c, &cli);
        let mut out = json!({ "ok": true, "pending": flushed });
        match pull {
            Ok((f, p, c2, h)) => {
                out["favIn"] = json!(f);
                out["plIn"] = json!(p);
                out["cntIn"] = json!(c2);
                out["recentIn"] = json!(h);
            }
            Err(e) => {
                out["ok"] = json!(false);
                out["message"] = json!(format!("拉取失败：{}", e));
            }
        }
        if let Ok((f, p, n)) = push {
            out["favOut"] = json!(f);
            out["plOut"] = json!(p);
            out["cntOut"] = json!(n);
        }
        out
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 收藏切换时顺手推一次（前端 fire-and-forget 调用），保证另一端刷新就能看到
#[tauri::command]
pub async fn cloud_push_fav(song_id: String, on: bool) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let (c, cli) = match cloud_client() {
            Ok(v) => v,
            Err(_) => return json!({ "ok": false }),
        };
        let r = cli
            .post(format!("{}/api/fav", c.base_url))
            .bearer_auth(&c.token)
            .json(&json!({ "song_id": song_id, "on": on }))
            .send();
        match r {
            Ok(x) if x.status().is_success() => {
                let mut ids = db::fav_ids();
                ids.sort();
                db::meta_set("cloud.favs", &ids.join(","));
                json!({ "ok": true })
            }
            Ok(x) => json!({ "ok": false, "message": format!("服务端 {}", x.status()) }),
            Err(e) => json!({ "ok": false, "message": e.to_string() }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 读取 %APPDATA%\fn-music\dev.css；存在则返回内容，前端注入为最后的 <style>
#[tauri::command]
pub fn dev_css() -> Option<String> {
    let p = crate::platform::data_dir().join("dev.css");
    match std::fs::read_to_string(p) {
        Ok(s) if !s.trim().is_empty() => Some(s),
        _ => None,
    }
}

/* ---------------- 服务端（fnmusic-server 8787） ---------------- */

/// 把服务端地址/账号/token 写进 config.json 的 cloud 段
fn cloud_save(base_url: &str, name: &str, token: &str, lan_ip: &str) -> Result<(), String> {
    let mut c = cfg::read();
    c.cloud = json!({
        "baseUrl": base_url.trim().trim_end_matches('/'),
        "name": name,
        "token": token,
        "lanIp": lan_ip.trim()
    });
    cfg::write(&c)
}

#[tauri::command]
pub fn cloud_status() -> Value {
    match cfg::read().cloud() {
        Some(c) => json!({ "ok": true, "baseUrl": c.base_url, "name": c.name, "lanIp": c.lan_ip, "on": c.ready() }),
        None => json!({ "ok": true, "baseUrl": "", "name": "", "lanIp": "", "on": false }),
    }
}

#[tauri::command]
pub async fn cloud_login(base_url: String, name: String, pass: String, lan_ip: Option<String>) -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let base = base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            return json!({ "ok": false, "message": "请先填写服务端地址，例如 http://192.168.1.10:8787" });
        }
        let cli = match reqwest::blocking::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": format!("{}", e) }),
        };
        let resp = cli
            .post(format!("{}/api/login", base))
            .json(&json!({ "name": name, "pass": pass }))
            .send();
        match resp {
            Ok(r) => {
                let code = r.status();
                let body: Value = r.json().unwrap_or_else(|_| json!({}));
                let tok = body.get("token").and_then(|v| v.as_str()).unwrap_or("").to_string();
                if !code.is_success() || tok.is_empty() {
                    let m = body
                        .get("message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("登录失败，检查账号密码");
                    return json!({ "ok": false, "message": m });
                }
                let lan = lan_ip.clone().unwrap_or_default();
                if let Err(e) = cloud_save(&base, &name, &tok, &lan) {
                    return json!({ "ok": false, "message": format!("写入配置失败：{}", e) });
                }
                json!({ "ok": true, "baseUrl": base, "name": name, "lanIp": lan, "on": true })
            }
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

#[tauri::command]
pub fn cloud_logout() -> Value {
    match cloud_save("", "", "", "") {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}


/// 从服务端 /api/songs 拉全量曲库，落到本地 songs 表（id 与服务端一致，收藏/歌单不会错位）
#[tauri::command]
pub async fn cloud_sync_library() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cfg::read().cloud() {
            Some(c) if c.ready() => c,
            _ => return json!({ "ok": false, "message": "请先在设置里登录服务端" }),
        };
        let cli = match reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(std::time::Duration::from_secs(25))
            .build()
        {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e.to_string() }),
        };
        let url = format!("{}/api/songs?limit=5000", c.base_url);
        let resp = match cli.get(url).bearer_auth(&c.token).send() {
            Ok(r) => r,
            Err(e) => return json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        };
        if !resp.status().is_success() {
            return json!({ "ok": false, "message": format!("服务端返回 {}", resp.status()) });
        }
        let body: Value = resp.json().unwrap_or_else(|_| json!({}));
        let arr = body
            .get("songs")
            .and_then(|v| v.as_array())
            .cloned()
            .unwrap_or_default();
        let sid = cfg::read()
            .server_list()
            .first()
            .map(|s| s.id.clone())
            .unwrap_or_default();
        let mut list: Vec<dav::Song> = Vec::with_capacity(arr.len());
        for v in &arr {
            let g = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let url = g("url");
            if url.is_empty() {
                continue;
            }
            let file_name = url.rsplit('/').next().unwrap_or("").to_string();
            list.push(dav::Song {
                id: g("id"),
                title: g("title"),
                artist: g("artist"),
                album: g("album"),
                url,
                local_path: String::new(),
                source: "webdav".to_string(),
                sid: sid.clone(),
                size: v.get("size").and_then(|x| x.as_i64()).unwrap_or(0) as u64,
                ext: g("ext"),
                file_name,
                folder: g("folder"),
            });
        }
        if list.is_empty() {
            return json!({ "ok": false, "message": "服务端曲库是空的，先在服务端跑一次扫描" });
        }
        match db::sync_source(&sid, &list) {
            Ok(removed) => json!({ "ok": true, "count": list.len(), "removed": removed }),
            Err(e) => json!({ "ok": false, "message": e }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}
