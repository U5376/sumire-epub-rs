//! 平台抽象层（P1）：把「窗口怎么开 / 一帧怎么上屏」从 UI 逻辑里剥出来。
//!
//! 路线 A 的核心是「CPU 画整页 + 只提交脏区」：
//! - 桌面后续换成 softbuffer（同样是 CPU 缓冲直写窗口）；
//! - Android 走 `ANativeWindow_lock` 直写 Surface，不碰 GL/EGL，GLES2 老机也通。
//!
//! 这里只放两条主干：像素级脏区类型 [`cpu::Rect`] / 软件帧缓冲 [`cpu::CpuSurface`]，
//! 以及上屏接口 [`Presenter`]。具体后端在 `cpu`（通用）/ `android`（ANativeWindow）。

pub mod cpu;

#[cfg(not(target_os = "android"))]
pub mod desktop;

#[cfg(target_os = "android")]
pub mod android;

/// Android 存储权限（启动自动弹窗、设置里手动去授权）。桌面没有这个概念，一律视为已授权。
#[cfg(target_os = "android")]
pub mod perm;

/// Android 系统剪贴板（egui-winit 在安卓只有应用内兜底，长按菜单要读写系统剪贴板得走 JNI）。
#[cfg(target_os = "android")]
pub mod clip;

/// 桌面系统剪贴板（Windows 走 Win32，其他桌面平台返回 false / None 走应用内兜底）。
#[cfg(not(target_os = "android"))]
#[path = "sysclip.rs"]
pub mod sysclip;

/// Android 状态信息：阅读页页脚的时间与电量（走 JNI，带缓存）。
#[cfg(target_os = "android")]
pub mod status;

/// 桌面端状态信息（时间 / 电量），与安卓端 status 暴露同一套接口。
#[cfg(not(target_os = "android"))]
#[path = "status_desktop.rs"]
pub mod status;

#[cfg(not(target_os = "android"))]
pub mod perm {
    /// 桌面恒为已授权。
    pub fn has_storage_permission() -> bool {
        true
    }

    /// 桌面无需申请，返回 false 表示没有拉起任何系统界面。
    pub fn request_storage_permission() -> bool {
        false
    }
}

/// 一帧上屏的抽象：把软件帧缓冲的脏区推到真实窗口。
pub trait Presenter {
    /// 当前可绘制区域（像素）。
    fn size(&self) -> (u32, u32);

    /// 窗口尺寸变化后重设目标缓冲。返回是否真的变了：
    /// 没变时后端会保留上一帧内容，不必整屏重画。
    fn resize(&mut self, w: u32, h: u32) -> bool;

    /// 把 `surface` 中 `dirty` 区域推到屏幕。
    /// 后端可能扩大实际需要重绘的范围（例如 ANativeWindow 会返回更宽的 dirty bounds），
    /// 此时仍从 `surface` 的整帧数据里取，所以调用方无需关心。
    fn present(&mut self, surface: &cpu::CpuSurface, dirty: cpu::Rect) -> bool;
}

/// 系统字体库。`fontdb` 的 `load_system_fonts()` 在 Android 上是空实现
/// （它对 `target_os = "android"` 显式跳过），不补这一步安卓端会「一个字都画不出来」。
pub fn font_db() -> fontdb::Database {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    if db.faces().count() == 0 {
        for dir in fallback_font_dirs() {
            if std::path::Path::new(dir).is_dir() {
                db.load_fonts_dir(dir);
            }
        }
    }
    // 用户字体：把字体目录下的 .ttf/.otf/.ttc 一并登记，
    // 设置里选中后就是全局唯一字体（见 `glyph::load` 的 strict 分支）。
    // 安卓上有两个目录：应用私有目录（老版本的位置）与外部私有目录（用户能往里放文件的）。
    for dir in crate::settings::fonts_dirs() {
        if dir.is_dir() {
            db.load_fonts_dir(&dir);
        }
    }
    db
}

fn fallback_font_dirs() -> &'static [&'static str] {
    #[cfg(target_os = "android")]
    {
        &["/system/fonts", "/system/font", "/vendor/fonts", "/product/fonts"]
    }
    #[cfg(not(target_os = "android"))]
    {
        &[]
    }
}