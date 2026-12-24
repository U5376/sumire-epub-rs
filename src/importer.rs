//! 书架导入：智能扫描、目录浏览、多选导入、封面缩略图转码。
//!
//! 手机存储动辄几万个文件，全盘遍历既慢又费电（分区存储下大部分目录还读不到），
//! 所以这里的扫描一律走白名单目录 + 深度/条数硬上限，宁可有漏也不做全盘扫。
//!
//! 导入**不拷贝文件**：`library::import_file` 只把原路径登记进书架（见 `refs.txt`），
//! 封面缩略图照旧转进 `covers/` 缓存，用户的原始 EPUB 一个字节都不动。

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::time::UNIX_EPOCH;

use crate::library::Library;

/// 封面母版尺寸：2:3，书架格子按这个比例画。
///
/// 书架格子在常见屏幕上只有 160~500 物理像素宽（桌面 900 宽窗口约 160，
/// 手机竖屏约 490），512 已经覆盖绝大多数情况；上屏时再按格子实际像素
/// 缩放（见 `decode_cover`），所以这里不必按原图或 600x900 那种分辨率存。
pub const COVER_W: u32 = 512;
pub const COVER_H: u32 = 768;
/// WebP 质量：512x768 下 80 大约 40~80KB。
const COVER_QUALITY: f32 = 80.0;

/// 智能扫描深度上限（来源目录本身算 0）。
const MAX_DEPTH: usize = 2;
/// 单次扫描最多进入的目录数 / 收集的文件数。
/// 有媒体索引（安卓）时根本不走这里；这两个上限只约束「没权限」的兜底扫描。
const MAX_DIRS: usize = 240;
const MAX_FILES: usize = 1200;
/// 目录浏览一屏最多列多少项。
const MAX_BROWSE: usize = 600;
/// 上次扫描结果的缓存（放在数据目录里）。导入界面一打开先拿它铺满列表，
/// 后台再刷新，所以「没权限、只能扫盘」的机器也不用每次干等。
const CACHE_FILE: &str = "scan_cache.txt";

#[cfg(target_os = "android")]
mod media;

/// 智能扫描排序。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportSort {
    Recent,
    Name,
    Size,
}

impl ImportSort {
    pub const ALL: [ImportSort; 3] = [ImportSort::Recent, ImportSort::Name, ImportSort::Size];

    pub fn name(self) -> &'static str {
        match self {
            ImportSort::Recent => "时间倒序",
            ImportSort::Name => "文件名",
            ImportSort::Size => "文件大小",
        }
    }
}

/// 扫描到的一本候选书。
#[derive(Clone, Debug)]
pub struct Found {
    pub path: PathBuf,
    /// 来源目录（Download / Books ...），列表里显示书的出处。
    pub from: PathBuf,
    pub size: u64,
    pub mtime: u64,
}

impl Found {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    /// 来源目录的显示名（来源根目录的最后一节）。
    pub fn from_name(&self) -> String {
        self.from
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| self.from.to_string_lossy().to_string())
    }
}

fn is_epub(p: &Path) -> bool {
    p.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("epub"))
        .unwrap_or(false)
}

pub(super) fn meta_of(p: &Path) -> (u64, u64) {
    let md = match fs::metadata(p) {
        Ok(m) => m,
        Err(_) => return (0, 0),
    };
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (md.len(), mtime)
}

/// 智能扫描的候选来源目录（手机 / 桌面上常见的放书位置）。
pub fn smart_roots() -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if p.is_dir() && !v.contains(&p) {
            v.push(p);
        }
    };
    #[cfg(target_os = "android")]
    {
        let base = Path::new("/storage/emulated/0");
        for n in [
            "Download",
            "Documents",
            "Books",
            "book",
            "eBooks",
            "Kindle",
            "WPS",
            "BaiduNetdisk",
        ] {
            push(base.join(n));
        }
        // 没有存储权限时也能把书推进来：应用自己的外部目录（USB / MTP 可访问）。
        if let Some(d) = crate::paths::android_external_root() {
            push(d);
        }
        // 用户可见的公共根目录 `/storage/emulated/0/sumire-epub-rs`（和 iReaderOversea 一样）：
        // 往它的 books/ 里放书也能被扫描到。没授权时这个目录不存在，push 会自动跳过。
        if let Some(d) = crate::paths::android_public_root() {
            push(d.join("books"));
            push(d);
        }
    }
    #[cfg(not(target_os = "android"))]
    {
        for key in ["USERPROFILE", "HOME"] {
            if let Some(home) = std::env::var_os(key).map(PathBuf::from) {
                for n in ["Downloads", "Documents", "Books", "Desktop"] {
                    push(home.join(n));
                }
            }
        }
        push(crate::settings::books_dir());
    }
    v
}

