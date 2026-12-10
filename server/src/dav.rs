// 媒体访问层：音频流（带 Range）+ 歌词读取
//
// 两种模式：
//   1) 本地模式（推荐）：FNM_MEDIA 指向挂进容器的音乐目录，服务端直接读盘，
//      不走网络、不绕 WebDAV，少一层故障点。
//   2) WebDAV 模式：FNM_MEDIA 留空时退回老逻辑，把 NAS 上的文件代理出去。
//
// 歌曲 url 统一按「相对 music 根的路径」理解，例如：
//   /music/红豆 - 王菲.flac  →  <FNM_MEDIA>/红豆 - 王菲.flac
//   红豆 - 王菲.flac         →  同上
// 也兼容历史数据里的完整 WebDAV URL（会剥掉 scheme://host）。
use axum::body::Body;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use futures_util::StreamExt;
use std::path::{Component, Path, PathBuf};

pub struct Media {
    root: Option<PathBuf>,
    base: String,
    user: String,
    pass: String,
    client: reqwest::Client,
}

fn mime(ext: &str) -> &'static str {
    match ext.to_ascii_lowercase().as_str() {
        "flac" => "audio/flac",
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "ape" => "audio/x-ape",
        _ => "application/octet-stream",
    }
}

/// 百分号编码（路径用：保留 '/'，其余非 unreserved 字符全部编码）
fn pct_encode_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 2);
    for b in s.as_bytes() {
        let keep = matches!(*b,
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' |
            b'-' | b'_' | b'.' | b'~' | b'/');
        if keep {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// 百分号解码（URL 路径用）；不处理 '+'（路径里的 + 就是加号）
fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = |c: u8| -> Option<u8> {
                match c {
                    b'0'..=b'9' => Some(c - b'0'),
                    b'a'..=b'f' => Some(c - b'a' + 10),
                    b'A'..=b'F' => Some(c - b'A' + 10),
                    _ => None,
                }
            };
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

impl Media {
    pub fn new(root: Option<&str>, base: &str, user: &str, pass: &str) -> Self {
        // 默认严格校验证书（公共 CA + 域名匹配）。
        // 只有当 NAS 用的是自签 https、且明确设置 FNM_DAV_INSECURE=1 时才放宽。
        let mut builder = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60));
        if std::env::var("FNM_DAV_INSECURE").ok().as_deref() == Some("1") {
            builder = builder.danger_accept_invalid_certs(true);
        }
        let client = builder.build().unwrap_or_default();
        Media {
            root: root
                .map(|r| r.trim().trim_end_matches('/').to_string())
                .filter(|r| !r.is_empty())
                .map(PathBuf::from),
            base: base.trim_end_matches('/').to_string(),
            user: user.to_string(),
            pass: pass.to_string(),
            client,
        }
    }

    pub fn is_local(&self) -> bool {
        self.root.is_some()
    }

    /// 本地模式的音乐根目录（容器里是 /music）；WebDAV 模式返回 None
    pub fn root(&self) -> Option<String> {
        self.root.as_ref().map(|p| p.to_string_lossy().to_string())
    }

    /// 把歌曲 url 归一化成「相对 music 根的路径」文本（存库和日志用）
    pub fn rel_path(url: &str) -> String {
        let mut p = url.trim().to_string();
        if let Some(i) = p.find("://") {
            let rest = &p[i + 3..];
            p = match rest.find('/') {
                Some(j) => rest[j..].to_string(),
                None => String::new(),
            };
        }
        let p = pct_decode(&p);
        let p = p.trim_start_matches('/').to_string();
        // 去掉 WebDAV 上的 music 前缀（容器里 /music 就是音乐根本身）
        let p = p.strip_prefix("music/").unwrap_or(&p).to_string();
        p
    }

    /// 相对路径 → 本地绝对路径，越界（..）一律拒绝
    /// 本地模式下把歌曲相对路径解析成磁盘路径（转码要用；WebDAV 模式返回 None）
    pub fn path_of(&self, url: &str) -> Option<PathBuf> {
        if self.is_local() {
            self.local_path(url)
        } else {
            None
        }
    }

    /// 直接按 Range 吐一个本地文件（不依赖曲库路径，转码缓存也走这里）
    pub async fn serve_file(&self, path: &Path, ext: &str, range: Option<String>) -> Response {
        self.local_stream(path, ext, range).await
    }

    fn local_path(&self, url: &str) -> Option<PathBuf> {
        let root = self.root.as_ref()?;
        let rel = Self::rel_path(url);
        if rel.is_empty() {
            return None;
        }
        let mut out = root.clone();
        for c in Path::new(&rel).components() {
            match c {
                Component::Normal(x) => out.push(x),
                Component::CurDir => {}
                _ => return None,
            }
        }
        Some(out)
    }

    /// 同目录同名 .lrc
    fn lrc_path(p: &Path) -> PathBuf {
        p.with_extension("lrc")
    }

    pub async fn lyric(&self, url: &str) -> Option<String> {
        if self.is_local() {
            let audio = self.local_path(url)?;
            let lrc = Self::lrc_path(&audio);
            let bytes = tokio::fs::read(&lrc).await.ok()?;
            let text = decode_text(&bytes);
            return if text.trim().is_empty() { None } else { Some(text) };
        }
        let r = self
            .client
            .get(self.webdav_url(url))
            .basic_auth(&self.user, Some(&self.pass))
            .send()
            .await
            .ok()?;
        if !r.status().is_success() {
            return None;
        }
        let t = r.text().await.ok()?;
        if t.trim().is_empty() {
            None
        } else {
            Some(t)
        }
    }

    fn webdav_url(&self, url: &str) -> String {
        if url.starts_with("http://") || url.starts_with("https://") {
            return url.to_string();
        }
        // 库里存的是相对 music 根的路径，拼回 WebDAV 时补上 music/ 并做百分号编码
        let rel = Self::rel_path(url);
        let rel = if rel.starts_with("music/") {
            rel
        } else {
            format!("music/{}", rel)
        };
        format!("{}/{}", self.base, pct_encode_path(&rel))
    }

    pub async fn stream(&self, url: &str, ext: &str, range: Option<String>) -> Response {
        if self.is_local() {
            match self.local_path(url) {
                Some(p) => self.local_stream(&p, ext, range).await,
                None => Response::builder()
                    .status(StatusCode::BAD_REQUEST)
                    .body(Body::from("非法路径"))
                    .unwrap(),
            }
        } else {
            self.dav_stream(url, ext, range).await
        }
    }

    /* ---------------- 本地读盘 ---------------- */

    async fn local_stream(&self, path: &Path, ext: &str, range: Option<String>) -> Response {
        use tokio::io::{AsyncSeekExt, AsyncReadExt};

        let meta = match tokio::fs::metadata(path).await {
            Ok(m) => m,
            Err(_) => {
                return Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::from("文件不存在"))
                    .unwrap()
            }
        };
        let len = meta.len();
        if len == 0 {
            return Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Body::from("空文件"))
                .unwrap();
        }

        let mut file = match tokio::fs::File::open(path).await {
            Ok(f) => f,
            Err(e) => {
                return Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(format!("打开失败：{}", e)))
                    .unwrap()
            }
        };

        let (start, end, partial) = match range.as_deref().map(|r| parse_range(r, len)) {
            Some(RangeSpec::Part(a, b)) => (a, b, true),
            Some(RangeSpec::Unsatisfiable) => {
                // 范围越界要明确回 416，不能退回整文件还挂着 206 头
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header("content-range", format!("bytes */{}", len))
                    .header("accept-ranges", "bytes")
                    .body(Body::empty())
                    .unwrap();
            }
            _ => (0, len - 1, false),
        };
        let n = end - start + 1;

        if start > 0 {
            if let Err(e) = file.seek(std::io::SeekFrom::Start(start)).await {
                return Response::builder()
                    .status(StatusCode::INTERNAL_SERVER_ERROR)
                    .body(Body::from(format!("定位失败：{}", e)))
                    .unwrap()
            }
        }

        let reader = file.take(n);
        let body = Body::from_stream(tokio_util::io::ReaderStream::new(reader));
        let mut out = HeaderMap::new();
        out.insert("content-type", mime(ext).parse().unwrap());
        out.insert("accept-ranges", "bytes".parse().unwrap());
        out.insert("cache-control", "no-store".parse().unwrap());
        if partial {
            out.insert(
                "content-range",
                format!("bytes {}-{}/{}", start, end, len).parse().unwrap(),
            );
        }
        out.insert("content-length", n.to_string().parse().unwrap());
        let mut resp = Response::new(body);
        *resp.status_mut() = if partial {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        *resp.headers_mut() = out;
        resp
    }

    /* ---------------- WebDAV 代理（旧模式） ---------------- */

    async fn dav_stream(&self, url: &str, ext: &str, range: Option<String>) -> Response {
        let target = self.webdav_url(url);
        let mut req = self
            .client
            .get(&target)
            .basic_auth(&self.user, Some(&self.pass));
        if let Some(r) = range.as_ref() {
            req = req.header(reqwest::header::RANGE, r);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                return Response::builder()
                    .status(StatusCode::BAD_GATEWAY)
                    .body(Body::from(format!("上游取流失败：{}", e)))
                    .unwrap()
            }
        };
        let status = if resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            StatusCode::PARTIAL_CONTENT
        } else if resp.status().is_success() {
            StatusCode::OK
        } else {
            return Response::builder()
                .status(StatusCode::BAD_GATEWAY)
                .body(Body::from(format!("上游返回 {}", resp.status())))
                .unwrap();
        };
        let mut out = HeaderMap::new();
        out.insert("content-type", mime(ext).parse().unwrap());
        out.insert("accept-ranges", "bytes".parse().unwrap());
        if let Some(v) = resp.headers().get(reqwest::header::CONTENT_RANGE) {
            if let Ok(s) = v.to_str() {
                out.insert("content-range", s.parse().unwrap());
            }
        }
        if let Some(v) = resp.headers().get(reqwest::header::CONTENT_LENGTH) {
            if let Ok(s) = v.to_str() {
                out.insert("content-length", s.parse().unwrap());
            }
        }
        out.insert("cache-control", "no-store".parse().unwrap());
        let body = Body::from_stream(resp.bytes_stream().map(|c| {
            c.map_err(|e| std::io::Error::other(e.to_string()))
        }));
        let mut r = Response::new(body);
        *r.status_mut() = status;
        *r.headers_mut() = out;
        r
    }
}

