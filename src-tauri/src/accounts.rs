/* ============ 账号模块（服务端是唯一账号源） ============
   - 账号、密码摘要、token 全部登记在 FnMusic 服务端（/api/register、/api/login、/api/logout）
   - 本机只保留登录态 acct-token.json（name/token/exp），不存任何账号清单或密码
   - 旧的 .fnmusic-users.json / users-local.json 读取逻辑已彻底移除
   ============================================================ */
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

fn token_file() -> std::path::PathBuf {
    crate::platform::data_dir()
        .join("acct-token.json")
}

fn token_write(name: &str, token: &str, exp: u64) {
    let body = json!({ "name": name, "token": token, "exp": exp }).to_string();
    let _ = std::fs::write(token_file(), body);
}

fn token_read() -> Option<(String, String, u64)> {
    let text = std::fs::read_to_string(token_file()).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let name = v.get("name")?.as_str()?.to_string();
    let token = v.get("token")?.as_str()?.to_string();
    if token.is_empty() {
        return None;
    }
    let exp = v.get("exp").and_then(|x| x.as_u64()).unwrap_or(0);
    Some((name, token, exp))
}

fn ok(message: &str, data: Value) -> Value {
    json!({ "ok": true, "message": message, "data": data })
}

fn err(message: &str) -> Value {
    json!({ "ok": false, "message": message, "data": Value::Null })
}

/* ============ 账号统一到服务端（铁律：服务端是唯一数据源） ============
   桌面端不再自建账号库：登录/注册直接打 /api/register、/api/login，
   拿到的 token 同时写进 config.json 的 cloud 段，后续收藏/歌单/进度全靠它。
   旧版 NAS 上的 .fnmusic-users.json 只作为一次性迁移来源：能校验通过就自动
   在服务端注册同名账号，用户无感迁移。
   ==================================================================== */

fn server_base() -> Option<String> {
    crate::cfg::read()
        .cloud()
        .map(|c| c.base_url)
        .filter(|s| !s.trim().is_empty())
        .map(|s| s.trim().trim_end_matches('/').to_string())
}

fn http_json(method: &str, base: &str, path: &str, body: Option<Value>) -> Result<(u16, Value), String> {
    let cli = reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let url = format!("{}{}", base, path);
    let r = match method {
        "POST" => cli.post(url).json(&body.unwrap_or_else(|| json!({}))).send(),
        _ => cli.get(url).send(),
    };
    match r {
        Ok(resp) => {
            let code = resp.status().as_u16();
            let v: Value = resp.json().unwrap_or_else(|_| json!({}));
            Ok((code, v))
        }
        Err(e) => Err(format!("连不上服务端：{}", e)),
    }
}

/// 把服务端 token 写进 config.json 的 cloud 段（云同步直接复用）
fn bind_cloud(base: &str, name: &str, token: &str) {
    let mut c = crate::cfg::read();
    let mut j = if c.cloud.is_object() { c.cloud.clone() } else { json!({}) };
    j["baseUrl"] = json!(base);
    j["name"] = json!(name);
    j["token"] = json!(token);
    if j.get("lanIp").is_none() {
        j["lanIp"] = json!("");
    }
    c.cloud = j;
    let _ = crate::cfg::write(&c);
}

/* ---------------- 命令 ---------------- */

#[tauri::command]
pub fn acct_status() -> Value {
    let base = server_base().unwrap_or_default();
    ok(
        "就绪",
        json!({
            "ready": !base.is_empty(),
            "server": base,
            "tip": if base.is_empty() {
                "账号存在服务器上：请先在「设置 → 服务端」填写地址"
            } else {
                "账号、收藏、歌单、统计都存在服务器上，本机只做客户端"
            }
        }),
    )
}

#[tauri::command]
pub fn acct_list() -> Value {
    // 账号只登记在服务端，本机不再保存任何账号清单；
    // 这里只回报本机当前绑定的登录态（acct-token.json），换账号就各自登录一次。
    let mut names: Vec<Value> = Vec::new();
    if let Some((name, _tok, exp)) = token_read() {
        names.push(json!({ "name": name, "created": exp }));
    }
    ok("当前本机登录的账号", json!({ "users": names, "offline": false }))
}

#[tauri::command]
pub fn acct_register(name: String, pass: String) -> Value {
    let name = name.trim().to_string();
    let base = match server_base() {
        Some(b) => b,
        None => return err("请先在「设置 → 服务端」填写服务器地址"),
    };
    if name.chars().count() < 2 {
        return err("账号名至少 2 个字");
    }
    if pass.chars().count() < 6 {
        return err("密码至少 6 位");
    }
    match http_json("POST", &base, "/api/register", Some(json!({ "name": name, "pass": pass }))) {
        Ok((code, v)) if code == 200 && v.get("ok").and_then(|x| x.as_bool()).unwrap_or(false) => {
            if let Some(tok) = v.get("token").and_then(|x| x.as_str()) {
                bind_cloud(&base, &name, tok);
                token_write(&name, tok, 0);
            }
            ok("账号已创建（保存在服务器）", json!({ "name": name, "server": true }))
        }
        Ok((_, v)) => err(v.get("message").and_then(|x| x.as_str()).unwrap_or("注册失败")),
        Err(e) => err(&e),
    }
}

