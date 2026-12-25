//! 预载工作线程：把邻页的绘制从 UI 线程搬走。
//!
//! UI 线程只负责「排版 + 下发任务 + 收成品纹理上传」，整页绘制（字形光栅、
//! 插图解码与缩放、合成）全部在后台线程做。单帧峰值因此与页数无关：
//! 空闲帧只要把任务塞进队列就返回，成品到了再上传纹理。
//!
//! 线程里跑的是**独立的 `Renderer` 实例**：字形缓存、后台解码队列都是线程私有的，
//! 与 UI 线程那份互不干扰；只读资源（字体库）与插图缓存用 `Arc` 共享——插图缓存
//! 必须共享，否则同一张大图两边各解一遍，且预载慢一帧时 UI 现场画还得从头解码。
//! ZIP 读取也在工作线程里另开一份 `Archive`，不与 UI 线程抢同一把 `RefCell`。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use tiny_skia::Pixmap;

use crate::epub::container::{normalize_path, Archive};
use crate::layout::{Line, PageGeom, StyleMap};
use crate::render::glyph;
use crate::render::{theme, Frame, ImgStore, Renderer};
use crate::ui::Pic;
use crate::text::ReaderView;

/// 同时挂在后台的页任务上限（缓存可容 16 页，前后各 5 页 + 邻章两页 + 余量）。
const MAX_QUEUE: usize = 16;

/// 一页的绘制任务：自带行快照与视图，不引用 UI 线程的任何状态。
pub struct PageJob {
    pub key: u64,
    pub path: PathBuf,
    /// 本章资源目录（插图 `src` 的相对基准）。
    pub base: String,
    /// 任务所属章号与页号：成品回收时据此判断这一页是否已经翻过去了。
    pub chapter: usize,
    pub page: usize,
    pub theme: theme::Theme,
    pub width: u32,
    pub height: u32,
    /// 成品必须输出到的物理像素尺寸（`round(w_dp*scale) x round(h_dp*scale)`）。
    /// 与 UI 线程 `render_page_raw` 的补齐/裁剪保持一致，避免预载邻页少 1px 时
    /// 翻页揭底按 `y*nh/sh` 垂直重采样导致正文上下抖动。
    pub tw: u32,
    pub th: u32,
    pub scroll: f32,
    pub scale: f32,
    pub size: f32,
    pub view: Arc<ReaderView>,
    pub lines: Vec<Line>,
    pub pad_x: f32,
    pub highlights: Vec<(usize, usize, [u8; 3], u8, bool)>,
}

/// 画好的一页：已转成可直接 blit 的 `Pic`，UI 线程只做 `Arc` 搬运，不再复制整屏像素。
/// 小页的 `Pixmap → Pic` 拷贝与 RGBA 处理全部留在工作线程；`None` 表示这一页画失败了
/// （工作线程里 panic 兜底），UI 只把键放回队列。
pub struct PageDone {
    pub key: u64,
    pub chapter: usize,
    pub page: usize,
    pub pic: Option<Arc<Pic>>,
}

/// 把渲染结果补齐/裁剪到目标物理尺寸（左上对齐，补边用主题底色）。
fn fit_pm(pm: Pixmap, tw: u32, th_px: u32, bg: [u8; 3]) -> Pixmap {
    let tw = tw.max(1);
    let th_px = th_px.max(1);
    if pm.width() == tw && pm.height() == th_px {
        return pm;
    }
    let mut data = vec![0u8; tw as usize * th_px as usize * 4];
    let bg4 = [bg[0], bg[1], bg[2], 255];
    for px in data.chunks_exact_mut(4) {
        px.copy_from_slice(&bg4);
    }
    let sw = pm.width() as usize;
    let sh = pm.height() as usize;
    let src = pm.data();
    let cw = sw.min(tw as usize);
    let chh = sh.min(th_px as usize);
    let dw = tw as usize;
    for y in 0..chh {
        let so = y * sw * 4;
        let do_ = y * dw * 4;
        data[do_..do_ + cw * 4].copy_from_slice(&src[so..so + cw * 4]);
    }
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(tw, th_px).unwrap())
        .unwrap_or_else(|| Pixmap::new(tw, th_px).unwrap())
}

/// 排队中的一页：`prio` 越小越先画（下一张要翻到的页优先级最高）。
struct Queued {
    prio: u8,
    key: u64,
    job: PageJob,
}

