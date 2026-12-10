// FnMusic 服务端入口：axum HTTP API
// 端口默认 8787；数据库默认 ./fnmusic-server.db
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        IntoResponse, Response,
    },
    routing::{get, patch, post},
    Json, Router,
};
use serde_json::{json, Value};
use std::{collections::HashMap, convert::Infallible, sync::Arc};

mod dav;
mod prewarm;
mod store;
mod transcode;
mod meta;

use dav::Media;
use tower_http::compression::CompressionLayer;
use store::Store;

struct App {
    st: Store,
    media: Media,
    open_register: bool,
    /// 封面缩略图落盘目录（和 db 放一起），手机端省流量的大头
    cover_dir: std::path::PathBuf,
    /// 省流用的 128k AAC 缓存（ffmpeg 不在就整体降级）
    transcode: Option<transcode::Transcode>,
    /// 后台预热全部 AAC 的进度
    prewarm: prewarm::Prewarm,
    /// 网络元数据补全（歌手头像 / 专辑封面）
    fetcher: meta::Fetcher,
    /// 补图并发闸门：外网接口不宜猛冲，同时最多 4 个
    img_gate: Arc<tokio::sync::Semaphore>,
    /// 播放现场变更广播：payload = {"uid":..,"anchor":{..}}，SSE 按 uid 过滤
    tx: tokio::sync::broadcast::Sender<String>,
}

struct ApiErr(StatusCode, String);

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"ok": false, "message": self.1}))).into_response()
    }
}

fn err(code: StatusCode, msg: &str) -> ApiErr {
    ApiErr(code, msg.to_string())
}

fn bearer(h: &HeaderMap) -> String {
    h.get("authorization")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.trim_start_matches("Bearer ").trim().to_string())
        .unwrap_or_default()
}

fn uid_of(app: &App, h: &HeaderMap) -> Result<i64, ApiErr> {
    let t = bearer(h);
    if t.is_empty() {
        return Err(err(StatusCode::UNAUTHORIZED, "缺少 token"));
    }
    app.st.token_user(&t).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "token 无效或已过期"))
}

/// 头优先、其次 ?token= —— 给 <audio src> 这种没法带 header 的场景用
fn uid_any(app: &App, h: &HeaderMap, tok: Option<&str>) -> Result<i64, ApiErr> {
    let mut t = bearer(h);
    if t.is_empty() {
        if let Some(x) = tok {
            t = x.trim().to_string();
        }
    }
    if t.is_empty() {
        return Err(err(StatusCode::UNAUTHORIZED, "缺少 token"));
    }
    app.st.token_user(&t).ok_or_else(|| err(StatusCode::UNAUTHORIZED, "token 无效或已过期"))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

fn i(v: &Value, k: &str) -> i64 {
    v.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
}

/* ---------------- 账号 ---------------- */

async fn health(State(app): State<Arc<App>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "name": "fnmusic-server",
        "version": env!("CARGO_PKG_VERSION"),
        // 构建号：镜像里能看出到底是哪次提交，避免「以为拉了新镜像其实还是旧的」
        "build": option_env!("FNM_BUILD").unwrap_or("dev"),
        "features": {"thumb": true, "gzip": true, "etag": true},
        "users": app.st.user_count(),
        "songs": app.st.songs_count(),
        "media": if app.media.is_local() { "local" } else { "webdav" },
    }))
}

async fn register(State(app): State<Arc<App>>, Json(b): Json<Value>) -> Result<Json<Value>, ApiErr> {
    let first = app.st.user_count() == 0;
    if !first && !app.open_register {
        return Err(err(StatusCode::FORBIDDEN, "已关闭注册"));
    }
    let name = if s(&b, "name").trim().is_empty() { s(&b, "username") } else { s(&b, "name") };
    let pw = if s(&b, "pass").is_empty() { s(&b, "password") } else { s(&b, "pass") };
    let uid = app.st.user_create(&name, &pw).map_err(|e| err(StatusCode::BAD_REQUEST, &e))?;
    let tok = app.st.token_issue(uid);
    Ok(Json(json!({"ok": true, "token": tok, "user": {"id": uid, "name": name.trim()}})))
}

async fn login(State(app): State<Arc<App>>, Json(b): Json<Value>) -> Result<Json<Value>, ApiErr> {
    // 字段名两种都吃：name/pass（本家客户端）与 username/password（第三方客户端习惯）
    let name = if s(&b, "name").trim().is_empty() { s(&b, "username") } else { s(&b, "name") };
    let pw = if s(&b, "pass").is_empty() { s(&b, "password") } else { s(&b, "pass") };
    let uid = match app.st.user_auth(&name, &pw) {
        Some(u) => u,
        None => {
            // 对外统一提示（不泄露用户名是否存在），细节只写日志便于排查
            match app.st.user_exists(&name) {
                Some(true) => tracing::warn!("登录失败：密码不对 user={}", name.trim()),
                _ => tracing::warn!("登录失败：用户名不存在 user={}", name.trim()),
            }
            return Err(err(StatusCode::UNAUTHORIZED, "用户名或密码不对"));
        }
    };
    let tok = app.st.token_issue(uid);
    let dev = s(&b, "device");
    if !dev.is_empty() {
        app.st.device_touch(&dev, uid, &s(&b, "device_name"));
    }
    Ok(Json(json!({"ok": true, "token": tok, "user": {"id": uid, "name": name.trim()}})))
}

async fn logout(State(app): State<Arc<App>>, h: HeaderMap) -> Json<Value> {
    // 登出必须真正吊销 token：以前只校验不删除，登出后这枚 token 依然能一直用
    let t = bearer(&h);
    if t.is_empty() {
        return Json(json!({"ok": true}));
    }
    let revoked = app.st.token_revoke(&t);
    Json(json!({"ok": true, "revoked": revoked}))
}

/* ---------------- 同步 ---------------- */

async fn snapshot(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let since: i64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    let with_songs = q
        .get("songs")
        .map(|v| v == "1" || v == "true")
        .unwrap_or(true);
    Ok(Json(app.st.snapshot(uid, since, with_songs)))
}

async fn library_sync(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let mut songs = b.get("songs").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    // 索引里的 url 统一存相对路径（/music/xxx.flac → xxx.flac），
    // 本地模式直接拼 FNM_MEDIA，WebDAV 模式再拼回域名，两边都不用改数据。
    for s in songs.iter_mut() {
        if let Some(u) = s.get("url").and_then(|v| v.as_str()) {
            let rel = Media::rel_path(u);
            if !rel.is_empty() {
                s["url"] = json!(rel);
            }
        }
    }
    let n = app.st.songs_sync(&songs);
    Ok(Json(json!({"ok": true, "saved": n})))
}

async fn songs_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Response, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let kw = q.get("q").cloned().filter(|v| !v.is_empty());
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(50_000);
    let rows = app.st.songs_all(kw, limit);
    let body = serde_json::to_vec(&json!({"ok": true, "total": rows.len(), "songs": rows}))
        .map_err(|e| err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()))?;
    // 曲库基本不变：给 ETag，客户端带 If-None-Match 时直接 304，省掉整包 JSON
    let tag = {
        use md5::{Digest, Md5};
        let mut d = Md5::new();
        d.update(&body);
        format!("\"{:x}\"", d.finalize())
    };
    let hit = h
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .map(|v| v.split(',').any(|t| t.trim() == tag))
        .unwrap_or(false);
    if hit {
        return Ok((
            StatusCode::NOT_MODIFIED,
            [(axum::http::header::ETAG, tag)],
        )
            .into_response());
    }
    Ok((
        [
            (axum::http::header::ETAG, tag),
            (axum::http::header::CONTENT_TYPE, "application/json".to_string()),
            (axum::http::header::CACHE_CONTROL, "no-cache".to_string()),
        ],
        body,
    )
        .into_response())
}

async fn progress_put(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let song = s(&b, "song_id");
    if song.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "song_id 必填"));
    }
    let pos = i(&b, "pos_ms");
    let at = i(&b, "at");
    let applied = app.st.progress_put(uid, &song, pos, at);
    Ok(Json(json!({"ok": true, "applied": applied})))
}

async fn progress_get(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let since: i64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    Ok(Json(json!({"ok": true, "items": app.st.progress_all(uid, since)})))
}

async fn history_clear(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let n = app.st.progress_clear(uid);
    Ok(Json(json!({"ok": true, "cleared": n})))
}

/* ---------------- 界面偏好（主题/歌词配色/音质…） ---------------- */

async fn prefs_get(State(app): State<Arc<App>>, h: HeaderMap) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let (text, at) = app.st.prefs_get(uid);
    let p: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    Ok(Json(json!({ "ok": true, "prefs": p, "at": at })))
}

async fn prefs_put(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let patch = b.get("prefs").cloned().unwrap_or_else(|| json!({}));
    if !patch.is_object() {
        return Err(ApiErr(StatusCode::BAD_REQUEST, "prefs 必须是对象".into()));
    }
    let at = b.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let at = if at > 0 { at } else { now };
    let (text, at) = app.st.prefs_put(uid, &patch, at);
    let p: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    Ok(Json(json!({ "ok": true, "prefs": p, "at": at })))
}

async fn fav_set(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let song = s(&b, "song_id");
    if song.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "song_id 必填"));
    }
    let on = b.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
    app.st.fav_set(uid, &song, on);
    Ok(Json(json!({"ok": true, "on": on})))
}

async fn favs_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    Ok(Json(json!({"ok": true, "favorites": app.st.fav_all(uid)})))
}

async fn counts_put(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let rows = b.get("rows").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    let n = app.st.counts_put(&rows);
    Ok(Json(json!({"ok": true, "saved": n})))
}

/// 一次性收敛：删掉客户端自报汇总的那几类设备行（desktop / web-*）。
/// 桌面端下次同步会按新口径（每首歌每天 MAX(回灌历史, 本机新增)）重推，历史不丢。
async fn counts_reset(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let (bak, n) = app.st.counts_reset_remote();
    Ok(Json(json!({"ok": true, "deleted": n, "backup": bak})))
}

/// 听歌数据清零：次数（全部设备）+ 时长明细 + 最近播放。
/// 客户端只能往上加（MAX 合并），所以清零必须服务端做；清完各端启动拉到的就是空的。
async fn stats_reset(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let (bak, counts, progress) = app.st.stats_wipe(uid);
    Ok(Json(json!({
        "ok": true,
        "deleted_counts": counts,
        "deleted_progress": progress,
        "backup": bak
    })))
}

/* ---------------- 听歌统计的时长明细（秒数） ----------------
   与 play_counts（次数）分开存：次数按天×设备累加，时长是整体一份 JSON。
   客户端启动时 GET 拉一份、与本机同键取大合并，播放中定期 PUT 回去。 */

async fn stats_blob_get(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let (text, at) = app.st.stats_blob_get(uid);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    Ok(Json(json!({ "ok": true, "stats": v, "at": at })))
}

async fn stats_blob_put(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let stats = b.get("stats").cloned().unwrap_or_else(|| json!({}));
    if !stats.is_object() {
        return Err(err(StatusCode::BAD_REQUEST, "stats 必须是对象"));
    }
    let at = b.get("at").and_then(|v| v.as_i64()).unwrap_or(0);
    let text = stats.to_string();
    // 防呆：一份统计最多几十 KB，超过 512KB 一定是异常数据，直接拒掉
    if text.len() > 512 * 1024 {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, "stats 过大"));
    }
    let (text, at) = app.st.stats_blob_set(uid, &text, at);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    Ok(Json(json!({ "ok": true, "stats": v, "at": at })))
}

