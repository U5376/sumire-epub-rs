//! 页面合成：把 `Layout` 画进 `tiny_skia::Pixmap`（SPEC §7.1 的合成顺序）。

pub mod glyph;
pub mod peel;
pub mod prefetch;
pub mod theme;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

use crate::epub::container::Archive;
use crate::layout::{BoxKind, CellKind, Geom, StyleMetrics, StyleMap};
use crate::text::{is_zero_w, ReaderView};

pub const H_SCALES: [f32; 6] = [1.45, 1.30, 1.18, 1.10, 1.04, 1.0];

/// 单字墨迹缓存键：(字号位模式, 字符)。跨样式共享，同一字号只量一次。
type CharInkKey = (u32, char);
/// 单字墨迹缓存值：(上缘, 下缘, 左缘, 右缘)（前两者相对基线，后两者相对字身原点）。
type CharInkMap = Arc<Mutex<HashMap<CharInkKey, (f32, f32, f32, f32)>>>;

/// 弹注锚点（参考阅读器风格）的蓝色：文字与下划线同色。
pub const NOTE_BLUE: [u8; 3] = [26, 106, 194];

/// 整页主题底图的跨线程共享缓存：UI 与两条预取线程共用同一份铺好的底图（约 7~8MB），
/// 既避免每个 Renderer 各自解码/缩放一次（首次约 100ms），也不重复占内存。
type BgCache = HashMap<String, (Option<Arc<Pixmap>>, bool)>;
static BG_CACHE: std::sync::OnceLock<std::sync::Mutex<BgCache>> = std::sync::OnceLock::new();

fn bg_cache_key(bg: theme::BgImg, pw: u32, ph: u32) -> String {
    format!(
        "#bg|{:x}|{}x{}|{}",
        bg.bytes.as_ptr() as usize,
        pw,
        ph,
        bg.tile as u8
    )
}

/// 主题底图铺成整页大小：小纹理平铺、整页图按画布尺寸重采样。结果跨 Renderer 共享缓存。
/// 返回 (底图及是否不透明, 是否命中缓存)。
fn background_pixmap(bg: theme::BgImg, pw: u32, ph: u32) -> (Option<(Arc<Pixmap>, bool)>, bool) {
    let key = bg_cache_key(bg, pw, ph);
    let cache = BG_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some((v, opaque)) = g.get(&key) {
            return (v.clone().map(|pm| (pm, *opaque)), true);
        }
    }
    let p = decode_pixmap(bg.bytes, None)
        .and_then(|base| {
            let base_opaque = base.pixels().iter().all(|px| px.alpha() == 255);
            if !bg.tile {
                let mut out = resize_pixmap(&base, pw, ph)?;
                // 不透明整页底图：缩放插值会把少数像素 alpha 舍入成 254，导致「opaque」判断失败，
                // 之后每页退化成全幅双线性 draw_pixmap（实测 65~80ms/页）。直接收正 alpha 为 255，
                // 保住整块 memcpy 的快速路径。
                if base_opaque {
                    for px in out.data_mut().chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
                return Some(out);
            }
            let mut out = Pixmap::new(pw, ph)?;
            let (bw, bh) = (base.width() as usize, base.height() as usize);
            if bw == 0 || bh == 0 {
                return None;
            }
            // 目标初始全透明，把贴图按行整段拷贝与「逐块 draw_pixmap」结果一致，
            // 但省掉几万次绘制调用：平铺一次只要几毫秒。
            let src = base.data();
            let (pw_u, ph_u) = (pw as usize, ph as usize);
            let dst = out.data_mut();
            for y in 0..ph_u {
                let sy = y % bh;
                let src_row = &src[sy * bw * 4..(sy + 1) * bw * 4];
                let row_off = y * pw_u * 4;
                let mut x = 0usize;
                while x < pw_u {
                    let n = bw.min(pw_u - x);
                    let d0 = row_off + x * 4;
                    dst[d0..d0 + n * 4].copy_from_slice(&src_row[..n * 4]);
                    x += n;
                }
            }
            Some(out)
        })
        .map(Arc::new);
    let opaque = p
        .as_ref()
        .is_some_and(|pm| pm.pixels().iter().all(|px| px.alpha() == 255));
    if let Ok(mut g) = cache.lock() {
        if g.len() >= 4 {
            g.clear();
        }
        g.insert(key, (p.clone(), opaque));
    }
    (p.map(|pm| (pm, opaque)), false)
}

/// 主题底图的整屏 Pic：供 UI 浮层（例如侧边目录抽屉）沿用同一张主题背景。
/// 与整页渲染共用同一份铺好的底图，转成 `Pic` 后缓存复用（只在首次拷贝一次）。
static BG_PIC_CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Option<Arc<crate::ui::Pic>>>>> =
    std::sync::OnceLock::new();

pub(crate) fn background_pic(bg: theme::BgImg, pw: u32, ph: u32) -> Option<Arc<crate::ui::Pic>> {
    let key = bg_cache_key(bg, pw, ph);
    let cache = BG_PIC_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()));
    if let Ok(g) = cache.lock() {
        if let Some(v) = g.get(&key) {
            return v.clone();
        }
    }
    let (res, _) = background_pixmap(bg, pw, ph);
    let pic = res.map(|(pm, _)| Arc::new(crate::ui::Pic::from_pixmap(pm.as_ref())));
    if let Ok(mut g) = cache.lock() {
        if g.len() >= 4 {
            g.clear();
        }
        g.insert(key, pic.clone());
    }
    pic
}

/// 横向亚像素定位：把笔位量化到 1/4 像素，返回整像素基准 + 0~3 档位。
///
/// 亚像素档位只影响贴图位置，字距仍按真实 advance 累加，避免逐字取整后整行漂移。
fn subpixel(v: f32) -> (i32, u8) {
    let base = v.floor();
    let mut sub = ((v - base) * 4.0).round() as i32;
    let mut base = base as i32;
    if sub >= 4 {
        sub = 0;
        base += 1;
    }
    (base, sub as u8)
}

/// `a * b / 255`（a、b ∈ 0..=255）的精确快速算法，省掉逐像素整数除法。
#[inline]
fn mul255(a: u32, b: u32) -> u32 {
    let t = a * b + 0x80;
    ((t >> 8) + t) >> 8
}

/// 一种文字颜色的着色表：覆盖率只有 256 种取值，把「颜色 × 覆盖率」的乘积
/// 提前算好，逐像素只查表。
///
/// 页面底色是纯色（绝大多数像素都是），压在纯色底上的结果也能整像素查表，
/// 一像素一次 4 字节存储；压在插图 / 选区上的少数像素才走精确混合。
struct Ink {
    /// 覆盖率 255 时的整像素值（RGBA，本机字节序）。
    full: u32,
    /// 压在纯色页底上、各覆盖率档位对应的整像素值。
    on_bg: [u32; 256],
    /// 前景色 × 覆盖率（逐通道）。
    pre: [[u8; 256]; 3],
}

impl Ink {
    fn new(fg: [u8; 3], bg: [u8; 3]) -> Self {
        let mut on_bg = [0u32; 256];
        let mut pre = [[0u8; 256]; 3];
        for a in 0..=255u32 {
            let keep = 255 - a;
            let mut px = [0u8; 4];
            for c in 0..3 {
                let p = mul255(fg[c] as u32, a);
                pre[c][a as usize] = p as u8;
                px[c] = (p + mul255(bg[c] as u32, keep)) as u8;
            }
            px[3] = 255;
            on_bg[a as usize] = u32::from_ne_bytes(px);
        }
        Ink {
            full: on_bg[255],
            on_bg,
            pre,
        }
    }
}

