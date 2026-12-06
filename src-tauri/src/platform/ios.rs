//! iOS 实现。
//!
//! - 媒体控制：MPNowPlayingInfoCenter（锁屏/控制中心显示歌名、进度、播放态）
//!   + MPRemoteCommandCenter（锁屏播放/暂停、上一首/下一首、耳机线控）
//!   按键统一转成与 Windows SMTC 相同的事件名 `smtc-control`，前端零改动。
//! - 后台播放：AVAudioSession 类别设为 Playback 并激活（配合 Info.plist 的
//!   UIBackgroundModes=audio，切后台、锁屏都不中断）
//! - 打开链接：UIApplication.openURL
//! - 开机自启：手机由系统管理，不支持
//! - 线程优先级：CoreAudio 回调本身是实时线程，不需要额外提权
//!
//! 这里直接调 Objective-C（objc2），失败一律静默降级，绝不因为媒体面板挂了影响播放。

use super::{AutoStart, MediaControl, ThreadPriority, UrlOpener};
use std::sync::Mutex;
use tauri::{AppHandle, Emitter};

use objc2::msg_send;
use objc2::runtime::AnyObject;
use objc2_foundation::NSString;
use std::ptr::NonNull;

// 这两个框架默认没被 tauri 链进来，显式声明一下，否则运行时找不到类
#[link(name = "MediaPlayer", kind = "framework")]
extern "C" {}

#[link(name = "AVFoundation", kind = "framework")]
extern "C" {}

#[link(name = "UIKit", kind = "framework")]
extern "C" {}

/// 全局 AppHandle：Rust 侧媒体按键要往 WebView 发事件
static APP: Mutex<Option<AppHandle>> = Mutex::new(None);

/// 当前播放信息（锁屏面板每次都要整份重写，这里缓存一份再拼）
#[derive(Default, Clone)]
struct NowState {
    title: String,
    artist: String,
    playing: bool,
    paused: bool,
    pos: f64,
    dur: f64,
}

static NOW: Mutex<NowState> = Mutex::new(NowState {
    title: String::new(),
    artist: String::new(),
    playing: false,
    paused: false,
    pos: 0.0,
    dur: 0.0,
});

fn with_now<R>(f: impl FnOnce(&NowState) -> R) -> R {
    let g = NOW.lock().unwrap_or_else(|e| e.into_inner());
    f(&g)
}

fn edit_now(f: impl FnOnce(&mut NowState)) {
    let mut g = NOW.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g);
    let snapshot = g.clone();
    drop(g);
    push_now_playing(snapshot);
}

/// 把状态写进 MPNowPlayingInfoCenter（必须在主线程）
fn push_now_playing(s: NowState) {
    let task = move || unsafe {
        let center: *mut AnyObject = msg_send![objc2::class!(MPNowPlayingInfoCenter), defaultCenter];
        if center.is_null() {
            return;
        }
        let dict: *mut AnyObject = msg_send![objc2::class!(NSMutableDictionary), dictionary];
        if dict.is_null() {
            return;
        }

        let mut put_str = |key: &str, val: &str| {
            if val.is_empty() {
                return;
            }
            let k = NSString::from_str(key);
            let v = NSString::from_str(val);
            let _: () = msg_send![dict, setObject: &*v, forKey: &*k];
        };
        put_str("MPMediaItemPropertyTitle", &s.title);
        put_str("MPMediaItemPropertyArtist", &s.artist);

        if s.dur > 0.0 {
            let k = NSString::from_str("MPMediaItemPropertyPlaybackDuration");
            let v: *mut AnyObject = msg_send![objc2::class!(NSNumber), numberWithDouble: s.dur];
            let _: () = msg_send![dict, setObject: v, forKey: &*k];
        }
        {
            let k = NSString::from_str("MPNowPlayingInfoPropertyElapsedPlaybackTime");
            let v: *mut AnyObject = msg_send![objc2::class!(NSNumber), numberWithDouble: s.pos];
            let _: () = msg_send![dict, setObject: v, forKey: &*k];
        }
        {
            let rate = if s.playing && !s.paused { 1.0f64 } else { 0.0f64 };
            let k = NSString::from_str("MPNowPlayingInfoPropertyPlaybackRate");
            let v: *mut AnyObject = msg_send![objc2::class!(NSNumber), numberWithDouble: rate];
            let _: () = msg_send![dict, setObject: v, forKey: &*k];
        }

        let _: () = msg_send![center, setNowPlayingInfo: dict];
    };

    dispatch_main(task);
}

/// 有 AppHandle 就走 tauri 的主线程队列，没有就直接调用（初始化阶段一般已在主线程）
fn dispatch_main(task: impl FnOnce() + Send + 'static) {
    let app = APP.lock().ok().and_then(|g| g.clone());
    match app {
        Some(a) => {
            let _ = a.run_on_main_thread(task);
        }
        None => task(),
    }
}

