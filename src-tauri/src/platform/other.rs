//! 其他平台（FreeBSD 等）的兜底实现：全部空转，保证能编过、能跑，只是没有系统集成。

use super::{AutoStart, MediaControl, ThreadPriority, UrlOpener};
use tauri::AppHandle;

pub struct NoMedia;
impl MediaControl for NoMedia {
    fn init(&self, _app: AppHandle) {}
    fn set_now_playing(&self, _title: &str, _artist: &str) {}
    fn set_playing(&self, _playing: bool, _paused: bool) {}
    fn set_position(&self, _pos: f64, _dur: f64) {}
    fn clear(&self) {}
}
pub static MEDIA: NoMedia = NoMedia;

pub struct NoAutoStart;
impl AutoStart for NoAutoStart {
    fn is_enabled(&self) -> bool {
        false
    }
    fn set_enabled(&self, _on: bool) -> Result<(), String> {
        Err(format!("当前平台（{}）暂不支持开机自启", super::OS))
    }
}
pub static AUTOSTART: NoAutoStart = NoAutoStart;

pub struct NoPriority;
impl ThreadPriority for NoPriority {
    fn tune_process(&self) {}
    fn boost_audio_thread(&self) {}
}
pub static PRIORITY: NoPriority = NoPriority;

pub struct NoOpener;
impl UrlOpener for NoOpener {
    fn open(&self, _url: &str) -> Result<(), String> {
        Err(format!("当前平台（{}）暂不支持打开链接", super::OS))
    }
}
pub static OPENER: NoOpener = NoOpener;