/// 把字形覆盖率位图贴进页面：位图只有覆盖率，颜色在贴图时才乘上去，
/// 所以同一字形在不同颜色（正文 / 弹注蓝 / 注音）下共用同一份缓存。
fn blit_mask(
    pm: &mut Pixmap,
    mask: &glyph::GlyphMask,
    pen: i32,
    baseline: i32,
    ink: &Ink,
    bg: u32,
) {
    let dx = pen + mask.ox;
    let dy = baseline + mask.oy;
    let (dw, dh) = (pm.width() as i32, pm.height() as i32);
    let x0 = dx.max(0);
    let y0 = dy.max(0);
    let x1 = (dx + mask.w as i32).min(dw);
    let y1 = (dy + mask.h as i32).min(dh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let mw = mask.w as usize;
    let cov = &mask.cov;
    let data = pm.data_mut();
    let (ox, oy) = ((x0 - dx) as usize, (y0 - dy) as usize);
    let (cw, ch) = ((x1 - x0) as usize, (y1 - y0) as usize);
    let dwu = dw as usize;
    for row in 0..ch {
        let cov_row = &cov[(oy + row) * mw + ox..][..cw];
        let drow = ((y0 as usize + row) * dwu + x0 as usize) * 4;
        let dst = &mut data[drow..drow + cw * 4];
        for (a, px) in cov_row.iter().zip(dst.chunks_exact_mut(4)) {
            let a = *a;
            if a == 0 {
                continue;
            }
            let cur = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
            if cur == bg {
                px.copy_from_slice(&ink.on_bg[a as usize].to_ne_bytes());
                continue;
            }
            if a == 255 {
                px.copy_from_slice(&ink.full.to_ne_bytes());
                continue;
            }
            let keep = 255 - a as u32;
            let ai = a as usize;
            px[0] = (ink.pre[0][ai] as u32 + mul255(px[0] as u32, keep)) as u8;
            px[1] = (ink.pre[1][ai] as u32 + mul255(px[1] as u32, keep)) as u8;
            px[2] = (ink.pre[2][ai] as u32 + mul255(px[2] as u32, keep)) as u8;
            px[3] = 255;
        }
    }
}

/// 页面底色对应的整像素值（用于 `blit_mask` 的纯色底快速路径）。
#[inline]
fn bg_u32(bg: [u8; 3]) -> u32 {
    u32::from_ne_bytes([bg[0], bg[1], bg[2], 255])
}

/// 与 Python `round()` 同口径的取整（.5 时取偶数），标题字号按此计算才不会与参考实现差 1pt。
pub fn py_round(v: f32) -> f32 {
    let f = v.floor();
    let d = v - f;
    if d > 0.5 || (d == 0.5 && (f as i64) % 2 != 0) {
        f + 1.0
    } else {
        f
    }
}

/// 插图缓存预算（按显示尺寸的 RGBA 字节数计）。整本图的插图远超这个量，
/// 预算只留「当前页 + 前后几页」那一批：1080p 一张整页大图约 8MB，
/// 96MB 够放十来张，正好覆盖 ±3 页的预载窗口；再往前翻才淘汰最久没看的那张。
/// 超预算按插入顺序淘汰，不做整表清空——否则翻回去的页要全部重解码。
///
/// 具体数值按设备档位走 [`crate::budget`]：桌面 96MB，安卓低端降到 24MB。
fn img_budget() -> usize {
    crate::budget::current().img_bytes
}

/// 共享的插图缓存：UI 线程与预载工作线程用同一份「解码 + 缩放」结果。
///
/// 之前两边各存一份：同一张大图会被解码两次，白烧一整个核心的解码时间；
/// 更要命的是预载线程解好的图 UI 线程用不上——预载只要慢一帧，UI 现场画
/// 那一页仍要从头解码几百毫秒，「翻到彩图要加载一下」就是这么来的。
/// 共享之后谁先解好谁写进来，另一边立刻命中，UI 的同步兜底路径只剩合成。
pub struct ImgStore {
    inner: Mutex<ImgStoreInner>,
    /// 一张图落地（或确认无图）时唤醒等它的线程。
    done: Condvar,
    /// 常驻字节上限；测试里可缩小到几 KB，把「超预算即淘汰」跑成秒级用例。
    /// 用原子量是为了运行时内存控制切换档位时，UI 与预载线程共享的缓存能立即收紧。
    budget: std::sync::atomic::AtomicUsize,
}

struct ImgStoreInner {
    images: HashMap<String, Option<Arc<Pixmap>>>,
    /// 插图是否整张不透明：不透明时 1:1 绘制可以直接整行拷贝，不走逐像素合成。
    flags: HashMap<String, bool>,
    /// 按显存预算淘汰：队列头最久没被用过，超预算就从队头丢。
    /// 命中时条目会被挪到队尾（见 `get`），刚看过的图不会被新预载的挤掉。
    order: Vec<String>,
    bytes: usize,
    /// 正在后台解码的键。UI 与预载线程据此避免同一张大图被两边各解一遍：
    /// 预载线程要的图已经在解，就等它落地，而不是自己再烧一遍 CPU。
    pending: HashSet<String>,
    /// 已经从队列里取走、正在解码的键。只有这些值得等：还在排队的任务
    /// 可能排在别的图后面，等它不如自己当场解，之后那条任务会被去重取消。
    running: HashSet<String>,
}

impl Default for ImgStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ImgStore {
    pub fn new() -> Self {
        ImgStore {
            inner: Mutex::new(ImgStoreInner {
                images: HashMap::new(),
                flags: HashMap::new(),
                order: Vec::new(),
                bytes: 0,
                pending: HashSet::new(),
                running: HashSet::new(),
            }),
            done: Condvar::new(),
            budget: std::sync::atomic::AtomicUsize::new(img_budget()),
        }
    }

    /// 运行时切换内存档位：更新上限并立即淘汰超额条目。
    pub fn set_budget(&self, budget: usize) {
        self.budget.store(budget.max(1), Ordering::Relaxed);
        self.trim();
    }

    fn trim(&self) {
        let budget = self.budget.load(Ordering::Relaxed).max(1);
        let mut g = self.lock();
        while g.bytes > budget && g.order.len() > 1 {
            let old = g.order.remove(0);
            if let Some(Some(pm)) = g.images.remove(&old) {
                g.bytes = g
                    .bytes
                    .saturating_sub(pm.width() as usize * pm.height() as usize * 4);
            }
            g.flags.remove(&old);
        }
    }

    /// 指定预算构造：只给测试用，验证「超预算按插入顺序淘汰」确实生效。
    #[cfg(test)]
    fn with_budget(budget: usize) -> Self {
        let s = Self::new();
        s.budget.store(budget.max(1), Ordering::Relaxed);
        s
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ImgStoreInner> {
        match self.inner.lock() {
            Ok(g) => g,
            Err(e) => e.into_inner(),
        }
    }

    /// 命中返回 (图, 是否不透明)；命中的图挪到淘汰队尾，刚看过的图不会被挤掉。
    pub fn get(&self, key: &str) -> Option<(Option<Arc<Pixmap>>, bool)> {
        let mut g = self.lock();
        let v = g.images.get(key)?.clone();
        let opaque = g.flags.get(key).copied().unwrap_or(false);
        if let Some(pos) = g.order.iter().position(|k| k == key) {
            let k = g.order.remove(pos);
            g.order.push(k);
        }
        Some((v, opaque))
    }

    /// 这一张是否已经解过（有图或无图都算）：预解码据此跳过重复任务。
    pub fn contains(&self, key: &str) -> bool {
        self.lock().images.contains_key(key)
    }

    /// 当前占用（字节, 条目数）。诊断用：确认淘汰确实把常驻量压在预算内。
    pub fn usage(&self) -> (usize, usize) {
        let g = self.lock();
        (g.bytes, g.images.len())
    }

    /// 这一张是否正在被后台线程解码（已经离开队列，马上就会有结果）。
    fn is_running(&self, key: &str) -> bool {
        self.lock().running.contains(key)
    }

    /// 后台线程取走任务时登记：让预载线程知道「这张正在解，值得等一下」。
    fn mark_running(&self, key: &str) {
        self.lock().running.insert(key.to_string());
    }

    /// 认领一张图的解码：返回 false 表示已经有线程在解了。
    fn mark_pending(&self, key: &str) -> bool {
        self.lock().pending.insert(key.to_string())
    }

    /// 任务没能排进队列：撤销认领，等它的线程改为自己解。
    fn unmark_pending(&self, key: &str) {
        let mut g = self.lock();
        g.pending.remove(key);
        drop(g);
        self.done.notify_all();
    }

    /// 等一张正在后台解码的图落地（最多 `dur`），返回时图已就绪或确认无图。
    /// 超时返回 None：调用方改为自己解码，绝不让预载线程无限期挂住。
    fn wait(&self, key: &str, dur: Duration) -> Option<(Option<Arc<Pixmap>>, bool)> {
        let deadline = Instant::now() + dur;
        let mut g = self.lock();
        loop {
            if let Some(v) = g.images.get(key) {
                let opaque = g.flags.get(key).copied().unwrap_or(false);
                return Some((v.clone(), opaque));
            }
            if !g.pending.contains(key) && !g.running.contains(key) {
                return None;
            }
            let left = deadline.checked_duration_since(Instant::now())?;
            let (ng, res) = match self.done.wait_timeout(g, left) {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            g = ng;
            if res.timed_out() {
                return None;
            }
        }
    }

    /// 写入一张；`None` 表示确定无图（缺文件 / 坏条目），不再重试。
    /// 已经有解码好的版本时，后来的（尤其是「无图」）一律不覆盖。
    fn put(&self, key: String, pix: Option<Arc<Pixmap>>, opaque: bool) {
        let mut g = self.lock();
        g.pending.remove(&key);
        g.running.remove(&key);
        if let Some(Some(_)) = g.images.get(&key) {
            drop(g);
            self.done.notify_all();
            return;
        }
        let fresh = !g.images.contains_key(&key);
        if let Some(pm) = pix.as_ref() {
            g.bytes += pm.width() as usize * pm.height() as usize * 4;
        }
        if fresh {
            g.order.push(key.clone());
        }
        g.flags.insert(key.clone(), opaque);
        g.images.insert(key, pix);
        let budget = self.budget.load(Ordering::Relaxed).max(1);
        while g.bytes > budget && g.order.len() > 1 {
            let old = g.order.remove(0);
            if let Some(Some(pm)) = g.images.remove(&old) {
                g.bytes = g
                    .bytes
                    .saturating_sub(pm.width() as usize * pm.height() as usize * 4);
            }
            g.flags.remove(&old);
        }
        drop(g);
        // 图已落地：叫醒正在等它的预载线程，让它们接着排版而不是自己再解一遍。
        self.done.notify_all();
    }
}

pub struct Renderer {
    pub fonts: Arc<glyph::Fonts>,
    pub style_px: HashMap<String, f32>,
    /// 解码 + 缩放后的插图：与预载工作线程共享同一份（见 `ImgStore`）。
    pub store: Arc<ImgStore>,
    /// 预载时插图解码交给后台线程：整页插图解码 + 缩放要 200ms 以上，
    /// 卡在 UI 线程上翻页必掉帧。`true` 时缺图先跳过，由后台线程补上。
    pub async_imgs: bool,
    /// 本轮渲染是否有插图被推到后台（预载的成品先别缓存，图齐了再画一次）。
    img_missed: bool,
    img_q: Option<Arc<ImgQueue>>,
    img_ready: Arc<Mutex<Vec<ImgOut>>>,
    img_pending: Vec<String>,
    /// 后台插图交付代数：每收到一批新图 +1。缺图页据此判断「图是不是已经到位」，
    /// 不依赖谁先调用 `poll_images`（渲染路径自己也会顺手收图）。
    img_gen: u64,
}

/// 后台解码任务：字节在 UI 线程读出（zip 解压很快），解码与缩放留在工作线程。
/// 预热任务则连字节都不在 UI 线程读：大图整条解压要几十毫秒，空闲帧会被顶成慢帧。
struct ImgJob {
    key: String,
    src: ImgSource,
    ink: Option<([u8; 3], [u8; 3])>,
    tw: u32,
    th: u32,
    /// 越小越先解码：离当前页越近、且是要翻过去的方向，值越小。
    /// 快速连翻时靠这一项把「马上要显示的图」顶到最前面，
    /// 而不是让先入队的一堆远页把队列堵死。
    prio: u8,
}

/// 后台解码队列：按优先级取任务，多条线程共享一个队列。
/// 用优先级而不是先进先出，是因为「先入队」不等于「先要看到」：
/// 从第 11 页往前滚时，先排进队的是第 10、12 页，真正要看的第 3 页彩图
/// 排在后面，等滚到那儿只能现场解码——这就是「翻到彩图还在加载」的根因。
struct ImgQueue {
    q: Mutex<Vec<(u8, u64, ImgJob)>>,
    cv: Condvar,
    closed: AtomicBool,
    seq: AtomicU64,
    /// 解码成品 / 取消通知统一回到这里，由 UI 线程的 `poll_images` 消费。
    ready: Arc<Mutex<Vec<ImgOut>>>,
}

/// 后台解码结果。图本身由解码线程直接写进共享缓存（见 `spawn_img_worker`），
/// 这里只留一条「这一张有结果了」的通知：UI 据此重画缺图的页，并把等待标记摘掉。
pub enum ImgOut {
    Done(String),
    /// 任务被挤出了队列（从没开始解码）：只需把它从「等待中」名单摘掉。
    Cancel(String),
}

/// 队列上限：超过就挤掉优先级最差的一件。
/// 快速连翻时队列里塞的多是已经翻过去的页，挤掉它们才不会堵住新页。
const IMG_QUEUE_MAX: usize = 32;

impl ImgQueue {
    fn new(ready: Arc<Mutex<Vec<ImgOut>>>) -> Self {
        ImgQueue {
            q: Mutex::new(Vec::new()),
            cv: Condvar::new(),
            closed: AtomicBool::new(false),
            seq: AtomicU64::new(0),
            ready,
        }
    }

    /// 入队；同一 `key` 已在队里时只提升优先级，不重复解码。
    fn push(&self, job: ImgJob) -> bool {
        let mut q = match self.q.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        if let Some((p, _, _)) = q.iter_mut().find(|(_, _, j)| j.key == job.key) {
            if job.prio < *p {
                *p = job.prio;
            }
            return true;
        }
        if q.len() >= IMG_QUEUE_MAX {
            // 队列里全是更紧急的任务：这一张先不入队，由预载下一帧再试。
            let worst = q.iter().map(|(p, _, _)| *p).max().unwrap_or(0);
            if job.prio >= worst {
                return false;
            }
            let at = q
                .iter()
                .enumerate()
                .max_by_key(|(_, (p, s, _))| (*p, std::cmp::Reverse(*s)))
                .map(|(i, _)| i)
                .unwrap_or(0);
            let (_, _, old) = q.remove(at);
            // 被挤掉的那张要通知 UI 从「等待中」名单里摘掉，
            // 否则它的键会永远挂在 img_pending 上，`img_busy()` 一直为真。
            match self.ready.lock() {
                Ok(mut r) => r.push(ImgOut::Cancel(old.key)),
                Err(e) => e.into_inner().push(ImgOut::Cancel(old.key)),
            }
        }
        let s = self.seq.fetch_add(1, Ordering::Relaxed);
        q.push((job.prio, s, job));
        drop(q);
        self.cv.notify_one();
        true
    }

    fn pop(&self) -> Option<ImgJob> {
        let mut q = match self.q.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        loop {
            if self.closed.load(Ordering::Acquire) {
                return None;
            }
            if !q.is_empty() {
                let at = q
                    .iter()
                    .enumerate()
                    .min_by_key(|(_, (p, s, _))| (*p, *s))
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                return Some(q.remove(at).2);
            }
            q = match self.cv.wait(q) {
                Ok(q) => q,
                Err(e) => e.into_inner(),
            };
        }
    }

    /// 清掉尚未开始解码的排队任务（返回书架/换书时调用），正在解码的最多每线程一张会自然结束。
    fn cancel_pending(&self) -> Vec<ImgJob> {
        let mut q = match self.q.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        q.drain(..).map(|(_, _, j)| j).collect()
    }

    /// 关掉队列：返回还没开始解码的任务，供调用方撤销它们在共享缓存里的认领。
    fn close(&self) -> Vec<ImgJob> {
        let mut out = Vec::new();
        if let Ok(mut q) = self.q.lock() {
            self.closed.store(true, Ordering::Release);
            out = std::mem::take(&mut *q).into_iter().map(|(_, _, j)| j).collect();
            drop(q);
        }
        self.cv.notify_all();
        out
    }
}

enum ImgSource {
    /// 字节已经在手上（正文渲染时顺带读出来的那份）。
    Bytes(Vec<u8>),
    /// 让工作线程自己去 zip 里读：每条线程各开一个归档句柄，按名随机读。
    Zip {
        path: PathBuf,
        names: (String, String),
    },
}

pub struct Frame<'a> {
    /// 版面几何：UI 线程给整章 `Layout`，预载工作线程给一页行快照 `PageGeom`，
    /// 绘制代码只通过 `Geom` 查询，两条路径走同一份实现。
    pub layout: &'a dyn Geom,
    pub view: &'a ReaderView,
    pub theme: theme::Theme,
    pub width: u32,
    pub height: u32,
    pub scroll: f32,
    pub selection: Option<(usize, usize)>,
    /// 只画这一段行（闭区间）；`None` 表示按视口可见范围画。
    pub page: Option<(usize, usize)>,
    /// 物理像素渲染倍率：排版坐标仍是逻辑像素，光栅化按此倍率放大，纹理与屏幕 1:1 不发糊。
    pub scale: f32,
    /// 本章划线（区间 + 逐条颜色 + 样式 + 是否带笔记），画在文字下层。
    pub highlights: &'a [(usize, usize, [u8; 3], u8, bool)],
}

fn measure(fonts: &glyph::Fonts, px: f32, text: &str) -> f32 {
    let mut w = 0.0f32;
    for ch in text.chars() {
        w += fonts.advance_at(px, ch);
    }
    w
}

fn scale_of(fr: &Frame) -> f32 {
    if fr.scale > 0.25 {
        fr.scale
    } else {
        1.0
    }
}

/// 插图缓存键：图源 + 目标像素尺寸 + 主题墨迹化参数。
fn image_key(src: &str, tw: u32, th: u32, ink: Option<([u8; 3], [u8; 3])>) -> String {
    match ink {
        Some((fg, bg)) => format!(
            "{}|{}x{}|i{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            src, tw, th, fg[0], fg[1], fg[2], bg[0], bg[1], bg[2]
        ),
        None => format!("{}|{}x{}", src, tw, th),
    }
}

/// 纵向像素对齐：字形基线落在整物理像素上，横竖笔画才不会被半像素采样糊掉。
fn snap(v: f32) -> f32 {
    v.round()
}

/// 1:1 贴图：目标坐标取整后按行拷贝（预乘 RGBA）。
/// tiny_skia 的逐像素合成在 opt-level=z 下慢到几百毫秒一张整页插图，
/// 这里不透明源整行 memcpy，半透明源才逐像素混合。
fn blit_pixmap(dst: &mut Pixmap, src: &Pixmap, opaque: bool, dx: i32, dy: i32) {
    let (dw, dh) = (dst.width() as i32, dst.height() as i32);
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let x0 = dx.max(0);
    let y0 = dy.max(0);
    let x1 = (dx + sw).min(dw);
    let y1 = (dy + sh).min(dh);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let dwu = dw as usize;
    let swu = sw as usize;
    let ss = src.data();
    let dd = dst.data_mut();
    let span = (x1 - x0) as usize * 4;
    for y in y0..y1 {
        let srow = (y - dy) as usize * swu * 4 + (x0 - dx) as usize * 4;
        let drow = y as usize * dwu * 4 + x0 as usize * 4;
        if opaque {
            dd[drow..drow + span].copy_from_slice(&ss[srow..srow + span]);
            continue;
        }
        for k in 0..span / 4 {
            let si = srow + k * 4;
            let di = drow + k * 4;
            let a = ss[si + 3] as u32;
            if a == 255 {
                dd[di..di + 4].copy_from_slice(&ss[si..si + 4]);
            } else if a != 0 {
                let keep = 255 - a;
                dd[di] = (ss[si] as u32 + dd[di] as u32 * keep / 255) as u8;
                dd[di + 1] = (ss[si + 1] as u32 + dd[di + 1] as u32 * keep / 255) as u8;
                dd[di + 2] = (ss[si + 2] as u32 + dd[di + 2] as u32 * keep / 255) as u8;
                dd[di + 3] = 255;
            }
        }
    }
}

/// 可见行区间（闭区间）对应的显示偏移区间 `[起, 止)`。
/// 划线 / 选区 / 装饰按它裁剪，才不会把邻页那一行的线画进页底留白带。
fn visible_offsets(fr: &Frame, a: usize, b: usize) -> Option<(usize, usize)> {
    let la = fr.layout.lines().get(a)?;
    let lb = fr
        .layout
        .lines()
        .get(b.min(fr.layout.lines().len().saturating_sub(1)))?;
    Some((la.start, lb.end.max(la.start)))
}

/// 插图绘制变换：图已预缩放到目标像素尺寸，这里只按「目标尺寸 / 实际尺寸」做 1:1 映射。
/// 尺寸完全一致时用最近邻，省掉一次双线性重采样（大插图能省几十毫秒）。
fn pixmap_transform(sx: f32, sy: f32, x: f32, y: f32) -> (Transform, PixmapPaint) {
    let exact = (sx - 1.0).abs() < 0.01 && (sy - 1.0).abs() < 0.01;
    let quality = if exact {
        tiny_skia::FilterQuality::Nearest
    } else {
        tiny_skia::FilterQuality::Bilinear
    };
    let pp = PixmapPaint {
        quality,
        ..PixmapPaint::default()
    };
    let ts = Transform::from_row(sx, 0.0, 0.0, sy, x, y);
    (ts, pp)
}

/// 颜色亮度（0..1）：按感知权重算，用来判断底色 / 字色的深浅。
fn luma(c: [u8; 3]) -> f32 {
    (c[0] as f32 * 0.299 + c[1] as f32 * 0.587 + c[2] as f32 * 0.114) / 255.0
}

fn rgb_to_hsl(c: [u8; 3]) -> (f32, f32, f32) {
    let r = c[0] as f32 / 255.0;
    let g = c[1] as f32 / 255.0;
    let b = c[2] as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) * 0.5;
    if max - min < 1e-5 {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    (h * 60.0, s, l)
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> [u8; 3] {
    let q = if l < 0.5 {
        l * (1.0 + s)
    } else {
        l + s - l * s
    };
    let p = 2.0 * l - q;
    let chan = |t: f32| -> f32 {
        let t = if t < 0.0 {
            t + 1.0
        } else if t > 1.0 {
            t - 1.0
        } else {
            t
        };
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    let to_u8 = |v: f32| (v * 255.0).round().clamp(0.0, 255.0) as u8;
    let hh = h / 360.0;
    [
        to_u8(chan(hh + 1.0 / 3.0)),
        to_u8(chan(hh)),
        to_u8(chan(hh - 1.0 / 3.0)),
    ]
}

/// 字色 / 底色的 HSL 亮度分量（原版 `Util.rgb2hsl` 的第 3 项）。
fn hsl_l(c: [u8; 3]) -> f32 {
    (c[0].max(c[1]).max(c[2]) as f32 + c[0].min(c[1]).min(c[2]) as f32) / 510.0
}

/// 参考阅读器的划线亮度适配系数：原版 `Config_Read.isNightMode` 里算出来喂给
/// `HighLighter.setColorLightPercent` 的那个值（`HighLighter.mColorLightPercent`）：
/// * 夜间主题：字色亮度的一半，不低于 0.1（夜里的字本来就压暗，划线跟着暗）；
/// * 日间带底图：不调，保持原色，免得颜色被底图吃掉；
/// * 日间纯色底、底色亮度 < 0.4（深底）：同样不调；
/// * 其余日间纯色浅底：把亮度归到「字色 / 底色里较亮的那个的一半」，
///   四支笔在浅底上的明度因此被拉齐，这就是原版观感的来源。
fn hl_light_percent(th: &theme::Theme) -> f32 {
    let lf = hsl_l(th.fg);
    if th.night {
        return (lf * 0.5).max(0.1);
    }
    if th.bg_img.is_some() {
        return 0.0;
    }
    let lb = hsl_l(th.bg);
    if lb < 0.4 {
        return 0.0;
    }
    (lf.max(lb) * 0.5).max(0.1)
}

/// 划线在某个主题下的实际颜色：原版 `changeColorByLight` 只把 HSL 的亮度
/// 整个换成适配系数，色相与饱和度原样保留 —— 同一支笔在任何主题下都是
/// 「同一个色，只是明暗不同」，观感才和原版对得上。
pub fn hl_color_for(th: &theme::Theme, base: [u8; 3]) -> [u8; 3] {
    let pct = hl_light_percent(th);
    if pct <= 0.0 {
        return base;
    }
    let (h, s, _) = rgb_to_hsl(base);
    hsl_to_rgb(h, s, pct)
}

/// 有笔记划线的尾端标识矩形（未缩放排版坐标）：(x, y, 宽, 高)。
/// 样式照 参考阅读器的 `shape_mark_*.xml` + `mark_point.png`：接在划线末端的
/// 一枚圆角标签，里面点三个白点，表示这段划线挂着笔记。
/// 原版量出来是 25dip × 11dip、圆角 2dip，点径 2.7dip、点距 4.7dip、纯白 #f6f6f6，
/// 这里按排版单位等比照抄（排版单位 ≈ dip，正文 16 号字时基本 1:1）。
/// 水平方向整体落在划线区间**内部**（右缘与划线右缘对齐），不往划线末端之外伸：
/// 标记算划线自己的一部分，超出划线末端会看着像另贴了一块。
/// 竖直方向**以划线中心线为轴上下居中**：线从标记正中间穿过去，和原版一致。
/// 这要求划线本身离字脚够远（[`crate::layout::UNDERLINE_GAP`] 就是按这枚标记的
/// 半高 5.5px + 0.5px 空隙反推的），所以标记上缘正好落在本行字脚之下。
/// 行距压紧、划线被收回贴住字脚时空档不够，标记整体下移到上缘贴住字脚为止
/// （宁可吊在线的下方，也不顶进本行字形）。尺寸固定，不因下行是注音或空档变窄而收窄。
/// 绘制端与命中测试共用同一套几何，避免点不中。
pub const NOTE_BADGE_W: f32 = 30.0;
pub const NOTE_BADGE_H: f32 = 15.0;
/// 标记里三个点的半径与点间距，按标记高度的比例给：改标记高度时点阵等比跟随。
/// 原版量出来是点径 2.7dip、点距 4.7dip（比例 0.12 / 0.425），缩在 11 高的胶囊里
/// 偏小偏挤，看着像糊成一团；这里放大到点径约 3.7、点距约 6.0，三点分明、留白匀称。
pub const NOTE_BADGE_DOT_R: f32 = 0.15;
pub const NOTE_BADGE_DOT_STEP: f32 = 0.42;
/// 标记四角的圆角半径（未缩放排版像素）：原版 2dip，收得很轻。
pub const NOTE_BADGE_RADIUS: f32 = 3.0;

/// 波浪 / 点线两种划线样式与直线同粗：笔宽直接用划线粗细 `t`，
/// 振幅与点径按 `t` 的比例给，改划线粗细时三种样式一起变，不会一个粗一个细。
pub const UNDERLINE_WAVE_AMP: f32 = 0.7;
/// 波浪笔宽按划线粗细的比例给：波浪本身有起伏，跟直线一样粗会显得厚重。
pub const UNDERLINE_WAVE_W: f32 = 0.65;
/// 波浪的一个「半波」长度（相对划线粗细）：给得越大锯齿越稀、起伏越平缓。
pub const UNDERLINE_WAVE_STEP: f32 = 2.8;
pub const UNDERLINE_DOT_R: f32 = 0.5;
pub const UNDERLINE_DOT_STEP: f32 = 2.6;

pub fn note_badge_rect(
    layout: &dyn Geom,
    a: usize,
    b: usize,
) -> Option<(f32, f32, f32, f32)> {
    if b <= a {
        return None;
    }
    let rects = layout.underline_rects_for_range(a, b);
    let &(x, y, w, h) = rects.last()?;
    // 划线矩形下缘就是划线中心线（下移量已算在矩形里，与绘制端同一口径）。
    let uy = y + h;
    // 划线终点在 `b - 1`，先定位它所在的行。
    let lines = layout.lines();
    let li = lines.iter().position(|l| l.start < b && b - 1 < l.end)?;
    // 上边界是本行实测字脚：`under_gap` 就是划线到墨迹下缘的距离。
    let ink_bottom = uy - lines[li].under_gap;
    let next = lines[li + 1..].iter().find(|l| l.ink_top.is_some());
    // 尺寸优先取满高；标记放在本行文本（含上方 rt 注音）下方的字脚之后。
    let mut bh = NOTE_BADGE_H;
    // 空间够时以划线中心线为轴上下居中（上缘仍不高于本行字脚）。
    let mut by = (uy - bh * 0.5).max(ink_bottom);
    if let Some(top) = next.and_then(|l| l.ink_top) {
        let gap = top - ink_bottom;
        if gap < bh {
            // 行距压紧、下行带 rt 注音等极端情况：没有足够的行间空档时收紧高度，
            // 贴着本行字脚下方放，宁可标记扁一点也不压住下一行的注音 / 正文。
            bh = gap.clamp(0.0, NOTE_BADGE_H);
            by = ink_bottom;
            if bh < 1.5 {
                return None;
            }
        } else {
            by = by.min(top - bh);
        }
    }
    // 宽度不超过划线本身（很短的划线就整条铺满），不随高度变化。
    let bw = NOTE_BADGE_W.min(w).max(1.0);
    // 标签右缘与划线右缘对齐。
    let xx = x + w - bw;
    Some((xx, by, bw, bh))
}

/// 波浪划线路径：在基线上下交替起伏，`amp` 为振幅、`step` 为一个半波的长度。
/// 用二次曲线在峰谷之间过渡，比折线少一层硬角，起伏看着平缓。
fn wave_path(x0: f32, x1: f32, y: f32, amp: f32, step: f32) -> Option<Path> {
    if x1 - x0 < 1.0 || step <= 0.0 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y);
    let mut x = x0;
    let mut up = true;
    while x < x1 {
        let nx = (x + step).min(x1);
        let ty = if up { y - amp } else { y + amp };
        // 控制点放在两端之间的中点、峰谷高度上：曲线在端点处仍保持水平，
        // 峰谷不会是尖角，锯齿感自然淡掉。
        pb.quad_to(x + (nx - x) * 0.5, ty, nx, y);
        x = nx;
        up = !up;
    }
    pb.finish()
}

/// 圆角矩形路径：四个角各用一个二次曲线收角。`r` 超过半宽 / 半高时自动收成胶囊。
fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    if w <= 0.0 || h <= 0.0 {
        return None;
    }
    let r = r.clamp(0.0, w.min(h) * 0.5);
    if r <= 0.0 {
        return Some(PathBuilder::from_rect(tiny_skia::Rect::from_xywh(x, y, w, h)?));
    }
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.quad_to(x + w, y, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.quad_to(x + w, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.quad_to(x, y + h, x, y + h - r);
    pb.line_to(x, y + r);
    pb.quad_to(x, y, x + r, y);
    pb.close();
    pb.finish()
}

impl Renderer {
    pub fn new(fonts: glyph::Fonts) -> Self {
        Renderer::with_fonts(Arc::new(fonts))
    }

    /// 用已共享的字体库构造：预载工作线程与 UI 线程各自持有一个 `Renderer`，
    /// 字体库（只读 + 回退缓存加锁）用同一个 `Arc` 共享，省掉一份重复加载。
    pub fn with_fonts(fonts: Arc<glyph::Fonts>) -> Self {
        Renderer::with_store(fonts, Arc::new(ImgStore::new()))
    }

    /// 用已共享的字体库与插图缓存构造：预载线程与 UI 线程共用一份插图缓存，
    /// 同一张大图只解码一次，谁先解好另一边立刻命中。
    pub fn with_store(fonts: Arc<glyph::Fonts>, store: Arc<ImgStore>) -> Self {
        Renderer {
            fonts,
            style_px: HashMap::new(),
            store,
            async_imgs: false,
            img_missed: false,
            img_q: None,
            img_ready: Arc::new(Mutex::new(Vec::new())),
            img_pending: Vec::new(),
            img_gen: 0,
        }
    }

    /// 预解码一批插图：只把后台队列填上（不产出纹理），供跨章翻页前把
    /// 邻章边界页的插图提前解好，翻过去时不会一页一停地等图。
    /// `srcs` 为 (图源, 目标宽, 目标高, 优先级)，缓存键与 `image()` 同口径。
    /// 优先级跟着「离当前页的远近」走：工作线程按优先级取任务，远页不会堵住近页。
    /// `max_jobs` 限制本次最多排多少张，避免一帧里把几十张图从 zip 里读出来。
    pub fn prewarm_images(
        &mut self,
        zip: (&std::path::Path, &dyn Fn(&str) -> (String, String)),
        ink: Option<([u8; 3], [u8; 3])>,
        srcs: &[(String, u32, u32, u8)],
        max_jobs: usize,
    ) -> bool {
        let mut queued = false;
        let mut jobs = 0usize;
        for (src, tw, th, prio) in srcs {
            if jobs >= max_jobs {
                break;
            }
            let (tw, th) = ((*tw).max(1), (*th).max(1));
            let key = image_key(src, tw, th, ink);
            // 共享缓存里可能已经被预载线程解好了：别再排一次重复的解码任务。
            // 认领失败说明后台已经在解这张，同样跳过。
            if self.store.contains(&key) || !self.store.mark_pending(&key) {
                continue;
            }
            let ready = self.img_ready.clone();
            let store = self.store.clone();
            let q = self
                .img_q
                .get_or_insert_with(|| spawn_img_worker(ready, store));
            let job = ImgJob {
                key: key.clone(),
                src: ImgSource::Zip {
                    path: zip.0.to_path_buf(),
                    names: zip.1(src),
                },
                ink,
                tw,
                th,
                prio: *prio,
            };
            if q.push(job) {
                self.img_pending.push(key);
                queued = true;
                jobs += 1;
            } else {
                self.store.unmark_pending(&key);
            }
        }
        queued
    }

    /// 把后台线程解好的插图收进缓存，返回这一轮是否收到新图。
    pub fn poll_images(&mut self) -> bool {
        let batch = match self.img_ready.lock() {
            Ok(mut q) => std::mem::take(&mut *q),
            Err(_) => return false,
        };
        let got = !batch.is_empty();
        if got {
            self.img_gen = self.img_gen.wrapping_add(1);
        }
        for out in batch {
            let key = match out {
                // 被挤出队列的任务：只摘掉等待标记，不往缓存里写「无图」。
                ImgOut::Cancel(k) => {
                    self.img_pending.retain(|x| x != &k);
                    self.store.unmark_pending(&k);
                    continue;
                }
                ImgOut::Done(k) => k,
            };
            // 图已经由解码线程写进共享缓存了：这里只摘掉等待标记。
            self.img_pending.retain(|k| k != &key);
        }
        got
    }

    /// 取走「本轮渲染有图被推到后台」的标记（预载端据此丢弃缺图的成品纹理）。
    pub fn take_img_missed(&mut self) -> bool {
        std::mem::take(&mut self.img_missed)
    }

    /// 后台插图交付代数：变了就说明有新图落地，缺图页可以重画一次。
    pub fn img_gen(&self) -> u64 {
        self.img_gen
    }

    /// 还有插图在后台解码：缺图页该继续等，别急着按「无图」重画。
    pub fn img_busy(&self) -> bool {
        !self.img_pending.is_empty()
    }

    /// 返回书架 / 换书时取消尚未开始的插图解码任务，清空等待名单与旧书结果，
    /// 避免后台线程继续解码大图、和书架绘制抢 CPU / 磁盘。
    pub fn cancel_pending_images(&mut self) {
        if let Some(q) = &self.img_q {
            for job in q.cancel_pending() {
                self.store.unmark_pending(&job.key);
            }
        }
        if let Ok(mut r) = self.img_ready.lock() {
            r.clear();
        }
        self.img_pending.clear();
        self.img_missed = false;
    }

    /// 换字体族（字形位图缓存挂在字体库上，随新字体库一起换掉；样式需由调用方重建）。
    pub fn set_fonts(&mut self, fonts: glyph::Fonts) {
        self.fonts = Arc::new(fonts);
        self.style_px.clear();
    }

    /// 生成一套样式度量（宽度缓存挂在度量对象上，跨章复用）。
    ///
    /// 字号对外以 pt 计（与参考实现 Tk 的 `tkfont.Font(size=...)` 同口径），
    /// 排版本内部统一换算成 px（96 DPI 下 1pt = 4/3 px）。
    ///
    /// 行距不在这里乘：度量里的 `linespace` 是字体自身的行高，行距由排版引擎
    /// 按 `linespace * spacing` 乘一次（见 SPEC §5.3）。若在这里再乘一遍，
    /// 行距会被平方放大（1.8 档会变成 3.24 倍行高）。
    pub fn build_styles(&mut self, size: f32) -> Arc<StyleMap> {
        let pt = 96.0 / 72.0;
        let base_px = size * pt;
        let rt_px = (size - 3.0).max(7.0) * pt;
        let mut pxmap: HashMap<String, f32> = HashMap::new();
        for name in ["base", "bold", "italic", "bold_italic"] {
            pxmap.insert(name.to_string(), base_px);
        }
        for name in ["rt", "rt_bold"] {
            pxmap.insert(name.to_string(), rt_px);
        }
        for (i, k) in H_SCALES.iter().enumerate() {
            let h_pt = py_round(size * k).max(7.0);
            pxmap.insert(format!("h{}", i + 1), h_pt * pt);
        }
        let mut map: StyleMap = HashMap::new();
        let char_ink: CharInkMap = Arc::new(Mutex::new(HashMap::new()));
        for (name, px) in pxmap.iter() {
            let fonts = self.fonts.clone();
            let p = *px;
            let ascent = fonts.ascent_at(p);
            let descent = -fonts.descent_at(p);
            let linespace = ascent + descent + fonts.line_gap_at(p);
            let (ink_asc, ink_desc) = fonts.ink_extents(p);
            let mut m = StyleMetrics::new(p, ascent, descent, linespace, move |t: &str| {
                measure(&fonts, p, t)
            });
            m.set_ink(ink_asc, ink_desc);
            let ink_fonts = self.fonts.clone();
            let ink_cache = char_ink.clone();
            // 同一字形的墨迹上下缘与左右缘一次量出、共用缓存：排版端按竖向
            // （注音带）与横向（行首标点挂出）分别取用，量字只跑一次。
            let bounds: Arc<dyn Fn(char) -> (f32, f32, f32, f32) + Send + Sync> =
                Arc::new(move |ch: char| {
                    let key = (p.to_bits(), ch);
                    let mut g = ink_cache.lock().unwrap_or_else(|e| e.into_inner());
                    if let Some(v) = g.get(&key) {
                        return *v;
                    }
                    let v = ink_fonts
                        .outline_at(p, ch)
                        .map(|q| {
                            let b = q.bounds();
                            (-b.top(), b.bottom(), b.left(), b.right())
                        })
                        .unwrap_or((0.0, 0.0, 0.0, 0.0));
                    g.insert(key, v);
                    v
                });
            m.set_ink_fn({
                let bounds = bounds.clone();
                move |t: &str| {
                    let mut a = 0.0f32;
                    let mut d = 0.0f32;
                    for ch in t.chars() {
                        if ch.is_whitespace() || is_zero_w(ch) {
                            continue;
                        }
                        let (ca, cd, _, _) = bounds(ch);
                        a = a.max(ca);
                        d = d.max(cd);
                    }
                    (a, d)
                }
            });
            m.set_ink_x_fn(move |ch: char| {
                let (_, _, l, r) = bounds(ch);
                (l, r)
            });
            map.insert(name.clone(), m);
        }
        self.style_px = pxmap;
        Arc::new(map)
    }

    fn px_of(&self, style: &str) -> f32 {
        self.style_px
            .get(style)
            .copied()
            .unwrap_or_else(|| self.fonts.px)
    }

    /// 取插图（已按目标像素尺寸预缩放），返回 (图, 是否整张不透明)。
    fn image(
        &mut self,
        src: &str,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
        ink: Option<([u8; 3], [u8; 3])>,
        tw: u32,
        th: u32,
    ) -> Option<(Arc<Pixmap>, bool)> {
        let key = image_key(src, tw, th, ink);
        self.poll_images();
        // 命中共享缓存：图可能刚被预载工作线程解好，UI 这边直接拿来合成，
        // 不用再等一帧、更不用现场解码。
        if let Some((v, opaque)) = self.store.get(&key) {
            return v.map(|pm| (pm, opaque));
        }
        let bytes = match load(src) {
            Some(b) => b,
            // 读不到图（损坏条目 / 缺文件）：按无图处理，别把这一页永远挂在等待表里。
            None => {
                self.store.put(key, None, false);
                return None;
            }
        };
        // 预载渲染：解码丢给后台线程，本帧先不画这张图，等图好了再重画一次。
        // 这样翻页动画里不会有几百毫秒的同步解码。行内小图标 / gaiji 解码只要
        // 几毫秒，为它闪一帧空洞不划算，仍旧当场解码；但源文件本身很大时
        // （大图缩成小尺寸显示）解码仍要几十上百毫秒，一样得丢给后台。
        if self.async_imgs && (tw as u64 * th as u64 > 200_000 || bytes.len() > 256_000) {
            let queued = if !self.store.mark_pending(&key) {
                // 已经有线程在解这张：等它落地就行，别再排一份重复的解码。
                true
            } else {
                let ready = self.img_ready.clone();
                let store = self.store.clone();
                let q = self.img_q.get_or_insert_with(|| spawn_img_worker(ready, store));
                let job = ImgJob {
                    key: key.clone(),
                    src: ImgSource::Bytes(bytes),
                    ink,
                    tw,
                    th,
                    // 正在画的这一页要的图：最高优先级，插队到所有预载任务之前。
                    prio: 0,
                };
                if q.push(job) {
                    self.img_pending.push(key.clone());
                    true
                } else {
                    self.store.unmark_pending(&key);
                    false
                }
            };
            // 后台线程已经死了（发不出任务）：按无图处理，别让这一页永远等不到图。
            if !queued {
                self.store.put(key, None, false);
                return None;
            }
            self.img_missed = true;
            return None;
        }
        // 同步兜底（预载线程）：这张图后台正在解就等它落地，不重复烧一遍解码时间。
        // 只等「已经在解」的：还在排队的任务可能排在别的图后面，等它不如当场解，
        // 之后那条任务取到时会被去重取消，一次解码都不会白做。
        if self.store.is_running(&key) {
            if let Some((v, opaque)) = self.store.wait(&key, Duration::from_millis(2000)) {
                return v.map(|pm| (pm, opaque));
            }
        }
        let (p, opaque) = match decode_pixmap_to(&bytes, ink, tw, th) {
            Some((p, o)) => (Some(p), o),
            None => (None, false),
        };
        let p = p.map(Arc::new);
        // 预算见 img_budget：一本书的插图远超这个量，按插入顺序淘汰最旧的，不做整表清空。
        self.store.put(key, p.clone(), opaque);
        p.map(|pm| (pm, opaque))
    }

    /// 画一张预缩放好的插图：尺寸与画布 1:1 时直接整行拷贝（tiny_skia 的
    /// 逐像素合成在 opt-level=z 下极慢，一张整页插图能吃掉 300ms 以上）。
    fn draw_img(&self, pm: &mut Pixmap, img: &Pixmap, opaque: bool, x: f32, y: f32, tw: u32, th: u32) {
        if img.width() == tw && img.height() == th {
            blit_pixmap(pm, img, opaque, x.round() as i32, y.round() as i32);
        } else {
            let sx = tw as f32 / img.width() as f32;
            let sy = th as f32 / img.height() as f32;
            let (ts, pp) = pixmap_transform(sx, sy, x, y);
            pm.draw_pixmap(0, 0, img.as_ref(), &pp, ts, None);
        }
    }

    pub fn render(&mut self, fr: &Frame, load: &dyn Fn(&str) -> Option<Vec<u8>>) -> Pixmap {
        let trace_on = std::env::var_os("SUMIRE_TRACE").is_some();
        let t_pre0 = std::time::Instant::now();
        let s = if fr.scale > 0.25 { fr.scale } else { 1.0 };
        let pw = ((fr.width as f32) * s).round().max(1.0) as u32;
        let ph = ((fr.height as f32) * s).round().max(1.0) as u32;
        let mut pm = Pixmap::new(pw, ph).unwrap();
        let t_alloc = t_pre0.elapsed();
        let bg_rgba = [fr.theme.bg[0], fr.theme.bg[1], fr.theme.bg[2], 255];
        // 日间主题的底图：小纹理平铺、整页图拉伸，先铺满整张画布再画字。
        // 不透明且尺寸一致的底图会整块覆盖整张画布，此时不必先用主题底色 fill 一遍
        //（tiny-skia 的全幅 fill 在 O2 下实测很慢，白白多花几十 ms）。
        let mut painted = false;
        let mut bg_hit = true;
        let mut bg_op = None;
        let mut t_fill = 0.0f64;
        if let Some(bg) = fr.theme.bg_img {
            let (bgres, hit) = background_pixmap(bg, pw, ph);
            bg_hit = hit;
            if let Some((img, opaque)) = bgres {
                bg_op = Some(opaque);
                if opaque && img.width() == pw && img.height() == ph {
                    // 尺寸一致且完全不透明：整块内存拷贝，比全页双线性重采样快两个数量级。
                    pm.data_mut().copy_from_slice(img.data());
                    painted = true;
                } else {
                    for px in pm.data_mut().chunks_exact_mut(4) {
                        px.copy_from_slice(&bg_rgba);
                    }
                    let pp = PixmapPaint {
                        quality: tiny_skia::FilterQuality::Bilinear,
                        ..PixmapPaint::default()
                    };
                    pm.draw_pixmap(0, 0, img.as_ref().as_ref(), &pp, Transform::identity(), None);
                    painted = true;
                    t_fill = t_pre0.elapsed().as_secs_f64() * 1000.0;
                }
            }
        }
        if !painted {
            let f0 = std::time::Instant::now();
            for px in pm.data_mut().chunks_exact_mut(4) {
                px.copy_from_slice(&bg_rgba);
            }
            t_fill = f0.elapsed().as_secs_f64() * 1000.0;
        }
        if trace_on {
            eprintln!(
                "pre alloc={:.1} fill={:.1} total={:.1} bg_hit={} bg_op={:?} painted={}",
                t_alloc.as_secs_f64() * 1000.0,
                t_fill,
                t_pre0.elapsed().as_secs_f64() * 1000.0,
                bg_hit,
                bg_op,
                painted
            );
        }
        let t_pre = t_pre0.elapsed().as_secs_f64() * 1000.0;
        let scroll = fr.scroll;
        let visible = match fr.page {
            Some(r) => r,
            None => fr
                .layout
                .visible_range(scroll, scroll + fr.height as f32),
        };
        if visible.1 < visible.0 || fr.layout.lines().is_empty() {
            return pm;
        }

        // 当前页可见行对应的显示偏移区间：划线 / 选区 / 装饰都按它裁剪，
        // 否则邻页那一行的划线会跟着坐标落到页底留白带（甚至压进底栏）里，
        // 相关裁剪在 draw_highlights 内按可见行计算。
        self.draw_highlights(&mut pm, fr);


        let t_draw = std::time::Instant::now();
        self.draw_images(&mut pm, fr, visible.0, visible.1, load);
        let t_img = t_draw.elapsed();
        let t_rules = std::time::Instant::now();
        self.draw_rules(&mut pm, fr, visible.0, visible.1);
        let t_r = t_rules.elapsed();
        let t_text0 = std::time::Instant::now();
        self.draw_text(&mut pm, fr, visible.0, visible.1);
        let t_t = t_text0.elapsed();
        let t_base0 = std::time::Instant::now();
        self.draw_base(&mut pm, fr, visible.0, visible.1, load);
        let t_b = t_base0.elapsed();
        let t_rt0 = std::time::Instant::now();
        self.draw_rt(&mut pm, fr, visible.0, visible.1);
        let t_rt = t_rt0.elapsed();
        let t_em0 = std::time::Instant::now();
        self.draw_emph(&mut pm, fr, visible.0, visible.1);
        let t_em = t_em0.elapsed();
        let t_de0 = std::time::Instant::now();
        self.draw_deco(&mut pm, fr, visible.0, visible.1);
        let t_de = t_de0.elapsed();
        let total = t_draw.elapsed();
        if trace_on && total.as_micros() >= 2000 {
            eprintln!(
                "page {}x{} pre={:.1} bg_hit={} lines={}..{} img={:.1} rules={:.1} text={:.1} base={:.1} rt={:.1} emph={:.1} deco={:.1} total={:.1}ms",
                pw,
                ph,
                t_pre,
                bg_hit,
                visible.0,
                visible.1,
                t_img.as_secs_f64() * 1000.0,
                t_r.as_secs_f64() * 1000.0,
                t_t.as_secs_f64() * 1000.0,
                t_b.as_secs_f64() * 1000.0,
                t_rt.as_secs_f64() * 1000.0,
                t_em.as_secs_f64() * 1000.0,
                t_de.as_secs_f64() * 1000.0,
                total.as_secs_f64() * 1000.0
            );
        }
        pm
    }

    /// 在已有底图（不含划线的页面渲染结果）上补画划线与选区高亮。
    /// 切换划线颜色 / 样式时只需走这里，不必重排版重画整页文字。
    pub fn draw_highlights(&self, pm: &mut Pixmap, fr: &Frame) {
        let s = if fr.scale > 0.25 { fr.scale } else { 1.0 };
        let scroll = fr.scroll;
        let visible = match fr.page {
            Some(r) => r,
            None => fr
                .layout
                .visible_range(scroll, scroll + fr.height as f32),
        };
        if visible.1 < visible.0 || fr.layout.lines().is_empty() {
            return;
        }
        let vis_offsets = visible_offsets(fr, visible.0, visible.1);
        if !fr.highlights.is_empty() {
            let mut paint = Paint::default();
            paint.anti_alias = true;
            // 划线粗细：渲染缩放 + 2 个像素，既压得住字脚又不至于太细。
            let t = s.max(1.0) + 1.5;
            for &(a, b, color, style, has_note) in fr.highlights {
                let (ca, cb) = match vis_offsets {
                    Some((lo, hi)) => (a.max(lo), b.min(hi)),
                    None => (a, b),
                };
                if cb <= ca {
                    continue;
                }
                // 落笔前按主题适配亮度：原版只换 HSL 的亮度分量，
                // 夜间压暗、浅底归一，带底图 / 深底保持原色（见 `hl_light_percent`）。
                let color = hl_color_for(&fr.theme, color);
                paint.set_color(Color::from_rgba8(color[0], color[1], color[2], 255));
                let rects = fr.layout.underline_rects_for_range(ca, cb);
                // 有笔记的划线：尾端接一枚圆角标签，里面点三个点（参考阅读器样式）。
                // 只有划线终点就落在本页时才画标记，免得标记跑到邻页页底。
                // 先算出标记位置：波浪 / 点线不许画进标记底下，否则标记边缘的抗锯齿
                // 会把线从缝里透出来一点，看着像线「穿出」了标记。
                let badge = if has_note && vis_offsets.map_or(true, |(_, hi)| b <= hi) {
                    note_badge_rect(fr.layout, ca, cb)
                } else {
                    None
                };
                let last = rects.len().saturating_sub(1);
                for (i, &(x, y, w, h)) in rects.iter().enumerate() {
                    // 矩形下缘就是划线的中心线（下移量已在排版里算进矩形高度）。
                    let uy = (y - fr.scroll + h) * s;
                    let x0 = x * s;
                    let mut x1 = (x + w) * s;
                    // 最后一段到标记左缘为止：标记本身就是划线的收尾，线画到标记里
                    // 只是被盖住，露出的边角反而像线没画齐。
                    if i == last {
                        if let Some((bx, _, _, _)) = badge {
                            x1 = x1.min((bx * s).max(x0));
                        }
                    }
                    match style {
                        1 => {
                            // 波浪笔宽比直线细一点、半波拉长：起伏平缓，不糊成一条带。
                            let amp = (t * UNDERLINE_WAVE_AMP).max(0.8);
                            let step = (t * UNDERLINE_WAVE_STEP).max(4.0);
                            if let Some(path) = wave_path(x0, x1, uy, amp, step) {
                                pm.stroke_path(
                                    &path,
                                    &paint,
                                    &Stroke {
                                        width: (t * UNDERLINE_WAVE_W).max(1.0),
                                        ..Default::default()
                                    },
                                    Transform::identity(),
                                    None,
                                );
                            }
                        }
                        2 => {
                            // 点径 = 划线粗细的一半半径（直径与线同粗），点距按粗细比例给。
                            let r = (t * UNDERLINE_DOT_R).max(0.8);
                            let step = (t * UNDERLINE_DOT_STEP).max(r * 1.7);
                            let mut cx = x0 + r;
                            while cx + r <= x1 {
                                if let Some(c) = PathBuilder::from_circle(cx, uy, r) {
                                    pm.fill_path(
                                        &c,
                                        &paint,
                                        FillRule::Winding,
                                        Transform::identity(),
                                        None,
                                    );
                                }
                                cx += step;
                            }
                        }
                        _ => {
                            // 直线以 `uy` 为轴上下各半，波浪 / 点线的中线也落在这里。
                            if let Some(r) = tiny_skia::Rect::from_xywh(
                                x0,
                                uy - t * 0.5,
                                x1 - x0,
                                t,
                            ) {
                                pm.fill_rect(r, &paint, Transform::identity(), None);
                            }
                        }
                    }
                }
                // 有笔记的划线：尾端接一枚圆角标签，里面点三个点（参考阅读器样式）。
                if let Some((x, y, w, h)) = badge {
                    let bx = x * s;
                    let by = (y - fr.scroll) * s;
                    let bw = w * s;
                    let bh = h * s;
                    // 圆角标签以划线中心线为轴上下居中：线从标记正中间穿过去。
                    if let Some(path) = rounded_rect_path(bx, by, bw, bh, NOTE_BADGE_RADIUS * s) {
                        pm.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
                    }
                    // 三个点：原版 `mark_point.png` 是固定的 #f6f6f6 白点，
                    // 只有用户自己挑的极浅色才换成深灰，免得白点糊成一片。
                    let luma = luma(color);
                    let mut dot = Paint {
                        anti_alias: true,
                        ..Paint::default()
                    };
                    dot.set_color(if luma > 0.72 {
                        Color::from_rgba8(40, 40, 40, 255)
                    } else {
                        Color::from_rgba8(0xFF, 0xFF, 0xFF, 255)
                    });
                    let dr = (bh * NOTE_BADGE_DOT_R).max(0.7);
                    // 点距放大后，极短划线的小胶囊可能装不下三点：按胶囊实际宽度
                    // 收一下步长，保证最外侧的点仍留在胶囊里（圆角内还留一点余量）。
                    let room = (bw * 0.5 - dr - 1.0).max(0.0);
                    let step = (bh * NOTE_BADGE_DOT_STEP).max(dr * 1.7).min(room);
                    let cy = by + bh * 0.5;
                    let cx = bx + bw * 0.5;
                    for k in -1i32..=1 {
                        let px = cx + step * k as f32;
                        if let Some(c) = PathBuilder::from_circle(px, cy, dr) {
                            pm.fill_path(
                                &c,
                                &dot,
                                FillRule::Winding,
                                Transform::identity(),
                                None,
                            );
                        }
                    }
                }
            }
        }

        if let Some((a, b)) = fr.selection {
            if b > a {
                let (ca, cb) = match vis_offsets {
                    Some((lo, hi)) => (a.max(lo), b.min(hi)),
                    None => (a, b),
                };
                let rects = fr.layout.rects_for_range(ca, cb);
                let mut paint = Paint::default();
                paint.set_color(Color::from_rgba8(
                    fr.theme.sel[0],
                    fr.theme.sel[1],
                    fr.theme.sel[2],
                    fr.theme.sel[3],
                ));
                for (x, y, w, h) in rects {
                    if let Some(r) =
                        tiny_skia::Rect::from_xywh(x * s, (y - scroll) * s, w * s, h * s)
                    {
                        pm.fill_rect(r, &paint, Transform::identity(), None);
                    }
                }
            }
        }
    }

    fn draw_text(&mut self, pm: &mut Pixmap, fr: &Frame, a: usize, b: usize) {
        let s = scale_of(fr);
        let bg = bg_u32(fr.theme.bg);
        let ink = Ink::new(fr.theme.fg, fr.theme.bg);
        // 弹注锚点文字按 参考阅读器样式上蓝色。
        let has_blue = !fr.view.noterefs.is_empty() || !fr.view.links.is_empty();
        let note_ink = has_blue.then(|| Ink::new(NOTE_BLUE, fr.theme.bg));
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            for cell in &line.cells {
                if cell.kind != CellKind::Text {
                    continue;
                }
                let px = self.px_of(&cell.style);
                let bold = matches!(
                    cell.style.as_str(),
                    "bold" | "bold_italic" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                );
                let italic = matches!(cell.style.as_str(), "italic" | "bold_italic");
                let y = snap((line.baseline - fr.scroll) * s) as i32;
                let mut x = cell.x;
                // 字形直接贴覆盖率位图（见 `glyph::GlyphMask`）：颜色在贴图时乘上去，
                // 正文色与弹注蓝共用同一份位图，不必按颜色拆成两条路径各填一遍。
                for (i, ch) in cell.text.chars().enumerate() {
                    let off = cell.start + i;
                    let is_note = fr
                        .view
                        .noterefs
                        .iter()
                        .any(|&(na, nb, _)| off >= na && off < nb)
                        || fr.view.links.iter().any(|&(na, nb, _)| off >= na && off < nb);
                    if !is_zero_w(ch) {
                        let (pen, sub) = subpixel(x * s);
                        if let Some(m) = self.fonts.mask_at(px * s, ch, bold, italic, sub) {
                            let ink = match (&note_ink, is_note) {
                                (Some(ni), true) => ni,
                                _ => &ink,
                            };
                            blit_mask(pm, &m, pen, y, ink, bg);
                        }
                    }
                    x += self.fonts.advance_at(px, ch) + cell.stretch;
                }
            }
        }
    }

    /// 注音底字（rb 正文）：盒子占位后底字不在文本流里，必须由绘制端居中画出。
    /// 底字里若含 gaiji 图片，图片与文字一起居中排在注音下方。
    fn draw_base(
        &mut self,
        pm: &mut Pixmap,
        fr: &Frame,
        a: usize,
        b: usize,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) {
        let s = scale_of(fr);
        let bg = bg_u32(fr.theme.bg);
        let ink = Ink::new(fr.theme.fg, fr.theme.bg);
        let ink_bg = Some((fr.theme.fg, fr.theme.bg));
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            for cell in &line.cells {
                let b = match &cell.r#box {
                    Some(b) if b.kind == BoxKind::Ruby => b,
                    _ => continue,
                };
                if b.base_text.is_empty() && b.base_imgs.is_empty() {
                    continue;
                }
                let px = self.px_of(&cell.style);
                let bold = matches!(
                    cell.style.as_str(),
                    "bold" | "bold_italic" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                );
                let italic = matches!(cell.style.as_str(), "italic" | "bold_italic");
                let text_w: f32 = b
                    .base_text
                    .chars()
                    .map(|c| self.fonts.advance_at(px, c))
                    .sum();
                let img_w: f32 = b.base_imgs.iter().map(|(_, w, _)| *w).sum();
                let base_w = if b.base_width > 0.0 {
                    b.base_width
                } else {
                    text_w + img_w
                };
                let mut x = cell.x + ((cell.width - base_w) * 0.5).max(0.0);
                let baseline = snap((line.baseline - fr.scroll) * s);
                for (src, w, h) in &b.base_imgs {
                    let tw = ((*w * s).round() as u32).max(1);
                    let th = ((*h * s).round() as u32).max(1);
                    if let Some((img, opaque)) = self.image(src, load, ink_bg, tw, th) {
                        self.draw_img(pm, &img, opaque, x * s, baseline - *h * s, tw, th);
                    }
                    x += *w;
                }
                // 底字同样是贴覆盖率位图（与正文共用缓存），不再逐字填路径。
                for ch in b.base_text.chars() {
                    if !is_zero_w(ch) {
                        let (pen, sub) = subpixel(x * s);
                        if let Some(m) = self.fonts.mask_at(px * s, ch, bold, italic, sub) {
                            blit_mask(pm, &m, pen, baseline as i32, &ink, bg);
                        }
                    }
                    x += self.fonts.advance_at(px, ch);
                }
            }
        }
    }

    fn draw_rt(&mut self, pm: &mut Pixmap, fr: &Frame, a: usize, b: usize) {
        let s = scale_of(fr);
        let bg = bg_u32(fr.theme.bg);
        let ink = Ink::new(fr.theme.rt_fg, fr.theme.bg);
        let rt_px = self.px_of("rt");
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            for cell in &line.cells {
                let b = match &cell.r#box {
                    Some(b) if b.kind == BoxKind::Ruby => b,
                    _ => continue,
                };
                let rt = &b.rt_text;
                if rt.is_empty() {
                    continue;
                }
                let rt_w = if b.rt_width > 0.0 {
                    b.rt_width
                } else {
                    rt.chars().map(|c| self.fonts.advance_at(rt_px, c)).sum()
                };
                let mut x = cell.x + ((cell.width - rt_w) * 0.5).max(0.0);
                let baseline = snap((cell.rt_baseline - fr.scroll) * s) as i32;
                // 注音行同样贴覆盖率位图，理由同上。
                for ch in rt.chars() {
                    if !is_zero_w(ch) {
                        let (pen, sub) = subpixel(x * s);
                        if let Some(m) = self.fonts.mask_at(rt_px * s, ch, false, false, sub) {
                            blit_mask(pm, &m, pen, baseline, &ink, bg);
                        }
                    }
                    x += self.fonts.advance_at(rt_px, ch);
                }
            }
        }
    }

    fn draw_emph(&mut self, pm: &mut Pixmap, fr: &Frame, a: usize, b: usize) {
        if fr.view.emph.is_empty() {
            return;
        }
        let s = scale_of(fr);
        let mut paint = Paint::default();
        paint.anti_alias = true;
        paint.set_color(Color::from_rgba8(
            fr.theme.emph[0],
            fr.theme.emph[1],
            fr.theme.emph[2],
            255,
        ));
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            if line.emph_y < 0.0 {
                continue;
            }
            for cell in &line.cells {
                if cell.kind != CellKind::Text {
                    continue;
                }
                let px = self.px_of(&cell.style);
                let mut x = cell.x;
                for (i, ch) in cell.text.chars().enumerate() {
                    let off = cell.start + i;
                    let hit = fr
                        .view
                        .emph
                        .iter()
                        .any(|&(s, e)| off >= s && off < e);
                    if hit {
                        let w = self.fonts.advance_at(px, ch);
                        if let Some(p) = tiny_skia::PathBuilder::from_circle(
                            (x + w * 0.5) * s,
                            snap((line.emph_y - fr.scroll) * s),
                            line.emph_r * s,
                        ) {
                            pm.fill_path(&p, &paint, FillRule::Winding, Transform::identity(), None);
                        }
                    }
                    x += self.fonts.advance_at(px, ch) + cell.stretch;
                }
            }
        }
    }

    fn draw_deco(&mut self, pm: &mut Pixmap, fr: &Frame, a: usize, b: usize) {
        if fr.view.deco.is_empty() {
            return;
        }
        let s = scale_of(fr);
        let vis_offsets = visible_offsets(fr, a, b);
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(
            fr.theme.fg[0],
            fr.theme.fg[1],
            fr.theme.fg[2],
            255,
        ));
        for (start, end, kind) in &fr.view.deco {
            // 弹注锚点的下划线跟文字同色（参考阅读器蓝色），其余装饰用正文色。
            let is_note = fr
                .view
                .noterefs
                .iter()
                .any(|&(na, nb, _)| *start < nb && *end > na)
                || fr
                    .view
                    .links
                    .iter()
                    .any(|&(na, nb, _)| *start < nb && *end > na);
            if is_note {
                paint.set_color(Color::from_rgba8(NOTE_BLUE[0], NOTE_BLUE[1], NOTE_BLUE[2], 255));
            } else {
                paint.set_color(Color::from_rgba8(
                    fr.theme.fg[0],
                    fr.theme.fg[1],
                    fr.theme.fg[2],
                    255,
                ));
            }
            let rects = match vis_offsets {
                Some((lo, hi)) => {
                    let ca = (*start).max(lo);
                    let cb = (*end).min(hi);
                    if cb <= ca {
                        continue;
                    }
                    fr.layout.rects_for_range(ca, cb)
                }
                None => fr.layout.rects_for_range(*start, *end),
            };
            for (x, y, w, h) in rects {
                let t = ((h / 16.0).max(1.0)) * s;
                let yy = if kind == "strike" {
                    y + h * 0.5
                } else {
                    y + h - t / s - 1.0
                };
                if let Some(r) =
                    tiny_skia::Rect::from_xywh(x * s, (yy - fr.scroll) * s, w * s, t)
                {
                    pm.fill_rect(r, &paint, Transform::identity(), None);
                }
            }
        }
    }

    fn draw_rules(&mut self, pm: &mut Pixmap, fr: &Frame, a: usize, b: usize) {
        let s = scale_of(fr);
        let mut paint = Paint::default();
        paint.set_color(Color::from_rgba8(
            fr.theme.rule[0],
            fr.theme.rule[1],
            fr.theme.rule[2],
            255,
        ));
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            for cell in &line.cells {
                let b = match &cell.r#box {
                    Some(b) if b.kind == BoxKind::Hr => b,
                    _ => continue,
                };
                let cy = ((cell.top + cell.bottom) * 0.5 - fr.scroll) * s;
                if let Some(r) =
                    tiny_skia::Rect::from_xywh(cell.x * s, cy, cell.width * s, s.max(1.0))
                {
                    pm.fill_rect(r, &paint, Transform::identity(), None);
                }
                let _ = b;
            }
        }
    }

    fn draw_images(
        &mut self,
        pm: &mut Pixmap,
        fr: &Frame,
        a: usize,
        b: usize,
        load: &dyn Fn(&str) -> Option<Vec<u8>>,
    ) {
        let s = scale_of(fr);
        for li in a..=b.min(fr.layout.lines().len().saturating_sub(1)) {
            let line = &fr.layout.lines()[li];
            for cell in &line.cells {
                let b = match &cell.r#box {
                    Some(b) if b.kind == BoxKind::Image => b,
                    _ => continue,
                };
                let src = b.src.clone();
                let ink = Some((fr.theme.fg, fr.theme.bg));
                let w = cell.width.max(1.0);
                let h = (cell.bottom - cell.top).max(1.0);
                let tw = ((w * s).round() as u32).max(1);
                let th = ((h * s).round() as u32).max(1);
                let img = match self.image(&src, load, ink, tw, th) {
                    Some(i) => i,
                    None => continue,
                };
                self.draw_img(
                    pm,
                    &img.0,
                    img.1,
                    cell.x * s,
                    (cell.top - fr.scroll) * s,
                    tw,
                    th,
                );
            }
        }
    }
}

