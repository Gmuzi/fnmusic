//! 后台预热：把整库按 128k AAC 预转一遍，让"省流"模式下第一耳朵就是缓存命中。
//!
//! 为什么放服务端：桌面端/网页端预热要先把成品从 NAS 拉下来再丢掉，白白吃掉上行带宽
//! （800 首 × 4.4MB ≈ 3.5GB 上行）。在服务端转，只有一次 ffmpeg 的 CPU 成本。
//!
//! 并发不自己开：所有转码都走 `Transcode::ensure`，共用同一把信号量（FNM_TRANSCODE_CONC），
//! 预热只是"把任务提前喂给那把信号量"，和正常点播抢同一个队列，不会把 NAS 打死。

use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 预热任务的全局状态。字段都是原子量，快照随时可读，不需要加锁。
pub struct Prewarm {
    pub running: AtomicBool,
    pub cancel: AtomicBool,
    pub total: AtomicU64,
    pub done: AtomicU64,
    pub ok: AtomicU64,
    /// 启动时就已经有缓存，直接跳过
    pub skip: AtomicU64,
    pub fail: AtomicU64,
    pub started: AtomicU64,
    pub finished: AtomicU64,
    /// 当前在转的曲目（只用于界面显示）
    cur: Mutex<String>,
}

impl Prewarm {
    pub fn new() -> Self {
        Prewarm {
            running: AtomicBool::new(false),
            cancel: AtomicBool::new(false),
            total: AtomicU64::new(0),
            done: AtomicU64::new(0),
            ok: AtomicU64::new(0),
            skip: AtomicU64::new(0),
            fail: AtomicU64::new(0),
            started: AtomicU64::new(0),
            finished: AtomicU64::new(0),
            cur: Mutex::new(String::new()),
        }
    }

    /// 抢占启动权。已经在跑就返回 false，调用方直接回当前进度（幂等，重复点不叠加任务）。
    pub fn try_start(&self, total: usize) -> bool {
        if self.running.swap(true, Ordering::SeqCst) {
            return false;
        }
        self.cancel.store(false, Ordering::SeqCst);
        self.total.store(total as u64, Ordering::SeqCst);
        self.done.store(0, Ordering::SeqCst);
        self.ok.store(0, Ordering::SeqCst);
        self.skip.store(0, Ordering::SeqCst);
        self.fail.store(0, Ordering::SeqCst);
        self.started.store(now_ms(), Ordering::SeqCst);
        self.finished.store(0, Ordering::SeqCst);
        self.set_cur("");
        true
    }

    pub fn finish(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.finished.store(now_ms(), Ordering::SeqCst);
        self.set_cur("");
    }

    pub fn set_cur(&self, s: &str) {
        if let Ok(mut g) = self.cur.lock() {
            g.clear();
            g.push_str(s);
        }
    }

    pub fn snapshot(&self) -> Value {
        let total = self.total.load(Ordering::SeqCst);
        let done = self.done.load(Ordering::SeqCst);
        let running = self.running.load(Ordering::SeqCst);
        let started = self.started.load(Ordering::SeqCst);
        let finished = self.finished.load(Ordering::SeqCst);
        let cur = self.cur.lock().map(|g| g.clone()).unwrap_or_default();
        json!({
            "ok": true,
            "running": running,
            "total": total,
            "done": done,
            "left": total.saturating_sub(done),
            "ok_count": self.ok.load(Ordering::SeqCst),
            "skip_count": self.skip.load(Ordering::SeqCst),
            "fail_count": self.fail.load(Ordering::SeqCst),
            "percent": if total == 0 { 0 } else { (done * 100 / total).min(100) },
            "current": cur,
            "started_at": started,
            "finished_at": finished,
            "elapsed_ms": if started == 0 { 0 } else { now_ms().saturating_sub(started) },
        })
    }
}
