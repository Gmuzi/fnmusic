use crate::cfg::{self, Cfg, Server};
use regex::Regex;
use reqwest::blocking::{Client, Response};
use reqwest::Method;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

pub const AUDIO_EXT: [&str; 10] = [
    ".mp3", ".flac", ".wav", ".m4a", ".aac", ".ogg", ".opus", ".wma", ".ape", ".aiff",
];
const MAX_DEPTH: usize = 8;
const MAX_FILES: usize = 20000;

const PROPFIND_BODY: &str = "<?xml version=\"1.0\" encoding=\"utf-8\" ?>\
<d:propfind xmlns:d=\"DAV:\"><d:prop>\
<d:resourcetype/><d:getcontentlength/><d:getlastmodified/>\
</d:prop></d:propfind>";

/// 默认 HTTP 客户端：正常校验证书（系统根 + 域名匹配）。
pub fn client() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| {
        Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build http client")
    })
}

/// 放宽版客户端：只在音源显式打开 allowInsecure 时使用（用户自填 https + IP 的自签场景）。
fn client_insecure() -> &'static Client {
    static C: OnceLock<Client> = OnceLock::new();
    C.get_or_init(|| {
        Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(10))
            .build()
            .expect("build insecure http client")
    })
}

/// 按音源配置选客户端：默认严格校验，只有显式允许才放宽。
pub fn client_for(server: &Server) -> &'static Client {
    if server.allow_insecure {
        client_insecure()
    } else {
        client()
    }
}

pub fn basic_auth(user: &str, pass: &str) -> String {
    use std::io::Write;
    let raw = format!("{}:{}", user, pass);
    let mut buf = Vec::new();
    {
        // 简易 base64 编码，避免额外依赖
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let b = raw.as_bytes();
        for chunk in b.chunks(3) {
            let n = chunk.len();
            let b0 = chunk[0] as u32;
            let b1 = if n > 1 { chunk[1] as u32 } else { 0 };
            let b2 = if n > 2 { chunk[2] as u32 } else { 0 };
            let v = (b0 << 16) | (b1 << 8) | b2;
            buf.push(T[((v >> 18) & 63) as usize]);
            buf.push(T[((v >> 12) & 63) as usize]);
            buf.push(if n > 1 { T[((v >> 6) & 63) as usize] } else { b'=' });
            buf.push(if n > 2 { T[(v & 63) as usize] } else { b'=' });
        }
    }
    let _ = buf.flush();
    format!("Basic {}", String::from_utf8_lossy(&buf))
}

