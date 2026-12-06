# FnMusic

自建音乐库播放器：**Rust 服务端 + Tauri 桌面端 + 单文件网页端**，三端共用一个 SQLite 曲库。

> 本项目**不包含任何音乐文件**，只提供播放器本身。你需要自备音乐库（FLAC / MP3 / AAC / OGG / WAV 等，递归扫描）。

## 特点

- 服务端直接读本地盘上的音乐目录，不经过 WebDAV 中转，拖动进度响应快
- 桌面前端用 Tauri 打包，界面资源编译进 exe，单文件分发
- 网页端就是服务端吐出来的一个 `index.html`，手机浏览器 / PWA 直接用
- 歌词、封面、听歌统计、歌单、收藏、播放进度全部由服务端持有，多端天然一致

## 架构

```
                    ┌──────────────────────────────┐
   FLAC 文件  ────► │  服务端 (Rust / axum)         │
   /music/*.flac    │  SQLite: 账号/曲库/收藏/歌单/  │
                    │  进度/次数/界面偏好            │
                    └───────┬──────────────┬───────┘
                            │ HTTPS+token  │
              ┌─────────────┘              └──────────────┐
              ▼                                           ▼
   Windows 桌面端 (Tauri)                          网页 / 手机浏览器
   - 本地 SQLite 只做缓存（songs/covers/...）      - localStorage 只存 token、
   - outbox 表暂存未上传操作                        主题、outbox
   - 定时拉/推                                     - 每次启动拉 snapshot
```

**铁律**：服务端是唯一数据源。客户端只持有缓存和「待上传队列」，不做 write-through。

曲库扫描只发生在服务端（`POST /api/library/scan`），客户端永远只 `GET /api/songs`；
音频永远走 `GET /api/stream/:id`（支持 Range），封面走 `GET /api/cover/:id`。

## 快速开始

### 1. 服务端（Docker，推荐）

```bash
docker build -t fnmusic-server ./server
docker run -d --name fnmusic \
  -p 8787:8787 \
  -v /path/to/data:/data \
  -v /path/to/music:/music:ro \
  -e FNM_OPEN_REGISTER=1 \
  fnmusic-server
```

或者用仓库自带的 compose（先把注释里的路径改成你自己的）：

```bash
cd server && docker compose up -d --build
```

起来之后 `curl http://127.0.0.1:8787/api/health` 应该返回 JSON。
扫库：带上登录 token 调 `POST /api/library/scan`，等它把 `/music` 扫完。

### 2. 网页端

服务端已经内置网页端（`server/web/index.html` 编译进二进制，也可以在运行时用 `FNM_WEB` 指向外部目录覆盖）。
浏览器打开 `http://<你的地址>:8787/` 即可，手机上可以「添加到主屏幕」当 PWA 用。

### 3. 桌面端

```bash
cd src-tauri
cargo build --release     # 约 3 分钟
```

产物在 `target/release/fnmusic.exe`。首次打开会让你填服务端地址和账号。
（打安装包用 `cargo tauri build`，需要额外装 Tauri CLI。）

### 从源码直接跑服务端（开发用）

```bash
cd server
cargo run                 # 默认端口 8787
```

环境要求：Rust 1.90+（MSVC toolchain），Windows 上还需要 VS Build Tools 2022 与 Windows SDK；
桌面端还需要 WebView2 运行时（Win11 自带）。

## 配置

全部通过环境变量，均有默认值：

| 变量 | 默认值 | 说明 |
|---|---|---|
| `FNM_PORT` | `8787` | 监听端口 |
| `FNM_DB` | `fnmusic-server.db` | SQLite 数据库路径（容器里建议 `/data/...`） |
| `FNM_MEDIA` | `/music`（存在时） | 本地音乐目录；留空且 `/music` 不存在则退化为 WebDAV 代理模式 |
| `FNM_WEB` | 空 | 外部网页目录，用于不重建镜像就换 UI |
| `FNM_OPEN_REGISTER` | `0` | 是否允许自助注册，`1` 才开 |
| `FNM_DAV` / `FNM_DAV_USER` / `FNM_DAV_PASS` | 空 / `demo` / 空 | 仅 WebDAV 代理模式需要 |
| `FNM_TRANSCODE` | 与 db 同级的 `transcode/` | 省流用 128k AAC 缓存目录 |
| `FNM_TRANSCODE_MAX_MB` | `5120` | 转码缓存上限，超出按最久未用淘汰 |
| `FNM_TRANSCODE_CONC` | `2` | 同时转码的路数 |
| `FNM_FFMPEG` | `ffmpeg` | ffmpeg 可执行文件路径（镜像里已装） |

## 目录结构

```
server/        Rust 服务端（axum + rusqlite），内含 web/ 网页端与 Dockerfile
src-tauri/     桌面端（Tauri v2），Rust 侧负责播放、同步、扫描分析
ui/            桌面端界面（纯静态 HTML/JS，编译期嵌入 exe）
docs/          开发文档、iOS 自签装机说明
```

## 已知限制

- 桌面端只做了 Windows；iOS 有自签安装流程（见 `docs/iOS-自签装机.md`），Android 未做
- 服务端没有用户隔离：一个实例一套曲库，多账号共享
- 曲库元数据只读文件名与内嵌标签，不做联网刮削

## 开发文档

接口、数据表、发布流程和踩坑记录见 [docs/开发文档.md](docs/开发文档.md)。

## License

MIT
