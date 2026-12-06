use crate::cfg;
use crate::dav;
use regex::Regex;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120 Safari/537.36";

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

pub fn clean_lrc(txt: &str) -> String {
    let t = txt.replace('\r', "");
    let t = t.trim();
    if t.is_empty() {
        return String::new();
    }
    let only = Regex::new(r"^\[?无歌词?\]?$").unwrap();
    if only.is_match(t) {
        return String::new();
    }
    let ts = Regex::new(r"\[\d{1,3}:\d{1,2}").unwrap();
    if !ts.is_match(t) && t.chars().count() < 20 {
        return String::new();
    }
    t.to_string()
}

pub fn decode_lyric_buffer(buf: &[u8]) -> String {
    if buf.is_empty() {
        return String::new();
    }
    if buf.len() >= 3 && buf[0] == 0xef && buf[1] == 0xbb && buf[2] == 0xbf {
        return String::from_utf8_lossy(&buf[3..]).to_string();
    }
    if buf.len() >= 2 && buf[0] == 0xff && buf[1] == 0xfe {
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(&buf[2..]);
        return cow.to_string();
    }
    if buf.len() >= 2 && buf[0] == 0xfe && buf[1] == 0xff {
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(&buf[2..]);
        return cow.to_string();
    }
    match std::str::from_utf8(buf) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GBK.decode(buf);
            cow.to_string()
        }
    }
}

fn decode_id3_text(buf: &[u8], enc: u8) -> String {
    match enc {
        1 => {
            let (c, _, _) = encoding_rs::UTF_16LE.decode(buf);
            c.to_string()
        }
        2 => {
            let (c, _, _) = encoding_rs::UTF_16BE.decode(buf);
            c.to_string()
        }
        3 => String::from_utf8_lossy(buf).to_string(),
        _ => buf.iter().map(|b| *b as char).collect(),
    }
}

fn read_flac_lyric(buf: &[u8]) -> String {
    let mut off = 4usize;
    for _ in 0..256 {
        if off + 4 > buf.len() {
            break;
        }
        let last = (buf[off] & 0x80) != 0;
        let ty = buf[off] & 0x7f;
        let len = ((buf[off + 1] as usize) << 16) | ((buf[off + 2] as usize) << 8) | buf[off + 3] as usize;
        if ty == 4 && len > 0 && len < 4 * 1024 * 1024 && off + 4 + len <= buf.len() {
            let b = &buf[off + 4..off + 4 + len];
            let mut pos = 0usize;
            if b.len() < 4 {
                return String::new();
            }
            let vendor = u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize;
            pos += 4 + vendor;
            if pos + 4 > b.len() {
                return String::new();
            }
            let count = u32::from_le_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]) as usize;
            pos += 4;
            for _ in 0..count {
                if pos + 4 > b.len() {
                    break;
                }
                let item_len =
                    u32::from_le_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]) as usize;
                pos += 4;
                if pos + item_len > b.len() {
                    break;
                }
                let item = &b[pos..pos + item_len];
                pos += item_len;
                let text = String::from_utf8_lossy(item).to_string();
                if let Some(eq) = text.find('=') {
                    let key = text[..eq].to_uppercase();
                    if key == "LYRICS"
                        || key == "UNSYNCEDLYRICS"
                        || key == "LYRIC"
                        || key == "UNSYNCED LYRICS"
                    {
                        let val = text[eq + 1..].trim().to_string();
                        if !val.is_empty() {
                            return val;
                        }
                    }
                }
            }
        }
        if ty == 6 {
            break;
        }
        off += 4 + len;
        if last {
            break;
        }
    }
    String::new()
}

fn read_id3_lyric(buf: &[u8]) -> String {
    if buf.len() < 10 {
        return String::new();
    }
    let size = (((buf[6] & 0x7f) as usize) << 21)
        | (((buf[7] & 0x7f) as usize) << 14)
        | (((buf[8] & 0x7f) as usize) << 7)
        | (buf[9] & 0x7f) as usize;
    if size == 0 || size > 8 * 1024 * 1024 {
        return String::new();
    }
    let end = std::cmp::min(10 + size, buf.len());
    let body = &buf[10..end];
    let ver = buf[3];
    let mut off = 0usize;
    while off + 10 <= body.len() {
        let id = String::from_utf8_lossy(&body[off..off + 4]).to_string();
        let id_ok = id.len() == 4
            && id
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
        if !id_ok {
            break;
        }
        let fsz = if ver == 4 {
            (((body[off + 4] & 0x7f) as usize) << 21)
                | (((body[off + 5] & 0x7f) as usize) << 14)
                | (((body[off + 6] & 0x7f) as usize) << 7)
                | (body[off + 7] & 0x7f) as usize
        } else {
            u32::from_be_bytes([
                body[off + 4],
                body[off + 5],
                body[off + 6],
                body[off + 7],
            ]) as usize
        };
        if fsz == 0 || off + 10 + fsz > body.len() {
            break;
        }
        if id == "USLT" || id == "TXXX" {
            let d = &body[off + 10..off + 10 + fsz];
            if !d.is_empty() {
                let enc = d[0];
                let mut pos = 4usize;
                if enc == 0 || enc == 3 {
                    while pos < d.len() && d[pos] != 0 {
                        pos += 1;
                    }
                    pos += 1;
                } else {
                    while pos + 1 < d.len() && !(d[pos] == 0 && d[pos + 1] == 0) {
                        pos += 2;
                    }
                    pos += 2;
                }
                if pos <= d.len() {
                    let val = decode_id3_text(&d[pos..], enc)
                        .trim_end_matches('\u{0}')
                        .trim()
                        .to_string();
                    if !val.is_empty() {
                        if id == "USLT" {
                            return val;
                        }
                        let ts = Regex::new(r"\[?\d{1,3}:\d{1,2}").unwrap();
                        if ts.is_match(&val) {
                            return val;
                        }
                    }
                }
            }
        }
        off += 10 + fsz;
    }
    String::new()
}

