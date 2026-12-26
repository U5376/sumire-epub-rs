//! 邻章后台预载：读章节正文 / 外链 CSS / 图片尺寸并完成排版，结果交给 UI 线程装进
//! `Reader.pre_prev / pre_next`。原先这些工作全在 UI 线程的 `preload_neighbor` 里做，
//! 跨章翻页后空闲帧会连续卡两次（前一章 + 后一章），点按翻页也容易掉帧。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use crate::epub::container::{dir_of, normalize_path, Archive};
use crate::layout::{Layout, LayoutEngine, StyleMap};
use crate::text::{self, ReaderView};

/// 后台章节队列：`prio` 数字越小越先处理（0 = 目录跳转目标章，1 = 普通邻章预载）。
pub struct PreJob {
    pub seq: u64,
    pub prio: u8,
    pub path: PathBuf,
    pub chapter: usize,
    pub chapter_name: String,
    pub dir: String,
    pub sig: u64,
    /// 目录跳转锚点（普通邻章预载为空串）。
    pub anchor: String,
    pub indent: usize,
    pub w: f32,
    pub h: f32,
    pub spacing: f32,
    pub para_gap: f32,
    pub pad_x: f32,
    pub pad_y: f32,
    pub styles: Arc<StyleMap>,
}

pub struct PreDone {
    pub seq: u64,
    pub chapter: usize,
    pub sig: u64,
    pub view: ReaderView,
    pub layout: Layout,
    pub dims: Vec<(String, (f32, f32))>,
    /// 若请求带锚点，这里给出锚点在显示文本里的偏移（找不到为 None）。
    pub anchor_disp: Option<usize>,
}

struct JobShared {
    q: Mutex<Vec<PreJob>>,
    cv: Condvar,
}

pub struct ChapterPrefetcher {
    shared: Arc<JobShared>,
    rx: Receiver<PreDone>,
    next_seq: u64,
    /// 返回书架 / 换书时置位：工作线程丢掉排队中的旧章任务，尽快退出，不再和书架/新书抢 CPU。
    closed: Arc<AtomicBool>,
}

impl Drop for ChapterPrefetcher {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        self.shared.cv.notify_all();
    }
}

