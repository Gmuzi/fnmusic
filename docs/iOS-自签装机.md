# iOS 自签装机（零成本路线）

目标：不买 Mac、不买开发者账号，把 FnMusic 装进你自己的 iPhone。
代价：免费 Apple ID 签名的 App **7 天过期**，到期重签一次（数据会被清空，见文末注意事项）。

---

## 一、准备

1. 一个 GitHub 账号，把 `FnMusic-豆包接手` 这个目录推成仓库（**私有仓库即可**，私有仓库每月 2000 分钟免费，一次构建约 10 分钟）
2. 一台 Windows 电脑（就用你现在这台）
3. Windows 上装两样东西：
   - **iTunes**（微软商店版或苹果官网版都行，装它是为了拿到苹果设备驱动）
   - **Sideloadly**（<https://sideloadly.io>，免费）
4. iPhone 用数据线连电脑，解锁并点「信任此电脑」

---

## 二、云端编译出 ipa

仓库已经建好了：`Gmuzi/fnmusic`（私有），`.github/workflows/ios.yml` 也在里面，编译全自动。

1. 打开 <https://github.com/Gmuzi/fnmusic/actions> → 左侧「iOS 未签名 ipa」→ 右侧 **Run workflow** → 选 `main` → 绿色按钮
2. 等 15~25 分钟（Rust 编译 iOS 版本比较慢，有缓存后第二次会快些）
3. 跑完点进那次运行，页面底部 **Artifacts** 下下载 `FnMusic-ios-unsigned`，解压得到 `FnMusic-unsigned.ipa`

> 注：机器用的是 `macos-15-intel`（x86_64）。`macos-14` 是 arm64，GitHub 免费额度的私有库不给用（会报 configuration not supported），`macos-13` 已退役、排队极慢。

如果失败了，把 Actions 里红色那一步的日志发我，我照着改。

---

## 三、在 Windows 上签名装机

1. 打开 **Sideloadly**，iPhone 已连接时左上角会显示设备名
2. 把 `FnMusic-unsigned.ipa` 拖进 **IPA** 那一栏
3. **Apple ID** 填你自己的 Apple ID（普通账号就行，不用开发者账号）
4. 点 **Start**，输入 Apple ID 密码
   - 如果提示需要专用密码：去 <https://appleid.apple.com> → 登录 → 「App 专用密码」生成一个，用它代替主密码
5. 装完手机上会弹「不受信任的开发者」——

**手机上还要做两步：**

- 设置 → 通用 → VPN 与设备管理 → 点你的 Apple ID → 「信任」
- 设置 → 隐私与安全性 → **开发者模式** → 打开（需要重启一次手机）

之后就能从桌面图标打开 FnMusic 了。

---

## 四、iPhone 上第一次用

1. 打开 App，输入飞牛账号（`demo` 那个）登录，收藏/歌单/最近播放/统计会从 NAS 拉回来
2. 手机必须和 NAS 在**同一个 WiFi**下（`your-nas` 是内网地址）
3. 想在外网听：给 NAS 和手机各装一个 **Tailscale**（免费），用 Tailscale 分配的地址替换 your-nas

---

## 五、必须知道的三件事

**1. 7 天要重签一次**
免费 Apple ID 的证书只有 7 天。到期后 App 打不开（闪退），重新走一遍第三步即可。电脑和手机连同一 WiFi 时，Sideloadly 支持自动重签。

**2. 重签/重装会清空 App 内数据**
iOS 沙箱里的一切（包括登录凭证 `acct-token.json`）都会没。所以：

- **请务必记住你的飞牛账号密码**，重装后要重新登录一次，数据会从 NAS 拉回来
- 收藏、歌单、最近播放、听歌统计都在 NAS 上，不会丢
- 只有「本机临时状态」会丢（比如当前播放位置）

**3. 一个 Apple ID 最多同时装 3 个自签 App**
FnMusic + 另外两个，超了就装不上了，得删旧的。

---

## 六、以后想变舒服

| 方案 | 成本 | 效果 |
|---|---|---|
| 现状（免费自签） | 0 元 | 7 天重签，最多 3 个 App |
| Apple 开发者账号 + TestFlight | $99/年 | 一年有效，可给家人装，可上架 |
| 二手 M1 Mac mini | 一千多 | 本地能编能调，真机调试不用云 |

---

## 附：这套东西目前的完成度

已完成（代码层面）：

- 平台层 `platform/ios.rs`：锁屏/控制中心（MPNowPlayingInfoCenter 显示歌名·进度·播放态，MPRemoteCommandCenter 处理播放/暂停、上一首/下一首、耳机线控，事件名沿用桌面端的 `smtc-control`，前端零改动）、AVAudioSession 设为 Playback 类别（配合 `UIBackgroundModes=audio` 后台不停）、UIApplication 打开外链
- 桌面专属模块（托盘、桌面歌词悬浮窗、全局快捷键）已用 `cfg(desktop)` 剥离，手机端走 `tray_mobile.rs` / `dlyric_mobile.rs` 占位
- 数据目录按平台分流，iOS 用沙箱 `Documents/fn-music`
- iOS 工程权限（后台播放、局域网、ATS 放行自签证书）由 CI 自动写入 Info.plist
- 签名：CI 编前把 pbxproj 的 `CODE_SIGN_STYLE` 改 Manual、`DEVELOPMENT_TEAM` 清空、`CODE_SIGNING_ALLOWED=NO`，没有开发者团队也能出未签名 ipa
- 窄屏 UI：≤620px 单列布局、底部 Tab、播放条顶部细进度线（可拖）、刘海安全区、隐藏窗口按钮与桌面歌词入口

还没做（等真机验证）：

- 真机音频链路（NAS → FLAC 解码 → CoreAudio）实测，以及被电话打断/耳机拔出后的恢复
- 锁屏控制真机验证
- iPad 横屏布局（现在按手机宽度做的）
