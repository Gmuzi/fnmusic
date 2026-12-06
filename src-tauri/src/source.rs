/* =========================================================================
 * 第 10 项：在线搜索下载 —— 音源插件加载器（合规红线：不内置任何音源）
 * Rust 只负责「扫描目录 / 读脚本 / 落盘下载」，脚本执行在前端 WebView 里完成
 * 只新增文件，不改 api.rs / main.rs 的既有命令
 * ========================================================================= */

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36 FnMusic/1.0";

/* ==== 数据结构 ==== */
/// 一个音源插件（用户自己放进目录的 .js）
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct SourcePlugin {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub path: String,
    pub enabled: bool,
}

/* ==== 目录 ==== */
/// 插件目录：%APPDATA%\fn-music\sources\（与配置文件同根）
pub fn plugin_dir() -> String {
    let dir = crate::platform::data_dir().join("sources");
    let _ = std::fs::create_dir_all(&dir);
    dir.to_string_lossy().to_string()
}

fn md5hex(s: &str) -> String {
    format!("{:x}", md5::compute(s.as_bytes()))
}

/* ==== 元信息解析 ==== */
struct Patterns {
    name: Regex,
    version: Regex,
    author: Regex,
}

fn patterns() -> &'static Patterns {
    static P: OnceLock<Patterns> = OnceLock::new();
    P.get_or_init(|| Patterns {
        // 兼容 LX Music 脚本里的 name: "xxx" / name:"xxx" / name = 'xxx'
        name: Regex::new(r#"(?m)\bname\s*[:=]\s*["']([^"']{1,60})["']"#)
            .unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        version: Regex::new(r#"(?m)\bversion\s*[:=]\s*["']([^"']{1,20})["']"#)
            .unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
        author: Regex::new(r#"(?m)\bauthor\s*[:=]\s*["']([^"']{1,60})["']"#)
            .unwrap_or_else(|_| Regex::new(r"$^").unwrap()),
    })
}

fn first_cap(re: &Regex, s: &str) -> String {
    re.captures(s)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().trim().to_string())
        .unwrap_or_default()
}

/// 只读文件头 8KB 就够解析元信息，避免加载超大脚本
fn read_head(path: &Path, limit: u64) -> String {
    let mut buf = String::new();
    if let Ok(mut f) = std::fs::File::open(path) {
        let mut raw = vec![0u8; limit as usize];
        match f.read(&mut raw) {
            Ok(n) => {
                raw.truncate(n);
                buf = String::from_utf8_lossy(&raw).to_string();
            }
            Err(_) => {}
        }
    }
    buf
}

fn parse_plugin(path: &Path) -> Option<SourcePlugin> {
    let file_name = path.file_name()?.to_string_lossy().to_string();
    let head = read_head(path, 8192);
    if head.trim().is_empty() {
        return None;
    }
    let p = patterns();
    let name = first_cap(&p.name, &head);
    Some(SourcePlugin {
        id: md5hex(&file_name),
        name: if name.is_empty() {
            file_name.trim_end_matches(".js").to_string()
        } else {
            name
        },
        version: first_cap(&p.version, &head),
        author: first_cap(&p.author, &head),
        path: path.to_string_lossy().to_string(),
        enabled: true,
    })
}

/* ==== 扫描 / 读取 ==== */
/// 扫描插件目录，按文件名排序返回
pub fn list_plugins() -> Vec<SourcePlugin> {
    let dir = PathBuf::from(plugin_dir());
    let mut out: Vec<SourcePlugin> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let ext = p
                .extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if ext != "js" {
                continue;
            }
            if let Some(pl) = parse_plugin(&p) {
                out.push(pl);
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// 按插件 id 读取脚本原文（Rust 不做任何 eval）
pub fn read_plugin(id: &str) -> Result<String, String> {
    let target = list_plugins()
        .into_iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "插件不存在，可能已被删除".to_string())?;
    std::fs::read_to_string(&target.path).map_err(|e| format!("读取插件失败：{}", e))
}

/// 用系统文件管理器打开插件目录（Windows / macOS / Linux 各走各的）
pub fn open_plugin_dir() -> Result<(), String> {
    let dir = plugin_dir();
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开目录：{}", e))?;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开目录：{}", e))?;
        return Ok(());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|e| format!("无法打开目录：{}", e))?;
        return Ok(());
    }
    #[allow(unreachable_code)]
    Err(format!("请手动打开目录：{}", dir))
}

/* ==== 下载（音源脚本在前端拿到直链后交给这里落盘） ==== */
fn http() -> &'static reqwest::blocking::Client {
    static C: OnceLock<reqwest::blocking::Client> = OnceLock::new();
    C.get_or_init(|| {
        reqwest::blocking::Client::builder()
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(60))
            .connect_timeout(Duration::from_secs(10))
            .user_agent(UA)
            .build()
            .unwrap_or_default()
    })
}

