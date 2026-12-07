use crate::audio::SymphoniaSource;
use crate::cfg;
use crate::dav;
use rodio::{OutputStream, OutputStreamHandle, Sink};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub trait ReadSeek: Read + Seek + Send + Sync {}
impl<T: Read + Seek + Send + Sync> ReadSeek for T {}

/// 歌曲 id：与桌面端入库、服务端扫描保持同一算法 —— md5(url) 前 16 位
pub fn md5_16(s: &str) -> String {
    let d = md5::compute(s.as_bytes());
    format!("{:x}", d)[..16].to_string()
}

// ---------------------------------------------------------------------------
// 无缝切歌开关
// ---------------------------------------------------------------------------
/// 无缝切歌（预载下一首 + 收尾交接）的运行时开关。
/// 播放条上的按钮改它，引擎循环每圈读一次，无需重启播放。
/// 关掉之后行为退化成"一首放完再开下一首"，中间会有 NAS 取流的空档。
/// 三种接法：0 关 / 1 硬接 / 2 交叉淡化。
/// 硬接 = 下一首提前静音起好，到「尾部静音起点」那一刻直接换成满音量，
/// 两首不重叠、也没有取流空档；淡化 = 两首叠着过去。
static SWITCH_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);
pub const SW_OFF: u8 = 0;
pub const SW_HARD: u8 = 1;
pub const SW_FADE: u8 = 2;

pub fn set_switch_mode(m: u8) -> u8 {
    let v = match m {
        SW_OFF => SW_OFF,
        SW_HARD => SW_HARD,
        _ => SW_FADE,
    };
    SWITCH_MODE.store(v, std::sync::atomic::Ordering::Relaxed);
    v
}

pub fn switch_mode() -> u8 {
    SWITCH_MODE.load(std::sync::atomic::Ordering::Relaxed)
}

/// 老接口：true 当成淡化，false 当成关（跨设备同步的 gapless 布尔还走这里）
pub fn set_gapless(on: bool) {
    set_switch_mode(if on { SW_FADE } else { SW_OFF });
}

// 交叉淡化时长（毫秒）：前端按两首歌的过渡评分下发，音频线程只读。
// 下限放到 0：0 表示「不要淡化」，硬接模式靠这一档。
static FADE_MS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(3200);

pub fn set_fade_ms(ms: u32) {
    FADE_MS.store(ms.min(12000), std::sync::atomic::Ordering::Relaxed);
}

pub fn fade_secs() -> f64 {
    FADE_MS.load(std::sync::atomic::Ordering::Relaxed) as f64 / 1000.0
}

pub fn gapless() -> bool {
    switch_mode() != SW_OFF
}

// ---------------------------------------------------------------------------
// WebDAV 流式读取器：按块 Range 请求 + 本地缓存，支持 Seek（拖动进度必需）// ---------------------------------------------------------------------------
/// 后台预读线程的共享窗口：base 是窗口起点，data 是从 base 起连续的字节
struct RingState {
    base: u64,
    data: Vec<u8>,
    eof: bool,
    err: Option<String>,
}

/// 服务端专用的 HTTP 客户端：把 cloud.baseUrl 的域名解析到内网 IP（lanIp），
/// 这样 TLS 仍按域名校验证书，但流量不出局域网 —— 拖动进度时少掉两百多毫秒往返。
fn cloud_client() -> &'static reqwest::blocking::Client {
    static C: std::sync::OnceLock<reqwest::blocking::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        let mut b = reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10));
        if let Some(c) = cfg::read().cloud() {
            if !c.lan_ip.trim().is_empty() {
                if let Ok(u) = reqwest::Url::parse(&c.base_url) {
                    let host = u.host_str().unwrap_or("").to_string();
                    let port = u.port_or_known_default().unwrap_or(8787);
                    if let (false, Ok(ip)) = (host.is_empty(), c.lan_ip.trim().parse::<std::net::IpAddr>()) {
                        if let Ok(addr) = format!("{}:{}", ip, port).parse::<std::net::SocketAddr>() {
                            b = b.resolve(&host, addr);
                        }
                    }
                }
            }
        }
        b.build().expect("build cloud client")
    })
}

fn request_range(
    url: &str,
    auth: Option<&str>,
    start: u64,
    end: u64,
    cli: &reqwest::blocking::Client,
) -> Result<reqwest::blocking::Response, String> {
    let mut rb = cli
        .get(url)
        .header("Range", format!("bytes={}-{}", start, end));
    if let Some(a) = auth {
        rb = rb.header("Authorization", a.to_string());
    }
    let resp = rb.send().map_err(|e| {
        if e.is_timeout() {
            "音频流请求超时".to_string()
        } else if e.is_connect() {
            "无法连接音频服务器".to_string()
        } else {
            e.to_string()
        }
    })?;
    if resp.status().as_u16() >= 400 {
        return Err(format!("音频流返回状态 {}", resp.status()));
    }
    Ok(resp)
}

// ---------------------------------------------------------------------------
// 后台预读线程：持续把网络数据灌进 4MB 窗口，解码线程只从内存取，不等网络
// ---------------------------------------------------------------------------
fn prefetch_loop(
    url: String,
    auth: Option<String>,
    total: u64,
    cap: u64,
    ring: Arc<(Mutex<RingState>, std::sync::Condvar)>,
    closed: Arc<std::sync::atomic::AtomicBool>,
    cli: &'static reqwest::blocking::Client,
) {
    use std::sync::atomic::Ordering;
    let mut resp: Option<reqwest::blocking::Response> = None;
    // resp_pos = 当前这条连接下一个字节的绝对偏移。只要它还等于 start 就一直复用同一条连接，
    // 不再每块重新握手（NAS 是 https，每条新连接要重做 TLS，固定多出 ~100ms）。
    let mut resp_pos: u64 = u64::MAX;
    loop {
        if closed.load(Ordering::Relaxed) {
            return;
        }
        let (start, room) = {
            let g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
            (g.base + g.data.len() as u64, cap.saturating_sub(g.data.len() as u64))
        };
        if room == 0 {
            let g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
            let _ = ring.1.wait_timeout(g, Duration::from_millis(150));
            continue;
        }
        if total > 0 && start >= total {
            let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
            g.eof = true;
            drop(g);
            ring.1.notify_all();
            std::thread::sleep(Duration::from_millis(200));
            continue;
        }
        // 拖动过：窗口起点和连接读到的位置对不上，这条连接作废
        if resp.is_some() && resp_pos != start {
            resp = None;
        }
        if resp.is_none() {
            let end = if total > start {
                total - 1
            } else {
                start + cap - 1
            };
            match request_range(&url, auth.as_deref(), start, end, cli) {
                Ok(r) => {
                    resp = Some(r);
                    resp_pos = start;
                }
                Err(e) => {
                    let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
                    if g.base == start || g.data.len() as u64 <= cap {
                        g.err = Some(e);
                    }
                    drop(g);
                    ring.1.notify_all();
                    std::thread::sleep(Duration::from_millis(400));
                    continue;
                }
            }
        }
        let want = std::cmp::min(room, 1024 * 1024) as usize;
        let mut tmp = vec![0u8; want];
        // 这里是环形缓冲的预取线程：任何一步失败都只是"这一轮没取到数据"，
        // 绝不能 unwrap —— 一旦 panic，整个预取线程死掉，这首歌就永远卡在开头。
        let mut body = match resp.take() {
            Some(r) => r,
            None => {
                if total > 0 && start >= total {
                    let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
                    g.eof = true;
                    drop(g);
                    ring.1.notify_all();
                }
                continue;
            }
        };
        let n = match body.read(&mut tmp) {
            Ok(0) => {
                if total > 0 && start >= total {
                    let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
                    g.eof = true;
                    drop(g);
                    ring.1.notify_all();
                }
                continue;
            }
            Ok(n) => n,
            Err(e) => {
                let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
                g.err = Some(e.to_string());
                drop(g);
                ring.1.notify_all();
                std::thread::sleep(Duration::from_millis(400));
                continue;
            }
        };
        {
            let mut g = ring.0.lock().unwrap_or_else(|e| e.into_inner());
            let expect = g.base + g.data.len() as u64;
            if expect == start {
                g.data.extend_from_slice(&tmp[..n]);
                g.err = None;
                resp_pos = start + n as u64;
                // 数据没被丢弃：连接留着下一轮继续读
                resp = Some(body);
            } else {
                // 期间发生了拖动，这批数据已过期，丢掉重来
                resp = None;
            }
        }
        ring.1.notify_all();
    }
}