/// 目录浏览的起点。
pub fn browse_root() -> PathBuf {
    #[cfg(target_os = "android")]
    {
        for p in ["/storage/emulated/0", "/sdcard"] {
            if Path::new(p).is_dir() {
                return PathBuf::from(p);
            }
        }
        if let Some(d) = crate::paths::android_external_root() {
            return d;
        }
        crate::settings::data_dir()
    }
    #[cfg(not(target_os = "android"))]
    {
        if let Some(home) = std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
        {
            let dl = home.join("Downloads");
            if dl.is_dir() {
                return dl;
            }
            return home;
        }
        crate::settings::data_dir()
    }
}

struct ScanBudget {
    dirs: usize,
    files: usize,
}

fn skip_dir(name: &str) -> bool {
    // 相册 / 视频 / 音乐 / 应用数据里不会有书，进这些目录纯属白读盘。
    const SKIP: [&str; 16] = [
        "Android",
        "DCIM",
        "Pictures",
        "Movies",
        "Music",
        "Ringtones",
        "Alarms",
        "Notifications",
        "Podcasts",
        "recordings",
        "Recordings",
        "Cache",
        "cache",
        "backups",
        "Backups",
        "Telegram",
    ];
    SKIP.iter().any(|s| s.eq_ignore_ascii_case(name))
}

fn walk(
    dir: &Path,
    from: &Path,
    depth: usize,
    out: &mut Vec<Found>,
    seen: &mut HashSet<PathBuf>,
    b: &mut ScanBudget,
) {
    if depth > MAX_DEPTH || b.dirs >= MAX_DIRS || b.files >= MAX_FILES {
        return;
    }
    b.dirs += 1;
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    let mut subdirs: Vec<PathBuf> = Vec::new();
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        // 用 file_type 而不是 metadata：Linux / 安卓的 readdir 自带 d_type，
        // 这一步不用额外系统调用；以前对每个条目都 stat 一次，一个放着几百张图的
        // Download 目录就要白读几百次 inode，这正是「导入界面转半天」的主因。
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() {
            if !skip_dir(&name) {
                subdirs.push(p);
            }
            continue;
        }
        if !is_epub(&p) {
            continue;
        }
        b.files += 1;
        if b.files > MAX_FILES {
            return;
        }
        let md = match e.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        if seen.insert(p.clone()) {
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            out.push(Found {
                path: p,
                from: from.to_path_buf(),
                size: md.len(),
                mtime,
            });
        }
    }
    for d in subdirs {
        walk(&d, from, depth + 1, out, seen, b);
    }
}

/// 按指定规则排序候选书。
pub fn sort_found(v: &mut [Found], sort: ImportSort) {
    match sort {
        ImportSort::Recent => v.sort_by(|a, b| {
            b.mtime
                .cmp(&a.mtime)
                .then_with(|| b.size.cmp(&a.size))
                .then_with(|| a.path.cmp(&b.path))
        }),
        ImportSort::Name => v.sort_by(|a, b| {
            a.name()
                .to_lowercase()
                .cmp(&b.name().to_lowercase())
                .then_with(|| a.path.cmp(&b.path))
        }),
        ImportSort::Size => v.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path))),
    }
}

/// 智能扫描（阻塞，调用方放到后台线程）。
///
/// 安卓优先走系统媒体索引：一次 `ContentResolver` 查询就拿到全部 EPUB，
/// 不遍历目录、不逐个 stat，这就是「打开就有」的来源（iReader 那类阅读器用的是同一套）。
/// 索引拿不到（没授予存储权限 / 查询失败）才退回白名单目录的限量扫描。
pub fn scan_smart() -> Vec<Found> {
    let v = scan_smart_raw();
    save_cache(&v);
    v
}