fn safe_name(s: &str) -> String {
    let bad = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    let mut out: String = s
        .chars()
        .map(|c| if bad.contains(&c) { '_' } else { c })
        .collect();
    if out.trim().is_empty() {
        out = "download".to_string();
    }
    out.trim().to_string()
}

/// 把远程音频下载到本地，返回最终文件路径
pub fn download(url: &str, file_name: &str, target_dir: &str) -> Result<String, String> {
    let u = url.trim();
    if !u.starts_with("http://") && !u.starts_with("https://") {
        return Err("下载地址无效".into());
    }
    let name = safe_name(file_name);
    // "@default"：静默存到 音乐\FnMusic下载，同名自动加 (2)(3)，不弹框
    let dir = if target_dir.trim() == "@default" {
        let base = match std::env::var("USERPROFILE") {
            Ok(p) if !p.trim().is_empty() => PathBuf::from(p).join("Music").join("FnMusic下载"),
            _ => PathBuf::from("FnMusic下载"),
        };
        let _ = std::fs::create_dir_all(&base);
        let stem = Path::new(&name)
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| name.clone());
        let ext = Path::new(&name)
            .extension()
            .map(|s| format!(".{}", s.to_string_lossy()))
            .unwrap_or_default();
        let mut cand = base.join(&name);
        let mut n = 2;
        while cand.exists() {
            cand = base.join(format!("{} ({}){}", stem, n, ext));
            n += 1;
        }
        cand
    } else if target_dir.trim().is_empty() {
        // 没指定目录就让用户选保存位置（手机端没有文件选择框，必须由前端传目录）
        #[cfg(desktop)]
        {
            let picked = rfd::FileDialog::new()
                .set_title("保存到")
                .set_file_name(&name)
                .save_file();
            match picked {
                Some(p) => p,
                None => return Err("已取消保存".into()),
            }
        }
        #[cfg(not(desktop))]
        {
            return Err("手机端请在设置里指定下载目录".into());
        }
    } else {
        let d = PathBuf::from(target_dir);
        let _ = std::fs::create_dir_all(&d);
        d.join(&name)
    };

    let mut resp = http().get(u).send().map_err(|e| format!("请求失败：{}", e))?;
    if !resp.status().is_success() {
        return Err(format!("下载失败，状态码 {}", resp.status().as_u16()));
    }
    let mut file = std::fs::File::create(&dir).map_err(|e| format!("创建文件失败：{}", e))?;
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    // 下载中途断流/写失败要把半截文件删掉，否则下次同名下载会"跳过"这个坏文件
    let copy_result = (|| -> Result<(), String> {
        loop {
            let n = resp.read(&mut buf).map_err(|e| format!("读取数据失败：{}", e))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])
                .map_err(|e| format!("写入失败：{}", e))?;
            total += n as u64;
        }
        Ok(())
    })();
    let _ = file.flush();
    if let Err(e) = copy_result {
        drop(file);
        let _ = std::fs::remove_file(&dir);
        return Err(e);
    }
    if total == 0 {
        drop(file);
        let _ = std::fs::remove_file(&dir);
        return Err("下载内容为空".into());
    }
    Ok(dir.to_string_lossy().to_string())
}

/* ==== 前端命令 ==== */
/// 列出已放入目录的音源插件
#[tauri::command]
pub fn source_list() -> Value {
    let list = list_plugins();
    json!({
        "ok": true,
        "message": format!("共 {} 个插件", list.len()),
        "data": list,
        "dir": plugin_dir()
    })
}

/// 读取插件脚本原文，前端自己决定怎么执行
#[tauri::command]
pub fn source_read(id: String) -> Value {
    match read_plugin(&id) {
        Ok(code) => json!({ "ok": true, "message": "", "data": code }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 打开插件目录
#[tauri::command]
pub fn source_open_dir() -> Value {
    match open_plugin_dir() {
        Ok(_) => json!({ "ok": true, "message": plugin_dir() }),
        Err(e) => json!({ "ok": false, "message": e }),
    }
}

/// 下载音频到本地
#[tauri::command]
pub async fn source_download(url: String, file_name: String, target_dir: String) -> Value {
    tauri::async_runtime::spawn_blocking(move || match download(&url, &file_name, &target_dir) {
        Ok(path) => json!({ "ok": true, "message": "已保存", "data": path }),
        Err(e) => json!({ "ok": false, "message": e }),
    })
    .await
    .unwrap_or_else(|e| json!({ "ok": false, "message": format!("下载线程异常：{}", e) }))
}