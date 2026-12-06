// Windows 系统媒体传输控件（SMTC）接入
// 作用：系统音量/媒体弹窗（任务栏悬浮面板）能显示当前曲目、播放状态与进度。
// 设计原则：全部失败静默降级，绝不影响播放主流程；只做信息展示，不接管系统按钮。
#![allow(dead_code)]
#![allow(unused_unsafe)]

use std::sync::{Mutex, OnceLock};

use windows::core::{factory, HSTRING};
use windows::Foundation::{TypedEventHandler, TimeSpan};
use windows::Media::{
    MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
    SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    SystemMediaTransportControlsTimelineProperties,
};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

use tauri::Emitter;

/// WinRT 对象只允许在创建线程使用，这里用它只是做跨线程取用；所有调用点在音频线程统一序列化。
struct SendCtrl(SystemMediaTransportControls);
unsafe impl Send for SendCtrl {}

static CTRL: OnceLock<Mutex<Option<SendCtrl>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<SendCtrl>> {
    CTRL.get_or_init(|| Mutex::new(None))
}

fn with_ctrl<F: FnOnce(&SystemMediaTransportControls)>(f: F) {
    if let Ok(g) = slot().lock() {
        if let Some(c) = g.as_ref() {
            f(&c.0);
        }
    }
}

/// 供 tauri 管理的状态占位，保持 main.rs 的 manage 调用不变。
#[derive(Default)]
pub struct SmtcState {
    pub ready: bool,
}

/// 初始化 SMTC：绑定主窗口句柄并在 UI 线程创建控件。
pub fn init(app: tauri::AppHandle) {
    let a = app.clone();
    let _ = app.run_on_main_thread(move || {
        use tauri::Manager;
        let hwnd = match a.get_webview_window("main").and_then(|w| w.hwnd().ok()) {
            Some(h) => h,
            None => return,
        };
        let ctrl = unsafe {
            let interop: ISystemMediaTransportControlsInterop = match factory::<
                SystemMediaTransportControls,
                ISystemMediaTransportControlsInterop,
            >() {
                Ok(f) => f,
                Err(_) => return,
            };
            match interop.GetForWindow::<HWND, SystemMediaTransportControls>(HWND(hwnd.0)) {
                Ok(c) => c,
                Err(_) => return,
            }
        };
        let _ = ctrl.SetIsEnabled(true);
        // 接管系统媒体按键：键盘多媒体键、蓝牙耳机、锁屏与音量悬浮面板
        let _ = ctrl.SetIsPlayEnabled(true);
        let _ = ctrl.SetIsPauseEnabled(true);
        let _ = ctrl.SetIsStopEnabled(false);
        let _ = ctrl.SetIsNextEnabled(true);
        let _ = ctrl.SetIsPreviousEnabled(true);
        let _ = ctrl.SetPlaybackStatus(MediaPlaybackStatus::Closed);

        // 按钮回调：转成前端事件，由前端统一执行，避免与全局热键双触发
        let app_btn = a.clone();
        let handler = TypedEventHandler::<
            SystemMediaTransportControls,
            SystemMediaTransportControlsButtonPressedEventArgs,
        >::new(move |_sender, args| {
            let mut act = "";
            if let Some(a) = args {
                if let Ok(b) = a.Button() {
                    act = match b {
                        SystemMediaTransportControlsButton::Play => "play-pause",
                        SystemMediaTransportControlsButton::Pause => "play-pause",
                        SystemMediaTransportControlsButton::Next => "next",
                        SystemMediaTransportControlsButton::Previous => "prev",
                        _ => "",
                    };
                }
            }
            if !act.is_empty() {
                let _ = app_btn.emit("smtc-control", act);
            }
            Ok(())
        });
        let _ = ctrl.ButtonPressed(&handler);

        if let Ok(mut g) = slot().lock() {
            *g = Some(SendCtrl(ctrl));
        }
    });
}

/// 更新当前曲目信息（系统面板显示的标题/歌手）。
pub fn set_now_playing(title: &str, artist: &str) {
    with_ctrl(|c| unsafe {
        if let Ok(up) = c.DisplayUpdater() {
            let _ = up.SetType(MediaPlaybackType::Music);
            if let Ok(p) = up.MusicProperties() {
                if !title.is_empty() {
                    let _ = p.SetTitle(&HSTRING::from(title));
                }
                if !artist.is_empty() {
                    let _ = p.SetArtist(&HSTRING::from(artist));
                }
            }
            let _ = up.Update();
        }
    });
}

/// 更新播放状态：playing / paused / stopped。
pub fn set_playing(playing: bool, paused: bool) {
    let st = if playing {
        MediaPlaybackStatus::Playing
    } else if paused {
        MediaPlaybackStatus::Paused
    } else {
        MediaPlaybackStatus::Stopped
    };
    with_ctrl(|c| unsafe {
        let _ = c.SetPlaybackStatus(st);
    });
}

/// 更新进度（秒），让系统面板的进度条跟随。
pub fn set_position(pos: f64, dur: f64) {
    if dur <= 0.0 {
        return;
    }
    let ticks = |s: f64| TimeSpan {
        Duration: (s.max(0.0) * 10_000_000.0) as i64,
    };
    let tl = match SystemMediaTransportControlsTimelineProperties::new() {
        Ok(t) => t,
        Err(_) => return,
    };
    let _ = tl.SetStartTime(TimeSpan { Duration: 0 });
    let _ = tl.SetMinSeekTime(TimeSpan { Duration: 0 });
    let _ = tl.SetEndTime(ticks(dur));
    let _ = tl.SetMaxSeekTime(ticks(dur));
    let _ = tl.SetPosition(ticks(pos.min(dur)));
    with_ctrl(|c| {
        let _ = c.UpdateTimelineProperties(&tl);
    });
}

/// 系统面板显示为已停止（停止播放/清空列表时用）。
pub fn clear() {
    with_ctrl(|c| unsafe {
        let _ = c.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
    });
}