/* ---------------- 播放现场 ---------------- */

fn server_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 把锚点变更广播给所有 SSE 订阅者（没人订就没人收，忽略错误）
fn publish(app: &App, uid: i64, a: &Value) {
    let _ = app.tx.send(json!({ "uid": uid, "anchor": a }).to_string());
}

/// 服务端时钟：客户端用它做 NTP 式偏移测量（t0 / server_ms / t2 取中值）
async fn api_now() -> Json<Value> {
    Json(json!({ "ok": true, "server_ms": server_now_ms() }))
}

/// 读播放现场：返回锚点 + 老的兼容字段（老客户端仍读 session/client_ts/device）
async fn session_get(State(app): State<Arc<App>>, h: HeaderMap) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let (text, ts, dev, at) = app.st.session_get(uid);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let a = app.st.anchor_get(uid);
    Ok(Json(json!({ "ok": true, "session": v, "client_ts": ts, "device": dev, "at": at, "anchor": a })))
}

/// 老的 LWW 写入：保留给没更新的客户端。
/// 现在只更新位置，不抢 owner（否则旧版本会把新 owner 顶掉）；同时记一条通道埋点。
async fn session_put(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let s = b.get("session").cloned().unwrap_or_else(|| json!({}));
    if !s.is_object() {
        return Err(err(StatusCode::BAD_REQUEST, "session 必须是对象"));
    }
    let text = s.to_string();
    // 队列最多存 1000 个 id，几十 KB；超过 256KB 一定不是正常现场
    if text.len() > 256 * 1024 {
        return Err(err(StatusCode::PAYLOAD_TOO_LARGE, "session 过大"));
    }
    let ts = b.get("client_ts").and_then(|v| v.as_i64()).unwrap_or(0);
    let dev: String = b
        .get("device")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(64)
        .collect();
    let ua: String = h
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(200)
        .collect();
    app.st.legacy_hit("/api/session", &dev, &ua);
    // 兼容：把位置同步进锚点（不改变 owner / epoch）。没有 t 字段说明不是播放现场，别动位置。
    let t_ms = (s.get("t").and_then(|x| x.as_f64()).unwrap_or(0.0) * 1000.0).round() as i64;
    let ids = s.get("ids").and_then(|x| x.as_array());
    let qi = s.get("qi").and_then(|x| x.as_i64()).unwrap_or(0).max(0);
    let song_id = ids
        .and_then(|a| a.get(qi as usize))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    if s.get("t").and_then(|x| x.as_f64()).is_some() {
        app.st.anchor_legacy_apply(uid, &dev, t_ms, None, &song_id, &s);
        publish(&app, uid, &app.st.anchor_get(uid));
    }
    let (text, ts, dev, at) = app.st.session_put(uid, &text, ts, &dev);
    let v: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let a = app.st.anchor_get(uid);
    Ok(Json(json!({ "ok": true, "session": v, "client_ts": ts, "device": dev, "at": at, "anchor": a })))
}

/// 抢出声权（CAS）。expect_epoch 与服务端不一致且原 owner 心跳还新鲜 → 409
async fn session_claim(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let dev: String = b
        .get("device")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(64)
        .collect();
    if dev.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "device 必填"));
    }
    let expect = b.get("expect_epoch").and_then(|v| v.as_i64()).unwrap_or(-1);
    let (latency, startup) = app.st.device_profile(&dev);
    let a = app
        .st
        .anchor_claim(uid, &dev, expect, &b)
        .map_err(|e| err(StatusCode::CONFLICT, &e))?;
    publish(&app, uid, &a);
    Ok(Json(json!({
        "ok": true, "anchor": a,
        "startup_ms": startup, "latency_ms": latency,
        "server_ms": server_now_ms()
    })))
}

/// 出声确认：带「真正出声那一刻」的位置 + 实测首声耗时（回填学习）
async fn session_ack(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let dev = str_of(&b, "device");
    let epoch = b.get("epoch").and_then(|v| v.as_i64()).unwrap_or(-1);
    let pos = b.get("pos_ms").and_then(|v| v.as_i64()).unwrap_or(0);
    if let Some(ms) = b.get("startup_ms").and_then(|v| v.as_i64()) {
        app.st.device_teach_startup(&dev, ms);
    }
    let a = app
        .st
        .anchor_ack(uid, &dev, epoch, pos)
        .map_err(|e| err(StatusCode::CONFLICT, &e))?;
    publish(&app, uid, &a);
    Ok(Json(json!({ "ok": true, "anchor": a, "server_ms": server_now_ms() })))
}

/// owner 心跳（5 秒一次）：刷新可听位置，等于持续重锚定
async fn session_beat(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let dev = str_of(&b, "device");
    let epoch = b.get("epoch").and_then(|v| v.as_i64()).unwrap_or(-1);
    let pos = b.get("pos_ms").and_then(|v| v.as_i64()).unwrap_or(0);
    let playing = b.get("playing").and_then(|v| v.as_bool()).unwrap_or(true);
    // 老客户端不带 song_id：保持锚点里原来那首，行为跟以前一样
    let song = str_of(&b, "song_id");
    let qi = b.get("qi").and_then(|v| v.as_i64());
    let dur = b.get("dur_ms").and_then(|v| v.as_i64());
    let a = app
        .st
        .anchor_beat(uid, &dev, epoch, pos, playing, &song, qi, dur)
        .map_err(|e| err(StatusCode::CONFLICT, &e))?;
    publish(&app, uid, &a);
    Ok(Json(json!({ "ok": true, "anchor": a, "server_ms": server_now_ms() })))
}

/// 主动让出出声权
async fn session_release(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let dev = str_of(&b, "device");
    let epoch = b.get("epoch").and_then(|v| v.as_i64()).unwrap_or(-1);
    let pos = b.get("pos_ms").and_then(|v| v.as_i64()).unwrap_or(0);
    let a = app
        .st
        .anchor_release(uid, &dev, epoch, pos)
        .map_err(|e| err(StatusCode::CONFLICT, &e))?;
    publish(&app, uid, &a);
    Ok(Json(json!({ "ok": true, "anchor": a })))
}

fn str_of(b: &Value, k: &str) -> String {
    b.get(k)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .chars()
        .take(64)
        .collect()
}

/// SSE：锚点变更推送（客户端用 fetch + ReadableStream 读，保持 Bearer 头）
async fn session_stream(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Response, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let rx = app.tx.subscribe();
    // 连上先补一帧当前锚点：否则要等下一次广播（最长 5 秒以上）才知道谁在放
    let first = app.st.anchor_get(uid);
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(15));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    tick.tick().await; // 吃掉 interval 的「立刻触发」，避免刚连上就 ping 一下
    let s = futures_util::stream::unfold((rx, uid, tick, Some(first)), |(mut rx, uid, mut tick, first)| async move {
        if let Some(f) = first {
            let ev = Event::default().event("anchor").data(f.to_string());
            return Some((Ok::<Event, Infallible>(ev), (rx, uid, tick, None)));
        }
        loop {
            tokio::select! {
                r = rx.recv() => match r {
                    Ok(msg) => {
                        if let Ok(v) = serde_json::from_str::<Value>(&msg) {
                            if v.get("uid").and_then(|x| x.as_i64()) == Some(uid) {
                                let data = v.get("anchor").cloned().unwrap_or_else(|| json!({})).to_string();
                                let ev = Event::default().event("anchor").data(data);
                                return Some((Ok::<Event, Infallible>(ev), (rx, uid, tick, None)));
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(_) => return None,
                },
                _ = tick.tick() => {
                    return Some((Ok::<Event, Infallible>(Event::default().comment("ping")), (rx, uid, tick, None)));
                }
            }
        }
    });
    let mut resp = Sse::new(s).keep_alive(KeepAlive::default()).into_response();
    resp.headers_mut()
        .insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    Ok(resp)
}

/// legacy 通道用量：判断「连续 7 天零请求」用
async fn session_legacy_stats(State(app): State<Arc<App>>, h: HeaderMap) -> Result<Json<Value>, ApiErr> {
    uid_of(&app, &h)?;
    Ok(Json(app.st.legacy_stats()))
}


async fn stats(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    uid_of(&app, &h)?;
    let limit: i64 = q.get("limit").and_then(|v| v.parse().ok()).unwrap_or(100).clamp(1, 1000);
    let (from, to) = range_bounds(&q);
    let mut v = app.st.stats(limit, &from, &to);
    if let Some(o) = v.as_object_mut() {
        o.insert("from".into(), json!(from));
        o.insert("to".into(), json!(to));
    }
    Ok(Json(v))
}

/* ---------------- 统计的时间范围 ---------------- */

/// 容器里是 UTC，用户在东八区：算"今天/本月"必须补 8 小时，否则凌晨 0–8 点会算成昨天
const TZ_OFFSET: i64 = 8 * 3600;

/// 纪元天数 → (年, 月, 日)，Howard Hinnant 的 civil_from_days，不引 chrono
fn ymd_from_days(z0: i64) -> (i64, i64, i64) {
    let z = z0 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn fmt_day(days: i64) -> String {
    let (y, m, d) = ymd_from_days(days);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn today_day() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    fmt_day((secs + TZ_OFFSET).div_euclid(86400))
}

fn days_ago(n: i64) -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    fmt_day((secs + TZ_OFFSET).div_euclid(86400) - n)
}

fn month_start() -> String {
    let (y, m, _) = ymd_from_days(
        (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0)
            + TZ_OFFSET)
            .div_euclid(86400),
    );
    format!("{:04}-{:02}-01", y, m)
}

/// 解析统计区间：显式 from/to 优先；否则 range=week（近 7 天，含今天）/month（本月）/
/// all 或没传（不限）。空串表示该端不限制。
fn range_bounds(q: &HashMap<String, String>) -> (String, String) {
    let f = q.get("from").map(|s| s.trim().to_string()).unwrap_or_default();
    let t = q.get("to").map(|s| s.trim().to_string()).unwrap_or_default();
    if !f.is_empty() || !t.is_empty() {
        return (f, t);
    }
    // days=N 也认，方便前端直接传「最近 N 天」
    if let Some(n) = q.get("days").and_then(|v| v.parse::<i64>().ok()) {
        return (days_ago((n - 1).max(0)), today_day());
    }
    match q.get("range").map(|s| s.as_str()).unwrap_or("all") {
        "week" => (days_ago(6), today_day()),
        "month" => (month_start(), today_day()),
        _ => (String::new(), String::new()),
    }
}

/// 近 N 天每天的次数，缺失日期补 0（否则前端柱状图会少一根、日期错位）
async fn stats_daily(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    uid_of(&app, &h)?;
    let days = q
        .get("days")
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or(7)
        .clamp(1, 60);
    let from = days_ago(days - 1);
    let rows: HashMap<String, i64> = app.st.plays_by_day(&from).into_iter().collect();
    let today = today_day();
    let mut items = Vec::new();
    for i in (0..days).rev() {
        let d = days_ago(i);
        let plays = rows.get(&d).copied().unwrap_or(0);
        // label 给前端直接用：MM/DD
        let label = d.get(5..).map(|x| x.replace('-', "/")).unwrap_or_default();
        items.push(json!({"day": d, "label": label, "plays": plays, "today": d == today}));
    }
    Ok(Json(json!({"ok": true, "days": days, "items": items})))
}

/// 今日 / 近 7 天 / 累计的「分钟数」。
/// 优先用真实秒数（stats_blob.days，桌面端精确累加），没有就按「次数 × 单曲时长」估算。
async fn stats_summary(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let (text, _) = app.st.stats_blob_get(uid);
    let blob: Value = serde_json::from_str(&text).unwrap_or_else(|_| json!({}));
    let days = blob.get("days").and_then(|v| v.as_object());
    let today = today_day();
    let week_from = days_ago(6);
    let mut src = "blob";
    let (today_sec, week_sec, total_sec) = match days {
        Some(m) if !m.is_empty() => {
            let mut t = 0f64;
            let mut w = 0f64;
            let mut all = 0f64;
            for (k, v) in m {
                let s = v.as_f64().unwrap_or(0.0);
                all += s;
                if k == &today {
                    t += s;
                }
                if k.as_str() >= week_from.as_str() {
                    w += s;
                }
            }
            (t, w, all)
        }
        _ => {
            src = "est";
            (
                app.st.est_seconds(&today, &today),
                app.st.est_seconds(&week_from, &today),
                app.st.est_seconds("", ""),
            )
        }
    };
    let m = |s: f64| (s / 60.0 * 10.0).round() / 10.0;
    Ok(Json(json!({
        "ok": true,
        "src": src,
        "today_min": m(today_sec),
        "week_min": m(week_sec),
        "total_min": m(total_sec),
    })))
}

/// 某天某设备每首歌的次数：网页刷新后用来恢复当天计数（服务端同键取 MAX，不恢复会丢）
async fn stats_today(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    uid_of(&app, &h)?;
    let day = q.get("day").cloned().unwrap_or_else(today_day);
    let dev = q.get("device").cloned().unwrap_or_default();
    let rows = app.st.plays_on_day(&day, &dev);
    let mut counts = serde_json::Map::new();
    for (sid, cnt) in rows {
        counts.insert(sid, json!(cnt));
    }
    Ok(Json(json!({"ok": true, "day": day, "device": dev, "counts": counts})))
}

/// 冷却窗口内播过的歌：两端「接歌防重复」都问这个。
/// 只认 play_marks（每首真听过 20 秒才落一条），所以跨设备、跨浏览器都算数。
async fn recent_played(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let hours = q
        .get("hours")
        .and_then(|x| x.parse::<f64>().ok())
        .unwrap_or(5.0)
        .clamp(0.0, 72.0);
    let limit = q
        .get("limit")
        .and_then(|x| x.parse::<i64>().ok())
        .unwrap_or(800)
        .clamp(1, 5000);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let since = now - (hours * 3_600_000.0) as i64;
    let items: Vec<Value> = app
        .st
        .recent_played(uid, since, limit)
        .into_iter()
        .map(|(id, at)| json!({"id": id, "at": at}))
        .collect();
    Ok(Json(json!({
        "ok": true,
        "hours": hours,
        "since": since,
        "count": items.len(),
        "items": items
    })))
}

async fn playlist_create(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let name = s(&b, "name");
    if name.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "歌单名不能为空"));
    }
    let id = app.st.playlist_create(uid, name.trim());
    Ok(Json(json!({"ok": true, "id": id})))
}

