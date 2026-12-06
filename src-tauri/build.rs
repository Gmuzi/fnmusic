fn main() {
    // 自定义 cfg：desktop = 桌面端（Windows / macOS / Linux）。
    // 托盘、桌面歌词悬浮窗、全局快捷键在手机上不存在，用 cfg(desktop) 隔开。
    println!("cargo:rustc-check-cfg=cfg(desktop)");
    let os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if os != "ios" && os != "android" {
        println!("cargo:rustc-cfg=desktop");
    }
    tauri_build::build()
}

// icon refresh 20261204-1120

// icon refresh 20261204-1126

// icon refresh 20261204-1145