pub fn extract_embedded_lyric(path: &str) -> String {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(_) => return String::new(),
    };
    if data.len() < 8 {
        return String::new();
    }
    if &data[0..4] == b"fLaC" {
        return clean_lrc(&read_flac_lyric(&data));
    }
    if &data[0..3] == b"ID3" {
        return clean_lrc(&read_id3_lyric(&data));
    }
    String::new()
}

fn cache_dir() -> PathBuf {
    let base = cfg::config_path()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("lyrics");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn cache_key(song: &Value) -> String {
    let key = format!(
        "{}|{}|{}",
        s(song, "source"),
        {
            let u = s(song, "url");
            if u.is_empty() {
                s(song, "localPath")
            } else {
                u
            }
        },
        s(song, "title")
    );
    format!("{:x}", md5::compute(key.as_bytes()))
}

fn read_cache(song: &Value, allow_miss: bool) -> Option<(String, bool)> {
    let f = cache_dir().join(cache_key(song));
    if allow_miss && f.with_extension("miss").exists() {
        return Some((String::new(), true));
    }
    let p = f.with_extension("lrc");
    if let Ok(txt) = std::fs::read_to_string(&p) {
        let c = clean_lrc(&txt);
        if !c.is_empty() {
            return Some((c, false));
        }
    }
    None
}

fn write_cache(song: &Value, lrc: &str) {
    let f = cache_dir().join(cache_key(song));
    let miss = f.with_extension("miss");
    let lrcp = f.with_extension("lrc");
    if lrc.is_empty() {
        let _ = std::fs::write(miss, "1");
    } else {
        let _ = std::fs::write(lrcp, lrc);
        let _ = std::fs::remove_file(miss);
    }
}

fn norm_name(s: &str) -> String {
    const DROP: &str = " \t()（）[]【】·.,、'\"!！?？-";
    s.to_lowercase()
        .chars()
        .filter(|c| !DROP.contains(*c))
        .collect()
}

fn similar(a: &str, b: &str) -> bool {
    let x = norm_name(a);
    let y = norm_name(b);
    if x.is_empty() || y.is_empty() {
        return false;
    }
    x == y || x.contains(&y) || y.contains(&x)
}

fn guess_swap_by_lrc(lrc: &str, song: &Value) -> Option<Value> {
    let ti_re = Regex::new(r"(?i)\[ti:([^\]]*)\]").unwrap();
    let ar_re = Regex::new(r"(?i)\[ar:([^\]]*)\]").unwrap();
    let ti = ti_re
        .captures(lrc)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();
    let ar = ar_re
        .captures(lrc)
        .map(|c| c[1].trim().to_string())
        .unwrap_or_default();
    if ti.is_empty() {
        return None;
    }
    let title = s(song, "title");
    let artist = s(song, "artist");
    if similar(&ti, &title) {
        return None;
    }
    if similar(&ti, &artist) {
        return Some(json!({
            "title": ti,
            "artist": if ar.is_empty() { title } else { ar }
        }));
    }
    None
}

fn guess_swap(song: &Value, hit_name: &str, hit_singer: &str) -> Option<Value> {
    if hit_name.is_empty() {
        return None;
    }
    let title = s(song, "title");
    let artist = s(song, "artist");
    if similar(hit_name, &title) {
        return None;
    }
    if similar(hit_name, &artist) && !hit_singer.is_empty() && similar(hit_singer, &title) {
        return Some(json!({ "title": artist, "artist": title }));
    }
    None
}

fn http_text(url: &str, referer: &str) -> String {
    let res = dav::client()
        .get(url)
        .header("User-Agent", UA)
        .header("Referer", referer)
        .header("Accept-Encoding", "identity")
        .timeout(std::time::Duration::from_secs(9))
        .send();
    match res {
        Ok(r) => {
            if r.status().as_u16() == 200 {
                r.text().unwrap_or_default()
            } else {
                String::new()
            }
        }
        Err(_) => String::new(),
    }
}

fn qq_lyric(title: &str, artist: &str) -> Option<(String, String, String)> {
    let kw = urlencode(&format!("{} {}", title, artist).trim().to_string());
    let search = format!(
        "https://c.y.qq.com/soso/fcgi-bin/client_search_cp?format=json&n=6&p=1&cr=1&t=0&w={}",
        kw
    );
    let raw = http_text(&search, "https://y.qq.com/");
    if raw.is_empty() {
        return None;
    }
    let d: Value = serde_json::from_str(&raw).ok()?;
    let list = d
        .get("data")?
        .get("song")?
        .get("list")?
        .as_array()?
        .clone();
    if list.is_empty() {
        return None;
    }
    let t = norm_name(title);
    let mut pick: Option<&Value> = None;
    for it in list.iter() {
        let n = it.get("songname").and_then(|x| x.as_str()).unwrap_or("");
        if norm_name(n) == t {
            if !artist.is_empty() {
                let singers = it
                    .get("singer")
                    .and_then(|x| x.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                            .collect::<Vec<_>>()
                            .join("/")
                    })
                    .unwrap_or_default();
                let a2: String = norm_name(artist).chars().take(2).collect();
                if singers.to_lowercase().contains(&a2) {
                    pick = Some(it);
                    break;
                }
            }
            if pick.is_none() {
                pick = Some(it);
            }
        }
    }
    if pick.is_none() {
        for it in list.iter() {
            let n = norm_name(it.get("songname").and_then(|x| x.as_str()).unwrap_or(""));
            if n.contains(&t) || t.contains(&n) {
                pick = Some(it);
                break;
            }
        }
    }
    let pick = pick.unwrap_or(&list[0]);
    let mid = pick.get("songmid").and_then(|x| x.as_str())?;
    let name = pick
        .get("songname")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let singer = pick
        .get("singer")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let lyric_url = format!(
        "https://c.y.qq.com/lyric/fcgi-bin/fcg_query_lyric_new.fcg?songmid={}&format=json&nobase64=1&g_tk=5381",
        urlencode(mid)
    );
    let lraw = http_text(&lyric_url, "https://y.qq.com/");
    if lraw.is_empty() {
        return None;
    }
    let ld: Value = serde_json::from_str(&lraw).ok()?;
    let lrc = clean_lrc(ld.get("lyric").and_then(|x| x.as_str()).unwrap_or(""));
    if lrc.is_empty() {
        return None;
    }
    Some((lrc, name, singer))
}