fn scan_smart_raw() -> Vec<Found> {
    #[cfg(target_os = "android")]
    {
        if let Some(v) = media::epub_files() {
            if !v.is_empty() {
                return v;
            }
        }
    }
    let mut out: Vec<Found> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut b = ScanBudget { dirs: 0, files: 0 };
    for root in smart_roots() {
        walk(&root, &root, 0, &mut out, &mut seen, &mut b);
        if b.dirs >= MAX_DIRS || b.files >= MAX_FILES {
            break;
        }
    }
    out
}

fn cache_path() -> PathBuf {
    crate::settings::data_dir().join(CACHE_FILE)
}

/// 读上次扫描的缓存（只读一个小文本文件，不做任何目录遍历）。
pub fn load_cache() -> Vec<Found> {
    let txt = match fs::read_to_string(cache_path()) {
        Ok(t) => t,
        Err(_) => return Vec::new(),
    };
    let mut v: Vec<Found> = Vec::new();
    for line in txt.lines() {
        let mut it = line.splitn(3, '\t');
        let (size, mtime, path) = match (it.next(), it.next(), it.next()) {
            (Some(a), Some(b), Some(c)) => (a, b, c),
            _ => continue,
        };
        let (Ok(size), Ok(mtime)) = (size.parse::<u64>(), mtime.parse::<u64>()) else {
            continue;
        };
        if path.is_empty() {
            continue;
        }
        let p = PathBuf::from(path);
        let from = p.parent().map(|d| d.to_path_buf()).unwrap_or_default();
        v.push(Found {
            path: p,
            from,
            size,
            mtime,
        });
    }
    v
}

/// 记下这次扫描结果。空结果不覆盖：多半是没权限扫不出来，
/// 把上次（有权限时）攒下的列表抹掉反而更糟。
fn save_cache(v: &[Found]) {
    if v.is_empty() {
        return;
    }
    let mut s = String::with_capacity(v.len() * 64);
    for f in v {
        s.push_str(&f.size.to_string());
        s.push('\t');
        s.push_str(&f.mtime.to_string());
        s.push('\t');
        s.push_str(&f.path.to_string_lossy());
        s.push('\n');
    }
    let _ = fs::write(cache_path(), s);
}

/// 一层目录的内容。
pub struct DirView {
    pub path: PathBuf,
    pub parent: Option<PathBuf>,
    pub dirs: Vec<(String, PathBuf)>,
    pub files: Vec<Found>,
    pub error: Option<String>,
}

/// 列出单层目录（不递归），供右栏目录浏览用。
pub fn browse(path: &Path) -> DirView {
    let mut v = DirView {
        path: path.to_path_buf(),
        parent: path.parent().map(|p| p.to_path_buf()),
        dirs: Vec::new(),
        files: Vec::new(),
        error: None,
    };
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(e) => {
            v.error = Some(if e.kind() == std::io::ErrorKind::PermissionDenied {
                "没有权限读取这个目录（安卓需在系统设置里授予「所有文件访问」）".to_string()
            } else {
                format!("读取失败：{e}")
            });
            return v;
        }
    };
    let mut dirs: Vec<(String, PathBuf)> = Vec::new();
    let mut files: Vec<Found> = Vec::new();
    for e in rd.flatten().take(MAX_BROWSE) {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        // 同样只对有戏的条目 stat：先看 d_type 和扩展名，图片 / 视频一眼跳过。
        let ft = match e.file_type() {
            Ok(t) => t,
            Err(_) => continue,
        };
        if ft.is_dir() {
            dirs.push((name, p));
        } else if is_epub(&p) {
            let (size, mtime) = meta_of(&p);
            files.push(Found {
                path: p,
                from: path.to_path_buf(),
                size,
                mtime,
            });
        }
    }
    dirs.sort_by_cached_key(|d| d.0.to_lowercase());
    files.sort_by_cached_key(|f| f.name().to_lowercase());
    v.dirs = dirs;
    v.files = files;
    v
}

/// 递归收集某个目录下的全部 EPUB（导入整个文件夹时用）。
pub fn collect_dir(path: &Path) -> Vec<Found> {
    let mut out: Vec<Found> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut b = ScanBudget { dirs: 0, files: 0 };
    walk(path, path, 0, &mut out, &mut seen, &mut b);
    out
}