impl Drop for Renderer {
    fn drop(&mut self) {
        // 换书 / 换主题会重建 `Renderer`：旧的后台解码线程必须退出，
        // 否则它们会一直挂在条件变量上等一个永远不来的任务。
        // 队列里没开始解码的任务要撤掉共享缓存里的「正在解」认领，
        // 否则这些键会永远显示为在解，之后谁也排不进队、也等不到结果。
        if let Some(q) = self.img_q.take() {
            for job in q.close() {
                self.store.unmark_pending(&job.key);
            }
        }
    }
}

/// 起后台解码线程：多条线程共享一条**优先级队列**，做完把结果塞回 UI 线程。
/// 彩页章节连续几页都是大图，单线程排队解码会让翻页一页一停地等图；
/// 而先进先出又会让「先入队的远页」压住「马上要显示的近页」，
/// 所以取任务时按优先级挑，而不是按入队顺序。
fn spawn_img_worker(ready: Arc<Mutex<Vec<ImgOut>>>, store: Arc<ImgStore>) -> Arc<ImgQueue> {
    let q = Arc::new(ImgQueue::new(ready));
    let n = (std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(4)
        / 2)
        .clamp(1, 3);
    for _ in 0..n {
        let q = q.clone();
        let store = store.clone();
        std::thread::spawn(move || {
            // 每条线程自己开一个归档句柄：预热任务的字节在这里读，
            // 不与 UI 线程抢 `Book` 里那个句柄，大图解压也不占 UI 帧。
            let mut arch: Option<(PathBuf, Archive)> = None;
            loop {
                // 取任务时短暂持锁，解码期间不占锁，几条线程才能真正并行。
                let job = match q.pop() {
                    Some(j) => j,
                    None => break,
                };
                // 共享缓存里已经有这一张（预载工作线程先解好了）：不再重复解码，
                // 只把等待标记摘掉——解码是整页插图里最贵的一步，一次都不能白做。
                if store.contains(&job.key) {
                    match q.ready.lock() {
                        Ok(mut r) => r.push(ImgOut::Cancel(job.key)),
                        Err(e) => e.into_inner().push(ImgOut::Cancel(job.key)),
                    }
                    continue;
                }
                // 登记「正在解」：预载线程要同一张图时会等这里出结果，而不是自己再解一遍。
                store.mark_running(&job.key);
                let bytes = match job.src {
                    ImgSource::Bytes(b) => Some(b),
                    ImgSource::Zip { path, names } => {
                        if arch.as_ref().map(|(p, _)| p != &path).unwrap_or(true) {
                            arch = Archive::open(&path).ok().map(|a| (path, a));
                        }
                        arch.as_ref().and_then(|(_, a)| {
                            a.read(&names.0).or_else(|| a.read(&names.1))
                        })
                    }
                };
                let p = bytes.and_then(|b| decode_pixmap_to(&b, job.ink, job.tw, job.th));
                // 直接写进共享缓存：UI 与预载线程谁在等这张图都立刻被叫醒，
                // 不用再等 UI 线程下一次 `poll_images` 才拿到结果。
                match p {
                    Some((pm, o)) => store.put(job.key.clone(), Some(Arc::new(pm)), o),
                    None => store.put(job.key.clone(), None, false),
                }
                match q.ready.lock() {
                    Ok(mut r) => r.push(ImgOut::Done(job.key)),
                    Err(e) => e.into_inner().push(ImgOut::Done(job.key)),
                }
            }
        });
    }
    q
}

