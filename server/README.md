# FnMusic 服务端（唯一数据源）

多端共用的一台小服务：账户、曲库索引、收藏、歌单、播放进度、听歌次数全在这里。
桌面端和 PWA 都只是客户端，本地不再各存一份业务数据。

## 音源：默认本地读盘

服务端和音乐文件在同一台 NAS 上，所以音频**直接从挂载目录读**，不再绕 WebDAV：

```
浏览器/PWA  ──/api/stream/:id──▶  容器内 /music/xxx.flac   （read 直读，Range 原生支持）
```

- 环境变量 `FNM_MEDIA` 指向容器里的音乐挂载点（默认 `/music`）。
- 索引里的 `url` 统一存**相对路径**（`/music/红豆 - 王菲.flac` → `红豆 - 王菲.flac`），
  服务端自己拼绝对路径；历史数据里带 `https://…/music/` 的完整 URL 会被自动剥掉前缀。
- `FNM_MEDIA` 留空则退回旧的 WebDAV 代理模式（`FNM_DAV` / `FNM_DAV_USER` / `FNM_DAV_PASS`）。
- 歌词读同目录同名 `.lrc`，UTF-8 和 GBK/GB18030 都能解。

## 跑起来（飞牛 NAS，推荐 compose）

`docker-compose.yml` 已经把 `/music` 卷和 `FNM_MEDIA=/music` 配好了：

```bash
cd /vol2/1000/docker/fnmusic      # 放 compose 的目录（按 fnOS 文件管理器里的实际路径改）
MUSIC_DIR=/vol3/1000/music docker compose up -d --build
docker compose logs -f            # 看有没有 SQLite / 端口报错
```

> 路径没有固定答案，按 `df -h` 或文件管理器里看到的实际存储空间来写。**飞牛上音乐通常在第 3 个存储空间（`/vol3/...`）、程序和数据在第 2 个（`/vol2/...`）**，两者别混。老版本 README 里写的 `/vol1/...` 是错的示例。

宿主机音乐目录不是 `/vol3/1000/music` 时，照抄自己的路径：

```bash
MUSIC_DIR=/path/to/music docker compose up -d --build
```

8787 被占用就改 `docker-compose.yml` 里 `ports` **左边**那个数字（`8788:8787`），右边别动。

```powershell
# Windows 本机直接跑（调试用）
$env:FNM_PORT="8787"
$env:FNM_DB="C:\fnmusic\fnmusic-server.db"
$env:FNM_MEDIA="Z:\music"          # 映射到本机的音乐目录；留空则走 WebDAV
.\fnmusic-server.exe
```

## 验证

```bash
# 1) 服务活着、音源模式是 local
curl http://<NAS-IP>:8787/api/health
# {"ok":true,"name":"fnmusic-server","media":"local",...}

# 2) 曲库能查（要 token）
TOKEN=$(curl -s -X POST http://<NAS-IP>:8787/api/login \
  -H 'Content-Type: application/json' -d '{"name":"你的账号","pass":"密码"}' \
  | sed -E 's/.*"token":"([^"]+)".*/\1/')
curl -H "Authorization: Bearer $TOKEN" http://<NAS-IP>:8787/api/songs | head -c 400

# 3) 拖动进度条用的 Range
curl -s -o /dev/null -D - -H "Authorization: Bearer $TOKEN" \
  -H "Range: bytes=0-1023" http://<NAS-IP>:8787/api/stream/<song-id> | grep -i -E 'HTTP/|content-range'
# 期望：HTTP/1.1 206 Partial Content ＋ content-range: bytes 0-1023/<总长>
```

容器日志里应只有一行 `音源模式：本地目录 /music`；出现 `SQLite` / `端口占用` 才是真报错。

## 接口

