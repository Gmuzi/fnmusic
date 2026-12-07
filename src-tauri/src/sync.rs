/* =========================================================================
 * 播放现场同步（桌面端）
 * 服务端是唯一数据源：锚点(anchor) 由服务端维护，本机只做三件事
 *   1) 报时钟、抢权/确认/心跳/释放
 *   2) 订阅 SSE，把锚点变化推给界面
 *   3) 让界面按锚点画进度与歌词（不发声）
 * 一切位置计算仍在界面侧（要减输出延迟、要按手动补偿），这里只搬数据。
 * ========================================================================= */
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

static STREAM_ON: AtomicBool = AtomicBool::new(false);

fn cloud() -> Option<crate::cfg::Cloud> {
    match crate::cfg::read().cloud() {
        Some(c) if c.ready() => Some(c),
        _ => None,
    }
}

fn client(timeout: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(Duration::from_secs(timeout))
        .build()
        .map_err(|e| e.to_string())
}

fn get_json(path: &str) -> Value {
    let c = match cloud() {
        Some(c) => c,
        None => return json!({ "ok": false, "message": "未登录服务端" }),
    };
    let cli = match client(15) {
        Ok(c) => c,
        Err(e) => return json!({ "ok": false, "message": e }),
    };
    match cli.get(format!("{}{}", c.base_url, path)).bearer_auth(&c.token).send() {
        Ok(r) => {
            let st = r.status();
            match r.json::<Value>() {
                Ok(j) => {
                    if st.is_success() {
                        j
                    } else {
                        json!({ "ok": false, "status": st.as_u16(), "message": j.get("message").and_then(|x| x.as_str()).unwrap_or("请求失败"), "body": j })
                    }
                }
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            }
        }
        Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
    }
}

fn post_json(path: &str, body: Value) -> Value {
    let c = match cloud() {
        Some(c) => c,
        None => return json!({ "ok": false, "message": "未登录服务端" }),
    };
    let cli = match client(15) {
        Ok(c) => c,
        Err(e) => return json!({ "ok": false, "message": e }),
    };
    match cli
        .post(format!("{}{}", c.base_url, path))
        .bearer_auth(&c.token)
        .json(&body)
        .send()
    {
        Ok(r) => {
            let st = r.status();
            match r.json::<Value>() {
                Ok(j) => {
                    if st.is_success() {
                        j
                    } else {
                        json!({
                            "ok": false,
                            "status": st.as_u16(),
                            "message": j.get("message").and_then(|x| x.as_str()).unwrap_or("请求失败"),
                            "epoch": j.get("epoch").cloned().unwrap_or(Value::Null)
                        })
                    }
                }
                Err(e) => json!({ "ok": false, "message": e.to_string() }),
            }
        }
        Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
    }
}