pub struct RangeReader {
    url: String,
    auth: Option<String>,
    total: u64,
    pos: u64,
    cap: u64,
    cli: &'static reqwest::blocking::Client,
    ring: Arc<(Mutex<RingState>, std::sync::Condvar)>,
    closed: Arc<std::sync::atomic::AtomicBool>,
}

impl RangeReader {
    pub fn new(
        url: String,
        auth: Option<String>,
        cli: &'static reqwest::blocking::Client,
    ) -> Result<Self, String> {
        let mut r = RangeReader {
            url,
            auth,
            total: 0,
            pos: 0,
            cap: 4 * 1024 * 1024,
            cli,
            ring: Arc::new((
                Mutex::new(RingState {
                    base: 0,
                    data: Vec::new(),
                    eof: false,
                    err: None,
                }),
                std::sync::Condvar::new(),
            )),
            closed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        r.total = r.probe_total()?;
        let ring = r.ring.clone();
        let closed = r.closed.clone();
        let url = r.url.clone();
        let auth = r.auth.clone();
        let total = r.total;
        let cap = r.cap;
        std::thread::spawn(move || prefetch_loop(url, auth, total, cap, ring, closed, cli));
        Ok(r)
    }

    fn probe_total(&mut self) -> Result<u64, String> {
        let resp = request_range(&self.url, self.auth.as_deref(), 0, 0, self.cli)?;
        let status = resp.status().as_u16();
        if status == 206 {
            if let Some(cr) = resp.headers().get("content-range") {
                if let Ok(s) = cr.to_str() {
                    if let Some(i) = s.rfind('/') {
                        if let Ok(n) = s[i + 1..].trim().parse::<u64>() {
                            return Ok(n);
                        }
                    }
                }
            }
        } else if status == 200 {
            if let Some(len) = resp.headers().get("content-length") {
                if let Ok(s) = len.to_str() {
                    if let Ok(n) = s.trim().parse::<u64>() {
                        return Ok(n);
                    }
                }
            }
        }
        Ok(0)
    }
}

impl Drop for RangeReader {
    fn drop(&mut self) {
        self.closed
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.ring.1.notify_all();
    }
}

impl Read for RangeReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut g = self.ring.0.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.total > 0 && self.pos >= self.total {
                return Ok(0);
            }
            let len = g.data.len() as u64;
            if self.pos >= g.base && self.pos < g.base + len {
                let off = (self.pos - g.base) as usize;
                let n = std::cmp::min(out.len(), len as usize - off);
                out[..n].copy_from_slice(&g.data[off..off + n]);
                self.pos += n as u64;
                return Ok(n);
            }
            if let Some(e) = g.err.clone() {
                return Err(std::io::Error::new(std::io::ErrorKind::Other, e));
            }
            if g.eof && self.pos >= g.base + len {
                return Ok(0);
            }
            // 当前位置不在窗口里：把窗口挪过来，后台线程会从新位置接着下
            if g.base != self.pos || len != 0 {
                g.base = self.pos;
                g.data.clear();
                g.eof = false;
                g.err = None;
                self.ring.1.notify_all();
            }
            let (ng, _t) = self
                .ring
                .1
                .wait_timeout(g, Duration::from_millis(500))
                .expect("ring condvar");
            g = ng;
        }
    }
}
impl Seek for RangeReader {
    fn seek(&mut self, from: SeekFrom) -> std::io::Result<u64> {
        let target: i64 = match from {
            SeekFrom::Start(n) => n as i64,
            SeekFrom::Current(d) => self.pos as i64 + d,
            SeekFrom::End(d) => {
                if self.total == 0 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        "总长度未知，无法从尾部定位",
                    ));
                }
                self.total as i64 + d
            }
        };
        if target < 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "负偏移",
            ));
        }
        self.pos = target as u64;
        Ok(self.pos)
    }
}

// ---------------------------------------------------------------------------
// 播放源解析
// ---------------------------------------------------------------------------
enum Src {
    Dav { sid: String, path: String },
    Local { path: String },
    /// 播客剧集 / 网络电台等 http(s) 直链，无需鉴权
    Http { url: String },
}

fn parse_src(src: &str) -> Result<Src, String> {
    let u = url::Url::parse(src).map_err(|e| format!("播放地址无效: {}", e))?;
    // http(s) 直链：播客、网络电台走这里，不做查询参数解析
    if u.scheme() == "http" || u.scheme() == "https" {
        return Ok(Src::Http { url: src.to_string() });
    }
    let mut sid = String::new();
    let mut path = String::new();
    let mut local = String::new();
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "sid" => sid = v.to_string(),
            "u" => path = v.to_string(),
            "p" => local = v.to_string(),
            _ => {}
        }
    }
    if !local.is_empty() {
        return Ok(Src::Local { path: local });
    }
    if path.is_empty() {
        return Err("播放地址缺少参数".into());
    }
    Ok(Src::Dav { sid, path })
}

