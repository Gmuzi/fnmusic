/* =========================================================================
 * 第 8 项：播客 RSS 订阅
 * 只新增文件，不改 cfg.rs / dav.rs；订阅列表复用 cfg 的 ui 字段持久化
 * XML 解析沿用工程习惯：regex 手写提取，不引入新 crate
 * ========================================================================= */

use crate::cfg;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36 FnMusic/1.0";
const MAX_EPISODES: usize = 100;

/* ==== 数据结构 ==== */
/// 单集节目（前端转换成 Song 后播放）
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Episode {
    pub id: String,
    pub title: String,
    pub podcast: String,
    pub url: String,
    pub duration: u64,
    pub published: String,
    pub cover: String,
    pub desc: String,
}

/// 已订阅播客
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub url: String,
    pub title: String,
    pub cover: String,
}

/* ==== HTTP 客户端（跳过自签证书，NAS / 自建源可用） ==== */
fn client() -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(15))
            .connect_timeout(Duration::from_secs(8))
            .user_agent(UA)
            .build()
            .unwrap_or_default()
    })
}

/* ==== 正则集合（一次性编译） ==== */
struct Patterns {
    item: Regex,
    entry: Regex,
    channel: Regex,
    title: Regex,
    enclosure: Regex,
    link_href: Regex,
    link_text: Regex,
    duration: Regex,
    pubdate: Regex,
    desc: Regex,
    summary: Regex,
    content: Regex,
    img_href: Regex,
    img_url: Regex,
    date_ymd: Regex,
    inner_tag: Regex,
    space: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        item: Regex::new(r"(?is)<item(?:\s[^>]*)?>(.*?)</item>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        entry: Regex::new(r"(?is)<entry(?:\s[^>]*)?>(.*?)</entry>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        channel: Regex::new(r"(?is)<channel(?:\s[^>]*)?>(.*?)</channel>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        title: Regex::new(r"(?is)<title(?:\s[^>]*)?>(.*?)</title>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        enclosure: Regex::new(r#"(?is)<enclosure[^>]*\burl\s*=\s*["']([^"']+)["']"#).unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        link_href: Regex::new(r#"(?is)<link[^>]*\bhref\s*=\s*["']([^"']+)["']"#).unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        link_text: Regex::new(r"(?is)<link(?:\s[^>]*)?>(.*?)</link>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        duration: Regex::new(r"(?is)<itunes:duration(?:\s[^>]*)?>(.*?)</itunes:duration>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        pubdate: Regex::new(r"(?is)<(?:pubdate|published|updated)(?:\s[^>]*)?>(.*?)</(?:pubdate|published|updated)>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        desc: Regex::new(r"(?is)<description(?:\s[^>]*)?>(.*?)</description>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        summary: Regex::new(r"(?is)<summary(?:\s[^>]*)?>(.*?)</summary>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        content: Regex::new(r"(?is)<content:encoded(?:\s[^>]*)?>(.*?)</content:encoded>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        img_href: Regex::new(r#"(?is)<itunes:image[^>]*\bhref\s*=\s*["']([^"']+)["']"#).unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        img_url: Regex::new(r"(?is)<image(?:\s[^>]*)?>(.*?)</image>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        date_ymd: Regex::new(r"(\d{4})[-/年]\s*(\d{1,2})[-/月]\s*(\d{1,2})").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        inner_tag: Regex::new(r"(?is)<[^>]+>").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        space: Regex::new(r"\s+").unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
    })
}

/* ==== 文本处理 ==== */
fn md5hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

/// 抓取到的字节优先按 UTF-8 解析，失败回退 GBK
fn to_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GBK.decode(bytes);
            cow.to_string()
        }
    }
}

/// 去掉 CDATA、内联标签与实体，压缩空白
fn clean(raw: &str) -> String {
    let mut t = raw.replace("<![CDATA[", "").replace("]]>", "");
    t = patterns().inner_tag.replace_all(&t, " ").to_string();
    t = crate::dav::decode_xml(&t);
    let p = patterns();
    p.space.replace_all(t.trim(), " ").to_string()
}

/// 截断到 n 个字符（按字符而非字节，避免中文乱码）
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        return s.to_string();
    }
    s.chars().take(n).collect::<String>() + "…"
}

/// 从任意日期串里取出 yyyy-MM-dd
fn norm_date(raw: &str) -> String {
    let t = clean(raw);
    if let Some(c) = patterns().date_ymd.captures(&t) {
        let y = c.get(1).map(|m| m.as_str()).unwrap_or("1970");
        let m = c.get(2).map(|m| m.as_str()).unwrap_or("1");
        let d = c.get(3).map(|m| m.as_str()).unwrap_or("1");
        let mi: u32 = m.parse().unwrap_or(1);
        let di: u32 = d.parse().unwrap_or(1);
        return format!("{}-{:02}-{:02}", y, mi.max(1).min(12), di.max(1).min(31));
    }
    String::new()
}

