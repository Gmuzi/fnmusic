//! 省流：把曲库里的原始音频预转成 128k AAC，落盘缓存后按普通静态文件返回。
//!
//! 为什么不是实时转码：转码流没有固定长度，浏览器 seek 就断；首包还要等编码器预热。
//! 音乐播放器必须能拖进度条，所以只能"先转好、存成文件、支持 Range"。
//!
//! 缓存文件：`<transcode_dir>/<md5(歌曲相对路径)>_aac128.m4a`
//! 失败标记：同名 `.failed`（坏文件不反复重试）

use md5::{Digest, Md5};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use tokio::sync::Semaphore;

#[derive(Clone)]
pub struct Transcode {
    pub dir: PathBuf,
    ffmpeg: String,
    max_bytes: u64,
    /// 同时转码的数量。NAS 的 CPU 很弱，默认只开 2 路，多的排队。
    sem: Arc<Semaphore>,
}

fn env_u64(key: &str, default: u64) -> u64 {
    std::env::var(key)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|v| *v > 0)
        .unwrap_or(default)
}

impl Transcode {
    /// 目录默认跟数据库同级的 `transcode/`（容器里就是 /data/transcode），可用 FNM_TRANSCODE 覆盖。
    pub fn new(db_path: &str) -> Self {
        let dir = std::env::var("FNM_TRANSCODE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let p = Path::new(db_path);
                let parent = p.parent().filter(|d| !d.as_os_str().is_empty());
                match parent {
                    Some(d) => d.join("transcode"),
                    None => PathBuf::from("transcode"),
                }
            });
        let _ = std::fs::create_dir_all(&dir);
        let conc = env_u64("FNM_TRANSCODE_CONC", 2).min(8) as usize;
        Transcode {
            dir,
            ffmpeg: std::env::var("FNM_FFMPEG").unwrap_or_else(|_| "ffmpeg".into()),
            max_bytes: env_u64("FNM_TRANSCODE_MAX_MB", 5120) * 1024 * 1024,
            sem: Arc::new(Semaphore::new(conc)),
        }
    }

    fn key(url: &str) -> String {
        format!("{:x}", Md5::digest(url.as_bytes()))
    }

    fn usable(p: &Path) -> bool {
        std::fs::metadata(p).map(|m| m.len() > 1024).unwrap_or(false)
    }

    /// 已经有可用缓存（预热用来跳过，不用真的转一遍）
    pub fn cached(&self, url: &str) -> bool {
        Self::usable(&self.dir.join(format!("{}_aac128.m4a", Self::key(url))))
    }

    /// 已经判过"转不出来"，不会再试
    pub fn failed_mark(&self, url: &str) -> bool {
        self.dir
            .join(format!("{}_aac128.failed", Self::key(url)))
            .exists()
    }

    /// 缓存目录现状：(文件数, 字节数)。给设置页显示"已占多少"。
    pub fn stats(&self) -> (u64, u64) {
        let mut n = 0u64;
        let mut bytes = 0u64;
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for e in rd.flatten() {
                if let Ok(m) = e.metadata() {
                    if m.is_file() {
                        n += 1;
                        bytes += m.len();
                    }
                }
            }
        }
        (n, bytes)
    }

    /// 拿到 128k AAC 缓存文件路径；转不出来（ffmpeg 缺失 / 源文件损坏）返回 None，调用方回退原始流。
    pub async fn ensure(&self, src: &Path, url: &str) -> Option<PathBuf> {
        let key = Self::key(url);
        let dest = self.dir.join(format!("{}_aac128.m4a", key));
        let bad = self.dir.join(format!("{}_aac128.failed", key));
        if Self::usable(&dest) {
            return Some(dest);
        }
        if bad.exists() {
            return None;
        }
        if !src.is_file() {
            return None;
        }
        // 拿到许可才开转，排队期间别人可能已经转完了，所以再查一次
        let _permit = self.sem.acquire().await.ok()?;
        if Self::usable(&dest) {
            return Some(dest);
        }

        // 同一个 key 并发转码时不能共用临时文件，否则互相覆盖
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = self
            .dir
            .join(format!("{}.{}.{}.part", key, std::process::id(), seq));
        let ffmpeg = self.ffmpeg.clone();
        let src_c = src.to_path_buf();
        let tmp_c = tmp.clone();
        // 超时由 run_ffmpeg 内部负责：到点主动 kill 子进程再返回。
        // 这里不再套 tokio::time::timeout —— 那样超时只是放弃等待，
        // ffmpeg 还在跑、临时文件还在写、Semaphore 许可却已经还回去了。
        let deadline = std::time::Duration::from_secs(90);
        let job = tokio::task::spawn_blocking(move || run_ffmpeg(&ffmpeg, &src_c, &tmp_c, deadline));
        let ok = match job.await {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                tracing::warn!("转码失败 {}: {}", src.display(), e);
                false
            }
            Err(e) => {
                tracing::warn!("转码线程异常 {}: {}", src.display(), e);
                false
            }
        };

        if !ok {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::write(&bad, b"1");
            return None;
        }
        if std::fs::rename(&tmp, &dest).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return None;
        }
        tracing::info!("转码完成 {} -> {}", url, dest.display());
        self.spawn_cleanup();
        Some(dest)
    }

    /// 超过上限就按最久未访问删起。放后台跑，不挡播放。
    fn spawn_cleanup(&self) {
        let dir = self.dir.clone();
        let max = self.max_bytes;
        tokio::task::spawn_blocking(move || {
            let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
            let rd = match std::fs::read_dir(&dir) {
                Ok(r) => r,
                Err(_) => return,
            };
            let mut total = 0u64;
            for e in rd.flatten() {
                let p = e.path();
                let md = match e.metadata() {
                    Ok(m) if m.is_file() => m,
                    _ => continue,
                };
                let at = md
                    .accessed()
                    .or_else(|_| md.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                total += md.len();
                files.push((p, md.len(), at));
            }
            if total <= max {
                return;
            }
            files.sort_by_key(|(_, _, at)| *at);
            for (p, len, _) in files {
                if total <= max {
                    break;
                }
                if std::fs::remove_file(&p).is_ok() {
                    total = total.saturating_sub(len);
                }
            }
        });
    }
}

