# FnMusic 安全审查修复记录（2026-12-09 夜间）

基线：`97e3f61`（= 本地 `aca4965` 的同一棵树）。
本文件对应补丁：`fnmusic-fixes-20261209.patch`。

---

## 一、已经改完并验证的

### 1. SEC-001 在线搜索解析器执行任意代码（Critical）

`ui/search-online.js` 原来的 `parseLoose()` 在 `JSON.parse` 失败后走 `Function('return (' + s + ')')()`，而数据源是 `http://search.kuwo.cn/r.s`（全仓库唯一的明文 HTTP 端点）。中间人篡改响应即可在页面里执行脚本，进而调用全部 `invoke` 命令（`csp: null` + `withGlobalTauri: true`）。

改法：写了一个只认数据、不认代码的极小解析器（约 120 行），支持单引号字符串、裸键名、数字、true/false/null、`\uXXXX` 转义，另有 4MB 长度上限、32 层嵌套上限、`__proto__` 丢弃。全程不出现 `eval` / `Function`。

验证：`node tools/test-parse-loose.js` → **13 项全过**，含 11 条攻击载荷（自执行函数、模板字符串、正则字面量、`new Date()`、原型污染）全部返回 null 且无一执行。

### 2. SEC-002 WebDAV 凭据外送（Critical）

`dav::abs_url()` 对以 `http(s)://` 开头的 path 直接原样返回，而 `dav_request` / `dav_get` / `file_delete` / `file_exists` / `cover` / `feats` / `player` 七处会无条件附加 `Authorization: Basic <NAS账号>:<密码>`。绝对 URL 一旦可控，就是凭据外送。

改法：
- 新增 `dav::auth_for(server, url)`：只有目标 URL 的 **scheme + host + port** 与音源 `baseUrl` 完全一致才返回认证头。协议也算在内，防止 https 音源被一个 http 绝对地址拖成明文。
- 七处调用全部改成 "先判断再带凭据"。
- `files.rs` 新增 `safe_rel()`：删除/探测只接受音源目录内的相对路径，拒绝任何 `://` 和 `..` 跳级。

验证：独立测试床 `cargo test` 4 组全过，覆盖同域、大小写、`gmuzi.asia.evil.com` 后缀欺骗、协议降级、内网 IP 切换、`..` 穿越。**这一组测试当场抓出一个真 bug**：初版只比对 host:port，`http://gmuzi.asia:8787` 与 `https://...` 会被判同源，已修。

### 3. SEC-004 全局跳过证书校验（High）

26 处 `danger_accept_invalid_certs(true)`（桌面端 25 + 服务端 1）。实测 `gmuzi.asia` 是 Let's Encrypt 正规证书（`CN=YR2`，有效期到 2027-03-05，链校验通过），当初关校验只是模板复制遗留。

改法：
- 桌面端 25 处全部删除，默认走系统根校验。
- 音源自签场景留了显式开关：`config.json` 里 `servers[].allowInsecure: true`（默认 false），只有浏览器才走放宽版 client。
- 服务端 WebDAV 客户端改成 `FNM_DAV_INSECURE=1` 才放宽，默认严格。

注意：服务端当前是 `media: local`，那条 WebDAV 路径本来就没启用。

### 4. SEC-003 登出不失效 / Token 永久有效（High）

`logout` 只做了 `uid_of` 校验就返回 ok，`token_user` 只按 token 查、不看过期。结果：登出后 token 一直能用，且明文入库。

改法：
- `logout` 真正 `DELETE` 掉 token，返回 `revoked` 字段。
- `token_issue` 只把 **SHA-256** 写库，不存明文。
- `token_user` 命中后顺手把老的明文记录升级成哈希（不需要全端重新登录），并带 90 天闲置过期。

### 5. BUG-001 Range 越界返回 `206` + 整个文件（Medium）

`parse_range` 返回 `Option`，把"头看不懂"和"越界"混成一种，越界时退回 `(0, len-1)` 但 `partial` 仍为真 → 回 206 却给整文件；另外 `len == 0` 时 `len - 1` 会整型下溢。

改法：改成三态 `RangeSpec { Full, Part, Unsatisfiable }`。看不懂 → 200 整文件；越界 → **416** + `Content-Range: bytes */len`；`len == 0` 不再下溢。

验证：`cargo test` → **5 项全过**（含 416 语义与空文件下溢）。

### 6. BUG-002 转码超时不杀 ffmpeg（Medium）

原来 `spawn_blocking` 外层套 `tokio::time::timeout`，超时只是放弃等待：ffmpeg 继续跑、临时文件继续写、`Semaphore` 许可却已经还回去，并发能突破上限。临时文件名固定 `{key}.part`，同 key 并发互相覆盖。

改法：`run_ffmpeg` 内部改成 `spawn` + 120ms 轮询，到 90s 主动 `kill` 再 `wait`；stderr 边跑边读完，避免管道写满卡死；临时文件名带 pid + 自增序号；外层 timeout 去掉，许可跟着 `job.await` 一起释放。

### 7. BUG-003 扫库跟随符号链接（Low）

`walk_audio` 用 `p.is_dir()`（跟随链接），无 visited 集合，链接指回上层会无限递归。

改法：改用 `entry.file_type()`，符号链接一律跳过；加 12 层深度上限 + 已访问目录集合（canonicalize）。

