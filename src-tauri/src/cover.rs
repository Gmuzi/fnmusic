// 歌曲封面：从音频文件里取内嵌封面，取不到再用同目录封面图。
//
// 只读文件头部 1.5MB（FLAC 的 PICTURE 块、ID3v2 的 APIC 都在前面），
// 不需要下载整首歌。解析结果落盘缓存，同一首第二次打开直接读缓存。

use crate::cfg;
use crate::dav;
use std::io::Read;
use std::path::PathBuf;

const HEAD_MAX: usize = 1536 * 1024;

fn cache_dir() -> PathBuf {
    let d = crate::platform::data_dir().join("covers");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn key_of(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

fn mime_of(data: &[u8]) -> &'static str {
    if data.len() > 3 && data[0] == 0xFF && data[1] == 0xD8 {
        "image/jpeg"
    } else if data.len() > 8 && &data[0..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if data.len() > 2 && &data[0..2] == b"BM" {
        "image/bmp"
    } else if data.len() > 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        ""
    }
}

fn be32(b: &[u8], p: usize) -> Option<usize> {
    if p + 4 > b.len() {
        return None;
    }
    Some(((b[p] as usize) << 24) | ((b[p + 1] as usize) << 16) | ((b[p + 2] as usize) << 8) | b[p + 3] as usize)
}

fn synchsafe(b: &[u8], p: usize) -> Option<usize> {
    if p + 4 > b.len() {
        return None;
    }
    Some(
        ((b[p] as usize & 0x7f) << 21)
            | ((b[p + 1] as usize & 0x7f) << 14)
            | ((b[p + 2] as usize & 0x7f) << 7)
            | (b[p + 3] as usize & 0x7f),
    )
}

/// FLAC：遍历元数据块，找 type=6（PICTURE）
fn flac_picture(b: &[u8]) -> Option<Vec<u8>> {
    let mut p = 4usize; // 跳过 "fLaC"
    while p + 4 <= b.len() {
        let h = b[p];
        let last = h & 0x80 != 0;
        let typ = h & 0x7f;
        let len = ((b[p + 1] as usize) << 16) | ((b[p + 2] as usize) << 8) | (b[p + 3] as usize);
        let start = p + 4;
        let end = start.checked_add(len)?;
        if end > b.len() {
            return None; // 头部被截断，安全退出
        }
        if typ == 6 {
            if let Some(img) = parse_flac_picture(&b[start..end]) {
                return Some(img);
            }
        }
        if last {
            break;
        }
        if len == 0 {
            break;
        }
        p = end;
    }
    None
}

fn parse_flac_picture(b: &[u8]) -> Option<Vec<u8>> {
    // 4 字节 picture type，4 字节 mime 长度，mime，4 字节描述长度，描述，16 字节尺寸信息，4 字节数据长度，数据
    let mlen = be32(b, 4)?;
    let mstart = 8usize;
    let mend = mstart.checked_add(mlen)?;
    let dlen = be32(b, mend)?; // 描述长度紧跟在 mime 之后
    let mut q = mend + 4 + dlen; // 跳过描述
    q = q.checked_add(16)?; // 宽高深色数
    let ilen = be32(b, q)?;
    let istart = q + 4;
    let iend = istart.checked_add(ilen)?;
    if iend > b.len() || ilen == 0 {
        return None;
    }
    Some(b[istart..iend].to_vec())
}

/// 跳过 C 风格结尾的字符串（UTF-16 用双零结尾）
fn skip_cstr(b: &[u8], mut p: usize, wide: bool) -> Option<usize> {
    if wide {
        while p + 1 < b.len() {
            if b[p] == 0 && b[p + 1] == 0 {
                return Some(p + 2);
            }
            p += 2;
        }
    } else {
        while p < b.len() {
            if b[p] == 0 {
                return Some(p + 1);
            }
            p += 1;
        }
    }
    None
}

/// MP3：解析 ID3v2 的 APIC 帧
fn id3_apic(b: &[u8]) -> Option<Vec<u8>> {
    if b.len() < 10 || &b[0..3] != b"ID3" {
        return None;
    }
    let ver = b[3];
    let flags = b[5];
    let mut p = synchsafe(b, 6)? + 10;
    if flags & 0x40 != 0 {
        // 扩展头
        let esz = if ver == 4 { synchsafe(b, p)? } else { be32(b, p)? + 4 };
        p = p.checked_add(esz)?;
    }
    let (id_len, hdr) = if ver == 2 { (3usize, 6usize) } else { (4usize, 10usize) };
    while p + hdr <= b.len() {
        let id = &b[p..p + id_len];
        let fsz = if ver == 2 {
            ((b[p + 3] as usize) << 16) | ((b[p + 4] as usize) << 8) | (b[p + 5] as usize)
        } else if ver == 4 {
            synchsafe(b, p + 4)?
        } else {
            be32(b, p + 4)?
        };
        let dstart = p + hdr;
        let dend = dstart.checked_add(fsz)?;
        if dend > b.len() {
            return None;
        }
        let is_apic = if ver == 2 {
            id == b"PIC"
        } else {
            id == b"APIC"
        };
        if is_apic {
            if let Some(img) = parse_apic(&b[dstart..dend], ver == 2) {
                return Some(img);
            }
        }
        if fsz == 0 {
            break;
        }
        p = dend;
    }
    None
}

fn parse_apic(f: &[u8], v22: bool) -> Option<Vec<u8>> {
    if f.is_empty() {
        return None;
    }
    let enc = f[0];
    let wide = enc == 1 || enc == 2;
    let mut p = 1usize;
    if v22 {
        p += 3; // 3 字节图片格式
    } else {
        p = skip_cstr(f, p, false)?; // mime，以 0 结尾
    }
    p += 1; // 图片类型
    p = skip_cstr(f, p, wide)?; // 描述
    if p >= f.len() {
        return None;
    }
    Some(f[p..].to_vec())
}

/// 在文件头部里找封面
pub fn find_cover(head: &[u8]) -> Option<(String, Vec<u8>)> {
    let img = if head.len() > 4 && &head[0..4] == b"fLaC" {
        flac_picture(head)
    } else if head.len() > 3 && &head[0..3] == b"ID3" {
        id3_apic(head)
    } else {
        None
    };
    let data = match img {
        Some(d) => d,
        None => {
            let m = mime_of(head);
            if m.is_empty() {
                return None;
            }
            head.to_vec()
        }
    };
    let m = mime_of(&data);
    if m.is_empty() {
        return None;
    }
    Some((m.to_string(), data))
}

/// 读源文件头部（本地直接读，NAS 走 Range 只取前面一块）
fn read_head(src: &str) -> Result<Vec<u8>, String> {
    let u = url::Url::parse(src).map_err(|e| e.to_string())?;
    let mut path = String::new();
    let mut local = String::new();
    let mut sid = String::new();
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "u" => path = v.to_string(),
            "p" => local = v.to_string(),
            "sid" => sid = v.to_string(),
            _ => {}
        }
    }
    if u.scheme() == "http" || u.scheme() == "https" {
        // 网络直链（播客封面等）：只取前面一点
        let resp = dav::client()
            .get(src)
            .header("Range", format!("bytes=0-{}", HEAD_MAX - 1))
            .timeout(std::time::Duration::from_secs(8))
            .send()
            .map_err(|e| e.to_string())?;
        // 直播流必须先看 Content-Type 再决定读不读:
        // 电台流是无限长的，Range 不起作用，把它当文件读满 1.5MB，
        // 128kbps 要读将近 100 秒——而这个命令是同步执行的，整个窗口就跟着僵住。
        // 点电台卡片"卡死"就是这一步。音频流不可能带封面，直接返回空。
        let ctype = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_stream = ctype.starts_with("audio/")
            || ctype.starts_with("video/")
            || ctype.contains("mpegurl")
            || ctype.contains("ogg")
            || ctype.contains("octet-stream");
        if is_stream && !ctype.contains("mpeg") && !ctype.contains("mp4") {
            return Ok(Vec::new());
        }
        let mut buf = Vec::new();
        resp.take(HEAD_MAX as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        return Ok(buf);
    }
    if !local.is_empty() {
        let f = std::fs::File::open(&local).map_err(|e| e.to_string())?;
        let mut buf = Vec::with_capacity(HEAD_MAX);
        f.take(HEAD_MAX as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        return Ok(buf);
    }
    let c = cfg::read();
    let server = c
        .find_server(&sid)
        .ok_or_else(|| "未找到音源配置".to_string())?;
    if path.is_empty() {
        return Err("缺少路径".into());
    }
    let url = dav::abs_url(&server, &path);
    let resp = dav::client()
        .get(&url)
        .header("Authorization", dav::basic_auth(&server.username, &server.password))
        .header("Range", format!("bytes=0-{}", HEAD_MAX - 1))
        .send()
        .map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    resp.take(HEAD_MAX as u64)
        .read_to_end(&mut buf)
        .map_err(|e| e.to_string())?;
    Ok(buf)
}

fn sibling_url(src: &str, name: &str) -> Option<String> {
    let u = url::Url::parse(src).ok()?;
    let mut path = String::new();
    let mut sid = String::new();
    for (k, v) in u.query_pairs() {
        match k.as_ref() {
            "u" => path = v.to_string(),
            "sid" => sid = v.to_string(),
            _ => {}
        }
    }
    if path.is_empty() {
        return None;
    }
    let dir = match path.rfind('/') {
        Some(i) => &path[..i],
        None => return None,
    };
    Some(format!("fnm://p?sid={}&u={}", sid, urlencode(&format!("{}/{}", dir, name))))
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

/// 对外入口：返回 data URL；没有封面返回空串
/// 注意必须是 async：内部要走网络，同步命令会占住主线程，网络一慢整个窗口就不响应。
#[tauri::command]
pub async fn song_cover(src: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || cover_of(&src))
        .await
        .map_err(|e| format!("封面线程异常: {}", e))?
}

pub fn cover_of(src: &str) -> Result<String, String> {
    if src.is_empty() {
        return Ok(String::new());
    }
    let dir = cache_dir();
    let key = key_of(src);
    // 命中缓存（含“确认无封面”标记）
    for ext in ["jpg", "png", "webp", "bmp"] {
        let p = dir.join(format!("{}.{}", key, ext));
        if let Ok(data) = std::fs::read(&p) {
            let m = mime_of(&data);
            if !m.is_empty() {
                return Ok(data_url(m, &data));
            }
        }
    }
    if dir.join(format!("{}.none", key)).exists() {
        return Ok(String::new());
    }

    // 1) 内嵌封面
    // 读不到源头（云端 fnaudio:// 伪协议、网络抖动、文件暂时不在）时不能写 .none 负缓存，
    // 否则一次失败就把这首歌的封面永久钉死；只有真读到内容却确实没有图，才判定「无封面」。
    let mut got: Option<(String, Vec<u8>)> = None;
    let read_ok = match read_head(src) {
        Ok(head) => {
            got = find_cover(&head);
            true
        }
        Err(_) => false,
    };
    // 2) 同目录封面图
    if got.is_none() {
        for name in ["cover.jpg", "folder.jpg", "Cover.jpg", "front.jpg", "cover.png", "folder.png"] {
            if let Some(u) = sibling_url(src, name) {
                if let Ok(head) = read_head(&u) {
                    if let Some(c) = find_cover(&head) {
                        got = Some(c);
                        break;
                    }
                }
            }
        }
    }
    match got {
        Some((m, data)) => {
            let ext = match m.as_str() {
                "image/png" => "png",
                "image/webp" => "webp",
                "image/bmp" => "bmp",
                _ => "jpg",
            };
            let _ = std::fs::write(dir.join(format!("{}.{}", key, ext)), &data);
            Ok(data_url(&m, &data))
        }
        None => {
            if read_ok {
                let _ = std::fs::write(dir.join(format!("{}.none", key)), b"");
            }
            Ok(String::new())
        }
    }
}

/// 云端流（source=webdav）兜底：桌面端只能读到音频 HTTP 流的头部，
/// 流里没有元数据块，所以直接问服务端要内嵌封面 `/api/cover/:id`。
/// 结果同样落盘缓存，第二次不再走网络。
#[tauri::command]
pub async fn song_cover_cloud(id: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || cloud_cover_of(&id))
        .await
        .map_err(|e| format!("封面线程异常: {}", e))?
}