/// 等比缩放到 `box_w × box_h` 盒子内（contain，不裁剪）：返回缩放后的尺寸。
fn contain_size(w: u32, h: u32, box_w: u32, box_h: u32) -> (u32, u32) {
    if w == 0 || h == 0 || box_w == 0 || box_h == 0 {
        return (w.max(1), h.max(1));
    }
    // 等比缩到刚好贴住盒子的一条边（可缩小也可放大），另一条边按原比例。
    let sx = box_w as f64 / w as f64;
    let sy = box_h as f64 / h as f64;
    let s = sx.min(sy);
    let dw = ((w as f64 * s).round() as u32).max(1).min(box_w.max(1));
    let dh = ((h as f64 * s).round() as u32).max(1).min(box_h.max(1));
    (dw, dh)
}

/// 把任意图片转成书架用的封面母版（WebP）：完整保留原图比例，等比缩到
/// `COVER_W × COVER_H` 盒子内（contain），不裁剪任何一边。书架绘制时再按
/// 母版的实际宽高比等比铺到格子里，所以正方形 / 宽图 / 长条封面都不会被切掉。
pub fn encode_cover(bytes: &[u8]) -> Option<Vec<u8>> {
    if let Some((w, h)) = crate::render::webp_size(bytes) {
        if w > 0 && h > 0 {
            let (dw, dh) = contain_size(w, h, COVER_W, COVER_H);
            // WebP 源：libwebp 在 YUV→RGB 时顺带等比缩小，省掉整张解码 + 重采样。
            let scaled = if (dw, dh) != (w, h) {
                Some((dw, dh))
            } else {
                None
            };
            if let Some((data, rw, rh)) = crate::render::webp_decode_auto(bytes, scaled) {
                // libwebp 取整可能差一两个像素：直接按实际尺寸存，仍是原始比例。
                return webp_encode_raw(&data, rw, rh);
            }
        }
    }
    let (data, w, h) = crate::render::decode_rgba(bytes)?;
    let img = image::RgbaImage::from_raw(w, h, data)?;
    let (dw, dh) = contain_size(w, h, COVER_W, COVER_H);
    let scaled = if (dw, dh) == (w, h) {
        img
    } else {
        image::imageops::resize(&img, dw, dh, image::imageops::FilterType::Lanczos3)
    };
    webp_encode(&scaled)
}

/// 把封面解码到 `box_w × box_h` 盒子内（contain）：保持源图宽高比完整解码，
/// 输出尺寸 `(dw, dh)` 满足 `dw <= box_w && dh <= box_h` 且至少一边贴边。
/// 书架按这个实际尺寸居中贴图并描边，所以不会裁剪也不会变形。
pub fn decode_cover(bytes: &[u8], box_w: u32, box_h: u32) -> Option<(Vec<u8>, u32, u32)> {
    if box_w == 0 || box_h == 0 {
        return None;
    }
    if let Some((sw, sh)) = crate::render::webp_size(bytes) {
        if sw > 0 && sh > 0 {
            let (dw, dh) = contain_size(sw, sh, box_w, box_h);
            let scaled = if (dw, dh) != (sw, sh) {
                Some((dw, dh))
            } else {
                None
            };
            if let Some((data, rw, rh)) = crate::render::webp_decode_auto(bytes, scaled) {
                return Some((data, rw, rh));
            }
        }
    }
    // 兜底：非 WebP（还没有 covers 缓存的 EPUB 内嵌图）整图解码后等比缩放。
    let (data, sw, sh) = crate::render::decode_rgba(bytes)?;
    let img = image::RgbaImage::from_raw(sw, sh, data)?;
    let (dw, dh) = contain_size(sw, sh, box_w, box_h);
    let scaled = if (dw, dh) == (sw, sh) {
        img
    } else {
        image::imageops::resize(&img, dw, dh, image::imageops::FilterType::Lanczos3)
    };
    Some((scaled.into_raw(), dw, dh))
}

fn webp_encode_raw(data: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || data.len() < (w as usize) * (h as usize) * 4 {
        return None;
    }
    let mut out: *mut u8 = std::ptr::null_mut();
    let n = unsafe {
        libwebp_sys::WebPEncodeRGBA(
            data.as_ptr(),
            w as i32,
            h as i32,
            (w * 4) as i32,
            COVER_QUALITY,
            &mut out,
        )
    };
    if n == 0 || out.is_null() {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(out, n as usize) }.to_vec();
    unsafe { libwebp_sys::WebPFree(out.cast()) };
    Some(v)
}