async fn playlist_add(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(pid): Path<i64>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let song = s(&b, "song_id");
    let pos = i(&b, "pos");
    if !app.st.playlist_add(uid, pid, &song, pos) {
        return Err(err(StatusCode::FORBIDDEN, "歌单不存在或不属于该用户"));
    }
    Ok(Json(json!({"ok": true})))
}

/* ---------------- 歌单：读 / 改 / 删 ---------------- */

async fn playlists_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    Ok(Json(json!({"ok": true, "playlists": app.st.playlists_all(uid)})))
}

async fn playlist_rename(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(pid): Path<i64>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let name = s(&b, "name");
    if name.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "歌单名不能为空"));
    }
    if !app.st.playlist_rename(uid, pid, name.trim()) {
        return Err(err(StatusCode::FORBIDDEN, "歌单不存在或不属于该用户"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn playlist_remove_song(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(pid): Path<i64>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let song = s(&b, "song_id");
    if song.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "song_id 必填"));
    }
    if !app.st.playlist_remove_song(uid, pid, &song) {
        return Err(err(StatusCode::FORBIDDEN, "歌单不存在或不属于该用户"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn playlist_delete(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(pid): Path<i64>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    if !app.st.playlist_delete(uid, pid) {
        return Err(err(StatusCode::FORBIDDEN, "歌单不存在或不属于该用户"));
    }
    Ok(Json(json!({"ok": true})))
}

async fn playlist_set(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(pid): Path<i64>,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let songs: Vec<String> = b
        .get("songs")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str()).map(|x| x.to_string()).collect())
        .unwrap_or_default();
    if !app.st.playlist_replace(uid, pid, &songs) {
        return Err(err(StatusCode::FORBIDDEN, "歌单不存在或不属于该用户"));
    }
    Ok(Json(json!({"ok": true, "count": songs.len()})))
}

/* ---------------- 音频 / 歌词代理 ---------------- */

async fn stream(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if uid_any(&app, &h, q.get("token").map(|s| s.as_str())).is_err() {
        return ApiErr(StatusCode::UNAUTHORIZED, "缺少 token".into()).into_response();
    }
    match app.st.song_get(&id) {
        Some((url, ext)) => {
            let range = h.get("range").and_then(|v| v.to_str().ok()).map(|s| s.to_string());
            // 省流：?q=aac128 → 128k AAC 缓存（首次触发转码）。转不出来就退回原始流，不能中断播放。
            if q.get("q").map(|s| s.as_str()) == Some("aac128") {
                if let Some(tc) = app.transcode.as_ref() {
                    if let Some(src) = app.media.path_of(&url) {
                        if let Some(m4a) = tc.ensure(&src, &url).await {
                            return app.media.serve_file(&m4a, "m4a", range).await;
                        }
                    }
                }
            }
            app.media.stream(&url, &ext, range).await
        }
        None => ApiErr(StatusCode::NOT_FOUND, "歌曲不存在".into()).into_response(),
    }
}

async fn lyric(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if uid_any(&app, &h, q.get("token").map(|s| s.as_str())).is_err() {
        return ApiErr(StatusCode::UNAUTHORIZED, "缺少 token".into()).into_response();
    }
    let (url, _ext) = match app.st.song_get(&id) {
        Some(x) => x,
        None => return ApiErr(StatusCode::NOT_FOUND, "歌曲不存在".into()).into_response(),
    };
    // 三级回退：同名 .lrc（便于手动覆盖）→ 音频内嵌歌词 → 无
    let body = match app.media.lyric(&url).await {
        Some(lrc) => json!({"ok": true, "lrc": lrc, "from": "lrc"}),
        None => match app.media.root() {
            Some(root) => {
                let rel = dav::Media::rel_path(&url);
                if rel.is_empty() || rel.contains("..") {
                    json!({"ok": false, "lrc": "", "message": "无歌词"})
                } else {
                    let p = std::path::Path::new(&root).join(&rel);
                    let ext = p
                        .extension()
                        .and_then(|s| s.to_str())
                        .unwrap_or("")
                        .to_lowercase();
                    match audio_meta(&p, &ext).lyric {
                        Some(s) if !s.trim().is_empty() => json!({"ok": true, "lrc": s, "from": "embedded"}),
                        _ => json!({"ok": false, "lrc": "", "message": "无歌词"}),
                    }
                }
            }
            None => json!({"ok": false, "lrc": "", "message": "无歌词"}),
        },
    };
    // 歌词文件基本不变，缓存一小时，省掉重复读盘
    Response::builder()
        .status(StatusCode::OK)
        .header("cache-control", "public, max-age=3600")
        .header("content-type", "application/json; charset=utf-8")
        .body(Body::from(body.to_string()))
        .unwrap()
}

/* ---------------- 后台预热整库 AAC ---------------- */

/// 起一次全库预热。已经在跑就不再起第二个，直接把当前进度回给调用方（幂等）。
async fn transcode_prewarm_start(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let tc = match app.transcode.clone() {
        Some(t) => t,
        None => return Err(err(StatusCode::SERVICE_UNAVAILABLE, "未启用转码：容器里没有 ffmpeg")),
    };
    let urls: Vec<String> = app
        .st
        .songs_all(None, 1_000_000)
        .iter()
        .filter_map(|s| s.get("url").and_then(|v| v.as_str()).map(|x| x.to_string()))
        .collect();
    if urls.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "曲库是空的，先扫库"));
    }
    if !app.prewarm.try_start(urls.len()) {
        return Ok(Json(app.prewarm.snapshot()));
    }
    let app2 = app.clone();
    tokio::spawn(async move { prewarm_run(app2, tc, urls).await });
    Ok(Json(app.prewarm.snapshot()))
}

async fn transcode_prewarm_status(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    let mut v = app.prewarm.snapshot();
    // 缓存目录现状（文件数/占用），顺带让设置页能标"已占 3.4GB"
    if let Some(tc) = app.transcode.as_ref() {
        let tc = tc.clone();
        let (n, bytes) = tokio::task::spawn_blocking(move || tc.stats())
            .await
            .unwrap_or((0, 0));
        v["files"] = json!(n);
        v["bytes"] = json!(bytes);
    }
    Ok(Json(v))
}

async fn transcode_prewarm_stop(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _uid = uid_of(&app, &h)?;
    app.prewarm.cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(Json(app.prewarm.snapshot()))
}

