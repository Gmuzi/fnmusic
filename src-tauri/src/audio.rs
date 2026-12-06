// 基于 symphonia 的自有解码源。
//
// 为什么不用 rodio::Decoder：rodio 把输入包成 ReadSeekSource，其 byte_len() 硬编码
// 返回 None；而 symphonia 的 FLAC demuxer 只要发现「可 seek」就强制要求总长度，
// 拿不到直接报 Unseekable —— 所以走 rodio::Decoder 这条路，seek 永远失败。
//
// 这里自己实现 MediaSource（如实上报 byte_len）+ 自己实现 rodio::Source，
// 让解码器拿到真实总长，seek 才能真正落点。

use rodio::Source;
use std::io::{Read, Seek, SeekFrom};
use std::sync::Arc;
use std::time::Duration;
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder as SymDecoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::player::ReadSeek;

/// 把任意 Read+Seek 包成 symphonia 认的 MediaSource，关键在于如实给出总长度。
struct StreamSource {
    inner: Box<dyn ReadSeek>,
    total: Option<u64>,
}

impl Read for StreamSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.inner.read(buf)
    }
}

impl Seek for StreamSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

impl MediaSource for StreamSource {
    fn is_seekable(&self) -> bool {
        self.total.is_some()
    }
    fn byte_len(&self) -> Option<u64> {
        self.total
    }
}

pub struct SymphoniaSource {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn SymDecoder>,
    track_id: u32,
    sample_buf: Option<SampleBuffer<f32>>,
    buf: Vec<f32>,
    idx: usize,
    pub sample_rate: u32,
    pub channels: u16,
    total_secs: f64,
    eof: bool,
    /// 已经解出来的音频时长（秒），用来区分"真的放完了"和"网络抖了一下"
    decoded_secs: f64,
    /// 上一次向外吐样本的时刻，用来量解码/取数停顿
    last_pull: Option<std::time::Instant>,
}

// FormatReader 非 Send，但整个源被移进音频线程独占使用，不会跨线程共享。
unsafe impl Send for SymphoniaSource {}

impl SymphoniaSource {
    /// 打开音频并定位到 start_secs 秒处。
    /// 返回 (源, 总时长秒)。总时长拿不到时为 0。
    pub fn open(
        inner: Box<dyn ReadSeek>,
        total_bytes: Option<u64>,
        ext: Option<&str>,
        start_secs: f64,
    ) -> Result<(Self, f64), String> {
        let media = StreamSource {
            inner,
            total: total_bytes.filter(|&n| n > 0),
        };
        let mss = MediaSourceStream::new(Box::new(media), MediaSourceStreamOptions::default());

        let mut hint = Hint::new();
        if let Some(e) = ext {
            hint.with_extension(e);
        }

        let probed = symphonia::default::get_probe()
            .format(
                &hint,
                mss,
                &FormatOptions {
                    enable_gapless: true,
                    ..Default::default()
                },
                &MetadataOptions::default(),
            )
            .map_err(|e| format!("无法识别音频格式: {}", e))?;

        let reader = probed.format;
        let track = reader
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| "音频中没有可解码的音轨".to_string())?;
        let track_id = track.id;
        let params = track.codec_params.clone();
        let sample_rate = params.sample_rate.unwrap_or(44100);
        let channels = params.channels.map(|c| c.count() as u16).unwrap_or(2);
        let total_secs = params
            .n_frames
            .map(|n| n as f64 / sample_rate as f64)
            .or_else(|| {
                params.time_base.and_then(|tb| {
                    params.n_frames.map(|n| {
                        let t = tb.calc_time(n);
                        t.seconds as f64 + t.frac
                    })
                })
            })
            .unwrap_or(0.0);

        let decoder = symphonia::default::get_codecs()
            .make(&params, &DecoderOptions::default())
            .map_err(|e| format!("不支持的编码: {}", e))?;

        let mut src = SymphoniaSource {
            reader,
            decoder,
            track_id,
            sample_buf: None,
            buf: Vec::new(),
            idx: 0,
            sample_rate,
            channels: channels.max(1),
            total_secs,
            eof: false,
            decoded_secs: 0.0,
            last_pull: None,
        };