fn netease_lyric(title: &str, artist: &str) -> Option<(String, String, String)> {
    let kw = urlencode(&format!("{} {}", title, artist).trim().to_string());
    let search = format!(
        "https://music.163.com/api/search/get/web?s={}&type=1&limit=6&offset=0",
        kw
    );
    let raw = http_text(&search, "https://music.163.com/");
    if raw.is_empty() {
        return None;
    }
    let d: Value = serde_json::from_str(&raw).ok()?;
    let songs = d.get("result")?.get("songs")?.as_array()?.clone();
    if songs.is_empty() {
        return None;
    }
    let t = norm_name(title);
    let mut pick: Option<&Value> = None;
    for it in songs.iter() {
        if norm_name(it.get("name").and_then(|x| x.as_str()).unwrap_or("")) == t {
            pick = Some(it);
            break;
        }
    }
    if pick.is_none() {
        for it in songs.iter() {
            let n = norm_name(it.get("name").and_then(|x| x.as_str()).unwrap_or(""));
            if n.contains(&t) || t.contains(&n) {
                pick = Some(it);
                break;
            }
        }
    }
    let pick = pick.unwrap_or(&songs[0]);
    let id = pick.get("id").and_then(|x| x.as_i64())?;
    let name = pick
        .get("name")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let singer = pick
        .get("artists")
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|s| s.get("name").and_then(|v| v.as_str()))
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    let lyric_url = format!(
        "https://music.163.com/api/song/lyric?id={}&lv=1&kv=1&tv=-1",
        id
    );
    let lraw = http_text(&lyric_url, "https://music.163.com/");
    if lraw.is_empty() {
        return None;
    }
    let ld: Value = serde_json::from_str(&lraw).ok()?;
    let lrc = clean_lrc(
        ld.get("lrc")
            .and_then(|x| x.get("lyric"))
            .and_then(|x| x.as_str())
            .unwrap_or(""),
    );
    if lrc.is_empty() {
        return None;
    }
    Some((lrc, name, singer))
}