/// 真正的搬运工。开 3 条 lane 轮着喂 `ensure`，真实并发由 transcode 里的信号量卡住（默认 2），
/// 好处是预热和正常点播抢同一个队列，不会出现"预热把 ffmpeg 占满，用户点歌要等"。
async fn prewarm_run(app: Arc<App>, tc: transcode::Transcode, urls: Vec<String>) {
    use std::sync::atomic::{AtomicU64, Ordering};
    let idx = Arc::new(AtomicU64::new(0));
    let mut lanes = Vec::new();
    for _ in 0..3 {
        let app = app.clone();
        let tc = tc.clone();
        let urls = urls.clone();
        let idx = idx.clone();
        lanes.push(tokio::spawn(async move {
            loop {
                if app.prewarm.cancel.load(Ordering::SeqCst) {
                    break;
                }
                let i = idx.fetch_add(1, Ordering::SeqCst) as usize;
                if i >= urls.len() {
                    break;
                }
                let url = &urls[i];
                if tc.cached(url) {
                    app.prewarm.skip.fetch_add(1, Ordering::SeqCst);
                    app.prewarm.done.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                if tc.failed_mark(url) {
                    // 以前就转不出来的（坏文件/超时），别再烧 CPU
                    app.prewarm.fail.fetch_add(1, Ordering::SeqCst);
                    app.prewarm.done.fetch_add(1, Ordering::SeqCst);
                    continue;
                }
                app.prewarm.set_cur(url);
                let ok = match app.media.path_of(url) {
                    Some(src) => tc.ensure(&src, url).await.is_some(),
                    None => false,
                };
                if ok {
                    app.prewarm.ok.fetch_add(1, Ordering::SeqCst);
                } else {
                    app.prewarm.fail.fetch_add(1, Ordering::SeqCst);
                }
                app.prewarm.done.fetch_add(1, Ordering::SeqCst);
            }
        }));
    }
    for l in lanes {
        let _ = l.await;
    }
    app.prewarm.finish();
    tracing::info!("预热结束: {}", app.prewarm.snapshot());
}

/* ---------------- 目录扫描建索引 ---------------- */

const AUDIO_EXTS: &[&str] = &["flac", "mp3", "m4a", "aac", "wav", "ogg", "opus", "ape", "wma"];

/// ★★★ 禁止修改：song_id = md5(songs.url) 的前 16 位十六进制（取前 8 字节）。
///  play_counts / progress / favorites / 歌单 全部以这个 id 当外键，
///  改输入（比如把 "/music/x.flac" 改成 "x.flac"）或改截断长度 = 全部历史统计当场作废。
///  历史教训：早期版本用完整 32 位 md5，改成 16 位后留下 5 条孤儿记录。
///  注意参数是 songs.url 的原值，带 /music/ 前缀；本地库与在线音源分开命名（online:<源>:<id>）。
fn song_id_of(url: &str) -> String {
    use md5::{Digest, Md5};
    let mut h = Md5::new();
    h.update(url.as_bytes());
    let d = h.finalize();
    d.iter().take(8).map(|b| format!("{:02x}", b)).collect()
}

/* ---------------- 内嵌封面 ---------------- */

/// 从 flac 元数据块里取 type=6（PICTURE）
fn flac_picture_block(b: &[u8]) -> Option<(String, Vec<u8>)> {
    if b.len() < 8 || &b[0..4] != b"fLaC" {
        return None;
    }
    let mut i = 4usize;
    while i + 4 <= b.len() {
        let h = b[i];
        let last = h & 0x80 != 0;
        let typ = h & 0x7f;
        let len = ((b[i + 1] as usize) << 16) | ((b[i + 2] as usize) << 8) | b[i + 3] as usize;
        let start = i + 4;
        let end = start.saturating_add(len);
        if end > b.len() {
            return None;
        }
        if typ == 6 {
            let p = &b[start..end];
            // 4 picture type / 4 mime len / mime / 4 desc len / desc / 16 尺寸 / 4 data len / data
            if p.len() < 8 {
                return None;
            }
            let mime_len = u32::from_be_bytes([p[4], p[5], p[6], p[7]]) as usize;
            let mstart = 8;
            let mend = mstart + mime_len;
            if mend + 4 > p.len() {
                return None;
            }
            let mime = String::from_utf8_lossy(&p[mstart..mend]).to_string();
            let desc_len = u32::from_be_bytes([p[mend], p[mend + 1], p[mend + 2], p[mend + 3]]) as usize;
            let dstart = mend + 4 + desc_len + 16;
            if dstart + 4 > p.len() {
                return None;
            }
            let dlen = u32::from_be_bytes([p[dstart], p[dstart + 1], p[dstart + 2], p[dstart + 3]]) as usize;
            let istart = dstart + 4;
            let iend = istart.saturating_add(dlen);
            if iend > p.len() || dlen == 0 {
                return None;
            }
            let mime = if mime.is_empty() || mime.contains("image/") { mime } else { "image/jpeg".into() };
            return Some((mime, p[istart..iend].to_vec()));
        }
        if last {
            break;
        }
        i = end;
    }
    None
}

/// mp3：ID3v2 的 APIC 帧
fn id3_picture_block(b: &[u8]) -> Option<(String, Vec<u8>)> {
    if b.len() < 10 || &b[0..3] != b"ID3" {
        return None;
    }
    let size = ((b[6] as usize & 0x7f) << 21)
        | ((b[7] as usize & 0x7f) << 14)
        | ((b[8] as usize & 0x7f) << 7)
        | (b[9] as usize & 0x7f);
    let end = (10 + size).min(b.len());
    let mut p = 10usize;
    while p + 10 <= end {
        let id = &b[p..p + 4];
        if id == b"\0\0\0\0" {
            break;
        }
        let fsz = ((b[p + 4] as usize) << 24)
            | ((b[p + 5] as usize) << 16)
            | ((b[p + 6] as usize) << 8)
            | b[p + 7] as usize;
        let fs = p + 10;
        let fe = fs.saturating_add(fsz);
        if fe > end {
            break;
        }
        if id == b"APIC" && fsz > 4 {
            let f = &b[fs..fe];
            // 1 编码 / mime 0 结尾 / 1 图片类型 / 描述 0 结尾 / 数据
            let mut q = 1usize;
            let mstart = q;
            while q < f.len() && f[q] != 0 {
                q += 1;
            }
            if q >= f.len() {
                return None;
            }
            let mime = String::from_utf8_lossy(&f[mstart..q]).to_string();
            q += 1; // 跳过 0
            if q >= f.len() {
                return None;
            }
            q += 1; // 图片类型
            while q < f.len() && f[q] != 0 {
                q += 1;
            }
            q += 1;
            if q >= f.len() {
                return None;
            }
            let mime = if mime.contains("image/") { mime } else { "image/jpeg".into() };
            return Some((mime, f[q..].to_vec()));
        }
        p = fe;
    }
    None
}

/// 把内嵌封面缩到 w 宽并存成 jpeg。生成一次就落盘，后面直接读文件。
fn make_thumb(audio: &std::path::Path, out: &std::path::Path, w: u32) -> Option<Vec<u8>> {
    let (_mime, raw) = read_cover(audio)?;
    let img = image::load_from_memory(&raw).ok()?;
    // 已经比目标小就别放大，省得又糊又大
    let thumb = if img.width() <= w {
        img
    } else {
        img.resize(w, w, image::imageops::FilterType::Triangle)
    };
    let mut buf = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 78);
    enc.encode_image(&thumb).ok()?;
    let _ = std::fs::write(out, &buf);
    Some(buf)
}

/// 只读文件前 8MB（封面块一般在最前面），解析内嵌封面
fn read_cover(path: &std::path::Path) -> Option<(String, Vec<u8>)> {
    use std::io::Read;
    let f = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity(1 << 20);
    f.take(8 * 1024 * 1024).read_to_end(&mut buf).ok()?;
    flac_picture_block(&buf).or_else(|| id3_picture_block(&buf))
}

async fn cover(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    if uid_any(&app, &h, q.get("token").map(|s| s.as_str())).is_err() {
        return ApiErr(StatusCode::UNAUTHORIZED, "缺少 token".into()).into_response();
    }
    let (url, _ext) = match app.st.song_get(&id) {
        Some(x) => x,
        None => return ApiErr(StatusCode::NOT_FOUND, "歌曲不存在".into()).into_response(),
    };
    let root = match app.media.root() {
        Some(r) => r,
        None => return ApiErr(StatusCode::NOT_FOUND, "仅本地模式支持内嵌封面".into()).into_response(),
    };
    let rel = dav::Media::rel_path(&url);
    if rel.is_empty() || rel.contains("..") {
        return ApiErr(StatusCode::BAD_REQUEST, "非法路径".into()).into_response();
    }
    let path = std::path::Path::new(&root).join(&rel);
    // ?w=160：首页/列表只要缩略图，别把 200KB 的原图怼到手机流量里
    let want_w: Option<u32> = q
        .get("w")
        .and_then(|v| v.parse::<u32>().ok())
        .filter(|v| [96u32, 120, 160, 200, 240, 320, 480, 640].contains(v));
    if let Some(w) = want_w {
        let cache = app.cover_dir.join(format!("{}-{}.jpg", id, w));
        if let Ok(b) = std::fs::read(&cache) {
            return Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "public, max-age=604800, immutable")
                .body(Body::from(b))
                .unwrap();
        }
        let p2 = path.clone();
        let c2 = cache.clone();
        if let Ok(Some(b)) = tokio::task::spawn_blocking(move || make_thumb(&p2, &c2, w)).await {
            return Response::builder()
                .status(StatusCode::OK)
                .header("Content-Type", "image/jpeg")
                .header("Cache-Control", "public, max-age=604800, immutable")
                .body(Body::from(b))
                .unwrap();
        }
    }
    let got = tokio::task::spawn_blocking(move || read_cover(&path))
        .await
        .ok()
        .flatten();
    match got {
        Some((mime, data)) => Response::builder()
            .status(StatusCode::OK)
            .header("Content-Type", mime)
            .header("Cache-Control", "public, max-age=604800, immutable")
            .body(Body::from(data))
            .unwrap(),
        None => Response::builder()
            .status(StatusCode::NOT_FOUND)
            .header("Cache-Control", "public, max-age=86400")
            .body(Body::from(Vec::new()))
            .unwrap(),
    }
}

/* ---------------- 歌手 / 专辑 / 风格 浏览 ---------------- */

/// 图片缓存目录：跟封面缩略图放一起，重建容器不丢
fn net_dir(app: &App) -> std::path::PathBuf {
    let d = app.cover_dir.join("net");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// meta_cache 的主键：歌手用名字，专辑用「歌手 + 分隔符 + 专辑」
fn album_key(artist: &str, album: &str) -> String {
    format!("{}\u{1f}{}", artist, album)
}

fn img_resp(bytes: Vec<u8>) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header("Content-Type", "image/jpeg")
        .header("Cache-Control", "public, max-age=2592000, immutable")
        .body(Body::from(bytes))
        .unwrap()
}

fn img_404() -> Response {
    Response::builder()
        .status(StatusCode::NOT_FOUND)
        .header("Cache-Control", "public, max-age=86400")
        .body(Body::from(Vec::new()))
        .unwrap()
}

/// 抓一位歌手的头像。返回 true 表示这次拿到了图。
async fn fetch_artist_cached(app: &Arc<App>, name: &str) -> bool {
    let ck = meta::cache_key("artist", name);
    if let Some(hit) = app.fetcher.artist(name).await {
        if !hit.url.is_empty() {
            if let Some(bytes) = app.fetcher.image(&hit.url).await {
                let _ = tokio::fs::write(net_dir(app).join(format!("{}.jpg", ck)), &bytes).await;
                app.st.meta_put("artist", name, &hit.id, &hit.url, &format!("{}.jpg", ck), &hit.desc, true);
                return true;
            }
        }
        // 找到了人但没有图：简介也一并存下来，图算没命中
        app.st.meta_put("artist", name, &hit.id, "", "", &hit.desc, false);
    } else {
        app.st.meta_put("artist", name, "", "", "", "", false);
    }
    false
}

