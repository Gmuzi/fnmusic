use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::sync::OnceLock;

pub static CONFIG_PATH: OnceLock<PathBuf> = OnceLock::new();

pub fn init_path(dir: PathBuf) {
    let _ = std::fs::create_dir_all(&dir);
    let _ = CONFIG_PATH.set(dir.join("config.json"));
}

pub fn config_path() -> PathBuf {
    CONFIG_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| PathBuf::from("config.json"))
}

fn s(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Server {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub music_path: String,
    pub username: String,
    pub password: String,
    /// 仅当用户自填的 https 音源用自签证书、且明确勾选时才为 true。
    /// 默认 false，证书一律按系统根校验。
    pub allow_insecure: bool,
}

impl Server {
    pub fn from_value(v: &Value) -> Server {
        Server {
            id: s(v, "id"),
            name: s(v, "name"),
            base_url: s(v, "baseUrl").trim_end_matches('/').to_string(),
            music_path: s(v, "musicPath"),
            username: s(v, "username"),
            password: s(v, "password"),
            allow_insecure: v.get("allowInsecure").and_then(|x| x.as_bool()).unwrap_or(false),
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Cfg {
    pub servers: Vec<Value>,
    pub folders: Vec<Value>,
    pub ui: Value,
    pub name_fixes: Value,
    /// 服务端（8787）配置：{ baseUrl, name, token }
    pub cloud: Value,
}

/// 服务端（fnmusic-server）连接参数
#[derive(Clone, Debug, Default)]
pub struct Cloud {
    pub base_url: String,
    pub name: String,
    pub token: String,
    /// 可选：把域名直连到内网 IP（TLS 仍按域名校验），规避绕公网的往返延迟
    pub lan_ip: String,
}

impl Cloud {
    pub fn ready(&self) -> bool {
        !self.base_url.is_empty() && !self.token.is_empty()
    }
}

impl Cfg {
    pub fn cloud(&self) -> Option<Cloud> {
        let base = s(&self.cloud, "baseUrl").trim_end_matches('/').to_string();
        if base.is_empty() {
            return None;
        }
        Some(Cloud {
            base_url: base,
            name: s(&self.cloud, "name"),
            token: s(&self.cloud, "token"),
            lan_ip: s(&self.cloud, "lanIp"),
        })
    }

    pub fn server_list(&self) -> Vec<Server> {
        self.servers.iter().map(Server::from_value).collect()
    }

    /// 按 id 找音源。id 为空时退回第一台（兼容老数据不带 sid 的调用），
    /// 但 id 明确给了却找不到时返回 None —— 不能悄悄用第一台顶替，
    /// 否则删文件、取封面这类写操作会落到错误的机器上。
    pub fn find_server(&self, id: &str) -> Option<Server> {
        let list = self.server_list();
        if let Some(hit) = list.iter().find(|x| x.id == id) {
            return Some(hit.clone());
        }
        if id.trim().is_empty() {
            return list.first().cloned();
        }
        None
    }

    pub fn fix_of(&self, id: &str) -> Option<(String, String)> {
        let f = self.name_fixes.get(id)?;
        let title = s(f, "title");
        if title.is_empty() {
            return None;
        }
        Some((title, s(f, "artist")))
    }
}

pub fn read() -> Cfg {
    let p = config_path();
    let raw = std::fs::read_to_string(&p).unwrap_or_default();
    let parsed = if raw.trim().is_empty() {
        None
    } else {
        serde_json::from_str::<Cfg>(&raw).ok()
    };
    // 主文件读不出来（写到一半断电/杀进程把 JSON 截断了）就退回上一份备份，
    // 绝不静默返回默认值 —— 那等于把用户配好的音源、账号、主题全清空。
    let mut c = match parsed {
        Some(c) => c,
        None => {
            let bak = p.with_extension("json.bak");
            let alt = std::fs::read_to_string(&bak)
                .ok()
                .and_then(|t| serde_json::from_str::<Cfg>(&t).ok());
            match alt {
                Some(c) => {
                    crate::player::plog("CFG 主配置损坏，已从 config.json.bak 恢复");
                    // 立刻用恢复出来的内容覆盖主文件，避免下次启动又走一遍兜底
                    let _ = write(&c);
                    c
                }
                None => Cfg::default(),
            }
        }
    };
    if !c.ui.is_object() {
        c.ui = Value::Object(Default::default());
    }
    if !c.name_fixes.is_object() {
        c.name_fixes = Value::Object(Default::default());
    }
    c
}

/// 原子写：先写临时文件再 rename，最后留一份 .bak。
/// 直接 write 主文件时，只要写到一半进程被杀/断电，JSON 就变成半截，
/// 下次启动整份配置读失败 —— 用户看到的就是「音源、主题、桌面歌词设置全没了」。
pub fn write(cfg: &Cfg) -> Result<(), String> {
    let p = config_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("json.tmp");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        f.write_all(text.as_bytes()).map_err(|e| e.to_string())?;
        // flush + sync，保证 rename 之前数据真的落地
        let _ = f.flush();
        let _ = f.sync_all();
    }
    // 旧主文件先留一份备份（覆盖式），再 rename 覆盖主文件
    if p.exists() {
        let bak = p.with_extension("json.bak");
        let _ = std::fs::copy(&p, &bak);
    }
    match std::fs::rename(&tmp, &p) {
        Ok(_) => Ok(()),
        Err(_) => {
            // 某些情况下 rename 会失败（目标被占用），退化为直接覆盖
            std::fs::write(&p, text).map_err(|e| e.to_string())?;
            let _ = std::fs::remove_file(&tmp);
            Ok(())
        }
    }
}