| 方法 | 路径 | 说明 |
|---|---|---|
| GET | `/api/health` | 健康检查（含 `media` 模式） |
| POST | `/api/register` | 建账号，第一个账号自动放行 |
| POST | `/api/login` | 登录拿 token（穿 `device` 顺便登记设备） |
| GET | `/api/snapshot?since=0` | 全量/增量快照：曲库 + 收藏 + 歌单 + 进度 + 次数 |
| POST | `/api/library/sync` | 桌面端把扫描结果推上来（url 自动归一化成相对路径） |
| GET | `/api/songs?q=&limit=` | 曲库查询 |
| GET/PUT | `/api/progress` | 播放进度，按 `at` 时间戳较新者胜 |
| POST | `/api/fav` | 收藏 / 取消 |
| POST | `/api/playlist`、`/api/playlist/:id/add` | 歌单 |
| POST | `/api/counts` | 听歌次数（song + day + device 取最大，跨设备求和） |
| GET | `/api/recent?hours=5` | 冷却窗口内播过的歌（`{id, at}`），两端「接歌防重复」用 |
| GET | `/api/stream/:id` | 音频流，Range 直读，CORS 全开 |
| GET | `/api/stream/:id?q=aac128` | 128k AAC 缓存；首次触发 ffmpeg 转码，转不出静默回退原始流 |
| POST/GET | `/api/transcode/prewarm` | 起一次全库预热 / 查进度（幂等，已在跑只回进度） |
| POST | `/api/transcode/prewarm/stop` | 停止预热（当前这首转完就停，缓存全留） |
| GET | `/api/lyric/:id` | 同目录 .lrc |

除 health / register / login 外都要 `Authorization: Bearer <token>`。

### 省流：128k AAC 转码与全库预热

- 缓存文件：`$FNM_TRANSCODE/<md5(歌曲相对路径)>_aac128.m4a`，容器里默认 `/data/transcode`；失败留同名 `.failed`，坏文件不反复重试。
- 转码参数：`-vn -c:a aac -b:a 128k -ac 2 -ar 44100 -movflags +faststart`（moov 前置，浏览器不用下完就能拖进度）。
- 为什么不实时转：转码流没有固定长度，一 seek 就断，音乐播放器必须能拖进度条。
- 预热为什么在服务端：客户端自己预热要把成品从 NAS 拉下来再丢掉，804 首约 **3.4GB 上行**白烧；服务端转只花 CPU（实测 804 首、2 路并发约 40 分钟）。
- 并发：所有转码（点播 + 预热）共用一把信号量 `FNM_TRANSCODE_CONC`（默认 2），预热不会把点播挤掉。
- 容量：`FNM_TRANSCODE_MAX_MB` 默认 5120，超了按最久未访问（atime，退化到 mtime）删到限额内。全量约 3.4GB，正常不会触发；**别把上限调到 3.4GB 以下**，否则会边转边删。
- 网页端入口：设置 → 存储 → 「预热全部歌曲」，行下方有进度条。

## 环境变量

| 变量 | 默认 | 说明 |
|---|---|---|
| `FNM_PORT` | `8787` | 监听端口 |
| `FNM_DB` | `fnmusic-server.db` | 容器里建议 `/data/fnmusic-server.db` |
| `FNM_MEDIA` | 空 | 本地音乐根目录；容器里是 `/music`，留空回退 WebDAV |
| `FNM_DAV` / `FNM_DAV_USER` / `FNM_DAV_PASS` | — | 仅 WebDAV 模式使用 |
| `FNM_OPEN_REGISTER` | `0` | `1` 允许继续注册（第一个账号始终放行，不用改这个） |
| `FNM_WEB` | `/web` | 网页 7 文件的目录；改了它就不用重建镜像 |
| `FNM_TRANSCODE` | `<db 同级>/transcode` | AAC 缓存目录，容器里是 `/data/transcode` |
| `FNM_TRANSCODE_CONC` | `2` | 转码并发（点播 + 预热共用），上限 8；NAS 别开大 |
| `FNM_TRANSCODE_MAX_MB` | `5120` | 缓存上限（MB），超了按最久未访问淘汰 |
| `FNM_FFMPEG` | `ffmpeg` | ffmpeg 路径；找不到就整体降级为直出原始流 |