/* ---------------- 时钟：界面采样三次取往返最小的一次 ---------------- */
#[tauri::command]
pub async fn sync_now() -> Value {
    tauri::async_runtime::spawn_blocking(move || {
        let c = match cloud() {
            Some(c) => c,
            None => return json!({ "ok": false, "message": "未登录服务端" }),
        };
        let cli = match client(10) {
            Ok(c) => c,
            Err(e) => return json!({ "ok": false, "message": e }),
        };
        let t0 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let r = cli
            .get(format!("{}/api/now", c.base_url))
            .bearer_auth(&c.token)
            .send()
            .and_then(|x| x.json::<Value>())
            .map_err(|e| e.to_string());
        let t1 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        match r {
            Ok(j) => json!({ "ok": true, "server_ms": j.get("server_ms").and_then(|x| x.as_i64()).unwrap_or(0), "t0": t0, "t1": t1 }),
            Err(e) => json!({ "ok": false, "message": format!("连不上服务端：{}", e) }),
        }
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 读当前锚点（SSE 断线时的兜底；也是启动时第一次对齐）
#[tauri::command]
pub async fn sync_anchor() -> Value {
    tauri::async_runtime::spawn_blocking(move || get_json("/api/session"))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 抢权：expect_epoch 用界面手里那版，别人刚换过就会被服务端回 409
#[tauri::command]
pub async fn sync_claim(
    expect_epoch: i64,
    song_id: String,
    qi: i64,
    pos_ms: i64,
    dur_ms: i64,
    mode: String,
    shuffle: bool,
    ids: Vec<String>,
) -> Value {
    let body = json!({
        "device": "desktop",
        "device_name": "电脑",
        "expect_epoch": expect_epoch,
        "song_id": song_id,
        "qi": qi,
        "pos_ms": pos_ms,
        "dur_ms": dur_ms,
        "mode": mode,
        "shuffle": shuffle,
        "ids": ids
    });
    tauri::async_runtime::spawn_blocking(move || post_json("/api/session/claim", body))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

#[tauri::command]
pub async fn sync_ack(epoch: i64, pos_ms: i64, playing: bool) -> Value {
    let body = json!({ "device": "desktop", "epoch": epoch, "pos_ms": pos_ms, "playing": playing });
    tauri::async_runtime::spawn_blocking(move || post_json("/api/session/ack", body))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/// 心跳：位置 + 「现在放的是哪首」。不带 song_id 时服务端保持原歌（老版本行为）。
/// 带上是必须的：自动接歌后锚点不跟着换歌，另一端跟随就会一直画上一首。
#[tauri::command]
pub async fn sync_beat(
    epoch: i64,
    pos_ms: i64,
    playing: bool,
    song_id: Option<String>,
    qi: Option<i64>,
    dur_ms: Option<i64>,
) -> Value {
    let mut body = json!({ "device": "desktop", "epoch": epoch, "pos_ms": pos_ms, "playing": playing });
    if let Some(s) = song_id {
        if !s.is_empty() {
            if let Some(o) = body.as_object_mut() {
                o.insert("song_id".into(), json!(s));
            }
        }
    }
    if let (Some(q), true) = (qi, true) {
        if let Some(o) = body.as_object_mut() {
            o.insert("qi".into(), json!(q));
        }
    }
    if let Some(d) = dur_ms {
        if d > 0 {
            if let Some(o) = body.as_object_mut() {
                o.insert("dur_ms".into(), json!(d));
            }
        }
    }
    tauri::async_runtime::spawn_blocking(move || post_json("/api/session/beat", body))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

#[tauri::command]
pub async fn sync_release(epoch: i64) -> Value {
    let body = json!({ "device": "desktop", "epoch": epoch, "pos_ms": 0 });
    tauri::async_runtime::spawn_blocking(move || post_json("/api/session/release", body))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("线程异常：{}", e) }))
}

/* ---------------- SSE：一条长连接收锚点 ----------------
   Tauri 的 webview 里拿到 Bearer 头不方便，连接放在 Rust 线程里，
   收到的每一帧直接 emit 成事件，界面只负责应用。 */
fn stream_once(app: &AppHandle) -> Result<(), String> {
    let c = cloud().ok_or_else(|| "未登录服务端".to_string())?;
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())?;
    let r = cli
        .get(format!("{}/api/session/stream", c.base_url))
        .bearer_auth(&c.token)
        .header("Accept", "text/event-stream")
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("HTTP {}", r.status()));
    }
    let _ = app.emit("sync-stream", json!({ "alive": true }));
    let mut br = std::io::BufReader::new(r);
    let mut data = String::new();
    let mut line = String::new();
    loop {
        if !STREAM_ON.load(Ordering::SeqCst) {
            return Ok(());
        }
        line.clear();
        use std::io::BufRead;
        let n = br.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("连接被服务端关闭".into());
        }
        let l = line.trim_end_matches(['\r', '\n']);
        if l.is_empty() {
            if !data.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&data) {
                    let _ = app.emit("sync-anchor", v);
                }
                data.clear();
            }
        } else if let Some(rest) = l.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(rest.trim_start());
        }
    }
}

#[tauri::command]
pub fn sync_stream_start(app: AppHandle) -> Value {
    if STREAM_ON.swap(true, Ordering::SeqCst) {
        return json!({ "ok": true, "already": true });
    }
    std::thread::Builder::new()
        .name("fn-sync-sse".into())
        .spawn(move || {
            let mut backoff = 1000u64;
            while STREAM_ON.load(Ordering::SeqCst) {
                match stream_once(&app) {
                    Ok(_) => backoff = 1000,
                    Err(e) => {
                        crate::player::plog(&format!("SYNC SSE 断开，{}ms 后重连: {}", backoff, e));
                        let _ = app.emit("sync-stream", json!({ "alive": false, "message": e }));
                        let mut waited = 0u64;
                        while waited < backoff && STREAM_ON.load(Ordering::SeqCst) {
                            std::thread::sleep(Duration::from_millis(200));
                            waited += 200;
                        }
                        backoff = (backoff * 2).min(20000);
                        continue;
                    }
                }
                if STREAM_ON.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(800));
                }
            }
        })
        .ok();
    json!({ "ok": true })
}

#[tauri::command]
pub fn sync_stream_stop() -> Value {
    STREAM_ON.store(false, Ordering::SeqCst);
    json!({ "ok": true })
}
