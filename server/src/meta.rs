//! 网络元数据补全：歌手头像 / 专辑封面 / 歌手简介。
//!
//! 源头用公开曲库的开放接口（免登录、免 key），拿到的图统一压成 300px JPEG 落盘，
//! 之后所有请求都走本地缓存，不再依赖外网 —— 外网挂了也只是新歌手暂时没有图。
//!
//! 匹配策略是「名字归一化完全相等」优先，专辑还多一层「用专辑里的曲名反查」，
//! 专治榜单合集、拼盘这种按专辑名搜不到的条目。

use serde_json::Value;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

/// 一次命中的结果
pub struct Hit {
    pub id: String,
    pub url: String,
    pub desc: String,
}

pub struct Fetcher {
    c: reqwest::Client,
}

/// 归一化：小写、去空格与常见标点，用来做「是不是同一个名字」的判定
fn norm(s: &str) -> String {
    s.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !"-—–_·・,，.。'\"“”‘’()（）[]【】&/".contains(*c)
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// 多歌手写法拆开：`伍佰 _ China Blue`、`许嵩 & 莫诗旎`、`A/B`
fn variants(name: &str) -> Vec<String> {
    let mut out = vec![name.trim().to_string()];
    for sep in [" _ ", "_", " & ", "&", " / ", "/", "、", "，", ","] {
        if name.contains(sep) {
            for part in name.split(sep) {
                let p = part.trim();
                if !p.is_empty() && p != name.trim() {
                    out.push(p.to_string());
                }
            }
        }
    }
    out
}

impl Fetcher {
    pub fn new() -> Self {
        let c = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(12))
            .user_agent(UA)
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Fetcher { c }
    }

    async fn json(&self, url: &str) -> Option<Value> {
        let r = self
            .c
            .get(url)
            .header("Referer", "https://music.163.com/")
            .send()
            .await
            .ok()?;
        r.json::<Value>().await.ok()
    }

    /// 歌手：搜索艺人 → 头像 + 简介
    pub async fn artist(&self, name: &str) -> Option<Hit> {
        for v in variants(name) {
            let u = format!(
                "https://music.163.com/api/search/get?s={}&type=100&limit=6&offset=0",
                urlencode(&v)
            );
            let j = match self.json(&u).await {
                Some(j) => j,
                None => continue,
            };
            let list = j.pointer("/result/artists").and_then(|x| x.as_array())?;
            let want = norm(&v);
            let hit = list
                .iter()
                .find(|a| norm(a.get("name").and_then(|x| x.as_str()).unwrap_or("")) == want);
            let a = match hit {
                Some(a) => a,
                None => continue,
            };
            let id = a.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
            let pic = a
                .get("picUrl")
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty())
                .or_else(|| a.get("img1v1Url").and_then(|x| x.as_str()))
                .unwrap_or("")
                .to_string();
            // 简介：接口多半有，但老歌手经常是空
            let mut desc = String::new();
            if id > 0 {
                if let Some(d) = self
                    .json(&format!("https://music.163.com/api/artist/{}", id))
                    .await
                {
                    desc = d
                        .pointer("/artist/briefDesc")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim()
                        .to_string();
                }
            }
            return Some(Hit {
                id: id.to_string(),
                url: pic,
                desc,
            });
        }
        None
    }

    /// 专辑：先按「专辑名 + 歌手」搜专辑，搜不到再用专辑里的曲名反查
    pub async fn album(&self, artist: &str, album: &str, songs: &[(String, String)]) -> Option<Hit> {
        let arts = variants(artist);
        // L1：专辑搜索
        for a in &arts {
            let q = format!("{} {}", album, a);
            let u = format!(
                "https://music.163.com/api/search/get?s={}&type=10&limit=8&offset=0",
                urlencode(&q)
            );
            let j = match self.json(&u).await {
                Some(j) => j,
                None => continue,
            };
            let list = match j.pointer("/result/albums").and_then(|x| x.as_array()) {
                Some(l) => l,
                None => continue,
            };
            let want = norm(album);
            let best = list.iter().find(|x| {
                let an = norm(x.get("name").and_then(|v| v.as_str()).unwrap_or(""));
                let ar = norm(
                    x.pointer("/artist/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                );
                an == want && arts.iter().any(|v| norm(v) == ar)
            });
            if let Some(x) = best {
                let pic = x.get("picUrl").and_then(|v| v.as_str()).unwrap_or("");
                if !pic.is_empty() {
                    return Some(Hit {
                        id: x.get("id").and_then(|v| v.as_i64()).unwrap_or(0).to_string(),
                        url: pic.to_string(),
                        desc: String::new(),
                    });
                }
            }
        }

        // L2：用曲子反查专辑（合集 / 拼盘 / 冷门专辑）
        for (title, _) in songs.iter().take(3) {
            let q = format!("{} {}", title, artist);
            let u = format!(
                "https://music.163.com/api/search/get?s={}&type=1&limit=5&offset=0",
                urlencode(&q)
            );
            let j = match self.json(&u).await {
                Some(j) => j,
                None => continue,
            };
            let list = match j.pointer("/result/songs").and_then(|x| x.as_array()) {
                Some(l) => l,
                None => continue,
            };
            let want = norm(album);
            for s in list {
                let an = norm(
                    s.pointer("/album/name")
                        .and_then(|v| v.as_str())
                        .unwrap_or(""),
                );
                if an != want {
                    continue;
                }
                let aid = s
                    .pointer("/album/id")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0);
                if aid <= 0 {
                    continue;
                }
                if let Some(d) = self
                    .json(&format!("https://music.163.com/api/album/{}", aid))
                    .await
                {
                    let pic = d
                        .pointer("/album/picUrl")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    if !pic.is_empty() {
                        return Some(Hit {
                            id: aid.to_string(),
                            url: pic.to_string(),
                            desc: String::new(),
                        });
                    }
                }
            }
        }
        None
    }

    /// 下载图片并统一压成 300px 的 JPEG（省磁盘也省手机流量）
    pub async fn image(&self, url: &str) -> Option<Vec<u8>> {
        if url.is_empty() {
            return None;
        }
        let full = if url.contains("?param=") {
            url.to_string()
        } else {
            format!("{}?param=300y300", url)
        };
        let r = self.c.get(&full).header("Referer", "https://music.163.com/").send().await;
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!("图片请求失败 {}: {}", full, e);
                return None;
            }
        };
        if !r.status().is_success() {
            tracing::debug!("图片响应 {} → {}", full, r.status());
            return None;
        }
        // 卡上限：先看 Content-Length，再按块读，防止一个超大图把内存吃光
        const MAX_IMG: usize = 12 * 1024 * 1024;
        if let Some(n) = r.content_length() {
            if n as usize > MAX_IMG {
                tracing::debug!("图片过大 {} → {} 字节，已跳过", full, n);
                return None;
            }
        }
        let mut bytes: Vec<u8> = Vec::with_capacity(256 * 1024);
        let mut stream = r;
        loop {
            match stream.chunk().await {
                Ok(Some(chunk)) => {
                    if bytes.len() + chunk.len() > MAX_IMG {
                        tracing::debug!("图片超过 {} 字节上限，已中断 {}", MAX_IMG, full);
                        return None;
                    }
                    bytes.extend_from_slice(&chunk);
                }
                Ok(None) => break,
                Err(e) => {
                    tracing::debug!("图片读取失败 {}: {}", full, e);
                    return None;
                }
            }
        }
        // 像素上限：jpg/png 头里读宽高，超大图不解码
        if !pixels_within(&bytes, 8000) {
            tracing::debug!("图片像素过大，已跳过 {}", full);
            return None;
        }
        let t = thumb(&bytes, 300);
        if t.is_none() {
            tracing::debug!("图片转码失败 {}，原始 {} 字节", full, bytes.len());
        }
        t
    }
}