fn webp_encode(img: &image::RgbaImage) -> Option<Vec<u8>> {
    webp_encode_raw(img.as_raw(), img.dimensions().0, img.dimensions().1)
}

/// 后台导入的进度消息。
enum ImportMsg {
    /// 后台线程先算出实际要导入多少本（整夹导入要扫完才知道）。
    Total(usize),
    Step(usize, String),
    /// (成功数, 失败数, 新书库)
    Done(usize, usize, Library),
}

/// 一次导入任务。
enum Job {
    /// 指定的散书；`Some(分组名)` 时一起归到同一个书架分类。
    Files(Vec<PathBuf>, Option<String>),
    /// 整个文件夹（连同子目录），作为同名分组导入。
    Dir(PathBuf, String),
}

/// 导入界面状态：两栏（左智能导入 / 右目录浏览）+ 进度。
pub struct ImportUi {
    pub sort: ImportSort,
    pub found: Vec<Found>,
    pub sel: HashSet<PathBuf>,
    pub scanning: bool,
    pub dir: PathBuf,
    pub view: DirView,
    pub dir_sel: HashSet<PathBuf>,
    pub importing: bool,
    pub done: usize,
    pub total: usize,
    pub current: String,
    /// 最近一次导入结果的提示（文本, 显示到什么时候）。
    pub note: Option<(String, f64)>,
    /// 导入整个文件夹时的分组名（可改，默认文件夹名）。
    pub group: String,
    /// 勾上「归入同一个分类」后，散书（含文件对话框选的）也用 `group` 归组。
    pub group_files: bool,
    /// 窄屏（手机竖屏）下两栏退化成标签页，这里记当前页：0 = 智能导入，1 = 目录浏览。
    pub tab: usize,
    /// 从书籍详情位置条跳转过来时要定位并蓝框标出的书。
    pub highlight: Option<PathBuf>,
    /// 下一帧是否把列表滚到 `highlight` 那一行（只滚动一次）。
    pub locate_scroll: bool,
    scan_rx: Option<Receiver<Vec<Found>>>,
    imp_rx: Option<Receiver<ImportMsg>>,
}

impl Default for ImportUi {
    fn default() -> Self {
        Self::new()
    }
}

impl ImportUi {
    pub fn new() -> ImportUi {
        let dir = browse_root();
        crate::debug_log(&format!("ImportUi: browse_root={}", dir.display()));
        let group = dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        // 先把上次的扫描结果铺上：打开导入界面立刻就有书可选，
        // 后台这次扫描（媒体索引 / 兜底扫盘）回来后再替换成最新的。
        let mut cached = load_cache();
        crate::debug_log(&format!("ImportUi: cached={}", cached.len()));
        sort_found(&mut cached, ImportSort::Recent);
        let view = browse(&dir);
        crate::debug_log(&format!(
            "ImportUi: browse dirs={} files={} err={:?}",
            view.dirs.len(),
            view.files.len(),
            view.error
        ));
        let mut ui = ImportUi {
            sort: ImportSort::Recent,
            found: cached,
            sel: HashSet::new(),
            scanning: true,
            view,
            dir,
            dir_sel: HashSet::new(),
            importing: false,
            done: 0,
            total: 0,
            current: String::new(),
            note: None,
            group,
            group_files: false,
            tab: 0,
            highlight: None,
            locate_scroll: false,
            scan_rx: None,
            imp_rx: None,
        };
        // 先把上次的扫描结果铺上：打开导入界面立刻就有书可选。
        ui.rescan();
        ui
    }

    /// 重新智能扫描（后台线程，结果回来前界面照常可点）。
    pub fn rescan(&mut self) {
        if self.scanning && self.scan_rx.is_some() {
            return;
        }
        let (tx, rx) = channel();
        self.scan_rx = Some(rx);
        self.scanning = true;
        std::thread::spawn(move || {
            crate::debug_log("scan thread start");
            let v = scan_smart();
            crate::debug_log(&format!("scan thread done found={}", v.len()));
            let _ = tx.send(v);
            crate::debug_log("scan thread sent");
        });
    }

    pub fn set_sort(&mut self, s: ImportSort) {
        self.sort = s;
        sort_found(&mut self.found, s);
    }

    /// 切换到另一个目录（右栏目录浏览）。
    pub fn navigate(&mut self, p: PathBuf) {
        self.view = browse(&p);
        self.dir = p;
        self.dir_sel.clear();
        self.highlight = None;
        self.locate_scroll = false;
        self.group = self
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
    }

