// feats.rs —— 音频特征上云（NAS 音乐目录下的 .fnmusic-features.json）
//
// 为什么放 NAS 音乐目录：换机器 / 重装 / 分享版给别人，只要连同一个 NAS，
// 分析结果就在手边，不用把 807 首再跑一遍（那是最吃资源的一步）。
// 冲突规则：同一个稳定键（sid 或 标题|歌手|时长）取 at 更新的一份，永远不删远端已有的行。

use crate::cfg;
use serde_json::{json, Value};

const FILE_NAME: &str = ".fnmusic-features.json";

fn remote_url() -> Result<(cfg::Server, String), String> {
    let cfg = cfg::read();
    let server = cfg
        .server_list()
        .into_iter()
        .next()
        .ok_or_else(|| "还没有配置飞牛云音源".to_string())?;
    if server.base_url.is_empty() {
        return Err("飞牛云音源地址为空".to_string());
    }
    let mut base = server.base_url.trim_end_matches('/').to_string();
    let path = server.music_path.trim();
    if !path.is_empty() {
        base.push('/');
        base.push_str(path.trim_matches('/'));
    }
    base.push('/');
    base.push_str(FILE_NAME);
    Ok((server, base))
}

fn dav_get(server: &cfg::Server, url: &str) -> Result<Option<String>, String> {
    let resp = crate::dav::client()
        .get(url)
        .header(
            "Authorization",
            crate::dav::basic_auth(&server.username, &server.password),
        )
        .header("User-Agent", "FnMusic/1.0")
        .send()
        .map_err(|e| format!("连不上 NAS：{}", e))?;
    let code = resp.status().as_u16();
    if code == 404 {
        return Ok(None);
    }
    if !(200..300).contains(&code) {
        return Err(format!("NAS 返回 {}", code));
    }
    resp.text().map(Some).map_err(|e| e.to_string())
}

fn dav_put(server: &cfg::Server, url: &str, body: String) -> Result<(), String> {
    let resp = crate::dav::client()
        .put(url)
        .header(
            "Authorization",
            crate::dav::basic_auth(&server.username, &server.password),
        )
        .header("Content-Type", "application/json; charset=utf-8")
        .header("User-Agent", "FnMusic/1.0")
        .body(body)
        .send()
        .map_err(|e| format!("写入 NAS 失败：{}", e))?;
    let code = resp.status().as_u16();
    if (200..300).contains(&code) || code == 204 {
        Ok(())
    } else {
        Err(format!("写入 NAS 返回 {}", code))
    }
}

fn at_of(v: &Value) -> i64 {
    v.get("at").and_then(|x| x.as_i64()).unwrap_or(0)
}

/// 本地 + 远端按稳定键合并，at 新者胜出
fn merge(local: Value, remote: Option<Value>) -> Value {
    let remote = match remote {
        Some(r) => r,
        None => return local,
    };
    let mut out = serde_json::Map::new();
    if let Some(m) = remote.get("songs").and_then(|x| x.as_object()) {
        for (k, v) in m {
            out.insert(k.clone(), v.clone());
        }
    }
    if let Some(m) = local.get("songs").and_then(|x| x.as_object()) {
        for (k, v) in m {
            let newer = match out.get(k) {
                Some(old) => at_of(v) >= at_of(old),
                None => true,
            };
            if newer {
                out.insert(k.clone(), v.clone());
            }
        }
    }
    json!({ "v": 2, "at": crate::db::now_pub(), "songs": out })
}

/// 启动/重装后：把云端已有特征灌回本地库，返回补进多少条
pub fn pull() -> Result<usize, String> {
    let (server, url) = remote_url()?;
    match dav_get(&server, &url)? {
        None => Ok(0),
        Some(t) => {
            let v: Value = serde_json::from_str(&t)
                .map_err(|e| format!("云端特征文件格式不对：{}", e))?;
            Ok(crate::db::features_import(&v))
        }
    }
}

/// 分析过程中/结束后上云：本地导出 + 远端合并后整体 PUT，返回(本地条数, 地址)
pub fn push() -> Result<(usize, String), String> {
    let (server, url) = remote_url()?;
    let local = crate::db::features_export();
    let n = local
        .get("songs")
        .and_then(|x| x.as_object())
        .map(|m| m.len())
        .unwrap_or(0);
    if n == 0 {
        return Ok((0, url));
    }
    let remote = dav_get(&server, &url)?
        .and_then(|t| serde_json::from_str::<Value>(&t).ok());
    let merged = merge(local, remote);
    dav_put(&server, &url, merged.to_string())?;
    Ok((n, url))
}

/// 云端当前有多少条（只看条数，给设置页显示）
pub fn cloud_count() -> Option<usize> {
    let (server, url) = remote_url().ok()?;
    let t = dav_get(&server, &url).ok()??;
    let v: Value = serde_json::from_str(&t).ok()?;
    v.get("songs")
        .and_then(|x| x.as_object())
        .map(|m| m.len())
}