        if start_secs > 0.05 {
            src.seek_to(start_secs)?;
        }
        Ok((src, total_secs))
    }

    fn seek_to(&mut self, secs: f64) -> Result<(), String> {
        let t = Duration::from_secs_f64(secs.max(0.0));
        self.reader
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: t.into(), // symphonia 0.5 要求 units::Time，不能直接传 Duration
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("定位失败: {}", e))?;
        self.buf.clear();
        self.idx = 0;
        self.eof = false;
        Ok(())
    }

    /// 取下一个包。NAS 长连接被回收、家里网络抖一下，next_packet 会直接报 IO 错。
    /// 以前这里一律当成"这首歌放完了"，于是剩下的部分被整段丢掉、同一 Sink 里排好的下一首
    /// 提前顶上来——听感就是"没唱完就跳歌，中间静一大段"。现在先重试，只有确实到结尾才收工。
    fn next_packet_retry(&mut self) -> Option<symphonia::core::formats::Packet> {
        if let Ok(p) = self.reader.next_packet() {
            return Some(p);
        }
        // 离结尾不到 2 秒，就当作正常放完，不用在这儿干等
        let near_end = self.total_secs > 0.0 && self.decoded_secs >= self.total_secs - 2.0;
        if near_end {
            return None;
        }
        for _ in 0..80 {
            std::thread::sleep(std::time::Duration::from_millis(50));
            if let Ok(p) = self.reader.next_packet() {
                crate::player::plog("取包重试成功（网络抖动已恢复）");
                return Some(p);
            }
        }
        None
    }

    fn decode_next(&mut self) -> bool {
        loop {
            let packet = match self.next_packet_retry() {
                Some(p) => p,
                None => {
                    self.eof = true;
                    return false;
                }
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            match self.decoder.decode(&packet) {
                Ok(audio) => {
                    let spec = *audio.spec();
                    let cap = audio.capacity() as u64;
                    if self
                        .sample_buf
                        .as_ref()
                        .map(|b| b.capacity() < cap as usize)
                        .unwrap_or(true)
                    {
                        self.sample_buf = Some(SampleBuffer::<f32>::new(cap, spec));
                    }
                    self.sample_rate = spec.rate;
                    self.channels = spec.channels.count() as u16;
                    if let Some(sb) = self.sample_buf.as_mut() {
                        sb.copy_interleaved_ref(audio);
                        self.buf.clear();
                        self.buf.extend_from_slice(sb.samples());
                        self.idx = 0;
                        let ch = self.channels.max(1) as f64;
                        let rate = self.sample_rate.max(1) as f64;
                        self.decoded_secs += self.buf.len() as f64 / (ch * rate);
                        if !self.buf.is_empty() {
                            return true;
                        }
                    }
                }
                Err(SymError::DecodeError(_)) => continue,
                Err(_) => {
                    self.eof = true;
                    return false;
                }
            }
        }
    }
}

impl Iterator for SymphoniaSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.idx >= self.buf.len() {
            // 解码卡顿计量：两次取样本之间隔太久，说明取数/解码被网络拖住了
            let now = std::time::Instant::now();
            let gap = self
                .last_pull
                .map(|t| now.duration_since(t).as_millis() as u64)
                .unwrap_or(0);
            self.last_pull = Some(now);
            // 正常播放时，每解一个包（约 100ms 音频）才会走到这里，
            // 所以门槛必须高于"一个包"的时长，否则日志会被正常节奏刷屏。
            if gap > 300 {
                crate::player::DECODE_STALLS
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let mut m = crate::player::MAX_STALL_MS
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                if gap > *m {
                    *m = gap;
                }
                crate::player::plog(&format!("解码停顿 {}ms", gap));
            } else if gap > 0 {
                self.last_pull = Some(now);
            }
            if self.eof || !self.decode_next() {
                return None;
            }
            self.last_pull = Some(std::time::Instant::now());
        }
        let v = self.buf[self.idx];
        self.idx += 1;
        Some(v)
    }
}

impl Source for SymphoniaSource {
    fn current_frame_len(&self) -> Option<usize> {
        if self.eof && self.idx >= self.buf.len() {
            return Some(0);
        }
        Some(self.buf.len().saturating_sub(self.idx).max(1))
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        if self.total_secs > 0.0 {
            Some(Duration::from_secs_f64(self.total_secs))
        } else {
            None
        }
    }
}