pub(crate) fn open_reader(src: &str) -> Result<(Box<dyn ReadSeek>, Option<u64>, Option<String>), String> {
    match parse_src(src)? {
        Src::Local { path } => {
            if !Path::new(&path).exists() {
                return Err(format!("文件不存在: {}", path));
            }
            let f = std::fs::File::open(&path).map_err(|e| format!("打开文件失败: {}", e))?;
            let len = f.metadata().ok().map(|m| m.len());
            let ext = Path::new(&path)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_string());
            Ok((Box::new(std::io::BufReader::new(f)), len, ext))
        }
        Src::Dav { sid, path } => {
            let cfg = cfg::read();
            // 配了服务端就走 NAS 的 /api/stream（直读本地盘），失败再退回 WebDAV 代理
            if let Some(c) = cfg.cloud() {
                if c.ready() {
                    let sid_key = md5_16(&path);
                    let url = format!("{}/api/stream/{}?token={}", c.base_url, sid_key, c.token);
                    if let Ok(r) = RangeReader::new(url, None, cloud_client()) {
                        let len = if r.total > 0 { Some(r.total) } else { None };
                        let ext = Path::new(&path)
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(|e| e.to_string());
                        return Ok((Box::new(r), len, ext));
                    }
                }
            }
            let server = cfg
                .find_server(&sid)
                .ok_or_else(|| "未找到对应的飞牛云音源配置".to_string())?;
            let url = dav::abs_url(&server, &path);
            let auth = Some(dav::basic_auth(&server.username, &server.password));
            let r = RangeReader::new(url, auth, dav::client())?;
            let len = if r.total > 0 { Some(r.total) } else { None };
            let ext = Path::new(&path)
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_string());
            Ok((Box::new(r), len, ext))
        }
        Src::Http { url } => {
            let mut r = RangeReader::new(url, None, dav::client())?;
            // 直播流每次都从实时位置重新接，块调大一点减少断点次数
            r.cap = 2 * 1024 * 1024;
            let len = if r.total > 0 { Some(r.total) } else { None };
            Ok((Box::new(r), len, None))
        }
    }
}

// ---------------------------------------------------------------------------
// 状态
// ---------------------------------------------------------------------------
#[derive(Clone, Debug, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub playing: bool,
    pub paused: bool,
    pub position: f64,
    /// 真正被声卡消费到的位置（Sink 已取走的样本数 / 采样率）。
    /// position 是墙钟推算（含 0.4 秒预灌和输出缓冲），heard 才是耳朵听到的位置，
    /// 多端同步上报必须用它，否则每台机器各自差几十到几百毫秒。
    pub heard: f64,
    pub duration: f64,
    pub ended: bool,
    pub muted: bool,
    pub volume: f32,
    pub error: String,
    pub src: String,
    pub loading: bool,
    /// 后端无缝交接次数：前端看到数字变了就切 UI，不重新拉流
    pub handoff: u64,
}

pub enum Cmd {
    Play(String),
    Pause,
    Resume,
    Toggle,
    Stop,
    Seek(f64),
    Volume(f32),
    Mute(bool),
    /// 预告下一首的播放地址，后端在结尾前 3 秒自己交接，做到零静音
    Preload(Option<String>),
    /// 从指定位置开始但保持暂停（用于启动时恢复上次听到的地方，不发声）
    PlayPaused(String, f64),
    /// 从指定位置直接起播（接管别的设备的现场：已经算好了「该听到的位置」）
    PlayAt(String, f64),
    /// 淡出/恢复音量但保持解码不停（接管撤销的 3 秒里要用：听不见但随时能接回来）
    Duck(bool),
}

pub struct Player {
    tx: Sender<Cmd>,
    status: Arc<Mutex<Status>>,
}

impl Player {
    pub fn new() -> Self {
        let (tx, rx) = channel::<Cmd>();
        let status = Arc::new(Mutex::new(Status {
            volume: 0.7,
            ..Default::default()
        }));
        let st = status.clone();
        std::thread::Builder::new()
            .name("fn-audio".into())
            .spawn(move || engine_loop(rx, st))
            .ok();
        Player { tx, status }
    }

    pub fn send(&self, c: Cmd) {
        let _ = self.tx.send(c);
    }

    pub fn status(&self) -> Status {
        self.status.lock().map(|s| s.clone()).unwrap_or_default()
    }

    /// 预留的批量改状态入口（当前各处直接持锁改，保留以免以后重复写锁逻辑）
    #[allow(dead_code)]
    fn patch<F: FnOnce(&mut Status)>(&self, f: F) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }
}

/// 命令行自检：走真实播放链路（含 WebDAV RangeReader），验证定位是否落点。
/// 硬验证：同一音源分别走"直读解码"和"经环形缓冲"，逐样本比对。
/// 任何丢样本 / 重排 / 覆盖都会让这里立刻出现非零差值。
pub fn verify_buffer(src: &str, n: usize) -> String {
    let (reader, total, ext) = match open_reader(src) {
        Ok(v) => v,
        Err(e) => return format!("打开失败: {}", e),
    };
    let (mut direct, _dur) = match SymphoniaSource::open(reader, total, ext.as_deref(), 0.0) {
        Ok(v) => v,
        Err(e) => return format!("直读解码失败: {}", e),
    };
    let mut a: Vec<f32> = Vec::with_capacity(n);
    for v in direct.by_ref().take(n) {
        a.push(v);
    }

    let (reader2, total2, ext2) = match open_reader(src) {
        Ok(v) => v,
        Err(e) => return format!("打开失败(第二遍): {}", e),
    };
    let (src2, _d2) = match SymphoniaSource::open(reader2, total2, ext2.as_deref(), 0.0) {
        Ok(v) => v,
        Err(e) => return format!("缓冲解码失败: {}", e),
    };
    let mut buf = crate::audio::BufferedSource::new(src2);
    // 按实时速度取样本：这样环形缓冲必然被灌满、背压真正生效，
    // 才能复现"缓冲满了会不会丢样本"这个场景（消费跑太快就绕过了）
    let rate2 = { use rodio::Source as _; buf.sample_rate() as usize * buf.channels() as usize };
    let step = (rate2 / 20).max(1); // 每 50ms 音频
    let mut b: Vec<f32> = Vec::with_capacity(n);
    let mut last = std::time::Instant::now();
    let mut since = 0usize;
    while b.len() < n {
        match buf.next() {
            Some(v) => b.push(v),
            None => break,
        }
        since += 1;
        if since >= step {
            since = 0;
            let spent = last.elapsed().as_micros() as u64;
            let want_us = 50_000u64;
            if spent < want_us {
                std::thread::sleep(Duration::from_micros(want_us - spent));
            }
            last = std::time::Instant::now();
        }
    }

    let mut diffs = 0usize;
    let mut maxd = 0f32;
    let mut first_bad = -1i64;
    for i in 0..a.len().min(b.len()) {
        let d = (a[i] - b[i]).abs();
        if d > 0.0 {
            diffs += 1;
            if first_bad < 0 {
                first_bad = i as i64;
            }
        }
        if d > maxd {
            maxd = d;
        }
    }
    format!(
        "样本={} 直读{} 缓冲{} 不一致={} 最大差值={:.9} 首个不一致位置={} 丢样本={} 欠载={}",
        n,
        a.len(),
        b.len(),
        diffs,
        maxd,
        first_bad,
        crate::audio::SAMPLE_DROPS.load(std::sync::atomic::Ordering::Relaxed),
        crate::audio::AUDIO_UNDERRUNS.load(std::sync::atomic::Ordering::Relaxed)
    )
}