/// 抓一张专辑的封面（先用专辑里的曲名反查，命中率更高）
async fn fetch_album_cached(app: &Arc<App>, artist: &str, album: &str) -> bool {
    let key = album_key(artist, album);
    let songs: Vec<(String, String)> = app
        .st
        .album_songs(artist, album)
        .iter()
        .filter_map(|x| {
            Some((
                x.get("title")?.as_str()?.to_string(),
                x.get("artist")?.as_str()?.to_string(),
            ))
        })
        .collect();
    let ck = meta::cache_key("album", &key);
    let found = app.fetcher.album(artist, album, &songs).await;
    tracing::debug!(
        "补图 album {}/{} → {:?}",
        artist,
        album,
        found.as_ref().map(|h| h.url.clone())
    );
    if let Some(hit) = found {
        if !hit.url.is_empty() {
            if let Some(bytes) = app.fetcher.image(&hit.url).await {
                let _ = tokio::fs::write(net_dir(app).join(format!("{}.jpg", ck)), &bytes).await;
                app.st.meta_put("album", &key, &hit.id, &hit.url, &format!("{}.jpg", ck), "", true);
                return true;
            }
            tracing::debug!("补图 album {}/{} 图片下载或转码失败：{}", artist, album, hit.url);
        }
        app.st.meta_put("album", &key, &hit.id, "", "", "", false);
    } else {
        app.st.meta_put("album", &key, "", "", "", "", false);
    }
    false
}

/// 图没缓存就现场抓一次；查过但没命中的，7 天后允许重试
async fn img_serve(
    app: Arc<App>,
    tok: Option<String>,
    kind: &'static str,
    name: &str,
    artist: &str,
    album: &str,
) -> Response {
    if uid_any(&app, &HeaderMap::new(), tok.as_deref()).is_err() {
        return ApiErr(StatusCode::UNAUTHORIZED, "缺少 token".into()).into_response();
    }
    let key = if kind == "album" {
        album_key(artist, album)
    } else {
        name.to_string()
    };
    let ck = meta::cache_key(kind, &key);
    let file = net_dir(&app).join(format!("{}.jpg", ck));
    let cached = app.st.meta_get(kind, &key);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    // 负缓存 7 天，别每次刷页都去打外网；正缓存但文件丢了就重抓
    if let Some((_, _, local, _, ok, ts)) = cached.clone() {
        if ok && !local.is_empty() {
            if let Ok(b) = tokio::fs::read(net_dir(&app).join(&local)).await {
                return img_resp(b);
            }
        }
        if !ok && now - ts < 7 * 24 * 3600 * 1000 {
            return img_404();
        }
    }
    let _permit = match app.img_gate.clone().acquire_owned().await {
        Ok(p) => p,
        Err(_) => return img_404(),
    };
    let got = if kind == "album" {
        fetch_album_cached(&app, artist, album).await
    } else {
        fetch_artist_cached(&app, name).await
    };
    if got {
        if let Ok(b) = tokio::fs::read(&file).await {
            return img_resp(b);
        }
    }
    img_404()
}

async fn img_artist(
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let name = q.get("name").cloned().unwrap_or_default();
    if name.trim().is_empty() {
        return img_404();
    }
    img_serve(app, q.get("token").cloned(), "artist", &name, "", "").await
}

async fn img_album(
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let artist = q.get("artist").cloned().unwrap_or_default();
    let album = q.get("album").cloned().unwrap_or_default();
    if album.trim().is_empty() {
        return img_404();
    }
    img_serve(app, q.get("token").cloned(), "album", "", &artist, &album).await
}

async fn artists_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _ = uid_of(&app, &h)?;
    let meta = app.st.meta_map("artist");
    let mut list = app.st.artists_all();
    for a in list.iter_mut() {
        let name = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let has = meta.get(name).map(|(_, ok)| *ok).unwrap_or(false);
        a["img"] = json!(has);
    }
    Ok(Json(json!({"ok": true, "artists": list})))
}

async fn artist_detail(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let name = q.get("name").cloned().unwrap_or_default();
    if name.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "name 必填"));
    }
    let songs = app.st.artist_songs(&name);
    let albums = app
        .st
        .albums_all()
        .into_iter()
        .filter(|a| a.get("artist").and_then(|x| x.as_str()) == Some(name.as_str()))
        .collect::<Vec<_>>();
    let (desc, img_ok) = match app.st.meta_get("artist", &name) {
        Some((_, _, local, desc, ok, _)) => (desc, ok && !local.is_empty()),
        None => (String::new(), false),
    };
    let fav = app.st.fav_artists(uid).iter().any(|x| x == &name);
    Ok(Json(json!({
        "ok": true,
        "name": name,
        "n": songs.len(),
        "albums": albums.len(),
        "desc": desc,
        "img": img_ok,
        "fav": fav,
        "songs": songs,
        "album_list": albums,
    })))
}

async fn albums_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _ = uid_of(&app, &h)?;
    let meta = app.st.meta_map("album");
    let mut list = app.st.albums_all();
    for a in list.iter_mut() {
        let k = album_key(
            a.get("artist").and_then(|x| x.as_str()).unwrap_or(""),
            a.get("album").and_then(|x| x.as_str()).unwrap_or(""),
        );
        let has = meta.get(&k).map(|(_, ok)| *ok).unwrap_or(false);
        a["img"] = json!(has);
    }
    Ok(Json(json!({"ok": true, "albums": list})))
}

async fn album_detail(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let artist = q.get("artist").cloned().unwrap_or_default();
    let album = q.get("album").cloned().unwrap_or_default();
    if album.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "album 必填"));
    }
    let songs = app.st.album_songs(&artist, &album);
    let mut year = 0i64;
    let mut lang = String::new();
    let mut genre = String::new();
    for s in &songs {
        year = year.max(s.get("year").and_then(|x| x.as_i64()).unwrap_or(0));
        if lang.is_empty() {
            lang = s.get("lang").and_then(|x| x.as_str()).unwrap_or("").to_string();
        }
        if genre.is_empty() {
            genre = s.get("genre").and_then(|x| x.as_str()).unwrap_or("").to_string();
        }
    }
    let key = album_key(&artist, &album);
    let (desc, img_ok) = match app.st.meta_get("album", &key) {
        Some((_, _, local, _, ok, _)) => (String::new(), ok && !local.is_empty()),
        None => (String::new(), false),
    };
    let _ = desc;
    let fav = app
        .st
        .fav_albums(uid)
        .iter()
        .any(|x| {
            x.get("artist").and_then(|v| v.as_str()) == Some(artist.as_str())
                && x.get("album").and_then(|v| v.as_str()) == Some(album.as_str())
        });
    Ok(Json(json!({
        "ok": true,
        "album": album,
        "artist": artist,
        "n": songs.len(),
        "year": year,
        "lang": lang,
        "genre": genre,
        "img": img_ok,
        "fav": fav,
        "songs": songs,
    })))
}

async fn genres_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let _ = uid_of(&app, &h)?;
    Ok(Json(json!({"ok": true, "genres": app.st.genres_all()})))
}

async fn genre_detail(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    let _ = uid_of(&app, &h)?;
    let name = q.get("name").cloned().unwrap_or_default();
    let songs = app.st.genre_songs(&name);
    let mut artists: Vec<String> = songs
        .iter()
        .filter_map(|x| x.get("artist").and_then(|v| v.as_str()).map(|s| s.to_string()))
        .collect();
    artists.sort();
    artists.dedup();
    Ok(Json(json!({
        "ok": true,
        "name": name,
        "n": songs.len(),
        "artists": artists.len(),
        "songs": songs,
    })))
}

/// 这几条还没补过（或负缓存已过 7 天，值得再试一次）
fn meta_needs(app: &App, kind: &str, key: &str) -> bool {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    match app.st.meta_get(kind, key) {
        None => true,
        Some((_, _, local, _, ok, ts)) => {
            if ok {
                local.is_empty()
            } else {
                now - ts >= 7 * 24 * 3600 * 1000
            }
        }
    }
}

/// 批量补图：网页端不阻塞地一点点补，运维也可以在部署后一次性跑完
async fn meta_warm(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let _ = uid_of(&app, &h)?;
    let kind = s(&b, "kind");
    let limit = i(&b, "limit").clamp(1, 400) as usize;
    let mut done = 0usize;
    let mut hit = 0usize;
    let mut miss = 0usize;
    if kind == "album" {
        let targets: Vec<(String, String)> = app
            .st
            .albums_all()
            .iter()
            .filter_map(|a| {
                let ar = a.get("artist")?.as_str()?.to_string();
                let al = a.get("album")?.as_str()?.to_string();
                let k = album_key(&ar, &al);
                if !meta_needs(&app, "album", &k) {
                    return None;
                }
                Some((ar, al))
            })
            .take(limit)
            .collect();
        for (ar, al) in targets {
            if fetch_album_cached(&app, &ar, &al).await {
                hit += 1;
            } else {
                miss += 1;
            }
            done += 1;
            tokio::time::sleep(std::time::Duration::from_millis(220)).await;
        }
    } else {
        let targets: Vec<String> = app
            .st
            .artists_all()
            .iter()
            .filter_map(|a| a.get("name")?.as_str().map(|s| s.to_string()))
            .filter(|n| meta_needs(&app, "artist", n))
            .take(limit)
            .collect();
        for n in targets {
            if fetch_artist_cached(&app, &n).await {
                hit += 1;
            } else {
                miss += 1;
            }
            done += 1;
            tokio::time::sleep(std::time::Duration::from_millis(220)).await;
        }
    }
    let remain = if kind == "album" {
        app.st
            .albums_all()
            .iter()
            .filter(|a| {
                let k = album_key(
                    a.get("artist").and_then(|x| x.as_str()).unwrap_or(""),
                    a.get("album").and_then(|x| x.as_str()).unwrap_or(""),
                );
                app.st.meta_get("album", &k).is_none()
            })
            .count()    } else {
        app.st
            .artists_all()
            .iter()
            .filter(|a| {
                let n = a.get("name").and_then(|x| x.as_str()).unwrap_or("");
                app.st.meta_get("artist", n).is_none()
            })
            .count()
    };
    Ok(Json(json!({
        "ok": true, "kind": kind, "done": done, "hit": hit, "miss": miss, "remain": remain
    })))
}

async fn fav_artist_set(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let name = s(&b, "name");
    if name.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "name 必填"));
    }
    let on = b.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
    app.st.fav_artist_set(uid, &name, on);
    Ok(Json(json!({"ok": true, "on": on})))
}

async fn fav_artists_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    Ok(Json(json!({"ok": true, "artists": app.st.fav_artists(uid)})))
}

async fn fav_album_set(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Json(b): Json<Value>,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    let artist = s(&b, "artist");
    let album = s(&b, "album");
    if album.trim().is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "album 必填"));
    }
    let on = b.get("on").and_then(|v| v.as_bool()).unwrap_or(true);
    app.st.fav_album_set(uid, &artist, &album, on);
    Ok(Json(json!({"ok": true, "on": on})))
}

async fn fav_albums_list(
    State(app): State<Arc<App>>,
    h: HeaderMap,
) -> Result<Json<Value>, ApiErr> {
    let uid = uid_of(&app, &h)?;
    Ok(Json(json!({"ok": true, "albums": app.st.fav_albums(uid)})))
}