fn cloud_cover_of(id: &str) -> Result<String, String> {
    let id = id.trim();
    if id.is_empty() {
        return Ok(String::new());
    }
    let c = match cfg::read().cloud() {
        Some(c) if c.ready() => c,
        _ => return Ok(String::new()),
    };
    let dir = cache_dir();
    let key = key_of(&format!("cloud:{}", id));
    for ext in ["jpg", "png", "webp", "bmp"] {
        let p = dir.join(format!("{}.{}", key, ext));
        if let Ok(data) = std::fs::read(&p) {
            let m = mime_of(&data);
            if !m.is_empty() {
                return Ok(data_url(m, &data));
            }
        }
    }
    if dir.join(format!("{}.none", key)).exists() {
        return Ok(String::new());
    }
    let url = format!(
        "{}/api/cover/{}?token={}",
        c.base_url.trim_end_matches('/'),
        id,
        c.token
    );
    let cli = match reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(8))
        .build()
    {
        Ok(c) => c,
        Err(_) => return Ok(String::new()),
    };
    let resp = match cli.get(url).send() {
        Ok(r) => r,
        Err(_) => return Ok(String::new()), // 网络抖动不落 .none，下次再试
    };
    if !resp.status().is_success() {
        // 老镜像没有 /api/cover（404）：直接抓音频流头部自己解析内嵌封面。
        // 这样服务端镜像还没更新时封面也能出来，不依赖镜像版本。
        return stream_cover_of(&cli, &c, &id, &dir, &key);
    }
    let data = match resp.bytes() {
        Ok(b) => b.to_vec(),
        Err(_) => return Ok(String::new()),
    };
    let m = mime_of(&data);
    if m.is_empty() {
        return Ok(String::new());
    }
    let ext = match m {
        "image/png" => "png",
        "image/webp" => "webp",
        "image/bmp" => "bmp",
        _ => "jpg",
    };
    let _ = std::fs::write(dir.join(format!("{}.{}", key, ext)), &data);
    Ok(data_url(m, &data))
}

