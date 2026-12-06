/* =========================================================================
 * 桌面歌词：独立透明置顶小窗（label = "dlyric"）
 * 设计要点：
 *  - 音频与歌词解析仍在主窗口，这里只负责"显示"，不碰播放链路
 *  - 主窗口通过 dlyric_push 命令把（歌词行/进度）转发过来
 *  - 位置、尺寸、字号、颜色、置顶、锁定全部落在 cfg.ui.dlyric
 * ========================================================================= */

use serde_json::{json, Value};
use std::sync::atomic::AtomicBool;
use tauri::{AppHandle, Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

const LABEL: &str = "dlyric";

/* ---------- 最近一次推送的快照 ----------
 * 原来只靠 Tauri 事件（emit_to）把歌词推给小窗，实测在第二窗口上事件监听并不可靠：
 * 小窗自己的按钮能点（命令通道正常），但 dlyric-song 事件永远收不到，界面就死在
 * "桌面歌词已就绪，播放一首歌试试"。
 * 所以改成：推送时除了发事件，还把最新快照存到内存；小窗每 200ms 拉一次快照自己渲染。
 * 双通道并行，哪个通用哪个。 */
static SNAP: std::sync::Mutex<Option<Value>> = std::sync::Mutex::new(None);

fn snap_set(key: &str, payload: Value) {
    let mut g = match SNAP.lock() {
        Ok(v) => v,
        Err(e) => e.into_inner(),
    };
    let mut base = g.clone().unwrap_or_else(|| json!({}));
    if let Some(o) = base.as_object_mut() {
        o.insert(key.to_string(), payload);
        o.insert("stamp".to_string(), json!(std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)));
    }
    *g = Some(base);
}

fn snap_get() -> Value {
    let g = match SNAP.lock() {
        Ok(v) => v,
        Err(e) => e.into_inner(),
    };
    g.clone().unwrap_or_else(|| json!({}))
}


/* ---------- 配置读写 ---------- */

/// 桌面歌词配置（带默认值）
pub fn cfg_of() -> Value {
    let ui = crate::cfg::read().ui;
    let mut d = ui.get("dlyric").cloned().unwrap_or_else(|| json!({}));
    if !d.is_object() {
        d = json!({});
    }
    let def = json!({
        "on": false,
        "top": true,
        "lock": false,
        "fontSize": 34,
        "color": "#ffffff",
        "highlight": "#ffffff",
        "karaoke": true,
        "alpha": 1.0,
        "bgAlpha": 0.34
    });
    if let (Some(dst), Some(src)) = (d.as_object_mut(), def.as_object()) {
        for (k, v) in src {
            if !dst.contains_key(k) {
                dst.insert(k.clone(), v.clone());
            }
        }
    }
    d
}