/// 一首歌从文件里能读到的元数据（扫描时一次读完，避免重复 IO）
#[derive(Default, Clone)]
struct AudioMeta {
    title: String,
    artist: String,
    album: String,
    /// 时长（秒）；读不出来就是 0
    dur: f64,
    /// 内嵌歌词（LYRICS / UNSYNCEDLYRICS / USLT）
    lyric: Option<String>,
    /// 风格（ID3 TCON / Vorbis GENRE），可能是 "Pop" 也可能是 "(17)" 这种旧编号
    genre: String,
    /// 年代（TYER / TDRC / DATE 的前四位）
    year: i32,
    /// 曲序、碟号（TRCK / TPOS，可能写成 "3/12"，取前面的 3）
    track: i32,
    disc: i32,
    /// 语种（TLAN / LANGUAGE）：绝大多数 mp3 不写，读到就用，读不到留空
    lang: String,
    /// 音频流参数，从文件头/帧头读，标签里没有
    sr: u32,   // 采样率 Hz
    bits: u32, // 位深
    kbps: u32, // 码率 kbps
}

fn audio_meta(path: &std::path::Path, ext: &str) -> AudioMeta {
    match ext {
        "flac" => flac_meta(path),
        "mp3" => mp3_meta(path),
        _ => AudioMeta::default(),
    }
}

/// 读 flac 的元数据块：STREAMINFO 算时长，VORBIS_COMMENT 取标签和内嵌歌词。
/// 只扫元数据区（最多读 4MB），不整文件读，扫 800 首也很快。
fn flac_meta(path: &std::path::Path) -> AudioMeta {
    use std::io::Read;
    let mut out = AudioMeta::default();
    let mut f = match std::fs::File::open(path) {
        Ok(x) => x,
        Err(_) => return out,
    };
    let mut head = [0u8; 4];
    if f.read_exact(&mut head).is_err() || &head != b"fLaC" {
        return out;
    }
    let mut buf = Vec::new();
    if f.take(4 * 1024 * 1024).read_to_end(&mut buf).is_err() {
        return out;
    }
    let mut i = 0usize;
    while i + 4 <= buf.len() {
        let h = buf[i];
        let last = h & 0x80 != 0;
        let typ = h & 0x7f;
        let len = ((buf[i + 1] as usize) << 16) | ((buf[i + 2] as usize) << 8) | buf[i + 3] as usize;
        let start = i + 4;
        if start >= buf.len() {
            break;
        }
        if typ == 0 && len >= 18 {
            // STREAMINFO：前 10 字节是块/帧大小，之后 8 字节打包了
            // 采样率(20) 声道(3) 位深(5) 总采样数(36)
            let b = &buf[start..(start + len).min(buf.len())];
            if b.len() >= 18 {
                let v = u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
                let rate = (v >> 44) & 0xF_FFFF;
                let chans = ((v >> 41) & 0x7) as u32 + 1;
                let bps = ((v >> 36) & 0x1F) as u32 + 1;
                let total = v & 0xF_FFFF_FFFF;
                if rate > 0 && total > 0 {
                    out.dur = total as f64 / rate as f64;
                }
                out.sr = rate as u32;
                out.bits = bps;
                let _ = chans;
            }
        }
        if typ == 4 {
            // 注释块可能超长（内嵌歌词/长评），按已读到的部分解析
            let end = (start + len).min(buf.len());
            let b = &buf[start..end];
            if b.len() < 8 {
                break;
            }
            let vl = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            let mut p = 4 + vl;
            if p + 4 > b.len() {
                break;
            }
            let cnt = u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
            p += 4;
            let mut artists: Vec<String> = Vec::new();
            let mut artist_album = String::new();
            for _ in 0..cnt {
                if p + 4 > b.len() {
                    break;
                }
                let l = u32::from_le_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
                p += 4;
                if p + l > b.len() {
                    break;
                }
                let kv = String::from_utf8_lossy(&b[p..p + l]).to_string();
                p += l;
                if let Some((k, v)) = kv.split_once('=') {
                    let val = v.trim().to_string();
                    if val.is_empty() {
                        continue;
                    }
                    match k.trim().to_ascii_uppercase().as_str() {
                        "TITLE" => out.title = val,
                        "ARTIST" => {
                            if !artists.iter().any(|a| a == &val) {
                                artists.push(val);
                            }
                        }
                        "ALBUMARTIST" | "ALBUM ARTIST" => {
                            if artist_album.is_empty() {
                                artist_album = val;
                            }
                        }
                        "ALBUM" => out.album = val,
                        "GENRE" => out.genre = val,
                        "DATE" | "YEAR" => {
                            if out.year == 0 {
                                out.year = year_of(&val);
                            }
                        }
                        "TRACKNUMBER" | "TRACK" => {
                            if out.track == 0 {
                                out.track = lead_int(&val);
                            }
                        }
                        "DISCNUMBER" | "DISC" => {
                            if out.disc == 0 {
                                out.disc = lead_int(&val);
                            }
                        }
                        "LANGUAGE" => {
                            if out.lang.is_empty() {
                                out.lang = val;
                            }
                        }
                        "LYRICS" | "UNSYNCEDLYRICS" | "UNSYNCED LYRICS" => {
                            if out.lyric.as_deref().unwrap_or("").trim().is_empty() {
                                out.lyric = Some(val);
                            }
                        }
                        _ => {}
                    }
                }
            }
            out.artist = if artists.is_empty() { artist_album } else { artists.join(" / ") };
            break;
        }
        if last {
            break;
        }
        i = start + len;
    }
    // flac 没有码率字段（可变码率），用「文件大小 / 时长」算平均码率，和播放器显示的口径一致
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if out.dur > 0.5 && size > 0 {
        out.kbps = ((size as f64 * 8.0) / out.dur / 1000.0).round() as u32;
    }
    if out.bits == 0 {
        out.bits = 16;
    }
    out
}

/// "2005" / "2005-01-18" / "2005/1/18" → 2005；解析不出来就是 0
fn year_of(s: &str) -> i32 {
    let d: String = s.chars().take(4).filter(|c| c.is_ascii_digit()).collect();
    d.parse::<i32>().unwrap_or(0)
}

/// "3/12" / "03" / "3" → 3；解析不出来就是 0
fn lead_int(s: &str) -> i32 {
    let d: String = s
        .trim()
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    d.parse::<i32>().unwrap_or(0)
}

/// 标签清理：很多人把「国语 / 粤语 / 英语」填在 genre 里，把「录音室版」当风格，
/// 还夹着 0 / kuwo 这种抓轨工具留下的垃圾值。这里做一次搬家与去噪，**不动源文件**：
/// 语种词挪到 lang，噪声值丢弃，「R / B」归一成 R&B，剩下的才是真风格。
fn tidy_genre_lang(meta: &mut AudioMeta) {
    const LANGS: &[&str] = &[
        "国语", "普通话", "华语", "粤语", "广东话", "闽南语", "台语", "客家话", "英语", "英文",
        "日语", "日文", "韩语", "朝鲜语", "德语", "法语", "俄语", "西班牙语", "其他",
    ];
    const NOISE: &[&str] = &[
        "录音室版", "现场版", "原版", "0", "kuwo", "kugou", "netease", "qqmusic", "unknown", "未知",
    ];
    let raw = meta.genre.trim().to_string();
    if raw.is_empty() {
        return;
    }
    // 先做整串替换，否则 "R / B" 会被下面的斜杠切碎
    let fixed = raw.replace("R / B", "R&B").replace("r / b", "R&B");
    let mut langs: Vec<String> = Vec::new();
    let mut genres: Vec<String> = Vec::new();
    for p in fixed.split(|c| c == '/' || c == ';' || c == ',' || c == '、') {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        if LANGS.contains(&p) {
            if !langs.iter().any(|x| x == p) {
                langs.push(p.to_string());
            }
            continue;
        }
        if NOISE.iter().any(|n| n.eq_ignore_ascii_case(p)) {
            continue;
        }
        let name = if p.eq_ignore_ascii_case("r&b") || p.eq_ignore_ascii_case("rnb") {
            "R&B".to_string()
        } else if p.eq_ignore_ascii_case("纯音乐") || p.eq_ignore_ascii_case("instrumental") {
            "纯音乐".to_string()
        } else {
            p.to_string()
        };
        if !genres.iter().any(|x| x == &name) {
            genres.push(name);
        }
    }
    meta.genre = genres.join("/");
    if meta.lang.trim().is_empty() && !langs.is_empty() {
        meta.lang = langs.join("/");
    }
}

/// ID3 的 TCON 有两种写法：文字（"Pop"、"流行"）或者老编号（"(17)"、"17"）。
/// 编号按 ID3v1 标准表换成名字，已经是文字的保持原样。
fn norm_genre(s: &str) -> String {
    const GENRES: &str = "Blues,Classic Rock,Country,Dance,Disco,Funk,Grunge,Hip-Hop,Jazz,Metal,\
New Age,Oldies,Other,Pop,R&B,Rap,Reggae,Rock,Techno,Industrial,Alternative,Ska,Death Metal,\
Black Metal,Folk,Rock & Roll,Gospel,Noise,Alternative Rock,Bass,Soul,Punk,Space,Meditative,\
Instrumental Pop,Instrumental Rock,Ethnic,Gothic,Psychedelic,Relaxation,Trip-Hop,Vocal,\
Jazz+Funk,Fusion,Trance,Classical,Instrumental,Acid,House,Game,Soundtrack,Techno-Industrial,\
Electronic,Pop-Folk,Eurodance,Dream,Southern Rock,Comedy,Cult,Gangsta,Top 40,Christian Rap,\
Pop/Funk,Jungle,Native American,Cabaret,New Wave,Psychedelic Rock,Symphonic Rock,Slow Rock,\
Big Band,Chorus,Easy Listening,Acoustic,Humour,Speech,Chanson,Opera,Chamber Music,Sonata,\
Symphony,Booty Bass,Primus,Porn Groove,Satire,Slow Jam,Club,Tango,Samba,Folklore,Ballad,\
Power Ballad,Rhythmic Soul,Freestyle,Duet,Punk Rock,Drum Solo,A Cappella,Euro-House,\
Dance Hall,Goa,Drum & Bass,Hardcore,Terror,Indie,BritPop,Negerpunk,Polsk Punk,Beat,\
Christian Gangsta Rap,Heavy Metal,Black Metal,Contemporary Christian,Christian Rock,\
Merengue,Salsa,Thrash Metal,Anime,JPOP,Synthpop";
    let raw = s.trim();
    if raw.is_empty() {
        return String::new();
    }
    let t = raw.trim_matches(|c| c == '(' || c == ')').trim();
    if !t.is_empty() && t.chars().all(|c| c.is_ascii_digit()) {
        if let Ok(i) = t.parse::<usize>() {
            if let Some(n) = GENRES.split(',').nth(i) {
                return n.trim().to_string();
            }
        }
    }
    raw.to_string()
}

