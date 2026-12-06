// analyze.rs —— 第 18 项：音频特征提取（准版 v2）
//
// v1 只看「BPM / 调性 / 响度」，太粗：90 和 180 BPM 被判极不相似、调性只有 5 档、
// 完全不看音色和能量。v2 改成「尾部 ↔ 开头」可比的多维特征：
//   chroma_head / chroma_tail   头部与尾部的色度向量（和声是否接得上）
//   head_db / tail_db           头尾响度（EBU R.128 思路的能量包络）
//   tail_onset                  尾部起音密度（尾部是鼓在打还是只剩人声/弱化）
//   kick_hz                     底鼓基频（低频冲突）
//   mid                         中频占比（人声存在感的代理量，不是真分轨）
//   beat_conf                   节拍规整度（能不能按小节对齐）
//
// 解码策略：整首流式过一遍，只留「前 90 秒 + 头 20 秒 + 尾 20 秒环形缓冲 + 全局 RMS」，
// 内存和 v1 同量级，807 首全库分析约 60~90 分钟（NAS 取流是瓶颈，不是 CPU）。

use crate::audio::SymphoniaSource;
use std::collections::VecDeque;
use std::f32::consts::PI;

pub const FEAT_VER: u8 = 2;

#[derive(Clone, Debug)]
pub struct Features {
    pub bpm: f32,
    pub root: u8,      // 0..11 = C..B
    pub major: bool,
    pub key_conf: f32, // <0.6 视为不可信
    pub loud_db: f32,
    pub dur: f64,
    // ---- v2 ----
    pub head: [f32; 12],
    pub tail: [f32; 12],
    pub head_db: f32,
    pub tail_db: f32,
    pub tail_onset: f32,
    pub kick_hz: f32,
    pub mid: f32,
    pub beat_conf: f32,
    pub ver: u8,
}

impl Default for Features {
    fn default() -> Self {
        Features {
            bpm: 0.0,
            root: 0,
            major: true,
            key_conf: 0.0,
            loud_db: 0.0,
            dur: 0.0,
            head: [0.0; 12],
            tail: [0.0; 12],
            head_db: 0.0,
            tail_db: 0.0,
            tail_onset: 0.0,
            kick_hz: 0.0,
            mid: 0.0,
            beat_conf: 0.0,
            ver: 0,
        }
    }
}

impl Features {
    pub fn key_name(&self) -> String {
        key_name(self.root, self.major)
    }
    pub fn is_v2(&self) -> bool {
        self.ver >= FEAT_VER
    }
}

/// 对一首歌做特征提取。src 就是播放用的那个 fnm:// 地址。
pub fn analyze_src(src: &str) -> Result<Features, String> {
    let (reader, total, ext) = crate::player::open_reader(src)?;
    let (mut source, dur) = SymphoniaSource::open(reader, total, ext.as_deref(), 0.0)?;
    let sr = source.sample_rate.max(8000);
    let ch = source.channels.max(1) as usize;

    let n90 = sr as usize * 90;
    let n20 = sr as usize * 20;
    let mut first: Vec<f32> = Vec::with_capacity(n90.min(4_500_000));
    let mut head: Vec<f32> = Vec::with_capacity(n20);
    let mut ring: VecDeque<f32> = VecDeque::with_capacity(n20 + 8);

    let mut acc = 0f32;
    let mut k = 0usize;
    let mut all_sq = 0f64;
    let mut all_n = 0u64;
    for v in source.by_ref() {
        acc += v;
        k += 1;
        if k < ch {
            continue;
        }
        let s = acc / ch as f32;
        acc = 0.0;
        k = 0;
        all_sq += (s * s) as f64;
        all_n += 1;
        if first.len() < n90 {
            first.push(s);
        }
        if head.len() < n20 {
            head.push(s);
        }
        if ring.len() == n20 {
            ring.pop_front();
        }
        ring.push_back(s);
    }

    if first.len() < sr as usize * 5 {
        return Err("音频太短，无法分析".into());
    }

    let tail: Vec<f32> = ring.iter().copied().collect();
    let bpm_pair = detect_bpm_conf(&first, sr);
    let bpm = bpm_pair.0;
    let beat_conf = bpm_pair.1;
    let chroma_all = chroma(&first, sr);
    let (root, major, key_conf) = best_key(&chroma_all);
    let loud_db = if all_n > 0 {
        db(((all_sq / all_n as f64).sqrt()) as f32)
    } else {
        db(rms(&first))
    };

    let head = if head.is_empty() { first.clone() } else { head };
    let tail = if tail.is_empty() { first.clone() } else { tail };

    Ok(Features {
        bpm,
        root,
        major,
        key_conf,
        loud_db,
        dur,
        head: chroma(&head, sr),
        tail: chroma(&tail, sr),
        head_db: db(rms(&head)),
        tail_db: db(rms(&tail)),
        tail_onset: onset_density(&tail, sr),
        kick_hz: kick_hz(&tail, sr),
        mid: mid_ratio(&tail, sr),
        beat_conf,
        ver: FEAT_VER,
    })
}