/// 时长统一成秒，支持 01:02:03 / 65 / 3723.5
fn norm_duration(raw: &str) -> u64 {
    let t = clean(raw);
    if t.is_empty() {
        return 0;
    }
    let parts: Vec<&str> = t.split(':').collect();
    match parts.len() {
        3 => {
            let h: u64 = parts[0].trim().parse().unwrap_or(0);
            let m: u64 = parts[1].trim().parse().unwrap_or(0);
            let s: u64 = parts[2].trim().split('.').next().unwrap_or("0").parse().unwrap_or(0);
            h * 3600 + m * 60 + s
        }
        2 => {
            let m: u64 = parts[0].trim().parse().unwrap_or(0);
            let s: u64 = parts[1].trim().split('.').next().unwrap_or("0").parse().unwrap_or(0);
            m * 60 + s
        }
        _ => t.split('.').next().unwrap_or("0").trim().parse().unwrap_or(0),
    }
}

/// 取第一个匹配组
fn cap(re: &Regex, s: &str) -> String {
    re.captures(s)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
        .unwrap_or_default()
}

/* ==== 解析 ==== */
/// 抓取并解析一个 RSS / Atom 源，返回 (播客标题, 封面, 剧集列表)
pub fn fetch_feed(url: &str) -> Result<(String, String, Vec<Episode>), String> {
    let target = url.trim();
    if !target.starts_with("http://") && !target.starts_with("https://") {
        return Err("请填写 http:// 或 https:// 开头的订阅地址".into());
    }
    let resp = client()
        .get(target)
        .send()
        .map_err(|e| format!("网络请求失败：{}", e))?;
    if !resp.status().is_success() {
        return Err(format!("订阅源返回状态 {}", resp.status().as_u16()));
    }
    let bytes = resp.bytes().map_err(|e| format!("读取内容失败：{}", e))?;
    let xml = to_text(&bytes);
    if xml.trim().is_empty() {
        return Err("订阅源内容为空".into());
    }

    let p = patterns();

    // 频道级信息：优先 <channel> 块，Atom 则看全文
    let head = {
        let c = cap(&p.channel, &xml);
        if c.is_empty() { xml.clone() } else { c }
    };
    let podcast = {
        let t = clean(&cap(&p.title, &head));
        if t.is_empty() { "未命名播客".to_string() } else { t }
    };
    let feed_cover = {
        let a = p.img_href.captures(&head).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()).unwrap_or_default();
        if !a.is_empty() {
            a
        } else {
            let img = cap(&p.img_url, &head);
            clean(&cap(&p.title, &img))
        }
    };

    let mut list: Vec<Episode> = Vec::new();
    let mut push_block = |block: &str| {
        // 音频地址：优先 enclosure，其次 link 里以音频后缀结尾的
        let mut audio = p
            .enclosure
            .captures(block)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        if audio.is_empty() {
            let href = p
                .link_href
                .captures(block)
                .and_then(|c| c.get(1))
                .map(|m| m.as_str().to_string())
                .unwrap_or_default();
            let text = clean(&cap(&p.link_text, block));
            let cand = if href.is_empty() { text } else { href };
            if is_audio_url(&cand) {
                audio = cand;
            }
        }
        if audio.is_empty() {
            return;
        }

        let title = {
            let t = clean(&cap(&p.title, block));
            if t.is_empty() { "未命名节目".to_string() } else { t }
        };
        let desc = {
            let mut d = clean(&cap(&p.content, block));
            if d.is_empty() { d = clean(&cap(&p.desc, block)); }
            if d.is_empty() { d = clean(&cap(&p.summary, block)); }
            clip(&d, 300)
        };
        let cover = {
            let a = p.img_href.captures(block).and_then(|c| c.get(1)).map(|m| m.as_str().to_string()).unwrap_or_default();
            if a.is_empty() { feed_cover.clone() } else { a }
        };

        list.push(Episode {
            id: md5hex(&audio),
            title: title,
            podcast: podcast.clone(),
            url: audio,
            duration: norm_duration(&cap(&p.duration, block)),
            published: norm_date(&cap(&p.pubdate, block)),
            cover: cover,
            desc: desc,
        });
    };

    // 先数一遍 RSS 的 <item>，没有才走 Atom 的 <entry>
    let item_count = p.item.captures_iter(&xml).filter(|c| c.get(1).is_some()).count();

    for c in p.item.captures_iter(&xml) {
        if let Some(b) = c.get(1) {
            push_block(b.as_str());
        }
    }
    if item_count == 0 {
        for c in p.entry.captures_iter(&xml) {
            if let Some(b) = c.get(1) {
                push_block(b.as_str());
            }
        }
    }
    if list.is_empty() {
        return Err("没有解析到节目，请确认是播客 RSS 地址".into());
    }

    // 按发布时间倒序（无日期的排最后）
    list.sort_by(|a, b| b.published.cmp(&a.published));
    list.truncate(MAX_EPISODES);
    Ok((podcast, feed_cover, list))
}

