/* ================= 曲库数据库（SQLite） =================
 * 把扫描结果持久化，替代「每次启动全量扫描 + 内存数组」
 * 同时为歌单、标签编辑、整理归档、去重、每日推荐提供统一数据层
 */
use crate::dav::{folder_of, Song};
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

static DB: OnceLock<Mutex<Connection>> = OnceLock::new();
static DB_FILE: OnceLock<PathBuf> = OnceLock::new();

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS songs (
  id          TEXT PRIMARY KEY,
  title       TEXT NOT NULL DEFAULT '',
  artist      TEXT NOT NULL DEFAULT '',
  album       TEXT NOT NULL DEFAULT '',
  source      TEXT NOT NULL DEFAULT '',
  sid         TEXT NOT NULL DEFAULT '',
  url         TEXT NOT NULL DEFAULT '',
  local_path  TEXT NOT NULL DEFAULT '',
  size        INTEGER NOT NULL DEFAULT 0,
  ext         TEXT NOT NULL DEFAULT '',
  file_name   TEXT NOT NULL DEFAULT '',
  folder      TEXT NOT NULL DEFAULT '',
  manual      INTEGER NOT NULL DEFAULT 0,
  play_count  INTEGER NOT NULL DEFAULT 0,
  last_play   INTEGER NOT NULL DEFAULT 0,
  added_at    INTEGER NOT NULL DEFAULT 0,
  modified_at INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_songs_source ON songs(source, sid);
CREATE INDEX IF NOT EXISTS idx_songs_folder ON songs(folder);
CREATE INDEX IF NOT EXISTS idx_songs_artist ON songs(artist);
CREATE INDEX IF NOT EXISTS idx_songs_album  ON songs(album);

CREATE TABLE IF NOT EXISTS playlists (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  name       TEXT NOT NULL,
  kind       TEXT NOT NULL DEFAULT 'custom',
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
CREATE INDEX IF NOT EXISTS idx_pls_song ON playlist_songs(song_id);

CREATE TABLE IF NOT EXISTS favorites (
  song_id    TEXT PRIMARY KEY,
  created_at INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS play_history (
  id        INTEGER PRIMARY KEY AUTOINCREMENT,
  song_id   TEXT NOT NULL,
  played_at INTEGER NOT NULL DEFAULT 0,
  finished  INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_hist_song ON play_history(song_id, played_at);

CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value TEXT NOT NULL DEFAULT ''
);

-- 听歌次数：按「歌曲 + 日期 + 设备」三元组记账
-- 同键多次上传取最大值（幂等），跨设备再求和 —— 否则多设备会互相覆盖丢次数
CREATE TABLE IF NOT EXISTS play_counts (
  song_id   TEXT NOT NULL,
  day       TEXT NOT NULL DEFAULT '',
  device_id TEXT NOT NULL DEFAULT '',
  cnt       INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (song_id, day, device_id)
);
CREATE INDEX IF NOT EXISTS idx_cnt_song ON play_counts(song_id);

-- outbox：未上传的写操作（write-behind 队列）
-- 与"可重建缓存表"严格分开：清缓存只清 favorites/playlists/counts 等镜像，
-- 绝不能动这张表，否则用户离线时的收藏/歌单改动就真丢了。
CREATE TABLE IF NOT EXISTS outbox (
  id         INTEGER PRIMARY KEY AUTOINCREMENT,
  kind       TEXT NOT NULL,
  payload    TEXT NOT NULL DEFAULT '{}',
  created_at INTEGER NOT NULL DEFAULT 0,
  tries      INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE IF NOT EXISTS audio_features (
  song_id  TEXT PRIMARY KEY,
  bpm      REAL NOT NULL DEFAULT 0,
  root     INTEGER NOT NULL DEFAULT 0,
  major    INTEGER NOT NULL DEFAULT 1,
  key_conf REAL NOT NULL DEFAULT 0,
  loud_db  REAL NOT NULL DEFAULT 0,
  dur      REAL NOT NULL DEFAULT 0,
  at       INTEGER NOT NULL DEFAULT 0,
  feat_json TEXT NOT NULL DEFAULT ''
);
CREATE INDEX IF NOT EXISTS idx_feat_missing ON audio_features(song_id);

-- 歌词匹配：每次写入都留底，回滚靠它（old_text 为空且 old_existed=0 表示原来没有歌词）
CREATE TABLE IF NOT EXISTS lyric_writes (
  song_id     TEXT PRIMARY KEY,
  path        TEXT NOT NULL DEFAULT '',
  platform    TEXT NOT NULL DEFAULT '',
  cand_id     TEXT NOT NULL DEFAULT '',
  old_text    TEXT NOT NULL DEFAULT '',
  old_existed INTEGER NOT NULL DEFAULT 0,
  new_text    TEXT NOT NULL DEFAULT '',
  at          INTEGER NOT NULL DEFAULT 0
);

-- 歌词状态三态：none / have / suspect（unknown = 还没检查过）
CREATE TABLE IF NOT EXISTS lyric_state (
  song_id TEXT PRIMARY KEY,
  state   TEXT NOT NULL DEFAULT 'unknown',
  lines   INTEGER NOT NULL DEFAULT 0,
  note    TEXT NOT NULL DEFAULT '',
  at      INTEGER NOT NULL DEFAULT 0
);
"#;

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn now_pub() -> i64 {
    now()
}

pub fn init(dir: &Path) {
    let _ = std::fs::create_dir_all(dir);
    let file = dir.join("library.db");
    let _ = DB_FILE.set(file.clone());
    match Connection::open(&file) {
        Ok(c) => {
            let _ = c.busy_timeout(std::time::Duration::from_millis(5000));
            let _ = c.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(()));
            if let Err(e) = c.execute_batch(SCHEMA) {
                eprintln!("[db] 建表失败: {e}");
            }
            // 老库升级：v2 特征整体塞进 feat_json，加列失败（已存在）忽略
            let _ = c.execute(
                "ALTER TABLE audio_features ADD COLUMN feat_json TEXT NOT NULL DEFAULT ''",
                [],
            );
            // 一次性收敛：早期有两条计次路径，同一首歌同一天会同时留下 dev-xxx 和 pc 两行。
            // 现在只保留 acct（服务端回灌）与 pc（本机新增），其余设备行都是历史冗余。
            let _ = c.execute(
                "DELETE FROM play_counts WHERE device_id<>'acct' AND device_id<>'pc'",
                [],
            );
            let _ = DB.set(Mutex::new(c));
        }
        Err(e) => eprintln!("[db] 打开失败: {e}"),
    }
}

pub fn db_path() -> String {
    DB_FILE
        .get()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

/* ---------------- meta 键值（云端同步进度等） ---------------- */
pub fn meta_get(key: &str) -> String {
    with(|c| {
        c.query_row("SELECT value FROM meta WHERE key=?", [key], |r| r.get::<_, String>(0))
            .or_else(|_| Ok::<String, rusqlite::Error>(String::new()))
    })
    .unwrap_or_default()
}

pub fn meta_set(key: &str, value: &str) {
    let _ = with(|c| {
        c.execute(
            "INSERT INTO meta(key,value) VALUES(?,?) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            rusqlite::params![key, value],
        )
        .map(|_| ())
    });
}

/// 直接置收藏状态（同步用，不做 toggle 语义）
pub fn fav_set(id: &str, on: bool) {
    let _ = with(|c| {
        if on {
            c.execute(
                "INSERT OR IGNORE INTO favorites(song_id,created_at) VALUES(?,?)",
                rusqlite::params![id, now()],
            )
            .map(|_| ())
        } else {
            c.execute("DELETE FROM favorites WHERE song_id=?", [id]).map(|_| ())
        }
    });
}

/// 收藏写入（缓存镜像用：服务端已是准，这里只负责让本地表跟上）
pub fn fav_set_cached(id: &str, on: bool) -> Result<(), String> {
    with(|c| {
        if on {
            c.execute(
                "INSERT OR IGNORE INTO favorites(song_id,created_at) VALUES(?,?)",
                rusqlite::params![id, now()],
            )?;
        } else {
            c.execute("DELETE FROM favorites WHERE song_id=?", [id])?;
        }
        Ok(())
    })
}

/* ---------------- outbox（write-behind 队列） ---------------- */
pub fn outbox_add(kind: &str, payload: &serde_json::Value) -> i64 {
    let ts = now();
    with(|c| {
        c.execute(
            "INSERT INTO outbox(kind,payload,created_at,tries) VALUES(?,?,?,0)",
            rusqlite::params![kind, payload.to_string(), ts],
        )?;
        Ok(c.last_insert_rowid())
    })
    .unwrap_or(0)
}

pub fn outbox_list(limit: usize) -> Vec<(i64, String, serde_json::Value, i64)> {
    with(|c| {
        let mut st = c.prepare("SELECT id,kind,payload,tries FROM outbox ORDER BY id LIMIT ?")?;
        let rows = st.query_map([limit as i64], |r| {
            let id: i64 = r.get(0)?;
            let kind: String = r.get(1)?;
            let p: String = r.get(2)?;
            let tries: i64 = r.get(3)?;
            Ok((id, kind, serde_json::from_str::<serde_json::Value>(&p).unwrap_or(serde_json::json!({})), tries))
        })?;
        let mut out = Vec::new();
        for x in rows {
            if let Ok(v) = x {
                out.push(v);
            }
        }
        Ok(out)
    })
    .unwrap_or_default()
}

pub fn outbox_done(id: i64) {
    let _ = with(|c| c.execute("DELETE FROM outbox WHERE id=?", [id]).map(|_| ()));
}

pub fn outbox_fail(id: i64) {
    let _ = with(|c| {
        c.execute("UPDATE outbox SET tries=tries+1 WHERE id=?", [id]).map(|_| ())
    });
}

pub fn outbox_count() -> i64 {
    with(|c| c.query_row("SELECT COUNT(*) FROM outbox", [], |r| r.get::<_, i64>(0)))
        .unwrap_or(0)
}

/// 清缓存：只清可重建的镜像表，outbox 与 meta 不动
pub fn clear_cache() {
    let _ = with(|c| {
        c.execute("DELETE FROM favorites", []).map(|_| ())?;
        c.execute("DELETE FROM playlist_songs", []).map(|_| ())?;
        c.execute("DELETE FROM playlists", []).map(|_| ())?;
        c.execute("DELETE FROM play_counts", []).map(|_| ())?;
        Ok(())
    });
}

/// 歌单名 → (本地 id, 歌曲 id 列表)
pub fn playlists_detail() -> Vec<(i64, String, Vec<String>)> {
    let list = pl_list();
    let mut out = Vec::new();
    if let Some(arr) = list.as_array() {
        for p in arr {
            let id = p.get("id").and_then(|v| v.as_i64()).unwrap_or(0);
            let name = p.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
            if id == 0 {
                continue;
            }
            let songs = pl_songs(id).into_iter().map(|s| s.id).collect::<Vec<_>>();
            out.push((id, name, songs));
        }
    }
    out
}

fn with<T>(f: impl FnOnce(&Connection) -> rusqlite::Result<T>) -> Result<T, String> {
    let m = DB.get().ok_or_else(|| "数据库未初始化".to_string())?;
    let c = m.lock().map_err(|e| e.to_string())?;
    f(&c).map_err(|e| e.to_string())
}

fn with_tx<T>(f: impl FnOnce(&rusqlite::Transaction) -> rusqlite::Result<T>) -> Result<T, String> {
    let m = DB.get().ok_or_else(|| "数据库未初始化".to_string())?;
    let mut c = m.lock().map_err(|e| e.to_string())?;
    let tx = c.transaction().map_err(|e| e.to_string())?;
    let out = f(&tx).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(out)
}

/// 批量写入/更新歌曲（保留 added_at、播放次数、手动改过的标签）
fn upsert(tx: &rusqlite::Transaction, list: &[Song], stamp: i64) -> rusqlite::Result<usize> {
    let mut st = tx.prepare(
        "INSERT INTO songs (id,title,artist,album,source,sid,url,local_path,size,ext,file_name,folder,added_at,modified_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13)
         ON CONFLICT(id) DO UPDATE SET
           title      = CASE WHEN songs.manual = 1 THEN songs.title  ELSE excluded.title  END,
           artist     = CASE WHEN songs.manual = 1 THEN songs.artist ELSE excluded.artist END,
           album      = CASE WHEN songs.manual = 1 THEN songs.album  ELSE excluded.album  END,
           source     = excluded.source,
           sid        = excluded.sid,
           url        = excluded.url,
           local_path = excluded.local_path,
           size       = excluded.size,
           ext        = excluded.ext,
           file_name  = excluded.file_name,
           folder     = excluded.folder,
           modified_at= excluded.modified_at",
    )?;
    let mut n = 0usize;
    for s in list {
        st.execute(params![
            s.id,
            s.title,
            s.artist,
            s.album,
            s.source,
            s.sid,
            s.url,
            s.local_path,
            s.size as i64,
            s.ext,
            s.file_name,
            folder_of(s),
            stamp,
        ])?;
        n += 1;
    }
    Ok(n)
}

fn keep_temp(tx: &rusqlite::Transaction, list: &[Song]) -> rusqlite::Result<()> {
    tx.execute("CREATE TEMP TABLE IF NOT EXISTS _keep(id TEXT PRIMARY KEY)", [])?;
    tx.execute("DELETE FROM _keep", [])?;
    let mut st = tx.prepare("INSERT OR IGNORE INTO _keep(id) VALUES(?1)")?;
    for s in list {
        st.execute(params![s.id])?;
    }
    Ok(())
}

/// WebDAV 音源同步：写入新扫描结果，清掉该音源下已删除的曲目
pub fn sync_source(sid: &str, list: &[Song]) -> Result<usize, String> {
    let stamp = now();
    with_tx(|tx| {
        keep_temp(tx, list)?;
        let removed = tx.execute(
            "DELETE FROM songs WHERE source = 'webdav' AND sid = ?1 AND id NOT IN (SELECT id FROM _keep)",
            params![sid],
        )?;
        upsert(tx, list, stamp)?;
        Ok(removed)
    })
}

/// 本地文件夹同步：清掉该目录下已不存在的曲目
pub fn sync_folder(dir: &str, list: &[Song]) -> Result<usize, String> {
    let stamp = now();
    let prefix = dir.trim_end_matches(['\\', '/']).to_string();
    with_tx(|tx| {
        keep_temp(tx, list)?;
        let removed = tx.execute(
            "DELETE FROM songs WHERE source = 'local' AND (folder = ?1 OR folder LIKE ?1 || '\\%')
               AND id NOT IN (SELECT id FROM _keep)",
            params![prefix],
        )?;
        upsert(tx, list, stamp)?;
        Ok(removed)
    })
}

fn row_to_song(row: &rusqlite::Row) -> rusqlite::Result<Song> {
    Ok(Song {
        id: row.get(0)?,
        title: row.get(1)?,
        artist: row.get(2)?,
        album: row.get(3)?,
        url: row.get(4)?,
        local_path: row.get(5)?,
        source: row.get(6)?,
        sid: row.get(7)?,
        size: row.get::<_, i64>(8)? as u64,
        ext: row.get(9)?,
        file_name: row.get(10)?,
        folder: row.get(11)?,
    })
}

const SONG_COLS: &str = "id,title,artist,album,url,local_path,source,sid,size,ext,file_name,folder";

/// 读取全量曲库
pub fn load_all() -> Vec<Song> {
    with(|c| {
        let sql = format!("SELECT {SONG_COLS} FROM songs ORDER BY artist, album, title");
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map([], row_to_song)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// 按 id 取单曲
pub fn get_song(id: &str) -> Option<Song> {
    with(|c| {
        let sql = format!("SELECT {SONG_COLS} FROM songs WHERE id = ?1");
        c.query_row(&sql, params![id], row_to_song).or_else(|e| match e {
            rusqlite::Error::QueryReturnedNoRows => Ok(Song::default()),
            other => Err(other),
        })
    })
    .ok()
    .filter(|s| !s.id.is_empty())
}

/// 删除某个音源的全部歌曲（用户移除音源时调用）
pub fn forget_source(sid: &str) -> Result<usize, String> {
    with(|c| c.execute("DELETE FROM songs WHERE source = 'webdav' AND sid = ?1", params![sid]))
}

/// 删除某个本地文件夹下的全部歌曲
pub fn forget_folder(dir: &str) -> Result<usize, String> {
    let prefix = dir.trim_end_matches(['\\', '/']).to_string();
    with(|c| {
        c.execute(
            "DELETE FROM songs WHERE source = 'local' AND (folder = ?1 OR folder LIKE ?1 || '\\%')",
            params![prefix],
        )
    })
}

/// 手工编辑标签（第 3 项）：标记 manual=1，重扫时不会被覆盖
pub fn update_tags(id: &str, title: &str, artist: &str, album: &str) -> Result<(), String> {
    with(|c| {
        c.execute(
            "UPDATE songs SET title = ?2, artist = ?3, album = ?4, manual = 1 WHERE id = ?1",
            params![id, title, artist, album],
        )
    })
    .map(|_| ())
}

/// 记录一次播放
pub fn mark_played(id: &str, finished: bool) -> Result<(), String> {
    let ts = now();
    with(|c| {
        c.execute(
            "UPDATE songs SET play_count = play_count + 1, last_play = ?2 WHERE id = ?1",
            params![id, ts],
        )?;
        c.execute(
            "INSERT INTO play_history (song_id, played_at, finished) VALUES (?1,?2,?3)",
            params![id, ts, if finished { 1 } else { 0 }],
        )?;
        // 只保留最近 5000 条历史，避免无限膨胀
        c.execute(
            "DELETE FROM play_history WHERE id NOT IN (SELECT id FROM play_history ORDER BY played_at DESC LIMIT 5000)",
            [],
        )?;
        Ok(())
    })
}

/// 记一次收听的排行榜计数（同一天同一设备累加）
pub fn count_play(song_id: &str, device: &str, day: &str, n: i64) -> Result<(), String> {
    if n <= 0 {
        return Ok(());
    }
    with(|c| {
        c.execute(
            "INSERT INTO play_counts (song_id, day, device_id, cnt) VALUES (?1,?2,?3,?4)
             ON CONFLICT(song_id, day, device_id) DO UPDATE SET cnt = MAX(cnt, excluded.cnt)",
            params![song_id, day, device, n],
        )?;
        Ok(())
    })
}

/// 本机播放一次（累加，不做幂等）：排行榜的本地记账
pub fn count_play_inc(song_id: &str, device: &str, day: &str) -> Result<(), String> {    if song_id.is_empty() || day.is_empty() {
        return Ok(());
    }
    with(|c| {
        c.execute(
            "INSERT INTO play_counts (song_id, day, device_id, cnt) VALUES (?1,?2,?3,1)
             ON CONFLICT(song_id, day, device_id) DO UPDATE SET cnt = cnt + 1",
            params![song_id, day, device],
        )?;
        Ok(())
    })
}

/// 排行榜：range = all / week / month
pub fn rank_list(range: &str, limit: usize) -> Value {
    match rank_list_inner(range, limit) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[rank] 查询失败: {}", e);
            Value::Array(vec![])
        }
    }
}

/// 自检用：直接数 play_counts 的行数与总和
pub fn debug_counts() -> String {
    with(|c| {
        let n: i64 = c.query_row("SELECT COUNT(*) FROM play_counts", [], |r| r.get(0))?;
        let s: i64 = c.query_row("SELECT COALESCE(SUM(cnt),0) FROM play_counts", [], |r| r.get(0))?;
        Ok(format!("行数={} 总次数={}", n, s))
    })
    .unwrap_or_else(|e| format!("查询出错: {}", e))
}

fn rank_list_inner(range: &str, limit: usize) -> Result<Value, String> {
    let days = match range {
        "week" => 7,
        "month" => 30,
        _ => 0,
    };
    let since_day = if days > 0 {
        day_str(now() - days * 86400)
    } else {
        String::new()
    };
    with(|c| {
        // 每首歌每天先收敛成「MAX(回灌历史 acct, 本机新增)」，再按歌求和。
        // 直接 SUM 全部设备行会把同一天的 acct/pc/dev-* 三份叠起来，历史被重复计一遍。
        let sql = if since_day.is_empty() {
            "SELECT song_id, SUM(v) AS c FROM (
               SELECT song_id, day, MAX(hist, live) AS v FROM (
                 SELECT song_id, day,
                        MAX(CASE WHEN device_id='acct' THEN cnt ELSE 0 END) AS hist,
                        SUM(CASE WHEN device_id<>'acct' THEN cnt ELSE 0 END) AS live
                 FROM play_counts GROUP BY song_id, day))
             GROUP BY song_id ORDER BY c DESC LIMIT ?1"
        } else {
            "SELECT song_id, SUM(v) AS c FROM (
               SELECT song_id, day, MAX(hist, live) AS v FROM (
                 SELECT song_id, day,
                        MAX(CASE WHEN device_id='acct' THEN cnt ELSE 0 END) AS hist,
                        SUM(CASE WHEN device_id<>'acct' THEN cnt ELSE 0 END) AS live
                 FROM play_counts WHERE day >= ?2 GROUP BY song_id, day))
             GROUP BY song_id ORDER BY c DESC LIMIT ?1"
        };
        let mut st = c.prepare(sql)?;
        let mut out: Vec<Value> = Vec::new();
        let mut push = |r: &rusqlite::Row| -> rusqlite::Result<Value> {
            let id: String = r.get(0)?;
            Ok(serde_json::json!({ "id": id, "count": r.get::<_, i64>(1)? }))
        };
        let rows = if since_day.is_empty() {
            st.query_map(params![limit as i64], &mut push)?
        } else {
            st.query_map(params![limit as i64, since_day], &mut push)?
        };
        for r in rows {
            if let Ok(v) = r {
                out.push(v);
            }
        }
        Ok(Value::Array(out))
    })
}

fn day_str(ts: i64) -> String {
    // 简单把时间戳换成 YYYY-MM-DD（UTC 近似，够排行榜用）
    let days = ts.div_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 最近播放（去重，按最后播放时间倒序）
pub fn recent_ids(limit: usize) -> Vec<String> {
    with(|c| {
        let mut st = c.prepare(
            "SELECT song_id FROM play_history GROUP BY song_id ORDER BY MAX(played_at) DESC LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit as i64], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// 冷却窗口内听过的歌（song_id, 最近一次 played_at 毫秒）。
/// 「接歌防重复」用它：窗口内出现过的不再接，避免几十首随机池来回转。
pub fn recent_played_since(since_ms: i64) -> Vec<(String, i64)> {
    with(|c| {
        let mut st = c.prepare(
            "SELECT song_id, MAX(played_at) AS t FROM play_history
             WHERE played_at >= ?1 AND song_id <> ''
             GROUP BY song_id ORDER BY t DESC LIMIT 3000",
        )?;
        let rows = st.query_map(params![since_ms], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })?;
        let mut out = Vec::new();
        for r in rows {
            if let Ok(x) = r {
                out.push(x);
            }
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// 曲库统计
pub fn stats() -> Value {
    with(|c| {
        let total: i64 = c.query_row("SELECT COUNT(*) FROM songs", [], |r| r.get(0))?;
        let artists: i64 = c.query_row(
            "SELECT COUNT(DISTINCT artist) FROM songs WHERE artist <> ''",
            [],
            |r| r.get(0),
        )?;
        let albums: i64 = c.query_row(
            "SELECT COUNT(DISTINCT album) FROM songs WHERE album <> ''",
            [],
            |r| r.get(0),
        )?;
        let size: i64 = c.query_row("SELECT COALESCE(SUM(size),0) FROM songs", [], |r| r.get(0))?;
        let local: i64 = c.query_row(
            "SELECT COUNT(*) FROM songs WHERE source = 'local'",
            [],
            |r| r.get(0),
        )?;
        let cloud: i64 = c.query_row(
            "SELECT COUNT(*) FROM songs WHERE source = 'webdav'",
            [],
            |r| r.get(0),
        )?;
        Ok(json!({
            "total": total,
            "artists": artists,
            "albums": albums,
            "size": size,
            "local": local,
            "cloud": cloud,
            "dbPath": db_path(),
        }))
    })
    .unwrap_or_else(|_| json!({ "total": 0, "artists": 0, "albums": 0, "size": 0, "local": 0, "cloud": 0 }))
}

/// 每日推荐（第 11 项）：按播放最多的歌手推荐未听过的歌，不足用同专辑补齐
pub fn recommend(limit: usize) -> Vec<Song> {
    with(|c| {
        // 最常听的歌手
        let mut st = c.prepare(
            "SELECT artist FROM songs WHERE artist <> '' AND play_count > 0
             GROUP BY artist ORDER BY SUM(play_count) DESC LIMIT 5",
        )?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        let mut artists = Vec::new();
        for r in rows {
            artists.push(r?);
        }
        drop(st);

        let out_sql = format!(
            "SELECT {SONG_COLS} FROM songs WHERE play_count = 0 ORDER BY RANDOM() LIMIT ?1"
        );
        let by_artist_sql = format!(
            "SELECT {SONG_COLS} FROM songs WHERE artist = ?1 AND play_count = 0 ORDER BY RANDOM() LIMIT ?2"
        );
        let mut out: Vec<Song> = Vec::new();
        let mut seen = std::collections::HashSet::new();

        for a in artists {
            if out.len() >= limit {
                break;
            }
            let mut s2 = c.prepare(&by_artist_sql)?;
            let rows = s2.query_map(params![a, (limit / 2) as i64], row_to_song)?;
            for r in rows {
                let song = r?;
                if seen.insert(song.id.clone()) {
                    out.push(song);
                }
            }
        }

        if out.len() < limit {
            let mut s3 = c.prepare(&out_sql)?;
            let rows = s3.query_map(params![limit as i64], row_to_song)?;
            for r in rows {
                let song = r?;
                if seen.insert(song.id.clone()) {
                    out.push(song);
                }
                if out.len() >= limit {
                    break;
                }
            }
        }
        out.truncate(limit);
        Ok(out)
    })
    .unwrap_or_default()
}

/* ================= 歌单 / 收藏 / 整理 / 去重 ================= */

fn parent_of(p: &str) -> String {
    std::path::Path::new(p)
        .parent()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default()
}

/// 歌单列表（含歌曲数）
pub fn pl_list() -> Value {
    with(|c| {
        let mut st = c.prepare(
            "SELECT p.id, p.name, p.kind, p.updated_at,
                    (SELECT COUNT(*) FROM playlist_songs ps WHERE ps.playlist_id = p.id)
             FROM playlists p ORDER BY p.kind = 'custom' DESC, p.updated_at DESC",
        )?;
        let rows = st.query_map([], |r| {
            let id: i64 = r.get(0)?;
            let name: String = r.get(1)?;
            let kind: String = r.get(2)?;
            let up: i64 = r.get(3)?;
            let count: i64 = r.get(4)?;
            Ok(json!({ "id": id, "name": name, "kind": kind, "count": count, "updatedAt": up }))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(Value::Array(out))
    })
    .unwrap_or_else(|_| json!([]))
}

pub fn pl_create(name: &str) -> Result<i64, String> {
    let ts = now();
    let n = name.trim().to_string();
    if n.is_empty() {
        return Err("歌单名不能为空".into());
    }
    with(|c| {
        c.execute(
            "INSERT INTO playlists (name, kind, created_at, updated_at) VALUES (?1,'custom',?2,?2)",
            params![n, ts],
        )?;
        Ok(c.last_insert_rowid())
    })
}

pub fn pl_rename(id: i64, name: &str) -> Result<(), String> {
    let n = name.trim().to_string();
    if n.is_empty() {
        return Err("歌单名不能为空".into());
    }
    let ts = now();
    with(|c| {
        c.execute(
            "UPDATE playlists SET name = ?2, updated_at = ?3 WHERE id = ?1",
            params![id, n, ts],
        )
    })
    .map(|_| ())
}

pub fn pl_delete(id: i64) -> Result<(), String> {
    with(|c| {
        c.execute("DELETE FROM playlist_songs WHERE playlist_id = ?1", params![id])?;
        c.execute("DELETE FROM playlists WHERE id = ?1", params![id])
    })
    .map(|_| ())
}

pub fn pl_add(pid: i64, song_id: &str) -> Result<(), String> {
    let ts = now();
    with(|c| {
        let pos: i64 = c
            .query_row(
                "SELECT COALESCE(MAX(pos),0) + 1 FROM playlist_songs WHERE playlist_id = ?1",
                params![pid],
                |r| r.get(0),
            )
            .unwrap_or(1);
        c.execute(
            "INSERT OR IGNORE INTO playlist_songs (playlist_id, song_id, pos, added_at) VALUES (?1,?2,?3,?4)",
            params![pid, song_id, pos, ts],
        )?;
        c.execute("UPDATE playlists SET updated_at = ?2 WHERE id = ?1", params![pid, ts])
    })
    .map(|_| ())
}

pub fn pl_remove(pid: i64, song_id: &str) -> Result<(), String> {
    with(|c| {
        c.execute(
            "DELETE FROM playlist_songs WHERE playlist_id = ?1 AND song_id = ?2",
            params![pid, song_id],
        )
    })
    .map(|_| ())
}

pub fn pl_songs(pid: i64) -> Vec<Song> {
    with(|c| {
        let sql = format!(
            "SELECT {} FROM playlist_songs p JOIN songs s ON s.id = p.song_id
             WHERE p.playlist_id = ?1 ORDER BY p.pos, p.added_at",
            SONG_COLS
                .split(',')
                .map(|x| format!("s.{}", x))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map(params![pid], row_to_song)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// 收藏切换，返回切换后的状态
pub fn fav_toggle(id: &str) -> Result<bool, String> {
    let ts = now();
    with(|c| {
        let n: i64 = c.query_row(
            "SELECT COUNT(*) FROM favorites WHERE song_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        if n > 0 {
            c.execute("DELETE FROM favorites WHERE song_id = ?1", params![id])?;
            Ok(false)
        } else {
            c.execute(
                "INSERT INTO favorites (song_id, created_at) VALUES (?1,?2)",
                params![id, ts],
            )?;
            Ok(true)
        }
    })
}

pub fn fav_ids() -> Vec<String> {
    with(|c| {
        let mut st = c.prepare("SELECT song_id FROM favorites ORDER BY created_at DESC")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

pub fn fav_songs() -> Vec<Song> {
    with(|c| {
        let sql = format!(
            "SELECT {} FROM favorites f JOIN songs s ON s.id = f.song_id ORDER BY f.created_at DESC",
            SONG_COLS
                .split(',')
                .map(|x| format!("s.{}", x))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map([], row_to_song)?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

/// 重复歌曲分组（去重清理用）：同「歌名 + 歌手」视为一组
pub fn dupe_groups(limit: usize) -> Value {
    let groups: Vec<Value> = with(|c| {
        let mut st = c.prepare(
            "SELECT lower(trim(title)) || '|' || lower(trim(artist)) AS k
             FROM songs WHERE title <> ''
             GROUP BY k HAVING COUNT(*) > 1 ORDER BY COUNT(*) DESC LIMIT ?1",
        )?;
        let keys: Vec<String> = st
            .query_map(params![limit as i64], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(st);
        let mut out: Vec<Value> = Vec::new();
        let sql = format!(
            "SELECT {SONG_COLS} FROM songs
             WHERE lower(trim(title)) || '|' || lower(trim(artist)) = ?1
             ORDER BY size DESC"
        );
        for k in keys {
            let mut st2 = c.prepare(&sql)?;
            let songs: Vec<Song> = st2
                .query_map(params![k], row_to_song)?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if songs.len() > 1 {
                out.push(json!({ "key": k, "count": songs.len(), "songs": songs }));
            }
        }
        Ok(out)
    })
    .unwrap_or_default();
    Value::Array(groups)
}

/// 删除单曲记录（清理重复项时用）
pub fn remove_song(id: &str) -> Result<(), String> {
    with(|c| {
        c.execute("DELETE FROM songs WHERE id = ?1", params![id])?;
        c.execute("DELETE FROM playlist_songs WHERE song_id = ?1", params![id])?;
        c.execute("DELETE FROM favorites WHERE song_id = ?1", params![id])
    })
    .map(|_| ())
}

/// 整理归档后同步新路径
pub fn update_path(id: &str, path: &str) -> Result<(), String> {
    let folder = parent_of(path);
    let ts = now();
    with(|c| {
        c.execute(
            "UPDATE songs SET local_path = ?2, folder = ?3, modified_at = ?4 WHERE id = ?1",
            params![id, path, folder, ts],
        )
    })
    .map(|_| ())
}

/// 列出可整理的目标（按歌手 / 专辑聚合本地文件）
pub fn organize_plan(by: &str) -> Value {
    let col = if by == "album" { "album" } else { "artist" };
    let items: Vec<Value> = with(|c| {
        let sql = format!(
            "SELECT CASE WHEN {col} = '' THEN '未知' ELSE {col} END AS g, COUNT(*) , SUM(size)
             FROM songs WHERE local_path <> '' GROUP BY g ORDER BY 2 DESC"
        );
        let mut st = c.prepare(&sql)?;
        let rows = st.query_map([], |r| {
            let name: String = r.get(0)?;
            let count: i64 = r.get(1)?;
            let size: i64 = r.get(2)?;
            Ok(json!({ "name": name, "count": count, "size": size }))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default();
    Value::Array(items)
}


// ================= 第 18 项：音频特征 =================

pub fn save_features(id: &str, f: &crate::analyze::Features) -> Result<(), String> {
    let js = feat_to_json(f);
    with(|c| {
        c.execute(
            "INSERT INTO audio_features (song_id,bpm,root,major,key_conf,loud_db,dur,at,feat_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
             ON CONFLICT(song_id) DO UPDATE SET
               bpm=?2, root=?3, major=?4, key_conf=?5, loud_db=?6, dur=?7, at=?8, feat_json=?9",
            params![
                id,
                f.bpm,
                f.root as i64,
                if f.major { 1i64 } else { 0i64 },
                f.key_conf,
                f.loud_db,
                f.dur,
                now(),
                js
            ],
        )?;
        Ok(())
    })
}

/// 把 v2 特征序列化成一行 JSON（存库 + 上云共用同一份格式）
pub fn feat_to_json(f: &crate::analyze::Features) -> String {
    json!({
        "v": f.ver,
        "bpm": f.bpm,
        "root": f.root,
        "major": f.major,
        "keyConf": f.key_conf,
        "loud": f.loud_db,
        "dur": f.dur,
        "head": f.head.to_vec(),
        "tail": f.tail.to_vec(),
        "headDb": f.head_db,
        "tailDb": f.tail_db,
        "tailOnset": f.tail_onset,
        "kick": f.kick_hz,
        "mid": f.mid,
        "beatConf": f.beat_conf
    })
    .to_string()
}

fn arr12(v: Option<&Value>) -> [f32; 12] {
    let mut out = [0f32; 12];
    if let Some(a) = v.and_then(|x| x.as_array()) {
        for (i, item) in a.iter().take(12).enumerate() {
            out[i] = item.as_f64().unwrap_or(0.0) as f32;
        }
    }
    out
}

pub fn feat_from_value(v: &Value) -> crate::analyze::Features {
    let f = |k: &str| v.get(k).and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
    crate::analyze::Features {
        bpm: f("bpm"),
        root: v.get("root").and_then(|x| x.as_i64()).unwrap_or(0) as u8,
        major: v.get("major").and_then(|x| x.as_bool()).unwrap_or(true),
        key_conf: f("keyConf"),
        loud_db: f("loud"),
        dur: f("dur") as f64,
        head: arr12(v.get("head")),
        tail: arr12(v.get("tail")),
        head_db: f("headDb"),
        tail_db: f("tailDb"),
        tail_onset: f("tailOnset"),
        kick_hz: f("kick"),
        mid: f("mid"),
        beat_conf: f("beatConf"),
        ver: v.get("v").and_then(|x| x.as_i64()).unwrap_or(0) as u8,
    }
}

pub fn features_of(id: &str) -> Option<crate::analyze::Features> {
    with(|c| {
        c.query_row(
            "SELECT feat_json FROM audio_features WHERE song_id=?1",
            params![id],
            |r| r.get::<_, String>(0),
        )
    })
    .ok()
    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
    .map(|v| feat_from_value(&v))
}

/// 全库特征一次性取出（next_similar 打分用，避免 807 次单查）
pub fn features_all() -> Vec<(String, crate::analyze::Features)> {
    with(|c| {
        let mut st = c.prepare(
            "SELECT song_id, feat_json FROM audio_features WHERE feat_json <> ''",
        )?;
        let rows = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut v = Vec::new();
        for x in rows {
            let (id, js) = x?;
            if let Ok(val) = serde_json::from_str::<Value>(&js) {
                v.push((id, feat_from_value(&val)));
            }
        }
        Ok(v)
    })
    .unwrap_or_default()
}

/// 还没有特征的歌曲 id（用于批量分析）
pub fn ids_without_features(limit: usize) -> Vec<String> {
    let r = with(|c| {
        let mut st = c.prepare(
            "SELECT s.id FROM songs s
             LEFT JOIN audio_features f ON f.song_id = s.id
             WHERE f.song_id IS NULL OR f.feat_json = '' LIMIT ?1",
        )?;
        let rows = st.query_map(params![limit as i64], |r| r.get::<_, String>(0))?;
        let mut v = Vec::new();
        for x in rows {
            v.push(x?);
        }
        Ok(v)
    });
    r.unwrap_or_default()
}

pub fn feature_stats() -> (i64, i64) {
    let done = with(|c| {
        c.query_row(
            "SELECT COUNT(*) FROM audio_features WHERE feat_json <> ''",
            [],
            |r| r.get::<_, i64>(0),
        )
    })
    .unwrap_or(0);
    let total = with(|c| c.query_row("SELECT COUNT(*) FROM songs", [], |r| r.get::<_, i64>(0))).unwrap_or(0);
    (done, total)
}

/// 云端同步用的稳定键：优先「文件夹/文件名」（同一 NAS 上唯一且跨机器稳定），
/// 本地散装歌退回「标题|歌手|时长」。
/// 注意不能用 songs.sid —— 那是 NAS 服务器 id，全库只有同一个值。
fn stable_key(folder: &str, file_name: &str, title: &str, artist: &str, dur: f32) -> String {
    let f = folder.trim().trim_matches('/');
    let n = file_name.trim();
    if !n.is_empty() {
        return format!("f:{}/{}", f.to_lowercase(), n.to_lowercase());
    }
    format!(
        "ta:{}|{}|{}",
        title.trim().to_lowercase(),
        artist.trim().to_lowercase(),
        dur.round() as i64
    )
}

/// 导出全库特征，形如 {"v":2,"songs":{"f:目录/文件名":{...特征...},"ta:...":{...}}}
pub fn features_export() -> Value {
    let rows = with(|c| {
        let mut st = c.prepare(
            "SELECT s.id, s.title, s.artist, s.folder, s.file_name, f.feat_json FROM songs s
             JOIN audio_features f ON f.song_id = s.id
             WHERE f.feat_json <> ''",
        )?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
            ))
        })?;
        let mut v = Vec::new();
        for x in rows {
            v.push(x?);
        }
        Ok(v)
    })
    .unwrap_or_default();

    let mut songs = serde_json::Map::new();
    let stamp = now();
    for (_id, title, artist, folder, file_name, js) in rows {
        if let Ok(mut fv) = serde_json::from_str::<Value>(&js) {
            let dur = fv.get("dur").and_then(|x| x.as_f64()).unwrap_or(0.0) as f32;
            let key = stable_key(&folder, &file_name, &title, &artist, dur);
            if let Some(o) = fv.as_object_mut() {
                o.insert("at".into(), json!(stamp));
            }
            songs.insert(key, fv);
        }
    }
    json!({ "v": 2, "at": stamp, "songs": songs })
}

/// 把云端特征灌回库里（只补本地缺的/更旧的），返回写入条数
pub fn features_import(v: &Value) -> usize {
    let entries = match v.get("songs").and_then(|x| x.as_object()) {
        Some(m) => m,
        None => return 0,
    };
    let songs = with(|c| {
        let mut st = c.prepare("SELECT id, title, artist, folder, file_name FROM songs")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        let mut v = Vec::new();
        for x in rows {
            v.push(x?);
        }
        Ok(v)
    })
    .unwrap_or_default();

    let mut by_f: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut by_ta: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for (id, title, artist, folder, file_name) in songs {
        if !file_name.trim().is_empty() {
            by_f.insert(
                format!(
                    "{}/{}",
                    folder.trim().trim_matches('/').to_lowercase(),
                    file_name.trim().to_lowercase()
                ),
                id.clone(),
            );
        }
        by_ta.insert(
            format!(
                "{}|{}",
                title.trim().to_lowercase(),
                artist.trim().to_lowercase()
            ),
            id,
        );
    }

    let mut n = 0usize;
    let _ = with(|c| {
        for (key, fv) in entries {
            let id = if let Some(rest) = key.strip_prefix("f:") {
                by_f.get(rest).cloned()
            } else if let Some(body) = key.strip_prefix("ta:") {
                let head: Vec<&str> = body.split('|').collect();
                if head.len() >= 2 {
                    by_ta
                        .get(&format!("{}|{}", head[0], head[1]))
                        .cloned()
                } else {
                    None
                }
            } else {
                None
            };
            let id = match id {
                Some(x) => x,
                None => continue,
            };
            let at = fv.get("at").and_then(|x| x.as_i64()).unwrap_or(0);
            let cur_at: i64 = c
                .query_row(
                    "SELECT at FROM audio_features WHERE song_id=?1",
                    params![id],
                    |r| r.get(0),
                )
                .unwrap_or(-1);
            if cur_at >= at && cur_at > 0 {
                continue;
            }
            let js = fv.to_string();
            let _ = c.execute(
                "INSERT INTO audio_features (song_id,at,feat_json) VALUES (?1,?2,?3)
                 ON CONFLICT(song_id) DO UPDATE SET at=?2, feat_json=?3",
                params![id, at.max(now()), js],
            );
            n += 1;
        }
        Ok(())
    });
    n
}

/* ---------------- 切换账号用：播放次数 / 播放历史的整体导出、清空、灌入 ---------------- */

/// 导出播放次数（按「歌曲 + 日期」聚合），只取最近多少天的行
/// 导出用于上云：(song_id, day, cnt)。
/// cnt 口径 = **只算本机自己听的增量**（`pc/dev-*`），不含服务端回灌的 `acct` 那份。
/// 之前用 MAX(acct, 本机) 上传，等于把别的设备听的次数署到自己名下：
/// 两台各听 1 次，A 上传时带上 B 的 1 次，服务端 MAX 之后看起来就像 A 听了 2 次。
/// 服务端自己按 (song, day, device) 落账，客户端只报增量，合并交给服务端。
pub fn counts_dump(limit_rows: usize) -> Result<Vec<(String, String, i64)>, String> {
    with(|c| {
        let mut stmt = c.prepare(
            "SELECT song_id, day, SUM(cnt) AS live
             FROM play_counts WHERE device_id<>'acct'
             GROUP BY song_id, day
             ORDER BY day DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit_rows as i64], |r| {
                let live: i64 = r.get(2)?;
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, live))
            })?
            .filter_map(|x| x.ok())
            .filter(|(_, _, n)| *n > 0)
            .collect::<Vec<_>>();
        Ok(rows)
    })
}

pub fn counts_clear() -> Result<(), String> {
    with(|c| {
        c.execute("DELETE FROM play_counts", [])?;
        Ok(())
    })
}

/// 灌入播放次数：同键取最大值（幂等，重复灌入不会把数刷大）
pub fn counts_put(rows: &[(String, String, i64)]) -> Result<usize, String> {
    with_tx(|tx| {
        let mut n = 0usize;
        for (id, day, cnt) in rows {
            if id.is_empty() || day.is_empty() || *cnt <= 0 {
                continue;
            }
            tx.execute(
                "INSERT INTO play_counts (song_id, day, device_id, cnt) VALUES (?1,?2,'acct',?3)
                 ON CONFLICT(song_id, day, device_id) DO UPDATE SET cnt = MAX(cnt, excluded.cnt)",
                params![id, day, cnt],
            )?;
            n += 1;
        }
        Ok(n)
    })
}

/// 导出最近若干条播放历史
pub fn history_dump(limit: usize) -> Result<Vec<(String, i64, bool)>, String> {
    with(|c| {
        let mut stmt = c.prepare(
            "SELECT song_id, played_at, finished FROM play_history ORDER BY played_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)? != 0,
                ))
            })?
            .filter_map(|x| x.ok())
            .collect::<Vec<_>>();
        Ok(rows)
    })
}

pub fn history_clear() -> Result<(), String> {
    with(|c| {
        c.execute("DELETE FROM play_history", [])?;
        Ok(())
    })
}

/// 灌入播放历史：同一首歌同一时间戳只留一条，最后仍按 5000 条截断
pub fn history_put(rows: &[(String, i64, bool)]) -> Result<usize, String> {
    with(|c| {
        let mut n = 0usize;
        for (id, ts, fin) in rows {
            if id.is_empty() || *ts <= 0 {
                continue;
            }
            let exists: i64 = c.query_row(
                "SELECT COUNT(1) FROM play_history WHERE song_id = ?1 AND played_at = ?2",
                params![id, ts],
                |r| r.get(0),
            )?;
            if exists > 0 {
                continue;
            }
            c.execute(
                "INSERT INTO play_history (song_id, played_at, finished) VALUES (?1,?2,?3)",
                params![id, ts, if *fin { 1 } else { 0 }],
            )?;
            n += 1;
        }
        c.execute(
            "DELETE FROM play_history WHERE id NOT IN (SELECT id FROM play_history ORDER BY played_at DESC LIMIT 5000)",
            [],
        )?;
        Ok(n)
    })
}

/* ---------------- 歌词匹配：状态与写入记录 ---------------- */

pub fn lyr_state_put(id: &str, state: &str, lines: i64, note: &str) {
    let ts = now();
    let _ = with(|c| {
        c.execute(
            "INSERT INTO lyric_state (song_id,state,lines,note,at) VALUES (?1,?2,?3,?4,?5)
             ON CONFLICT(song_id) DO UPDATE SET state=?2, lines=?3, note=?4, at=?5",
            params![id, state, lines, note, ts],
        )?;
        Ok(())
    });
}

pub fn lyr_state_all() -> Vec<(String, String, i64, String)> {
    with(|c| {
        let mut st = c.prepare("SELECT song_id,state,lines,note FROM lyric_state")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}

pub fn lyr_write_put(
    id: &str,
    path: &str,
    platform: &str,
    cand_id: &str,
    old_text: &str,
    old_existed: bool,
    new_text: &str,
) -> Result<(), String> {
    let ts = now();
    with(|c| {
        c.execute(
            "INSERT INTO lyric_writes (song_id,path,platform,cand_id,old_text,old_existed,new_text,at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
             ON CONFLICT(song_id) DO UPDATE SET path=?2, platform=?3, cand_id=?4,
             old_text=?5, old_existed=?6, new_text=?7, at=?8",
            params![id, path, platform, cand_id, old_text, if old_existed { 1 } else { 0 }, new_text, ts],
        )?;
        Ok(())
    })
}

/// (song_id, path, platform, cand_id, old_text, old_existed, new_text, at)
pub fn lyr_write_get(id: &str) -> Option<(String, String, String, String, String, bool, String, i64)> {
    with(|c| {
        let r = c.query_row(
            "SELECT song_id,path,platform,cand_id,old_text,old_existed,new_text,at
             FROM lyric_writes WHERE song_id = ?1",
            params![id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)? != 0,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                ))
            },
        );
        match r {
            Ok(v) => Ok(Some(v)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e),
        }
    })
    .unwrap_or(None)
}

pub fn lyr_write_del(id: &str) -> Result<(), String> {
    with(|c| {
        c.execute("DELETE FROM lyric_writes WHERE song_id = ?1", params![id])?;
        Ok(())
    })
}

pub fn lyr_writes() -> Vec<(String, String, i64, String)> {
    with(|c| {
        let mut st = c.prepare("SELECT song_id,platform,at,path FROM lyric_writes ORDER BY at DESC")?;
        let rows = st.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    })
    .unwrap_or_default()
}