/// 解码图片为 tiny-skia 需要的预乘 RGBA Pixmap。
///
/// `ink = (字色, 底色)` 时（深色主题）对小于 300x300 的透明底小图（gaiji 字形 / 脚注图标）
/// 按参考实现「墨迹化」：白底合成色反推透明度，再用主题色重绘，避免深色字形看不见、白底留白框。
pub fn decode_pixmap(bytes: &[u8], ink: Option<([u8; 3], [u8; 3])>) -> Option<Pixmap> {
    decode_pixmap_op(bytes, ink).map(|(p, _)| p)
}

/// 同 `decode_pixmap`，额外报告是否全不透明。
/// 不透明图不需要逐像素预乘 alpha（180 万像素的整页插图那一步要几十毫秒）。
pub fn decode_pixmap_op(
    bytes: &[u8],
    ink: Option<([u8; 3], [u8; 3])>,
) -> Option<(Pixmap, bool)> {
    let (data, w, h) = decode_rgba(bytes)?;
    pixmap_from_rgba(data, w, h, ink)
}

/// 解码成显示规格的 `Pixmap`：WebP 直接按目标尺寸解码，省掉整页重采样。
///
/// libwebp 的缩放器在 YUV→RGB 那一步就完成缩放（C + SIMD），缩小和放大都支持；
/// Rust 侧的 Lanczos3 每输出像素要 7 抽头 × 4 通道，2.2M 像素的整页插图放大要
/// 110ms 以上，而放大到 2 倍以内画质差别看不出来。放大超过 2 倍才退回 Lanczos。
pub fn decode_pixmap_to(
    bytes: &[u8],
    ink: Option<([u8; 3], [u8; 3])>,
    tw: u32,
    th: u32,
) -> Option<(Pixmap, bool)> {
    let (tw, th) = (tw.max(1), th.max(1));
    if let Some((sw, sh)) = webp_size(bytes) {
        // 墨迹化只对小图（<300px）生效，缩放解码只对大图划算，两者不重叠。
        let small = sw < 300 && sh < 300;
        let big = sw as u64 * sh as u64 > 200_000 || tw as u64 * th as u64 > 200_000;
        let near = tw <= sw.saturating_mul(2) && th <= sh.saturating_mul(2);
        if !small && big && near {
            if let Some((data, w, h)) = webp_rgba(bytes, Some((tw, th))) {
                // 缩放器没按目标出图（不支持该比例）时，别把错尺寸的图当成品返回。
                if w == tw && h == th {
                    return pixmap_from_rgba(data, w, h, None);
                }
            }
        }
    }
    let (p, o) = decode_pixmap_op(bytes, ink)?;
    Some((resize_pixmap(&p, tw, th)?, o))
}

