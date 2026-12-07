//! FnMusic 应用主体。
//!
//! iOS / Android 由 Tauri 调用 `run()`（`#[cfg_attr(mobile, tauri::mobile_entry_point)]`），
//! 桌面端由 `main.rs` 调用同一个 `run()`。两端共用同一套业务代码。
//!
//! 改 UI 后必须让本文件重编 (rebuild-touch)，否则 tauri 不会重新嵌入 ../ui 的资源。

// 改 UI 后要改这一行（触发本 crate 重编 → 重新嵌入 ui/）
#[allow(dead_code)]
const BUILD_STAMP: &str = "20261206-2140-wipe";

/// 关掉 WebView2 自带的那套右键菜单（返回 / 刷新 / 另存为 / 打印 / 更多工具）。
/// 页面里自己画的右键菜单（歌单、歌曲行）走的是 DOM 的 contextmenu，不受影响。
#[cfg(windows)]
pub fn disable_native_ctx_menu(w: &tauri::WebviewWindow) {
    let _ = w.with_webview(|wv| unsafe {
        let ctl = wv.controller();
        if let Ok(core) = ctl.CoreWebView2() {
            if let Ok(st) = core.Settings() {
                let _ = st.SetAreDefaultContextMenusEnabled(false);
            }
        }
    });
}

/// 老版本的应用标识是 `com.xingsen.fnmusic`，WebView2 的 localStorage（服务端地址、登录 token、
/// 本设备 id）就挂在 `%LOCALAPPDATA%\<identifier>` 下面。换成新标识后老用户会"掉登录"，
/// 所以第一次启动时把老目录整体复制过去（新目录已存在则什么都不做）。
/// 先复制到临时目录再重命名，避免复制中断留下半套数据。
#[cfg(windows)]
fn migrate_webview_dir() {
    const OLD: &str = "com.xingsen.fnmusic";
    const NEW: &str = "com.fnmusic.desktop";
    fn copy_dir(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            let t = to.join(e.file_name());
            if e.file_type()?.is_dir() {
                copy_dir(&e.path(), &t)?;
            } else {
                std::fs::copy(e.path(), &t)?;
            }
        }
        Ok(())
    }
    let base = match std::env::var("LOCALAPPDATA") {
        Ok(v) => v,
        Err(_) => return,
    };
    let old = std::path::Path::new(&base).join(OLD);
    let new = std::path::Path::new(&base).join(NEW);
    if new.exists() || !old.is_dir() {
        return;
    }
    let tmp = std::path::Path::new(&base).join(format!("{}.migrating", NEW));
    let _ = std::fs::remove_dir_all(&tmp);
    if copy_dir(&old, &tmp).is_ok() && std::fs::rename(&tmp, &new).is_err() {
        let _ = std::fs::remove_dir_all(&tmp);
    }
}


pub mod api;
pub mod db;
mod accounts;
mod analyze;
mod audio;
mod cfg;
mod cover;
mod dav;
mod feats;
// 桌面歌词窗口：只在桌面端存在，手机端用占位实现（见 dlyric_mobile.rs）
#[cfg(desktop)]
mod dlyric;
#[cfg(not(desktop))]
#[path = "dlyric_mobile.rs"]
mod dlyric;
mod files;
mod lyric;
mod net;
mod player;
mod podcast;
mod radio;
mod scrape;
mod sync;
mod tail;
mod source;
pub mod platform;
#[cfg(target_os = "windows")]
mod smtc;
// 托盘 / 全局快捷键：同样只在桌面端（见 tray_mobile.rs）
#[cfg(desktop)]
mod tray;
#[cfg(not(desktop))]
#[path = "tray_mobile.rs"]
mod tray;

use tauri::Manager;

