//! crate 根：桌面 bin 与 Android cdylib 共用同一份实现。
//! 桌面入口在 `main.rs`（只调 `cli::main_entry`），Android 入口是本文件的 `android_main`。

pub mod app;
pub mod budget;
pub mod cli;
pub mod epub;
pub mod flip;
pub mod importer;
pub mod layout;
pub mod library;
pub mod paths;
pub mod platform;
pub mod reader;
pub mod render;
pub mod settings;
pub mod text;

/// 诊断用的堆计数分配器：`SUMIRE_MEM=1` 时统计存活字节数与峰值。
/// 关掉时每次分配只多一次 relaxed 读，不会和计数原子抢同一条缓存行。
struct CountAlloc;

static MEM_ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static MEM_LIVE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
static MEM_PEAK: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn mem_on() -> bool {
    MEM_ON.load(std::sync::atomic::Ordering::Relaxed)
}

pub fn mem_heap_on() -> bool {
    mem_on()
}

unsafe impl std::alloc::GlobalAlloc for CountAlloc {
    unsafe fn alloc(&self, l: std::alloc::Layout) -> *mut u8 {
        let p = std::alloc::System.alloc(l);
        if mem_on() && !p.is_null() {
            let live = MEM_LIVE.fetch_add(l.size(), std::sync::atomic::Ordering::Relaxed) + l.size();
            MEM_PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: std::alloc::Layout) {
        if mem_on() {
            MEM_LIVE.fetch_sub(l.size(), std::sync::atomic::Ordering::Relaxed);
        }
        std::alloc::System.dealloc(p, l);
    }

    unsafe fn realloc(&self, p: *mut u8, l: std::alloc::Layout, new: usize) -> *mut u8 {
        let q = std::alloc::System.realloc(p, l, new);
        if mem_on() && !q.is_null() {
            if new >= l.size() {
                let d = new - l.size();
                let live = MEM_LIVE.fetch_add(d, std::sync::atomic::Ordering::Relaxed) + d;
                MEM_PEAK.fetch_max(live, std::sync::atomic::Ordering::Relaxed);
            } else {
                MEM_LIVE.fetch_sub(l.size() - new, std::sync::atomic::Ordering::Relaxed);
            }
        }
        q
    }
}

#[global_allocator]
static ALLOC: CountAlloc = CountAlloc;

/// 当前堆占用（字节, 峰值字节）。`SUMIRE_MEM=1` 时才有意义。
pub fn mem_heap() -> (usize, usize) {
    (
        MEM_LIVE.load(std::sync::atomic::Ordering::Relaxed),
        MEM_PEAK.load(std::sync::atomic::Ordering::Relaxed),
    )
}

/// 打印某个阶段的堆占用。`SUMIRE_MEM=1` 时有效，用来定位内存被谁吃掉。
pub fn mem_stage(tag: &str) {
    if !mem_on() {
        return;
    }
    let (live, peak) = mem_heap();
    eprintln!(
        "mem: [{tag}] 堆 {:.1}MB (峰 {:.1}MB)",
        live as f64 / (1 << 20) as f64,
        peak as f64 / (1 << 20) as f64
    );
}

/// 打开堆计数（`SUMIRE_MEM=1` 时生效）。桌面 bin 与 Android 入口都会先调它。
pub fn mem_init_from_env() {
    if std::env::var_os("SUMIRE_MEM").is_some() {
        MEM_ON.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Android 入口：由 `android.app.NativeActivity` 加载 `libsumire.so` 后调用。
///
/// 没有命令行参数，书库路径走 `paths::books_dir()`（应用私有目录）。
/// 注意 ABI：android-activity 是按 `extern "Rust"` 声明去 dlsym 找这个符号的
/// （`extern "Rust" { fn android_main(app: AndroidApp); }`），写成 `extern "C"` 会挂不上。
#[cfg(target_os = "android")]
#[no_mangle]
pub fn android_main(app: winit::platform::android::activity::AndroidApp) {
    mem_init_from_env();
    budget::init();
    paths::init_android(&app);
    if let Err(e) = app::run_android(app, None) {
        eprintln!("启动失败: {e}");
    }
}