/// 未预乘 RGBA 转 tiny-skia 的预乘 Pixmap，顺带墨迹化并报告是否全不透明。
fn pixmap_from_rgba(
    mut data: Vec<u8>,
    w: u32,
    h: u32,
    ink: Option<([u8; 3], [u8; 3])>,
) -> Option<(Pixmap, bool)> {
    if let Some((fg, bg)) = ink {
        inkify(&mut data, w, h, fg, bg);
    }
    let opaque = data.chunks_exact(4).all(|px| px[3] == 255);
    if !opaque {
        for px in data.chunks_exact_mut(4) {
            let a = px[3] as f32 / 255.0;
            px[0] = (px[0] as f32 * a) as u8;
            px[1] = (px[1] as f32 * a) as u8;
            px[2] = (px[2] as f32 * a) as u8;
        }
    }
    let p = Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?)?;
    Some((p, opaque))
}

/// 透明底小图（gaiji 字形 / 脚注图标）按主题色重绘：白底合成色反推透明度，
/// 单色图直接用主题字色，彩色图按底色偏移还原，避免字形与背景同色看不见。
fn inkify(data: &mut [u8], w: u32, h: u32, fg: [u8; 3], bg: [u8; 3]) {
    let small = w < 300 && h < 300;
    let has_alpha = small && data.chunks_exact(4).any(|p| p[3] < 255);
    if !has_alpha {
        return;
    }
    let mut rgb = vec![0u8; data.len() / 4 * 3];
    for (i, px) in data.chunks_exact(4).enumerate() {
        let a = px[3] as f32 / 255.0;
        for c in 0..3 {
            let v = px[c] as f32 * a + 255.0 * (1.0 - a);
            rgb[i * 3 + c] = v as u8;
        }
    }
    let mut sat = 0usize;
    let mut samples = 0usize;
    for px in rgb.chunks_exact(3).step_by(8) {
        samples += 1;
        let v = px[0].max(px[1]).max(px[2]) - px[0].min(px[1]).min(px[2]);
        if v > 32 {
            sat += 1;
        }
    }
    let colorful = sat * 50 > samples;
    for (i, px) in data.chunks_exact_mut(4).enumerate() {
        let c = [rgb[i * 3], rgb[i * 3 + 1], rgb[i * 3 + 2]];
        let a = 255 - c[0].min(c[1]).min(c[2]);
        let t = a as f32 / 255.0;
        for k in 0..3 {
            let v = if colorful {
                c[k] as f32 + (255.0 - bg[k] as f32) * t + bg[k] as f32 - 255.0
            } else {
                bg[k] as f32 + (fg[k] as f32 - bg[k] as f32) * t
            };
            px[k] = v.clamp(0.0, 255.0) as u8;
        }
        px[3] = 255;
    }
}

