//! Android 上屏后端：`ANativeWindow` 直写 Surface（路线 A 的安卓落点）。
//!
//! 不用 GL/EGL：`ANativeWindow_lock` 拿到的是一块 CPU 可写的像素缓冲，
//! 拷完 `unlockAndPost` 即可。GLES2 时代的老机器（安卓 6/7）同样能走通，
//! 而且省掉一整个驱动栈的显存与上下文开销。
//!
//! 这里直接声明 NDK 的 C 接口（`android/native_window.h`，API 9 起稳定），
//! 不依赖任何 Rust 侧绑定 crate，避免绑定层版本差异带来的不确定性。
//!
//! 上屏的关键约束：`lock` 回来的缓冲格式由系统决定，不一定是我们要的
//! RGBA_8888——`setBuffersGeometry` 被拒（gralloc mapper 缺失）或机型本身
//! 只给 RGB_565 时都是 565。每像素字节数必须按 `ANativeWindow_Buffer.format`
//! 现算，否则伪造出来的 slice 会比真实映射长，写出边界就是 SIGSEGV。

#![allow(dead_code)]

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::platform::cpu::{CpuSurface, Rect};
use crate::platform::Presenter;

/// 上屏是每帧都跑的路径，异常只在第一次出现时记一行，免得刷爆 logcat。
static GEOMETRY_WARNED: AtomicBool = AtomicBool::new(false);
static FORMAT_WARNED: AtomicBool = AtomicBool::new(false);

/// 第一次调用返回 true（表示「该打日志了」）。
fn warned(flag: &AtomicBool) -> bool {
    !flag.swap(true, Ordering::Relaxed)
}

/// `ANativeWindow_Buffer`（`android/native_window.h`）。
/// 末尾 6 个 `u32` 是官方保留字段，布局必须一致，否则 stride/bits 会读错位。
#[repr(C)]
struct AnwBuffer {
    width: i32,
    height: i32,
    stride: i32,
    format: i32,
    bits: *mut c_void,
    reserved: [u32; 6],
}

/// `ARect`。
#[repr(C)]
struct ARect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// `WINDOW_FORMAT_RGBA_8888`
const FORMAT_RGBA_8888: i32 = 1;
/// `WINDOW_FORMAT_RGBX_8888`
const FORMAT_RGBX_8888: i32 = 2;
/// `WINDOW_FORMAT_RGB_565`（每像素 2 字节）
const FORMAT_RGB_565: i32 = 4;

#[link(name = "android")]
extern "C" {
    fn ANativeWindow_acquire(window: *mut c_void);
    fn ANativeWindow_release(window: *mut c_void);
    fn ANativeWindow_getWidth(window: *mut c_void) -> i32;
    fn ANativeWindow_getHeight(window: *mut c_void) -> i32;
    fn ANativeWindow_setBuffersGeometry(window: *mut c_void, w: i32, h: i32, format: i32) -> i32;
    fn ANativeWindow_lock(
        window: *mut c_void,
        out_buffer: *mut AnwBuffer,
        dirty: *mut ARect,
    ) -> i32;
    fn ANativeWindow_unlockAndPost(window: *mut c_void) -> i32;
}

/// 持有一个已 acquire 的 `ANativeWindow*`。
pub struct WindowSurface {
    ptr: NonNull<c_void>,
    /// 最近一次 `set_geometry` 记录的尺寸。
    /// 直接查 `ANativeWindow_getWidth` 在部分机型上会返回 0（buffer 尚未分配），
    /// 记账比现场查询稳。
    size: (u32, u32),
}

impl WindowSurface {
    /// 从 winit 的 `RawWindowHandle::AndroidNdk` 取到的 `a_native_window` 构造。
    ///
    /// 内部会 `ANativeWindow_acquire`，所以调用方不必保证指针活得比自己久；
    /// 但 Surface 失效（切后台 / 旋转）后指针不能再 lock，需要重建。
    pub fn new(ptr: NonNull<c_void>) -> Self {
        unsafe { ANativeWindow_acquire(ptr.as_ptr()) };
        let w = unsafe { ANativeWindow_getWidth(ptr.as_ptr()) };
        let h = unsafe { ANativeWindow_getHeight(ptr.as_ptr()) };
        Self {
            ptr,
            size: (w.max(0) as u32, h.max(0) as u32),
        }
    }

