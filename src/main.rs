//! 桌面入口。真正的实现都在 crate 根（`lib.rs`）里，
//! 这样 Android 的 `cdylib` 能复用同一份代码。

fn main() {
    sumire::cli::main_entry();
}