### 8. BUG-004 音源找不到时静默退回第一台（Low）

`find_server` 结尾 `.or_else(|| list.first())`。删文件、取封面这类写操作会落到错误的机器上。

改法：id 为空才退回第一台；id 明确给了但找不到就返回 None，由上层报错。

### 9. SEC-006 通用 HTTP 通道无大小上限（Medium）

`net::http_fetch` 用 `r.bytes()` 全量入内存。

改法：响应 8MB 上限（流式读取，超限中断）、请求体 4MB 上限。这是插件绕 CORS 的必要通道，不能砍，只能限长。

### 10. SEC-007 封面下载无上限（Low）

改法：先看 `Content-Length`，再按块读并卡 12MB；解码前先读文件头判断像素，超过 8000×8000 不解码（防解压炸弹）。

### 11. SEC-005 CORS 放开（Medium）

改成：设置 `FNM_ALLOW_ORIGINS=https://a.com,https://b.com` 即只放行这些来源；不设置则维持原来的放开行为。

**为什么不默认收紧**：网页端与接口同源，但客户端有个"接口地址"可填别的域名（`fnm.apiBase`）的功能，一刀切会把你手机/PWA 打掉。认证走 `Authorization` 头不是 Cookie，没有传统 CSRF，实际风险本来就低。

### 12. INF-001 零测试 / 无质量闸门（Info）

新增：
- `tools/test-parse-loose.js`（13 项断言）
- `server/src/dav.rs` 里的 `#[cfg(test)] mod tests`（5 项）
- `.github/workflows/check.yml`：服务端 `clippy -D warnings` + `cargo test`，前端 `node --check ui/*.js` + 解析器回归。写成独立 workflow，**不会影响 `server-image.yml` 出镜像**。

---

## 二、明确没改的（原因写清楚）

| 项 | 原因 |
|---|---|
| SEC-008 `config.json` 里 token 与 NAS 密码明文 | 要上 Windows DPAPI 得加 `windows` crate 依赖并把配置格式迁移成密文，属于"改了要重新登录 + 有回滚风险"的一类，没敢在你睡觉时动。单独一轮再做。 |
| `ui/search-online.js` 里 `new Function(code)` 插件加载器 | 不是漏洞，是 LX 音源插件的加载方式（`source.rs` 从本机目录读插件，Rust 侧注释写明不做 eval）。前提是"插件 = 完全可信的本地代码"，这条已经写进审查报告。 |
| `db.rs` 启动清理 `DELETE FROM play_counts ...` | 幂等、有注释、是有意设计，判定不是 Bug。 |

---

## 三、验证状态（重要）

| 范围 | 怎么验的 | 结果 |
|---|---|---|
| 服务端 Rust | 云主机 + 本地 Windows 各跑一遍 `cargo check` / `cargo test` | 编译通过，单测 5/5（两端一致） |
| 前端 JS | `node --check` + 解析器回归 | 通过，13/13 |
| 解析器真实数据 | 抓一份真实酷我响应（73KB）喂给新解析器 | 解析成功，30 条结果，6ms |
| 桌面端 Rust 逻辑 | 独立测试床跑 `same_host` / `safe_rel` | 4/4 通过 |
| 桌面端整体编译 | 本地 `cargo check` + `cargo build --release` | 通过，2m22s |
| 运行时连通（关键） | 启动新 exe，查 TCP 连接 | 严格证书校验下仍连上 `10.10.10.2:8787` 与公网 `:8787`，说明去掉 `danger_accept_invalid_certs` 没有打断任何链路 |

产物：`fnmusic.exe` 15,406,592 字节，SHA256 前 16 位 `B0E1760B2BD90D01`，旧版留 `fnmusic.exe.bak-1210a`。

所以明早第一件事是本地 `cargo build --release`。如果编译报错，把报错发我，都是小改（大概率是 `client_for` 的借用或某个 `mut`）。

---

## 四、明早操作顺序

1. 进仓库目录，先看补丁内容：`git apply --stat fnmusic-fixes-20261209.patch`
2. 应用：`git apply fnmusic-fixes-20261209.patch`（基线是 `97e3f61`，你的本地 HEAD 就是这棵树，能干净套上）
3. 若提示冲突，说明本地有未提交改动，先 `git stash` 再套
4. 编译：`cargo build --release`（仓库根目录，约 3.5–4 分钟）
5. 新 exe 在 `src-tauri\target\release\fnmusic.exe`，改名备份旧 exe 再复制过去
6. 服务端要生效必须**重建镜像**：`server/**` 有改动，push 后 `server-image.yml` 会自动出镜像，到 fnOS Docker 图形界面 pull + 重建 `kuku-server`
7. 网页端 `ui/search-online.js` 有改动 → **必须重新编译进 exe 才生效**（`frontendDist: ../ui`），不涉及 NAS 上的 web 目录

## 五、会感知到的行为变化

- 桌面端第一次启动**不需要重新登录**（token 哈希做了老记录升级）。
- 如果你有自填 `https://IP` 的 WebDAV 音源且是自签证书，需要在 `config.json` 里给它加 `"allowInsecure": true`，否则连不上。
- 若某个旧数据里的 `sid` 对不上任何音源，删文件/取封面会**直接报错**而不是偷偷用第一台（这是刻意的）。
- 服务端重建镜像后，登出会真的让 token 失效（手机/网页多端要重新登录一次）。