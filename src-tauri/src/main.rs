#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! 桌面端启动壳。
//! 真正的应用逻辑在 lib.rs（`fnmusic_lib::run()`），这样 iOS / Android 能用同一份代码。

fn main() {
    fnmusic_lib::run();
}