pub fn selftest_stream(src: &str, secs: f64) -> String {
    let (reader, total, ext) = match open_reader(src) {
        Ok(v) => v,
        Err(e) => return format!("打开失败: {}", e),
    };
    match SymphoniaSource::open(reader, total, ext.as_deref(), secs.max(0.0)) {
        Ok((mut s, dur)) => {
            let rate = s.sample_rate as usize;
            let ch = s.channels.max(1) as usize;
            let cap = (rate * ch * 2).max(1);
            let mut n = 0usize;
            let mut peak = 0f32;
            let mut sum = 0f64;
            for v in s.by_ref().take(cap) {
                n += 1;
                if v.abs() > peak {
                    peak = v.abs();
                }
                sum += (v as f64) * (v as f64);
            }
            let rms = if n > 0 { (sum / n as f64).sqrt() } else { 0.0 };
            format!(
                "OK 流总长={:?} 字节 时长={:.3}s 起点={:.2}s 样本={} 峰值={:.4} RMS={:.4}",
                total, dur, secs, n, peak, rms
            )
        }
        Err(e) => format!("失败: {}", e),
    }
}


/// 播放链路日志：写到 %APPDATA%\fn-music\player.log，方便定位"点播放没声音"这类问题
pub fn plog(msg: &str) {
    let path = crate::platform::data_dir().join("player.log");
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        use std::io::Write;
        let _ = writeln!(f, "[{}] {}", ts, msg);
    }
}

/// 播放欠载次数：sink 空了但还在播放 = 一次卡顿
pub static UNDERRUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// 解码停顿次数与最长一次停顿（毫秒）：反映取数被网络拖住的程度
pub static DECODE_STALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub static MAX_STALL_MS: Mutex<u64> = Mutex::new(0);
struct Engine {
    _stream: OutputStream,
    handle: OutputStreamHandle,
    sink: Option<Sink>,
    base: f64,
    started: Option<Instant>,
    paused_pos: f64,
    duration: f64,
    src: String,
    preload: Option<String>,
    prepared: Option<(String, Box<dyn ReadSeek>, Option<u64>, Option<String>)>,
    /// 已经排进同一个 Sink 队列的下一首：(src, 时长)。Sink 会顺序播完再播它，
    /// 中间不存在起新音频流的空档，所以是真正意义上的零接缝。
    queued: Option<(String, f64)>,
    /// 上一首的结束时刻（在当前曲目的时间轴上），到这里就该把界面切到下一首
    queue_at: f64,
    fading: Option<Sink>,
    fade_t0: Option<Instant>,
    fade_len: f64,
    /// 硬接：已提前建好、处于暂停状态的下一首 Sink（静音待命，不消耗播放进度）
    pending_sink: Option<Sink>,
    /// 硬接待命那首的 (src, 时长)
    pending_meta: Option<(String, f64)>,
    /// 硬接的换手时刻（当前曲目时间轴上，= 时长 - 尾部静音）
    pending_at: Option<f64>,
    /// 上一次预载连接尝试失败的时刻：失败不放弃，隔一会儿再试，别一失败就整首没无缝
    pre_retry: Option<Instant>,
    /// 「用户要的是暂停」这个意图。Sink 的暂停是异步生效的（建 Sink 那一刻
    /// pause() 可能落在还没接上输出流的时候），光调一次 pause() 会漏，
    /// 于是主循环每轮按这个意图强制对齐一次，保证暂停真的停住、不会自己响。
    want_pause: bool,
}

impl Engine {
    fn position(&self) -> f64 {
        if let Some(t) = self.started {
            self.base + t.elapsed().as_secs_f64()
        } else {
            self.paused_pos
        }
    }

    fn stop_sink(&mut self) {
        if let Some(s) = self.sink.take() {
            s.stop();
        }
        // 换歌/停止时，待命的下一首和还没走完的淡出旧首一起作废，否则会自己响起来
        if let Some(s) = self.pending_sink.take() {
            s.stop();
        }
        self.pending_meta = None;
        self.pending_at = None;
        if let Some(s) = self.fading.take() {
            s.stop();
        }
        self.fade_t0 = None;
        // 换了歌，之前排进队列的下一首必须一起作废，否则会串到新歌后面
        self.queued = None;
        self.queue_at = 0.0;
        self.prepared = None;
        self.preload = None;
        self.pre_retry = None;
    }

    /// 把预载好的下一首直接排进当前 Sink 的尾部。
    /// rodio 的 Sink 是顺序消费的：上一首放完立刻接下一首，不换输出流、不重建线程，
    /// 所以不存在"队列空了没数据"的静音窗口。
    #[allow(dead_code)] // 旧的「同 Sink 顺序排队」方案，现由 engine_loop 里的 XFADE 交叉淡化取代，保留备查/回退
    fn enqueue_next(&mut self) -> bool {
        let prepared = match self.prepared.take() {
            Some(p) => p,
            None => return false,
        };
        let (src, reader, total, ext) = prepared;
        if self.src.is_empty() || src == self.src {
            return false;
        }
        let (source, dur) = match SymphoniaSource::open(reader, total, ext.as_deref(), 0.0) {
            Ok(v) => v,
            Err(e) => {
                plog(&format!("QUEUE 解码器打开失败: {}", e));
                return false;
            }
        };
        let sink = match self.sink.as_ref() {
            Some(s) => s,
            None => return false,
        };
        sink.append(crate::audio::BufferedSource::new(source));
        self.queue_at = self.duration;
        self.queued = Some((src.clone(), dur));
        plog(&format!(
            "QUEUE 已排入同一 Sink: dur={:.3}s src={}",
            dur,
            src.chars().take(120).collect::<String>()
        ));
        true
    }

    /// 无缝交接：旧 sink 转淡出，新 sink 从 0 淡入，两首重叠 1.2 秒
    #[allow(dead_code)] // 同上：引擎主循环里已内联了等效的交叉淡化实现
    fn handoff_to(&mut self, src: &str, _volume: f32) -> Result<f64, String> {
        let (reader, total, ext) = match self.prepared.take() {
            Some((ps, r, t, e)) if ps == src => {
                plog("HANDOFF 用预载连接");
                (r, t, e)
            }
            _ => open_reader(src)?,
        };
        let (source, dur) = SymphoniaSource::open(reader, total, ext.as_deref(), 0.0)?;
        let sink = Sink::try_new(&self.handle).map_err(|e| format!("音频设备不可用: {}", e))?;
        sink.set_volume(0.0);
        sink.append(crate::audio::BufferedSource::new(source));
        if let Some(old) = self.sink.take() {
            self.fading = Some(old);
        }
        self.sink = Some(sink);
        self.duration = dur;
        self.src = src.to_string();
        self.base = 0.0;
        self.paused_pos = 0.0;
        self.started = Some(Instant::now());
        self.fade_t0 = Some(Instant::now());
        self.fade_len = 1.2;
        Ok(dur)
    }

    /// 推进交叉淡化：等功率曲线，两首叠起来响度不塌
    fn tick_fade(&mut self, volume: f32) {
        if let Some(t0) = self.fade_t0 {
            let p = (t0.elapsed().as_secs_f64() / self.fade_len).min(1.0) as f32;
            let ga = (p * std::f32::consts::FRAC_PI_2).cos();
            let gb = (p * std::f32::consts::FRAC_PI_2).sin();
            if let Some(s) = self.sink.as_ref() {
                s.set_volume(volume * gb);
            }
            if let Some(s) = self.fading.as_ref() {
                s.set_volume(volume * ga);
            }
            if p >= 1.0 {
                if let Some(old) = self.fading.take() {
                    old.stop();
                }
                self.fade_t0 = None;
            }
        }
    }