/// Range 解析结果：分三种，别把"看不懂"和"越界"混成一种
enum RangeSpec {
    /// 头看不懂 / 没带 Range → 按完整 200 回
    Full,
    /// 合法的分段
    Part(u64, u64),
    /// 语法合法但越界 → 必须回 416
    Unsatisfiable,
}

/// 解析 "bytes=start-end" / "bytes=start-" / "bytes=-suffix"（只支持单段）
fn parse_range(h: &str, len: u64) -> RangeSpec {
    let s = h.trim();
    let s = match s.strip_prefix("bytes=") {
        Some(x) => x,
        None => return RangeSpec::Full,
    };
    // 多段 Range 不支持，直接当没带
    if s.contains(',') {
        return RangeSpec::Full;
    }
    let (a, b) = match s.split_once('-') {
        Some(x) => x,
        None => return RangeSpec::Full,
    };
    if a.trim().is_empty() {
        let suffix: u64 = match b.trim().parse() {
            Ok(v) => v,
            Err(_) => return RangeSpec::Full,
        };
        if suffix == 0 || len == 0 {
            return RangeSpec::Unsatisfiable;
        }
        return RangeSpec::Part(len.saturating_sub(suffix), len - 1);
    }
    let start: u64 = match a.trim().parse() {
        Ok(v) => v,
        Err(_) => return RangeSpec::Full,
    };
    let end: u64 = if b.trim().is_empty() {
        len.saturating_sub(1)
    } else {
        match b.trim().parse() {
            Ok(v) => v,
            Err(_) => return RangeSpec::Full,
        }
    };
    if len == 0 || start >= len || start > end {
        return RangeSpec::Unsatisfiable;
    }
    RangeSpec::Part(start, end.min(len - 1))
}