/// 按显示像素尺寸重采样图片（预乘 RGBA 空间）。
///
/// 参考实现是先把图解码/缩放成显示规格再 1:1 绘制；这里同样预缩放，
/// 避免绘制时用双线性拉伸（gaiji 之类小图放大会明显发糊）。
/// 预乘 RGBA 的快速双线性重采样（16.16 定点权重）。用于图片放大缩放的显示纹理：
/// 不追求 Lanczos 静态画质，优先每帧几毫秒内完成；输入输出均为预乘 RGBA8888。
pub fn fast_resize_rgba(src: &[u8], w: usize, h: usize, tw: usize, th: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || tw == 0 || th == 0 || src.len() < w * h * 4 {
        return None;
    }
    if w == tw && h == th {
        return Some(src[..w * h * 4].to_vec());
    }
    let (mut data, mut w, mut h) = (src.to_vec(), w, h);
    // 缩小比超过 2 倍时先做整数倍 2x2 面积平均，再双线性，避免闪烁/混叠。
    let kx = w / tw;
    let ky = h / th;
    if kx >= 2 || ky >= 2 {
        let fx = kx.max(1);
        let fy = ky.max(1);
        if let Some((d, nw, nh)) = box_reduce(&data, w, h, fx, fy) {
            data = d;
            w = nw;
            h = nh;
        }
    }
    if w == tw && h == th {
        return Some(data[..w * h * 4].to_vec());
    }
    let mut out = vec![0u8; tw * th * 4];
    let sstride = w * 4;
    let dstride = tw * 4;
    // x 采样表：16.16 定点源坐标 + 双线性权重
    let mut xtab: Vec<(usize, usize, u32, u32)> = Vec::with_capacity(tw);
    for tx in 0..tw {
        let u = (((tx as f32 + 0.5) / tw as f32) * w as f32 - 0.5).clamp(0.0, (w - 1) as f32);
        let fx = (u * 65536.0).round() as u32;
        let sx0 = (fx >> 16) as usize;
        let sx1 = (sx0 + 1).min(w - 1);
        let wx = fx & 0xffff;
        xtab.push((sx0, sx1, wx, 65536 - wx));
    }
    for ty in 0..th {
        let v = (((ty as f32 + 0.5) / th as f32) * h as f32 - 0.5).clamp(0.0, (h - 1) as f32);
        let fy = (v * 65536.0).round() as u32;
        let sy0 = (fy >> 16) as usize;
        let sy1 = (sy0 + 1).min(h - 1);
        let wy = fy & 0xffff;
        let wy0 = 65536 - wy;
        let r0 = sy0 * sstride;
        let r1 = sy1 * sstride;
        let drow = ty * dstride;
        for (tx, &(sx0, sx1, wx, wx0)) in xtab.iter().enumerate() {
            let w00 = (wx0 as u64) * (wy0 as u64);
            let w01 = (wx as u64) * (wy0 as u64);
            let w10 = (wx0 as u64) * (wy as u64);
            let w11 = (wx as u64) * (wy as u64);
            let i00 = r0 + sx0 * 4;
            let i01 = r0 + sx1 * 4;
            let i10 = r1 + sx0 * 4;
            let i11 = r1 + sx1 * 4;
            let o = drow + tx * 4;
            for ch in 0..4 {
                let acc = data[i00 + ch] as u64 * w00
                    + data[i01 + ch] as u64 * w01
                    + data[i10 + ch] as u64 * w10
                    + data[i11 + ch] as u64 * w11;
                out[o + ch] = ((acc + (1u64 << 31)) >> 32) as u8;
            }
        }
    }
    Some(out)
}