    /// 从书籍详情的「位置」条跳转：打开这本书所在目录的导入列表，定位到它并蓝框标出；
    /// 若目录列表里没有（比如导入的是书库内副本），退回「智能导书」列表里定位。
    pub fn locate(&mut self, path: &PathBuf) {
        let parent = path.parent().map(|p| p.to_path_buf()).unwrap_or_else(browse_root);
        self.navigate(parent);
        if self.view.files.iter().any(|f| &f.path == path) {
            self.tab = 1;
        } else {
            self.tab = 0;
        }
        self.dir_sel.clear();
        self.highlight = Some(path.clone());
        self.locate_scroll = true;
    }

    /// 收集当前选中项（左栏勾选的散书）。
    pub fn selected_books(&self) -> Vec<PathBuf> {
        self.found
            .iter()
            .filter(|f| self.sel.contains(&f.path))
            .map(|f| f.path.clone())
            .collect()
    }

    /// 把某个目录（连同子目录）整体作为分组导入。
    /// 目录收集放在后台线程里做：手机上一个大文件夹递归几百层目录，
    /// 在 UI 线程里扫会把界面卡住一整秒。
    pub fn start_import_dir(&mut self, dir: PathBuf, group: String) {
        if self.importing {
            return;
        }
        self.spawn_import(Job::Dir(dir, group));
    }

    /// 把选中的散书导入：`group_files` 打开时归入同一个分类，否则不分组。
    pub fn start_import_files(&mut self, books: Vec<PathBuf>) {
        if books.is_empty() || self.importing {
            return;
        }
        let group = if self.group_files {
            let g = self.group.trim().to_string();
            Some(if g.is_empty() {
                "导入".to_string()
            } else {
                g
            })
        } else {
            None
        };
        self.spawn_import(Job::Files(books, group));
    }

    fn spawn_import(&mut self, job: Job) {
        let (tx, rx) = channel();
        self.imp_rx = Some(rx);
        self.importing = true;
        self.done = 0;
        self.total = 0;
        self.current.clear();
        std::thread::spawn(move || {
            let items: Vec<(PathBuf, Option<String>)> = match job {
                Job::Files(v, g) => v.into_iter().map(|p| (p, g.clone())).collect(),
                Job::Dir(d, g) => {
                    let g = if g.trim().is_empty() {
                        d.file_name()
                            .map(|n| n.to_string_lossy().to_string())
                            .unwrap_or_default()
                    } else {
                        g
                    };
                    collect_dir(&d)
                        .into_iter()
                        .map(|f| (f.path, Some(g.clone())))
                        .collect()
                }
            };
            let _ = tx.send(ImportMsg::Total(items.len()));
            let mut added = 0usize;
            let mut failed = 0usize;
            for (i, (src, group)) in items.iter().enumerate() {
                let name = src
                    .file_name()
                    .map(|n| n.to_string_lossy().to_string())
                    .unwrap_or_default();
                let _ = tx.send(ImportMsg::Step(i, name));
                // 不拷贝：只在书架里登记原路径，顺带把封面转成缩略图缓存。
                if crate::library::import_file(src, group.as_deref()).is_some() {
                    added += 1;
                } else {
                    failed += 1;
                }
            }
            // 导入完成后再扫一次书库：一次扫描比每本书都重扫便宜得多。
            let lib = Library::scan();
            let _ = tx.send(ImportMsg::Done(added, failed, lib));
        });
    }

