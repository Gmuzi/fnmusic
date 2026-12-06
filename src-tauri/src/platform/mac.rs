//! macOS 实现。
//!
//! 状态：除媒体控制外都是可直接用的实现；媒体控制目前是**空实现**，
//! 因为要接 MPNowPlayingInfoCenter 需要 objc2 / cocoa 依赖，等真正在 mac 上编译时再补
//! （补齐点见 MacMedia 上的 TODO，接口与 Windows 一致，业务层不用改）。

use super::{AutoStart, MediaControl, ThreadPriority, UrlOpener};
use std::path::PathBuf;
use tauri::AppHandle;

/* ---------------- 媒体控制 ---------------- */

pub struct MacMedia;

impl MediaControl for MacMedia {
    fn init(&self, _app: AppHandle) {
        // TODO(mac): 用 MPNowPlayingInfoCenter::defaultCenter 建一个 now-playing 会话，
        // 并通过 MPRemoteCommandCenter 把 play/pause/next/prev 转成 tauri event 发回前端。
        // 需要 Cargo.toml 增加 objc2 + objc2-media-player（或 cocoa crate）。
    }
    fn set_now_playing(&self, _title: &str, _artist: &str) {
        // TODO(mac): MPNowPlayingInfoPropertyTitle / Artist 写入 info 字典
    }
    fn set_playing(&self, _playing: bool, _paused: bool) {
        // TODO(mac): MPNowPlayingInfoPropertyPlaybackRate = playing ? 1.0 : 0.0
    }
    fn set_position(&self, _pos: f64, _dur: f64) {
        // TODO(mac): MPNowPlayingInfoPropertyElapsedPlaybackTime / PlaybackDuration
    }
    fn clear(&self) {
        // TODO(mac): 清空 now-playing info
    }
}

pub static MEDIA: MacMedia = MacMedia;

/* ---------------- 开机自启 ---------------- */
// 做法与标准 mac 应用一致：写 ~/Library/LaunchAgents/com.fnmusic.app.plist，
// 登录时 launchd 会拉起；关闭则删文件并 unload。

fn plist_path() -> PathBuf {
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join("Library")
        .join("LaunchAgents")
        .join("com.fnmusic.app.plist")
}

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn plist_body(exe: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.fnmusic.app</string>
  <key>ProgramArguments</key>
  <array><string>{}</string></array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><false/>
</dict>
</plist>
"#,
        exe.replace('&', "&amp;").replace('<', "&lt;")
    )
}

pub struct MacAutoStart;

impl AutoStart for MacAutoStart {
    fn is_enabled(&self) -> bool {
        let p = plist_path();
        let want = exe_path();
        if want.is_empty() {
            return false;
        }
        match std::fs::read_to_string(&p) {
            Ok(s) => s.contains(&want),
            Err(_) => false,
        }
    }

    fn set_enabled(&self, on: bool) -> Result<(), String> {
        let p = plist_path();
        if on {
            let exe = exe_path();
            if exe.is_empty() {
                return Err("无法获取程序路径".into());
            }
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::write(&p, plist_body(&exe)).map_err(|e| e.to_string())?;
            let _ = std::process::Command::new("launchctl")
                .args(["load", "-w", &p.to_string_lossy()])
                .output();
            Ok(())
        } else {
            let _ = std::process::Command::new("launchctl")
                .args(["unload", "-w", &p.to_string_lossy()])
                .output();
            match std::fs::remove_file(&p) {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

pub static AUTOSTART: MacAutoStart = MacAutoStart;

/* ---------------- 线程优先级 ---------------- */

pub struct MacPriority;

impl ThreadPriority for MacPriority {
    /// macOS 没有 Windows 那种「节能节流」开关，进程级不用动；
    /// 真要压延迟可以在播放前调 `caffeinate -i` 或设置 QoS，先保持无操作。
    fn tune_process(&self) {}

    /// TODO(mac): 可用 pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE, 0)
    /// 把音频回调线程提到 user-interactive，需 libc 依赖；目前 CoreAudio 默认给的是 realtime 线程，
    /// 实测通常已经够用，先不引入额外依赖。
    fn boost_audio_thread(&self) {}
}

pub static PRIORITY: MacPriority = MacPriority;

/* ---------------- 打开链接 ---------------- */

pub struct MacOpener;

impl UrlOpener for MacOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        match std::process::Command::new("open").arg(url).spawn() {
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub static OPENER: MacOpener = MacOpener;
