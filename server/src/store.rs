// FnMusic 服务端：唯一数据源（用户 / 曲库索引 / 歌单 / 收藏 / 播放进度 / 听歌次数）
// 客户端（Windows 桌面端、PWA）只做展示与播放，不持有独立数据库。
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::Mutex;

/// token 闲置多久作废（90 天）
const TOKEN_TTL_MS: i64 = 90 * 24 * 60 * 60 * 1000;

pub struct Store {
    pub db: Mutex<Connection>,
    /// 库文件路径，一次性收敛前做 VACUUM INTO 备份要用
    pub path: String,
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS users (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  name       TEXT NOT NULL UNIQUE,
  salt       TEXT NOT NULL,
  hash       TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS tokens (
  token      TEXT PRIMARY KEY,
  user_id    INTEGER NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0,
  last_seen  INTEGER NOT NULL DEFAULT 0
);

-- 曲库索引：由桌面端扫描 NAS 后推送（服务端不重复扫盘，单一扫描逻辑）
CREATE TABLE IF NOT EXISTS songs (
  id         TEXT PRIMARY KEY,
  title      TEXT NOT NULL DEFAULT '',
  artist     TEXT NOT NULL DEFAULT '',
  album      TEXT NOT NULL DEFAULT '',
  ext        TEXT NOT NULL DEFAULT '',
  size       INTEGER NOT NULL DEFAULT 0,
  folder     TEXT NOT NULL DEFAULT '',
  url        TEXT NOT NULL DEFAULT '',
  dur        REAL NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL DEFAULT 0,
  genre      TEXT NOT NULL DEFAULT '',
  yr         INTEGER NOT NULL DEFAULT 0,
  track      INTEGER NOT NULL DEFAULT 0,
  disc       INTEGER NOT NULL DEFAULT 0,
  lang       TEXT NOT NULL DEFAULT '',
  sr         INTEGER NOT NULL DEFAULT 0,
  bits       INTEGER NOT NULL DEFAULT 0,
  kbps       INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_songs_artist ON songs(artist);
CREATE INDEX IF NOT EXISTS idx_songs_album  ON songs(album);

CREATE TABLE IF NOT EXISTS favorites (
  user_id    INTEGER NOT NULL,
  song_id    TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, song_id)
);

-- 网络元数据缓存：歌手头像 / 专辑封面 / 歌手简介。
-- key 是归一化后的名字（小写、去空格与标点），local 是 covers 目录下的文件名。
-- ok=1 表示查到了；ok=0 表示查过但没命中，按 ts 过期后再试，避免每次都打外网。
CREATE TABLE IF NOT EXISTS meta_cache (
  kind       TEXT NOT NULL,
  key        TEXT NOT NULL,
  src_id     TEXT NOT NULL DEFAULT '',
  remote     TEXT NOT NULL DEFAULT '',
  local      TEXT NOT NULL DEFAULT '',
  descr      TEXT NOT NULL DEFAULT '',
  ok         INTEGER NOT NULL DEFAULT 0,
  ts         INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (kind, key)
);

-- 收藏歌手 / 收藏专辑：和歌曲收藏一样属于服务端唯一数据源
CREATE TABLE IF NOT EXISTS fav_artist (
  user_id    INTEGER NOT NULL,
  name       TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, name)
);
CREATE TABLE IF NOT EXISTS fav_album (
  user_id    INTEGER NOT NULL,
  artist     TEXT NOT NULL,
  album      TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, artist, album)
);

CREATE TABLE IF NOT EXISTS playlists (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  user_id    INTEGER NOT NULL,
  name       TEXT NOT NULL,
  created_at INTEGER NOT NULL DEFAULT 0,
  updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS playlist_songs (
  playlist_id INTEGER NOT NULL,
  song_id     TEXT NOT NULL,
  pos         INTEGER NOT NULL DEFAULT 0,
  added_at    INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (playlist_id, song_id)
);

-- 播放进度：多端冲突以 at（毫秒时间戳）较新者为准
CREATE TABLE IF NOT EXISTS progress (
  user_id  INTEGER NOT NULL,
  song_id  TEXT NOT NULL,
  pos_ms   INTEGER NOT NULL DEFAULT 0,
  at       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, song_id)
);

-- 听歌次数：song + day + device 三元组，同键取最大值，跨设备再求和
-- title / artist 是冗余兜底：曲目被移出曲库后，统计页还能显示「《x》某人 · 已不在曲库」
CREATE TABLE IF NOT EXISTS play_counts (
  song_id   TEXT NOT NULL,
  day       TEXT NOT NULL DEFAULT '',
  device_id TEXT NOT NULL DEFAULT '',
  cnt       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (song_id, day, device_id)
);

CREATE TABLE IF NOT EXISTS devices (
  id       TEXT PRIMARY KEY,
  user_id  INTEGER NOT NULL,
  name     TEXT NOT NULL DEFAULT '',
  last_seen INTEGER NOT NULL DEFAULT 0
);

-- 界面偏好（主题/歌词配色/音质…）：一个用户一份 JSON，多端以此为准
CREATE TABLE IF NOT EXISTS prefs (
  user_id INTEGER PRIMARY KEY,
  json    TEXT NOT NULL DEFAULT '{}',
  at      INTEGER NOT NULL DEFAULT 0
);

-- 听歌统计的秒数明细（今日/近7天/累计、最常听歌手/歌）。
-- 注意：这里和 play_counts 是两回事 —— play_counts 记「次数」，这张表记「时长」。
-- 以前时长只活在本机 localStorage，启动一清就永久丢，所以必须有一份在服务端。
CREATE TABLE IF NOT EXISTS stats_blob (
  user_id INTEGER PRIMARY KEY,
  json    TEXT NOT NULL DEFAULT '{}',
  at      INTEGER NOT NULL DEFAULT 0
);

-- 播放现场：队列、当前第几首、播到几分几秒、播放模式。
-- 跟账号走，不跟浏览器走 —— iOS 上「主屏 App」和 Safari 是两个独立存储容器，
-- localStorage 互不相通；只存本机的话，一端播到一半、另一端打开就是空白。
-- 冲突用 client_ts 做 last-write-wins，谁的时间戳新用谁。
CREATE TABLE IF NOT EXISTS session (
  user_id   INTEGER PRIMARY KEY,
  json      TEXT NOT NULL DEFAULT '{}',
  client_ts INTEGER NOT NULL DEFAULT 0,
  device    TEXT NOT NULL DEFAULT '',
  at        INTEGER NOT NULL DEFAULT 0
);

-- 一次「收听」只记一次：play_id 在切歌/从头重播时换新，接管时沿用。
-- 有这张表，多端接来接管去也不会把同一首歌两次计入。
CREATE TABLE IF NOT EXISTS play_marks (
  user_id INTEGER NOT NULL,
  play_id TEXT NOT NULL,
  song_id TEXT NOT NULL DEFAULT '',
  at      INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, play_id)
);

-- 服务端自己按「设备+天+歌」数的绝对值。
-- 客户端上报的是同一个口径的绝对值（MAX 幂等），所以两边只取大，不会相加。
CREATE TABLE IF NOT EXISTS play_day (
  user_id   INTEGER NOT NULL,
  device_id TEXT NOT NULL,
  day       TEXT NOT NULL,
  song_id   TEXT NOT NULL,
  cnt       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (user_id, device_id, day, song_id)
);
"#;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 北京时间的日期串（YYYY-MM-DD）。服务端容器多半跑 UTC，直接用 UTC 日期会让
/// 晚上 8 点后的收听算到"昨天"，所以固定 +8 小时再折算。
fn day_str_cst(ms: i64) -> String {
    let days = (ms + 8 * 3600 * 1000).div_euclid(86_400_000);
    // days -> 公历（Howard Hinnant 的 civil_from_days）
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{:04}-{:02}-{:02}", y, m, d)
}

/// 一次收听的标识：同一首歌里只有「换曲」或「从头重播」才换新，
/// 接管（同一首、位置又不是从头）必须沿用，否则接管方会再记一次。
fn play_id_for(song: &str, now: i64) -> String {
    format!("{}-{}", song, now)
}

/// 统计明细的递归合并：对象逐键合并，数字取大，其它类型以新来的为准。
/// 秒数、次数这类累计值都是单调增的，取大即幂等；重复上报不会把数刷大，也不会被旧值顶回去。
fn merge_max(dst: &mut Value, src: &Value) {
    match (&mut *dst, src) {
        (Value::Object(d), Value::Object(s)) => {
            for (k, v) in s {
                match d.get_mut(k) {
                    Some(slot) => merge_max(slot, v),
                    None => {
                        d.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (Value::Number(dn), Value::Number(sn)) => {
            let d = dn.as_f64().unwrap_or(0.0);
            let s = sn.as_f64().unwrap_or(0.0);
            if s > d {
                let sn = sn.clone();
                *dst = Value::Number(sn);
            }
        }
        _ => {
            if !src.is_null() {
                let s = src.clone();
                *dst = s;
            }
        }
    }
}

fn hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{:02x}", x));
    }
    s
}

fn rand_hex(n: usize) -> String {
    use rand::RngCore;
    let mut buf = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut buf);
    hex(&buf)
}

fn hash_pw(pw: &str, salt_hex: &str) -> String {
    let salt = hex_to_bytes(salt_hex);
    let mut out = [0u8; 32];
    pbkdf2::pbkdf2_hmac::<sha2::Sha256>(pw.as_bytes(), &salt, 60_000, &mut out);
    hex(&out)
}

fn hex_to_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len() / 2);
    let mut i = 0;
    while i + 1 < b.len() {
        let hi = (b[i] as char).to_digit(16).unwrap_or(0) as u8;
        let lo = (b[i + 1] as char).to_digit(16).unwrap_or(0) as u8;
        out.push((hi << 4) | lo);
        i += 2;
    }
    out
}