    fn start(&mut self, src: &str, volume: f32, start_secs: f64) -> Result<f64, String> {
        self.stop_sink();
        let (reader, total, ext) = open_reader(src)?;
        let t = start_secs.max(0.0);
        let (source, dur) = SymphoniaSource::open(reader, total, ext.as_deref(), t)?;
        // 直播流（没有 Content-Length、也不认 Range）拿不到真实时长，
        // 解码器给的 n_frames 是垃圾值，会算成十几小时，进度条和"剩 20 秒预载"全乱。
        // 统一按 0 处理，前端据此显示「直播」并关掉拖动。
        let is_net = src.starts_with("http://") || src.starts_with("https://");
        let dur = if total.is_none() || (is_net && dur > 4.0 * 3600.0) {
            0.0
        } else {
            dur
        };
        let sink = Sink::try_new(&self.handle).map_err(|e| format!("音频设备不可用: {}", e))?;
        sink.set_volume(volume);
        sink.append(crate::audio::BufferedSource::new(source));
        self.sink = Some(sink);
        self.duration = dur;
        self.src = src.to_string();
        self.base = t;
        self.paused_pos = t;
        self.started = Some(Instant::now());
        plog(&format!("START pos={:.2} dur={:.2} {}", t, dur, src.chars().take(90).collect::<String>()));
        Ok(dur)
    }
}

/// 打开一个可用的音频输出流。
/// 默认设备不可用很常见：HDMI/DP 显示器休眠会让它的音频端点消失、用户切了输出设备、
/// 或者默认设备被别的程序独占。以前直接抛 NoDevice 就永久哑了，现在挨个试枚举到的输出设备。
fn open_output() -> Result<(OutputStream, OutputStreamHandle), String> {
    use cpal::traits::{DeviceTrait, HostTrait};
    match OutputStream::try_default() {
        Ok(v) => Ok(v),
        Err(first) => {
            let mut last = first.to_string();
            let host = cpal::default_host();
            if let Ok(devs) = host.output_devices() {
                for d in devs {
                    match OutputStream::try_from_device(&d) {
                        Ok(v) => {
                            plog(&format!("默认输出设备不可用，已回退到: {}", d.name().unwrap_or_default()));
                            return Ok(v);
                        }
                        Err(e) => last = e.to_string(),
                    }
                }
            }
            Err(last)
        }
    }
}