pub fn decode_percent(s: &str) -> String {
    let b = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hi = (b[i + 1] as char).to_digit(16);
            let lo = (b[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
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

pub fn decode_xml(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'")
}

pub fn norm_dir(p: &str) -> String {
    let mut s = if p.trim().is_empty() {
        "/".to_string()
    } else {
        p.replace('\\', "/")
    };
    while s.contains("//") {
        s = s.replace("//", "/");
    }
    if !s.starts_with('/') {
        s.insert(0, '/');
    }
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

pub fn base_name(p: &str) -> String {
    let clean = p.trim_end_matches('/');
    match clean.rfind('/') {
        Some(i) => clean[i + 1..].to_string(),
        None => clean.to_string(),
    }
}

pub fn parent_name(p: &str) -> String {
    let clean = p.trim_end_matches('/');
    let parts: Vec<&str> = clean.split('/').filter(|x| !x.is_empty()).collect();
    if parts.len() >= 2 {
        parts[parts.len() - 2].to_string()
    } else {
        String::new()
    }
}

pub fn abs_url(server: &Server, path: &str) -> String {
    let base = server.base_url.trim_end_matches('/');
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    if path.starts_with('/') {
        format!("{}{}", base, path)
    } else {
        format!("{}/{}", base, path)
    }
}

/// 取 URL 的 host:port（协议默认端口补齐），用于判断"是不是同一台机器"
fn host_port(u: &str) -> Option<String> {
    let p = url::Url::parse(u.trim()).ok()?;
    let host = p.host_str()?.to_ascii_lowercase();
    let port = p.port_or_known_default()?;
    // scheme 也算在内：https 音源收到一个 http 的绝对地址时不能跟着降级，
    // 否则凭据会以明文发出去
    Some(format!("{}://{}:{}", p.scheme(), host, port))
}

/// 是否与音源 base_url 指向同一台主机。
/// NAS 的 PROPFIND 会返回绝对 href，所以 abs_url 允许绝对 URL 通过；
/// 但凭据只能发给自己配置的那台机器，避免路径被换成第三方地址时把账号密码送出去。
pub fn same_host(server: &Server, url: &str) -> bool {
    match (host_port(&server.base_url), host_port(url)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// 需要时才返回 Basic 认证头
pub fn auth_for(server: &Server, url: &str) -> Option<String> {
    if same_host(server, url) {
        Some(basic_auth(&server.username, &server.password))
    } else {
        None
    }
}

/// 对 WebDAV 发起任意方法请求（text 版）
pub fn dav_request(
    server: &Server,
    method: &str,
    abs_path: &str,
    depth: Option<&str>,
    body: Option<&str>,
) -> Result<(u16, String), String> {
    let url = abs_url(server, &norm_dir(abs_path));
    let m = Method::from_bytes(method.as_bytes()).map_err(|e| e.to_string())?;
    let mut rb = client_for(server).request(m, &url).header("User-Agent", "FnMusic/1.0");
    if let Some(a) = auth_for(server, &url) {
        rb = rb.header("Authorization", a);
    }
    if let Some(d) = depth {
        rb = rb.header("Depth", d);
    }
    if let Some(b) = body {
        rb = rb
            .header("Content-Type", "application/xml; charset=utf-8")
            .body(b.to_string());
    }
    let resp = rb.send().map_err(|e| friendly_net_err(&e))?;
    let status = resp.status().as_u16();
    let text = resp.text().unwrap_or_default();
    Ok((status, text))
}

/// 原始响应（流式读取用）
pub fn dav_get(server: &Server, abs_path: &str, range: Option<&str>) -> Result<Response, String> {
    let url = abs_url(server, abs_path);
    let mut rb = client_for(server).get(&url).header("User-Agent", "FnMusic/1.0");
    if let Some(a) = auth_for(server, &url) {
        rb = rb.header("Authorization", a);
    }
    if let Some(r) = range {
        rb = rb.header("Range", r);
    }
    rb.send().map_err(|e| friendly_net_err(&e))
}

fn friendly_net_err(e: &reqwest::Error) -> String {
    if e.is_timeout() {
        "请求超时，请检查地址与端口".to_string()
    } else if e.is_connect() {
        "无法连接服务器，请检查地址、端口与网络".to_string()
    } else {
        e.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub href: String,
    pub is_dir: bool,
    pub size: u64,
}

pub fn parse_multistatus(xml: &str) -> Vec<Entry> {
    let block_re = Regex::new(r"(?is)<(?:\w+:)?response\b[\s\S]*?</(?:\w+:)?response>").unwrap();
    let href_re = Regex::new(r"(?is)<(?:\w+:)?href[^>]*>([\s\S]*?)</(?:\w+:)?href>").unwrap();
    let dir_re = Regex::new(r"(?is)<(?:\w+:)?collection\s*/?>").unwrap();
    let rt_re = Regex::new(r"(?is)<(?:\w+:)?resourcetype").unwrap();
    let size_re = Regex::new(r"(?is)<(?:\w+:)?getcontentlength[^>]*>(\d+)</(?:\w+:)?getcontentlength>").unwrap();

    let mut out = Vec::new();
    for cap in block_re.captures_iter(xml) {
        let block = &cap[0];
        let href = match href_re.captures(block) {
            Some(c) => decode_percent(decode_xml(c[1].trim()).trim()),
            None => continue,
        };
        let is_dir = dir_re.is_match(block) && rt_re.is_match(block);
        let size = size_re
            .captures(block)
            .and_then(|c| c[1].parse::<u64>().ok())
            .unwrap_or(0);
        out.push(Entry { href, is_dir, size });
    }
    out
}

#[derive(Serialize, serde::Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Song {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub url: String,
    pub local_path: String,
    pub source: String,
    pub sid: String,
    pub size: u64,
    pub ext: String,
    pub file_name: String,
    pub folder: String,
}

fn strip_track_no(s: &str) -> String {
    let re = Regex::new(r"^\s*\d{1,3}\s*[-._、,)]\s*").unwrap();
    re.replace(s, "").trim().to_string()
}

pub fn stem_of(song: &Song) -> String {
    let raw = if !song.local_path.is_empty() {
        &song.local_path
    } else {
        &song.url
    };
    let last = raw.replace('\\', "/");
    let last = last.rsplit('/').next().unwrap_or("").to_string();
    let last = decode_percent(&last);
    let no_ext = match last.rfind('.') {
        Some(i) => last[..i].to_string(),
        None => last,
    };
    strip_track_no(&no_ext)
}

pub fn parse_media_name(file: &str, folder: &str) -> (String, String) {
    let mut base = match file.rfind('.') {
        Some(i) => file[..i].to_string(),
        None => file.to_string(),
    };
    base = strip_track_no(base.trim());
    let dash_re = Regex::new(r"^(.{1,60}?)\s+-\s+(.+)$").unwrap();
    let mut title = base.clone();
    let mut artist = String::new();
    if let Some(c) = dash_re.captures(&base) {
        title = c[1].trim().to_string();
        artist = c[2].trim().to_string();
    }
    if artist.is_empty() {
        artist = if folder.is_empty() {
            "未知歌手".to_string()
        } else {
            folder.to_string()
        };
    }
    let title = if title.is_empty() { base } else { title };
    (title, artist)
}

fn md5_id(key: &str) -> String {
    format!("{:?}", md5::compute(key.as_bytes()))[..16].to_string()
}

pub fn make_song(
    title: String,
    artist: String,
    album: String,
    url: String,
    local_path: String,
    source: &str,
    sid: &str,
    size: u64,
    ext: String,
) -> Song {
    let key = if !local_path.is_empty() {
        local_path.clone()
    } else if !url.is_empty() {
        url.clone()
    } else {
        title.clone()
    };
    let mut song = Song {
        id: md5_id(&key),
        title,
        artist,
        album,
        url,
        local_path,
        source: source.to_string(),
        sid: sid.to_string(),
        size,
        ext,
        file_name: String::new(),
        folder: String::new(),
    };
    song.file_name = stem_of(&song);
    song.folder = folder_of(&song);
    song
}

/// 歌曲所在目录：本地取父目录，云端取 URL 最后一段之前的部分
pub fn folder_of(s: &Song) -> String {
    if !s.local_path.is_empty() {
        return std::path::Path::new(&s.local_path)
            .parent()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default();
    }
    if !s.url.is_empty() {
        let u = s.url.split('?').next().unwrap_or("");
        if let Some(i) = u.rfind('/') {
            return u[..i].to_string();
        }
    }
    String::new()
}

/// 扫描完成后按两侧重复度纠正「歌手 - 歌名」顺序
pub fn fix_song_names(list: &mut [Song]) {
    if list.is_empty() {
        return;
    }
    let dash_re = Regex::new(r"^(.{1,60}?)\s+-\s+(.+)$").unwrap();
    let mut left: std::collections::HashMap<String, usize> = Default::default();
    let mut right: std::collections::HashMap<String, usize> = Default::default();
    let mut with_dash = 0usize;
    for s in list.iter() {
        let stem = stem_of(s);
        if let Some(c) = dash_re.captures(&stem) {
            with_dash += 1;
            *left.entry(c[1].trim().to_string()).or_insert(0) += 1;
            *right.entry(c[2].trim().to_string()).or_insert(0) += 1;
        }
    }
    if with_dash < std::cmp::max(5, (list.len() as f64 * 0.5) as usize) {
        return;
    }
    let avg = |m: &std::collections::HashMap<String, usize>| -> f64 {
        if m.is_empty() {
            0.0
        } else {
            m.values().sum::<usize>() as f64 / m.len() as f64
        }
    };
    // 判断哪一侧是歌手：真实曲库里歌手名会反复出现，歌名基本唯一。
    // 因此“平均出现次数明显更高”的那一侧才是歌手。
    // 原实现写成 avg(left) <= avg(right) 即 left_is_artist，方向是反的：
    // 当右侧（歌手）重复度高时它会误判左侧为歌手，把已经正确的「歌名 - 歌手」调换。
    let avg_l = avg(&left);
    let avg_r = avg(&right);
    let left_is_artist = avg_l > 1.5 && avg_l > avg_r * 1.3;
    for s in list.iter_mut() {
        let stem = stem_of(s);
        if let Some(c) = dash_re.captures(&stem) {
            let l = c[1].trim().to_string();
            let r = c[2].trim().to_string();
            if left_is_artist {
                s.title = r;
                s.artist = l;
            } else {
                s.title = l;
                s.artist = r;
            }
        }
    }
}

pub fn apply_name_fixes(list: &mut [Song]) {
    let cfg: Cfg = cfg::read();
    for s in list.iter_mut() {
        if let Some((t, a)) = cfg.fix_of(&s.id) {
            s.title = t;
            if !a.is_empty() {
                s.artist = a;
            }
        }
    }
}

fn ext_of(p: &str) -> String {
    match p.rfind('.') {
        Some(i) => p[i..].to_lowercase(),
        None => String::new(),
    }
}

fn is_audio(ext: &str) -> bool {
    AUDIO_EXT.contains(&ext)
}

/// WebDAV 递归扫描
pub fn scan_dav(server: &Server, progress: &dyn Fn(usize)) -> Result<Vec<Song>, String> {
    let start = if server.music_path.trim().is_empty() {
        "/".to_string()
    } else {
        server.music_path.clone()
    };
    let mut list: Vec<Song> = Vec::new();
    let mut seen: std::collections::HashSet<String> = Default::default();
    let root = norm_dir(&start);
    seen.insert(root.clone());
    scan_dav_folder(server, &root, 0, &mut list, &mut seen, progress)?;
    fix_song_names(&mut list);
    apply_name_fixes(&mut list);
    Ok(list)
}

fn scan_dav_folder(
    server: &Server,
    dir: &str,
    depth: usize,
    list: &mut Vec<Song>,
    seen: &mut std::collections::HashSet<String>,
    progress: &dyn Fn(usize),
) -> Result<(), String> {
    if depth > MAX_DEPTH || list.len() >= MAX_FILES {
        return Ok(());
    }
    let dir = norm_dir(dir);
    let res = dav_request(server, "PROPFIND", &dir, Some("1"), Some(PROPFIND_BODY));
    let (status, text) = match res {
        Ok(v) => v,
        Err(e) => {
            if depth == 0 {
                return Err(e);
            }
            return Ok(());
        }
    };
    if status == 401 {
        return Err("认证失败，请检查用户名或密码".into());
    }
    if status == 404 {
        if depth == 0 {
            return Err(format!("目录不存在：{}", dir));
        }
        return Ok(());
    }
    if status >= 400 {
        if depth == 0 {
            return Err(format!("WebDAV 返回状态 {}", status));
        }
        return Ok(());
    }

    let mut sub_dirs: Vec<String> = Vec::new();
    for e in parse_multistatus(&text) {
        let p = norm_dir(&e.href);
        if p == dir || e.href.trim_end_matches('/') == dir.trim_end_matches('/') {
            continue;
        }
        if e.is_dir {
            if seen.insert(p.clone()) {
                sub_dirs.push(p);
            }
            continue;
        }
        let ext = ext_of(&e.href);
        if !is_audio(&ext) {
            continue;
        }
        let file = base_name(&e.href);
        let folder = parent_name(&e.href);
        let (title, artist) = parse_media_name(&file, &folder);
        list.push(make_song(
            title,
            artist,
            // 专辑先留空：以前这里填的是文件夹名，结果整库 807 首的专辑全叫 "music"，
            // 「查看专辑」永远只有一张假专辑。真正的专辑信息只能靠标签编辑补。
            String::new(),
            e.href.clone(),
            String::new(),
            "webdav",
            &server.id,
            e.size,
            ext,
        ));
        if list.len() % 20 == 0 {
            progress(list.len());
        }
        if list.len() >= MAX_FILES {
            return Ok(());
        }
    }
    for d in sub_dirs {
        scan_dav_folder(server, &d, depth + 1, list, seen, progress)?;
        if list.len() >= MAX_FILES {
            return Ok(());
        }
    }
    progress(list.len());
    Ok(())
}

/// 本地目录递归扫描
pub fn scan_local(dir: &str, progress: &dyn Fn(usize)) -> Vec<Song> {
    let mut list = Vec::new();
    walk_local(Path::new(dir), &mut list, 0, progress);
    fix_song_names(&mut list);
    apply_name_fixes(&mut list);
    list
}

fn walk_local(dir: &Path, list: &mut Vec<Song>, depth: usize, progress: &dyn Fn(usize)) {
    if depth > 12 || list.len() >= MAX_FILES {
        return;
    }
    let rd = match std::fs::read_dir(dir) {
        Ok(v) => v,
        Err(_) => return,
    };
    for it in rd.flatten() {
        let name = it.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || name == "$RECYCLE.BIN" || name == "System Volume Information" {
            continue;
        }
        let full: PathBuf = it.path();
        let meta = it.metadata();
        let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
        if is_dir {
            walk_local(&full, list, depth + 1, progress);
        } else {
            let ext = ext_of(&name);
            if !is_audio(&ext) {
                continue;
            }
            let folder = dir
                .file_name()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_default();
            let (title, artist) = parse_media_name(&name, &folder);
            let size = meta.map(|m| m.len()).unwrap_or(0);
            let full_str = full.to_string_lossy().to_string();
            list.push(make_song(
                title,
                artist,
                folder,
                String::new(),
                full_str,
                "local",
                "",
                size,
                ext,
            ));
            if list.len() % 20 == 0 {
                progress(list.len());
            }
        }
        if list.len() >= MAX_FILES {
            return;
        }
    }
    progress(list.len());
}

/// 供上传/下载场景复用的扩展名 → MIME 映射（当前曲库链路未用，保留给以后的直传功能）
#[allow(dead_code)]
pub fn mime_of(path: &str) -> &'static str {
    let ext = ext_of(path);
    match ext.as_str() {
        ".mp3" => "audio/mpeg",
        ".flac" => "audio/flac",
        ".wav" => "audio/wav",
        ".m4a" => "audio/mp4",
        ".aac" => "audio/aac",
        ".ogg" | ".opus" => "audio/ogg",
        ".wma" => "audio/x-ms-wma",
        ".ape" => "audio/x-ape",
        ".aiff" => "audio/aiff",
        ".jpg" | ".jpeg" => "image/jpeg",
        ".png" => "image/png",
        ".webp" => "image/webp",
        _ => "application/octet-stream",
    }
}
