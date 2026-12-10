/* ============ 给前端的通用 HTTP 通道 ============
   音源插件（LX 格式）跑在 WebView 里，直接 fetch 会被 CORS/CSP 拦掉，
   所以统一走 Rust 发请求，再把状态码 + 文本原样交回前端。
   =============================================== */

use serde_json::{json, Map, Value};
use std::io::Read;

/// 单次通用请求的响应上限。插件只用来搜歌、拉歌词、下载插桩脚本，
/// 8MB 足够；没有上限时一个失控/恶意地址能把内存吃光。
const MAX_BODY: usize = 8 * 1024 * 1024;
/// 请求体上限，防止把本机大文件整块塞进请求
const MAX_REQ_BODY: usize = 4 * 1024 * 1024;

/// 前端通用 HTTP 通道。
/// 必须是 async + spawn_blocking：reqwest 的阻塞客户端在同步命令里跑会占住
/// Tauri 的命令线程，一次 30 秒的超时就能把整个界面卡住（表现为「点了没反应」）。
#[tauri::command]
pub async fn http_fetch(
    url: String,
    method: Option<String>,
    headers: Option<Value>,
    body: Option<String>,
) -> Value {
    tauri::async_runtime::spawn_blocking(move || http_fetch_sync(url, method, headers, body))
        .await
        .unwrap_or_else(|e| json!({ "ok": false, "message": format!("请求线程异常：{}", e) }))
}

fn http_fetch_sync(
    url: String,
    method: Option<String>,
    headers: Option<Value>,
    body: Option<String>,
) -> Value {
    if url.trim().is_empty() {
        return json!({ "ok": false, "message": "空地址" });
    }
    let m = method.unwrap_or_else(|| "GET".into()).to_uppercase();
    let client = crate::dav::client();
    let mut rb = match m.as_str() {
        "POST" => client.post(&url),
        "PUT" => client.put(&url),
        "DELETE" => client.delete(&url),
        "HEAD" => client.head(&url),
        _ => client.get(&url),
    };
    rb = rb.header("User-Agent", "Mozilla/5.0 FnMusic/1.0");

    if let Some(Value::Object(map)) = headers {
        for (k, v) in map.iter() {
            if let Some(s) = v.as_str() {
                rb = rb.header(k.as_str(), s);
            } else if let Some(n) = v.as_i64() {
                rb = rb.header(k.as_str(), n.to_string());
            }
        }
    }
    if let Some(b) = &body {
        if b.len() > MAX_REQ_BODY {
            return json!({ "ok": false, "message": "请求体超过 4MB 上限" });
        }
    }
    if let Some(b) = body {
        if !b.is_empty() {
            rb = rb.body(b);
        }
    }

    match rb.send() {
        Ok(r) => {
            let status = r.status().as_u16();
            let mut hmap = Map::new();
            for (k, v) in r.headers().iter() {
                if let Ok(s) = v.to_str() {
                    hmap.insert(k.as_str().to_string(), Value::String(s.to_string()));
                }
            }
            // 有些接口返回 GBK，先按字节取回再尽力解码；读的时候卡上限
            let mut raw: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut limited = r.take((MAX_BODY + 1) as u64);
            if let Err(e) = limited.read_to_end(&mut raw) {
                return json!({ "ok": false, "message": format!("读取响应失败：{}", e) });
            }
            if raw.len() > MAX_BODY {
                return json!({ "ok": false, "message": "响应超过 8MB 上限，已中断" });
            }
            let bytes = raw;
            let text = match String::from_utf8(bytes.to_vec()) {
                Ok(s) => s,
                Err(e) => {
                    let raw = e.into_bytes();
                    let (cow, _, _) = encoding_rs::GBK.decode(&raw);
                    cow.to_string()
                }
            };
            json!({
                "ok": true,
                "statusCode": status,
                "headers": Value::Object(hmap),
                "body": text
            })
        }
        Err(e) => {
            let msg = if e.is_timeout() {
                "请求超时".to_string()
            } else if e.is_connect() {
                "连不上服务器".to_string()
            } else {
                e.to_string()
            };
            json!({ "ok": false, "message": msg })
        }
    }
}