/// 命令行自检：不依赖音频设备，直接解码指定文件、从指定秒数开始取两秒样本。
/// 用法：fnmusic.exe --audio-selftest "D:\a.flac" 60
pub fn selftest(path: &str, secs: f64) -> String {
    let f = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return format!("打开失败: {}", e),
    };
    let len = f.metadata().ok().map(|m| m.len());
    let ext = std::path::Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_string());
    let r: Box<dyn ReadSeek> = Box::new(std::io::BufReader::new(f));
    match SymphoniaSource::open(r, len, ext.as_deref(), secs) {
        Ok((mut s, dur)) => {
            let mut n = 0usize;
            let mut peak = 0f32;
            let mut sum = 0f64;
            let rate = s.sample_rate as usize;
            let ch = s.channels.max(1) as usize;
            let cap = (rate * ch * 2).max(1);
            for v in s.by_ref().take(cap) {
                n += 1;
                if v.abs() > peak {
                    peak = v.abs();
                }
                sum += (v as f64) * (v as f64);
            }
            let rms = if n > 0 { (sum / n as f64).sqrt() } else { 0.0 };
            format!(
                "OK 时长={:.3}s 起点={:.2}s 取出样本={} 峰值={:.4} RMS={:.4}",
                dur, secs, n, peak, rms
            )
        }
        Err(e) => format!("失败: {}", e),
    }
}

// ===========================================================================
// 音频回调解耦：解码搬到独立线程，回调里只做一次无锁取数
//
// 之前的实现里 SymphoniaSource 被直接 append 给 Sink，而 rodio 的混音器是在
// 音频回调线程里拉样本的 —— 等于把"读网络 + FLAC 解码"塞进 10ms 的硬截止线里。
// CPU 占用再低也没用，只要某次读一次 256KB 卡了 30ms，回调就断粮。
//
// 现在：生产者线程解码 -> 无锁环形缓冲(2.5 秒) -> 回调只 pop 一个 f32。
// 顺带把回调线程挂进 MMCSS 的 Pro Audio，别让它在 Windows 上被随便抢占。
// ===========================================================================

use std::cell::{Cell, UnsafeCell};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// 单生产者单消费者环形缓冲（f32），读写都不加锁，回调里不会阻塞
pub struct Ring {
    buf: Box<[UnsafeCell<f32>]>,
    cap: usize,
    head: AtomicUsize,
    tail: AtomicUsize,
}

unsafe impl Send for Ring {}
unsafe impl Sync for Ring {}

impl Ring {
    fn new(cap: usize) -> Self {
        let mut v = Vec::with_capacity(cap);
        v.resize_with(cap, || UnsafeCell::new(0.0));
        Ring {
            buf: v.into_boxed_slice(),
            cap,
            head: AtomicUsize::new(0),
            tail: AtomicUsize::new(0),
        }
    }

    fn len(&self) -> usize {
        let h = self.head.load(Ordering::Acquire);
        let t = self.tail.load(Ordering::Acquire);
        h.wrapping_sub(t)
    }

    fn push(&self, v: f32) -> bool {
        let h = self.head.load(Ordering::Relaxed);
        let t = self.tail.load(Ordering::Acquire);
        if h.wrapping_sub(t) >= self.cap {
            return false;
        }
        unsafe {
            *self.buf[h % self.cap].get() = v;
        }
        self.head.store(h.wrapping_add(1), Ordering::Release);
        true
    }

    fn pop(&self) -> Option<f32> {
        let t = self.tail.load(Ordering::Relaxed);
        let h = self.head.load(Ordering::Acquire);
        if t == h {
            return None;
        }
        let v = unsafe { *self.buf[t % self.cap].get() };
        self.tail.store(t.wrapping_add(1), Ordering::Release);
        Some(v)
    }
}

/// 音频回调里两次取样本之间的最大间隔（微秒），用来判断回调有没有被饿着
pub static CB_MAX_GAP_US: AtomicUsize = AtomicUsize::new(0);
/// 回调间隔超过 40ms 的次数（40ms ≈ 4 个 10ms 周期）
pub static CB_LATE: AtomicUsize = AtomicUsize::new(0);
/// 回调里取数时环形缓冲是空的次数（真正的断粮，会听到"嗒"）
pub static AUDIO_UNDERRUNS: AtomicUsize = AtomicUsize::new(0);
/// 生产者丢了样本的次数（应为 0；非 0 就是破音来源）
pub static SAMPLE_DROPS: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static LAST_CB: Cell<Option<std::time::Instant>> = Cell::new(None);
    static MMCSS_ON: Cell<bool> = Cell::new(false);
}



