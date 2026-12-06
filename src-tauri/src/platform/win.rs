//! Windows 实现（行为与重构前完全一致，只是换了个入口）。
//! - 媒体控制：委托 src/smtc.rs（WinRT SystemMediaTransportControls）
//! - 自启动：HKCU\Software\Microsoft\Windows\CurrentVersion\Run
//! - 线程优先级：HIGH_PRIORITY_CLASS + 关 EcoQoS + timeBeginPeriod(1) + MMCSS "Pro Audio"
//! - 打开链接：rundll32 url.dll,FileProtocolHandler（不弹黑窗）

use super::{AutoStart, MediaControl, ThreadPriority, UrlOpener};
use tauri::AppHandle;

/* ---------------- 媒体控制 ---------------- */

pub struct WindowsMedia;

impl MediaControl for WindowsMedia {
    fn init(&self, app: AppHandle) {
        crate::smtc::init(app);
    }
    fn set_now_playing(&self, title: &str, artist: &str) {
        crate::smtc::set_now_playing(title, artist);
    }
    fn set_playing(&self, playing: bool, paused: bool) {
        crate::smtc::set_playing(playing, paused);
    }
    fn set_position(&self, pos: f64, dur: f64) {
        crate::smtc::set_position(pos, dur);
    }
    fn clear(&self) {
        crate::smtc::clear();
    }
}

pub static MEDIA: WindowsMedia = WindowsMedia;

/* ---------------- 开机自启 ---------------- */

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_NAME: &str = "FnMusic";

fn exe_value() -> String {
    match std::env::current_exe() {
        Ok(p) => format!("\"{}\"", p.to_string_lossy()),
        Err(_) => String::new(),
    }
}

pub struct WindowsAutoStart;

impl AutoStart for WindowsAutoStart {
    fn is_enabled(&self) -> bool {
        let want = exe_value();
        if want.is_empty() {
            return false;
        }
        match reg::read(RUN_KEY, RUN_NAME) {
            Some(v) => v.trim().eq_ignore_ascii_case(want.trim()),
            None => false,
        }
    }

    fn set_enabled(&self, on: bool) -> Result<(), String> {
        if on {
            let v = exe_value();
            if v.is_empty() {
                return Err("无法获取程序路径".into());
            }
            reg::write(RUN_KEY, RUN_NAME, &v)
        } else {
            reg::delete(RUN_KEY, RUN_NAME)
        }
    }
}

pub static AUTOSTART: WindowsAutoStart = WindowsAutoStart;

mod reg {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
        HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open(key: &str, write: bool) -> Option<HKEY> {
        let k = wide(key);
        let mut h = HKEY::default();
        let access = if write { KEY_READ | KEY_SET_VALUE } else { KEY_READ };
        let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), 0, access, &mut h) };
        if rc == ERROR_SUCCESS {
            Some(h)
        } else {
            None
        }
    }

    pub fn read(key: &str, name: &str) -> Option<String> {
        let h = open(key, false)?;
        let n = wide(name);
        let mut ty = REG_SZ;
        let mut len: u32 = 0;
        let rc = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(n.as_ptr()),
                None,
                Some(&mut ty as *mut _),
                None,
                Some(&mut len as *mut u32),
            )
        };
        if rc != ERROR_SUCCESS || len == 0 {
            unsafe {
                let _ = RegCloseKey(h);
            }
            return None;
        }
        let mut buf = vec![0u8; len as usize + 2];
        let mut got = len;
        let rc2 = unsafe {
            RegQueryValueExW(
                h,
                PCWSTR(n.as_ptr()),
                None,
                Some(&mut ty as *mut _),
                Some(buf.as_mut_ptr()),
                Some(&mut got as *mut u32),
            )
        };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if rc2 != ERROR_SUCCESS {
            return None;
        }
        let u16s: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|c| *c != 0)
            .collect();
        Some(String::from_utf16_lossy(&u16s))
    }

    pub fn write(key: &str, name: &str, value: &str) -> Result<(), String> {
        let h = open(key, true).ok_or_else(|| "无法打开注册表键".to_string())?;
        let n = wide(name);
        let v = wide(value);
        let bytes: &[u8] =
            unsafe { std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2) };
        let rc = unsafe { RegSetValueExW(h, PCWSTR(n.as_ptr()), 0, REG_SZ, Some(bytes)) };
        unsafe {
            let _ = RegCloseKey(h);
        }
        if rc == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("写注册表失败：{:?}", rc))
        }
    }

    pub fn delete(key: &str, name: &str) -> Result<(), String> {
        let h = open(key, true).ok_or_else(|| "无法打开注册表键".to_string())?;
        let n = wide(name);
        let rc = unsafe { RegDeleteValueW(h, PCWSTR(n.as_ptr())) };
        unsafe {
            let _ = RegCloseKey(h);
        }
        // 键本来就不存在也算成功
        let _ = rc;
        Ok(())
    }
}

/* ---------------- 线程优先级 ---------------- */

pub struct WindowsPriority;

impl ThreadPriority for WindowsPriority {
    /// 让音频线程别被系统"节能"卡脖子：提进程优先级、关 EcoQoS 节流、定时器精度 1ms
    fn tune_process(&self) {
        #[link(name = "winmm")]
        extern "system" {
            fn timeBeginPeriod(period: u32) -> u32;
        }
        unsafe {
            let _ = timeBeginPeriod(1);
        }
        use windows::Win32::System::Threading::{
            GetCurrentProcess, SetPriorityClass, SetProcessInformation, HIGH_PRIORITY_CLASS,
            PROCESS_POWER_THROTTLING_CURRENT_VERSION, PROCESS_POWER_THROTTLING_EXECUTION_SPEED,
            PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION, PROCESS_POWER_THROTTLING_STATE,
            ProcessPowerThrottling,
        };
        unsafe {
            let h = GetCurrentProcess();
            let _ = SetPriorityClass(h, HIGH_PRIORITY_CLASS);
            let mut st = PROCESS_POWER_THROTTLING_STATE {
                Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
                ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED
                    | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
                StateMask: 0,
            };
            let _ = SetProcessInformation(
                h,
                ProcessPowerThrottling,
                &mut st as *mut _ as *const core::ffi::c_void,
                std::mem::size_of::<PROCESS_POWER_THROTTLING_STATE>() as u32,
            );
        }
    }

    /// 把当前音频回调线程挂进 MMCSS 的 "Pro Audio" 任务，receive 到更高调度优先级
    fn boost_audio_thread(&self) {
        #[link(name = "avrt")]
        extern "system" {
            fn AvSetMmThreadCharacteristicsW(name: *const u16, idx: *mut u32) -> isize;
        }
        let task: Vec<u16> = "Pro Audio\0".encode_utf16().collect();
        let mut idx: u32 = 0;
        unsafe {
            let _ = AvSetMmThreadCharacteristicsW(task.as_ptr(), &mut idx);
        }
    }
}

pub static PRIORITY: WindowsPriority = WindowsPriority;

/* ---------------- 打开链接 ---------------- */

pub struct WindowsOpener;

impl UrlOpener for WindowsOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        match std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", url])
            .creation_flags(0x08000000) // CREATE_NO_WINDOW：别闪黑框
            .spawn()
        {
            Ok(_) => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub static OPENER: WindowsOpener = WindowsOpener;