impl ChapterPrefetcher {
    pub fn new() -> Self {
        let shared = Arc::new(JobShared {
            q: Mutex::new(Vec::new()),
            cv: Condvar::new(),
        });
        let (tx_done, rx_done) = channel::<PreDone>();
        let closed = Arc::new(AtomicBool::new(false));
        let closed_w = closed.clone();
        let shared_w = shared.clone();
        std::thread::spawn(move || {
            let mut cache: Option<(PathBuf, Archive)> = None;
            loop {
                // 按优先级取任务：目录跳转（prio 0）会插到排队的邻章预载前面。
                let job = {
                    let mut g = match shared_w.q.lock() {
                        Ok(g) => g,
                        Err(e) => e.into_inner(),
                    };
                    loop {
                        if closed_w.load(Ordering::Acquire) {
                            break None;
                        }
                        let pick = g
                            .iter()
                            .enumerate()
                            .min_by_key(|(i, j)| (j.prio, *i))
                            .map(|(i, _)| i);
                        if let Some(i) = pick {
                            break Some(g.remove(i));
                        }
                        g = match shared_w.cv.wait_timeout(g, Duration::from_millis(60)) {
                            Ok((ng, _)) => ng,
                            Err(e) => e.into_inner().0,
                        };
                    }
                };
                let Some(job) = job else { break };
                if closed_w.load(Ordering::Acquire) {
                    break;
                }
                let same = cache.as_ref().is_some_and(|(p, _)| *p == job.path);
                if !same {
                    cache = Archive::open(Path::new(&job.path))
                        .ok()
                        .map(|a| (job.path.clone(), a));
                }
                let Some((_, arc)) = cache.as_ref() else { continue };
                let Some(source) = arc.read_text(&job.chapter_name) else { continue };
                if closed_w.load(Ordering::Acquire) {
                    break;
                }
                let mut css_text = text::css::inline_css(&source);
                for href in text::css::linked_sheets(&source) {
                    let name = normalize_path(&job.dir, &href);
                    if let Some(bytes) = arc.read(&name) {
                        if let Ok(txt) = String::from_utf8(bytes) {
                            css_text.push('\n');
                            css_text.push_str(&txt);
                        }
                    }
                }
                let sheet = text::css::StyleSheet::parse(&css_text);
                let view = text::build_reader_view_with_indent(&source, &sheet, job.indent);
                let mut srcs: Vec<String> = view.images.iter().map(|(_, s)| s.clone()).collect();
                for u in &view.rubies {
                    for s in &u.base_srcs {
                        if !srcs.contains(s) {
                            srcs.push(s.clone());
                        }
                    }
                }
                let mut img_dims: std::collections::HashMap<String, (f32, f32)> =
                    std::collections::HashMap::new();
                const HEAD: u64 = 64 * 1024;
                for src in srcs {
                    if img_dims.contains_key(&src) {
                        continue;
                    }
                    let name = normalize_path(&job.dir, &src);
                    let dims = arc
                        .read_prefix(&name, HEAD)
                        .and_then(dims_of)
                        .or_else(|| arc.read(&name).and_then(dims_of))
                        .map(|(w, h)| (w as f32, h as f32));
                    if let Some(d) = dims {
                        img_dims.insert(src, d);
                    }
                }
                let em = job
                    .styles
                    .get("base")
                    .map(|s| s.ascent.trunc() + s.descent.trunc())
                    .unwrap_or(20.0);
                if closed_w.load(Ordering::Acquire) {
                    break;
                }
                let avail_h = (job.h - 2.0 * job.pad_y).max(1.0);
                let boxes = super::boxes_for(&view, job.w, job.pad_x, avail_h, em, &img_dims);
                let ranges = super::ranges_for(&view);
                let engine = LayoutEngine::from_arc(job.styles);
                let layout = engine.layout(
                    &view.text,
                    &boxes,
                    &ranges,
                    job.w,
                    "base",
                    "rt",
                    super::RUBY_GAP,
                    job.pad_x,
                    job.pad_y,
                    job.spacing,
                    job.para_gap,
                    &view.emph,
                );
                let dims: Vec<(String, (f32, f32))> = img_dims.into_iter().collect();
                // 目录跳转锚点页面偏移在后台一次算好，UI 线程接管后直接翻到该页，
                // 不用再读一遍章节源码。
                let anchor_disp = if job.anchor.trim().is_empty() {
                    None
                } else {
                    let a = job.anchor.trim();
                    super::find_anchor(&source, a).map(|src_off| {
                        let disp = text::bisect_left(&view.src_map, src_off as u32);
                        let last = view.src_map.len().saturating_sub(1);
                        disp.min(last)
                    })
                };
                if tx_done
                    .send(PreDone {
                        seq: job.seq,
                        chapter: job.chapter,
                        sig: job.sig,
                        view,
                        layout,
                        dims,
                        anchor_disp,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            shared,
            rx: rx_done,
            next_seq: 1,
            closed,
        }
    }

    pub fn submit(&mut self, mut job: PreJob) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        job.seq = seq;
        {
            let mut g = match self.shared.q.lock() {
                Ok(g) => g,
                Err(e) => e.into_inner(),
            };
            g.push(job);
        }
        self.shared.cv.notify_one();
        seq
    }

    pub fn try_take(&self) -> Option<PreDone> {
        self.rx.try_recv().ok()
    }
}

fn dims_of(bytes: Vec<u8>) -> Option<(u32, u32)> {
    let rd = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    rd.into_dimensions().ok()
}

/// 给邻居章节拼请求（减少 App 侧重复字段）。
pub fn neighbor_job(
    reader: &super::Reader,
    chapter: usize,
    sig: u64,
) -> Option<PreJob> {
    let ch = reader.book.chapters.get(chapter)?;
    Some(PreJob {
        seq: 0,
        prio: 1,
        path: reader.book.path.clone(),
        chapter,
        chapter_name: ch.name.clone(),
        dir: dir_of(&ch.name),
        sig,
        anchor: String::new(),
        indent: reader.indent,
        w: reader.w,
        h: reader.h,
        spacing: reader.spacing,
        para_gap: reader.para_gap,
        pad_x: reader.pad_x_px(),
        pad_y: reader.pad_y(),
        styles: reader.styles.clone(),
    })
}

/// 目录跳转目标章请求：走最高优先级，结果由 `Reader::adopt_jump` 接管为当前章。
pub fn jump_job(
    reader: &super::Reader,
    chapter: usize,
    sig: u64,
    anchor: &str,
) -> Option<PreJob> {
    let mut job = neighbor_job(reader, chapter, sig)?;
    job.prio = 0;
    job.anchor = anchor.trim().to_string();
    Some(job)
}