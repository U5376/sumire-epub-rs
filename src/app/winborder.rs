//! Windows 无标题栏窗口的 2px 隐形缩放边。
//!
//! 保留 `WS_THICKFRAME` 让系统在外框提供原生缩放后，再用窗口子类拦截 `WM_NCHITTEST`：
//! 指针落在客户区四边 2px / 四角 5px 的隐形带内时直接返回 `HTLEFT/HTTOP...`，
//! 由系统给出缩放光标并接管拖动缩放。这 2px 不改变任何布局与现有 UI（只是最外缘
//! 一圈不可见热区），比只在按下时用 `drag_resize_window` 的 6dp 内缘判定更容易触发、
//! 也不用先按下再移动。

#![cfg(windows)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

const WM_NCHITTEST: u32 = 0x0084;
const WM_SETCURSOR: u32 = 0x0020;
const HTCLIENT: isize = 1;
const HTLEFT: isize = 10;
const HTRIGHT: isize = 11;
const HTTOP: isize = 12;
const HTTOPLEFT: isize = 13;
const HTTOPRIGHT: isize = 14;
const HTBOTTOM: isize = 15;
const HTBOTTOMLEFT: isize = 16;
const HTBOTTOMRIGHT: isize = 17;
const GWLP_WNDPROC: i32 = -4;

/// 客户区边缘隐形缩放带宽度（物理像素）：1–2px，正好满足“一两 px 透明边框”。
const EDGE_PX: i32 = 2;
/// 四角判定方块略大一点，便于抓住角落。
const CORNER_PX: i32 = 5;

static ENABLED: AtomicBool = AtomicBool::new(false);
static OLD_PROC: Mutex<isize> = Mutex::new(0);

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

#[link(name = "user32")]
extern "system" {
    fn GetWindowLongPtrW(hwnd: *mut c_void, idx: i32) -> isize;
    fn SetWindowLongPtrW(hwnd: *mut c_void, idx: i32, val: isize) -> isize;
    fn CallWindowProcW(prev: isize, hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize;
    fn GetClientRect(hwnd: *mut c_void, r: *mut Rect) -> i32;
    fn ScreenToClient(hwnd: *mut c_void, p: *mut Point) -> i32;
    fn IsZoomed(hwnd: *mut c_void) -> i32;
    fn SetCursor(hcur: *mut c_void) -> *mut c_void;
    fn LoadCursorW(inst: *mut c_void, name: *const u16) -> *mut c_void;
}

/// 当前是否无标题栏模式（关闭后子类只透传消息，行为和原来完全一致）。
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

unsafe extern "system" fn proc(hwnd: *mut c_void, msg: u32, wp: usize, lp: isize) -> isize {
    if msg == WM_SETCURSOR && ENABLED.load(Ordering::Relaxed) {
        let ht = (lp as usize) & 0xffff;
        if matches!(ht as isize, HTLEFT..=HTBOTTOMRIGHT) {
            set_size_cursor(ht as isize);
            return 1;
        }
    }
    if msg == WM_NCHITTEST && ENABLED.load(Ordering::Relaxed) && IsZoomed(hwnd) == 0 {
        let sx = lp as i16 as i32;
        let sy = (lp >> 16) as i16 as i32;
        let mut pt = Point { x: sx, y: sy };
        let mut cr = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        if GetClientRect(hwnd, &mut cr) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
            let (w, h) = (cr.right - cr.left, cr.bottom - cr.top);
            let (x, y) = (pt.x - cr.left, pt.y - cr.top);
            if x >= 0 && y >= 0 && x < w && y < h {
                let l = x < EDGE_PX;
                let r = x >= w - EDGE_PX;
                let t = y < EDGE_PX;
                let b = y >= h - EDGE_PX;
                let cl = x < CORNER_PX;
                let cr_ = x >= w - CORNER_PX;
                let ct = y < CORNER_PX;
                let cb = y >= h - CORNER_PX;
                if cl && ct {
                    set_size_cursor(HTTOPLEFT);
                    return HTTOPLEFT;
                }
                if cr_ && ct {
                    set_size_cursor(HTTOPRIGHT);
                    return HTTOPRIGHT;
                }
                if cl && cb {
                    set_size_cursor(HTBOTTOMLEFT);
                    return HTBOTTOMLEFT;
                }
                if cr_ && cb {
                    set_size_cursor(HTBOTTOMRIGHT);
                    return HTBOTTOMRIGHT;
                }
                if l {
                    set_size_cursor(HTLEFT);
                    return HTLEFT;
                }
                if r {
                    set_size_cursor(HTRIGHT);
                    return HTRIGHT;
                }
                if t {
                    set_size_cursor(HTTOP);
                    return HTTOP;
                }
                if b {
                    set_size_cursor(HTBOTTOM);
                    return HTBOTTOM;
                }
            }
        }
    }
    let old = *OLD_PROC.lock().unwrap_or_else(|e| e.into_inner());
    if old != 0 {
        CallWindowProcW(old, hwnd, msg, wp, lp)
    } else {
        HTCLIENT
    }
}

fn set_size_cursor(hit: isize) {
    // 标准系统缩放光标（IDC_SIZEWE / NS / NWSE / NESW）。
    let id: usize = match hit {
        HTLEFT | HTRIGHT => 32644,
        HTTOP | HTBOTTOM => 32645,
        HTTOPLEFT | HTBOTTOMRIGHT => 32642,
        _ => 32643,
    };
    unsafe {
        let c = LoadCursorW(std::ptr::null_mut(), id as *const u16);
        if !c.is_null() {
            SetCursor(c);
        }
    }
}

/// 给 hwnd 安装一次子类（幂等：已经是我们的 proc 就直接返回）。
pub fn install(hwnd: *mut c_void) {
    unsafe {
        let cur = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        let me = proc as *const () as usize as isize;
        if cur == me || cur == 0 {
            return;
        }
        *OLD_PROC.lock().unwrap_or_else(|e| e.into_inner()) = cur;
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, me);
    }
}