/// 只读文件头判断宽高，超过 limit 就不解码（避免解压炸弹）
fn pixels_within(bytes: &[u8], limit: u32) -> bool {
    match image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
    {
        Some((w, h)) => w <= limit && h <= limit,
        None => false,
    }
}

/// 解码 + 缩放到最长边 max 像素 + JPEG 质量 82
fn thumb(bytes: &[u8], max: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    let side = w.max(h);
    let img = if side > max {
        let scale = max as f32 / side as f32;
        img.resize(
            (w as f32 * scale).round().max(1.0) as u32,
            (h as f32 * scale).round().max(1.0) as u32,
            image::imageops::FilterType::Triangle,
        )
    } else {
        img
    };
    let mut out = Vec::new();
    let rgb = img.to_rgb8();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 82);
    enc.encode(rgb.as_raw(), rgb.width(), rgb.height(), image::ExtendedColorType::Rgb8)
        .ok()?;
    Some(out)
}

/// 只转义必要的字符，避免多引一个 urlencoding 依赖
fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 缓存文件名的 key：整串归一化 + 短哈希。
/// 前缀只保留字母/数字/汉字，因为专辑 key 里带 \u{1f} 这种分隔符，
/// 而 Windows 文件名不允许 0x00-0x1F 控制字符，直接拼会写盘失败。
pub fn cache_key(kind: &str, raw: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut d = Sha256::new();
    d.update(kind.as_bytes());
    d.update(b"\x1f");
    d.update(raw.as_bytes());
    let h = format!("{:x}", d.finalize());
    let base: String = norm(raw)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .take(12)
        .collect();
    format!("{}-{}", base, &h[..16])
}