/// 合并写回 cfg.ui.dlyric
pub fn save(patch: &Value) -> Result<(), String> {
    let mut c = crate::cfg::read();
    if !c.ui.is_object() {
        c.ui = json!({});
    }
    let mut d = c.ui.get("dlyric").cloned().unwrap_or_else(|| json!({}));
    if !d.is_object() {
        d = json!({});
    }
    if let (Some(dst), Some(src)) = (d.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    if let Some(ui) = c.ui.as_object_mut() {
        ui.insert("dlyric".into(), d);
        // 外观改动时间戳：账号云同步按「最后写入者优先」合并。
        // 但只有真的改了「样式」才动 uiAt —— 拖窗口位置、开关一次歌词窗都会走这里，
        // 那些不是外观偏好；以前它们也刷新时间戳，等于让本机永远比云端新，
        // 云端那份样式就再也拉不下来了（用户看到的就是「重开又复原成默认」）。
        let style_keys = ["fontSize", "highlight", "bgAlpha", "karaoke", "alpha", "color"];
        let is_style = style_keys
            .iter()
            .any(|k| patch.get(*k).map(|v| !v.is_null()).unwrap_or(false));
        if is_style {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            ui.insert("uiAt".into(), serde_json::json!(now));
        }
    }
    crate::cfg::write(&c)
}

fn flag(k: &str, def: bool) -> bool {
    cfg_of().get(k).and_then(|v| v.as_bool()).unwrap_or(def)
}

/* ---------- 窗口生命周期 ---------- */

/// 「开着」= 窗口存在且可见。
/// 注意：窗口本身在启动时就建好并隐藏着，运行期只做 show/hide。
/// 之前是点一下才建窗口，而命令跑在主线程上，build() 又要等事件循环，
/// 结果就是点了没反应、右键直接卡死整只 app。
pub fn is_open(app: &AppHandle) -> bool {
    app.get_webview_window(LABEL)
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

/// 启动时调用：把歌词窗口先建好但隐藏，之后开关只是 show/hide，秒开且不会卡
pub fn ensure(app: &AppHandle) {
    if app.get_webview_window(LABEL).is_some() {
        return;
    }
    if let Err(e) = build_window(app) {
        eprintln!("[dlyric] 预建歌词窗口失败：{}", e);
    }
}

/// 锁定 = 整窗鼠标穿透（WS_EX_TRANSPARENT）：歌词盖在网页/视频/编辑器上时，
/// 鼠标该怎么点就怎么点，不会被这块矩形吃掉。
/// 但右上角那枚解锁按钮还要能点，所以不写死穿透：后台每 40ms 看一次光标，
/// 光标落在右上角热区里就把穿透关掉（可点），离开再恢复穿透。
static LOCK_ON: AtomicBool = AtomicBool::new(false);
static MON_STARTED: AtomicBool = AtomicBool::new(false);
static DBG_TICKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static DBG_HOT: AtomicBool = AtomicBool::new(false);

/// 调试用：看门狗是否在跑、光标是否落在热区、窗口与光标坐标
#[tauri::command]
pub fn dlyric_dbg(app: AppHandle) -> Value {
    let mut rect = json!(null);
    if let Some(w) = app.get_webview_window(LABEL) {
        if let (Ok(p), Ok(s)) = (w.outer_position(), w.outer_size()) {
            rect = json!({ "x": p.x, "y": p.y, "w": s.width, "h": s.height, "scale": w.scale_factor().unwrap_or(1.0) });
        }
    }
    let c = cursor_pt();
    json!({
        "lock": LOCK_ON.load(std::sync::atomic::Ordering::SeqCst),
        "started": MON_STARTED.load(std::sync::atomic::Ordering::SeqCst),
        "ticks": DBG_TICKS.load(std::sync::atomic::Ordering::SeqCst),
        "hot": DBG_HOT.load(std::sync::atomic::Ordering::SeqCst),
        "rect": rect,
        "cursor": c.map(|(x, y)| json!({ "x": x, "y": y })).unwrap_or(json!(null))
    })
}

/// 右上角热区（逻辑像素）：含 24px 按钮 + 内外边距，给足容错
const HOT_W: f64 = 100.0;
const HOT_H: f64 = 46.0;

#[cfg(windows)]
mod curpos {
    #[repr(C)]
    pub struct POINT {
        pub x: i32,
        pub y: i32,
    }
    #[link(name = "user32")]
    unsafe extern "system" {
        pub fn GetCursorPos(p: *mut POINT) -> i32;
    }
}

#[cfg(windows)]
fn cursor_pt() -> Option<(i32, i32)> {
    let mut p = curpos::POINT { x: 0, y: 0 };
    let ok = unsafe { curpos::GetCursorPos(&mut p) };
    if ok != 0 {
        Some((p.x, p.y))
    } else {
        None
    }
}

#[cfg(not(windows))]
fn cursor_pt() -> Option<(i32, i32)> {
    None
}

fn in_hotspot(w: &tauri::WebviewWindow) -> bool {
    let pos = match w.outer_position() {
        Ok(p) => p,
        Err(_) => return false,
    };
    let size = match w.outer_size() {
        Ok(s) => s,
        Err(_) => return false,
    };
    let scale = w.scale_factor().unwrap_or(1.0);
    let hw = (HOT_W * scale).round() as i32;
    let hh = (HOT_H * scale).round() as i32;
    let (cx, cy) = match cursor_pt() {
        Some(v) => v,
        None => return false,
    };
    let right = pos.x + size.width as i32;
    let bottom = pos.y + size.height as i32;
    if cy < pos.y || cy > bottom {
        return false;
    }
    cx >= right - hw && cx <= right && cy <= pos.y + hh
}

/// 穿透看门狗：锁定时只有右上角可点，其余像素全部让给下层窗口
fn start_monitor(app: &AppHandle) {
    if MON_STARTED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        let mut last: Option<bool> = None;
        loop {
            let w = match app.get_webview_window(LABEL) {
                Some(w) => w,
                None => {
                    MON_STARTED.store(false, std::sync::atomic::Ordering::SeqCst);
                    break;
                }
            };
            let want_ignore = if LOCK_ON.load(std::sync::atomic::Ordering::SeqCst) {
                let hot = in_hotspot(&w);
                DBG_HOT.store(hot, std::sync::atomic::Ordering::SeqCst);
                DBG_TICKS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                !hot
            } else {
                false
            };
            if last != Some(want_ignore) {
                let _ = w.set_ignore_cursor_events(want_ignore);
                last = Some(want_ignore);
            }
            std::thread::sleep(std::time::Duration::from_millis(40));
        }
    });
}