pub fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        let c = *b as char;
        if c.is_ascii_alphanumeric() || "-_.!~*'()".contains(c) {
            out.push(c);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn dav_lyric(server: &cfg::Server, audio_path: &str) -> String {
    let no_ext = match audio_path.rfind('.') {
        Some(i) if i > audio_path.rfind('/').unwrap_or(0) => audio_path[..i].to_string(),
        _ => audio_path.to_string(),
    };
    if no_ext.is_empty() {
        return String::new();
    }
    for ext in [".lrc", ".LRC", ".Lrc"] {
        let cand = format!("{}{}", no_ext, ext);
        // 目录可能含空格/中文，做最小化编码
        let encoded = encode_path(&cand);
        if let Ok(resp) = dav::dav_get(server, &encoded, None) {
            if resp.status().as_u16() == 200 {
                if let Ok(bytes) = resp.bytes() {
                    if !bytes.is_empty() {
                        let txt = decode_lyric_buffer(&bytes);
                        let head: String = txt.chars().take(400).collect();
                        let html = Regex::new(r"(?i)<html[\s>]|<!DOCTYPE").unwrap();
                        if !html.is_match(&head) && !txt.trim().is_empty() {
                            return txt;
                        }
                    }
                }
            }
        }
    }
    String::new()
}

fn encode_path(p: &str) -> String {
    let mut out = String::new();
    for ch in p.chars() {
        if ch.is_ascii_alphanumeric() || "/-_.~".contains(ch) {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                out.push_str(&format!("%{:02X}", b));
            }
        }
    }
    out
}

/// 歌词获取主流程
pub fn get(song: &Value) -> Value {
    let source = s(song, "source");
    let cfg = cfg::read();
    let online_enabled = cfg
        .ui
        .get("lyricOnline")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    // 1. 本地同名 lrc + 内嵌歌词
    if source == "local" {
        let lp = s(song, "localPath");
        if !lp.is_empty() {
            let p = Path::new(&lp);
            let dir = p.parent().map(|x| x.to_path_buf()).unwrap_or_default();
            let stem = p
                .file_stem()
                .map(|x| x.to_string_lossy().to_string())
                .unwrap_or_default();
            for ext in ["lrc", "LRC", "Lrc"] {
                let f = dir.join(format!("{}.{}", stem, ext));
                if f.exists() {
                    if let Ok(bytes) = std::fs::read(&f) {
                        let txt = clean_lrc(&decode_lyric_buffer(&bytes));
                        if !txt.is_empty() {
                            return json!({
                                "ok": true, "lrc": txt, "from": "lrc",
                                "swap": guess_swap_by_lrc(&txt, song)
                            });
                        }
                    }
                }
            }
            let emb = extract_embedded_lyric(&lp);
            if !emb.is_empty() {
                return json!({
                    "ok": true, "lrc": emb, "from": "embedded",
                    "swap": guess_swap_by_lrc(&emb, song)
                });
            }
        }
    }

    // 2. 飞牛云同名 lrc
    if source == "webdav" {
        let sid = s(song, "sid");
        if let Some(server) = cfg.find_server(&sid) {
            let txt = dav_lyric(&server, &s(song, "url"));
            if !txt.is_empty() {
                let c = clean_lrc(&txt);
                if !c.is_empty() {
                    return json!({
                        "ok": true, "lrc": c, "from": "lrc",
                        "swap": guess_swap_by_lrc(&c, song)
                    });
                }
            }
        }
    }

    // 3. 缓存
    let force = song.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
    if !force {
        if let Some((lrc, miss)) = read_cache(song, true) {
            if !lrc.is_empty() {
                return json!({ "ok": true, "lrc": lrc, "from": "cache" });
            }
            if miss {
                return json!({ "ok": false, "lrc": "", "message": "暂无歌词（在线未匹配到）" });
            }
        }
    }

    // 4. 在线匹配
    if !online_enabled {
        return json!({ "ok": false, "lrc": "", "message": "暂无歌词，可在设置中开启在线匹配" });
    }
    let title = s(song, "title");
    let album = s(song, "album");
    let artist = {
        let a = s(song, "artist");
        if a == album {
            String::new()
        } else {
            a
        }
    };
    if let Some((lrc, name, singer)) = qq_lyric(&title, &artist) {
        write_cache(song, &lrc);
        return json!({
            "ok": true, "lrc": lrc, "from": "qq",
            "swap": guess_swap(song, &name, &singer)
        });
    }
    if let Some((lrc, name, singer)) = netease_lyric(&title, &artist) {
        write_cache(song, &lrc);
        return json!({
            "ok": true, "lrc": lrc, "from": "163",
            "swap": guess_swap(song, &name, &singer)
        });
    }
    write_cache(song, "");
    json!({ "ok": false, "lrc": "", "message": "暂无歌词（本地与在线均未找到）" })
}