    pub fn raw_ptr(&self) -> NonNull<c_void> {
        self.ptr
    }

    /// 把缓冲区几何设成当前画布尺寸（RGBA8888）。
    /// 窗口尺寸变化后必须重设，否则 lock 出来的 stride 与内容尺寸会对不上。
    ///
    /// 返回 false 表示系统拒绝了这次设置（gralloc mapper 起不来时就是这样，
    /// 窗口会退回默认的 RGB_565）。这不致命——`present` 会按 lock 回来的
    /// 真实 format 走 565 输出路径——但值得记一次日志，方便排查画质问题。
    pub fn set_geometry(&self, w: u32, h: u32) -> bool {
        let r = unsafe {
            ANativeWindow_setBuffersGeometry(self.ptr.as_ptr(), w as i32, h as i32, FORMAT_RGBA_8888)
        };
        if r != 0 && !warned(&GEOMETRY_WARNED) {
            eprintln!("setBuffersGeometry({w}x{h}, RGBA_8888) 失败: {r}，按窗口默认格式上屏");
        }
        r == 0
    }
}

impl Drop for WindowSurface {
    fn drop(&mut self) {
        unsafe { ANativeWindow_release(self.ptr.as_ptr()) };
    }
}

impl Presenter for WindowSurface {
    fn size(&self) -> (u32, u32) {
        self.size
    }

    fn resize(&mut self, w: u32, h: u32) -> bool {
        let size = (w.max(1), h.max(1));
        if size == self.size {
            return false;
        }
        let _ = self.set_geometry(size.0, size.1);
        self.size = size;
        true
    }

    fn present(&mut self, surface: &CpuSurface, dirty: Rect) -> bool {
        let mut buf = AnwBuffer {
            width: 0,
            height: 0,
            stride: 0,
            format: 0,
            bits: std::ptr::null_mut(),
            reserved: [0; 6],
        };
        let mut bounds = ARect {
            left: dirty.x as i32,
            top: dirty.y as i32,
            right: dirty.right() as i32,
            bottom: dirty.bottom() as i32,
        };
        let status = unsafe {
            ANativeWindow_lock(self.ptr.as_ptr(), &mut buf, &mut bounds as *mut ARect)
        };
        if status != 0 {
            return false;
        }
        if buf.bits.is_null() || buf.stride <= 0 || buf.height <= 0 {
            unsafe { ANativeWindow_unlockAndPost(self.ptr.as_ptr()) };
            return false;
        }
        // 每像素字节数必须问系统要：`setBuffersGeometry` 失败时（gralloc mapper
        // 没起来、或机型本身只给 565），lock 回来的是 RGB_565，按 4 字节算
        // 会让 slice 长度翻倍，写出映射末尾就是 SIGSEGV。
        let bpp = match buf.format {
            FORMAT_RGBA_8888 | FORMAT_RGBX_8888 => 4,
            FORMAT_RGB_565 => 2,
            other => {
                if !warned(&FORMAT_WARNED) {
                    eprintln!("未知的窗口像素格式 {other}，跳过本次上屏");
                }
                unsafe { ANativeWindow_unlockAndPost(self.ptr.as_ptr()) };
                return false;
            }
        };
        // lock 之后 bounds 可能被放大：系统要求我们把放大后的区域一起重画。
        // 我们的 `surface` 里是整帧数据，直接按放大后的矩形再拷一遍即可。
        let need = Rect::new(
            bounds.left.max(0) as u32,
            bounds.top.max(0) as u32,
            (bounds.right - bounds.left).max(0) as u32,
            (bounds.bottom - bounds.top).max(0) as u32,
        );
        let w = buf.width.max(0) as u32;
        let h = buf.height.max(0) as u32;
        let stride_bytes = buf.stride as usize * bpp;
        let dst_len = stride_bytes * h as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(buf.bits as *mut u8, dst_len) };
        if bpp == 4 {
            let _ = surface.blit_to(dst, stride_bytes, w, h, need);
        } else {
            let _ = surface.blit565_to(dst, stride_bytes, w, h, need);
        }
        unsafe { ANativeWindow_unlockAndPost(self.ptr.as_ptr()) };
        true
    }
}