fn apply_lock(app: &AppHandle, locked: bool) {
    LOCK_ON.store(locked, std::sync::atomic::Ordering::SeqCst);
    if let Some(w) = app.get_webview_window(LABEL) {
        // 锁上时先整体穿透，热区由看门狗接管；解锁直接恢复可交互
        let _ = w.set_ignore_cursor_events(locked);
    }
    start_monitor(app);
}

fn build_window(app: &AppHandle) -> Result<(), String> {
    let d = cfg_of();
    let w = d.get("w").and_then(|v| v.as_f64()).unwrap_or(980.0);
    let h = d.get("h").and_then(|v| v.as_f64()).unwrap_or(176.0);

    let mut b = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("dlyric.html".into()))
        .title("桌面歌词")
        .inner_size(w, h)
        .min_inner_size(420.0, 96.0)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(flag("top", true))
        .skip_taskbar(true)
        .resizable(true)
        .visible(false)
        // 必须与主窗口的 additionalBrowserArgs 完全一致：WebView2 环境全局只建一次，
        // 第二窗口参数不同会直接 HRESULT 0x8007139F（组或资源状态不正确）= 窗口建不出来
        .additional_browser_args(
            "--disable-background-timer-throttling --disable-backgrounding-occluded-windows --disable-renderer-backgrounding",
        )
        .focused(false);

    // 恢复上次位置，但必须校验还在屏幕内：换过显示器/改过分辨率后旧坐标可能整块落在屏外，
    // 表现就是"点了没反应"，其实是窗口开到看不见的地方去了。
    let mon = app.primary_monitor().ok().flatten();
    let mut placed = false;
    if let (Some(x), Some(y)) = (
        d.get("x").and_then(|v| v.as_i64()),
        d.get("y").and_then(|v| v.as_i64()),
    ) {
        let on_screen = match &mon {
            Some(m) => {
                let p = m.position();
                let s = m.size();
                let mx = p.x as i64;
                let my = p.y as i64;
                // 左上角不能跑到屏幕外太多，且必须留出足够可点区域
                x >= mx - 24
                    && y >= my - 12
                    && x <= mx + s.width as i64 - 160
                    && y <= my + s.height as i64 - 80
            }
            None => true,
        };
        if on_screen {
            b = b.position(x as f64, y as f64);
            placed = true;
        }
    }

    let win = b.build().map_err(|e| format!("创建桌面歌词窗口失败：{}", e))?;
    // 显式给歌词窗设窗口图标，否则系统自己合成 16×16 时会把 alpha 遮罩当像素，任务管理器里是花图标
    if let Some(ico) = app.default_window_icon().cloned() {
        let _ = win.set_icon(ico);
    }
    // 歌词窗同样不要 WebView2 自带的右键菜单
    #[cfg(windows)]
    crate::disable_native_ctx_menu(&win);
    // 没有可用旧坐标：摆到主屏底部居中，离任务栏留点空隙
    if !placed {
        if let Some(m) = &mon {
            let p = m.position();
            let s = m.size();
            let x = p.x as f64 + ((s.width as f64 - w) / 2.0).max(0.0);
            let y = p.y as f64 + (s.height as f64 - h - 96.0).max(0.0);
            let _ = win.set_position(tauri::PhysicalPosition::new(x as i32, y as i32));
        }
    }
    // 锁定状态落盘保留：上次锁着，这次建窗就直接是穿透态（右上角仍可解锁）
    let locked = flag("lock", false);
    apply_lock(app, locked);
    Ok(())
}