#[tauri::command]
pub fn acct_login(name: String, pass: String) -> Value {
    let name = name.trim().to_string();
    let base = match server_base() {
        Some(b) => b,
        None => return err("请先在「设置 → 服务端」填写服务器地址"),
    };
    let body = json!({ "name": name, "pass": pass });
    let resp = http_json("POST", &base, "/api/login", Some(body));
    match resp {
        Ok((code, v)) if code == 200 && v.get("token").is_some() => {
            let token = v.get("token").and_then(|x| x.as_str()).unwrap_or("").to_string();
            bind_cloud(&base, &name, &token);
            token_write(&name, &token, 0);
            ok("登录成功", json!({ "name": name, "token": token, "server": true, "data": {} }))
        }
        Ok((_, v)) => {
            let m = v
                .get("message")
                .and_then(|x| x.as_str())
                .unwrap_or("登录失败")
                .to_string();
            err(&m)
        }
        Err(e) => err(&e),
    }
}

/// 启动时用本机凭证自动登录（本机只存 token，业务数据从服务端拉）
#[tauri::command]
pub fn acct_boot() -> Value {
    let (name, token, _exp) = match token_read() {
        Some(t) => t,
        None => return err("没有缓存的登录状态"),
    };
    let base = match server_base() {
        Some(b) => b,
        None => return err("请先在「设置 → 服务端」填写服务器地址"),
    };
    // 用快照接口验证 token 是否还有效（顺带确认网络）
    let cli = match reqwest::blocking::Client::builder()
        .danger_accept_invalid_certs(true)
        .timeout(std::time::Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(e) => return err(&e.to_string()),
    };
    let r = cli
        .get(format!("{}/api/snapshot?songs=0&since=0", base))
        .bearer_auth(&token)
        .send();
    match r {
        Ok(x) if x.status().is_success() => {
            bind_cloud(&base, &name, &token);
            ok("已自动登录", json!({ "name": name, "token": token, "server": true, "data": {} }))
        }
        Ok(_) => {
            let _ = std::fs::remove_file(token_file());
            err("登录状态已失效，请重新登录")
        }
        Err(_) => ok("离线：先用缓存的登录状态", json!({ "name": name, "token": token, "offline": true, "data": {} })),
    }
}

/// 退出登录：删本机凭证，并让服务端 token 失效
#[tauri::command]
pub fn acct_forget(token: Option<String>) -> Value {
    let _ = std::fs::remove_file(token_file());
    if let Some(t) = token {
        let t = t.trim().to_string();
        if !t.is_empty() {
            if let Some(base) = server_base() {
                let _ = http_json("POST", &base, "/api/logout", Some(json!({ "token": t })));
            }
        }
    }
    ok("已退出登录", json!({}))
}

/// 保存：业务数据归服务端，这里只落本机的界面偏好
#[tauri::command]
pub fn acct_save(name: String, pass: String, token: Option<String>, data: Value) -> Value {
    let _ = (pass, token);
    let _ = name;
    if let Some(ui) = data.get("uiProfile") {
        if let Some(obj_in) = ui.as_object() {
            // 只把「账号级外观」合进本机 ui：整块替换会把 ui.dlyric（桌面歌词的坐标、
            // 开关、字号高亮透明度）一起冲掉 —— 那正是「点一下立即同步，歌词面板就复原」
            // 的原因。样式合进 ui.dlyric，uiAt 只允许变大。
            let mut c = crate::cfg::read();
            if !c.ui.is_object() {
                c.ui = json!({});
            }
            let obj = c.ui.as_object_mut().unwrap();
            for k in ["theme", "themeLight", "lyricColor", "lyricOnline", "gapless"] {
                if let Some(v) = obj_in.get(k) {
                    if !v.is_null() {
                        obj.insert(k.to_string(), v.clone());
                    }
                }
            }
            if let Some(st) = obj_in.get("dlyricStyle").and_then(|x| x.as_object()) {
                if !obj.get("dlyric").map(|d| d.is_object()).unwrap_or(false) {
                    obj.insert("dlyric".to_string(), json!({}));
                }
                let dm = obj.get_mut("dlyric").and_then(|d| d.as_object_mut());
                if let Some(dm) = dm {
                    for (k, v) in st.iter() {
                        if !v.is_null() {
                            dm.insert(k.clone(), v.clone());
                        }
                    }
                }
            }
            let incoming = obj_in.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
            let cur = obj.get("uiAt").and_then(|x| x.as_i64()).unwrap_or(0);
            if incoming > cur {
                obj.insert("uiAt".to_string(), json!(incoming));
            }
            let _ = crate::cfg::write(&c);
        }
    }
    ok("界面偏好已保存（收藏/歌单/统计由服务端保存）", json!({ "offline": false }))
}

#[allow(dead_code)]
fn _touch() {
    let _ = OnceLock::<u8>::new();
}