pub struct BufferedSource {
    ring: Arc<Ring>,
    done: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    channels: u16,
    sample_rate: u32,
    total: Option<Duration>,
    started: bool,
}

impl BufferedSource {
    /// 预灌 0.4 秒再交给 sink，避免一开始就放静音
    pub fn new(mut inner: SymphoniaSource) -> Self {
        let channels = inner.channels();
        let sample_rate = inner.sample_rate();
        let total = inner.total_duration();
        let ch = channels.max(1) as usize;
        let cap = (sample_rate as usize * ch * 5) / 2; // 2.5 秒
        let ring = Arc::new(Ring::new(cap.max(8192)));
        let done = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));

        let r2 = ring.clone();
        let d2 = done.clone();
        let s2 = stop.clone();
        // 生产者：先确认有余量再去取采样，绝不会"取了放不进去"把采样丢掉
        std::thread::spawn(move || {
            let cap = r2.cap;
            loop {
                if s2.load(Ordering::Relaxed) {
                    return;
                }
                let mut pushed = 0usize;
                loop {
                    if s2.load(Ordering::Relaxed) {
                        return;
                    }
                    // 关键：先看空间。满就退出内层，不消耗解码器里的样本
                    if r2.len() + 1 > cap {
                        break;
                    }
                    match inner.next() {
                        Some(v) => {
                            if !r2.push(v) {
                                SAMPLE_DROPS.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            pushed += 1;
                            if pushed >= 8192 {
                                break;
                            }
                        }
                        None => {
                            d2.store(true, Ordering::Release);
                            return;
                        }
                    }
                }
                if pushed == 0 {
                    std::thread::sleep(Duration::from_millis(3));
                }
            }
        });

        // 等一小会儿，让缓冲先攒起来
        let want = (sample_rate as usize * ch * 2) / 5;
        let t0 = std::time::Instant::now();
        while ring.len() < want && !done.load(Ordering::Relaxed) && t0.elapsed().as_millis() < 3000 {
            std::thread::sleep(Duration::from_millis(5));
        }

        BufferedSource {
            ring,
            done,
            stop,
            channels,
            sample_rate,
            total,
            started: false,
        }
    }
}

impl Drop for BufferedSource {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl Iterator for BufferedSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if !self.started {
            self.started = true;
            MMCSS_ON.with(|f| {
                if !f.get() {
                    f.set(true);
                    crate::platform::priority().boost_audio_thread();
                }
            });
        } else {
            LAST_CB.with(|cell| {
                let now = std::time::Instant::now();
                if let Some(prev) = cell.get() {
                    let us = now.duration_since(prev).as_micros() as usize;
                    if us > 40_000 {
                        CB_LATE.fetch_add(1, Ordering::Relaxed);
                        crate::player::plog(&format!("回调长间隔 {}ms", us / 1000));
                    }
                    let mut cur = CB_MAX_GAP_US.load(Ordering::Relaxed);
                    while us > cur {
                        match CB_MAX_GAP_US.compare_exchange(
                            cur,
                            us,
                            Ordering::Relaxed,
                            Ordering::Relaxed,
                        ) {
                            Ok(_) => break,
                            Err(v) => cur = v,
                        }
                    }
                }
                cell.set(Some(now));
            });
        }
        match self.ring.pop() {
            Some(v) => Some(v),
            None => {
                if self.done.load(Ordering::Relaxed) {
                    None
                } else {
                    // 生产者暂时落后：先出静音，绝不 return None（那会让 sink 直接结束）
                    if AUDIO_UNDERRUNS.fetch_add(1, Ordering::Relaxed) == 0 {
                        crate::player::plog("音频欠载：回调取不到样本，补静音");
                    }
                    Some(0.0)
                }
            }
        }
    }
}

impl Source for BufferedSource {
    fn current_frame_len(&self) -> Option<usize> {
        if self.done.load(Ordering::Relaxed) && self.ring.len() == 0 {
            return Some(0);
        }
        Some(self.ring.len().max(1))
    }

    fn channels(&self) -> u16 {
        self.channels
    }

    fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        self.total
    }
}