fn run_ffmpeg(
    ffmpeg: &str,
    src: &Path,
    out: &Path,
    deadline: std::time::Duration,
) -> Result<(), String> {
    use std::io::Read;
    use std::process::Stdio;

    let mut cmd = Command::new(ffmpeg);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-y")
        .arg("-i")
        .arg(src)
        .arg("-vn")
        .arg("-c:a")
        .arg("aac")
        .arg("-b:a")
        .arg("128k")
        .arg("-ac")
        .arg("2")
        .arg("-ar")
        .arg("44100")
        // moov 放到文件头，浏览器不用下完整个文件就能开播
        .arg("-movflags")
        .arg("+faststart")
        .arg("-f")
        .arg("mp4")
        .arg(out)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 ffmpeg 失败：{}", e))?;

    // 边跑边把 stderr 读完，防止管道写满把子进程卡死
    let mut reader = child.stderr.take().map(|mut err| {
        std::thread::spawn(move || {
            let mut buf = String::new();
            let _ = err.read_to_string(&mut buf);
            buf
        })
    });

    let started = std::time::Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let msg = reader.take().and_then(|h| h.join().ok()).unwrap_or_default();
                if status.success() {
                    return Ok(());
                }
                let brief: String = msg.trim().chars().take(300).collect();
                return Err(if brief.is_empty() { "ffmpeg 退出异常".to_string() } else { brief });
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = reader.take() {
                    let _ = h.join();
                }
                return Err(format!("等待 ffmpeg 失败：{}", e));
            }
        }
        if started.elapsed() >= deadline {
            // 真的杀掉，别留僵尸进程继续吃 CPU、继续写临时文件
            let _ = child.kill();
            let _ = child.wait();
            if let Some(h) = reader.take() {
                let _ = h.join();
            }
            return Err(format!("ffmpeg 超时（{}s）已终止", deadline.as_secs()));
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
}
