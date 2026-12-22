//! 数据目录抽象。
//!
//! 桌面沿用便携式语义：数据目录 = exe 所在目录（`settings::data_dir` 原来直接这么算）。
//! Android 上没有「exe 所在目录」这回事，改用 `AndroidApp::internal_data_path()`
//! （应用私有目录，卸载即清理，也不需要存储权限）。

use std::path::PathBuf;

#[cfg(target_os = "android")]
use std::sync::OnceLock;

#[cfg(target_os = "android")]
static ANDROID_DATA: OnceLock<PathBuf> = OnceLock::new();

#[cfg(target_os = "android")]
static ANDROID_EXT: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Android 入口启动时调用一次，把应用私有目录记下来。
#[cfg(target_os = "android")]
pub fn init_android(app: &winit::platform::android::activity::AndroidApp) {
    let dir = app
        .internal_data_path()
        .or_else(|| app.external_data_path())
        .unwrap_or_else(std::env::temp_dir);
    let _ = std::fs::create_dir_all(&dir);
    let _ = ANDROID_DATA.set(dir);
    let ext = app.external_data_path();
    if let Some(d) = ext.as_ref() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = ANDROID_EXT.set(ext);
}

/// Android 应用的外部私有目录（`/storage/emulated/0/Android/data/<包名>/files`）。
/// 不需要任何存储权限，USB / MTP 也能往里放书，所以作为「读不到公共目录」时的兜底来源。
#[cfg(target_os = "android")]
pub fn android_external_root() -> Option<PathBuf> {
    ANDROID_EXT.get().cloned().flatten()
}

#[cfg(not(target_os = "android"))]
pub fn android_external_root() -> Option<PathBuf> {
    None
}

/// 数据根目录（settings.txt / books / covers 都挂在它下面）。
pub fn data_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        if let Some(dir) = ANDROID_DATA.get() {
            return dir.clone();
        }
        let fallback = std::env::temp_dir();
        let _ = std::fs::create_dir_all(&fallback);
        return fallback;
    }
    #[cfg(not(target_os = "android"))]
    {
        let dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .unwrap_or_else(|| PathBuf::from("."));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }
}