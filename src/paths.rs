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

/// Android 公共可见根目录：`/storage/emulated/0/sumire-epub-rs`（和 iReaderOversea 一样
/// 直接放在 SD 卡根目录，文件管理器里能看到、能直接打开、能往里放字体）。
///
/// 往里建目录需要「所有文件访问」权限；没授权时 `create_dir_all` 会失败，这里返回 `None`，
/// 调用方退回外部私有目录 `android_external_root()`。不缓存失败结果：
/// 用户去设置里授权后再次调用就能建出来。
#[cfg(target_os = "android")]
pub fn android_public_root() -> Option<PathBuf> {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    if let Some(d) = ROOT.get() {
        return Some(d.clone());
    }
    let base = PathBuf::from("/storage/emulated/0");
    if !base.is_dir() {
        return None;
    }
    let root = base.join("sumire-epub-rs");
    if std::fs::create_dir_all(&root).is_err() {
        return None;
    }
    // 目录「存在」不代表能写（个别 ROM 公共目录只读），写一个探针文件确认。
    let probe = root.join(".write_test");
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
        }
        Err(_) => return None,
    }
    let _ = ROOT.set(root.clone());
    Some(root)
}

#[cfg(not(target_os = "android"))]
pub fn android_public_root() -> Option<PathBuf> {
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