struct Shared {
    pending: Mutex<Vec<Queued>>,
    cv: Condvar,
    done: Mutex<Vec<PageDone>>,
    /// 成品入队通知：翻页起手/换向时若目标页正在后台画，UI 可以短暂等它完成，
    /// 避免再同步重画一遍（图片页重画一次可能要几十毫秒，会让起手跳帧）。
    done_cv: Condvar,
    closed: AtomicBool,
}

pub struct PagePrefetcher {
    shared: Arc<Shared>,
    /// 已下发但还没回收的页键：同一页不重复排队，队列也不会无限堆积。
    pub queued: Vec<u64>,
}

impl PagePrefetcher {
    pub fn new(fonts: Arc<glyph::Fonts>, store: Arc<ImgStore>) -> Self {
        let shared = Arc::new(Shared {
            pending: Mutex::new(Vec::new()),
            cv: Condvar::new(),
            done: Mutex::new(Vec::new()),
            done_cv: Condvar::new(),
            closed: AtomicBool::new(false),
        });
        // 两个后台工作线程：单线程一页十几毫秒，快速连翻 / 跨章 ±3 页窗口时
        // 只靠一个线程会来不及，UI 起手/落地退化成同步现画就会卡帧。
        // 两条线程各持自己的 Renderer / Archive，共享同一个优先级队列与成品队列。
        let workers = 2usize;
        for i in 0..workers {
            let sh = shared.clone();
            let fonts = fonts.clone();
            let store = store.clone();
            let _ = std::thread::Builder::new()
                .name(format!("sumire-page-{i}"))
                .spawn(move || run(sh, fonts, store));
        }
        PagePrefetcher {
            shared,
            queued: Vec::new(),
        }
    }

    /// 下发一页：`prio` 越小越先画。工作线程按优先级取任务，不再按先后顺序
    /// 一条道走到黑——快速连翻时真正要翻到的那一页永远排在最前面。
    /// 队列满时挤掉优先级最差的一件（通常是已经翻过去的旧页），
    /// 新页因此不会因为「旧页还没画完」被挡在门外。
    pub fn submit(&mut self, job: PageJob, prio: u8) -> bool {
        let key = job.key;
        let mut q = match self.shared.pending.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        // 已在队列里：只更新优先级与任务内容（滚动位置 / 高亮可能已经变了），
        // 不重复画一遍；这一页照样会在成品回收时被释放。
        if let Some(it) = q.iter_mut().find(|it| it.key == key) {
            it.prio = prio;
            it.job = job;
            return false;
        }
        // 同一页（章号 + 页号）换了参数（排版 / 主题 / 高亮）：旧参数画出来的成品
        // 已经不可能被命中，留着只会占住工作线程的时间。直接换成最新的这一份，
        // 否则拖动排版滑条时队列里会堆满同一页的作废任务。
        if let Some(i) = q
            .iter()
            .position(|it| it.job.chapter == job.chapter && it.job.page == job.page)
        {
            let old = q.remove(i);
            self.queued.retain(|k| *k != old.key);
            q.push(Queued { prio, key, job });
            self.queued.push(key);
            self.shared.cv.notify_one();
            return true;
        }
        // 已经被工作线程取走、正在画：它不在 pending 里，但仍在 queued 里。
        // 这时再排一份就会把同一页画两遍，白占一整个页的绘制时间，
        // 后面的页因此被拖慢——快速连翻时每一帧都会重发窗口内的页，
        // 不挡住这里的重复入队，吞吐会凭空少掉一整页。
        if self.queued.contains(&key) {
            return false;
        }
        if q.len() >= MAX_QUEUE {
            let worst = q
                .iter()
                .enumerate()
                .max_by_key(|(i, it)| (it.prio, std::cmp::Reverse(*i)))
                .map(|(i, _)| i);
            let drop_at = match worst {
                Some(i) if q[i].prio > prio => i,
                _ => return false,
            };
            let old = q.remove(drop_at);
            self.queued.retain(|k| *k != old.key);
        }
        q.push(Queued { prio, key, job });
        self.queued.push(key);
        self.shared.cv.notify_one();
        true
    }

    /// 只取一张：纹理上传要占 UI 时间，一帧收一两张就够，别一次全搬。
    pub fn take_one(&self) -> Option<PageDone> {
        let mut q = match self.shared.done.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        if q.is_empty() {
            None
        } else {
            Some(q.remove(0))
        }
    }

