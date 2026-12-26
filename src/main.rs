//! 桌面入口。真正的实现都在 crate 根（`lib.rs`）里，
//! 这样 Android 的 `cdylib` 能复用同一份代码。

// Windows 发布版按 GUI 程序链接，双击启动不再弹出黑色命令行窗口；
// debug 版与 `--uitest` 仍保留控制台便于看回归输出和排障。
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    sumire::cli::main_entry();
}