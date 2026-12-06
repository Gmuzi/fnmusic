# 本地跑服务端（开发用）
# 默认本地目录模式：把音乐目录指到 FNM_MEDIA，不需要 WebDAV 账号。
$env:FNM_PORT = "8787"
$env:FNM_DB = Join-Path $PSScriptRoot "fnmusic-server.db"
if (-not $env:FNM_MEDIA) { $env:FNM_MEDIA = Join-Path $PSScriptRoot "music" }

# 想换成 WebDAV 模式就自己配这三个变量（开源版不预置任何地址）
# $env:FNM_DAV      = "http://your-nas:5006"
# $env:FNM_DAV_USER = "your-user"
# $env:FNM_DAV_PASS = "your-pass"

$exe = if (Test-Path "$PSScriptRoot\fnmusic-server.exe") { "$PSScriptRoot\fnmusic-server.exe" } else { "C:\fnstarget\release\fnmusic-server.exe" }
Write-Host "启动 $exe  端口 $env:FNM_PORT  音源 $env:FNM_MEDIA" -ForegroundColor Green
& $exe