    /// 按页键直接取走已完成的结果（翻页起手 / 落地时按需取，不必等空闲回收）。
    pub fn take_key(&self, key: u64) -> Option<PageDone> {
        let mut q = match self.shared.done.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        let i = q.iter().position(|d| d.key == key)?;
        Some(q.remove(i))
    }

    /// 等某一页的预载成品（只对已经下发的任务有效）：用条件变量睡等，不空转。
    /// 翻页起手时邻页往往刚好被后台线程拿在手里，等几毫秒复用成品比 UI 线程
    /// 再画一遍快得多，也不会出现「动画已经走了一半邻页才跳出来」的抖动。
    pub fn wait_key(&self, key: u64, timeout: Duration) -> Option<PageDone> {
        let deadline = Instant::now() + timeout;
        let mut q = match self.shared.done.lock() {
            Ok(q) => q,
            Err(e) => e.into_inner(),
        };
        loop {
            if let Some(i) = q.iter().position(|d| d.key == key) {
                return Some(q.remove(i));
            }
            if !self.queued.contains(&key) {
                return None;
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (g, _) = match self.shared.done_cv.wait_timeout(q, deadline - now) {
                Ok(v) => v,
                Err(e) => e.into_inner(),
            };
            q = g;
        }
    }

    /// 翻页起手 / 快速连点切页时调用：丢掉还没被工作线程取走的旧窗口任务，
    /// 只保留正在画的（最多两条线程各一张），避免过时页把真正的邻页堵在后面。
    pub fn clear_pending(&mut self) {
        let removed: Vec<u64> = {
            let mut q = match self.shared.pending.lock() {
                Ok(q) => q,
                Err(e) => e.into_inner(),
            };
            q.drain(..).map(|it| it.key).collect()
        };
        if !removed.is_empty() {
            self.queued.retain(|k| !removed.contains(k));
        }
    }

    /// 任务已回收（或已作废）：允许同一页再次排队。
    pub fn release(&mut self, key: u64) {
        self.queued.retain(|k| *k != key);
    }
}

impl Drop for PagePrefetcher {
    fn drop(&mut self) {
        // 换书 / 换字体时旧线程必须退出：持锁置位再唤醒，
        // 免得工作线程正好停在「判空 -> 等待」之间把唤醒丢掉。
        if let Ok(mut q) = self.shared.pending.lock() {
            self.shared.closed.store(true, Ordering::Release);
            q.clear();
            drop(q);
        }
        self.shared.cv.notify_all();
    }
}

fn run(shared: Arc<Shared>, fonts: Arc<glyph::Fonts>, store: Arc<ImgStore>) {
    let mut renderer = Renderer::with_store(fonts.clone(), store.clone());
    let mut open: Option<(PathBuf, Archive)> = None;
    let mut styles: Option<(f32, Arc<StyleMap>)> = None;
    loop {
        // 按优先级取一件：等活儿的时候挂在条件变量上，不空转。
        let job = {
            let mut q = match shared.pending.lock() {
                Ok(q) => q,
                Err(e) => e.into_inner(),
            };
            loop {
                if shared.closed.load(Ordering::Acquire) {
                    return;
                }
                if !q.is_empty() {
                    let at = q
                        .iter()
                        .enumerate()
                        .min_by_key(|(i, it)| (it.prio, *i))
                        .map(|(i, _)| i)
                        .unwrap_or(0);
                    break q.remove(at).job;
                }
                q = match shared.cv.wait(q) {
                    Ok(q) => q,
                    Err(e) => e.into_inner(),
                };
            }
        };
        let reopen = match &open {
            Some((p, _)) => *p != job.path,
            None => true,
        };
        if reopen {
            open = Archive::open(&job.path).ok().map(|a| (job.path.clone(), a));
        }
        let arc = match &styles {
            Some((s, m)) if (*s - job.size).abs() < 1e-4 => m.clone(),
            _ => {
                let m = renderer.build_styles(job.size);
                styles = Some((job.size, m.clone()));
                m
            }
        };
        let last = job.lines.len().saturating_sub(1);
        let page = if job.lines.is_empty() {
            None
        } else {
            Some((0usize, last))
        };
        let geom = PageGeom::new(job.lines, job.pad_x, arc);
        let fr = Frame {
            layout: &geom,
            view: &job.view,
            theme: job.theme,
            width: job.width.max(1),
            height: job.height.max(1),
            scroll: job.scroll,
            selection: None,
            page,
            scale: job.scale,
            highlights: &job.highlights,
        };
        let base = job.base.as_str();
        let archive = open.as_ref().map(|(_, a)| a);
        let load = |src: &str| -> Option<Vec<u8>> {
            let a = archive?;
            let full = normalize_path(base, src);
            a.read(&full).or_else(|| a.read(src))
        };
        // 单页绘制 panic 不能带走整条预载线程（否则之后的邻页永远等不到）：
        // 兜住之后换一个干净的 `Renderer` 继续跑，这一页报失败让 UI 现场画。
        let pm = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            renderer.render(&fr, &load)
        })) {
            Ok(pm) => {
                let fitted = fit_pm(pm, job.tw.max(1), job.th.max(1), job.theme.bg);
                Some(Arc::new(Pic::from_pixmap(&fitted)))
            }
            Err(_) => {
                renderer = Renderer::with_store(fonts.clone(), store.clone());
                styles = None;
                None
            }
        };
        match shared.done.lock() {
            Ok(mut q) => q.push(PageDone {
                key: job.key,
                chapter: job.chapter,
                page: job.page,
                pic: pm,
            }),
            Err(e) => e.into_inner().push(PageDone {
                key: job.key,
                chapter: job.chapter,
                page: job.page,
                pic: pm,
            }),
        }
        shared.done_cv.notify_all();
    }
}