/// 第二个实例敲过门：setup 里的轮询线程看到就唤出主窗口
#[allow(dead_code)]
static REACTIVATE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// 应用入口：桌面端由 main.rs 调用，移动端由 Tauri 运行时调用。
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 先给音频线程铺路（无人值守、无副作用）
    platform::priority().tune_process();
    // 换了应用标识的老用户：把旧 WebView2 目录（含登录态）搬过来
    #[cfg(windows)]
    migrate_webview_dir();
    // 隐藏自检入口：fnmusic.exe --audio-selftest <文件> <起始秒>
    // 不打开窗口、不依赖音频设备，只验证解码与定位是否真的落点。
    {
        let args: Vec<String> = std::env::args().collect();
        if let Some(i) = args.iter().position(|a| a == "--feature-selftest") {
            cfg::init_path(crate::platform::data_dir());
            let src = args.get(i + 1).cloned().unwrap_or_default();
            let out = args.get(i + 2).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-feature.txt", t)
            });
            let msg = match analyze::analyze_src(&src) {
                Ok(f) => format!(
                    "OK BPM={:.2} 调性={} 置信度={:.3} 响度={:.1}dB 时长={:.1}s",
                    f.bpm, f.key_name(), f.key_conf, f.loud_db, f.dur
                ),
                Err(e) => format!("失败: {}", e),
            };
            let _ = std::fs::write(&out, &msg);
            println!("{}", msg);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--handoff-selftest") {
            // 静音验证无缝交接：A 播到结尾前 6 秒，预载 B，看后端是否自己切过去
            cfg::init_path(crate::platform::data_dir());
            let a = args.get(i + 1).cloned().unwrap_or_default();
            let b = args.get(i + 2).cloned().unwrap_or_default();
            let out = args.get(i + 3).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-handoff.txt", t)
            });
            let p = player::Player::new();
            p.send(player::Cmd::Volume(0.0));
            p.send(player::Cmd::Play(a.clone()));
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let dur = p.status().duration;
            p.send(player::Cmd::Seek((dur - 6.0).max(0.0)));
            std::thread::sleep(std::time::Duration::from_millis(900));
            p.send(player::Cmd::Preload(Some(b.clone())));
            let mut log = String::new();
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs_f64() < 8.0 {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let s = p.status();
                log.push_str(&format!(
                    "t={:.1}s pos={:.2} dur={:.2} handoff={} src={} err={}{}",
                    t0.elapsed().as_secs_f64(), s.position, s.duration, s.handoff,
                    if s.src == b { "B" } else if s.src == a { "A" } else { "?" },
                    if s.error.is_empty() { "-" } else { &s.error }, "\n"
                ));
            }
            let under = player::UNDERRUNS.load(std::sync::atomic::Ordering::Relaxed);
            log.push_str(&format!("欠载次数={} 解码让位={} 最长让位={}ms 回调最坏间隔={}us 回调迟到={} 音频欠载={}\n", under, player::DECODE_STALLS.load(std::sync::atomic::Ordering::Relaxed), *player::MAX_STALL_MS.lock().unwrap_or_else(|e| e.into_inner()), crate::audio::CB_MAX_GAP_US.load(std::sync::atomic::Ordering::Relaxed), crate::audio::CB_LATE.load(std::sync::atomic::Ordering::Relaxed), crate::audio::AUDIO_UNDERRUNS.load(std::sync::atomic::Ordering::Relaxed)));
            p.send(player::Cmd::Stop);
            let _ = std::fs::write(&out, &log);
            println!("{}", log);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--play-selftest") {
            // 静音跑一遍真实播放链路，验证"点播放没声音"到底是哪一步断的
            cfg::init_path(crate::platform::data_dir());
            let src = args.get(i + 1).cloned().unwrap_or_default();
            let secs = args.get(i + 2).and_then(|s| s.parse::<f64>().ok()).unwrap_or(3.0);
            let out = args.get(i + 3).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-play.txt", t)
            });
            let p = player::Player::new();
            p.send(player::Cmd::Volume(0.0));
            p.send(player::Cmd::Play(src.clone()));
            let mut log = String::new();
            let t0 = std::time::Instant::now();
            while t0.elapsed().as_secs_f64() < secs {
                std::thread::sleep(std::time::Duration::from_millis(300));
                let s = p.status();
                log.push_str(&format!(
                    "t={:.1}s playing={} paused={} pos={:.2} dur={:.2} err={}{}",
                    t0.elapsed().as_secs_f64(), s.playing, s.paused, s.position, s.duration,
                    if s.error.is_empty() { "-" } else { &s.error }, "\n"
                ));
            }
            let under = player::UNDERRUNS.load(std::sync::atomic::Ordering::Relaxed);
            log.push_str(&format!("欠载次数={} 解码让位={} 最长让位={}ms 回调最坏间隔={}us 回调迟到={} 音频欠载={}\n", under, player::DECODE_STALLS.load(std::sync::atomic::Ordering::Relaxed), *player::MAX_STALL_MS.lock().unwrap_or_else(|e| e.into_inner()), crate::audio::CB_MAX_GAP_US.load(std::sync::atomic::Ordering::Relaxed), crate::audio::CB_LATE.load(std::sync::atomic::Ordering::Relaxed), crate::audio::AUDIO_UNDERRUNS.load(std::sync::atomic::Ordering::Relaxed)));
            p.send(player::Cmd::Stop);
            let _ = std::fs::write(&out, &log);
            println!("{}", log);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--rank-selftest") {
            let dir = std::env::temp_dir().join("fnm-rank-test");
            let _ = std::fs::remove_dir_all(&dir);
            db::init(&dir);
            let _ = db::count_play("s1", "pc", "2026-12-01", 3);
            let _ = db::count_play("s1", "phone", "2026-12-01", 2);
            let _ = db::count_play("s1", "pc", "2026-12-01", 3); // 同键重复上传应幂等
            let _ = db::count_play("s2", "pc", "2026-12-04", 1);
            let all = db::rank_list("all", 10);
            let week = db::rank_list("week", 10);
            let raw = db::debug_counts();
            let msg = format!("计数表[{}] 全部={} 本周={}", raw, all, week);
            let out = args.get(i + 1).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-rank.txt", t)
            });
            let _ = std::fs::write(&out, &msg);
            println!("{}", msg);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--cover-selftest") {
            cfg::init_path(crate::platform::data_dir());
            let src = args.get(i + 1).cloned().unwrap_or_default();
            let out = args.get(i + 2).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-cover.txt", t)
            });
            let msg = match cover::cover_of(&src) {
                Ok(u) => {
                    if u.is_empty() {
                        "NONE 没有找到封面".to_string()
                    } else {
                        let kb = u.len() / 1024;
                        format!("OK {} 长度={}KB 前缀={}", u.split(';').next().unwrap_or(""), kb,
                            &u.chars().take(40).collect::<String>())
                    }
                }
                Err(e) => format!("失败: {}", e),
            };
            let _ = std::fs::write(&out, &msg);
            println!("{}", msg);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--buffer-verify") {
            // 硬验证：直读解码 vs 经环形缓冲，逐样本比对，差值必须为 0
            cfg::init_path(crate::platform::data_dir());
            let src = args.get(i + 1).cloned().unwrap_or_default();
            let n = args
                .get(i + 2)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(44100 * 2 * 20);
            let msg = player::verify_buffer(&src, n);
            println!("{}", msg);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--audio-selftest-stream") {
            // 自检要先加载配置，否则找不到音源
            cfg::init_path(crate::platform::data_dir());
            let src = args.get(i + 1).cloned().unwrap_or_default();
            let secs = args
                .get(i + 2)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let out = args.get(i + 3).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-selftest.txt", t)
            });
            let msg = player::selftest_stream(&src, secs);
            let _ = std::fs::write(&out, &msg);
            println!("{}", msg);
            return;
        }
        if let Some(i) = args.iter().position(|a| a == "--audio-selftest") {
            let path = args.get(i + 1).cloned().unwrap_or_default();
            let secs = args
                .get(i + 2)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(0.0);
            let out = args.get(i + 3).cloned().unwrap_or_else(|| {
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                format!("{}\\fnm-selftest.txt", t)
            });
            let msg = audio::selftest(&path, secs);
            let _ = std::fs::write(&out, &msg);
            println!("{}", msg);
            return;
        }
    }

    // 单实例保护：两个实例会抢同一个音频设备和 SQLite 写锁，表现就是"点了没声音"
    // 顺便解决"双击图标没反应"：第二次启动会去戳一下第一次的那个端口，
    // 第一个实例收到后把主窗口唤到前台。
    #[cfg(desktop)]
    {
        use std::io::Write as _;
        match std::net::TcpListener::bind("127.0.0.1:47831") {
            Ok(l) => {
                std::thread::spawn(move || {
                    for conn in l.incoming() {
                        if conn.is_ok() {
                            REACTIVATE.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                });
            }
            Err(_) => {
                // 已有实例在跑：敲一下门，让它把自己弹到前面，然后本进程直接退出
                if let Ok(mut s) = std::net::TcpStream::connect("127.0.0.1:47831") {
                    let _ = s.write_all(b"show");
                }
                return;
            }
        }
    }
    // 沿用 Electron 版配置目录，迁移后原音源/主题/歌名纠正配置直接生效
    let data_dir = crate::platform::data_dir();
    cfg::init_path(data_dir.clone());
    db::init(&data_dir);
    tail::init();
    // 无缝切歌开关：沿用上次的选择（默认开）。放在建播放器之前，
    // 免得第一首歌刚开始放就被引擎用默认值接管。
    player::set_gapless(
        cfg::read()
            .ui
            .get("gapless")
            .and_then(|v| v.as_bool())
            .unwrap_or(true),
    );

    tauri::Builder::default()
        .manage(std::sync::Mutex::new(player::Player::new()))
        .manage(platform::MediaState)
        .invoke_handler(tauri::generate_handler![
            api::cfg_get,
            api::cfg_save,
            api::cloud_status,
            api::cloud_login,
            api::cloud_logout,
            api::cloud_sync_library,
            api::cloud_prefs_get,
            api::cloud_prefs_put,
            api::cloud_session_get,
            api::cloud_session_put,
            sync::sync_now,
            sync::sync_anchor,
            sync::sync_claim,
            sync::sync_ack,
            sync::sync_beat,
            sync::sync_release,
            sync::sync_stream_start,
            sync::sync_stream_stop,
            api::cloud_stats_get,
            api::cloud_stats_put,
            api::stats_wipe_all,
            api::stats_legacy_read,
            api::dav_test,
            api::dav_scan,
            api::local_pick,
            api::local_scan,
            api::lyric_get,
            api::name_fix,
            api::net_identify,
            api::win_action,
            api::player_play,
            api::player_play_at,
            api::player_duck,
            api::player_pause,
            api::player_resume,
            api::player_toggle,
            api::player_stop,
            api::ui_log,
            api::player_preload,
            api::player_play_paused,
            api::resume_get,
            api::resume_clear,
            api::player_seek,
            api::js_note,
            api::player_volume,
            api::player_mute,
            api::player_gapless,
            api::player_state,
            api::lib_all,
            api::lib_stats,
            api::lib_sync_source,
            api::lib_sync_folder,
            api::lib_forget_source,
            api::lib_forget_folder,
            api::lib_tag_save,
            api::lib_play,
            api::lib_recent,
            api::lib_hist_put,
            api::lib_counts_dump,
            api::lib_counts_clear,
            api::lib_counts_put,
            api::lib_hist_dump,
            api::lib_hist_clear,
            api::lib_hist_put,
            api::lib_hist_add,
            api::lib_recommend,
            api::lib_recent_played,
            api::lib_dupes,
            api::lib_remove,
            api::lib_organize_plan,
            api::lib_organize_run,
            api::pl_list,
            api::pl_create,
            api::pl_rename,
            api::pl_delete,
            api::pl_add,
            api::pl_remove,
            api::pl_songs,
            api::fav_songs,
            api::fav_ids,
            api::fav_toggle,
            tray::tray_get_autostart,
            tray::tray_set_autostart,
            tray::tray_hide,
            tray::tray_get_close_behavior,
            tray::tray_set_close_behavior,
            podcast::podcast_fetch,
            podcast::podcast_list,
            podcast::podcast_add,
            podcast::podcast_remove,
            radio::radio_builtin,
            radio::radio_search,
            radio::radio_custom_list,
            radio::radio_custom_add,
            radio::radio_custom_remove,
            source::source_list,
            source::source_read,
            source::source_open_dir,
            source::source_download,
            accounts::acct_status,
            accounts::acct_list,
            accounts::acct_register,
            accounts::acct_login,
            accounts::acct_boot,
            accounts::acct_forget,
            accounts::acct_save,
            files::file_delete,
            files::file_exists,
            net::http_fetch,
            cover::song_cover,
            cover::song_cover_cloud,
            api::stats_count,
            api::cloud_sync_state,
            api::cloud_push_fav,
            api::cloud_push_progress,
            api::cloud_outbox_flush,
            api::cloud_outbox_count,
            api::lib_clear_cache,
            api::rank_list,
            api::stats_remote,
            api::rank_inc,
            scrape::scrape_probe,
            scrape::scrape_preview,
            scrape::scrape_apply_one,
            api::analyze_song,
            api::analyze_batch,
            api::analyze_progress,
            api::analyze_start,
            api::analyze_stop,
            api::next_similar,
            api::sim_between,
            api::feat_sync,
            api::feat_stats,
            api::mix_plan,
            api::player_fade,
            api::app_version,
            api::open_url,
            api::reveal_path,
            api::dev_css,
            dlyric::dlyric_open,
            dlyric::dlyric_close,
            dlyric::dlyric_toggle,
            dlyric::dlyric_is_open,
            dlyric::dlyric_cfg,
            dlyric::dlyric_set,
            dlyric::dlyric_dbg,
            dlyric::dlyric_push,
            dlyric::dlyric_fetch,
        dlyric::dlyric_drag_begin,
        dlyric::dlyric_drag_to,
        dlyric::dlyric_drag_end,
        dlyric::dlyric_drag_native,
        ])
        .on_window_event(|window, event| {
            // 关闭主窗口时不退出进程，缩到托盘继续播放（开关由配置控制）
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && tray::hide_to_tray(window.app_handle()) {
                    api.prevent_close();
                }
            }
            // 桌面歌词窗口：手动拖动/缩放后记住位置，下次原地打开
            if window.label() == "dlyric" {
                if let tauri::WindowEvent::Moved(_) | tauri::WindowEvent::Resized(_) = event {
                    dlyric::remember_geometry(window.app_handle());
                }
            }
        })
        .setup(|app| {
            let args: Vec<String> = std::env::args().collect();
            #[cfg(desktop)]
            if args.iter().any(|a| a == "--dlyric-selftest") {
                let r = dlyric::open(app.handle());
                let t = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                let msg = match &r {
                    Ok(_) => format!("open=OK is_open={}", dlyric::is_open(app.handle())),
                    Err(e) => format!("open=FAIL {}", e),
                };
                let _ = std::fs::write(format!("{}\\fnm-dlyric.txt", t), &msg);
                println!("{}", msg);
                let h = app.handle().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(6));
                    let t2 = std::env::var("TEMP").unwrap_or_else(|_| ".".into());
                    let msg2 = format!(
                        "after6s is_open={} visible={:?}",
                        dlyric::is_open(&h),
                        h.get_webview_window("dlyric").map(|w| w.is_visible().unwrap_or(false))
                    );
                    let _ = std::fs::write(format!("{}\\fnm-dlyric2.txt", t2), &msg2);
                    h.exit(0);
                });
            }
            // 后台把 NAS 上的分析结果灌回本地库：换机器/重装/分享版都不用重跑 807 首
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(6));
                match crate::feats::pull() {
                    Ok(n) if n > 0 => eprintln!("[feats] 从 NAS 补回 {} 条分析特征", n),
                    Ok(_) => {}
                    Err(e) => eprintln!("[feats] 拉取云端特征失败: {}", e),
                }
            });
            if let Some(w) = app.get_webview_window("main") {
                // 主窗：干掉 "返回/刷新/另存为/打印" 那套浏览器菜单
                #[cfg(windows)]
                disable_native_ctx_menu(&w);
                // 显式设置窗口图标：不设的话系统会从 exe 图标里自己合成 16×16，
                // 合成时把 alpha 遮罩当像素画，任务管理器里就出现品红竖条那种花图标
                if let Some(ico) = app.default_window_icon().cloned() {
                    let _ = w.set_icon(ico);
                }
                let _ = w.show();
                let _ = w.set_focus();
            }
            // 再点一次桌面上的图标时，把已经在跑的那个窗口唤到前台（而不是毫无反应）
            #[cfg(desktop)]
            {
                let h = app.handle().clone();
                std::thread::spawn(move || loop {
                    std::thread::sleep(std::time::Duration::from_millis(400));
                    if REACTIVATE.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        if let Some(w) = h.get_webview_window("main") {
                            let _ = w.unminimize();
                            let _ = w.show();
                            let _ = w.set_focus();
                        }
                    }
                });
            }
            platform::media().init(app.handle().clone());
            #[cfg(desktop)]
            tray::init(app.handle().clone());
            // 先把桌面歌词窗口建好（隐藏），运行期开关只做 show/hide：
            // 在命令里现场建窗口会卡死主线程，这是之前"点了没反应/右键卡死"的根因
            #[cfg(desktop)]
            {
                dlyric::ensure(app.handle());
                // 上次开着桌面歌词，这次启动就继续开着
                if dlyric::cfg_of().get("on").and_then(|v| v.as_bool()).unwrap_or(false) {
                    let _ = dlyric::open(app.handle());
                }
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}









