//! 桌面系统剪贴板（Windows 走 Win32 clipboard，其他桌面平台退回应用内字符串）。
//!
//! 笔记浮窗的「复制」、搜索框复制/剪切/粘贴都依赖这里，保证别的应用也能粘贴到。

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::ptr;

    type Hwnd = *mut c_void;
    type Handle = *mut c_void;
    type Hglobal = *mut c_void;
    type Uint = u32;
    type Bool = i32;
    type SizeT = usize;

    const CF_UNICODETEXT: Uint = 13;
    const GMEM_MOVEABLE: Uint = 0x0002;
    const GMEM_ZEROINIT: Uint = 0x0040;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(hwnd: Hwnd) -> Bool;
        fn EmptyClipboard() -> Bool;
        fn SetClipboardData(format: Uint, mem: Handle) -> Handle;
        fn GetClipboardData(format: Uint) -> Handle;
        fn IsClipboardFormatAvailable(format: Uint) -> Bool;
        fn CloseClipboard() -> Bool;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: Uint, bytes: SizeT) -> Hglobal;
        fn GlobalFree(mem: Hglobal) -> Hglobal;
        fn GlobalLock(mem: Hglobal) -> *mut c_void;
        fn GlobalUnlock(mem: Hglobal) -> Bool;
        fn GlobalSize(mem: Hglobal) -> SizeT;
    }

    fn open_retry() -> bool {
        for _ in 0..6 {
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(3));
        }
        false
    }

    pub fn set_text(text: &str) -> bool {
        let mut wide: Vec<u16> = text.encode_utf16().collect();
        wide.push(0);
        let bytes = wide.len() * std::mem::size_of::<u16>();
        unsafe {
            if !open_retry() {
                return false;
            }
            let mut ok = false;
            if EmptyClipboard() != 0 {
                let h = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, bytes);
                if !h.is_null() {
                    let p = GlobalLock(h);
                    if !p.is_null() {
                        ptr::copy_nonoverlapping(wide.as_ptr(), p as *mut u16, wide.len());
                        GlobalUnlock(h);
                        // 成功时内存归系统所有，不能再 GlobalFree。
                        if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                            GlobalFree(h);
                        } else {
                            ok = true;
                        }
                    } else {
                        GlobalFree(h);
                    }
                }
            }
            CloseClipboard();
            ok
        }
    }

    pub fn get_text() -> Option<String> {
        unsafe {
            if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 || !open_retry() {
                return None;
            }
            let h = GetClipboardData(CF_UNICODETEXT);
            let mut out = None;
            if !h.is_null() {
                let p = GlobalLock(h);
                if !p.is_null() {
                    let size = GlobalSize(h);
                    let len = size / std::mem::size_of::<u16>();
                    if len > 0 {
                        let slice = std::slice::from_raw_parts(p as *const u16, len);
                        let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
                        out = Some(String::from_utf16_lossy(&slice[..end]));
                    }
                    GlobalUnlock(h);
                }
            }
            CloseClipboard();
            out
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub fn set_text(_text: &str) -> bool {
        false
    }
    pub fn get_text() -> Option<String> {
        None
    }
}

pub fn set_text(text: &str) -> bool {
    imp::set_text(text)
}

pub fn get_text() -> Option<String> {
    imp::get_text()
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    #[test]
    fn windows_clipboard_roundtrip() {
        let sample = "sumire 剪贴板 roundtrip 123";
        assert!(super::set_text(sample), "写系统剪贴板失败");
        assert_eq!(super::get_text().as_deref(), Some(sample));
    }
}