/// mp3：ID3v2 里取 TIT2/TPE1/TALB/USLT，时长按首帧码率做 CBR 估算
fn mp3_meta(path: &std::path::Path) -> AudioMeta {
    use std::io::Read;
    let mut out = AudioMeta::default();
    let file_size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let f = match std::fs::File::open(path) {
        Ok(x) => x,
        Err(_) => return out,
    };
    let mut buf = Vec::new();
    if f.take(1024 * 1024).read_to_end(&mut buf).is_err() {
        return out;
    }
    let mut audio_at = 0usize;
    if buf.len() > 10 && &buf[0..3] == b"ID3" {
        let sz = ((buf[6] as usize & 0x7f) << 21)
            | ((buf[7] as usize & 0x7f) << 14)
            | ((buf[8] as usize & 0x7f) << 7)
            | (buf[9] as usize & 0x7f);
        let end = (10 + sz).min(buf.len());
        let mut p = 10usize;
        while p + 10 <= end {
            let id = &buf[p..p + 4];
            if id[0] == 0 {
                break;
            }
            let fsz = u32::from_be_bytes([buf[p + 4], buf[p + 5], buf[p + 6], buf[p + 7]]) as usize;
            let dstart = p + 10;
            if dstart + fsz > end || fsz == 0 {
                break;
            }
            let d = &buf[dstart..dstart + fsz];
            let text = |d: &[u8]| -> String {
                if d.is_empty() {
                    return String::new();
                }
                let enc = d[0];
                let body = &d[1..];
                let s = match enc {
                    0 | 3 => String::from_utf8_lossy(body).to_string(),
                    1 | 2 => {
                        // ID3v2 的 UTF-16 帧自带 BOM：FF FE = 小端、FE FF = 大端。
                        // 以前一律按大端解，中文 mp3（绝大多数写小端 FF FE）就整段错位，
                        // 解出「￾嘀椀爀最椀渀愀氀渀攀猀猀」这种乱码，歌手/专辑页满屏方块。
                        let (le, b) = if body.len() >= 2 && body[0] == 0xFF && body[1] == 0xFE {
                            (true, &body[2..])
                        } else if body.len() >= 2 && body[0] == 0xFE && body[1] == 0xFF {
                            (false, &body[2..])
                        } else if enc == 1 {
                            (true, body)   // 没写 BOM 的 0x01：按惯例当小端
                        } else {
                            (false, body)  // 0x02 就是无 BOM 的大端
                        };
                        let units: Vec<u16> = b
                            .chunks_exact(2)
                            .map(|c| {
                                if le {
                                    u16::from_le_bytes([c[0], c[1]])
                                } else {
                                    u16::from_be_bytes([c[0], c[1]])
                                }
                            })
                            .collect();
                        String::from_utf16_lossy(&units)
                    }
                    _ => String::new(),
                };
                // 顺手清掉解码残留的 BOM / 非法替换符，别让它们进歌名
                s.trim_matches('\0')
                    .trim_matches('\u{feff}')
                    .trim_matches('\u{fffe}')
                    .replace('\u{fffd}', "")
                    .trim()
                    .to_string()
            };
            match id {
                b"TIT2" => out.title = text(d),
                b"TPE1" => out.artist = text(d),
                b"TALB" => out.album = text(d),
                b"TCON" => out.genre = norm_genre(&text(d)),
                b"TYER" | b"TDRC" => {
                    if out.year == 0 {
                        out.year = year_of(&text(d));
                    }
                }
                b"TRCK" => out.track = lead_int(&text(d)),
                b"TPOS" => out.disc = lead_int(&text(d)),
                b"TLAN" => out.lang = text(d),
                b"USLT" => {
                    // enc(1) lang(3) 描述串(到 \0) 正文
                    if d.len() > 4 {
                        let enc = d[0];
                        let body = &d[4..];
                        let cut = if enc == 1 || enc == 2 {
                            body.chunks(2)
                                .position(|c| c[0] == 0 && *c.get(1).unwrap_or(&0) == 0)
                                .map(|i| (i + 1) * 2)
                                .unwrap_or(0)
                        } else {
                            body.iter().position(|c| *c == 0).map(|i| i + 1).unwrap_or(0)
                        };
                        let body = &body[cut.min(body.len())..];
                        let s = text(&[&[enc][..], body].concat());
                        if !s.is_empty() {
                            out.lyric = Some(s);
                        }
                    }
                }
                _ => {}
            }
            p = dstart + fsz;
        }
        audio_at = 10 + sz;
    }
    // 找第一个帧同步头，按码率表估时长（MP3 都是固定码率，够用）
    let tail = &buf[audio_at.min(buf.len())..];
    let idx = (0..tail.len().saturating_sub(4)).find(|&i| {
        tail[i] == 0xFF && (tail[i + 1] & 0xE0) == 0xE0 && (tail[i + 1] & 0x18) != 0x08
    });
    if let Some(i) = idx {
        let b1 = tail[i + 1];
        let b2 = tail[i + 2];
        let ver = (b1 >> 3) & 0x03; // 3=MPEG1 2=MPEG2 0=MPEG2.5
        let layer = (b1 >> 1) & 0x03;
        let br_idx = (b2 >> 4) & 0x0F;
        let sr_idx = (b2 >> 2) & 0x03;
        let sr = match (ver, sr_idx) {
            (3, 0) => 44100,
            (3, 1) => 48000,
            (3, 2) => 32000,
            (2, 0) => 22050,
            (2, 1) => 24000,
            (2, 2) => 16000,
            (0, 0) => 11025,
            (0, 1) => 12000,
            (0, 2) => 8000,
            _ => 0,
        };
        let kbps = if ver == 3 {
            match (layer, br_idx) {
                (1, 1..=14) => [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br_idx as usize - 1],
                (3, 1..=14) => [32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320][br_idx as usize - 1],
                _ => 0,
            }
        } else {
            0
        };
        let _ = sr;
        if kbps > 0 && file_size > 0 {
            let audio_bytes = file_size.saturating_sub(audio_at as u64);
            out.dur = (audio_bytes as f64 * 8.0) / (kbps as f64 * 1000.0);
        }
        // 帧头就是文件的真实参数：采样率、码率；mp3 解码统一是 16bit
        out.sr = sr;
        out.kbps = kbps;
        out.bits = 16;
    }
    out
}

fn walk_audio(
    root: &std::path::Path,
    dir: &std::path::Path,
    out: &mut Vec<Value>,
    depth: usize,
    visited: &mut std::collections::HashSet<std::path::PathBuf>,
) {
    // 深度上限 + 已访问目录集合：符号链接指回上层目录时不会无限递归
    if depth > 12 {
        return;
    }
    let canon = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canon) {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(_) => return,
    };
    for e in rd.flatten() {
        let p = e.path();
        // 用 file_type()（等价 lstat），符号链接一律跳过：
        // 曲库里的链接可能指到库外，扫进来会越权读到别处的文件
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            walk_audio(root, &p, out, depth + 1, visited);
            continue;
        }
        let ext = p
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if !AUDIO_EXTS.contains(&ext.as_str()) {
            continue;
        }
        let rel = match p.strip_prefix(root) {
            Ok(r) => r,
            Err(_) => continue,
        };
        let rel_s = rel.to_string_lossy().replace('\\', "/");
        let url = format!("/music/{}", rel_s);
        let stem = rel
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let (title, artist) = match stem.split_once(" - ") {
            Some((a, b)) => (a.trim().to_string(), b.trim().to_string()),
            None => (stem.trim().to_string(), String::new()),
        };
        let parent = rel.parent().filter(|x| !x.as_os_str().is_empty());
        let folder = parent
            .map(|x| x.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let album = parent
            .and_then(|x| x.file_name())
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_string();
        let size = e.metadata().map(|m| m.len() as i64).unwrap_or(0);
        let mut title = title;
        let mut artist = artist;
        let mut album = album;
        let meta = {
            let mut m = audio_meta(&p, &ext);
            tidy_genre_lang(&mut m);
            m
        };
        // 歌名优先用文件名（用户自己整理过的），文件名没意义（纯数字/空）时才用标签
        let name_useless = title.trim().is_empty()
            || title.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-' || c == '_');
        if !meta.title.is_empty() && name_useless {
            title = meta.title.clone();
        }
        if !meta.artist.is_empty() {
            artist = meta.artist.clone();
        }
        if !meta.album.is_empty() {
            album = meta.album.clone();
        }
        out.push(json!({
            "id": song_id_of(&url),
            "title": title,
            "artist": artist,
            "album": album,
            "ext": ext,
            "size": size,
            "folder": folder,
            "url": url,
            "dur": (meta.dur * 100.0).round() / 100.0,
            "genre": meta.genre,
            "year": meta.year,
            "track": meta.track,
            "disc": meta.disc,
            "lang": meta.lang,
            "sr": meta.sr,
            "bits": meta.bits,
            "kbps": meta.kbps
        }));
    }
}

/// 递归扫描音乐根目录，产出与 /api/library/sync 同格式的歌曲列表
fn scan_dir(root: &str) -> Vec<Value> {
    let root_p = std::path::Path::new(root);
    let mut out = Vec::new();
    if root_p.is_dir() {
        walk_audio(root_p, root_p, &mut out, 0, &mut std::collections::HashSet::new());
    }
    out.sort_by(|a, b| {
        a["url"]
            .as_str()
            .unwrap_or("")
            .cmp(b["url"].as_str().unwrap_or(""))
    });
    out
}