    /// 推进后台任务；有新书库时返回它（调用方负责替换 `App::lib`）。
    pub fn poll(&mut self, now: f64) -> Option<Library> {
        if self.scanning {
            let r = self.scan_rx.as_ref().map(|rx| rx.try_recv());
            match r {
                Some(Ok(mut v)) => {
                    self.scanning = false;
                    self.scan_rx = None;
                    sort_found(&mut v, self.sort);
                    // 选中的书如果已经不在候选里（被移动 / 删除）就清掉勾选。
                    self.sel.retain(|p| v.iter().any(|f| &f.path == p));
                    self.found = v;
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    self.scanning = false;
                    self.scan_rx = None;
                }
                _ => {}
            }
        }
        let mut lib = None;
        if self.importing {
            let mut msgs: Vec<ImportMsg> = Vec::new();
            if let Some(rx) = self.imp_rx.as_ref() {
                while let Ok(m) = rx.try_recv() {
                    msgs.push(m);
                }
            }
            for m in msgs {
                match m {
                    ImportMsg::Total(n) => {
                        self.total = n;
                        if n == 0 {
                            self.importing = false;
                            self.imp_rx = None;
                            self.note = Some(("这个文件夹里没有 EPUB".to_string(), now + 4.0));
                        }
                    }
                    ImportMsg::Step(i, name) => {
                        self.done = i;
                        self.current = name;
                    }
                    ImportMsg::Done(added, failed, l) => {
                        self.importing = false;
                        self.done = self.total;
                        self.current.clear();
                        self.imp_rx = None;
                        self.note = Some((
                            if failed == 0 {
                                format!("已导入 {added} 本")
                            } else {
                                format!("已导入 {added} 本，{failed} 本失败")
                            },
                            now + 4.0,
                        ));
                        // 导入不拷贝，候选列表里的书**仍然在磁盘上**，
                        // 所以不能像以前那样按「是否落进 books 目录」过滤；
                        // 直接对着新书库把已经在架上的书从候选里摘掉，避免重复勾选。
                        self.found
                            .retain(|f| !l.entries.iter().any(|e| e.path == f.path));
                        self.sel
                            .retain(|p| !l.entries.iter().any(|e| &e.path == p));
                        self.dir_sel
                            .retain(|p| !l.entries.iter().any(|e| &e.path == p));
                        lib = Some(l);
                    }
                }
            }
        }
        lib
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_cover, webp_encode};

    fn solid(w: u32, h: u32) -> image::RgbaImage {
        image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 256) as u8, (y % 256) as u8, 128, 255])
        })
    }

    #[test]
    fn decode_cover_contains_requested_box() {
        // 2:3 母版解码进 2:3 盒子：正好填满盒子像素数（等比）。
        let bytes = webp_encode(&solid(512, 768)).expect("encode");
        for (w, h) in [(192u32, 288u32), (512, 768), (640, 960)] {
            let (data, dw, dh) = decode_cover(&bytes, w, h).expect("decode");
            assert_eq!((dw, dh), (w, h));
            assert_eq!(data.len(), (w * h * 4) as usize);
        }
    }

    #[test]
    fn decode_cover_keeps_full_aspect_without_cropping() {
        // 非 2:3 的源（正方形 / 宽图 / 长条）按比例完整放进盒子：不裁剪、不变形、不放大。
        for (sw, sh) in [(300u32, 300u32), (600, 300), (200, 500), (100, 100)] {
            let bytes = webp_encode(&solid(sw, sh)).expect("encode");
            for (w, h) in [(192u32, 288u32), (384, 546)] {
                let (data, dw, dh) = decode_cover(&bytes, w, h).expect("decode");
                assert_eq!(data.len(), (dw * dh * 4) as usize);
                assert!(dw <= w && dh <= h, "src {sw}x{sh} -> {dw}x{dh} box {w}x{h}");
                // 至少一边贴住盒子（contain），且宽高比与源一致（误差 ≤ 1px 取整）
                assert!(dw == w || dh == h, "src {sw}x{sh} -> {dw}x{dh} box {w}x{h}");
                let src_r = sw as f32 / sh as f32;
                let dst_r = dw as f32 / dh as f32;
                assert!((src_r - dst_r).abs() <= 0.02, "src {sw}x{sh} -> {dw}x{dh}");
            }
        }
    }

    #[test]
    fn encode_cover_preserves_source_aspect() {
        use super::{encode_cover, COVER_H, COVER_W};
        for (sw, sh) in [(300u32, 300u32), (600, 300), (200, 500)] {
            let bytes = webp_encode(&solid(sw, sh)).expect("encode");
            let cover = encode_cover(&bytes).expect("encode cover");
            let (cw, ch) = super::super::render::webp_size(&cover).expect("size");
            assert!(cw <= COVER_W && ch <= COVER_H);
            assert!(cw == COVER_W || ch == COVER_H, "{sw}x{sh} -> {cw}x{ch}");
            let src_r = sw as f32 / sh as f32;
            let dst_r = cw as f32 / ch as f32;
            assert!((src_r - dst_r).abs() <= 0.02, "{sw}x{sh} -> {cw}x{ch}");
        }
    }
}