//! Linux 实现。
//!
//! 状态：自启动与打开链接是可直接用的实现；媒体控制目前是**空实现**，
//! 接入 MPRIS 需要 zbus（D-Bus）依赖，等真在 Linux 上编译时再补（补齐点见 LinuxMedia 的 TODO）。

use super::{AutoStart, MediaControl, ThreadPriority, UrlOpener};
use std::path::PathBuf;
use tauri::AppHandle;

/* ---------------- 媒体控制 ---------------- */

pub struct LinuxMedia;

impl MediaControl for LinuxMedia {
    fn init(&self, _app: AppHandle) {
        // TODO(linux): 起一个 zbus 连接，注册 org.mpris.MediaPlayer2.fnmusic 与
        // org.mpris.MediaPlayer2.Player 接口（Play/Pause/Next/Previous/Seek），
        // 并把 PropertiesChanged 发回前端。需要 Cargo.toml 增加 zbus。
    }
    fn set_now_playing(&self, _title: &str, _artist: &str) {
        // TODO(linux): 更新 MPRIS Metadata（xesam:title / xesam:artist / mpris:length）
    }
    fn set_playing(&self, _playing: bool, _paused: bool) {
        // TODO(linux): 更新 MPRIS PlaybackStatus（Playing / Paused / Stopped）
    }
    fn set_position(&self, _pos: f64, _dur: f64) {
        // TODO(linux): 更新 MPRIS Position 并定期发 Seeked
    }
    fn clear(&self) {
        // TODO(linux): PlaybackStatus = Stopped
    }
}

pub static MEDIA: LinuxMedia = LinuxMedia;

/* ---------------- 开机自启 ---------------- */
// 按 XDG 规范写 ~/.config/autostart/fnmusic.desktop，GNOME/KDE/XFCE 都认。

fn desktop_path() -> PathBuf {
    let base = std::env::var("XDG_CONFIG_HOME").unwrap_or_else(|_| {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        format!("{}/.config", home)
    });
    PathBuf::from(base).join("autostart").join("fnmusic.desktop")
}

fn exe_path() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn desktop_body(exe: &str) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=FnMusic\nComment=飞牛云音乐播放器\nExec={}\nTerminal=false\nX-GNOME-Autostart-enabled=true\n",
        exe
    )
}

pub struct LinuxAutoStart;

impl AutoStart for LinuxAutoStart {
    fn is_enabled(&self) -> bool {
        let want = exe_path();
        if want.is_empty() {
            return false;
        }
        match std::fs::read_to_string(desktop_path()) {
            Ok(s) => s.lines().any(|l| l.starts_with("Exec=") && l.contains(&want)),
            Err(_) => false,
        }
    }

    fn set_enabled(&self, on: bool) -> Result<(), String> {
        let p = desktop_path();
        if on {
            let exe = exe_path();
            if exe.is_empty() {
                return Err("无法获取程序路径".into());
            }
            if let Some(dir) = p.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            std::fs::write(&p, desktop_body(&exe)).map_err(|e| e.to_string())
        } else {
            match std::fs::remove_file(&p) {
                Ok(_) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.to_string()),
            }
        }
    }
}

pub static AUTOSTART: LinuxAutoStart = LinuxAutoStart;

/* ---------------- 线程优先级 ---------------- */

pub struct LinuxPriority;

impl ThreadPriority for LinuxPriority {
    /// Linux 桌面默认不做 EcoQoS 那种节流，进程级不用动。
    fn tune_process(&self) {}

    /// TODO(linux): 提到实时调度需要 sched_setscheduler(SCHED_FIFO) 或 rtkit 授权，
    /// 需要 libc 依赖 + 失败要能静默降级，先不引入。
    fn boost_audio_thread(&self) {}
}

pub static PRIORITY: LinuxPriority = LinuxPriority;

/* ---------------- 打开链接 ---------------- */

pub struct LinuxOpener;

impl UrlOpener for LinuxOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        // xdg-open 是各发行版通用入口；拿不到就退到 gio
        match std::process::Command::new("xdg-open").arg(url).spawn() {
            Ok(_) => Ok(()),
            Err(_) => match std::process::Command::new("gio")
                .args(["open", url])
                .spawn()
            {
                Ok(_) => Ok(()),
                Err(e) => Err(e.to_string()),
            },
        }
    }
}

pub static OPENER: LinuxOpener = LinuxOpener;