pub fn open(app: &AppHandle) -> Result<(), String> {
    // 正常路径：窗口早就在（启动时预建），只需要显示
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.set_always_on_top(flag("top", true));
        // 锁着就穿透（连 show 之后也要重设，部分情况下 show 会清掉扩展样式）
        let locked = flag("lock", false);
        let _ = w.set_ignore_cursor_events(locked);
        let _ = w.show();
        apply_lock(app, locked);
        // show() 有时会打在 webview 还没就绪的窗口上被丢掉，补两次重试
        let w2 = w.clone();
        std::thread::spawn(move || {
            for _ in 0..3 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                if w2.is_visible().unwrap_or(true) {
                    return;
                }
                let _ = w2.show();
            }
        });
        let _ = w.set_focus();
        save(&json!({ "on": true }))?;
        return Ok(());
    }
    // 兜底：预建失败过（极少数情况）才现场建
    build_window(app)?;
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.show();
    }
    save(&json!({ "on": true }))?;
    Ok(())
}

pub fn close(app: &AppHandle) -> Result<(), String> {
    // 只隐藏，不销毁：下次开是一瞬间的事，也不会再走建窗口那条死路
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.hide();
        let _ = w.set_always_on_top(false);
    }
    save(&json!({ "on": false }))
}

/* ---------- 命令 ---------- */