/// 兜底：服务端没有 /api/cover 时，用 Range 抓音频流最前面 1.5MB，
/// FLAC 的 PICTURE 块 / MP3 的 APIC 都在这一块里，自己解析出来。
fn stream_cover_of(
    cli: &reqwest::blocking::Client,
    c: &crate::cfg::Cloud,
    id: &str,
    dir: &std::path::Path,
    key: &str,
) -> Result<String, String> {
    let url = format!(
        "{}/api/stream/{}?token={}",
        c.base_url.trim_end_matches('/'),
        id,
        c.token
    );
    let resp = match cli
        .get(url)
        .header("Range", format!("bytes=0-{}", HEAD_MAX - 1))
        .send()
    {
        Ok(r) => r,
        Err(_) => return Ok(String::new()),
    };
    if !resp.status().is_success() && resp.status().as_u16() != 206 {
        return Ok(String::new());
    }
    let mut buf = Vec::new();
    if resp.take(HEAD_MAX as u64).read_to_end(&mut buf).is_err() {
        return Ok(String::new());
    }
    let got = find_cover(&buf);
    match got {
        Some((m, data)) => {
            let ext = match m.as_str() {
                "image/png" => "png",
                "image/webp" => "webp",
                "image/bmp" => "bmp",
                _ => "jpg",
            };
            let _ = std::fs::write(dir.join(format!("{}.{}", key, ext)), &data);
            Ok(data_url(&m, &data))
        }
        None => Ok(String::new()),
    }
}

fn data_url(mime: &str, data: &[u8]) -> String {    use base64_lite::encode;
    format!("data:{};base64,{}", mime, encode(data))
}

/// 极简 base64（避免为此引入新依赖）
mod base64_lite {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    pub fn encode(input: &[u8]) -> String {
        let mut out = String::with_capacity((input.len() + 2) / 3 * 4);
        for c in input.chunks(3) {
            let b0 = c[0] as usize;
            let b1 = *c.get(1).unwrap_or(&0) as usize;
            let b2 = *c.get(2).unwrap_or(&0) as usize;
            out.push(T[b0 >> 2] as char);
            out.push(T[(b0 & 0x03) << 4 | b1 >> 4] as char);
            if c.len() > 1 {
                out.push(T[(b1 & 0x0f) << 2 | b2 >> 6] as char);
            } else {
                out.push('=');
            }
            if c.len() > 2 {
                out.push(T[b2 & 0x3f] as char);
            } else {
                out.push('=');
            }
        }
        out
    }
}