/// 预乘 RGBA 的 2x2 面积平均降采样（构建缩放查看的 mip 链）。
pub fn mip_half(src: &[u8], w: usize, h: usize) -> Option<(Vec<u8>, u32, u32)> {
    if w < 4 || h < 4 || src.len() < w * h * 4 {
        return None;
    }
    let (d, nw, nh) = box_reduce(src, w, h, 2, 2)?;
    Some((d, nw as u32, nh as u32))
}

pub fn resize_pixmap(p: &Pixmap, tw: u32, th: u32) -> Option<Pixmap> {
    let (w, h) = (p.width(), p.height());
    if w == tw && h == th {
        return Some(p.clone());
    }
    let (w, h, tw, th) = (w as usize, h as usize, tw as usize, th as usize);
    if w == 0 || h == 0 || tw == 0 || th == 0 {
        return None;
    }
    let mut src: Vec<u8> = p.data().to_vec();
    let (mut w, mut h) = (w, h);
    // 超大幅缩小时先把源图按整数倍做一次面积平均，把缩小比压到 2 倍以内，
    // 后面的 Lanczos 核就不必拉到很宽，既快又不会因为核过宽而发灰。
    let fx = (w / tw).max(1);
    let fy = (h / th).max(1);
    if fx > 2 || fy > 2 {
        let (nfx, nfy) = (if fx > 2 { fx / 2 } else { 1 }, if fy > 2 { fy / 2 } else { 1 });
        if let Some((d, nw, nh)) = box_reduce(&src, w, h, nfx, nfy) {
            src = d;
            w = nw;
            h = nh;
        }
    }
    let out = lanczos_resample(&src, w, h, tw, th)?;
    Pixmap::from_vec(out, tiny_skia::IntSize::from_wh(tw as u32, th as u32)?)
}

/// 整数倍面积平均（预缩用）。缩小比过大时先走这一步，保证后续核宽可控。
fn box_reduce(src: &[u8], w: usize, h: usize, fx: usize, fy: usize) -> Option<(Vec<u8>, usize, usize)> {
    if fx <= 1 && fy <= 1 {
        return None;
    }
    let (fx, fy) = (fx.max(1), fy.max(1));
    let nw = w / fx;
    let nh = h / fy;
    if nw == 0 || nh == 0 {
        return None;
    }
    let mut out = vec![0u8; nw * nh * 4];
    let n = (fx * fy) as u32;
    for y in 0..nh {
        let drow = y * nw * 4;
        for x in 0..nw {
            let (mut r, mut g, mut b, mut a) = (0u32, 0u32, 0u32, 0u32);
            for sy in 0..fy {
                let srow = (y * fy + sy) * w * 4;
                for sx in 0..fx {
                    let si = srow + (x * fx + sx) * 4;
                    r += src[si] as u32;
                    g += src[si + 1] as u32;
                    b += src[si + 2] as u32;
                    a += src[si + 3] as u32;
                }
            }
            let d = drow + x * 4;
            out[d] = (r / n) as u8;
            out[d + 1] = (g / n) as u8;
            out[d + 2] = (b / n) as u8;
            out[d + 3] = (a / n) as u8;
        }
    }
    Some((out, nw, nh))
}

fn lanczos3(x: f32) -> f32 {
    let x = x.abs();
    if x < 1e-6 {
        return 1.0;
    }
    if x >= 3.0 {
        return 0.0;
    }
    let px = std::f32::consts::PI * x;
    (3.0 * px.sin() * (px / 3.0).sin()) / (px * px)
}

/// 一维多相权重：缩小比大于 1 时把核宽按比例放大（等价于带抗锯齿的缩小）。
fn axis_taps(src: usize, dst: usize) -> Vec<(usize, Vec<f32>)> {
    let scale = src as f32 / dst as f32;
    let stretch = scale.max(1.0);
    let sup = 3.0 * stretch;
    (0..dst)
        .map(|i| {
            let c = (i as f32 + 0.5) * scale - 0.5;
            let lo = ((c - sup).floor().max(0.0)) as usize;
            let hi = (((c + sup).ceil() as i64).max(0) as usize).min(src - 1);
            let mut ws = Vec::with_capacity(hi - lo + 1);
            let mut sum = 0.0f32;
            for j in lo..=hi {
                let v = lanczos3((j as f32 - c) / stretch);
                ws.push(v);
                sum += v;
            }
            if sum.abs() < 1e-6 {
                ws.clear();
                ws.push(1.0);
                return (lo, ws);
            }
            for v in ws.iter_mut() {
                *v /= sum;
            }
            (lo, ws)
        })
        .collect()
}

/// 预乘 RGBA 的分离式 Lanczos3 重采样（先横后纵，比直接二维卷积快得多）。
///
/// 两个方向的每一行彼此独立，按行切块丢给几条线程：整页插图放大到 HiDPI 规格时
/// 单线程要 400ms 以上，是预载慢帧里最大的一块。
fn lanczos_resample(src: &[u8], w: usize, h: usize, tw: usize, th: usize) -> Option<Vec<u8>> {
    let xt = axis_taps(w, tw);
    let yt = axis_taps(h, th);
    let par = par_rows(tw * th);
    let mut mid = vec![0f32; tw * h * 4];
    let xrows = h.div_ceil(par);
    if par <= 1 {
        for (y, out_row) in mid.chunks_mut(tw * 4).enumerate() {
            x_pass_row(src, w, tw, &xt, y, out_row);
        }
    } else {
        std::thread::scope(|s| {
            for (i, chunk) in mid.chunks_mut(xrows * tw * 4).enumerate() {
                let xt = &xt;
                s.spawn(move || {
                    let y0 = i * xrows;
                    for (k, out_row) in chunk.chunks_mut(tw * 4).enumerate() {
                        x_pass_row(src, w, tw, xt, y0 + k, out_row);
                    }
                });
            }
        });
    }
    let mut out = vec![0u8; tw * th * 4];
    let yrows = th.div_ceil(par);
    if par <= 1 {
        for (y, out_row) in out.chunks_mut(tw * 4).enumerate() {
            y_pass_row(&mid, tw, &yt, y, out_row);
        }
    } else {
        std::thread::scope(|s| {
            for (i, chunk) in out.chunks_mut(yrows * tw * 4).enumerate() {
                let yt = &yt;
                let mid = &mid;
                s.spawn(move || {
                    let y0 = i * yrows;
                    for (k, out_row) in chunk.chunks_mut(tw * 4).enumerate() {
                        y_pass_row(mid, tw, yt, y0 + k, out_row);
                    }
                });
            }
        });
    }
    Some(out)
}