/// 页面行快照的辅助：按页区间从整章行表切出任务所需的一段。
pub fn slice_lines(lines: &[Line], a: usize, b: usize) -> Vec<Line> {
    if lines.is_empty() || a > b.min(lines.len() - 1) {
        return Vec::new();
    }
    lines[a..=b.min(lines.len() - 1)].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::epub::Book;
    use crate::reader::Reader;
    use crate::render::glyph;

    const BOOK: &str = "dist/books/混合测试用.epub";

    /// 诊断：整页插图「解码」与「缩放」各占多少时间。
    /// 彩页页面的绘制耗时几乎全在这两步，判断优化方向必须靠实测而不是猜。
    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn diag_image_decode_cost() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let arch = match Archive::open(&p) {
            Ok(a) => a,
            Err(_) => return,
        };
        let name = "OEBPS/Images/GC53HGkbgAAQHtt.webp";
        let bytes = match arch.read(name) {
            Some(b) => b,
            None => return,
        };
        let t0 = std::time::Instant::now();
        let (data, w, h) = match crate::render::decode_rgba(&bytes) {
            Some(v) => v,
            None => return,
        };
        let dec = t0.elapsed().as_secs_f64() * 1000.0;
        let pm = match crate::render::decode_pixmap(&bytes, None) {
            Some(p) => p,
            None => return,
        };
        let dec2 = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = data;
        for (tw, th) in [(1200u32, 1600u32), (900, 1200)] {
            let t1 = std::time::Instant::now();
            let out = crate::render::resize_pixmap(&pm, tw, th);
            let ms = t1.elapsed().as_secs_f64() * 1000.0;
            println!(
                "插图 {w}x{h}：解码 {dec:.0}ms（含预乘 {:.0}ms），缩放到 {tw}x{th} {ms:.0}ms（出图 {}）",
                dec2 - dec,
                out.is_some()
            );
        }
    }

    /// 关键一致性校验：工作线程按「单页行快照」画出来的成品，必须和 UI 线程
    /// 按「整章版面」现场画的成品逐像素一致，否则预载页与实时页会出现视觉差异。
    #[test]
    fn page_snapshot_matches_full_layout() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut ui_renderer = Renderer::new(fonts);
        let styles = ui_renderer.build_styles(19.0);
        let mut worker = Renderer::with_fonts(ui_renderer.fonts.clone());
        worker.build_styles(19.0);
        let mut r = Reader::new(book, styles.clone(), 900.0, 1300.0);
        let nch = r.book.chapters.len().min(4);
        let mut checked = 0;
        for ch in 0..nch {
            r.load_chapter(ch);
            let pages = r.page_count().min(6);
            for pg in 0..pages {
                let (top, range) = match r.page_frame(pg) {
                    Some(v) => v,
                    None => continue,
                };
                let theme = theme::get(0);
                let fr = Frame {
                    layout: &r.layout,
                    view: &r.view,
                    theme,
                    width: 900,
                    height: 1300,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale: 1.5,
                    highlights: &[],
                };
                let load = |src: &str| r.book.read_relative(ch, src);
                let a = ui_renderer.render(&fr, &load);
                let (a0, b0) = match range {
                    Some(v) => v,
                    None => r.layout.visible_range(top, top + r.h),
                };
                let lines = slice_lines(&r.layout.lines, a0, b0);
                let last = lines.len().saturating_sub(1);
                let geom = PageGeom::new(lines, r.layout.pad_x, styles.clone());
                let wfr = Frame {
                    layout: &geom,
                    view: &r.view,
                    theme,
                    width: 900,
                    height: 1300,
                    scroll: top,
                    selection: None,
                    page: Some((0, last)),
                    scale: 1.5,
                    highlights: &[],
                };
                let b = worker.render(&wfr, &load);
                assert_eq!(a.width(), b.width(), "ch{ch} page{pg} 宽度不一致");
                assert_eq!(a.height(), b.height(), "ch{ch} page{pg} 高度不一致");
                let (da, db) = (a.data(), b.data());
                let mut diff = 0usize;
                let mut first = None;
                let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0u32, 0u32);
                for (i, (p, q)) in da.chunks(4).zip(db.chunks(4)).enumerate() {
                    if p != q {
                        diff += 1;
                        let x = (i as u32) % a.width();
                        let y = (i as u32) / a.width();
                        if first.is_none() {
                            first = Some((x, y, p.to_vec(), q.to_vec()));
                        }
                        (x0, y0) = (x0.min(x), y0.min(y));
                        (x1, y1) = (x1.max(x), y1.max(y));
                    }
                }
                if diff > 0 {
                    println!(
                        "ch{ch} page{pg}: 差异 {diff} 像素，范围 x{x0}..{x1} y{y0}..{y1}，首个 {first:?}"
                    );
                }
                assert_eq!(diff, 0, "ch{ch} page{pg} 像素不一致：快照绘制与整章绘制必须逐像素相同");
                checked += 1;
            }
        }
        assert!(checked > 0, "没有可比对的页");
    }

    /// 诊断：连续翻页时 UI 线程在「下发任务」侧的实际开销，以及邻章预排版的开销。
    /// 单帧预算 16ms，这两项都必须远低于它（整页绘制已在工作线程里做）。
    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn diag_ui_side_cost() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        let nch = r.book.chapters.len().min(8);
        let mut worst_submit = 0.0f64;
        let mut worst_ch = 0;
        let mut worst_pg = 0;
        let mut worst_pre = 0.0f64;
        let mut worst_pre_ch = 0;
        for ch in 0..nch {
            r.load_chapter(ch);
            for pg in 0..r.page_count() {
                let t0 = std::time::Instant::now();
                for delta in [1i32, 2, 3, -1, -2, -3] {
                    let target = pg as i32 + delta;
                    if target < 0 || target as usize >= r.page_count() {
                        continue;
                    }
                    let (top, range) = match r.page_frame(target as usize) {
                        Some(v) => v,
                        None => continue,
                    };
                    let (a, b) = match range {
                        Some(v) => v,
                        None => r.layout.visible_range(top, top + r.h),
                    };
                    let _ = slice_lines(&r.layout.lines, a, b);
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if ms > worst_submit {
                    worst_submit = ms;
                    worst_ch = ch;
                    worst_pg = pg;
                }
            }
            r.load_chapter(ch);
            r.pre_prev = None;
            r.pre_next = None;
            let t1 = std::time::Instant::now();
            r.preload_neighbor(1);
            let ms = t1.elapsed().as_secs_f64() * 1000.0;
            if ms > worst_pre {
                worst_pre = ms;
                worst_pre_ch = ch;
            }
        }
        println!(
            "下发侧最慢 {worst_submit:.2}ms (ch{worst_ch} page{worst_pg})，邻章预排版最慢 {worst_pre:.2}ms (ch{worst_pre_ch})"
        );
    }

    /// 诊断：预载工作线程的吞吐（一页从下发到出成品的耗时）。
    /// 连续翻页的间隔约 150–300ms，单页耗时必须明显低于它，否则页面等不到成品、
    /// UI 线程只能现场重画，卡顿就回来了。
    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn diag_worker_throughput() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let fonts = std::sync::Arc::new(fonts);
        let mut renderer = Renderer::with_fonts(fonts.clone());
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        let mut pf = PagePrefetcher::new(fonts, Arc::new(ImgStore::new()));
        let nch = r.book.chapters.len().min(6);
        let mut worst = 0.0f64;
        let mut worst_at = (0, 0);
        let mut sum = 0.0f64;
        let mut cnt = 0usize;
        let mut key = 0u64;
        let mut slow: Vec<(f64, usize, usize, usize)> = Vec::new();
        for ch in 0..nch {
            r.load_chapter(ch);
            let base = crate::epub::container::dir_of(
                r.book
                    .chapters
                    .get(ch)
                    .map(|c| c.name.as_str())
                    .unwrap_or(""),
            );
            let view = std::sync::Arc::new(r.view.clone());
            for pg in 0..r.page_count() {
                let (top, range) = match r.page_frame(pg) {
                    Some(v) => v,
                    None => continue,
                };
                let (a, b) = match range {
                    Some(v) => v,
                    None => r.layout.visible_range(top, top + r.h),
                };
                key += 1;
                let job = PageJob {
                    key,
                    path: r.book.path.clone(),
                    base: base.clone(),
                    chapter: ch,
                    page: pg,
                    theme: theme::get(0),
                    width: 900,
                    height: 1300,
                    tw: 1350,
                    th: 1950,
                    scroll: top,
                    scale: 1.5,
                    size: 19.0,
                    view: view.clone(),
                    lines: slice_lines(&r.layout.lines, a, b),
                    pad_x: r.layout.pad_x,
                    highlights: Vec::new(),
                };
                if !pf.submit(job, 1) {
                    continue;
                }
                let t0 = std::time::Instant::now();
                let mut got = false;
                while !got {
                    if let Some(d) = pf.take_one() {
                        pf.release(d.key);
                        got = d.key == key;
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(1));
                    }
                }
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                sum += ms;
                cnt += 1;
                let imgs = r.view.images.len();
                if ms > 40.0 {
                    slow.push((ms, ch, pg, imgs));
                }
                if ms > worst {
                    worst = ms;
                    worst_at = (ch, pg);
                }
            }
        }
        slow.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
        for (ms, ch, pg, imgs) in slow.iter().take(8) {
            println!("  慢页 {ms:.0}ms ch{ch} page{pg}（本章插图 {imgs} 张）");
        }
        println!(
            "工作线程 {} 页：平均 {:.1}ms，最慢 {:.1}ms (ch{} page{})",
            cnt,
            sum / cnt as f64,
            worst,
            worst_at.0,
            worst_at.1
        );
    }

    /// 诊断：按真实点按节奏（每页 180ms）连续翻过彩页章并跨进下一章，
    /// 统计「翻到的那一刻成品是否已经就绪」。有页迟到就说明工作线程吞吐不够，
    /// 快速连翻时必然出现现场重画的加载动作——这是硬指标，不能靠动画掩盖。
    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn diag_fast_flip_color_chapter() {
        use std::time::{Duration, Instant};
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let fonts = std::sync::Arc::new(fonts);
        let mut renderer = Renderer::with_fonts(fonts.clone());
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        // 彩页章（插图最多的那一章）+ 紧随其后的正文章：跨章翻页是真实场景。
        let mut pick = (0usize, 0usize);
        let nch = r.book.chapters.len();
        for ch in 0..nch {
            r.load_chapter(ch);
            let n = r.view.images.len();
            println!("  ch{ch}: {} 页，插图 {n} 张", r.page_count());
            if n > pick.1 {
                pick = (ch, n);
            }
        }
        let color_ch = pick.0;
        let mut plan: Vec<(usize, usize)> = Vec::new();
        for ch in color_ch..(color_ch + 2).min(nch) {
            r.load_chapter(ch);
            for pg in 0..r.page_count() {
                plan.push((ch, pg));
            }
        }
        plan.truncate(40);
        // 先按章把任务都建好（切章后排版快照就没了），下发时按需取用。
        let mut jobs: Vec<Option<PageJob>> = Vec::new();
        let mut last_ch = usize::MAX;
        let mut base = String::new();
        let mut view = std::sync::Arc::new(r.view.clone());
        for (i, (ch, pg)) in plan.iter().enumerate() {
            if *ch != last_ch {
                r.load_chapter(*ch);
                base = crate::epub::container::dir_of(
                    r.book
                        .chapters
                        .get(*ch)
                        .map(|c| c.name.as_str())
                        .unwrap_or(""),
                );
                view = std::sync::Arc::new(r.view.clone());
                last_ch = *ch;
            }
            let job = match r.page_frame(*pg) {
                Some((top, range)) => {
                    let (a, b) = match range {
                        Some(v) => v,
                        None => r.layout.visible_range(top, top + r.h),
                    };
                    Some(PageJob {
                        key: (i + 1) as u64,
                        path: r.book.path.clone(),
                        base: base.clone(),
                        chapter: *ch,
                        page: *pg,
                        theme: theme::get(0),
                        width: 900,
                        height: 1300,
                        tw: 1350,
                        th: 1950,
                        scroll: top,
                        scale: 1.5,
                        size: 19.0,
                        view: view.clone(),
                        lines: slice_lines(&r.layout.lines, a, b),
                        pad_x: r.layout.pad_x,
                        highlights: Vec::new(),
                    })
                }
                None => None,
            };
            jobs.push(job);
        }
        let total = jobs.len();
        let mut pf = PagePrefetcher::new(fonts, Arc::new(ImgStore::new()));
        let step = Duration::from_millis(180);
        let start = Instant::now();
        let mut ready_at: Vec<Option<Instant>> = vec![None; total];
        let deadline = |i: usize| start + step * i as u32;
        let drain = |pf: &mut PagePrefetcher, ready_at: &mut Vec<Option<Instant>>| {
            while let Some(d) = pf.take_one() {
                pf.release(d.key);
                let i = (d.key - 1) as usize;
                if i < ready_at.len() && ready_at[i].is_none() {
                    ready_at[i] = Some(Instant::now());
                }
            }
        };
        for i in 0..total {
            // 与 UI 一致：每次翻页把「下一张 + 之后 5 张」按显示顺序下发。
            for d in 0..6usize {
                if i + d >= total {
                    break;
                }
                if let Some(job) = jobs[i + d].take() {
                    pf.submit(job, d as u8);
                }
            }
            while Instant::now() < deadline(i) {
                drain(&mut pf, &mut ready_at);
                std::thread::sleep(Duration::from_millis(1));
            }
            drain(&mut pf, &mut ready_at);
        }
        // 剩下的页等它画完，好算出迟到多少。
        let guard = Instant::now();
        while ready_at.iter().any(|v| v.is_none()) && guard.elapsed() < Duration::from_secs(20) {
            drain(&mut pf, &mut ready_at);
            std::thread::sleep(Duration::from_millis(1));
        }
        // 第一页是翻页前的当前页，已经显示在屏幕上，不算迟到。
        let mut late = 0usize;
        let mut worst_late = 0.0f64;
        for (i, at) in ready_at.iter().enumerate().skip(1) {
            let (dl, at) = (deadline(i), at.unwrap_or_else(Instant::now));
            if at > dl {
                late += 1;
                let ms = (at - dl).as_secs_f64() * 1000.0;
                worst_late = worst_late.max(ms);
            }
        }
        println!(
            "快速翻页 ch{color_ch} 起（插图 {} 张，{} 页）：迟到 {late} 页，最坏迟到 {worst_late:.0}ms",
            pick.1, total
        );
        assert_eq!(late, 0, "180ms 点按节奏下仍有页面没赶上：工作线程吞吐不足");
    }

    /// 诊断：从书末尾连续往回翻，一路跨章翻回开头的彩图页。
    /// 这是用户实测最明显的场景（「从第 11 页滚回前面几张彩图还是有加载动作」）：
    /// 往回翻时下一张要显示的是**页号更小**的那页，预载窗口必须整体掉头，
    /// 而且每跨一章都要重新排版，旧页任务还占着队列。任何一页迟到，
    /// 翻到彩图时就会现场重画——同样是硬指标，不接受「动画遮一下」。
    #[test]
    #[ignore = "时间敏感的性能基准：cargo test -- --ignored --test-threads=1 单独跑"]
    fn diag_flip_back_to_color_pages() {
        use std::time::{Duration, Instant};
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let fonts = std::sync::Arc::new(fonts);
        let mut renderer = Renderer::with_fonts(fonts.clone());
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        // 计划表按「往回翻」的顺序排：从末章末页一路退到第 0 章第 0 页，
        // 开头那几张彩图正好是最后一站。
        let nch = r.book.chapters.len();
        let mut plan: Vec<(usize, usize)> = Vec::new();
        for ch in (0..nch).rev() {
            r.load_chapter(ch);
            for pg in (0..r.page_count()).rev() {
                plan.push((ch, pg));
            }
        }
        plan.truncate(40);
        let mut jobs: Vec<Option<PageJob>> = Vec::new();
        let mut last_ch = usize::MAX;
        let mut base = String::new();
        let mut view = std::sync::Arc::new(r.view.clone());
        for (i, (ch, pg)) in plan.iter().enumerate() {
            if *ch != last_ch {
                r.load_chapter(*ch);
                base = crate::epub::container::dir_of(
                    r.book
                        .chapters
                        .get(*ch)
                        .map(|c| c.name.as_str())
                        .unwrap_or(""),
                );
                view = std::sync::Arc::new(r.view.clone());
                last_ch = *ch;
            }
            let job = match r.page_frame(*pg) {
                Some((top, range)) => {
                    let (a, b) = match range {
                        Some(v) => v,
                        None => r.layout.visible_range(top, top + r.h),
                    };
                    Some(PageJob {
                        key: (i + 1) as u64,
                        path: r.book.path.clone(),
                        base: base.clone(),
                        chapter: *ch,
                        page: *pg,
                        theme: theme::get(0),
                        width: 900,
                        height: 1300,
                        tw: 1350,
                        th: 1950,
                        scroll: top,
                        scale: 1.5,
                        size: 19.0,
                        view: view.clone(),
                        lines: slice_lines(&r.layout.lines, a, b),
                        pad_x: r.layout.pad_x,
                        highlights: Vec::new(),
                    })
                }
                None => None,
            };
            jobs.push(job);
        }
        let total = jobs.len();
        let mut pf = PagePrefetcher::new(fonts, Arc::new(ImgStore::new()));
        let step = Duration::from_millis(180);
        let start = Instant::now();
        let mut ready_at: Vec<Option<Instant>> = vec![None; total];
        let deadline = |i: usize| start + step * i as u32;
        let drain = |pf: &mut PagePrefetcher, ready_at: &mut Vec<Option<Instant>>| {
            while let Some(d) = pf.take_one() {
                pf.release(d.key);
                let i = (d.key - 1) as usize;
                if i < ready_at.len() && ready_at[i].is_none() {
                    ready_at[i] = Some(Instant::now());
                }
            }
        };
        for i in 0..total {
            // 往回翻时「下一张要显示」的是计划表里紧随其后的页（页号更小）：
            // 窗口照旧向前铺 6 页，方向由计划表本身保证。
            for d in 0..6usize {
                if i + d >= total {
                    break;
                }
                if let Some(job) = jobs[i + d].take() {
                    pf.submit(job, d as u8);
                }
            }
            while Instant::now() < deadline(i) {
                drain(&mut pf, &mut ready_at);
                std::thread::sleep(Duration::from_millis(1));
            }
            drain(&mut pf, &mut ready_at);
        }
        let guard = Instant::now();
        while ready_at.iter().any(|v| v.is_none()) && guard.elapsed() < Duration::from_secs(20) {
            drain(&mut pf, &mut ready_at);
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut late = 0usize;
        let mut worst_late = 0.0f64;
        let mut worst_at = (0usize, 0usize);
        for (i, at) in ready_at.iter().enumerate().skip(1) {
            let (dl, at) = (deadline(i), at.unwrap_or_else(Instant::now));
            if at > dl {
                late += 1;
                let ms = (at - dl).as_secs_f64() * 1000.0;
                if ms > worst_late {
                    worst_late = ms;
                    worst_at = plan[i];
                }
            }
        }
        println!(
            "往回连翻 {} 页（跨 {} 章）：迟到 {late} 页，最坏迟到 {worst_late:.0}ms (ch{} page{})",
            total,
            nch,
            worst_at.0,
            worst_at.1
        );
        assert_eq!(late, 0, "往回连翻仍有页面没赶上：预载没跟上翻页方向");
    }
}