async fn library_scan(
    State(app): State<Arc<App>>,
    h: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> Result<Json<Value>, ApiErr> {
    uid_of(&app, &h)?;
    let force = q.get("force").map(|v| v == "1" || v == "true").unwrap_or(false);
    let root = app
        .media
        .root()
        .ok_or_else(|| err(StatusCode::BAD_REQUEST, "当前不是本地目录模式，无法扫描"))?;
    let list = tokio::task::spawn_blocking(move || scan_dir(&root))
        .await
        .unwrap_or_default();
    let scanned = list.len();
    let before = app.st.songs_count();
    let n = app.st.songs_sync(&list);
    // 全量扫描就是真相：库里多出来的（NAS 上已删的歌）要一起清掉。
    // 安全阀：扫到 0 首、或比原库少了两成以上，按「挂载掉线/扫一半」处理，只增不删；
    // 确实删了大批歌的情况用 ?force=1 明确要求对账。
    let keep: Vec<String> = list
        .iter()
        .filter_map(|s| s.get("id").and_then(|v| v.as_str()).map(|v| v.to_string()))
        .collect();
    let suspicious = scanned == 0 || (before > 0 && (scanned as i64) * 10 < before * 8);
    let removed = if keep.is_empty() || (suspicious && !force) {
        tracing::warn!(
            "曲库重扫结果异常：scanned={} 原库={} force={}，跳过删除",
            scanned,
            before,
            force
        );
        None
    } else {
        Some(app.st.songs_prune(&keep))
    };
    // 对账：曲库重扫后孤儿数不应增长；涨了说明 id 规则被改坏了，日志里能第一时间看见
    let orphans = app.st.orphan_count();
    tracing::info!(
        "曲库重扫完成：scanned={} saved={} removed={} 孤儿 song_id={}",
        scanned,
        n,
        removed.map(|v| v as i64).unwrap_or(-1),
        orphans
    );
    Ok(Json(json!({
        "ok": true,
        "scanned": scanned,
        "saved": n,
        "removed": removed,
        "orphans": orphans
    })))
}

/* ---------------- 网页播放器 ---------------- */

async fn index_page() -> Response {
    // 优先读挂载目录里的 index.html，改界面不用重建镜像；没有就用内置版本
    let dir = std::env::var("FNM_WEB").unwrap_or_else(|_| "/web".to_string());
    let body = std::fs::read_to_string(std::path::Path::new(&dir).join("index.html"))
        .unwrap_or_else(|_| include_str!("../web/index.html").to_string());
    (
        [
            (
                axum::http::header::CONTENT_TYPE,
                "text/html; charset=utf-8",
            ),
            (
                axum::http::header::CACHE_CONTROL,
                "no-cache, must-revalidate",
            ),
        ],
        body,
    )
        .into_response()
}

/* ---------------- 静态小文件 ---------------- */

/// 图标 / manifest / sw.js：优先读 FNM_WEB 目录里的同名文件（放上去就生效），
/// 没有就用编译进二进制的内置版本，保证「添加到主屏幕」和离线缓存有东西可用。
async fn static_file(uri: axum::http::Uri) -> Response {
    let name = uri.path().trim_start_matches('/');
    let (body, ctype): (Vec<u8>, &str) = match name {
        "favicon.ico" | "favicon.svg" => {
            let dir = std::env::var("FNM_WEB").unwrap_or_else(|_| "/web".to_string());
            let p = std::path::Path::new(&dir).join(name);
            match std::fs::read(&p) {
                Ok(b) => (b, if name.ends_with(".svg") { "image/svg+xml" } else { "image/x-icon" }),
                Err(_) => {
                    if name.ends_with(".svg") {
                        (include_str!("../web/favicon.svg").as_bytes().to_vec(), "image/svg+xml")
                    } else {
                        // 真 ICO 容器（32×32 PNG 载荷），别拿 PNG 冒充 .ico，老浏览器会不认
                        (include_bytes!("../web/favicon.ico").to_vec(), "image/x-icon")
                    }
                }
            }
        }
        "manifest.webmanifest" | "manifest.json" => {
            let dir = std::env::var("FNM_WEB").unwrap_or_else(|_| "/web".to_string());
            let p = std::path::Path::new(&dir).join(name);
            match std::fs::read(&p) {
                Ok(b) => (b, "application/manifest+json"),
                Err(_) => (
                    include_str!("../web/manifest.webmanifest").as_bytes().to_vec(),
                    "application/manifest+json",
                ),
            }
        }
        "sw.js" => {
            let dir = std::env::var("FNM_WEB").unwrap_or_else(|_| "/web".to_string());
            let p = std::path::Path::new(&dir).join(name);
            match std::fs::read(&p) {
                Ok(b) => (b, "application/javascript; charset=utf-8"),
                Err(_) => (
                    include_str!("../web/sw.js").as_bytes().to_vec(),
                    "application/javascript; charset=utf-8",
                ),
            }
        }
        "icon-192.png" | "icon-512.png" => {
            let dir = std::env::var("FNM_WEB").unwrap_or_else(|_| "/web".to_string());
            let p = std::path::Path::new(&dir).join(name);
            match std::fs::read(&p) {
                Ok(b) => (b, "image/png"),
                Err(_) => {
                    if name == "icon-192.png" {
                        (include_bytes!("../web/icon-192.png").to_vec(), "image/png")
                    } else {
                        (include_bytes!("../web/icon-512.png").to_vec(), "image/png")
                    }
                }
            }
        }
        _ => return ApiErr(StatusCode::NOT_FOUND, "not found".into()).into_response(),
    };
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", ctype)
        .header("cache-control", "public, max-age=86400")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::main]
async fn main() {
    // 默认 info，排查时用 RUST_LOG=debug 打开细节日志
    tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string()))
        .init();

    let port: u16 = std::env::var("FNM_PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(8787);
    let db = std::env::var("FNM_DB").unwrap_or_else(|_| "fnmusic-server.db".into());
    // 音源：默认本地目录模式（容器里 /music）。只有显式配置 FNM_MEDIA 为空时才会走 WebDAV，
    // 此时 FNM_DAV 必须自己填（开源版不预置任何私有地址）。
    let dav_base = std::env::var("FNM_DAV").unwrap_or_default();
    let dav_user = std::env::var("FNM_DAV_USER").unwrap_or_else(|_| "demo".into());
    let dav_pass = std::env::var("FNM_DAV_PASS").unwrap_or_default();
    // 本地模式：指向挂进容器的音乐目录（容器里就是 /music），留空则回退 WebDAV 代理。
    // 没显式配置时，只要 /music 存在就当本地模式（容器默认行为）。
    let media_root = std::env::var("FNM_MEDIA")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .or_else(|| {
            let d = std::path::Path::new("/music");
            if d.is_dir() {
                Some("/music".to_string())
            } else {
                None
            }
        });
    let open_register = std::env::var("FNM_OPEN_REGISTER").map(|v| v == "1").unwrap_or(false);

    let st = Store::open(&db).expect("打开数据库失败");
    // 一次性把在线音源的老 id（kw_MUSIC_* / tx_*）改名成 online:<源>:<id>，与本地 md5 id 分开
    let moved = st.migrate_online_ids(&db);
    if moved > 0 {
        tracing::info!("在线音源 id 迁移完成：{} 行改为 online:<源>:<id>（已备份 {}.bak-onlineid）", moved, db);
    }
    tracing::info!("播放统计对账：孤儿 song_id {} 个（扫描曲库后不应变多）", st.orphan_count());
    let media = Media::new(media_root.as_deref(), &dav_base, &dav_user, &dav_pass);
    tracing::info!(
        "音源模式：{}",
        if media.is_local() {
            format!("本地目录 {}", media_root.clone().unwrap_or_default())
        } else if dav_base.is_empty() {
            "本地目录（未配置，/music 不存在）".to_string()
        } else {
            format!("WebDAV {}", dav_base)
        }
    );
    // 缩略图缓存目录：跟 db 同目录，容器里就是 /data/cover-cache，重建容器也还在
    let cover_dir = std::path::Path::new(&db)
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("cover-cache");
    let _ = std::fs::create_dir_all(&cover_dir);
    let app = Arc::new(App {
        st,
        media,
        open_register,
        cover_dir,
        // 只有本地目录模式才有源文件可转；WebDAV 模式整体降级为直出
        transcode: Some(transcode::Transcode::new(&db)),
        prewarm: prewarm::Prewarm::new(),
        fetcher: meta::Fetcher::new(),
        img_gate: Arc::new(tokio::sync::Semaphore::new(4)),
        tx: tokio::sync::broadcast::channel(64).0,
    });

    // 空库 + 本地目录模式：启动时自动扫一遍，NAS 上不用客户端推送也能自建索引
    if app.media.is_local() && app.st.songs_count() == 0 {
        let app2 = app.clone();
        tokio::spawn(async move {
            let root = match app2.media.root() {
                Some(r) => r,
                None => return,
            };
            let list = tokio::task::spawn_blocking(move || scan_dir(&root))
                .await
                .unwrap_or_default();
            let n = list.len();
            let saved = app2.st.songs_sync(&list);
            tracing::info!("启动扫描完成：发现 {} 首，写入 {} 条", n, saved);
        });
    }

    let router = Router::new()
        .route("/", get(index_page))
        .route("/api/health", get(health))
        .route("/api/register", post(register))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/snapshot", get(snapshot))
        .route("/api/library/sync", post(library_sync))
        .route("/api/library/scan", post(library_scan))
        .route("/api/songs", get(songs_list))
        .route("/api/artists", get(artists_list))
        .route("/api/artist", get(artist_detail))
        .route("/api/albums", get(albums_list))
        .route("/api/album", get(album_detail))
        .route("/api/genres", get(genres_list))
        .route("/api/genre", get(genre_detail))
        .route("/api/img/artist", get(img_artist))
        .route("/api/img/album", get(img_album))
        .route("/api/meta/warm", post(meta_warm))
        .route("/api/fav/artist", post(fav_artist_set))
        .route("/api/fav/artists", get(fav_artists_list))
        .route("/api/fav/album", post(fav_album_set))
        .route("/api/fav/albums", get(fav_albums_list))
        .route("/api/progress", get(progress_get).put(progress_put))
        .route("/api/history/clear", post(history_clear))
        .route("/api/prefs", get(prefs_get).put(prefs_put))
        .route("/api/fav", post(fav_set))
        .route("/api/favs", get(favs_list))
        .route("/api/counts", post(counts_put))
        .route("/api/counts/reset", post(counts_reset))
        .route("/api/recent", get(recent_played))
        .route("/api/stats/reset", post(stats_reset))
        .route("/api/stats", get(stats))
        .route("/api/stats/daily", get(stats_daily))
        .route("/api/stats/summary", get(stats_summary))
        .route("/api/stats/today", get(stats_today))
        .route("/api/stats/blob", get(stats_blob_get).put(stats_blob_put))
        .route("/api/session", get(session_get).put(session_put))
        .route("/api/now", get(api_now))
        .route("/api/session/stream", get(session_stream))
        .route("/api/session/claim", post(session_claim))
        .route("/api/session/ack", post(session_ack))
        .route("/api/session/beat", post(session_beat))
        .route("/api/session/release", post(session_release))
        .route("/api/session/legacy-stats", get(session_legacy_stats))
        .route("/api/playlist", post(playlist_create))
        .route("/api/playlists", get(playlists_list))
        .route("/api/playlist/:id", patch(playlist_rename).delete(playlist_delete))
        .route("/api/playlist/:id/add", post(playlist_add))
        .route("/api/playlist/:id/remove", post(playlist_remove_song))
        .route("/api/playlist/:id/set", post(playlist_set))
        .route("/api/stream/:id", get(stream))
        .route("/api/transcode/prewarm", post(transcode_prewarm_start).get(transcode_prewarm_status))
        .route("/api/transcode/prewarm/stop", post(transcode_prewarm_stop))
        .route("/api/cover/:id", get(cover))
        .route("/api/lyric/:id", get(lyric))
        // 静态小文件：图标 / manifest / service worker（换文件不用改代码，放 FNM_WEB 目录即可）
        .route("/favicon.ico", get(static_file))
        .route("/favicon.svg", get(static_file))
        .route("/manifest.webmanifest", get(static_file))
        .route("/manifest.json", get(static_file))
        .route("/sw.js", get(static_file))
        .route("/icon-192.png", get(static_file))
        .route("/icon-512.png", get(static_file))
        .layer(CompressionLayer::new())
        .layer(cors_layer())
        .with_state(app);

/// CORS：网页端与接口同源，正常访问用不到跨域。
/// 需要限制时设置 FNM_ALLOW_ORIGINS=https://a.com,https://b.com 即只放行这些来源；
/// 不设置则维持放开（兼容把「接口地址」填成别的域名的老客户端）。
fn cors_layer() -> tower_http::cors::CorsLayer {
    use tower_http::cors::{Any, CorsLayer};
    let list: Vec<String> = std::env::var("FNM_ALLOW_ORIGINS")
        .unwrap_or_default()
        .split(',')
        .map(|x| x.trim().to_string())
        .filter(|x| !x.is_empty())
        .collect();
    if list.is_empty() {
        return CorsLayer::permissive();
    }
    let origins: Vec<axum::http::HeaderValue> = list
        .iter()
        .filter_map(|o| o.parse::<axum::http::HeaderValue>().ok())
        .collect();
    tracing::info!("CORS 已限制为 {} 个来源", origins.len());
    CorsLayer::new()
        .allow_origin(origins)
        .allow_methods(Any)
        .allow_headers(Any)
}

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));
    let listener = tokio::net::TcpListener::bind(addr).await.expect("端口占用");
    tracing::info!("FnMusic 服务端已启动：http://{}", addr);
    axum::serve(listener, router).await.unwrap();
}