/// 横向一遍：一条源行 `y` 重采样成目标行（写入 `mid` 的一行）。
fn x_pass_row(
    src: &[u8],
    w: usize,
    tw: usize,
    xt: &[(usize, Vec<f32>)],
    y: usize,
    out_row: &mut [f32],
) {
    let row = y * w * 4;
    for x in 0..tw {
        let (lo, ws) = &xt[x];
        let mut acc = [0f32; 4];
        let mut si = row + lo * 4;
        for &wt in ws {
            acc[0] += src[si] as f32 * wt;
            acc[1] += src[si + 1] as f32 * wt;
            acc[2] += src[si + 2] as f32 * wt;
            acc[3] += src[si + 3] as f32 * wt;
            si += 4;
        }
        out_row[x * 4..x * 4 + 4].copy_from_slice(&acc);
    }
}

/// 纵向一遍：由中间结果的一条目标行 `y` 重采样成最终像素行。
fn y_pass_row(mid: &[f32], tw: usize, yt: &[(usize, Vec<f32>)], y: usize, out_row: &mut [u8]) {
    let (lo, ws) = &yt[y];
    for x in 0..tw {
        let mut acc = [0f32; 4];
        let mut si = (lo * tw + x) * 4;
        for &wt in ws {
            acc[0] += mid[si] * wt;
            acc[1] += mid[si + 1] * wt;
            acc[2] += mid[si + 2] * wt;
            acc[3] += mid[si + 3] * wt;
            si += tw * 4;
        }
        let d = x * 4;
        for c in 0..3 {
            out_row[d + c] = acc[c].clamp(0.0, 255.0) as u8;
        }
        let a = acc[3].clamp(0.0, 255.0) as u8;
        // 预乘空间里颜色不能超过 alpha，否则透明边缘会泛白。
        for c in 0..3 {
            if out_row[d + c] > a {
                out_row[d + c] = a;
            }
        }
        out_row[d + 3] = a;
    }
}

/// 重采样按行切块的线程数：核数的一半（另一半留给 UI 线程与插图解码线程），
/// 大图才值得开线程，小图开了反而被调度开销拖慢。
fn par_rows(pixels: usize) -> usize {
    if pixels < 200_000 {
        return 1;
    }
    let n = std::thread::available_parallelism()
        .map(|v| v.get())
        .unwrap_or(4);
    (n / 2).clamp(1, 4)
}

/// 解码为未预乘 RGBA（egui 纹理用）。
pub fn decode_rgba(bytes: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if let Some(v) = webp_rgba(bytes, None) {
        return Some(v);
    }
    let img = image::load_from_memory(bytes).ok()?;
    // `into_rgba8` 而不是 `to_rgba8`：整页插图有 700 万像素，
    // 后者要先克隆一份再转换，白扔一次几十 MB 的拷贝。
    let rgba = img.into_rgba8();
    let (w, h) = rgba.dimensions();
    Some((rgba.into_raw(), w, h))
}

/// 按目标尺寸解码 WebP（libwebp 在 YUV→RGB 那一步顺带缩放）。
/// 导入封面缩略图时用：源图直接解到接近成品的尺寸，省掉整图解码再重采样。
pub fn webp_decode_scaled(bytes: &[u8], w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    webp_rgba(bytes, Some((w, h)))
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 16 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// WebP 走 libwebp（C 实现，SSE2/AVX2 加速），不用 `image` 的纯 Rust VP8 解码器。
///
/// 这是彩页翻页卡顿的根因：纯 Rust 解一张 1821x1300 的整页彩图要 250~350ms，
/// 而一页的翻页预算只有一帧；libwebp 同样的图只要十几毫秒。
/// `scaled` 给显示尺寸时直接按目标尺寸解码（libwebp 在 YUV→RGB 那一步顺带缩放），
/// 连整页 Lanczos 重采样（一张大图 60ms 以上）也一并省掉。
fn webp_rgba(bytes: &[u8], scaled: Option<(u32, u32)>) -> Option<(Vec<u8>, u32, u32)> {
    if !is_webp(bytes) {
        return None;
    }
    unsafe {
        let mut cfg = libwebp_sys::WebPDecoderConfig::new().ok()?;
        cfg.output.colorspace = libwebp_sys::WEBP_CSP_MODE::MODE_RGBA;
        if let Some((tw, th)) = scaled {
            cfg.options.use_scaling = 1;
            cfg.options.scaled_width = tw as i32;
            cfg.options.scaled_height = th as i32;
        }
        cfg.options.use_threads = 1;
        let status = libwebp_sys::WebPDecode(bytes.as_ptr(), bytes.len(), &mut cfg);
        if status != libwebp_sys::VP8StatusCode::VP8_STATUS_OK {
            return None;
        }
        let (w, h) = (cfg.output.width as u32, cfg.output.height as u32);
        let buf = cfg.output.u.RGBA;
        let stride = buf.stride as usize;
        if buf.rgba.is_null() || w == 0 || h == 0 || stride < w as usize * 4 {
            libwebp_sys::WebPFreeDecBuffer(&mut cfg.output);
            return None;
        }
        let mut out = Vec::with_capacity(w as usize * h as usize * 4);
        for y in 0..h as usize {
            let row = buf.rgba.add(y * stride);
            out.extend_from_slice(std::slice::from_raw_parts(row, w as usize * 4));
        }
        libwebp_sys::WebPFreeDecBuffer(&mut cfg.output);
        Some((out, w, h))
    }
}

/// 按给定尺寸等比解码 WebP（`scaled=None` 为原尺寸）。libwebp 在 YUV→RGB 时顺带缩放，
/// 输出尺寸由 libwebp 取整决定（调用方以返回的 `(w, h)` 为准）。
pub fn webp_decode_auto(bytes: &[u8], scaled: Option<(u32, u32)>) -> Option<(Vec<u8>, u32, u32)> {
    webp_rgba(bytes, scaled)
}

/// 只解码 WebP 的 `(x, y, w, h)` 区域（libwebp 裁剪解码），不缩放。
pub fn webp_decode_region(bytes: &[u8], x: u32, y: u32, w: u32, h: u32) -> Option<(Vec<u8>, u32, u32)> {
    if !is_webp(bytes) || w == 0 || h == 0 {
        return None;
    }
    unsafe {
        let mut cfg = libwebp_sys::WebPDecoderConfig::new().ok()?;
        cfg.output.colorspace = libwebp_sys::WEBP_CSP_MODE::MODE_RGBA;
        cfg.options.use_cropping = 1;
        cfg.options.crop_left = x as i32;
        cfg.options.crop_top = y as i32;
        cfg.options.crop_width = w as i32;
        cfg.options.crop_height = h as i32;
        cfg.options.use_threads = 1;
        let status = libwebp_sys::WebPDecode(bytes.as_ptr(), bytes.len(), &mut cfg);
        if status != libwebp_sys::VP8StatusCode::VP8_STATUS_OK {
            return None;
        }
        let (dw, dh) = (cfg.output.width as u32, cfg.output.height as u32);
        let buf = cfg.output.u.RGBA;
        let stride = buf.stride as usize;
        if buf.rgba.is_null() || dw == 0 || dh == 0 || stride < dw as usize * 4 {
            libwebp_sys::WebPFreeDecBuffer(&mut cfg.output);
            return None;
        }
        let mut out = Vec::with_capacity(dw as usize * dh as usize * 4);
        for yy in 0..dh as usize {
            let row = buf.rgba.add(yy * stride);
            out.extend_from_slice(std::slice::from_raw_parts(row, dw as usize * 4));
        }
        libwebp_sys::WebPFreeDecBuffer(&mut cfg.output);
        Some((out, dw, dh))
    }
}

/// WebP 源图尺寸（不解码，只读文件头）。判断「缩小解码是否划算」用。
pub fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if !is_webp(bytes) {
        return None;
    }
    unsafe {
        let mut feat: libwebp_sys::WebPBitstreamFeatures = std::mem::zeroed();
        let st = libwebp_sys::WebPGetFeaturesInternal(
            bytes.as_ptr(),
            bytes.len(),
            &mut feat,
            libwebp_sys::WEBP_DECODER_ABI_VERSION as _,
        );
        if st != libwebp_sys::VP8StatusCode::VP8_STATUS_OK {
            return None;
        }
        Some((feat.width as u32, feat.height as u32))
    }
}

#[cfg(test)]
mod store_tests {
    use super::*;

    /// 超预算必须按插入顺序淘汰，且命中过的图会被挪到队尾、优先保住。
    #[test]
    fn store_evicts_oldest_over_budget() {
        // 预算 8MB，每张 1024x1024 = 4MB：第三张落地时必然淘汰最早的那张。
        let s = ImgStore::with_budget(8 << 20);
        let put = |name: &str| {
            let pm = Arc::new(Pixmap::new(1024, 1024).expect("pixmap"));
            s.put(name.to_string(), Some(pm), true);
        };
        put("a");
        put("b");
        assert!(s.get("a").is_some() && s.get("b").is_some());
        put("c");
        let (bytes, n) = s.usage();
        assert!(bytes <= 8 << 20, "常驻 {bytes} 字节超预算");
        assert_eq!(n, 2, "超预算后只留两张");
        assert!(s.get("a").is_none(), "最早的 a 应被淘汰");
        assert!(s.get("b").is_some() && s.get("c").is_some());
        // 命中 b 把它挪到队尾：再塞一张时淘汰的应是没再命中的 c。
        assert!(s.get("b").is_some());
        put("d");
        assert!(s.get("b").is_some(), "命中过的 b 不应被淘汰");
        assert!(s.get("c").is_none(), "没再命中的 c 应被淘汰");
        let (bytes, n) = s.usage();
        assert!(bytes <= 8 << 20 && n == 2);
    }

    /// 「无图」条目也计入条目数，但完全不占字节：缺图页不该把真图挤出去。
    #[test]
    fn store_missing_entries_cost_nothing() {
        let s = ImgStore::with_budget(4 << 20);
        let pm = Arc::new(Pixmap::new(1024, 1024).expect("pixmap"));
        s.put("img".to_string(), Some(pm), true);
        s.put("bad".to_string(), None, false);
        let (bytes, n) = s.usage();
        assert_eq!(bytes, 4 << 20);
        assert_eq!(n, 2);
    }
}

#[cfg(test)]
mod hl_tests {
    use super::*;

    const PENS: [[u8; 3]; 4] = [
        [0xFF, 0x72, 0x00],
        [0x56, 0xBB, 0x36],
        [0x42, 0xA9, 0xF1],
        [0xA4, 0x5F, 0xDF],
    ];

    /// 色相、饱和度一支笔在任何主题下都不许漂移：原版只换 HSL 的亮度。
    #[test]
    fn hl_keeps_hue_and_saturation() {
        let mut themes: Vec<theme::Theme> = theme::DAY.to_vec();
        themes.extend(theme::NIGHT.iter().copied());
        for th in themes {
            for pen in PENS {
                let (h0, s0, _) = rgb_to_hsl(pen);
                let out = hl_color_for(&th, pen);
                let (h1, s1, _) = rgb_to_hsl(out);
                // 极暗的夜间划线量化误差会放大，容差按 8 位色阶给。
                let dh = (h0 - h1).abs().min(360.0 - (h0 - h1).abs());
                assert!(dh < 6.0, "{} 上 {pen:?} 色相漂了 {dh}", th.name);
                assert!((s0 - s1).abs() < 0.1, "{} 上 {pen:?} 饱和度漂了", th.name);
            }
        }
    }

    /// 浅底纯色主题：亮度被归到「较亮那项的一半」，四支笔明度因此拉齐。
    #[test]
    fn hl_light_paper_normalizes_lightness() {
        let th = theme::get(0); // 浅色：白底 #222 字
        assert!((hl_light_percent(&th) - 0.5).abs() < 1e-3);
        for pen in PENS {
            let out = hl_color_for(&th, pen);
            assert!(
                (hsl_l(out) - 0.5).abs() < 0.01,
                "{} 上 {pen:?} 亮度没归到 0.5：{out:?}",
                th.name
            );
        }
    }

    /// 带底图的日间主题与深底主题一律不动原色，免得被底图吃掉。
    #[test]
    fn hl_keeps_raw_color_on_image_and_dark_paper() {
        let paper = theme::DAY.iter().find(|t| t.name == "羊皮纸").unwrap();
        assert_eq!(hl_light_percent(paper), 0.0);
        let dark = theme::custom([0x20, 0x20, 0x20], [0xE0, 0xE0, 0xE0], false);
        assert_eq!(hl_light_percent(&dark), 0.0);
        for pen in PENS {
            assert_eq!(hl_color_for(paper, pen), pen);
            assert_eq!(hl_color_for(&dark, pen), pen);
        }
    }

    /// 夜间主题：亮度压到字色的一半，划线必须明显比日间暗。
    #[test]
    fn hl_night_dims_to_half_fg_lightness() {
        let th = theme::night(1); // 默认夜间：蓝底 #0B1D3A / 浅字 #C9D6E8
        let pct = hl_light_percent(&th);
        let want = (hsl_l(th.fg) * 0.5).max(0.1);
        assert!((pct - want).abs() < 1e-3, "夜间亮度系数 {pct} want {want}");
        for pen in PENS {
            let out = hl_color_for(&th, pen);
            assert!(hsl_l(out) <= 0.43, "{} 上 {pen:?} 没压暗：{out:?}", th.name);
        }
        // 夜间表里每一套都是「字色亮度的一半，下限 0.1」
        for nt in theme::NIGHT.iter() {
            let want = (hsl_l(nt.fg) * 0.5).max(0.1);
            assert!((hl_light_percent(nt) - want).abs() < 1e-3, "{} 系数不对", nt.name);
        }
    }
}