/// 判断链接是不是音频直链
fn is_audio_url(u: &str) -> bool {
    let low = u.to_lowercase();
    let path = low.split('?').next().unwrap_or("");
    path.ends_with(".mp3") || path.ends_with(".m4a") || path.ends_with(".aac") || path.ends_with(".ogg")
}

/* ==== 订阅列表（存 cfg.ui.podcasts，不另建存储） ==== */
fn read_feeds(c: &cfg::Cfg) -> Vec<Feed> {
    c.ui
        .get("podcasts")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| serde_json::from_value::<Feed>(v.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// 列出已订阅播客
pub fn list_feeds() -> Vec<Value> {
    let c = cfg::read();
    read_feeds(&c)
        .into_iter()
        .map(|f| serde_json::to_value(f).unwrap_or_else(|_| json!({})))
        .collect()
}

/// 添加订阅：先抓一次，成功才落盘
pub fn add_feed(url: &str) -> Result<Value, String> {
    let target = url.trim().to_string();
    if target.is_empty() {
        return Err("订阅地址为空".into());
    }
    let mut c = cfg::read();
    let mut list = read_feeds(&c);
    if list.iter().any(|f| f.url == target) {
        return Err("这个订阅已经添加过了".into());
    }
    let (title, cover, _eps) = fetch_feed(&target)?;
    let feed = Feed {
        url: target.clone(),
        title: title,
        cover: cover,
    };
    list.push(feed.clone());
    let arr: Vec<Value> = list
        .iter()
        .map(|f| serde_json::to_value(f).unwrap_or_else(|_| json!({})))
        .collect();
    if !c.ui.is_object() {
        c.ui = json!({});
    }
    if let Some(obj) = c.ui.as_object_mut() {
        obj.insert("podcasts".into(), Value::Array(arr));
    }
    cfg::write(&c)?;
    Ok(serde_json::to_value(feed).unwrap_or_else(|_| json!({})))
}

/// 移除订阅
pub fn remove_feed(url: &str) -> Result<(), String> {
    let mut c = cfg::read();
    let list = read_feeds(&c);
    let next: Vec<Value> = list
        .into_iter()
        .filter(|f| f.url != url)
        .map(|f| serde_json::to_value(f).unwrap_or_else(|_| json!({})))
        .collect();
    if !c.ui.is_object() {
        c.ui = json!({});
    }
    if let Some(obj) = c.ui.as_object_mut() {
        obj.insert("podcasts".into(), Value::Array(next));
    }
    cfg::write(&c)
}

/* ==== 前端命令 ==== */
/// 拉取并解析订阅源（不落盘）
#[tauri::command]
pub async fn podcast_fetch(url: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || match fetch_feed(&url) {
        Ok((title, cover, eps)) => json!({
            "ok": true,
            "message": format!("共 {} 集", eps.len()),
            "data": { "title": title, "cover": cover, "episodes": eps }
        }),
        Err(e) => json!({ "ok": false, "message": format!("订阅失败：{}", e) }),
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("解析线程异常：{}", e) }))
}

/// 列出已订阅播客
#[tauri::command]
pub fn podcast_list() -> Value {
    json!({ "ok": true, "message": "", "data": list_feeds() })
}

/// 添加订阅
#[tauri::command]
pub async fn podcast_add(url: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || match add_feed(&url) {
        Ok(feed) => json!({ "ok": true, "message": "订阅已添加", "data": feed }),
        Err(e) => json!({ "ok": false, "message": format!("订阅失败：{}", e) }),
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("订阅线程异常：{}", e) }))
}

/// 移除订阅
#[tauri::command]
pub fn podcast_remove(url: String) -> Value {
    match remove_feed(&url) {
        Ok(_) => json!({ "ok": true, "message": "已取消订阅" }),
        Err(e) => json!({ "ok": false, "message": format!("移除失败：{}", e) }),
    }
}