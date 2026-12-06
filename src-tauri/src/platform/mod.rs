//! 平台差异层。
//!
//! 把「跟操作系统打交道」的四件事收进四个 trait：
//!   1. MediaControl  —— 系统媒体控制（Windows 的 SMTC / macOS 的 Now Playing / Linux 的 MPRIS）
//!   2. AutoStart     —— 开机自启（注册表 / LaunchAgents / autostart 桌面项）
//!   3. ThreadPriority—— 进程与音频回调线程的实时性（timeBeginPeriod / QoS / SCHED_FIFO）
//!   4. UrlOpener     —— 用系统默认浏览器打开链接
//!
//! 业务代码一律只写 `platform::media().set_now_playing(..)` 这种形式，
//! 不出现 `#[cfg(target_os = ...)]`；加新平台＝在 imp 里新增一个文件，业务层零改动。

use tauri::AppHandle;

/// 系统媒体控制：把「正在放什么、放没放、放到哪」告诉操作系统。
/// 所有实现都必须是「失败静默降级」，绝不能因为媒体面板挂了就影响播放。
pub trait MediaControl: Send + Sync {
    fn init(&self, app: AppHandle);
    fn set_now_playing(&self, title: &str, artist: &str);
    fn set_playing(&self, playing: bool, paused: bool);
    fn set_position(&self, pos: f64, dur: f64);
    fn clear(&self);
}

/// 开机自启：读当前是否开启、写入/删除自启项。
pub trait AutoStart: Send + Sync {
    /// true = 自启项存在且指向当前 exe（换了安装路径就当没开）
    fn is_enabled(&self) -> bool;
    fn set_enabled(&self, on: bool) -> Result<(), String>;
}

/// 线程/进程优先级：让音频回调和解码不被系统降频或节能节流。
pub trait ThreadPriority: Send + Sync {
    /// 进程级一次性调优（提优先级、关 EcoQoS、抬定时器精度），启动时调一次
    fn tune_process(&self);
    /// 音频回调线程级调优，在回调第一次跑时调一次
    fn boost_audio_thread(&self);
}

/// 用系统默认程序打开一个 http/https 链接。
pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), String>;
}

/// 供 tauri 管理的占位状态（历史上是 SMTC 句柄的落点，现在只表示「平台层已加载」）
#[derive(Default)]
pub struct MediaState;

#[cfg(target_os = "windows")]
#[path = "win.rs"]
mod imp;

#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod imp;

#[cfg(target_os = "ios")]
#[path = "ios.rs"]
mod imp;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod imp;

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux", target_os = "ios")))]
#[path = "other.rs"]
mod imp;

pub fn media() -> &'static dyn MediaControl {
    &imp::MEDIA
}

pub fn autostart() -> &'static dyn AutoStart {
    &imp::AUTOSTART
}

pub fn priority() -> &'static dyn ThreadPriority {
    &imp::PRIORITY
}

pub fn opener() -> &'static dyn UrlOpener {
    &imp::OPENER
}

/// 当前平台名，写日志/自检用
pub const OS: &str = std::env::consts::OS;

/// 用户数据目录（配置、数据库、缓存、凭证都放这里）。
///
/// 各平台按各自惯例放，**Windows 与历史版本完全一致**，老用户的库/配置原地生效：
/// - Windows: `%APPDATA%\fn-music`
/// - macOS:   `~/Library/Application Support/fn-music`
/// - Linux:   `$XDG_DATA_HOME/fn-music`（默认 `~/.local/share/fn-music`）
pub fn data_dir() -> std::path::PathBuf {
    use std::path::PathBuf;

    #[cfg(target_os = "windows")]
    {
        if let Ok(a) = std::env::var("APPDATA") {
            if !a.is_empty() {
                return PathBuf::from(a).join("fn-music");
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Ok(h) = std::env::var("HOME") {
            if !h.is_empty() {
                return PathBuf::from(h)
                    .join("Library")
                    .join("Application Support")
                    .join("fn-music");
            }
        }
    }

    #[cfg(target_os = "ios")]
    {
        // iOS 的 HOME 指向 App 沙箱根目录，Documents 里的文件会随 iTunes/iCloud 备份
        if let Ok(h) = std::env::var("HOME") {
            if !h.is_empty() {
                return PathBuf::from(h).join("Documents").join("fn-music");
            }
        }
    }

    #[cfg(target_os = "linux")]
    {
        if let Ok(x) = std::env::var("XDG_DATA_HOME") {
            if !x.is_empty() {
                return PathBuf::from(x).join("fn-music");
            }
        }
        if let Ok(h) = std::env::var("HOME") {
            if !h.is_empty() {
                return PathBuf::from(h).join(".local").join("share").join("fn-music");
            }
        }
    }

    // 兜底：当前工作目录（与旧代码取不到 APPDATA 时的行为一致）
    PathBuf::from(".").join("fn-music")
}