/// 歌词编码：优先 UTF-8，失败按 GB18030 解（刮削器常用 GBK 写 lrc）
fn decode_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.trim_start_matches('\u{feff}').to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
            cow.into_owned()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(r: RangeSpec) -> Option<(u64, u64)> {
        match r {
            RangeSpec::Part(a, b) => Some((a, b)),
            _ => None,
        }
    }
    fn is_full(r: RangeSpec) -> bool { matches!(r, RangeSpec::Full) }
    fn is_unsat(r: RangeSpec) -> bool { matches!(r, RangeSpec::Unsatisfiable) }

    #[test]
    fn range_head_and_tail() {
        // 播放器最常见的两种：从 0 取一块、取尾部一段
        assert_eq!(part(parse_range("bytes=0-1023", 4096)), Some((0, 1023)));
        assert_eq!(part(parse_range("bytes=-512", 4096)), Some((3584, 4095)));
        assert_eq!(part(parse_range("bytes=4096-", 8192)), Some((4096, 8191)));
    }

    #[test]
    fn range_clamps_end() {
        assert_eq!(part(parse_range("bytes=1000-99999", 4096)), Some((1000, 4095)));
    }

    #[test]
    fn range_unsatisfiable_is_416_not_200() {
        // 这就是 BUG-001：以前越界会退回整文件还带 206
        assert!(is_unsat(parse_range("bytes=5000-6000", 4096)));
        assert!(is_unsat(parse_range("bytes=-0", 4096)));
        assert!(is_unsat(parse_range("bytes=0-", 0)));
        assert!(is_unsat(parse_range("bytes=10-5", 4096)));
    }

    #[test]
    fn range_garbage_is_ignored() {
        assert!(is_full(parse_range("items=0-10", 4096)));
        assert!(is_full(parse_range("bytes=abc-def", 4096)));
        assert!(is_full(parse_range("bytes=0-10,20-30", 4096)));
        assert!(is_full(parse_range("bytes=0", 4096)));
        assert!(is_full(parse_range("", 4096)));
    }

    #[test]
    fn range_no_underflow_on_empty_file() {
        // len=0 时任何范围都必须走 416，旧实现在 len-1 上会整型下溢 panic
        assert!(is_unsat(parse_range("bytes=0-0", 0)));
        assert!(is_unsat(parse_range("bytes=-1", 0)));
    }
}
