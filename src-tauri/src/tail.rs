/* =========================================================================
 * 尾部静音检测（RMS 包络）
 * 很多 FLAC 结尾带 1~10 秒静音或录音室残留噪声。按文件时长硬切，
 * 会在静音里空转，听感就是"上一首早就唱完了，下一首还不来"。
 * 这里从结尾往前扫 RMS，找到最后一个真正有声音的窗口，
 * 把无缝切换点锚在那里（切换时剩的只是静音，切掉完全听不出来）。
 *
 * 结果按 src 缓存到 %APPDATA%\fn-music\tail.json，同曲第二次直接查表。
 * ========================================================================= */

use crate::audio::SymphoniaSource;
use rodio::Source;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static MAP: OnceLock<Mutex<HashMap<String, f64>>> = OnceLock::new();

fn map() -> &'static Mutex<HashMap<String, f64>> {
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_path() -> PathBuf {
    crate::platform::data_dir().join("tail.json")
}

/// 启动时把上次的分析结果读回内存
pub fn init() {
    let raw = std::fs::read_to_string(cache_path()).unwrap_or_default();
    if raw.trim().is_empty() {
        return;
    }
    if let Ok(serde_json::Value::Object(o)) = serde_json::from_str::<serde_json::Value>(&raw) {
        if let Ok(mut m) = map().lock() {
            for (k, v) in o {
                if let Some(f) = v.as_f64() {
                    m.insert(k, f);
                }
            }
        }
    }
}

fn persist() {
    let snap = match map().lock() {
        Ok(m) => m.clone(),
        Err(e) => e.into_inner().clone(),
    };
    let mut o = serde_json::Map::new();
    for (k, v) in snap {
        o.insert(k, serde_json::json!(v));
    }
    let _ = std::fs::write(cache_path(), serde_json::Value::Object(o).to_string());
}

/// 查表：已知返回尾部静音秒数，未知返回 0（按原样播完）
pub fn of(src: &str) -> f64 {
    match map().lock() {
        Ok(m) => m.get(src).copied().unwrap_or(0.0),
        Err(e) => e.into_inner().get(src).copied().unwrap_or(0.0),
    }
}

pub fn known(src: &str) -> bool {
    match map().lock() {
        Ok(m) => m.contains_key(src),
        Err(e) => e.into_inner().contains_key(src),
    }
}

fn remember(src: &str, v: f64) {
    if let Ok(mut m) = map().lock() {
        m.insert(src.to_string(), v);
    }
    persist();
}

/// 后台算一首，不阻塞播放线程
pub fn analyze_async(src: String) {
    if src.is_empty() || known(&src) {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(t) = analyze(&src) {
            remember(&src, t);
        }
    });
}

/// 真正的分析：只在最后 25 秒里找能量边界
pub fn analyze(src: &str) -> Result<f64, String> {
    let (reader, total, ext) = crate::player::open_reader(src)?;
    // 先拿到总时长（不 seek，只读头）
    let (probe, dur) = SymphoniaSource::open(reader, total, ext.as_deref(), 0.0)?;
    drop(probe);
    if dur < 4.0 {
        return Ok(0.0);
    }
    let from = (dur - 25.0).max(0.0);
    let (reader2, total2, ext2) = crate::player::open_reader(src)?;
    let (mut source, _d) = SymphoniaSource::open(reader2, total2, ext2.as_deref(), from)?;

    let sr = source.sample_rate().max(8000) as f64;
    let ch = source.channels().max(1) as usize;
    let win = (sr * 0.1) as usize * ch; // 100ms 窗口（按样本数，含声道）

    let mut last_good_end = 0.0f64;
    let mut acc = 0.0f64;
    let mut n = 0usize;
    let mut frames = 0usize;
    let mut win_index = 0usize;

    for s in source.by_ref() {
        acc += (s as f64) * (s as f64);
        n += 1;
        if n >= win {
            let rms = (acc / n as f64).sqrt();
            win_index += 1;
            let end_secs = from + (win_index as f64) * 0.1;
            if rms > 0.0035 {
                last_good_end = end_secs;
            }
            acc = 0.0;
            n = 0;
            frames += 1;
            if end_secs > dur + 0.5 {
                break;
            }
        }
    }
    // 不足一个窗口的尾巴也算进去
    if n > 0 {
        let rms = (acc / n as f64).sqrt();
        if rms > 0.0035 {
            last_good_end = dur;
        }
    }
    let _ = frames;
    if last_good_end <= 0.0 {
        // 整段都是静音（极少见）：别乱切，交回原样播放
        return Ok(0.0);
    }
    let tail = (dur - last_good_end).max(0.0);
    Ok(tail.min(25.0))
}