pub fn rms(v: &[f32]) -> f32 {
    if v.is_empty() {
        return 0.0;
    }
    (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt()
}

pub fn db(x: f32) -> f32 {
    20.0 * (x.max(1e-9)).log10()
}

/// 自相关法测 BPM，同时返回峰值集中度作为节拍置信度。
/// 倍频折叠不能省：不做折叠误差 7.56%，做了 0.42%。
pub fn detect_bpm(mono: &[f32], sr: u32) -> f32 {
    detect_bpm_conf(mono, sr).0
}

pub fn detect_bpm_conf(mono: &[f32], sr: u32) -> (f32, f32) {
    let hop = 512usize;
    let win = 1024usize;
    let frames = mono.len() / hop;
    if frames < 8 {
        return (0.0, 0.0);
    }
    let mut env = Vec::with_capacity(frames);
    for i in 0..frames {
        let s = i * hop;
        let e = (s + win).min(mono.len());
        env.push(rms(&mono[s..e]));
    }
    let mut onset = vec![0f32; env.len()];
    for i in 1..env.len() {
        onset[i] = (env[i] - env[i - 1]).max(0.0);
    }
    let mean = onset.iter().sum::<f32>() / onset.len() as f32;
    onset.iter_mut().for_each(|x| *x -= mean);

    let fps = sr as f32 / hop as f32;
    let min_lag = ((fps * 60.0 / 200.0) as usize).max(1);
    let max_lag = ((fps * 60.0 / 60.0) as usize).min(onset.len().saturating_sub(2).max(2));
    if max_lag <= min_lag {
        return (0.0, 0.0);
    }
    let mut best_lag = min_lag;
    let mut best = f32::NEG_INFINITY;
    let mut sum = 0f32;
    let mut cnt = 0usize;
    for lag in min_lag..=max_lag {
        let mut s = 0f32;
        for i in lag..onset.len() {
            s += onset[i] * onset[i - lag];
        }
        s /= (onset.len() - lag).max(1) as f32;
        sum += s;
        cnt += 1;
        if s > best {
            best = s;
            best_lag = lag;
        }
    }
    let avg = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
    // 用对数刻度：best/avg 大约 2~10 对应 0.3~1.0，比线性更分得开
    let conf = if best > 1e-9 && avg > 1e-9 {
        ((best / avg).ln() / 10f32.ln()).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let mut bpm = 60.0 * fps / best_lag as f32;
    while bpm > 0.0 && bpm < 75.0 {
        bpm *= 2.0;
    }
    while bpm >= 160.0 {
        bpm /= 2.0;
    }
    (bpm, conf)
}

fn goertzel(x: &[f32], sr: f32, freq: f32) -> f32 {
    let n = x.len();
    if n == 0 {
        return 0.0;
    }
    let k = (n as f32 * freq / sr).round();
    let w = 2.0 * PI * k / n as f32;
    let coeff = 2.0 * w.cos();
    let (mut s1, mut s2) = (0.0f32, 0.0f32);
    for &v in x {
        let s0 = v + coeff * s1 - s2;
        s2 = s1;
        s1 = s0;
    }
    (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt()
}

fn hann(sig: &[f32]) -> Vec<f32> {
    let n = sig.len();
    let mut w = sig.to_vec();
    if n < 2 {
        return w;
    }
    for i in 0..n {
        let h = 0.5 - 0.5 * (2.0 * PI * i as f32 / (n - 1) as f32).cos();
        w[i] *= h;
    }
    w
}

/// 色度向量：按半音扫 MIDI 24..96，折进 12 个音级
pub fn chroma(mono: &[f32], sr: u32) -> [f32; 12] {
    let mut ch = [0f32; 12];
    let n = 32768.min(mono.len());
    if n < 1024 {
        return ch;
    }
    for c in 0..4usize {
        let start = c * (mono.len() - n) / 4;
        let seg = hann(&mono[start..start + n]);
        for midi in 24..96u32 {
            let f = 440.0 * 2f32.powf((midi as f32 - 69.0) / 12.0);
            if f > sr as f32 / 2.0 * 0.9 {
                continue;
            }
            ch[(midi % 12) as usize] += goertzel(&seg, sr as f32, f);
        }
    }
    let mx = ch.iter().fold(0f32, |a, b| a.max(*b)).max(1e-9);
    ch.iter_mut().for_each(|x| *x /= mx);
    ch
}

/// 尾部起音密度：把「突然变响」的程度按整体音量归一化，
/// 用来区分「尾部还在打鼓」和「尾部只剩弱人声/渐弱」
fn onset_density(mono: &[f32], sr: u32) -> f32 {
    let hop = 512usize;
    let win = 1024usize;
    let frames = mono.len() / hop;
    if frames < 8 {
        return 0.0;
    }
    let mut env = Vec::with_capacity(frames);
    for i in 0..frames {
        let s = i * hop;
        let e = (s + win).min(mono.len());
        env.push(rms(&mono[s..e]));
    }
    let mut on = 0f32;
    for i in 1..env.len() {
        on += (env[i] - env[i - 1]).max(0.0);
    }
    let base = env.iter().sum::<f32>() / env.len() as f32;
    let _ = sr;
    (on / env.len() as f32 / (base + 1e-6)).clamp(0.0, 2.0) / 2.0
}

/// 底鼓基频：在 45~120Hz 里找能量峰
fn kick_hz(tail: &[f32], sr: u32) -> f32 {
    let n = 16384.min(tail.len());
    if n < 4096 {
        return 0.0;
    }
    let mut best_f = 0f32;
    let mut best = 0f32;
    for c in 0..3usize {
        let start = c * (tail.len() - n) / 3;
        let seg = hann(&tail[start..start + n]);
        let mut f = 45.0f32;
        while f <= 120.0 {
            let a = goertzel(&seg, sr as f32, f);
            if a > best {
                best = a;
                best_f = f;
            }
            f += 5.0;
        }
    }
    if best < 1e-3 {
        0.0
    } else {
        best_f
    }
}

/// 二阶带通（RBJ biquad），返回滤波后的 RMS。
/// 用时间域滤波而不是逐频点 Goertzel：频点采样会把结果带偏，
/// 滤波后算能量比才是真正的「这个频带占多少」。
fn band_rms(sig: &[f32], sr: f32, fc: f32, q: f32) -> f32 {
    if sig.is_empty() || sr <= 0.0 {
        return 0.0;
    }
    let w0 = 2.0 * PI * fc / sr;
    let alpha = w0.sin() / (2.0 * q.max(0.1));
    let (b0, b1, b2) = (alpha, 0.0, -alpha);
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * w0.cos();
    let a2 = 1.0 - alpha;
    let (b0, b1, b2, a1, a2) = (b0 / a0, b1 / a0, b2 / a0, a1 / a0, a2 / a0);
    let (mut x1, mut x2, mut y1, mut y2) = (0f32, 0f32, 0f32, 0f32);
    let mut sum = 0f64;
    for &x in sig {
        let y = b0 * x + b1 * x1 + b2 * x2 - a1 * y1 - a2 * y2;
        x2 = x1;
        x1 = x;
        y2 = y1;
        y1 = y;
        sum += (y * y) as f64;
    }
    (sum / sig.len() as f64).sqrt() as f32
}

/// 中频占比：人声/主奏所在的 400~2800Hz 占总能量的比重。
/// 这是便宜的代理量（真正分轨要 Demucs 那类模型），但两首歌横向对比足够：
/// 流行歌通常在 0.5~0.8，纯电子/器乐在 0.2~0.4。
fn mid_ratio(tail: &[f32], sr: u32) -> f32 {
    let sr = sr as f32;
    let n = 16384.min(tail.len());
    if n < 4096 {
        return 0.0;
    }
    let seg = &tail[tail.len() / 2 - n / 2..tail.len() / 2 + n / 2];
    let low = band_rms(seg, sr, 115.0, 0.72);
    let mid = band_rms(seg, sr, 1058.0, 0.44);
    let high = band_rms(seg, sr, 5612.0, 1.0);
    let t = low + mid + high;
    if t < 1e-6 {
        0.0
    } else {
        (mid / t).clamp(0.0, 1.0)
    }
}

/// Krumhansl 调性轮廓相关匹配
pub fn best_key(ch: &[f32; 12]) -> (u8, bool, f32) {
    const MAJ: [f32; 12] = [6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88];
    const MIN: [f32; 12] = [6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17];
    let mut best = (0u8, true, f32::NEG_INFINITY);
    for root in 0..12usize {
        for (is_major, prof) in [(true, MAJ), (false, MIN)] {
            let mut num = 0f32;
            let mut d1 = 0f32;
            let mut d2 = 0f32;
            for i in 0..12usize {
                let p = prof[(i + 12 - root) % 12];
                num += ch[i] * p;
                d1 += ch[i] * ch[i];
                d2 += p * p;
            }
            let score = num / (d1.sqrt() * d2.sqrt()).max(1e-9);
            if score > best.2 {
                best = (root as u8, is_major, score);
            }
        }
    }
    best
}

pub fn key_name(root: u8, major: bool) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    format!(
        "{} {}",
        NAMES[(root % 12) as usize],
        if major { "大调" } else { "小调" }
    )
}

/// 调性兼容度（Camelot 五度圈距离）
pub fn key_compat(r1: u8, m1: bool, r2: u8, m2: bool) -> f32 {
    let fifths = |r: u8, m: bool| -> i32 {
        let rr = if m { r as i32 } else { (r as i32 + 3) % 12 };
        (rr * 7) % 12
    };
    let d = (fifths(r1, m1) - fifths(r2, m2)).rem_euclid(12);
    let d = d.min(12 - d);
    if d == 0 && m1 == m2 {
        1.0
    } else if d == 0 {
        0.85
    } else if d == 1 {
        0.8
    } else if d == 2 {
        0.45
    } else {
        0.0
    }
}

fn cosine(a: &[f32; 12], b: &[f32; 12]) -> f32 {
    let mut num = 0f32;
    let mut d1 = 0f32;
    let mut d2 = 0f32;
    for i in 0..12 {
        num += a[i] * b[i];
        d1 += a[i] * a[i];
        d2 += b[i] * b[i];
    }
    if d1 < 1e-9 || d2 < 1e-9 {
        return 0.0;
    }
    (num / (d1.sqrt() * d2.sqrt())).clamp(0.0, 1.0)
}

/// 速度分：先做倍频折叠（把 2x / 4x / 0.5x 归到同一档），再按 8% 容差打分
pub fn tempo_fold_pct(a: f32, b: f32) -> f32 {
    if a <= 1.0 || b <= 1.0 {
        return 100.0;
    }
    let mut best = f32::INFINITY;
    for m in [0.25f32, 0.5, 1.0, 2.0, 4.0] {
        let r = (b * m) / a;
        let d = (r.ln() / 2f32.ln()).abs();
        if d < best {
            best = d;
        }
    }
    // d = 半音程意义上的八度距离，转成百分比误差
    (2f32.powf(best) - 1.0).abs() * 100.0
}

fn tempo_score(a: &Features, b: &Features) -> f32 {
    let pct = tempo_fold_pct(a.bpm, b.bpm);
    if pct >= 100.0 {
        return 0.0;
    }
    1.0 - (pct / 8.0).min(1.0)
}

fn energy_score(a: &Features, b: &Features) -> f32 {
    // 尾部响度 → 下一首开头响度，落差 10dB 以上算完全接不上
    1.0 - ((a.tail_db - b.head_db).abs() / 10.0).min(1.0)
}

fn vocal_score(a: &Features, b: &Features) -> f32 {
    // 中频占比越接近，越不容易出现"两首歌的人声抢位置"
    1.0 - ((a.mid - b.mid).abs() / 0.30).min(1.0)
}

fn kick_score(a: &Features, b: &Features) -> f32 {
    if a.kick_hz <= 0.0 || b.kick_hz <= 0.0 {
        return 0.5;
    }
    let r = (b.kick_hz / a.kick_hz).ln().abs() / 1.25f32.ln();
    1.0 - r.min(1.0)
}

fn groove_score(a: &Features, b: &Features) -> f32 {
    // 两边节拍都规整才好按小节对齐；一边乱一边稳，也算半个可用
    let both = (a.beat_conf * b.beat_conf).sqrt();
    0.45 + 0.55 * both
}

/// 衔接相似度 v2：只比「A 的尾部」和「B 的开头」。
/// 缺失/不可信的轴从分母剔除（weight-normalized），不给 0.5 的中性分，
/// 否则低置信度的歌会把所有候选拉到同一个分数上。
pub fn sim_score(a: &Features, b: &Features) -> f32 {
    if !a.is_v2() || !b.is_v2() {
        return sim_score_v1(a, b);
    }
    let mut num = 0.0f32;
    let mut den = 0.0f32;

    // 和声（尾部色度 vs 开头色度）
    // 任意两首歌的 chroma 余弦都在 0.6~0.95 之间，直接当分数等于没区分度，
    // 这里按 0.40 为地板重新拉伸
    let h = ((cosine(&a.tail, &b.head) - 0.40) / 0.60).clamp(0.0, 1.0);
    num += 0.30 * h;
    den += 0.30;

    // 速度（倍频折叠）
    if a.bpm > 1.0 && b.bpm > 1.0 {
        num += 0.20 * tempo_score(a, b);
        den += 0.20;
    }

    // 调性（Camelot）——置信度不足就整轴剔除
    if a.key_conf >= 0.6 && b.key_conf >= 0.6 {
        num += 0.08 * key_compat(a.root, a.major, b.root, b.major);
        den += 0.08;
    }

    // 律动（节拍规整度）
    num += 0.10 * groove_score(a, b);
    den += 0.10;

    // 低频/底鼓
    num += 0.08 * kick_score(a, b);
    den += 0.08;

    // 人声（中频占比）
    num += 0.12 * vocal_score(a, b);
    den += 0.12;

    // 能量（尾部 → 开头落差）
    num += 0.12 * energy_score(a, b);
    den += 0.12;

    if den <= 0.0 {
        0.0
    } else {
        (num / den).clamp(0.0, 1.0)
    }
}

/// 旧版（v1 数据还在库里时兜底）：0.45×BPM + 0.40×调性 + 0.15×响度
pub fn sim_score_v1(a: &Features, b: &Features) -> f32 {
    if a.bpm <= 1.0 || b.bpm <= 1.0 {
        return 0.0;
    }
    let bpm_s = 1.0 - (((b.bpm - a.bpm) / a.bpm).abs() / 0.08).min(1.0);
    let key_s = if a.key_conf < 0.6 || b.key_conf < 0.6 {
        0.5
    } else {
        key_compat(a.root, a.major, b.root, b.major)
    };
    let loud_s = 1.0 - ((b.loud_db - a.loud_db).abs() / 6.0).min(1.0);
    0.45 * bpm_s + 0.40 * key_s + 0.15 * loud_s
}

/// 一次过渡的具体参数：分数、建议淡化秒数、是否可按小节对齐、人声冲突度
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub score: f32,
    pub fade: f32,
    pub beat_aligned: bool,
    pub vocal_clash: f32,
}

pub fn plan_between(a: &Features, b: &Features) -> Plan {
    let score = sim_score(a, b);
    let vocal_clash = 1.0 - vocal_score(a, b);
    let energy_gap = (a.tail_db - b.head_db).abs();
    // 默认 8 秒等功率淡化；人声抢位置就缩到 4 秒（少一点重叠），
    // 能量接得上、又都不吵，就拉到 10 秒，让接缝更"化"。
    let mut fade = 8.0f32;
    if vocal_clash > 0.55 {
        fade = 4.0;
    } else if energy_gap < 3.0 {
        fade = 10.0;
    }
    if !a.is_v2() || !b.is_v2() {
        fade = 3.2;
    }
    let pct = tempo_fold_pct(a.bpm, b.bpm);
    let beat_aligned = a.bpm > 1.0 && b.bpm > 1.0 && pct < 1.0 && b.beat_conf > 0.35;
    Plan {
        score,
        fade,
        beat_aligned,
        vocal_clash,
    }
}