fn engine_loop(rx: Receiver<Cmd>, status: Arc<Mutex<Status>>) {    // 音频设备可能暂时不可用：显示器休眠（HDMI/DP 音频跟着掉）、切换输出设备、被别的程序独占。
    // 以前这里一次失败就永久哑掉，非得重启应用；现在每 1.5 秒重试一次，设备一回来立刻就能播。
    let (stream, handle) = loop {
        match open_output() {
            Ok(v) => {
                if let Ok(mut s) = status.lock() {
                    if s.error.contains("音频设备") {
                        s.error.clear();
                    }
                }
                break v;
            }
            Err(e) => {
                if let Ok(mut s) = status.lock() {
                    s.error = format!("音频设备暂不可用: {}", e);
                }
                // 顺手把命令吃掉，别让队列越积越多
                let _ = rx.recv_timeout(Duration::from_millis(1500));
            }
        }
    };

    let mut eng = Engine {
        _stream: stream,
        handle,
        sink: None,
        base: 0.0,
        started: None,
        paused_pos: 0.0,
        duration: 0.0,
        src: String::new(),
        preload: None,
        prepared: None,
        queued: None,
        queue_at: 0.0,
        fading: None,
        fade_t0: None,
        fade_len: 1.2,
        pending_sink: None,
        pending_meta: None,
        pending_at: None,
        pre_retry: None,
        want_pause: false,
    };

    let mut volume: f32 = 0.7;
    let mut muted = false;

    // 系统媒体面板（SMTC）同步用的上一次快照，避免每轮重复写入
    let mut smtc_src = String::new();
    let mut smtc_state: u8 = 255;

    // 拖动进度条时的定位请求：只保留最新一个，180ms 内没有新请求才真正执行，
    // 避免鼠标拖动过程中反复重开音频源。
    let mut pend_seek: Option<f64> = None;
    let mut pend_at = Instant::now();
    let mut resume_t0 = Instant::now();

    loop {
        match rx.recv_timeout(Duration::from_millis(60)) {
            Ok(Cmd::Play(src)) => {
                // 这里永远是「从头开始」。
                // 原来有个"同一首歌就从暂停点续播"的捷径：只要后端记录的歌名跟请求一致
                // （暂停过、或刚播完，都满足），就会被当成续播，于是点歌变成从中间／从结尾开始。
                // 续播改走 Cmd::Resume，Play 只负责干净的重新开播。
                {
                eng.want_pause = false;
                eng.preload = None;
                eng.prepared = None;
                eng.fade_t0 = None;
                if let Some(old) = eng.fading.take() {
                    old.stop();
                }
                let mut snap = Status::default();
                if let Ok(s) = status.lock() {
                    snap = s.clone();
                }
                volume = if snap.volume > 0.0 { snap.volume } else { 0.7 };
                muted = snap.muted;
                if let Ok(mut s) = status.lock() {
                    s.loading = true;
                    s.error.clear();
                    s.ended = false;
                }
                plog(&format!("PLAY 请求 vol={} src={}", volume, &src.chars().take(160).collect::<String>()));
                let res = eng.start(&src, if muted { 0.0 } else { volume }, 0.0);
                // 后台算一次尾部静音（几毫秒，算完缓存），下一首切换点就能精确
                crate::tail::analyze_async(src.clone());
                if let Ok(mut s) = status.lock() {
                    s.loading = false;
                    match res {
                        Ok(dur) => {
                            s.src = src.clone();
                            s.duration = dur;
                            s.playing = true;
                            s.paused = false;
                            s.position = 0.0;
                            s.volume = volume;
                            s.muted = muted;
                            s.error.clear();
                        }
                        Err(e) => {
                            s.playing = false;
                            s.paused = false;
                            s.error = e;
                            s.duration = 0.0;
                            s.position = 0.0;
                        }
                    }
                }
                }
            }
            Ok(Cmd::PlayPaused(src, pos)) => {
                eng.preload = None;
                eng.prepared = None;
                eng.fade_t0 = None;
                eng.want_pause = true;
                if let Some(old) = eng.fading.take() {
                    old.stop();
                }
                let mut snap = Status::default();
                if let Ok(s) = status.lock() {
                    snap = s.clone();
                }
                volume = if snap.volume > 0.0 { snap.volume } else { 0.7 };
                muted = snap.muted;
                let res = eng.start(&src, if muted { 0.0 } else { volume }, pos);
                if let Some(s) = eng.sink.as_ref() {
                    s.pause();
                }
                eng.paused_pos = pos;
                eng.base = pos;
                eng.started = None;
                if let Ok(mut s) = status.lock() {
                    match res {
                        Ok(dur) => {
                            s.src = src.clone();
                            s.duration = dur;
                            s.playing = true;
                            s.paused = true;
                            s.position = pos;
                            s.volume = volume;
                            s.muted = muted;
                            s.error.clear();
                        }
                        Err(e) => {
                            s.playing = false;
                            s.paused = false;
                            s.error = e;
                        }
                    }
                }
            }
            Ok(Cmd::PlayAt(src, at)) => {
                // 接管别人的现场：位置由界面按锚点算好（已含起播耗时补偿），这里只负责落点起播。
                eng.want_pause = false;
                eng.preload = None;
                eng.prepared = None;
                eng.fade_t0 = None;
                if let Some(old) = eng.fading.take() {
                    old.stop();
                }
                let mut snap = Status::default();
                if let Ok(s) = status.lock() {
                    snap = s.clone();
                }
                volume = if snap.volume > 0.0 { snap.volume } else { 0.7 };
                muted = snap.muted;
                if let Ok(mut s) = status.lock() {
                    s.loading = true;
                    s.error.clear();
                    s.ended = false;
                }
                plog(&format!("PLAYAT pos={:.2} src={}", at, &src.chars().take(120).collect::<String>()));
                let res = eng.start(&src, if muted { 0.0 } else { volume }, at.max(0.0));
                crate::tail::analyze_async(src.clone());
                if let Ok(mut s) = status.lock() {
                    s.loading = false;
                    match res {
                        Ok(dur) => {
                            s.src = src.clone();
                            s.duration = dur;
                            s.playing = true;
                            s.paused = false;
                            s.position = at.max(0.0);
                            s.volume = volume;
                            s.muted = muted;
                            s.error.clear();
                        }
                        Err(e) => {
                            s.playing = false;
                            s.error = e;
                        }
                    }
                }
            }
            Ok(Cmd::Duck(on)) => {
                // 只改输出音量，不动解码：接管撤销的 3 秒里声音没了但随时能接回来
                if let Some(s) = eng.sink.as_ref() {
                    s.set_volume(if on || muted { 0.0 } else { volume });
                }
            }
            Ok(Cmd::Pause) => {
                let pos = eng.position();
                eng.want_pause = true;
                if let Some(s) = eng.sink.as_ref() {
                    s.pause();
                }
                eng.paused_pos = pos;
                eng.started = None;
                if let Ok(mut s) = status.lock() {
                    s.playing = true;
                    s.paused = true;
                    s.position = pos;
                }
            }
            Ok(Cmd::Resume) => {
                // 只在"确实处于暂停"时才把时间轴锚回暂停点；
                // 已经在放的时候再来一次 Resume，如果照旧重置 base，进度就会往回跳。
                let was_paused = eng.started.is_none();
                if let Some(s) = eng.sink.as_ref() {
                    s.play();
                    eng.want_pause = false;
                    if was_paused {
                        eng.base = eng.paused_pos;
                        eng.started = Some(Instant::now());
                    }
                    if let Ok(mut s2) = status.lock() {
                        s2.playing = true;
                        s2.paused = false;
                        s2.ended = false;
                    }
                }
            }
            Ok(Cmd::Toggle) => {
                let paused = status.lock().map(|s| s.paused).unwrap_or(false);
                let playing = status.lock().map(|s| s.playing).unwrap_or(false);
                if playing && paused {
                    if let Some(s) = eng.sink.as_ref() {
                        s.play();
                        eng.base = eng.paused_pos;
                        eng.started = Some(Instant::now());
                        if let Ok(mut s2) = status.lock() {
                            s2.paused = false;
                            s2.ended = false;
                        }
                    }
                } else if playing {
                    let pos = eng.position();
                    if let Some(s) = eng.sink.as_ref() {
                        s.pause();
                    }
                    eng.paused_pos = pos;
                    eng.started = None;
                    if let Ok(mut s) = status.lock() {
                        s.paused = true;
                        s.position = pos;
                    }
                }
            }
            Ok(Cmd::Stop) => {
                eng.stop_sink();
                eng.started = None;
                eng.paused_pos = 0.0;
                eng.base = 0.0;
                if let Ok(mut s) = status.lock() {
                    s.playing = false;
                    s.paused = false;
                    s.position = 0.0;
                    s.src.clear();
                }
            }
            Ok(Cmd::Seek(t)) => {
                // 直播流（duration 未知）不支持拖动
                if eng.duration > 0.0 && eng.fade_t0.is_none() {
                    // 交叉淡化进行中丢弃定位：这时候收到的 seek 基本是上一首的残留
                    // （前端还按旧歌位置回写），一旦执行就会把刚起播的新歌直接拽到尾部，
                    // 于是"切歌 → 立刻又切歌"连环跳。
                    pend_seek = Some(t);
                    pend_at = Instant::now();
                }
            }
            Ok(Cmd::Volume(v)) => {
                volume = v.max(0.0).min(1.0);
                if let Some(s) = eng.sink.as_ref() {
                    s.set_volume(if muted { 0.0 } else { volume });
                }
                if let Ok(mut s) = status.lock() {
                    s.volume = volume;
                }
            }
            Ok(Cmd::Mute(m)) => {
                muted = m;
                if let Some(s) = eng.sink.as_ref() {
                    s.set_volume(if muted { 0.0 } else { volume });
                }
                if let Ok(mut s) = status.lock() {
                    s.muted = muted;
                }
            }
            Ok(Cmd::Preload(src)) => {
                // 只登记"下一首是谁"，不立刻开连接。
                // 前端是在开播那一刻就预告下一首的，离真正需要还有三四分钟；
                // NAS 的 WebDAV 长连接空闲几分钟就会被服务器回收，到时候读到的直接是错误。
                // 真正开连接放到主循环里、离结尾 15 秒内再做。
                eng.preload = src.filter(|s| !s.is_empty());
                eng.prepared = None;
                if eng.preload.is_some() {
                    plog("PRELOAD 已登记，临近结尾再开连接");
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }

        // 执行延迟合并后的定位
        if let Some(t) = pend_seek {
            if eng.fade_t0.is_some() {
                pend_seek = None; // 淡化途中不执行定位，等它跑完
            } else if pend_at.elapsed().as_millis() >= 180 {
                pend_seek = None;
                let dur = eng.duration;
                let target = t.max(0.0).min(dur);
                let was_paused = status.lock().map(|s| s.paused).unwrap_or(false);
                let src = eng.src.clone();
                plog(&format!("SEEK 执行 target={:.2} dur={:.2}", target, dur));
                if !src.is_empty() {
                    match eng.start(&src, if muted { 0.0 } else { volume }, target) {
                        Ok(_) => {
                            eng.want_pause = was_paused;
                            if was_paused {
                                if let Some(sk) = eng.sink.as_ref() {
                                    sk.pause();
                                }
                                eng.started = None;
                                eng.paused_pos = target;
                            }
                            if let Ok(mut s) = status.lock() {
                                s.position = target;
                                s.ended = false;
                                s.playing = true;
                                s.error.clear();
                            }
                        }
                        Err(e) => {
                            if let Ok(mut s) = status.lock() {
                                s.error = e;
                            }
                        }
                    }
                }
            }
        }

        // 暂停意图强制对齐：Sink 建好那一刻的 pause() 有时会落空（输出流还没接上），
        // 结果「恢复现场/点暂停」之后声音自己响起来、进度自己往前走。
        // 这里每轮都按意图校正一次，直到用户真的点播放（Cmd::Resume/Play 清掉意图）。
        if eng.want_pause {
            if let Some(s) = eng.sink.as_ref() {
                if !s.is_paused() {
                    let p = eng.position();
                    s.pause();
                    eng.paused_pos = p;
                    eng.base = p;
                    eng.started = None;
                    if let Ok(mut st) = status.lock() {
                        st.playing = true;
                        st.paused = true;
                        st.position = p;
                    }
                } else if eng.started.is_some() {
                    // 停是停住了，但时间轴还挂在墙钟上：锚回暂停点，别让进度条偷偷走
                    eng.paused_pos = eng.position();
                    eng.base = eng.paused_pos;
                    eng.started = None;
                }
            }
        }

        // 定期刷新进度与结束状态
        // 欠载检测：sink 空了但播放标志还在，说明补数据跟不上，就是一次卡顿
        if let Some(s) = eng.sink.as_ref() {
            if s.empty() && eng.started.is_some() && eng.position() < eng.duration - 1.0 {
                UNDERRUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
        }
        let mut finished = false;
        if let Some(s) = eng.sink.as_ref() {
            // 只有"队列空了、而且确实已经放到结尾附近"才算播完。
            // 光看 empty() 太凶：无缝交接抽走上一首的那一瞬间队列可能正好是空的，
            // 会被误判成播完，然后把整个 Sink 扔掉，声音直接断掉。
            // 另外，只要还有下一首排在同一 Sink 里（queued.is_some()），这一首的"结尾"
            // 只是交接点，不是真的播完——这里必须放行给下面的 GAPLESS 分支处理，
            // 否则前端会先收到 ended，把队列索引往前推一格，出现"跳歌/倒回上一首"。
            if s.empty()
                && eng.started.is_some()
                && eng.queued.is_none()
                // 硬接的下一首已经在待命：这一刻只是交接点，不是播完。
                // 否则前端会先收到 ended、推一格队列并重开一首，正好把硬接废掉。
                && eng.pending_at.is_none()
                && eng.position() >= eng.duration - 1.5
            {
                finished = true;
            }
        }
        let pos = if finished { eng.duration } else { eng.position() };
        if finished {
            eng.started = None;
            eng.paused_pos = eng.duration;
            eng.sink = None;
        }
        if let Ok(mut s) = status.lock() {
            if finished {
                s.playing = false;
                s.paused = false;
                s.ended = true;
            }
            if s.playing {
                s.position = pos;
            }
            // 耳朵听到的位置：Sink 真正取走的样本数 + 起播落点。
            // 注意 get_pos() 是从建 Sink 那一刻算起的，中途 seek 过就必须加上 base，
            // 否则接管别人的现场（从第 70 秒起播）会一直报成 1、2 秒。
            if let Some(sk) = eng.sink.as_ref() {
                let h = eng.base + sk.get_pos().as_secs_f64();
                s.heard = if eng.duration > 0.0 { h.min(eng.duration) } else { h };
            }
            if s.paused || !s.playing {
                if eng.started.is_none() {
                    s.heard = eng.paused_pos;
                }
            }
            s.volume = volume;
            s.muted = muted;
        }

        // 交叉淡化已停用：无缝改为"同一 Sink 顺序排队"，物理上没有空档，也就无淡入淡出可做
        // if eng.fade_t0.is_some() { eng.tick_fade(...); }

        // 无缝切歌：
        // 预载的连接一就绪就立刻把下一首排进当前 Sink 尾部（早排早缓冲，绝不在结尾才现开流）。
        // 排进去之后，播放时间越过上一首的结尾时刻，就把界面/状态切到下一首，音频本身一秒都没断。
        // 预载连接只在"离结尾 15 秒内"才真的去开：开太早，NAS 那边早把空闲连接回收了。
        if eng.prepared.is_none() && eng.queued.is_none() && eng.started.is_some() && eng.duration > 1.0
            && gapless()
        {
            if let Some(ps) = eng.preload.clone() {
                if ps == eng.src {
                    eng.preload = None; // 已经是当前这首了，别重复开
                } else {
                    let remain = eng.duration - eng.position();
                    // 预载窗口放到 25 秒：开早了没坏处（连接一开就立刻排进 Sink，不会有空闲连接被 NAS 回收），
                    // 开晚了才是致命的——只剩几秒时 NAS 还没把头部读完，交接那一刻就露静音。
                    let cooled = eng
                        .pre_retry
                        .map(|t| t.elapsed().as_secs_f64() > 0.8)
                        .unwrap_or(true);
                    if remain <= 25.0 && remain > 0.0 && cooled {
                        match open_reader(&ps) {
                            Ok((r, t, e)) => {
                                plog("PRELOAD 连接就绪（临近结尾才开）");
                                eng.prepared = Some((ps, r, t, e));
                                eng.pre_retry = None;
                            }
                            Err(err) => {
                                // 失败不清 preload，隔 0.8 秒重试；NAS 偶尔抖一下就废掉整首的无缝太亏
                                plog(&format!("PRELOAD 失败，稍后重试: {}", err));
                                eng.pre_retry = Some(Instant::now());
                            }
                        }
                    }
                }
            }
        }
        // ===== 收尾交接（三种接法） =====
        // 切换点 eff = 时长 - 尾部静音。两种做法都提前 1.2 秒把下一首建好，
        // 所以「歌放完」和「下一首出声」之间没有取流空档：
        //   淡化：新曲 0 音量起播、等功率淡入，旧曲淡出，两首叠着过去；
        //   硬接：新曲建好但先暂停、静音待命，到 eff 那一刻换成满音量、旧曲立刻停。
        // 淡化时长由前端按两首的过渡评分下发（mix_plan），没下发时退回 3.2 秒。
        let fade = fade_secs();
        let sw = switch_mode();
        // 关掉时把「已经预载好的下一首」丢掉：否则关掉之后仍会悄悄交接一次
        if sw == SW_OFF {
            eng.preload = None;
            eng.prepared = None;
            if let Some(s) = eng.pending_sink.take() {
                s.stop();
            }
            eng.pending_meta = None;
            eng.pending_at = None;
        }
        // 提前量：淡化按淡化时长，硬接固定 1.2 秒（够把解码器建好并预灌缓冲）
        let pre = if sw == SW_HARD { 1.2 } else { fade.max(1.2) };
        if sw != SW_OFF
            && eng.prepared.is_some()
            && eng.started.is_some()
            && eng.fade_t0.is_none()
            && eng.pending_at.is_none()
            && eng.duration > 4.0
        {
            let tail = crate::tail::of(&eng.src);
            let eff = (eng.duration - tail).max(0.8);
            let remain = eff - eng.position();
            if remain <= pre {
                if let Some((ps, r, t, e)) = eng.prepared.take() {
                    match SymphoniaSource::open(r, t, e.as_deref(), 0.0) {
                        Ok((source, ndur)) => match Sink::try_new(&eng.handle) {
                            Ok(sink) => {
                                sink.set_volume(0.0);
                                sink.append(crate::audio::BufferedSource::new(source));
                                if sw == SW_HARD {
                                    // 硬接：先暂停，别让它在静音里把前 1.2 秒偷偷放掉
                                    sink.pause();
                                    eng.pending_sink = Some(sink);
                                    eng.pending_meta = Some((ps.clone(), ndur));
                                    eng.pending_at = Some(eff);
                                    crate::tail::analyze_async(ps.clone());
                                    plog(&format!(
                                        "HARD 已待命 -> {}（尾部静音 {:.2}s，{:.2}s 后硬接）",
                                        ps.chars().take(120).collect::<String>(),
                                        tail,
                                        remain.max(0.0)
                                    ));
                                } else {
                                    if let Some(old) = eng.sink.take() {
                                        eng.fading = Some(old);
                                    }
                                    eng.sink = Some(sink);
                                    eng.duration = ndur;
                                    eng.src = ps.clone();
                                    eng.base = 0.0;
                                    eng.paused_pos = 0.0;
                                    eng.started = Some(Instant::now());
                                    eng.fade_t0 = Some(Instant::now());
                                    // 剩得越少淡得越快，避免淡出还没走完歌就断了
                                    eng.fade_len = fade.min(remain.max(1.0));
                                    crate::tail::analyze_async(ps.clone());
                                    if let Ok(mut s) = status.lock() {
                                        s.src = ps.clone();
                                        s.duration = ndur;
                                        s.position = 0.0;
                                        s.playing = true;
                                        s.paused = false;
                                        s.ended = false;
                                        s.handoff = s.handoff.wrapping_add(1);
                                    }
                                    plog(&format!(
                                        "XFADE 交叉淡化 -> {}（尾部静音 {:.2}s，淡 {:.2}s）",
                                        ps.chars().take(120).collect::<String>(),
                                        tail,
                                        eng.fade_len
                                    ));
                                }
                            }
                            Err(err) => plog(&format!("SWITCH 建新 Sink 失败: {}", err)),
                        },
                        Err(err) => plog(&format!("SWITCH 解码器打开失败: {}", err)),
                    }
                }
            }
        }
        // 推进淡入淡出：等功率曲线，两首叠着过去响度不塌
        if eng.fade_t0.is_some() {
            eng.tick_fade(if muted { 0.0 } else { volume });
        }
        // 硬接到点：新曲解开暂停、直接满音量，旧曲立刻停（中间不留空）
        if let Some(at) = eng.pending_at {
            if eng.position() >= at {
                let v = if muted { 0.0 } else { volume };
                let meta = eng.pending_meta.take();
                if let Some(sink) = eng.pending_sink.take() {
                    sink.set_volume(v);
                    sink.play();
                    if let Some(old) = eng.sink.take() {
                        old.stop();
                    }
                    eng.sink = Some(sink);
                    eng.pending_at = None;
                    if let Some((ps, ndur)) = meta {
                        eng.duration = ndur;
                        eng.src = ps.clone();
                        eng.base = 0.0;
                        eng.paused_pos = 0.0;
                        eng.started = Some(Instant::now());
                        if let Ok(mut s) = status.lock() {
                            s.src = ps.clone();
                            s.duration = ndur;
                            s.position = 0.0;
                            s.playing = true;
                            s.paused = false;
                            s.ended = false;
                            s.handoff = s.handoff.wrapping_add(1);
                        }
                        plog(&format!(
                            "HARD 硬接 -> {}",
                            ps.chars().take(120).collect::<String>()
                        ));
                    }
                } else {
                    eng.pending_at = None;
                }
            }
        }

        // 同步到 Windows 系统媒体面板：任务栏弹窗显示曲名，媒体键可控制播放
        let (cur_src, cur_playing, cur_paused, cur_pos, cur_dur) = match status.lock() {
            Ok(s) => (s.src.clone(), s.playing, s.paused, s.position, s.duration),
            Err(_) => (String::new(), false, false, 0.0, 0.0),
        };
        if !cur_src.is_empty() && cur_src != smtc_src {
            let (t, a) = media_title(&cur_src);
            crate::platform::media().set_now_playing(&t, &a);
            smtc_src = cur_src.clone();
        }
        let st = if cur_playing {
            1u8
        } else if cur_paused {
            2u8
        } else {
            0u8
        };
        if st != smtc_state {
            crate::platform::media().set_playing(cur_playing, cur_paused);
            smtc_state = st;
        }
        if cur_playing {
            crate::platform::media().set_position(cur_pos, cur_dur);
        }

        // 断点续播：每 5 秒把「播到哪、什么位置」落盘，下次启动原处接着放。
        // 只在真正出声时才写：如果停在"恢复出来的暂停态"，反复写同一个位置，
        // 下次启动又会拿出同一条记录，看起来就是"永远回到那一段"。
        if resume_t0.elapsed().as_secs() >= 5
            && !cur_src.is_empty()
            && cur_dur > 1.0
            && cur_playing
            && !cur_paused
        {
            resume_t0 = Instant::now();
            let path = crate::platform::data_dir().join("resume.json");
            let body = format!(
                "{{\"src\":{},\"pos\":{:.2},\"dur\":{:.1}}}",
                serde_json::to_string(&cur_src).unwrap_or_else(|_| "\"\"".into()),
                cur_pos,
                cur_dur
            );
            if let Ok(mut f) = std::fs::File::create(&path) {
                use std::io::Write;
                let _ = f.write_all(body.as_bytes());
            }
        }
    }
}

/// 从音源 URL 里取出「歌名 / 歌手」，供系统媒体面板显示。
pub(crate) fn media_title(src: &str) -> (String, String) {
    let query = src.split_once('?').map(|(_, q)| q).unwrap_or("");
    let mut raw = String::new();
    for kv in query.split('&') {
        if let Some(v) = kv.strip_prefix("u=").or_else(|| kv.strip_prefix("p=")) {
            raw = v.to_string();
            break;
        }
    }
    if raw.is_empty() {
        raw = src.to_string();
    }
    let decoded = pct_decode(&raw);
    let last = decoded
        .rsplit(|c| c == '/' || c == '\\')
        .next()
        .unwrap_or("")
        .to_string();
    let stem = match last.rsplit_once('.') {
        Some((s, _)) => s.to_string(),
        None => last,
    };
    match stem.split_once(" - ") {
        Some((a, t)) => (t.trim().to_string(), a.trim().to_string()),
        None => (stem.trim().to_string(), String::new()),
    }
}

/// 轻量 percent 解码：%XX 还原为字节，非法序列原样保留。
fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = (b[i + 1] as char).to_digit(16);
            let l = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (h, l) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}