impl Store {
    pub fn open(path: &str) -> rusqlite::Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.execute_batch(SCHEMA)?;
        // 增量迁移：老库的 play_counts 没有 title/artist，补上（不影响已有行，值为空串）
        let has_title: bool = conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('play_counts') WHERE name='title'")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
            .map(|n| n > 0)
            .unwrap_or(false);
        if !has_title {
            let _ = conn.execute("ALTER TABLE play_counts ADD COLUMN title TEXT NOT NULL DEFAULT ''", []);
            let _ = conn.execute("ALTER TABLE play_counts ADD COLUMN artist TEXT NOT NULL DEFAULT ''", []);
        }
        // 增量迁移（方案 A）：播放现场从「快照 + LWW」升级为「锚点 + owner」，
        // v2 一列装锚点 JSON；老的 json/client_ts/device 列保持原样做兼容读取。
        let has_v2: bool = conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('session') WHERE name='v2'")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
            .map(|n| n > 0)
            .unwrap_or(false);
        if !has_v2 {
            let _ = conn.execute("ALTER TABLE session ADD COLUMN v2 TEXT NOT NULL DEFAULT ''", []);
        }
        // 曲库标签扩展：风格/年代/曲序/碟号/语种 + 采样率/位深/码率。
        // 老库只补空列，值要等下一次扫库才有（扫库会整行覆盖）。
        let has_genre: bool = conn
            .prepare("SELECT COUNT(*) FROM pragma_table_info('songs') WHERE name='genre'")
            .and_then(|mut s| s.query_row([], |r| r.get::<_, i64>(0)))
            .map(|n| n > 0)
            .unwrap_or(false);
        if !has_genre {
            for col in [
                "genre TEXT NOT NULL DEFAULT ''",
                "yr INTEGER NOT NULL DEFAULT 0",
                "track INTEGER NOT NULL DEFAULT 0",
                "disc INTEGER NOT NULL DEFAULT 0",
                "lang TEXT NOT NULL DEFAULT ''",
                "sr INTEGER NOT NULL DEFAULT 0",
                "bits INTEGER NOT NULL DEFAULT 0",
                "kbps INTEGER NOT NULL DEFAULT 0",
            ] {
                let _ = conn.execute(&format!("ALTER TABLE songs ADD COLUMN {}", col), []);
            }
        }
        // legacy 通道用量埋点：连续 7 天零请求即可删通道，硬上限 3 个月
        let _ = conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS legacy_hits (
               id INTEGER PRIMARY KEY AUTOINCREMENT,
               path TEXT NOT NULL DEFAULT '',
               device TEXT NOT NULL DEFAULT '',
               ua TEXT NOT NULL DEFAULT '',
               ts INTEGER NOT NULL DEFAULT 0
             );
             CREATE INDEX IF NOT EXISTS idx_legacy_hits_ts ON legacy_hits(ts);
             CREATE TABLE IF NOT EXISTS device_profiles (
               device_id TEXT PRIMARY KEY,
               latency_ms INTEGER NOT NULL DEFAULT 35,
               startup_ms INTEGER NOT NULL DEFAULT 350,
               updated_at INTEGER NOT NULL DEFAULT 0
             );",
        );
        Ok(Store { db: Mutex::new(conn), path: path.to_string() })
    }

    /// 把在线音源的历史 id（kw_MUSIC_xxx / tx_xxx）改写成 online:<源>:<id>，
    /// 与本地 md5 id 彻底分开；只动 play_counts，且幂等（改过一次就不会再命中）。
    /// 迁移前把整库备份一份到 <db>.bak-onlineid，出问题能退。
    pub fn migrate_online_ids(&self, db_path: &str) -> usize {
        let (a, b): (i64, i64) = {
            let c = self.db.lock().unwrap();
            let a: i64 = c
                .query_row("SELECT COUNT(*) FROM play_counts WHERE song_id LIKE 'kw\\_MUSIC\\_%' ESCAPE '\\'", [], |r| r.get(0))
                .unwrap_or(0);
            let b: i64 = c
                .query_row("SELECT COUNT(*) FROM play_counts WHERE song_id LIKE 'tx\\_%' ESCAPE '\\' AND song_id NOT LIKE 'online:%'", [], |r| r.get(0))
                .unwrap_or(0);
            (a, b)
        };
        let total = (a + b) as usize;
        if total == 0 {
            return 0;
        }
        // 备份（WAL 模式下用 VACUUM INTO 才拿得到一致快照；失败就跳过备份但继续）
        let bak = format!("{}.bak-onlineid", db_path);
        if !std::path::Path::new(&bak).exists() {
            let c = self.db.lock().unwrap();
            let _ = c.execute(&format!("VACUUM INTO '{}'", bak.replace('\'', "''")), []);
        }
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "UPDATE play_counts SET song_id='online:kw:' || substr(song_id, 10)
             WHERE song_id LIKE 'kw\\_MUSIC\\_%' ESCAPE '\\'",
            [],
        );
        let _ = c.execute(
            "UPDATE play_counts SET song_id='online:tx:' || substr(song_id, 4)
             WHERE song_id LIKE 'tx\\_%' ESCAPE '\\' AND song_id NOT LIKE 'online:%'",
            [],
        );
        total
    }

    /// 对账：play_counts 里找不到对应 songs 行的 id 有几个（扫描后必须不增长）
    pub fn orphan_count(&self) -> i64 {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT COUNT(DISTINCT p.song_id) FROM play_counts p
             LEFT JOIN songs s ON s.id = p.song_id WHERE s.id IS NULL",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0)
    }

    /* ---------------- 账号 ---------------- */

    pub fn user_count(&self) -> i64 {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM users", [], |r| r.get(0)).unwrap_or(0)
    }

    pub fn user_create(&self, name: &str, pw: &str) -> Result<i64, String> {
        if name.trim().len() < 2 || pw.len() < 6 {
            return Err("用户名至少 2 个字符，密码至少 6 位".into());
        }
        let salt = rand_hex(16);
        let hash = hash_pw(pw, &salt);
        let c = self.db.lock().unwrap();
        c.execute(
            "INSERT INTO users(name,salt,hash,created_at) VALUES(?,?,?,?)",
            params![name.trim(), salt, hash, now_ms()],
        )
        .map_err(|e| {
            if e.to_string().contains("UNIQUE") {
                "用户名已存在".to_string()
            } else {
                e.to_string()
            }
        })?;
        Ok(c.last_insert_rowid())
    }

    /// 只查用户是否存在（登录失败时区分「用户名不存在」与「密码不对」，仅用于日志）
    pub fn user_exists(&self, name: &str) -> Option<bool> {
        let c = self.db.lock().unwrap();
        let n: i64 = c
            .query_row(
                "SELECT COUNT(1) FROM users WHERE name=?",
                params![name.trim()],
                |r| r.get(0),
            )
            .unwrap_or(0);
        Some(n > 0)
    }

    pub fn user_auth(&self, name: &str, pw: &str) -> Option<i64> {
        let c = self.db.lock().unwrap();
        let row: Option<(i64, String, String)> = c
            .query_row("SELECT id,salt,hash FROM users WHERE name=?", params![name.trim()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })
            .optional()
            .ok()?;
        let (id, salt, hash) = row?;
        if hash_pw(pw, &salt) == hash {
            Some(id)
        } else {
            None
        }
    }

    /// token 落库只存 SHA-256，库被拖走也拿不到可用的凭据
    fn token_hash(tok: &str) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(tok.as_bytes());
        format!("{:x}", h.finalize())
    }

    pub fn token_issue(&self, uid: i64) -> String {
        let tok = rand_hex(24);
        let h = Self::token_hash(&tok);
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO tokens(token,user_id,created_at,last_seen) VALUES(?,?,?,?)",
            params![h, uid, now_ms(), now_ms()],
        );
        tok
    }

    pub fn token_user(&self, tok: &str) -> Option<i64> {
        if tok.trim().is_empty() {
            return None;
        }
        let h = Self::token_hash(tok);
        let c = self.db.lock().unwrap();
        let row: Option<(i64, i64)> = c
            .query_row(
                "SELECT user_id,last_seen FROM tokens WHERE token IN (?1,?2)",
                params![h, tok],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .ok()?;
        let (uid, seen) = row?;
        // 长期没用就作废，不再永久有效
        if now_ms().saturating_sub(seen) > TOKEN_TTL_MS {
            let _ = c.execute("DELETE FROM tokens WHERE token IN (?1,?2)", params![h, tok]);
            return None;
        }
        // 老版本存的是明文 token：命中后顺手升级成哈希
        if tok == h {
            let _ = c.execute("UPDATE tokens SET last_seen=? WHERE token=?", params![now_ms(), h]);
        } else {
            let _ = c.execute(
                "UPDATE tokens SET token=?1, last_seen=?2 WHERE token=?3",
                params![h, now_ms(), tok],
            );
        }
        Some(uid)
    }

    /// 登出：真的把 token 从库里删掉，而不是只校验一下
    pub fn token_revoke(&self, tok: &str) -> bool {
        if tok.trim().is_empty() {
            return false;
        }
        let h = Self::token_hash(tok);
        let c = self.db.lock().unwrap();
        c.execute("DELETE FROM tokens WHERE token IN (?1,?2)", params![h, tok])
            .map(|n| n > 0)
            .unwrap_or(false)
    }

    /* ---------------- 曲库索引 ---------------- */

    pub fn songs_sync(&self, songs: &[Value]) -> usize {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction().unwrap();
        let mut n = 0;
        {
            let mut st = tx
                .prepare(
                    "INSERT INTO songs(id,title,artist,album,ext,size,folder,url,dur,updated_at,
                                       genre,yr,track,disc,lang,sr,bits,kbps)
                     VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
                     ON CONFLICT(id) DO UPDATE SET
                       title=excluded.title, artist=excluded.artist, album=excluded.album,
                       ext=excluded.ext, size=excluded.size, folder=excluded.folder,
                       url=excluded.url, dur=excluded.dur, updated_at=excluded.updated_at,
                       genre=excluded.genre, yr=excluded.yr, track=excluded.track,
                       disc=excluded.disc, lang=excluded.lang, sr=excluded.sr,
                       bits=excluded.bits, kbps=excluded.kbps",
                )
                .unwrap();
            let at = now_ms();
            for s in songs {
                let g = |k: &str| s.get(k).cloned().unwrap_or(Value::Null);
                let id = s.get("id").and_then(|v| v.as_str()).unwrap_or("");
                if id.is_empty() {
                    continue;
                }
                let dur = s.get("dur").and_then(|v| v.as_f64()).unwrap_or(0.0);
                let _ = st.execute(params![
                    id,
                    g("title").as_str().unwrap_or(""),
                    g("artist").as_str().unwrap_or(""),
                    g("album").as_str().unwrap_or(""),
                    g("ext").as_str().unwrap_or(""),
                    s.get("size").and_then(|v| v.as_i64()).unwrap_or(0),
                    g("folder").as_str().unwrap_or(""),
                    g("url").as_str().unwrap_or(""),
                    dur,
                    at,
                    g("genre").as_str().unwrap_or(""),
                    s.get("year").and_then(|v| v.as_i64()).unwrap_or(0),
                    s.get("track").and_then(|v| v.as_i64()).unwrap_or(0),
                    s.get("disc").and_then(|v| v.as_i64()).unwrap_or(0),
                    g("lang").as_str().unwrap_or(""),
                    s.get("sr").and_then(|v| v.as_i64()).unwrap_or(0),
                    s.get("bits").and_then(|v| v.as_i64()).unwrap_or(0),
                    s.get("kbps").and_then(|v| v.as_i64()).unwrap_or(0)
                ]);
                n += 1;
            }
        }
        tx.commit().ok();
        n
    }

    /// 曲库对账：把「这次扫描里没有出现」的歌删掉，连带清掉指向它的收藏/歌单条目/播放进度。
    /// 只给本地目录的**全量**扫描用 —— 扫描结果就是真相。play_counts 故意不动：
    /// 那张表冗余存了 title/artist，专门用来显示「已不在曲库」的历史统计。
    /// 调用方必须先确认 keep 非空且数量没有异常骤降，避免 NAS 挂载掉线时把整库清空。
    pub fn songs_prune(&self, keep: &[String]) -> usize {
        if keep.is_empty() {
            return 0;
        }
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction().unwrap();
        let _ = tx.execute("CREATE TEMP TABLE IF NOT EXISTS _keep(id TEXT PRIMARY KEY)", []);
        let _ = tx.execute("DELETE FROM _keep", []);
        {
            let mut st = match tx.prepare("INSERT OR IGNORE INTO _keep(id) VALUES(?)") {
                Ok(st) => st,
                Err(_) => return 0,
            };
            for id in keep {
                let _ = st.execute(params![id]);
            }
        }
        for sql in [
            "DELETE FROM favorites      WHERE song_id NOT IN (SELECT id FROM _keep)",
            "DELETE FROM playlist_songs WHERE song_id NOT IN (SELECT id FROM _keep)",
            "DELETE FROM progress       WHERE song_id NOT IN (SELECT id FROM _keep)",
        ] {
            let _ = tx.execute(sql, []);
        }
        let removed = tx
            .execute("DELETE FROM songs WHERE id NOT IN (SELECT id FROM _keep)", [])
            .unwrap_or(0);
        tx.commit().ok();
        removed
    }

    pub fn songs_count(&self) -> i64 {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT COUNT(*) FROM songs", [], |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn songs_all(&self, q: Option<String>, limit: i64) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let like = format!("%{}%", q.unwrap_or_default());
        let mut st = c
            .prepare(
                "SELECT id,title,artist,album,ext,size,folder,url,dur,
                        genre,yr,track,disc,lang,sr,bits,kbps FROM songs
                 WHERE (?1='%%' OR title LIKE ?1 OR artist LIKE ?1 OR album LIKE ?1)
                 ORDER BY artist, album, title LIMIT ?2",
            )
            .unwrap();
        let rows = st
            .query_map(params![like, limit], |r| {
                Ok(json!({
                    "id": r.get::<_, String>(0)?,
                    "title": r.get::<_, String>(1)?,
                    "artist": r.get::<_, String>(2)?,
                    "album": r.get::<_, String>(3)?,
                    "ext": r.get::<_, String>(4)?,
                    "size": r.get::<_, i64>(5)?,
                    "folder": r.get::<_, String>(6)?,
                    "url": r.get::<_, String>(7)?,
                    "dur": r.get::<_, f64>(8)?,
                    "genre": r.get::<_, String>(9)?,
                    "year": r.get::<_, i64>(10)?,
                    "track": r.get::<_, i64>(11)?,
                    "disc": r.get::<_, i64>(12)?,
                    "lang": r.get::<_, String>(13)?,
                    "sr": r.get::<_, i64>(14)?,
                    "bits": r.get::<_, i64>(15)?,
                    "kbps": r.get::<_, i64>(16)?,
                }))
            })
            .unwrap();
        rows.filter_map(|x| x.ok()).collect()
    }

    pub fn song_get(&self, id: &str) -> Option<(String, String)> {
        let c = self.db.lock().unwrap();
        c.query_row("SELECT url,ext FROM songs WHERE id=?", params![id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .optional()
        .ok()?
    }

    /* ---------------- 收藏 / 歌单 ---------------- */

    pub fn fav_set(&self, uid: i64, song: &str, on: bool) {
        let c = self.db.lock().unwrap();
        if on {
            let _ = c.execute(
                "INSERT OR IGNORE INTO favorites(user_id,song_id,created_at) VALUES(?,?,?)",
                params![uid, song, now_ms()],
            );
        } else {
            let _ = c.execute("DELETE FROM favorites WHERE user_id=? AND song_id=?", params![uid, song]);
        }
    }

    pub fn fav_all(&self, uid: i64) -> Vec<String> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare("SELECT song_id FROM favorites WHERE user_id=? ORDER BY created_at DESC")
            .unwrap();
        st.query_map(params![uid], |r| r.get::<_, String>(0))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect()
    }

    /* ---------------- 歌手 / 专辑 / 风格 聚合（只读曲库） ---------------- */

    /// 歌手列表：名字、曲数、专辑数
    pub fn artists_all(&self) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT artist, COUNT(*) n, COUNT(DISTINCT album) alb FROM songs
                 WHERE TRIM(artist)<>'' GROUP BY artist ORDER BY artist",
            )
            .unwrap();
        let rows = st
            .query_map([], |r| {
                Ok(json!({
                    "name": r.get::<_, String>(0)?,
                    "n": r.get::<_, i64>(1)?,
                    "albums": r.get::<_, i64>(2)?,
                }))
            })
            .unwrap();
        rows.filter_map(|x| x.ok()).collect()
    }

    /// 某个歌手的全部歌曲（按专辑、曲序排）
    pub fn artist_songs(&self, name: &str) -> Vec<Value> {
        self.song_rows(
            "WHERE artist=?1 ORDER BY album, track, title",
            params![name],
        )
    }

    /// 专辑列表：专辑名、歌手、曲数、年份、语种
    pub fn albums_all(&self) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT album, artist, COUNT(*) n, MAX(yr) yr, MAX(lang) lang
                 FROM songs WHERE TRIM(album)<>'' GROUP BY album, artist ORDER BY album",
            )
            .unwrap();
        let rows = st
            .query_map([], |r| {
                Ok(json!({
                    "album": r.get::<_, String>(0)?,
                    "artist": r.get::<_, String>(1)?,
                    "n": r.get::<_, i64>(2)?,
                    "year": r.get::<_, i64>(3)?,
                    "lang": r.get::<_, String>(4)?,
                }))
            })
            .unwrap();
        rows.filter_map(|x| x.ok()).collect()
    }

    pub fn album_songs(&self, artist: &str, album: &str) -> Vec<Value> {
        self.song_rows(
            "WHERE artist=?1 AND album=?2 ORDER BY disc, track, title",
            params![artist, album],
        )
    }

    /// 风格列表（含 artist 去重计数）。空 genre 归到「未标注」
    pub fn genres_all(&self) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT CASE WHEN TRIM(genre)='' THEN '' ELSE genre END g,
                        COUNT(*) n, COUNT(DISTINCT artist) ar
                 FROM songs GROUP BY g ORDER BY n DESC",
            )
            .unwrap();
        st.query_map([], |r| {
            Ok(json!({
                "name": r.get::<_, String>(0)?,
                "n": r.get::<_, i64>(1)?,
                "artists": r.get::<_, i64>(2)?,
            }))
        })
        .unwrap()
        .filter_map(|x| x.ok())
        .collect()
    }

    pub fn genre_songs(&self, g: &str) -> Vec<Value> {
        if g.is_empty() {
            self.song_rows("WHERE TRIM(genre)='' ORDER BY artist, album, track", params![])
        } else {
            self.song_rows("WHERE genre=?1 ORDER BY artist, album, track", params![g])
        }
    }

    /// 歌曲行统一出口：字段顺序与 songs_all 保持一致，前端只写一套渲染
    fn song_rows(&self, tail: &str, p: impl rusqlite::Params) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let sql = format!(
            "SELECT id,title,artist,album,ext,size,folder,url,dur,
                    genre,yr,track,disc,lang,sr,bits,kbps FROM songs {}",
            tail
        );
        let mut st = match c.prepare(&sql) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let map = st.query_map(p, |r| {
            Ok(json!({
                "id": r.get::<_, String>(0)?,
                "title": r.get::<_, String>(1)?,
                "artist": r.get::<_, String>(2)?,
                "album": r.get::<_, String>(3)?,
                "ext": r.get::<_, String>(4)?,
                "size": r.get::<_, i64>(5)?,
                "folder": r.get::<_, String>(6)?,
                "url": r.get::<_, String>(7)?,
                "dur": r.get::<_, f64>(8)?,
                "genre": r.get::<_, String>(9)?,
                "year": r.get::<_, i64>(10)?,
                "track": r.get::<_, i64>(11)?,
                "disc": r.get::<_, i64>(12)?,
                "lang": r.get::<_, String>(13)?,
                "sr": r.get::<_, i64>(14)?,
                "bits": r.get::<_, i64>(15)?,
                "kbps": r.get::<_, i64>(16)?,
            }))
        });
        match map {
            Ok(rows) => rows.filter_map(|x| x.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    /* ---------------- 网络元数据缓存 ---------------- */

    /// 取一条缓存：(src_id, remote, local, descr, ok, ts)。没查过返回 None
    pub fn meta_get(&self, kind: &str, key: &str) -> Option<(String, String, String, String, bool, i64)> {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT src_id,remote,local,descr,ok,ts FROM meta_cache WHERE kind=? AND key=?",
            params![kind, key],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)? != 0,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .optional()
        .unwrap_or(None)
    }

    pub fn meta_put(
        &self,
        kind: &str,
        key: &str,
        src_id: &str,
        remote: &str,
        local: &str,
        descr: &str,
        ok: bool,
    ) {
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO meta_cache(kind,key,src_id,remote,local,descr,ok,ts) VALUES(?,?,?,?,?,?,?,?)
             ON CONFLICT(kind,key) DO UPDATE SET
               src_id=excluded.src_id, remote=excluded.remote, local=excluded.local,
               descr=excluded.descr, ok=excluded.ok, ts=excluded.ts",
            params![kind, key, src_id, remote, local, descr, if ok { 1 } else { 0 }, now_ms()],
        );
    }

    /// 整类取出，列表页一次查完，避免 355 次单查
    pub fn meta_map(&self, kind: &str) -> std::collections::HashMap<String, (String, bool)> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare("SELECT key,local,ok FROM meta_cache WHERE kind=?") {
            Ok(s) => s,
            Err(_) => return std::collections::HashMap::new(),
        };
        let rows = st.query_map(params![kind], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0),
            ))
        });
        match rows {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(_) => std::collections::HashMap::new(),
        }
    }

    /* ---------------- 收藏歌手 / 收藏专辑 ---------------- */

    pub fn fav_artist_set(&self, uid: i64, name: &str, on: bool) {
        let c = self.db.lock().unwrap();
        if on {
            let _ = c.execute(
                "INSERT OR IGNORE INTO fav_artist(user_id,name,created_at) VALUES(?,?,?)",
                params![uid, name, now_ms()],
            );
        } else {
            let _ = c.execute("DELETE FROM fav_artist WHERE user_id=? AND name=?", params![uid, name]);
        }
    }

    pub fn fav_artists(&self, uid: i64) -> Vec<String> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare("SELECT name FROM fav_artist WHERE user_id=? ORDER BY created_at DESC") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = st.query_map(params![uid], |r| r.get::<_, String>(0));
        match rows {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn fav_album_set(&self, uid: i64, artist: &str, album: &str, on: bool) {
        let c = self.db.lock().unwrap();
        if on {
            let _ = c.execute(
                "INSERT OR IGNORE INTO fav_album(user_id,artist,album,created_at) VALUES(?,?,?,?)",
                params![uid, artist, album, now_ms()],
            );
        } else {
            let _ = c.execute(
                "DELETE FROM fav_album WHERE user_id=? AND artist=? AND album=?",
                params![uid, artist, album],
            );
        }
    }

    pub fn fav_albums(&self, uid: i64) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare("SELECT artist,album FROM fav_album WHERE user_id=? ORDER BY created_at DESC") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        let rows = st.query_map(params![uid], |r| {
            Ok(json!({"artist": r.get::<_, String>(0)?, "album": r.get::<_, String>(1)?}))
        });
        match rows {
            Ok(it) => it.filter_map(|x| x.ok()).collect(),
            Err(_) => Vec::new(),
        }
    }

    pub fn playlist_create(&self, uid: i64, name: &str) -> i64 {
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO playlists(user_id,name,created_at,updated_at) VALUES(?,?,?,?)",
            params![uid, name, now_ms(), now_ms()],
        );
        c.last_insert_rowid()
    }

    pub fn playlist_add(&self, uid: i64, pid: i64, song: &str, pos: i64) -> bool {
        let c = self.db.lock().unwrap();
        let own: Option<i64> = c
            .query_row("SELECT user_id FROM playlists WHERE id=?", params![pid], |r| r.get(0))
            .optional()
            .unwrap_or(None);
        if own != Some(uid) {
            return false;
        }
        let _ = c.execute(
            "INSERT OR REPLACE INTO playlist_songs(playlist_id,song_id,pos,added_at) VALUES(?,?,?,?)",
            params![pid, song, pos, now_ms()],
        );
        let _ = c.execute("UPDATE playlists SET updated_at=? WHERE id=?", params![now_ms(), pid]);
        true
    }

    fn owns_playlist(c: &Connection, uid: i64, pid: i64) -> bool {
        let own: Option<i64> = c
            .query_row("SELECT user_id FROM playlists WHERE id=?", params![pid], |r| r.get(0))
            .optional()
            .unwrap_or(None);
        own == Some(uid)
    }

    pub fn playlist_rename(&self, uid: i64, pid: i64, name: &str) -> bool {
        let c = self.db.lock().unwrap();
        if !Self::owns_playlist(&c, uid, pid) {
            return false;
        }
        let _ = c.execute(
            "UPDATE playlists SET name=?, updated_at=? WHERE id=?",
            params![name, now_ms(), pid],
        );
        true
    }

    pub fn playlist_remove_song(&self, uid: i64, pid: i64, song: &str) -> bool {
        let c = self.db.lock().unwrap();
        if !Self::owns_playlist(&c, uid, pid) {
            return false;
        }
        let _ = c.execute(
            "DELETE FROM playlist_songs WHERE playlist_id=? AND song_id=?",
            params![pid, song],
        );
        let _ = c.execute("UPDATE playlists SET updated_at=? WHERE id=?", params![now_ms(), pid]);
        true
    }

    pub fn playlist_delete(&self, uid: i64, pid: i64) -> bool {
        let c = self.db.lock().unwrap();
        if !Self::owns_playlist(&c, uid, pid) {
            return false;
        }
        let _ = c.execute("DELETE FROM playlist_songs WHERE playlist_id=?", params![pid]);
        let _ = c.execute("DELETE FROM playlists WHERE id=?", params![pid]);
        true
    }

    /// 一次性写入整张歌单顺序（桌面端「同步歌单」用）：先清空再按顺序插入
    pub fn playlist_replace(&self, uid: i64, pid: i64, songs: &[String]) -> bool {
        let mut c = self.db.lock().unwrap();
        if !Self::owns_playlist(&c, uid, pid) {
            return false;
        }
        let tx = c.transaction().unwrap();
        let _ = tx.execute("DELETE FROM playlist_songs WHERE playlist_id=?", params![pid]);
        {
            let mut st = tx
                .prepare("INSERT OR REPLACE INTO playlist_songs(playlist_id,song_id,pos,added_at) VALUES(?,?,?,?)")
                .unwrap();
            for (i, s) in songs.iter().enumerate() {
                if s.trim().is_empty() {
                    continue;
                }
                let _ = st.execute(params![pid, s, i as i64, now_ms()]);
            }
        }
        let _ = tx.execute("UPDATE playlists SET updated_at=? WHERE id=?", params![now_ms(), pid]);
        tx.commit().ok();
        true
    }

    /// 按名称找歌单（客户端本地 id 与服务端 id 不必相同，靠名字对齐）
    #[allow(dead_code)]
    pub fn playlist_find_by_name(&self, uid: i64, name: &str) -> Option<i64> {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT id FROM playlists WHERE user_id=? AND name=? ORDER BY id LIMIT 1",
            params![uid, name],
            |r| r.get(0),
        )
        .optional()
        .unwrap_or(None)
    }

    pub fn playlists_all(&self, uid: i64) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare("SELECT id,name,updated_at FROM playlists WHERE user_id=? ORDER BY id")
            .unwrap();
        let heads: Vec<(i64, String, i64)> = st
            .query_map(params![uid], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .unwrap()
            .filter_map(|x| x.ok())
            .collect();
        let mut out = Vec::new();
        for (id, name, at) in heads {
            let mut s2 = c
                .prepare("SELECT song_id FROM playlist_songs WHERE playlist_id=? ORDER BY pos,added_at")
                .unwrap();
            let songs: Vec<String> = s2
                .query_map(params![id], |r| r.get::<_, String>(0))
                .unwrap()
                .filter_map(|x| x.ok())
                .collect();
            out.push(json!({"id": id, "name": name, "updatedAt": at, "songs": songs}));
        }
        out
    }

    /* ---------------- 播放进度 ---------------- */

    pub fn progress_put(&self, uid: i64, song: &str, pos: i64, at: i64) -> bool {
        let c = self.db.lock().unwrap();
        let cur: Option<(i64, i64)> = c
            .query_row(
                "SELECT pos_ms,at FROM progress WHERE user_id=? AND song_id=?",
                params![uid, song],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .unwrap_or(None);
        // 时间戳较新者胜；相等则以刚提交的为准
        if let Some((_, cat)) = cur {
            if at < cat {
                return false;
            }
        }
        let _ = c.execute(
            "INSERT INTO progress(user_id,song_id,pos_ms,at) VALUES(?,?,?,?)
             ON CONFLICT(user_id,song_id) DO UPDATE SET pos_ms=excluded.pos_ms, at=excluded.at",
            params![uid, song, pos, at],
        );
        true
    }

    pub fn progress_all(&self, uid: i64, since: i64) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare("SELECT song_id,pos_ms,at FROM progress WHERE user_id=? AND at>=? ORDER BY at DESC")
            .unwrap();
        st.query_map(params![uid, since], |r| {
            Ok(json!({
                "song_id": r.get::<_, String>(0)?,
                "pos_ms": r.get::<_, i64>(1)?,
                "at": r.get::<_, i64>(2)?,
            }))
        })
        .unwrap()
        .filter_map(|x| x.ok())
        .collect()
    }

    /// 清空该用户的播放进度（= 清空最近播放），各端刷新后自然同步
    pub fn progress_clear(&self, uid: i64) -> usize {
        let c = self.db.lock().unwrap();
        c.execute("DELETE FROM progress WHERE user_id=?", params![uid]).unwrap_or(0)
    }

    /// 把听歌数据整个清成白纸：播放次数（所有设备）、听歌时长明细、最近播放。
    /// play_counts 同键取 MAX，客户端上报 0 是降不下来的，只能服务端真删。
    /// 清之前先整库备份一份（VACUUM INTO），误点了还能从 .bak 捞回来。
    /// 返回 (备份路径, 删掉的次数行数, 删掉的进度行数)。
    pub fn stats_wipe(&self, uid: i64) -> (String, usize, usize) {
        let bak = format!("{}.bak-before-wipe-{}", self.path, now_ms());
        let c = self.db.lock().unwrap();
        if std::path::Path::new(&bak).exists() {
            let _ = std::fs::remove_file(&bak);
        }
        match c.execute("VACUUM INTO ?1", [&bak]) {
            Ok(_) => eprintln!("[stats] 已备份到 {}", bak),
            Err(e) => eprintln!("[stats] 备份失败（继续执行）: {}", e),
        }
        let counts = c.execute("DELETE FROM play_counts", []).unwrap_or(0);
        let progress = c.execute("DELETE FROM progress WHERE user_id=?1", params![uid]).unwrap_or(0);
        let _ = c.execute("DELETE FROM stats_blob WHERE user_id=?1", params![uid]);
        // 中间表也要清：play_day 存的是「设备+天+歌」的绝对次数、play_marks 是去重钥匙。
        // 只清 play_counts 的话，今天再听同一首会拿旧绝对值回填，数字等于没清。
        let _ = c.execute("DELETE FROM play_day WHERE user_id=?1", params![uid]);
        let _ = c.execute("DELETE FROM play_marks WHERE user_id=?1", params![uid]);
        (bak, counts, progress)
    }

    /* ---------------- 界面偏好 ---------------- */

    /// 读该用户的界面偏好：返回 (JSON 文本, 更新时间)
    pub fn prefs_get(&self, uid: i64) -> (String, i64) {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT json, at FROM prefs WHERE user_id=?",
            params![uid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap_or_else(|_| ("{}".to_string(), 0))
    }

    /// 合并写入：顶层键覆盖，at 取新的时间戳。返回 (最终 JSON, at)
    pub fn prefs_put(&self, uid: i64, patch: &Value, at: i64) -> (String, i64) {
        let (old, old_at) = self.prefs_get(uid);
        let mut base: Value = serde_json::from_str(&old).unwrap_or_else(|_| json!({}));
        if !base.is_object() {
            base = json!({});
        }
        if let (Some(dst), Some(src)) = (base.as_object_mut(), patch.as_object()) {
            for (k, v) in src {
                if v.is_null() {
                    dst.remove(k);
                } else {
                    dst.insert(k.clone(), v.clone());
                }
            }
        }
        let at = at.max(old_at);
        let text = base.to_string();
        {
            let c = self.db.lock().unwrap();
            let _ = c.execute(
                "INSERT INTO prefs(user_id,json,at) VALUES(?,?,?)
                 ON CONFLICT(user_id) DO UPDATE SET json=excluded.json, at=excluded.at",
                params![uid, text.clone(), at],
            );
        }
        (text, at)
    }

    /* ---------------- 听歌统计（秒数） ---------------- */

    /// 读该用户的统计明细：返回 (JSON 文本, 更新时间)。没有就空对象。
    pub fn stats_blob_get(&self, uid: i64) -> (String, i64) {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT json, at FROM stats_blob WHERE user_id=?",
            params![uid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
        )
        .unwrap_or_else(|_| ("{}".to_string(), 0))
    }

    /// 写入统计明细。以前是整份覆盖（last-write-wins），多端一接管就把另一端
    /// 刚记的秒数顶掉；现在服务端按「同键取大」合并一次再存，天然幂等、不会倒退。
    pub fn stats_blob_set(&self, uid: i64, text: &str, at: i64) -> (String, i64) {
        let at = at.max(now_ms());
        let c = self.db.lock().unwrap();
        let old: String = c
            .query_row("SELECT json FROM stats_blob WHERE user_id=?", params![uid], |r| r.get(0))
            .unwrap_or_else(|_| "{}".to_string());
        let mut merged: Value = serde_json::from_str(&old).unwrap_or_else(|_| json!({}));
        let incoming: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({}));
        merge_max(&mut merged, &incoming);
        let text = merged.to_string();
        let _ = c.execute(
            "INSERT INTO stats_blob(user_id,json,at) VALUES(?,?,?)
             ON CONFLICT(user_id) DO UPDATE SET json=excluded.json, at=excluded.at",
            params![uid, text.clone(), at],
        );
        (text, at)
    }

    /* ---------------- 播放现场 ---------------- */

    /// 读该账号的播放现场：(JSON 文本, client_ts, device, 写入时间)。没有就空。
    pub fn session_get(&self, uid: i64) -> (String, i64, String, i64) {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT json, client_ts, device, at FROM session WHERE user_id=?",
            params![uid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
        )
        .unwrap_or_else(|_| ("{}".to_string(), 0, String::new(), 0))
    }

    /// 写播放现场：只有 client_ts 比已存的更新才覆盖（多端 last-write-wins），
    /// 否则原样返回服务端那一份，让客户端知道自己的更旧、应该用服务端的。
    pub fn session_put(&self, uid: i64, text: &str, client_ts: i64, device: &str) -> (String, i64, String, i64) {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let cur: Option<(String, i64, String, i64)> = c
            .query_row(
                "SELECT json, client_ts, device, at FROM session WHERE user_id=?",
                params![uid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?, r.get::<_, String>(2)?, r.get::<_, i64>(3)?)),
            )
            .ok();
        if let Some((old_json, old_ts, old_dev, old_at)) = cur {
            if client_ts <= old_ts {
                return (old_json, old_ts, old_dev, old_at);
            }
        }
        let _ = c.execute(
            "INSERT INTO session(user_id,json,client_ts,device,at) VALUES(?,?,?,?,?)
             ON CONFLICT(user_id) DO UPDATE SET json=excluded.json, client_ts=excluded.client_ts,
                                              device=excluded.device, at=excluded.at",
            params![uid, text, client_ts, device, now],
        );
        (text.to_string(), client_ts, device.to_string(), now)
    }

    /* ---------------- 播放现场 v2：锚点（方案 A） ----------------
       锚点 = 可听位置 + 服务端时间 + 出声权（owner/epoch）+ 队列游标（song_id/qi/seed）。
       队列本身不进锚点：807 首的 ids 只在老的兼容快照里留一份，SSE 只推锚点。 */

    fn anchor_default() -> Value {
        json!({
            "seq": 0, "epoch": 0, "owner": "", "song_id": "", "qi": 0,
            "pos_ms": 0, "server_ms": 0, "playing": false, "rate": 1.0,
            "dur_ms": 0, "mode": "loop-list", "shuffle": false, "seed": 0,
            "play_id": ""
        })
    }

    /// 老客户端只写过 LWW 快照时，用它合成一个锚点（owner 记成那台设备、暂停态）
    fn anchor_from_legacy(text: &str, _ts: i64, dev: &str, at: i64) -> Value {
        let v: Value = serde_json::from_str(text).unwrap_or_else(|_| json!({}));
        let ids = v.get("ids").and_then(|x| x.as_array()).cloned().unwrap_or_default();
        let qi = v.get("qi").and_then(|x| x.as_i64()).unwrap_or(0).max(0);
        let song_id = ids
            .get(qi as usize)
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        json!({
            "seq": 0,
            "epoch": 0,
            "owner": dev,
            "song_id": song_id,
            "qi": qi,
            "pos_ms": (v.get("t").and_then(|x| x.as_f64()).unwrap_or(0.0) * 1000.0).round() as i64,
            "server_ms": at,
            "playing": false,
            "rate": 1.0,
            "dur_ms": 0,
            "mode": Self::norm_mode(v.get("mode")),
            "shuffle": v.get("shuffle").and_then(|x| x.as_bool()).unwrap_or(false),
            "seed": 0
        })
    }

    /// 读锚点（v2 优先，没有就从老的 LWW 快照合成）
    pub fn anchor_get(&self, uid: i64) -> Value {
        let c = self.db.lock().unwrap();
        let row: Option<(String, String, i64, String, i64)> = c
            .query_row(
                "SELECT v2, json, client_ts, device, at FROM session WHERE user_id=?",
                params![uid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()
            .unwrap_or(None);
        match row {
            Some((v2, js, ts, dev, at)) => {
                if v2.trim().is_empty() {
                    Self::anchor_from_legacy(&js, ts, &dev, at)
                } else {
                    serde_json::from_str(&v2).unwrap_or_else(|_| Self::anchor_from_legacy(&js, ts, &dev, at))
                }
            }
            None => Self::anchor_default(),
        }
    }

    fn anchor_row(c: &Connection, uid: i64) -> Option<(String, String, i64, String, i64)> {
        c.query_row(
            "SELECT v2, json, client_ts, device, at FROM session WHERE user_id=?",
            params![uid],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .optional()
        .unwrap_or(None)
    }

    fn anchor_write(c: &Connection, uid: i64, a: &Value) -> Value {
        let at = a.get("server_ms").and_then(|x| x.as_i64()).unwrap_or(0);
        let _ = c.execute(
            "INSERT INTO session(user_id, v2, at) VALUES(?,?,?)
             ON CONFLICT(user_id) DO UPDATE SET v2=excluded.v2, at=excluded.at",
            params![uid, a.to_string(), at],
        );
        a.clone()
    }

    fn num(a: &Value, k: &str) -> i64 {
        a.get(k).and_then(|x| x.as_i64()).unwrap_or(0)
    }

    fn s_of<'a>(a: &'a Value, k: &str) -> &'a str {
        a.get(k).and_then(|x| x.as_str()).unwrap_or("")
    }

    /// 计次：一次收听只 +1。
    /// 判定标准与两端客户端一致（听到 20 秒才算一次），但由服务端落账，所以
    /// 接管几次、几台设备接力，都只会在 play_marks 里留下一条。
    fn play_count_inner(&self, c: &Connection, uid: i64, dev: &str, a: &Value) {
        let song = Self::s_of(a, "song_id");
        let play_id = Self::s_of(a, "play_id");
        if song.is_empty() || play_id.is_empty() || dev.is_empty() {
            return;
        }
        if Self::num(a, "pos_ms") < 20_000 {
            return;
        }
        match a.get("playing").and_then(|x| x.as_bool()) {
            Some(true) => {}
            // legacy 通道不带 playing，位置能推到 20 秒就说明真在放
            Some(false) => return,
            None => {}
        }
        let now = now_ms();
        let fresh: i64 = c
            .execute(
                "INSERT OR IGNORE INTO play_marks(user_id, play_id, song_id, at) VALUES(?,?,?,?)",
                params![uid, play_id, song, now],
            )
            .unwrap_or(0) as i64;
        if fresh == 0 {
            return; // 这次收听已经记过
        }
        let day = day_str_cst(now);
        let (title, artist): (String, String) = c
            .query_row(
                "SELECT COALESCE(title,''), COALESCE(artist,'') FROM songs WHERE id=? LIMIT 1",
                params![song],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((String::new(), String::new()));
        // 服务端自己按「设备+天+歌」累加一个绝对值，再用 MAX 写进 play_counts：
        // 客户端上报的也是同口径的绝对值（MAX 幂等），两边不会相加，也不会互相覆盖降低。
        let _ = c.execute(
            "INSERT INTO play_day(user_id, device_id, day, song_id, cnt) VALUES(?,?,?,?,1)
             ON CONFLICT(user_id, device_id, day, song_id) DO UPDATE SET cnt=cnt+1",
            params![uid, dev, day, song],
        );
        let mine: i64 = c
            .query_row(
                "SELECT cnt FROM play_day WHERE user_id=? AND device_id=? AND day=? AND song_id=?",
                params![uid, dev, day, song],
                |r| r.get(0),
            )
            .unwrap_or(1);
        let _ = c.execute(
            "INSERT INTO play_counts(song_id, day, device_id, cnt, title, artist) VALUES(?,?,?,?,?,?)
             ON CONFLICT(song_id, day, device_id) DO UPDATE SET
               cnt=MAX(cnt, excluded.cnt),
               title=CASE WHEN excluded.title<>'' THEN excluded.title ELSE title END,
               artist=CASE WHEN excluded.artist<>'' THEN excluded.artist ELSE artist END",
            params![song, day, dev, mine, title, artist],
        );
    }

    /// 两端对循环模式的词表不一样（桌面 loop-list/loop-one，网页 list/single），
    /// 锚点里统一成桌面那套，客户端各自映射。
    fn norm_mode(v: Option<&Value>) -> String {
        let s = v.and_then(|x| x.as_str()).unwrap_or("").trim();
        match s {
            "loop-list" | "list" | "" => "loop-list",
            "loop-one" | "single" | "one" => "loop-one",
            "shuffle" | "random" => "shuffle",
            other => {
                if ["loop-list", "loop-one", "shuffle"].contains(&other) {
                    "loop-list"
                } else {
                    "loop-list"
                }
            }
        }
        .to_string()
    }

    /// 抢出声权（CAS）：epoch 必须匹配，或者原 owner 心跳已失效（15 秒）
    pub fn anchor_claim(&self, uid: i64, dev: &str, expect_epoch: i64, req: &Value) -> Result<Value, String> {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let cur = match Self::anchor_row(&c, uid) {
            Some((v2, js, ts, d, at)) => {
                if v2.trim().is_empty() {
                    Self::anchor_from_legacy(&js, ts, &d, at)
                } else {
                    serde_json::from_str(&v2).unwrap_or_else(|_| Self::anchor_from_legacy(&js, ts, &d, at))
                }
            }
            None => Self::anchor_default(),
        };
        let owner = cur.get("owner").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let epoch = Self::num(&cur, "epoch");
        let stale = now - Self::num(&cur, "server_ms") > 15_000;
        if !owner.is_empty() && !stale && expect_epoch != epoch {
            return Err(format!("epoch 不匹配（服务端 {}）", epoch));
        }
        let ids = req.get("ids");
        let song_id = req.get("song_id").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let req_pos = Self::num(req, "pos_ms");
        // 接管同一首歌且不是从头开始 → 沿用原来那次收听的 play_id，不能当成新的一次
        let cur_song = Self::s_of(&cur, "song_id").to_string();
        let cur_play = Self::s_of(&cur, "play_id").to_string();
        let play_id = if !cur_play.is_empty() && cur_song == song_id && req_pos > 5_000 {
            cur_play
        } else {
            play_id_for(&song_id, now)
        };
        let a = json!({
            "seq": Self::num(&cur, "seq") + 1,
            "epoch": epoch + 1,
            "owner": dev,
            "song_id": song_id,
            "qi": Self::num(req, "qi"),
            "pos_ms": Self::num(req, "pos_ms"),
            "server_ms": now,
            "playing": false,          // 等 ack 出声后才置 true
            "rate": 1.0,
            "dur_ms": Self::num(req, "dur_ms"),
            "mode": Self::norm_mode(req.get("mode")),
            "shuffle": req.get("shuffle").and_then(|x| x.as_bool()).unwrap_or(false),
            "seed": Self::num(req, "seed"),
            "play_id": play_id
        });
        // 老客户端还要靠 ids 恢复队列：claim 顺手把队列落进兼容快照
        if let Some(list) = ids {
            let mut legacy: Value = Self::anchor_row(&c, uid)
                .map(|(_, js, _, _, _)| serde_json::from_str(&js).unwrap_or_else(|_| json!({})))
                .unwrap_or_else(|| json!({}));
            if let Some(o) = legacy.as_object_mut() {
                o.insert("ids".into(), list.clone());
                o.insert("qi".into(), json!(Self::num(req, "qi")));
                o.insert("t".into(), json!(Self::num(req, "pos_ms") as f64 / 1000.0));
                o.insert("mode".into(), a["mode"].clone());
                o.insert("shuffle".into(), a["shuffle"].clone());
            }
            let _ = c.execute(
                "UPDATE session SET json=?, client_ts=?, device=? WHERE user_id=?",
                params![legacy.to_string(), now, dev, uid],
            );
        }
        if let Some(u) = req.get("device_latency_ms").and_then(|x| x.as_i64()) {
            let _ = c.execute(
                "INSERT INTO device_profiles(device_id, latency_ms, updated_at) VALUES(?,?,?)
                 ON CONFLICT(device_id) DO UPDATE SET latency_ms=excluded.latency_ms, updated_at=excluded.updated_at",
                params![dev, u.clamp(0, 2000), now],
            );
        }
        Ok(Self::anchor_write(&c, uid, &a))
    }

    /// 出声确认：用「真正出声那一刻」的位置重写锚点，把 startup 误差一次抹平
    pub fn anchor_ack(&self, uid: i64, dev: &str, epoch: i64, pos_ms: i64) -> Result<Value, String> {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let mut cur = self.anchor_locked(&c, uid);
        if cur.get("owner").and_then(|x| x.as_str()) != Some(dev) || Self::num(&cur, "epoch") != epoch {
            return Err("不是当前 owner 或 epoch 已变".into());
        }
        cur["pos_ms"] = json!(pos_ms.max(0));
        cur["server_ms"] = json!(now);
        cur["playing"] = json!(true);
        cur["seq"] = json!(Self::num(&cur, "seq") + 1);
        self.play_count_inner(&c, uid, dev, &cur);
        Ok(Self::anchor_write(&c, uid, &cur))
    }

    /// owner 心跳：每 5 秒一次，顺带把可听位置刷新成新锚点（吸收晶振漂移）
    ///
    /// 心跳必须带上「现在放的是哪首」。以前只带位置，song_id 就永远停在抢权那一刻：
    /// 电脑自动接歌一路往后走，锚点还是老歌，网页跟着画的就是上一首的封面和歌名
    /// （实测症状：电脑放《一生何求》，网页显示《千千阙歌》）。
    /// 换歌时先把上一首的收听落账（位置推到尾部=听过），再换 song_id 和 play_id，
    /// 这样自动接歌的每一首也都能进 play_marks / 次数统计。
    pub fn anchor_beat(
        &self,
        uid: i64,
        dev: &str,
        epoch: i64,
        pos_ms: i64,
        playing: bool,
        song_id: &str,
        qi: Option<i64>,
        dur_ms: Option<i64>,
    ) -> Result<Value, String> {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let mut cur = self.anchor_locked(&c, uid);
        if cur.get("owner").and_then(|x| x.as_str()) != Some(dev) || Self::num(&cur, "epoch") != epoch {
            return Err("不是当前 owner 或 epoch 已变".into());
        }
        let cur_song = Self::s_of(&cur, "song_id").to_string();
        if !song_id.is_empty() && song_id != cur_song {
            let d = Self::num(&cur, "dur_ms");
            if d > 0 {
                cur["pos_ms"] = json!(d);
            }
            cur["playing"] = json!(true);
            self.play_count_inner(&c, uid, dev, &cur);
            cur["song_id"] = json!(song_id);
            cur["play_id"] = json!(play_id_for(song_id, now));
            if let Some(q) = qi {
                cur["qi"] = json!(q.max(0));
            }
            cur["dur_ms"] = json!(dur_ms.filter(|x| *x > 0).unwrap_or(0));
        } else if let Some(q) = qi {
            cur["qi"] = json!(q.max(0));
        }
        if let Some(d) = dur_ms {
            if d > 0 {
                cur["dur_ms"] = json!(d);
            }
        }
        cur["pos_ms"] = json!(pos_ms.max(0));
        cur["server_ms"] = json!(now);
        cur["playing"] = json!(playing);
        cur["seq"] = json!(Self::num(&cur, "seq") + 1);
        self.play_count_inner(&c, uid, dev, &cur);
        Ok(Self::anchor_write(&c, uid, &cur))
    }

    fn anchor_locked(&self, c: &Connection, uid: i64) -> Value {
        match Self::anchor_row(c, uid) {
            Some((v2, js, ts, d, at)) => {
                if v2.trim().is_empty() {
                    Self::anchor_from_legacy(&js, ts, &d, at)
                } else {
                    serde_json::from_str(&v2).unwrap_or_else(|_| Self::anchor_from_legacy(&js, ts, &d, at))
                }
            }
            None => Self::anchor_default(),
        }
    }

    /// 主动让出出声权（关软件 / 手动停止跟随）
    pub fn anchor_release(&self, uid: i64, dev: &str, epoch: i64, pos_ms: i64) -> Result<Value, String> {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let mut cur = self.anchor_locked(&c, uid);
        let owner = cur.get("owner").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !owner.is_empty() && owner != dev {
            return Err("不是当前 owner".into());
        }
        if !owner.is_empty() && Self::num(&cur, "epoch") != epoch {
            return Err("epoch 已变".into());
        }
        cur["pos_ms"] = json!(pos_ms.max(0));
        cur["server_ms"] = json!(now);
        cur["playing"] = json!(false);
        cur["owner"] = json!("");
        cur["epoch"] = json!(Self::num(&cur, "epoch") + 1);
        cur["seq"] = json!(Self::num(&cur, "seq") + 1);
        Ok(Self::anchor_write(&c, uid, &cur))
    }

    /// 老客户端（LWW 快照）写入：只更新位置，不抢 owner，不做 fencing
    pub fn anchor_legacy_apply(
        &self,
        uid: i64,
        dev: &str,
        pos_ms: i64,
        playing: Option<bool>,
        song_id: &str,
        extras: &Value,
    ) {
        let now = now_ms();
        let c = self.db.lock().unwrap();
        let mut cur = self.anchor_locked(&c, uid);
        let owner = cur.get("owner").and_then(|x| x.as_str()).unwrap_or("").to_string();
        if !owner.is_empty() && owner != dev {
            return; // 新 owner 正在放，旧客户端的话不再作数
        }
        // 换曲 / 从头重播要换新的 play_id，所以先记住改之前的样子
        let prev_song = Self::s_of(&cur, "song_id").to_string();
        let prev_pos = Self::num(&cur, "pos_ms");
        let old_play = Self::s_of(&cur, "play_id").to_string();
        cur["pos_ms"] = json!(pos_ms.max(0));
        cur["server_ms"] = json!(now);
        if let Some(p) = playing {
            cur["playing"] = json!(p);
        }
        if !song_id.is_empty() {
            cur["song_id"] = json!(song_id);
        }
        // 老快照里的曲序游标也带过来，免得跟随端拿不到第几首/什么模式
        if extras.get("mode").and_then(|v| v.as_str()).is_some() {
            cur["mode"] = json!(Self::norm_mode(extras.get("mode")));
        }
        for k in ["shuffle", "qi", "seed"] {
            if let Some(v) = extras.get(k) {
                if !v.is_null() {
                    cur[k] = v.clone();
                }
            }
        }
        // 老客户端不报 play_id，由服务端按「换曲 / 从头重播」自己判一次收听
        let song_now = Self::s_of(&cur, "song_id").to_string();
        let pos_now = pos_ms.max(0);
        // 位置在往前走就说明真在放（老客户端只在播放中才推现场），据此补一个 playing
        if pos_now >= prev_pos + 500 {
            cur["playing"] = json!(true);
        }
        let song_changed = !song_now.is_empty() && song_now != prev_song;
        let restarted = pos_now < 3_000 && prev_pos > 10_000;
        if !song_now.is_empty() && (old_play.is_empty() || song_changed || restarted) {
            cur["play_id"] = json!(play_id_for(&song_now, now));
        }
        cur["seq"] = json!(Self::num(&cur, "seq") + 1);
        // 老通道没有 playing 字段：位置能到 20 秒就是真听过，交给 play_marks 去重
        let mut for_count = cur.clone();
        if let Some(o) = for_count.as_object_mut() {
            o.remove("playing");
        }
        self.play_count_inner(&c, uid, dev, &for_count);
        Self::anchor_write(&c, uid, &cur);
    }

    /* ---------------- legacy 通道埋点 ---------------- */

    pub fn legacy_hit(&self, path: &str, device: &str, ua: &str) {
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO legacy_hits(path, device, ua, ts) VALUES(?,?,?,?)",
            params![path, device, ua, now_ms()],
        );
        // 只留 45 天，够判断「连续 7 天零请求」
        let _ = c.execute("DELETE FROM legacy_hits WHERE ts < ?", params![now_ms() - 45 * 86_400_000]);
    }

    pub fn legacy_stats(&self) -> Value {
        let c = self.db.lock().unwrap();
        let mut rows: Vec<Value> = Vec::new();
        if let Ok(mut st) = c.prepare(
            "SELECT path, COUNT(*), MAX(ts), COUNT(DISTINCT device) FROM legacy_hits GROUP BY path",
        ) {
            if let Ok(it) = st.query_map([], |r| {
                Ok(json!({
                    "path": r.get::<_, String>(0)?,
                    "hits": r.get::<_, i64>(1)?,
                    "last_ts": r.get::<_, i64>(2)?,
                    "devices": r.get::<_, i64>(3)?
                }))
            }) {
                for x in it.flatten() {
                    rows.push(x);
                }
            }
        }
        json!({ "ok": true, "channels": rows, "now": now_ms() })
    }

    /* ---------------- 设备档案（延迟/首声耗时） ---------------- */

    pub fn device_profile(&self, dev: &str) -> (i64, i64) {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT latency_ms, startup_ms FROM device_profiles WHERE device_id=?",
            params![dev],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()
        .unwrap_or(None)
        .unwrap_or((35, 350))
    }

    /// 学首声耗时：最近值占 1/3 权重，避免一次抖动改变全部判断
    pub fn device_teach_startup(&self, dev: &str, ms: i64) {
        if ms <= 0 || ms > 5000 {
            return;
        }
        let (lat, old) = self.device_profile(dev);
        let next = if old <= 0 { ms } else { (old * 2 + ms) / 3 };
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO device_profiles(device_id, latency_ms, startup_ms, updated_at) VALUES(?,?,?,?)
             ON CONFLICT(device_id) DO UPDATE SET startup_ms=excluded.startup_ms, updated_at=excluded.updated_at",
            params![dev, lat, next, now_ms()],
        );
    }


    /* ---------------- 听歌次数 ---------------- */

    /// 次数写入：同键取 MAX（幂等）。
    ///
    /// 曾经加过 "authoritative 覆盖写" 想修掉历史虚高，但那是错的：客户端本地 `acct` 只是
    /// 服务端的**旧快照**，覆盖只会把服务端更完整的值（如 desktop 802）降回去。
    /// 正确做法是保留 MAX，让 `acct` 通过同步自动追平服务端现值，虚高由一次性清理解决。
    pub fn counts_put(&self, rows: &[Value]) -> usize {
        let mut c = self.db.lock().unwrap();
        let tx = c.transaction().unwrap();
        let mut n = 0;
        {
            let mut st = tx
                .prepare(
                    "INSERT INTO play_counts(song_id,day,device_id,cnt,title,artist) VALUES(?,?,?,?,?,?)
                     ON CONFLICT(song_id,day,device_id) DO UPDATE SET
                       cnt=MAX(cnt,excluded.cnt),
                       -- 老行没有名字，新上报带上来了就补，已有值不被空串覆盖
                       title=CASE WHEN excluded.title<>'' THEN excluded.title ELSE title END,
                       artist=CASE WHEN excluded.artist<>'' THEN excluded.artist ELSE artist END",
                )
                .unwrap();
            for r in rows {
                let song = r.get("song_id").and_then(|v| v.as_str()).unwrap_or("");
                if song.is_empty() {
                    continue;
                }
                let _ = st.execute(params![
                    song,
                    r.get("day").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("device").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("cnt").and_then(|v| v.as_i64()).unwrap_or(0),
                    r.get("title").and_then(|v| v.as_str()).unwrap_or(""),
                    r.get("artist").and_then(|v| v.as_str()).unwrap_or("")
                ]);
                n += 1;
            }
        }
        tx.commit().ok();
        n
    }

    /// 统计总览：按 song_id 汇总总次数，曲库能对上就用曲库的名字，对不上用上报时存的冗余名字，
    /// 都没有就标记 missing，界面显示「已不在曲库」。
    pub fn stats(&self, limit: i64, from: &str, to: &str) -> Value {
        let (items, total): (Vec<Value>, i64) = {
            let c = self.db.lock().unwrap();
            // from/to 传空串表示不限；用哨兵比拼 SQL 安全，也不会多一份预编译语句
            let mut st = match c.prepare(
                "SELECT p.song_id, SUM(p.cnt) AS t,
                        COALESCE(s.title,''), COALESCE(s.artist,''),
                        COALESCE(MAX(NULLIF(p.title,'')),''), COALESCE(MAX(NULLIF(p.artist,'')),''),
                        (s.id IS NULL) AS miss
                 FROM play_counts p LEFT JOIN songs s ON s.id = p.song_id
                 WHERE (?1 = '' OR p.day >= ?1) AND (?2 = '' OR p.day <= ?2)
                 GROUP BY p.song_id
                 ORDER BY t DESC, p.song_id ASC
                 LIMIT ?3",
            ) {
                Ok(s) => s,
                Err(_) => return json!({"ok": true, "items": [], "total": 0}),
            };
            let items: Vec<Value> = st
                .query_map(params![from, to, limit], |r| {
                    let s_title: String = r.get(2)?;
                    let s_artist: String = r.get(3)?;
                    let p_title: String = r.get(4)?;
                    let p_artist: String = r.get(5)?;
                    let miss: i64 = r.get(6)?;
                    Ok(json!({
                        "song_id": r.get::<_, String>(0)?,
                        "plays": r.get::<_, i64>(1)?,
                        "title": if s_title.is_empty() { p_title } else { s_title },
                        "artist": if s_artist.is_empty() { p_artist } else { s_artist },
                        "in_library": miss == 0,
                    }))
                })
                .map(|x| x.filter_map(|y| y.ok()).collect())
                .unwrap_or_default();
            // 区间内总次数：和 items 同一套 where，否则「共 N 次」会和排行榜对不上
            let total: i64 = c
                .query_row(
                    "SELECT COALESCE(SUM(cnt),0) FROM play_counts
                     WHERE (?1 = '' OR day >= ?1) AND (?2 = '' OR day <= ?2)",
                    params![from, to],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            (items, total)
        };
        // 锁已放开：orphan_count() 要再拿同一把 Mutex（std::sync::Mutex 不可重入，重入会死锁）
        json!({"ok": true, "total": total, "orphans": self.orphan_count(), "items": items})
    }

    /// 按天汇总次数（>= from_day），前端柱状图用；补零在 handler 里做
    pub fn plays_by_day(&self, from_day: &str) -> Vec<(String, i64)> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare(
            "SELECT day, SUM(cnt) FROM play_counts WHERE day >= ?1 GROUP BY day ORDER BY day ASC",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map(params![from_day], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map(|x| x.filter_map(|y| y.ok()).collect())
            .unwrap_or_default()
    }

    /// 冷却窗口内播过的歌（song_id, 最近一次播放时间 ms），给「接歌防重复」用。
    /// 只看 play_marks：session 通道每凑够 20 秒就会落一条，跨设备都算数。
    pub fn recent_played(&self, uid: i64, since_ms: i64, limit: i64) -> Vec<(String, i64)> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare(
            "SELECT song_id, MAX(at) AS t FROM play_marks
             WHERE user_id=?1 AND at>=?2 AND song_id<>''
             GROUP BY song_id ORDER BY t DESC LIMIT ?3",
        ) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map(params![uid, since_ms, limit], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })
        .map(|x| x.filter_map(|y| y.ok()).collect())
        .unwrap_or_default()
    }

    /// 某天某设备的逐曲次数（网页端刷新后恢复 todayCnt，避免被 MAX 吃掉）
    pub fn plays_on_day(&self, day: &str, device: &str) -> Vec<(String, i64)> {
        let c = self.db.lock().unwrap();
        let mut st = match c.prepare("SELECT song_id, cnt FROM play_counts WHERE day=?1 AND device_id=?2") {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        st.query_map(params![day, device], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
            .map(|x| x.filter_map(|y| y.ok()).collect())
            .unwrap_or_default()
    }

    /// 区间内「估算时长」（秒）：Σ 每次播放 × 该曲时长。只在没有真实秒数（stats_blob）时兜底。
    pub fn est_seconds(&self, from: &str, to: &str) -> f64 {
        let c = self.db.lock().unwrap();
        c.query_row(
            "SELECT COALESCE(SUM(p.cnt * s.dur),0) FROM play_counts p
             JOIN songs s ON s.id = p.song_id
             WHERE s.dur > 0 AND (?1 = '' OR p.day >= ?1) AND (?2 = '' OR p.day <= ?2)",
            params![from, to],
            |r| r.get::<_, f64>(0),
        )
        .unwrap_or(0.0)
    }

    /// 一次性收敛：先整库备份，再只删网页端自报行 `web-*`。
    ///
    /// **不要动 `desktop`**：那才是唯一接近真实的历史（网页端那批 `web-*` 里大量是从它继承来的
    /// 副本，`web-f3tce9=114` 这种整块丢弃即可）。`desktop` 因为早期双路径计次有小幅虚高
    /// （实测约 7%），但量级正确，且它是历史唯一来源——删了本地 `acct` 只是更早的快照，补不回来。
    ///
    /// 返回 (备份路径, 删除行数)。
    pub fn counts_reset_remote(&self) -> (String, usize) {
        let bak = format!("{}.bak-before-webpurge", self.path);
        let c = self.db.lock().unwrap();
        // VACUUM INTO 要求目标文件不存在，重复调用时先删旧的（只删我们自己生成的备份）
        if std::path::Path::new(&bak).exists() {
            let _ = std::fs::remove_file(&bak);
        }
        match c.execute("VACUUM INTO ?1", [&bak]) {
            Ok(_) => eprintln!("[counts] 已备份到 {}", bak),
            Err(e) => eprintln!("[counts] 备份失败（继续执行，请自行确认）: {}", e),
        }
        match c.execute("DELETE FROM play_counts WHERE device_id LIKE 'web-%'", []) {
            Ok(n) => (bak, n),
            Err(e) => {
                eprintln!("[counts] 清理失败: {}", e);
                (bak, 0)
            }
        }
    }

    pub fn counts_all(&self, limit: i64) -> Vec<Value> {
        let c = self.db.lock().unwrap();
        let mut st = c
            .prepare(
                "SELECT song_id,day,device_id,cnt,title,artist FROM play_counts
                 ORDER BY day DESC LIMIT ?",
            )
            .unwrap();
        st.query_map(params![limit], |r| {
            Ok(json!({
                "song_id": r.get::<_, String>(0)?,
                "day": r.get::<_, String>(1)?,
                "device": r.get::<_, String>(2)?,
                "cnt": r.get::<_, i64>(3)?,
                "title": r.get::<_, String>(4)?,
                "artist": r.get::<_, String>(5)?,
            }))
        })
        .unwrap()
        .filter_map(|x| x.ok())
        .collect()
    }

    /* ---------------- 全量快照 ---------------- */

    pub fn snapshot(&self, uid: i64, since: i64, with_songs: bool) -> Value {
        let songs = if with_songs { self.songs_all(None, 100000) } else { Vec::new() };
        json!({
          "ok": true,
          "server_ts": now_ms(),
          "songs": songs,
          "favorites": self.fav_all(uid),
          "playlists": self.playlists_all(uid),
          "progress": self.progress_all(uid, since),
          "counts": self.counts_all(200000),
        })
    }

    pub fn device_touch(&self, device: &str, uid: i64, name: &str) {
        if device.is_empty() {
            return;
        }
        let c = self.db.lock().unwrap();
        let _ = c.execute(
            "INSERT INTO devices(id,user_id,name,last_seen) VALUES(?,?,?,?)
             ON CONFLICT(id) DO UPDATE SET last_seen=excluded.last_seen, name=excluded.name",
            params![device, uid, name, now_ms()],
        );
    }
}