/// 把锁屏按钮接到前端已有的按键处理上（与 Windows SMTC 同一个事件名）
fn bind_commands(cc: *mut AnyObject) {
    /// 给一条锁屏命令挂 handler；handler 长期驻留，事件名与桌面端一致
    unsafe fn attach(cmd: *mut AnyObject, act: &'static str) {
        unsafe {
            if cmd.is_null() {
                return;
            }
            let handler = block2::RcBlock::new(move |_ev: NonNull<AnyObject>| {
                if let Some(app) = APP.lock().ok().and_then(|g| g.clone()) {
                    let _ = app.emit("smtc-control", act);
                }
            });
            let _: *mut AnyObject = msg_send![cmd, addTargetWithHandler: &*handler];
            // 命令中心会持有 handler；这里再 forget 一次，保证进程生命周期内不被回收
            std::mem::forget(handler);
        }
    }

    unsafe {
        let play: *mut AnyObject = msg_send![cc, playCommand];
        attach(play, "play-pause");
        let pause: *mut AnyObject = msg_send![cc, pauseCommand];
        attach(pause, "play-pause");
        let toggle: *mut AnyObject = msg_send![cc, togglePlayPauseCommand];
        attach(toggle, "play-pause");
        let next: *mut AnyObject = msg_send![cc, nextTrackCommand];
        attach(next, "next");
        let prev: *mut AnyObject = msg_send![cc, previousTrackCommand];
        attach(prev, "prev");
    }
}

/* ---------------- 媒体控制 ---------------- */

pub struct IosMedia;

impl MediaControl for IosMedia {
    fn init(&self, app: AppHandle) {
        if let Ok(mut g) = APP.lock() {
            *g = Some(app);
        }

        dispatch_main(|| unsafe {
            // 1) 音频会话：Playback 类别 + 激活，后台/锁屏继续出声
            let session: *mut AnyObject = msg_send![objc2::class!(AVAudioSession), sharedInstance];
            if !session.is_null() {
                let cat = NSString::from_str("AVAudioSessionCategoryPlayback");
                let err: *mut AnyObject = std::ptr::null_mut();
                let _: bool = msg_send![session, setCategory: &*cat, error: err];
                let err2: *mut AnyObject = std::ptr::null_mut();
                let _: bool = msg_send![session, setActive: true, error: err2];
            }

            // 2) 锁屏按钮
            let cc: *mut AnyObject =
                msg_send![objc2::class!(MPRemoteCommandCenter), sharedCommandCenter];
            if !cc.is_null() {
                bind_commands(cc);
            }

            // 3) 允许媒体库/控制中心显示
            let center: *mut AnyObject =
                msg_send![objc2::class!(MPNowPlayingInfoCenter), defaultCenter];
            let _ = center;
        });
    }

    fn set_now_playing(&self, title: &str, artist: &str) {
        edit_now(|s| {
            s.title = title.to_string();
            s.artist = artist.to_string();
        });
    }

    fn set_playing(&self, playing: bool, paused: bool) {
        edit_now(|s| {
            s.playing = playing;
            s.paused = paused;
        });
    }

    fn set_position(&self, pos: f64, dur: f64) {
        // 进度每秒都在变，别为了它触发主线程重排太频繁：只在变化超过 1 秒时推
        let need = with_now(|s| (s.pos - pos).abs() > 1.0 || (s.dur - dur).abs() > 0.5);
        if !need {
            return;
        }
        edit_now(|s| {
            s.pos = pos;
            s.dur = dur;
        });
    }

    fn clear(&self) {
        edit_now(|s| {
            *s = NowState::default();
        });
        dispatch_main(|| unsafe {
            let center: *mut AnyObject =
                msg_send![objc2::class!(MPNowPlayingInfoCenter), defaultCenter];
            if !center.is_null() {
                let _: () = msg_send![center, setNowPlayingInfo: std::ptr::null_mut::<AnyObject>()];
            }
        });
    }
}

pub static MEDIA: IosMedia = IosMedia;

/* ---------------- 开机自启 ---------------- */

pub struct IosAutoStart;

impl AutoStart for IosAutoStart {
    fn is_enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _on: bool) -> Result<(), String> {
        Err("iOS 由系统管理启动，不支持开机自启".into())
    }
}

pub static AUTOSTART: IosAutoStart = IosAutoStart;

/* ---------------- 线程优先级 ---------------- */

pub struct IosPriority;

impl ThreadPriority for IosPriority {
    fn tune_process(&self) {}
    /// CoreAudio 的渲染回调已经是实时线程，不需要额外提权
    fn boost_audio_thread(&self) {}
}

pub static PRIORITY: IosPriority = IosPriority;

/* ---------------- 打开链接 ---------------- */

pub struct IosOpener;

impl UrlOpener for IosOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        let u = url.to_string();
        dispatch_main(move || unsafe {
            let app: *mut AnyObject = msg_send![objc2::class!(UIApplication), sharedApplication];
            if app.is_null() {
                return;
            }
            let ns = NSString::from_str(&u);
            let nsurl: *mut AnyObject = msg_send![objc2::class!(NSURL), URLWithString: &*ns];
            if nsurl.is_null() {
                return;
            }
            let opts: *mut AnyObject = msg_send![objc2::class!(NSDictionary), dictionary];
            let _: () = msg_send![app, openURL: nsurl, options: opts,
                completionHandler: std::ptr::null_mut::<AnyObject>()];
        });
        Ok(())
    }
}

pub static OPENER: IosOpener = IosOpener;