#[tauri::command]
pub async fn dlyric_open(app: AppHandle) -> Value {
    match open(&app) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub async fn dlyric_close(app: AppHandle) -> Value {
    match close(&app) {
        Ok(_) => json!({ "ok": true }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub async fn dlyric_toggle(app: AppHandle) -> Value {
    let r = if is_open(&app) { close(&app) } else { open(&app) };
    match r {
        Ok(_) => json!({ "ok": true, "on": is_open(&app) }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

#[tauri::command]
pub async fn dlyric_is_open(app: AppHandle) -> bool {
    is_open(&app)
}

#[tauri::command]
pub fn dlyric_cfg() -> Value {
    cfg_of()
}

/// 局部更新配置：同时把新配置推给歌词窗口，改字号/颜色立即生效
#[tauri::command]
pub async fn dlyric_set(app: AppHandle, patch: Value) -> Value {
    match save(&patch) {
        Ok(_) => {
            if let Some(w) = app.get_webview_window(LABEL) {
                // 置顶 / 锁定要作用到窗口本身
                if let Some(v) = patch.get("top").and_then(|x| x.as_bool()) {
                    let _ = w.set_always_on_top(v);
                }
                if let Some(v) = patch.get("lock").and_then(|x| x.as_bool()) {
                    // 锁定后整窗鼠标穿透，点击直接落到下层应用；解锁要回主窗口设置页
                    apply_lock(&app, v);
                }
            }
            let _ = app.emit_to(LABEL, "dlyric-cfg", cfg_of());
            // 主窗口设置页也听这个：歌词小窗那边改了字号/锁定，主窗口开关要跟着变
            let _ = app.emit("dlyric-cfg-changed", cfg_of());
            json!({ "ok": true, "data": cfg_of() })
        }
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 主窗口推送：ev = "dlyric-song" | "dlyric-tick"
#[tauri::command]
pub fn dlyric_push(app: AppHandle, ev: String, payload: Value) -> bool {
    // 先把快照存下来（小窗轮询拿得到，不依赖事件是否送达）
    let key = if ev == "dlyric-tick" { "tick" } else { "song" };
    snap_set(key, payload.clone());
    let _ = app.emit_to(LABEL, ev.as_str(), payload);
    // 窗口开着、快照已更新就算成功
    true
}

/// 小窗轮询：一次拿到 歌曲/歌词 + 进度 + 配置
/// 进度直接读后端引擎的实时位置（毫秒级），比等主窗口推 tick 准得多，
/// 这样扫光才贴得上唱的声音，不会永远慢半拍。
#[tauri::command]
pub fn dlyric_fetch(st: tauri::State<'_, std::sync::Mutex<crate::player::Player>>) -> Value {
    let mut s = snap_get();
    // 主窗口明确接管了时间轴（多端同步：跟随态本机不出声、位置由服务端锚点决定）时，
    // 快照里的 tick 才是真值。这时候再拿引擎位置去覆盖，会出现
    // 「锚点 60 秒 / 引擎 5 秒」两个位置每 150ms 交替，桌面歌词一行行乱跳。
    let driven_by_main = s
        .get("tick")
        .and_then(|t| t.get("sync"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let live = if driven_by_main {
        None
    } else {
        match st.lock() {
            Ok(p) => {
                let q = p.status();
                Some((q.position, q.playing && !q.paused))
            }
            Err(_) => None,
        }
    };
    if let Some((pos, playing)) = live {
        // live=true 表示这是引擎实时位置，前端按"精准对齐"处理
        if let Some(o) = s.as_object_mut() {
            o.insert("tick".into(), json!({ "pos": pos, "playing": playing, "live": true }));
        }
    }
    if let Some(o) = s.as_object_mut() {
        o.insert("cfg".into(), cfg_of());
        o.insert("open".into(), json!(is_open_any()));
    }
    s
}

/// 只要窗口存在（不要求可见），事件通道就该继续推
fn is_open_any() -> bool {
    true
}

/// 拖动起点（物理像素）。这是「原生拖动不可用」时的兜底路径。
static DRAG0: std::sync::Mutex<Option<(i32, i32)>> = std::sync::Mutex::new(None);

/// 原生拖动：交给 Windows 自己的窗口拖动消息循环（WM_NCLBUTTONDOWN + HTCAPTION）。
/// 窗口由系统直接移动，不经 JS、不经 IPC，鼠标甩多远都跟手，松手即停。
#[tauri::command]
pub fn dlyric_drag_native(app: AppHandle) -> bool {
    if flag("lock", false) {
        return false;
    }
    match app.get_webview_window(LABEL) {
        Some(w) => w.start_dragging().is_ok(),
        None => false,
    }
}

#[tauri::command]
pub fn dlyric_drag_begin(app: AppHandle) -> Value {
    if let Some(w) = app.get_webview_window(LABEL) {
        if let Ok(p) = w.outer_position() {
            if let Ok(mut g) = DRAG0.lock() {
                *g = Some((p.x, p.y));
            }
            return json!({ "x": p.x, "y": p.y });
        }
    }
    json!({ "x": 0, "y": 0 })
}

#[tauri::command]
pub fn dlyric_drag_to(app: AppHandle, dx: f64, dy: f64) {
    let base = match DRAG0.lock() {
        Ok(g) => *g,
        Err(_) => None,
    };
    let (bx, by) = match base {
        Some(v) => v,
        None => return,
    };
    if let Some(w) = app.get_webview_window(LABEL) {
        let sf = w.scale_factor().unwrap_or(1.0);
        let x = bx + (dx * sf).round() as i32;
        let y = by + (dy * sf).round() as i32;
        let _ = w.set_position(tauri::PhysicalPosition::new(x, y));
    }
}

#[tauri::command]
pub fn dlyric_drag_end(app: AppHandle) {
    if let Ok(mut g) = DRAG0.lock() {
        *g = None;
    }
    remember_geometry(&app);
}

static GEO_DIRTY: AtomicBool = AtomicBool::new(false);
static GEO_WORKER: AtomicBool = AtomicBool::new(false);

/// 窗口移动/缩放后落盘（由 main.rs 的 window_event 调用）
pub fn remember_geometry(app: &AppHandle) {
    // 拖动时 Moved 事件一秒几十条，每条都写一次配置会让拖动发涩。
    // 这里只记「有变化」，300ms 没新动静才真正写盘，一次拖动只落一次。
    GEO_DIRTY.store(true, std::sync::atomic::Ordering::SeqCst);
    if GEO_WORKER.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(std::time::Duration::from_millis(300));
        if GEO_DIRTY.swap(false, std::sync::atomic::Ordering::SeqCst) {
            remember_geometry_now(&app);
        } else {
            GEO_WORKER.store(false, std::sync::atomic::Ordering::SeqCst);
            if GEO_DIRTY.load(std::sync::atomic::Ordering::SeqCst)
                && !GEO_WORKER.swap(true, std::sync::atomic::Ordering::SeqCst)
            {
                continue;
            }
            break;
        }
    });
}

/// 这里必须挑出「假事件」：窗口隐藏着的时候（或刚建窗、切换显示器、远程桌面改分辨率时）
/// Windows 会报 0,0 或屏幕外的坐标。以前照单全收，写进配置后下次启动就"歌词跑到屏幕外/左上角"，
/// 用户以为设置丢了。规则：窗口不可见、尺寸异常、坐标完全落在所有屏幕之外 —— 一律不记。
fn remember_geometry_now(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        if !w.is_visible().unwrap_or(false) {
            return;
        }
        let (mut x, mut y) = (0i32, 0i32);
        if let Ok(p) = w.outer_position() {
            x = p.x;
            y = p.y;
        }
        let mut sz = (0u32, 0u32);
        if let Ok(s) = w.outer_size() {
            sz = (s.width, s.height);
        }
        if sz.0 < 200 || sz.1 < 80 {
            return;
        }
        if !on_any_monitor(&w, x, y, sz.0 as i32, sz.1 as i32) {
            return;
        }
        let _ = save(&json!({
            "x": x, "y": y, "w": sz.0, "h": sz.1
        }));
    }
}

/// 至少要在某块屏幕上露出来一点，才认为是"用户摆的位置"
fn on_any_monitor(w: &tauri::WebviewWindow, x: i32, y: i32, cx: i32, cy: i32) -> bool {
    if x == 0 && y == 0 {
        return false;
    }
    let mons = match w.available_monitors() {
        Ok(m) => m,
        Err(_) => return true,
    };
    if mons.is_empty() {
        return true;
    }
    for m in mons {
        let p = m.position();
        let s = m.size();
        // 屏幕本身被压到非正常工作分辨率（远程桌面断开、虚拟显示器只剩 640x480）时不记
        if s.width < 1000 || s.height < 700 {
            return false;
        }
        let mx2 = p.x + s.width as i32;
        let my2 = p.y + s.height as i32;
        // 窗口左上角或右下角任意一点落在屏幕内即视为有效
        let hit = (x >= p.x && x < mx2 && y >= p.y && y < my2)
            || (x + cx > p.x && x + cx <= mx2 && y + cy > p.y && y + cy <= my2);
        if hit {
            return true;
        }
    }
    false
}
