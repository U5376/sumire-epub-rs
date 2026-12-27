//! 阅读页：CPU 画布直绘 + 参考阅读器翻页动画（仿真 / 滑动 / 覆盖 / 无）
//! + 顶底栏 + 底部设置面板（覆在页面上） + 目录抽屉 + 选区笔记 + 整屏搜索。

use super::{ease_out, ease_smooth, mark_label_at, page_label, wid, ACCENT};
use crate::app::{App, CanvasPress, DragTurn, NoteEdit, ReleaseAnim, TurnAnim, ZoomView};
use crate::reader::Zone;
use crate::render::theme::Theme;
use crate::render::Frame;
use crate::ui::{Color, Pic, Rect, Style, Ui};
use std::sync::Arc;

#[path = "reader_panels.rs"]
mod panels;

const BAR_TOP_H: f32 = 56.0;
const BAR_PROG_H: f32 = 64.0;
const BAR_TOOL_H: f32 = 76.0;
pub(super) const PANEL_CONTENT_H: f32 = 240.0;
pub(super) const PANEL_TABS_H: f32 = 52.0;
pub(super) const PANEL_PAGES: usize = 3;
pub(crate) const SEEK_BACK_SECS: f64 = 5.0;

/// 底部栏几何：返回 (容器顶 y, 面板已展开高度, 进度行高, 工具栏高)。
pub(super) fn bar_layout(h: f32, pt: f32, slide: f32) -> (f32, f32, f32, f32) {
    let panel = PANEL_CONTENT_H + PANEL_TABS_H;
    let prog = BAR_PROG_H * (1.0 - pt);
    let tool = BAR_TOOL_H * (1.0 - pt);
    let total = tool + prog + panel * pt;
    let base = BAR_PROG_H + BAR_TOOL_H;
    let y_bot = h - total + (1.0 - slide) * base;
    (y_bot, panel * pt, prog, tool)
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// 从当前页画布里裁一块区域做双线性放大，供选字放大镜使用。
/// `cx/cy` 为源图物理像素中心，`zoom` 为相对原尺寸的放大倍数（输出像素步长 = 1/zoom 源像素）。
fn magnifier_pic(src: &Pic, cx: f32, cy: f32, out_w: u32, out_h: u32, zoom: f32) -> Option<Pic> {
    if src.w == 0 || src.h == 0 || out_w == 0 || out_h == 0 {
        return None;
    }
    let sw = src.w as i32;
    let sh = src.h as i32;
    let (ow, oh) = (out_w as usize, out_h as usize);
    let mut data = vec![0u8; ow * oh * 4];
    let zoom = zoom.max(0.25);
    let ox0 = ow as f32 * 0.5;
    let oy0 = oh as f32 * 0.5;
    let stride = sw as usize * 4;
    // x 方向的源列与 8 位定点权重只跟输出列有关，整块预计算一次；
    // 像素内循环改成整数乘加，避免每帧对 4 万多个输出像素逐通道做 f32 双线性。
    let mut xtab: Vec<(usize, usize, u32, u32)> = Vec::with_capacity(ow);
    for ox in 0..ow {
        let u = cx + (ox as f32 + 0.5 - ox0) / zoom - 0.5;
        let x0 = u.floor() as i32;
        let fx = u - x0 as f32;
        let xa = x0.clamp(0, sw - 1) as usize;
        let xb = (x0 + 1).clamp(0, sw - 1) as usize;
        let wx = (fx.clamp(0.0, 1.0) * 256.0).round() as u32;
        xtab.push((xa * 4, xb * 4, 256 - wx, wx));
    }
    for oy in 0..oh {
        let v = cy + (oy as f32 + 0.5 - oy0) / zoom - 0.5;
        let y0 = v.floor() as i32;
        let fy = (v - y0 as f32).clamp(0.0, 1.0);
        let ya = y0.clamp(0, sh - 1) as usize * stride;
        let yb = (y0 + 1).clamp(0, sh - 1) as usize * stride;
        let wy = (fy * 256.0).round() as u32;
        let wy0 = 256 - wy;
        let row = oy * ow * 4;
        for (ox, &(xa4, xb4, wx0, wx)) in xtab.iter().enumerate() {
            let w00 = wx0 * wy0;
            let w01 = wx * wy0;
            let w10 = wx0 * wy;
            let w11 = wx * wy;
            let i00 = ya + xa4;
            let i01 = ya + xb4;
            let i10 = yb + xa4;
            let i11 = yb + xb4;
            let d = row + ox * 4;
            for ch in 0..4 {
                let acc = src.data[i00 + ch] as u32 * w00
                    + src.data[i01 + ch] as u32 * w01
                    + src.data[i10 + ch] as u32 * w10
                    + src.data[i11 + ch] as u32 * w11;
                data[d + ch] = ((acc + 32768) >> 16) as u8;
            }
        }
    }
    Some(Pic::new(out_w, out_h, data))
}

/// 顶底栏自绘图标：0 目录 / 1 书签 / 2 搜索 / 3 置顶 / 4 设置 / 5 太阳 / 6 月牙。
pub(super) fn bar_icon(ui: &mut Ui, kind: usize, cx: f32, cy: f32, color: Color) {
    let lw = 1.7;
    match kind {
        0 => {
            for i in 0..3 {
                let y = cy - 4.0 + i as f32 * 4.0;
                let hw = if i == 2 { 8.0 } else { 7.0 };
                ui.line(cx - hw, y, cx + hw, y, lw, color);
            }
        }
        1 => {
            ui.fill_poly(
                &[
                    (cx - 4.0, cy - 6.0),
                    (cx + 4.0, cy - 6.0),
                    (cx + 4.0, cy + 6.0),
                    (cx, cy + 2.0),
                    (cx - 4.0, cy + 6.0),
                ],
                color,
            );
        }
        2 => {
            ui.stroke_circle(cx - 1.0, cy - 1.0, 4.5, lw, color);
            ui.line(cx + 2.5, cy + 2.5, cx + 6.5, cy + 6.5, lw, color);
        }
        3 => {
            ui.line(cx, cy - 6.0, cx, cy + 2.0, lw, color);
            ui.fill_poly(&[(cx - 4.5, cy - 1.5), (cx + 4.5, cy - 1.5), (cx, cy - 7.0)], color);
            ui.line(cx - 5.5, cy + 6.0, cx + 5.5, cy + 6.0, lw, color);
        }
        5 => {
            ui.stroke_circle(cx, cy, 3.4, lw, color);
            for k in 0..8 {
                let ang = std::f32::consts::FRAC_PI_4 * k as f32;
                let (s, c) = ang.sin_cos();
                ui.line(cx + c * 4.8, cy + s * 4.8, cx + c * 7.2, cy + s * 7.2, lw, color);
            }
        }
        6 => {
            let mut pts = Vec::new();
            for i in 0..=18 {
                let a = 0.7 + (std::f32::consts::TAU - 1.4) * (i as f32 / 18.0);
                pts.push((cx + 6.0 * a.cos(), cy + 6.0 * a.sin()));
            }
            ui.polyline(&pts, lw, color);
        }
        _ => {
            ui.stroke_circle(cx, cy, 3.2, lw, color);
            for k in 0..4 {
                let ang = std::f32::consts::FRAC_PI_2 * k as f32 + std::f32::consts::FRAC_PI_4;
                let (s, c) = ang.sin_cos();
                ui.line(cx + c * 4.6, cy + s * 4.6, cx + c * 7.0, cy + s * 7.0, lw, color);
            }
        }
    }
}
const CANVAS_ID: u64 = 0x00CA_11A5_0000_0001;

fn ui_pos(x: f32, y: f32) -> crate::ui::Pos {
    crate::ui::Pos { x, y }
}
/// 选区手柄命中半径（排版 dp）。
const HANDLE_HIT: f32 = 26.0;
/// 起拖阈值（UI 点）。
const DRAG_START: f32 = 6.0;

// ============================================================================
// 页缓存键 / 任意页渲染（当前章 / 预载邻章共用）
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn page_key_of(
    book_id: &str,
    chapter: usize,
    lines: usize,
    scroll: f32,
    w: f32,
    h: f32,
    pad_x: f32,
    spacing: f32,
    theme_key: u16,
    hl: &[(usize, usize, [u8; 3], u8, bool)],
    scale: f32,
    epoch: u64,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hh = std::collections::hash_map::DefaultHasher::new();
    book_id.hash(&mut hh);
    epoch.hash(&mut hh);
    chapter.hash(&mut hh);
    ((scroll * 4.0) as i64).hash(&mut hh);
    ((w * 2.0) as i64).hash(&mut hh);
    ((h * 2.0) as i64).hash(&mut hh);
    ((pad_x * 1000.0) as i64).hash(&mut hh);
    ((spacing * 100.0) as i64).hash(&mut hh);
    ((scale * 100.0) as i64).hash(&mut hh);
    lines.hash(&mut hh);
    hl.hash(&mut hh);
    theme_key.hash(&mut hh);
    hh.finish().max(1)
}

fn page_key(
    r: &crate::reader::Reader,
    scroll: f32,
    theme_key: u16,
    hl: &[(usize, usize, [u8; 3], u8, bool)],
    scale: f32,
) -> u64 {
    page_key_of(
        &r.book.id,
        r.chapter,
        r.layout.lines.len(),
        scroll,
        r.w,
        r.h,
        r.pad_x_px(),
        r.spacing,
        theme_key,
        hl,
        scale,
        r.typo_epoch(),
    )
}

enum PageSrc {
    Cur,
    Pre(usize),
}

struct ChapterPage {
    ch: usize,
    key: u64,
    top: f32,
    range: Option<(usize, usize)>,
    hl: Vec<(usize, usize, [u8; 3], u8, bool)>,
}

struct NeighborInfo {
    key: u64,
    same_chapter: bool,
    page: usize,
    ch_page: Option<ChapterPage>,
}

/// 1:1 整行拷贝一块位图到 surface（可平移 + 裁剪，`clip` 为物理像素半开区间）。
pub(crate) fn blit_pic(
    dst: &mut crate::platform::cpu::CpuSurface,
    pic: &Pic,
    dx: i32,
    dy: i32,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
) {
    let (sw, sh) = dst.size();
    let (sw, sh) = (sw as i32, sh as i32);
    let x0 = x0.max(0).max(dx);
    let x1 = x1.min(sw).min(dx + pic.w as i32);
    let y0 = y0.max(0).max(dy);
    let y1 = y1.min(sh).min(dy + pic.h as i32);
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let dstride = sw as usize * 4;
    let sstride = pic.w as usize * 4;
    let data = dst.pixels_mut();
    for y in y0..y1 {
        let sy = (y - dy) as usize;
        let a = sy * sstride + (x0 - dx) as usize * 4;
        let b = sy * sstride + (x1 - dx) as usize * 4;
        let o = y as usize * dstride + x0 as usize * 4;
        data[o..o + (x1 - x0) as usize * 4].copy_from_slice(&pic.data[a..b]);
    }
}

/// 把当前版面铺满一帧（无动画）。
fn paint_static(ui: &mut Ui, pic: &Pic, dx: i32, dy: i32) {
    let (w, h) = ui.surface.size();
    blit_pic(ui.surface, pic, dx, dy, 0, w as i32, 0, h as i32);
}

/// 参考阅读器式仿真翻页一帧（手册 §4.2 纵向卷轴剥页）：
/// `dir = +1` 下一页（右侧揭起）/ `-1` 上一页（左侧揭起）；`fold_px` 折线位置，`band_px` 圆柱带宽，
/// `sc` 每 dp 像素数（圆角 8dp、阴影 12dp/6dp 按 dp 换算）。
#[allow(clippy::too_many_arguments)]
fn paint_peel(
    ui: &mut Ui,
    cur: &Pic,
    next: Option<&Pic>,
    dir: i8,
    fold_px: f32,
    band_px: f32,
    sc: f32,
    th: &Theme,
) {
    let bg = Color::rgb(th.bg[0], th.bg[1], th.bg[2]).premul();
    crate::render::peel::draw_peel(
        ui.surface,
        cur,
        next,
        bg,
        dir,
        fold_px,
        band_px,
        8.0 * sc,
        12.0 * sc,
        6.0 * sc,
    );
}

/// 圆柱带宽（px）：`clamp(20 + 0.22·拖动距离dp, 24, 120)dp`（手册 §4.2 实测）。
fn peel_band_px(d_dp: f32, sc: f32) -> f32 {
    crate::render::peel::peel_band_dp(d_dp) * sc
}

/// 一次完整剥页的总行程（dp）：走过屏宽后圆柱带最宽为 120dp，再多走 120dp 让带子彻底离屏。
fn peel_sweep_dp(w: f32) -> f32 {
    w + crate::render::peel::peel_band_dp(w + 120.0)
}

/// 折线位置（px）：下一页从右边界起算向左手方向位移 `fx_dp`（负），上一页从左边界起算（正）。
fn peel_fold_px(w_px: f32, dir: i8, fx_dp: f32, sc: f32) -> f32 {
    if dir > 0 {
        w_px + fx_dp * sc
    } else {
        fx_dp * sc
    }
}

impl App {
    // ---------------- 页缓存 ----------------

    fn cache_pages() -> usize {
        crate::budget::current().page_pages
    }
    fn cache_bytes() -> usize {
        crate::budget::current().page_bytes
    }

    fn release_prefetch_key(&mut self, key: u64) {
        if let Some(p) = &mut self.prefetcher {
            p.release(key);
        }
        if let Some(pos) = self.prefetch_slots.iter().position(|k| *k == key) {
            self.prefetch_slots.remove(pos);
        }
    }

    fn cached_page(&mut self, key: u64) -> Option<Arc<Pic>> {
        let pos = self.page_cache.iter().position(|(k, _)| *k == key)?;
        let (k, p) = self.page_cache.remove(pos);
        let out = p.clone();
        self.page_cache.push((k, p));
        Some(out)
    }

    /// 页缓存未命中时，直接从后台预载的「已完成」队列里按页键取成品：
    /// 翻页动画期间会暂停批量回收（避免整页拷贝抢帧），这时起手 / 落地的邻页
    /// 必须能从成品队列直接拿，不能看不到又同步重画一遍。
    fn cached_or_take(&mut self, key: u64) -> Option<Arc<Pic>> {
        if let Some(p) = self.cached_page(key) {
            return Some(p);
        }
        let d = self.prefetcher.as_ref()?.take_key(key)?;
        self.release_prefetch_key(d.key);
        match d.pic {
            Some(pic) => {
                self.put_cache(d.key, pic.clone());
                Some(pic)
            }
            None => {
                if self.prefetch_fail.len() < 32 {
                    self.prefetch_fail.push(d.key);
                }
                None
            }
        }
    }

    fn put_cache(&mut self, key: u64, pic: Arc<Pic>) {
        if self.page_cache.iter().any(|(k, _)| *k == key) {
            return;
        }
        self.page_cache.push((key, pic));
        self.trim_page_cache();
    }

    /// 按当前内存预算收紧页纹理缓存（切到省内存档位时立即淘汰最旧页）。
    pub fn trim_page_cache(&mut self) {
        let bytes = |p: &Arc<Pic>| p.data.len();
        let mut total: usize = self.page_cache.iter().map(|(_, p)| bytes(p)).sum();
        while self.page_cache.len() > Self::cache_pages()
            || (total > Self::cache_bytes() && self.page_cache.len() > 1)
        {
            let (_, old) = self.page_cache.remove(0);
            total = total.saturating_sub(bytes(&old));
        }
    }

    fn stash_canvas(&mut self) {
        if self.canvas_missing.is_some() || self.canvas_transient {
            return;
        }
        let Some(key) = self.canvas_key else { return };
        if self.page_cache.iter().any(|(k, _)| *k == key) {
            return;
        }
        if let Some(p) = self.canvas.clone() {
            self.put_cache(key, p);
        }
    }

    /// 当前章的本章划线（含已激活的笔记编辑预览色）。
    /// 注意：只有「点已有划线进入编辑」(carried) 才移除 seed 对应的旧线并由预览线替代；
    /// 新选区只是继承重合划线的颜色样式，seed 不能把原划线从画面里抹掉。
    fn hl_ranges(&self, ch: usize) -> Vec<(usize, usize, [u8; 3], u8, bool)> {
        let mut hl = self.notes.ranges(&self.cur_key, ch);
        if let Some(ne) = &self.note_edit {
            // 新选区默认只是选中文字：点了样式（active）之后才画预览划线。
            if ne.ch == ch && ne.active {
                if ne.carried {
                    if let Some((a, b)) = ne.seed {
                        hl.retain(|h| !(h.0 == a && h.1 == b));
                    }
                }
                if ne.b > ne.a {
                    if let Some((pa, pb)) = self.preview_span(ch, ne) {
                        hl.push((pa, pb, ne.color, ne.style, !ne.text.buf.trim().is_empty()));
                    }
                }
            }
        }
        hl
    }

    fn chapter_page_at(&self, target: usize, page: usize, scale: f32) -> Option<ChapterPage> {
        let theme_key = self.settings.theme_key();
        let reader = self.reader.as_ref()?;
        let pad_y = reader.pad_y();
        if target >= reader.book.chapters.len() {
            return None;
        }
        let pre = if target < reader.chapter {
            reader.pre_prev.as_ref()
        } else {
            reader.pre_next.as_ref()
        };
        let p = match pre {
            Some(p) if p.chapter == target => p,
            _ => return None,
        };
        let ranges = p.layout.page_line_ranges(reader.h, pad_y);
        if ranges.is_empty() {
            return None;
        }
        let pg = page.min(ranges.len() - 1);
        let tops = p.layout.page_tops(reader.h, pad_y);
        let top = *tops.get(pg)?;
        let range = ranges
            .get(pg)
            .copied()
            .filter(|(a, b)| b > a)
            .map(|(a, b)| (a, b - 1));
        let hl = self.notes.ranges(&self.cur_key, target);
        let key = page_key_of(
            &reader.book.id,
            target,
            p.layout.lines.len(),
            top,
            reader.w,
            reader.h,
            p.layout.pad_x,
            reader.spacing,
            theme_key,
            &hl,
            scale,
            reader.typo_epoch(),
        );
        Some(ChapterPage {
            ch: target,
            key,
            top,
            range,
            hl,
        })
    }

    fn chapter_page_info(&self, target: usize, last: bool, scale: f32) -> Option<ChapterPage> {
        let reader = self.reader.as_ref()?;
        let pre = if target < reader.chapter {
            reader.pre_prev.as_ref()
        } else {
            reader.pre_next.as_ref()
        };
        let p = match pre {
            Some(p) if p.chapter == target => p,
            _ => return None,
        };
        let ranges = p.layout.page_line_ranges(reader.h, reader.pad_y());
        if ranges.is_empty() {
            return None;
        }
        let pg = if last { ranges.len() - 1 } else { 0 };
        self.chapter_page_at(target, pg, scale)
    }

    fn render_page_raw(
        &mut self,
        src: PageSrc,
        top: f32,
        range: Option<(usize, usize)>,
        hl: &[(usize, usize, [u8; 3], u8, bool)],
        w_dp: f32,
        h_dp: f32,
        scale: f32,
        lazy: bool,
    ) -> Option<Arc<Pic>> {
        let prof = std::env::var_os("SUMIRE_T").is_some();
        let t0 = prof.then(std::time::Instant::now);
        let th = self.settings.theme();
        let reader = self.reader.as_ref()?;
        let renderer = self.renderer.as_mut()?;
        renderer.async_imgs = lazy;
        let book = &reader.book;
        let pm = match src {
            PageSrc::Cur => {
                let ch = reader.chapter;
                let fr = Frame {
                    layout: &*reader.layout,
                    view: &reader.view,
                    theme: th,
                    width: w_dp.max(1.0) as u32,
                    height: h_dp.max(1.0) as u32,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale,
                    highlights: hl,
                };
                renderer.render(&fr, &|s| book.read_relative(ch, s))
            }
            PageSrc::Pre(ch) => {
                let pre = if ch < reader.chapter {
                    reader.pre_prev.as_ref()
                } else {
                    reader.pre_next.as_ref()
                };
                let pre = match pre {
                    Some(p) if p.chapter == ch => p,
                    _ => {
                        renderer.async_imgs = false;
                        return None;
                    }
                };
                let fr = Frame {
                    layout: &*pre.layout,
                    view: &pre.view,
                    theme: th,
                    width: w_dp.max(1.0) as u32,
                    height: h_dp.max(1.0) as u32,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale,
                    highlights: hl,
                };
                renderer.render(&fr, &|s| book.read_relative(ch, s))
            }
        };
        let missed = renderer.take_img_missed();
        renderer.async_imgs = false;
        if missed {
            if let Some(t0) = t0 {
                eprintln!("render_page_raw missed lazy={lazy} {:.1}ms", t0.elapsed().as_secs_f64() * 1000.0);
            }
            return None;
        }
        // 画布尺寸必须和屏幕物理像素严格一致：高分屏下 r.w/r.h 可能是小数，
        // 而 Frame 的 u32 宽高会截断导致渲染图比屏幕少 1px，仿真翻页按比例重采样时正文就会上下跳。
        let tw = ((w_dp.max(1.0) * scale).round()).max(1.0) as u32;
        let th_px = ((h_dp.max(1.0) * scale).round()).max(1.0) as u32;
        let mut pic = Pic::from_pixmap(&pm);
        if pic.w != tw || pic.h != th_px {
            let mut data = vec![0u8; tw as usize * th_px as usize * 4];
            let bg = [th.bg[0], th.bg[1], th.bg[2], 255];
            for px in data.chunks_exact_mut(4) {
                px.copy_from_slice(&bg);
            }
            let cw = pic.w.min(tw) as usize;
            let chh = pic.h.min(th_px) as usize;
            let sw = pic.w as usize;
            let dw = tw as usize;
            for y in 0..chh {
                let so = y * sw * 4;
                let do_ = y * dw * 4;
                data[do_..do_ + cw * 4].copy_from_slice(&pic.data[so..so + cw * 4]);
            }
            pic = Pic::new(tw, th_px, data);
        }
        if let Some(t0) = t0 {
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            if ms > 4.0 {
                let ch = match src {
                    PageSrc::Cur => reader.chapter,
                    PageSrc::Pre(c) => c,
                };
                eprintln!(
                    "render_page_raw ch={ch} ms={ms:.1} lazy={lazy} hl={} range={:?}",
                    hl.len(),
                    range
                );
            }
        }
        Some(Arc::new(pic))
    }

    /// 在「无划线底图」上叠画当前划线与选区：克隆底图像素 + 画矢量线，比重排整页文字快一个量级。
    /// `reuse`：把上一次实时预览画布的像素缓冲原地拿来复用（拖选区手柄 / 切颜色时省一次
    /// 7MB 新分配 + 二次整页拷贝，也避免反复分配释放把堆打碎）。
    fn compose_highlights(
        &mut self,
        base: &Pic,
        hl: &[(usize, usize, [u8; 3], u8, bool)],
        w_dp: f32,
        h_dp: f32,
        scale: f32,
        reuse: bool,
    ) -> Option<Arc<Pic>> {
        let th = self.settings.theme();
        let reader = self.reader.as_ref()?;
        let renderer = self.renderer.as_ref()?;
        let range = reader.page_range();
        let size = tiny_skia::IntSize::from_wh(base.w, base.h)?;
        let fr = Frame {
            layout: &*reader.layout,
            view: &reader.view,
            theme: th,
            width: w_dp.max(1.0) as u32,
            height: h_dp.max(1.0) as u32,
            scroll: reader.scroll,
            selection: None,
            page: range,
            scale,
            highlights: hl,
        };
        if reuse {
            if let Some(arc) = self.canvas.as_mut() {
                if let Some(pic) = Arc::get_mut(arc) {
                    if pic.w == base.w && pic.h == base.h && pic.data.len() == base.data.len() {
                        let mut data = std::mem::take(&mut pic.data);
                        data.copy_from_slice(&base.data);
                        if let Some(pm) = tiny_skia::Pixmap::from_vec(data, size) {
                            return {
                                let mut pm = pm;
                                renderer.draw_highlights(&mut pm, &fr);
                                pic.data = pm.take();
                                Some(arc.clone())
                            };
                        }
                        // 理论上不会走到；恢复缓冲后让下面重新分配。
                        pic.data = base.data.clone();
                        return None;
                    }
                }
            }
        }
        let mut pm = tiny_skia::Pixmap::from_vec(base.data.clone(), size)?;
        renderer.draw_highlights(&mut pm, &fr);
        Some(Arc::new(Pic::from_pixmap_owned(pm)))
    }

    /// 当前页画布：命中缓存直接复用，否则渲染一页（缺图时保留旧画布并等后台图）。
    /// 页面底图（不含划线）单独缓存：划线的颜色 / 样式变化只克隆底图叠加划线，不重画文字。
    pub fn ensure_canvas(&mut self, th: &Theme) -> Option<Arc<Pic>> {
        let scale = self.density.max(0.5);
        let theme_key = self.settings.theme_key();
        let (key, base_key, w_dp, h_dp, w_px, h_px, hl) = {
            let r = self.reader.as_ref()?;
            let hl = self.hl_ranges(r.chapter);
            let key = page_key(r, r.scroll, theme_key, &hl, scale);
            let base_key = page_key(r, r.scroll, theme_key, &[], scale);
            (key, base_key, r.w, r.h, (r.w * scale).round() as u32, (r.h * scale).round() as u32, hl)
        };
        let transient = self.note_edit.is_some();
        if self.canvas_key == Some(key) && self.canvas.is_some() {
            return self.canvas.clone();
        }
        if let Some(p) = self.cached_or_take(key) {
            // 缓存页可能来自预取（带/不带划线）；无划线时它本身就是底图，同步更新 canvas_base，
            // 否则下一页打开划线/笔记浮窗时仍拿上一页的底图去比对、失配后整页重画甚至错位。
            if hl.is_empty() {
                self.canvas_base = Some((base_key, p.clone()));
            } else if self
                .canvas_base
                .as_ref()
                .is_some_and(|(k, _)| *k != base_key)
            {
                self.canvas_base = None;
            }
            self.canvas = Some(p.clone());
            self.canvas_key = Some(key);
            self.canvas_missing = None;
            self.canvas_transient = transient;
            return Some(p);
        }
        // 排版参数刚改、防抖还没生效：先接着显示旧画布，别闪白。
        if self.typo_dirty && self.canvas.is_some() {
            return self.canvas.clone();
        }
        let top = self.reader.as_ref()?.scroll;
        let range = self.reader.as_ref()?.page_range();
        // 1) 取无划线底图（同一页反复切划线颜色 / 样式时直接命中）
        let base: Option<Arc<Pic>> = match &self.canvas_base {
            Some((k, p)) if *k == base_key => Some(p.clone()),
            _ => match self.cached_or_take(base_key) {
                Some(p) => {
                    self.canvas_base = Some((base_key, p.clone()));
                    Some(p)
                }
                None => match self.render_page_raw(PageSrc::Cur, top, range, &[], w_dp, h_dp, scale, false) {
                    Some(p) => {
                        self.canvas_base = Some((base_key, p.clone()));
                        Some(p)
                    }
                    None => None,
                },
            },
        };
        let Some(base) = base else {
            self.canvas_missing = Some(key);
            return if self.canvas.is_some() {
                self.canvas.clone()
            } else {
                Some(Arc::new(Pic::solid(w_px.max(1), h_px.max(1), [th.bg[0], th.bg[1], th.bg[2], 255])))
            };
        };
        // 2) 有划线就叠加到副本上（无划线直接复用底图）
        let pic = if hl.is_empty() {
            base
        } else {
            let reuse = self.canvas_transient && self.canvas.is_some();
            let t_c = std::env::var_os("SUMIRE_T").is_some().then(std::time::Instant::now);
            let p = self.compose_highlights(&base, &hl, w_dp, h_dp, scale, reuse).unwrap_or(base);
            if let Some(t0) = t_c {
                eprintln!(
                    "compose_hl reuse={reuse} hl={} ms={:.2}",
                    hl.len(),
                    t0.elapsed().as_secs_f64() * 1000.0
                );
            }
            p
        };
        // 带实时预览的画布每帧 key 都可能变：不能塞进页缓存，否则会把正常页挤掉。
        if self.canvas_key.is_some() && !self.canvas_transient {
            self.stash_canvas();
        }
        self.canvas = Some(pic.clone());
        self.canvas_key = Some(key);
        self.canvas_transient = transient;
        self.canvas_missing = None;
        Some(pic)
    }

    fn neighbor_info(&self, dir: i8, scale: f32) -> Option<NeighborInfo> {
        let r = self.reader.as_ref()?;
        let theme_key = self.settings.theme_key();
        let hl = self.notes.ranges(&self.cur_key, r.chapter);
        if dir > 0 {
            if r.page + 1 < r.page_count() {
                let (top, _range) = r.page_frame(r.page + 1)?;
                let key = page_key(r, top, theme_key, &hl, scale);
                return Some(NeighborInfo {
                    key,
                    same_chapter: true,
                    page: r.page + 1,
                    ch_page: None,
                });
            }
            let target = r.chapter + 1;
            if target >= r.chapter_count() {
                return None;
            }
            let cp = self.chapter_page_info(target, false, scale)?;
            Some(NeighborInfo {
                key: cp.key,
                same_chapter: false,
                page: 0,
                ch_page: Some(cp),
            })
        } else {
            if r.page > 0 {
                let (top, _range) = r.page_frame(r.page - 1)?;
                let key = page_key(r, top, theme_key, &hl, scale);
                return Some(NeighborInfo {
                    key,
                    same_chapter: true,
                    page: r.page - 1,
                    ch_page: None,
                });
            }
            if r.chapter == 0 {
                return None;
            }
            let target = r.chapter - 1;
            let cp = self.chapter_page_info(target, true, scale)?;
            let pg = cp.range.map(|_| 0usize).unwrap_or(0);
            Some(NeighborInfo {
                key: cp.key,
                same_chapter: false,
                page: pg,
                ch_page: Some(cp),
            })
        }
    }

    /// 邻页位图：先查缓存（预载 / 刚翻过），没有再同步渲染一页，并放进缓存。
    pub(crate) fn ensure_neighbor_pic(&mut self, dir: i8, scale: f32, lazy: bool) -> Option<(u64, Arc<Pic>)> {
        let prof = std::env::var_os("SUMIRE_T").is_some();
        let t0 = prof.then(std::time::Instant::now);
        let mut info = self.neighbor_info(dir, scale);
        if info.is_none() {
            if let Some(r) = &mut self.reader {
                r.preload_neighbor(dir as i32);
            }
            info = self.neighbor_info(dir, scale);
        }
        let info = info?;
        if let Some(p) = self.cached_or_take(info.key) {
            if let Some(t0) = t0 {
                let ms = t0.elapsed().as_secs_f64() * 1000.0;
                if ms > 4.0 {
                    eprintln!("neighbor dir={dir} hit=true same={} {ms:.1}ms", info.same_chapter);
                }
            }
            return Some((info.key, p));
        }
        let pic = if info.same_chapter {
            let (top, range, w_dp, h_dp) = {
                let r = self.reader.as_ref()?;
                let (top, range) = r.page_frame(info.page)?;
                (top, range, r.w, r.h)
            };
            let hl = self.hl_ranges(self.chapter_now());
            self.render_page_raw(PageSrc::Cur, top, range, &hl, w_dp, h_dp, scale, lazy)?
        } else {
            let cp = info.ch_page.as_ref()?;
            match self.render_page_raw(PageSrc::Pre(cp.ch), cp.top, cp.range, &cp.hl, {
                let r = self.reader.as_ref()?;
                r.w
            }, {
                let r = self.reader.as_ref()?;
                r.h
            }, scale, lazy) {
                Some(p) => p,
                None => match self.render_page_raw(PageSrc::Pre(cp.ch), cp.top, cp.range, &cp.hl, {
                    let r = self.reader.as_ref()?;
                    r.w
                }, {
                    let r = self.reader.as_ref()?;
                    r.h
                }, scale, false) {
                    Some(p) => p,
                    None => return None,
                },
            }
        };
        self.put_cache(info.key, pic.clone());
        if let Some(t0) = t0 {
            eprintln!(
                "neighbor dir={dir} hit=false same={} sync {:.1}ms",
                info.same_chapter,
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        Some((info.key, pic))
    }

    /// 只查内存页缓存 / 后台成品队列，不做同步渲染；拖动换向等热路径先用它。
    fn neighbor_take_cached(&mut self, dir: i8, scale: f32) -> (Option<Arc<Pic>>, Option<u64>) {
        match self.neighbor_info(dir, scale) {
            Some(info) => (self.cached_or_take(info.key), Some(info.key)),
            None => (None, None),
        }
    }

    /// 翻页起手 / 拖动换向取邻页：
    /// 1) 内存 / 预载成品命中直接返回；
    /// 2) 这一页正在后台预载时短暂等它画完（条件变量，不空转），避免 UI 再同步画一遍
    ///    ——图片页重复解码+缩放会卡几十毫秒，正是点按起手/换向掉帧的来源；
    /// 3) 没排上或超时才现场渲染兜底（跨章邻章版面未就绪也走这条老路）。
    fn neighbor_wait_pic(&mut self, dir: i8, scale: f32, wait_ms: u64) -> (Option<Arc<Pic>>, Option<u64>) {
        let Some(info) = self.neighbor_info(dir, scale) else {
            return match self.ensure_neighbor_pic(dir, scale, false) {
                Some((k, p)) => (Some(p), Some(k)),
                None => (None, None),
            };
        };
        let key = info.key;
        if let Some(p) = self.cached_or_take(key) {
            return (Some(p), Some(key));
        }
        if wait_ms > 0 && !self.prefetch_fail.contains(&key) {
            if let Some(pf) = self.prefetcher.as_ref() {
                if pf.queued.contains(&key) {
                    if let Some(d) =
                        pf.wait_key(key, std::time::Duration::from_millis(wait_ms))
                    {
                        self.release_prefetch_key(d.key);
                        if let Some(pic) = d.pic {
                            self.put_cache(d.key, pic.clone());
                            return (Some(pic), Some(key));
                        }
                        if self.prefetch_fail.len() < 32 {
                            self.prefetch_fail.push(d.key);
                        }
                    }
                }
            }
        }
        match self.ensure_neighbor_pic(dir, scale, false) {
            Some((k, p)) => (Some(p), Some(k)),
            None => (None, Some(key)),
        }
    }

    /// 页眉 / 页脚切到目标页（章节名 + 全书页码），翻页动画真正开始时才调用。
    fn set_turn_labels(&mut self, dir: i8) {
        if let Some(r) = self.reader.as_mut() {
            let (t, c, tot) = r.neighbor_labels(dir as i32);
            self.nb_lbl = Some((dir, t, page_label(c, tot), false));
        } else {
            self.nb_lbl = None;
        }
    }

    pub(crate) fn chapter_now(&self) -> usize {
        self.reader.as_ref().map(|r| r.chapter).unwrap_or(0)
    }

    fn can_turn(&self, dir: i8) -> bool {
        let Some(r) = self.reader.as_ref() else { return false };
        if dir > 0 {
            r.page + 1 < r.page_count() || r.chapter + 1 < r.chapter_count()
        } else {
            r.page > 0 || r.chapter > 0
        }
    }

    /// 翻页落地：`dir=+1` 下一页（跨章自动进下一章），`-1` 上一页。
    pub fn apply_turn(&mut self, dir: i8) {
        let ok = {
            let Some(r) = &mut self.reader else { return };
            if dir > 0 {
                if r.next_page() {
                    true
                } else if r.chapter + 1 < r.chapter_count() {
                    r.jump_to(r.chapter + 1, 0);
                    true
                } else {
                    false
                }
            } else if r.prev_page() {
                true
            } else if r.chapter > 0 {
                let ch = r.chapter - 1;
                r.jump_to(ch, 0);
                let last = r.page_count().saturating_sub(1);
                r.goto_page(last);
                true
            } else {
                false
            }
        };
        if !ok {
            self.toast(if dir > 0 { "已经是最后一页" } else { "已经是第一页" });
            self.redraw();
            return;
        }
        self.nav_dir = dir;
        self.after_page_change();
    }

    pub(crate) fn after_page_change(&mut self) {
        self.canvas_key = None;
        self.canvas_missing = None;
        self.sel_handle = None;
        self.sel_fixed = None;
        self.long_sel = false;
        if let Some(r) = &mut self.reader {
            r.sel = None;
            r.anchor = None;
        }
        self.persist();
        self.prefetch_last = 0.0;
        // 翻页落地后给「点划线」加一个短冷却（约 0.22s）：连续翻页时手指抖动 / 连点不会误弹划线笔记窗。
        self.turn_tap_guard = self.time + 0.40;
        self.marks_loc.clear();
        // 这里不再 request_redraw：调用点都在本帧 build_ui/ui_tick 内，本帧紧接着就会
        // 画新页；多排一帧会让落地后马上重复上屏一次同画面，随后空等一帧（落地顿挫）。
    }

    fn start_turn(&mut self, dir: i8) -> bool {
        if !self.can_turn(dir) {
            self.toast(if dir > 0 { "已经是最后一页" } else { "已经是第一页" });
            return false;
        }
        if self.settings.anim == 2 {
            self.apply_turn(dir);
            return true;
        }
        // 先把邻页拿到再起动画：第一帧就有东西在动，不会出现空白。
        // 正在后台预载的邻页直接等成品，不再在 UI 线程重复画一遍；拿到后把
        // 动画起点取为「现在」，避免同步/等待耗时吃掉动画前几帧造成顿挫。
        let scale = self.density.max(0.5);
        let (neighbor, neighbor_key) = self.neighbor_wait_pic(dir, scale, 80);
        let t0 = self.time.max(self.now());
        self.time = t0;
        if neighbor.is_some() {
            self.set_turn_labels(dir);
        } else {
            self.nb_lbl = None;
        }
        self.turn = Some(TurnAnim {
            dir,
            t0,
            // 仿真：纵向卷轴剥页 220~250ms ease-out（手册 §4.2 实测）；滑动 0.24s smoothstep
            dur: 0.24,
            neighbor,
            neighbor_key,
            wait_start: t0,
        });
        self.bars_shown = false;
        self.show_panel = false;
        // 立即把下一页之后的一页发给后台（动画期间也喂任务），快速连点不用回退同步现画。
        // 先把旧窗口里还没开工的任务清掉，两条后台线程只留给接下来要翻到的页。
        if let Some(p) = self.prefetcher.as_mut() {
            p.clear_pending();
        }
        self.prefetch_last = 0.0;
        // 注意 1：这里不能把 canvas_key 清空。清空会让下一帧 ensure_canvas 认为当前页没有渲染结果，
        // 在动画第一帧同步整页重绘（数十 ms），造成「点一下先卡一下再开始滑」。
        // 注意 2：这里不要 request_redraw：本帧 paint_pages 就会画动画首帧；再请求一次会让
        // 下一帧几乎零间隔地重复画一遍、随后空等 16ms，起手看起来就是一次掉帧。
        // 后续帧由 needs_frame + about_to_wait 的 60Hz 节拍驱动。
        true
    }

    /// 点按翻页入口（热区左右两侧）。动画进行中再次点击：立刻落地当前页，再从新页起下一段翻页
    /// —— 快速连点每一下都算数、不丢拍（旧实现动画中忽略按压，连点会少翻）。
    fn turn_by_tap(&mut self, dir: i8) {
        if let Some(t) = self.turn.take() {
            let d = t.dir;
            self.apply_turn(d);
        }
        self.start_turn(dir);
    }

    pub(crate) fn toggle_mark_here(&mut self) {
        let Some(r) = self.reader.as_ref() else { return };
        let (s, _) = r.page_offsets();
        let page_lines = r.page_range();
        let ch = r.chapter;
        let key = self.cur_key.clone();
        let hits: Vec<(usize, usize)> = self
            .marks
            .list(&key)
            .iter()
            .filter(|m| {
                m.chapter == ch
                    && page_lines.is_some_and(|(a, b)| {
                        r.layout
                            .line_of_offset(m.offset)
                            .is_some_and(|li| li >= a && li <= b)
                    })
            })
            .map(|m| (m.chapter, m.offset))
            .collect();
        if !hits.is_empty() {
            for (c, o) in hits {
                self.marks.remove(&key, c, o);
            }
            self.toast("已取消书签");
        } else {
            let label = mark_label_at(r, ch, ch, s);
            self.marks.add(&key, ch, s, label);
            self.toast("已添加书签");
        }
        self.redraw();
    }

    // ---------------- 预取 ----------------

    fn submit_page_job(
        &mut self,
        delta: i32,
        prio: u8,
        w_dp: f32,
        h_dp: f32,
        scale: f32,
        theme_key: u16,
    ) -> bool {
        // delta 是「线性翻页步数」：越过章末 / 章首时自动映射到邻章首页 / 末页，
        // 这样章节交界处 ±3 页的窗口也能在后台预渲染，跨章来回翻不再落回 UI 线程现画。
        let (key, chapter, page, top, hl, range, pad_x, path, base, is_cur) = {
            let Some(r) = self.reader.as_ref() else { return false };
            if r.sel.is_some() {
                return false;
            }
            let n = r.page_count() as i32;
            let target = r.page as i32 + delta;
            if target >= 0 && target < n {
                let tp = target as usize;
                let Some((top, range)) = r.page_frame(tp) else { return false };
                let hl = self.notes.ranges(&self.cur_key, r.chapter);
                let key = page_key(r, top, theme_key, &hl, scale);
                let ab = match range {
                    Some(v) => v,
                    None => r.layout.visible_range(top, top + r.h),
                };
                let base = crate::epub::container::dir_of(
                    r.book.chapters.get(r.chapter).map(|c| c.name.as_str()).unwrap_or(""),
                );
                (
                    key,
                    r.chapter,
                    tp,
                    top,
                    hl,
                    ab,
                    r.layout.pad_x,
                    r.book.path.clone(),
                    base,
                    true,
                )
            } else if target >= n {
                let target_ch = r.chapter + 1;
                if target_ch >= r.chapter_count() {
                    return false;
                }
                let next_pg = (target - n) as usize;
                let Some(cp) = self.chapter_page_at(target_ch, next_pg, scale) else { return false };
                let Some(pre) = r.pre_next.as_ref().filter(|p| p.chapter == target_ch) else { return false };
                let ab = match cp.range {
                    Some(v) => v,
                    None => pre.layout.visible_range(cp.top, cp.top + r.h),
                };
                let base = crate::epub::container::dir_of(
                    r.book.chapters.get(target_ch).map(|c| c.name.as_str()).unwrap_or(""),
                );
                (
                    cp.key,
                    target_ch,
                    next_pg,
                    cp.top,
                    cp.hl,
                    ab,
                    pre.layout.pad_x,
                    r.book.path.clone(),
                    base,
                    false,
                )
            } else {
                if r.chapter == 0 {
                    return false;
                }
                let target_ch = r.chapter - 1;
                let Some(pre) = r.pre_prev.as_ref().filter(|p| p.chapter == target_ch) else { return false };
                let total = pre.layout.page_line_ranges(r.h, r.pad_y()).len() as i32;
                let prev_pg = total + target;
                if prev_pg < 0 {
                    return false;
                }
                let prev_pg = prev_pg as usize;
                let Some(cp) = self.chapter_page_at(target_ch, prev_pg, scale) else { return false };
                let ab = match cp.range {
                    Some(v) => v,
                    None => pre.layout.visible_range(cp.top, cp.top + r.h),
                };
                let base = crate::epub::container::dir_of(
                    r.book.chapters.get(target_ch).map(|c| c.name.as_str()).unwrap_or(""),
                );
                (
                    cp.key,
                    target_ch,
                    prev_pg,
                    cp.top,
                    cp.hl,
                    ab,
                    pre.layout.pad_x,
                    r.book.path.clone(),
                    base,
                    false,
                )
            }
        };
        // 先做缓存/队列/失败表检查；已经预取过的页不再克隆整页行文本与高亮列表，
        // 翻页时每个 tick 扫 ±3 窗口只有真正缺的 1~2 页会构造 PageJob。
        if self.page_cache.iter().any(|(k, _)| *k == key) {
            return false;
        }
        if self.prefetcher.as_ref().is_some_and(|p| p.queued.contains(&key)) {
            return false;
        }
        if self.prefetch_fail.contains(&key) {
            return false;
        }
        let lines = {
            let Some(r) = self.reader.as_ref() else { return false };
            if is_cur {
                crate::render::prefetch::slice_lines(&r.layout.lines, range.0, range.1)
            } else {
                let pre = if chapter < r.chapter {
                    r.pre_prev.as_ref()
                } else {
                    r.pre_next.as_ref()
                };
                match pre {
                    Some(p) if p.chapter == chapter => {
                        crate::render::prefetch::slice_lines(&p.layout.lines, range.0, range.1)
                    }
                    _ => return false,
                }
            }
        };
        let view = if is_cur {
            let hit = match &self.prefetch_view {
                Some((c, v)) if *c == chapter => Some(v.clone()),
                _ => None,
            };
            match hit {
                Some(v) => v,
                None => {
                    let Some(r) = self.reader.as_ref() else { return false };
                    let v = Arc::new(r.view.clone());
                    self.prefetch_view = Some((chapter, v.clone()));
                    v
                }
            }
        } else {
            let Some(r) = self.reader.as_ref() else { return false };
            let pre = if chapter < r.chapter {
                r.pre_prev.as_ref()
            } else {
                r.pre_next.as_ref()
            };
            match pre {
                Some(p) if p.chapter == chapter => Arc::new(p.view.clone()),
                _ => return false,
            }
        };
        let job = crate::render::prefetch::PageJob {
            key,
            path,
            base,
            chapter,
            page,
            theme: self.settings.theme(),
            width: w_dp.max(1.0) as u32,
            height: h_dp.max(1.0) as u32,
            tw: ((w_dp.max(1.0) * scale).round()).max(1.0) as u32,
            th: ((h_dp.max(1.0) * scale).round()).max(1.0) as u32,
            scroll: top,
            scale,
            size: self.settings.size,
            view,
            lines,
            pad_x,
            highlights: hl,
        };
        let ok = match &mut self.prefetcher {
            Some(p) => p.submit(job, prio),
            None => false,
        };
        if ok && !self.prefetch_slots.contains(&key) {
            self.prefetch_slots.push(key);
        }
        ok
    }

    pub(crate) fn collect_prefetched(&mut self) {
        // 翻页动画（点击 / 拖动松手补完）期间不做整页成品拷贝与纹理上传：
        // 每张成品要复制一份整屏像素，抢在动画帧里会造成明显掉帧；结果留在后台完成队列，
        // 起手 / 落地真正需要的页由 `cached_or_take` 按页键单独取走，其余等动画结束再收。
        if self.turn.is_some() || self.drag_turn.is_some() {
            return;
        }
        const PER_CALL: usize = 4;
        for _ in 0..PER_CALL {
            let d = match self.prefetcher.as_ref().and_then(|p| p.take_one()) {
                Some(d) => d,
                None => break,
            };
            self.release_prefetch_key(d.key);
            let (ch, pg) = match self.reader.as_ref() {
                Some(r) => (r.chapter, r.page),
                None => break,
            };
            if d.chapter != ch {
                if (d.chapter as i64 - ch as i64).abs() > 1 {
                    continue;
                }
            } else if (d.page as i64 - pg as i64).abs() > 3 {
                // 只收当前 ±3 页窗口内的结果；更早发出的旧窗口结果直接丢弃，
                // 否则会挤占刚铺好的新窗口缓存，来回翻页时命中率反而下降（内容闪一下重画）。
                continue;
            }
            if self.page_cache.iter().any(|(k, _)| *k == d.key) {
                continue;
            }
            match d.pic {
                Some(pic) => {
                    self.put_cache(d.key, pic);
                }
                None => {
                    if self.prefetch_fail.len() < 32 {
                        self.prefetch_fail.push(d.key);
                    }
                }
            }
        }
    }

    /// 接收邻章后台预载结果；签名 / 章节 / 请求序号对不上就丢弃。
    pub fn poll_chapter_preloads(&mut self) -> bool {
        let mut done = Vec::new();
        if let Some(pf) = self.chapter_prefetch.as_ref() {
            while let Some(d) = pf.try_take() {
                done.push(d);
            }
        }
        if done.is_empty() {
            return false;
        }
        let mut adopted = false;
        for d in done {
            // 异步目录 / 书签 / 笔记跳转结果优先：直接接管为当前章并定位。
            if let Some(pj) = self.pending_jump.as_ref().filter(|p| p.seq == d.seq).cloned() {
                let sig_ok = d.sig == pj.sig
                    && d.chapter == pj.chapter
                    && self.reader.as_ref().is_some_and(|r| r.layout_sig() == pj.sig);
                let mut ok = false;
                if sig_ok {
                    if let Some(r) = self.reader.as_mut() {
                        if r.adopt_jump(d) {
                            if let Some(off) = pj.offset {
                                r.jump_to(pj.chapter, off);
                            }
                            ok = true;
                        }
                    }
                }
                if !ok {
                    // 兜底：等待期间排版签名变了（例如刚好改了字号）时回退同步装载，
                    // 避免跳转请求静默丢失。
                    if let Some(r) = self.reader.as_mut() {
                        let anchor = if pj.anchor.is_empty() { None } else { Some(pj.anchor.as_str()) };
                        r.load_chapter_at(pj.chapter, anchor.as_deref());
                        if let Some(off) = pj.offset {
                            if pj.anchor.is_empty() {
                                r.jump_to(pj.chapter, off);
                            }
                        }
                    }
                }
                if !pj.key.is_empty() {
                    self.toc_active_key = Some(pj.key.clone());
                }
                self.pending_jump = None;
                self.after_page_change();
                adopted = true;
                continue;
            }
            let Some(pos) = self.pre_pending.iter().position(|(seq, _, _, _)| *seq == d.seq) else {
                continue;
            };
            let (_, dir, target, sig) = self.pre_pending.remove(pos);
            if target != d.chapter || sig != d.sig {
                continue;
            }
            if let Some(r) = &mut self.reader {
                if r.adopt_preload(d, dir) {
                    adopted = true;
                }
            }
        }
        adopted
    }

    /// 把尚未就绪的邻章排版交给后台线程，UI 线程不再在空闲帧里同步 preload_neighbor。
    fn request_chapter_preload(&mut self, dir: i32) {
        let Some(r) = self.reader.as_ref() else { return };
        let target = r.chapter as i32 + dir;
        if target < 0 || target as usize >= r.book.chapters.len() {
            return;
        }
        let target = target as usize;
        let sig = r.layout_sig();
        if r.neighbor_ready(dir) {
            return;
        }
        if self
            .pre_pending
            .iter()
            .any(|(_, d, t, s)| *d == dir && *t == target && *s == sig)
        {
            return;
        }
        let Some(job) = crate::reader::chprefetch::neighbor_job(r, target, sig) else { return };
        let Some(pf) = self.chapter_prefetch.as_mut() else { return };
        let seq = pf.submit(job);
        if seq != 0 {
            self.pre_pending.push((seq, dir, target, sig));
        }
    }

    /// 空闲帧在后台线程预渲染邻页 + 预载邻章版面（每帧收几张成品）。
    pub fn prefetch_pages(&mut self) {
        if self.reader.is_none() || self.renderer.is_none() {
            return;
        }
        if self.show_search || self.exit_anim.is_some() || !self.reading {
            return;
        }
        // 划线笔记编辑 / 拖选区手柄期间不做邻页预取：预览画布每帧在变，
        // 这时抢后台线程只会让拖动手柄和放大镜掉帧。
        if self.note_edit.is_some() {
            return;
        }
        // 翻页动画期间：不批量收成品（避免抢帧），但继续给后台工作线程喂下一页 / 下两页，
        // 这样快速连点 / 连划时下一拍的邻页已在后台画好，不会在按键那一帧同步现画（卡帧根因）。
        let animating = self.turn.is_some() || self.drag_turn.is_some();
        if !animating {
            self.poll_chapter_preloads();
            // 等待异步跳转目标章期间不继续为旧章预取邻页 / 邻章，把后台线程留给跳转任务。
            if self.pending_jump.is_some() {
                return;
            }
            self.collect_prefetched();
        }
        let now = self.time;
        let gap = if animating { 0.05 } else { 0.08 };
        if now - self.prefetch_last < gap {
            return;
        }
        self.prefetch_last = now;
        if self.typo_dirty || self.canvas_missing.is_some() || self.canvas_key.is_none() {
            return;
        }
        // 清掉换章 / 改排版后已失效的邻章请求记录（结果回来时没有匹配 seq 会直接丢弃）。
        let (cur_ch, cur_sig) = match self.reader.as_ref() {
            Some(r) => (r.chapter as i32, r.layout_sig()),
            None => return,
        };
        self.pre_pending
            .retain(|(_, d, t, s)| *s == cur_sig && cur_ch + *d == *t as i32);
        let (w_dp, h_dp, _ch_page, _ch_count) = match self.reader.as_ref() {
            Some(r) => (r.w, r.h, r.page, r.chapter_count()),
            None => return,
        };
        // 邻章预载改为异步：只发请求，不在 UI 线程里读/解析/排版。
        if !animating {
            self.request_chapter_preload(1);
            self.request_chapter_preload(-1);
        }
        let scale = self.density.max(0.5);
        let theme_key = self.settings.theme_key();
        // 前后各 3 页（当前页 + 6 邻页共 7 页）：桌面默认页缓存 12 页，留出急速来回翻时的旧页余量，
        // 7/8 页刚好挤满时不会互相淘汰导致落页重画闪一下；翻页方向决定优先级，
        // 往回连翻时 -1/-2 先画，不能还让正向 +2 抢在它前面占住工作线程。
        let bias = if let Some(t) = self.turn.as_ref() {
            t.dir
        } else if let Some(d) = self.drag_turn.as_ref() {
            d.dir
        } else {
            self.nav_dir
        };
        let order: [(i32, u8); 6] = if bias < 0 {
            [(-1, 0), (1, 1), (-2, 2), (2, 3), (-3, 4), (3, 5)]
        } else {
            [(1, 0), (-1, 1), (2, 2), (-2, 3), (3, 4), (-3, 5)]
        };
        let jobs: &[(i32, u8)] = if animating { &order[..3] } else { &order[..] };
        for (delta, prio) in jobs.iter().copied() {
            self.submit_page_job(delta, prio, w_dp, h_dp, scale, theme_key);
        }
    }

    // ---------------- 手势 ----------------

    fn reader_gesture(&mut self, inp: &crate::ui::Input, w: f32, h: f32) {
        // 浮层打开时画布不接手势（由浮层自己的遮罩处理）
        // 注意：note_edit 不再一律挡住画布——对照旧 egui 版，浮窗开着时仍可拖动选区手柄 / 拖选
        // （选区存在时），点浮窗内或选区外仍由 draw_note_edit 自己处理（点外自动保存）。
        if self.zoom.is_some()
            || self.settings_open
            || self.show_search
            || self.sidebar
            || self.show_panel
            || self.exit_anim.is_some()
        {
            if self.press.is_some() {
                self.press = None;
                if let Some(r) = &mut self.reader {
                    r.press = None;
                }
            }
            return;
        }
        // 刚点浮窗外把划线笔记提交掉：这一次按压的余下过程都不再落成点击/划词。
        if self.note_closed {
            if inp.down {
                if self.press.is_some() {
                    self.press = None;
                    if let Some(r) = &mut self.reader {
                        r.press = None;
                    }
                }
                return;
            }
            self.note_closed = false;
            return;
        }
        // 弹注浮窗 / 简易笔记弹窗打开时：再点一下任意位置关闭（不翻页、不误触其它手势）
        if self.aside.is_some() || self.note_peek.is_some() {
            if inp.released || inp.press_started {
                self.aside = None;
                self.note_peek = None;
                self.redraw();
            }
            return;
        }
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        let now = self.time;
        let ptr = inp.ptr;
        let down = inp.down;
        let lx = ptr.x * z;
        let ly = ptr.y * z;

        // 上层控件接管了这次按压 → 丢弃画布手势
        if self.press.is_some() && down && inp.active.is_some() && inp.active != Some(CANVAS_ID) {
            self.press = None;
            self.drag_turn = None;
            self.v_drag = None;
            self.drag_down = None;
            self.sel_handle = None;
            self.sel_fixed = None;
            if let Some(r) = &mut self.reader {
                r.press = None;
                r.sel = None;
            }
        }

        // 新按压（翻页动画进行中也接受：动中再点/拖动——热区点击走 turn_by_tap 快速连点，拖动不打断动画）
        if inp.press_started && self.press.is_none() && self.exit_anim.is_none() {
            // 上一次跟手翻页松手补完还在跑（0.22s）就再次按下：快速把旧翻页按阈值落位，
            // 不能让旧 ReleaseAnim 和新手势共用同一个 drag_turn——否则 fx 一帧被拖动写、
            // 一帧被松手动画写，快速连划时会来回闪。
            let mut flushed_drag = false;
            if self.drag_turn.as_ref().is_some_and(|d| d.release.is_some()) {
                if let Some(d) = self.drag_turn.take() {
                    let commit = d.release.as_ref().is_some_and(|r| r.commit);
                    self.nb_lbl = None;
                    if commit {
                        self.apply_turn(d.dir);
                        flushed_drag = true;
                    }
                }
            }
            if self.note_edit.is_some()
                && self.note_rect.is_some_and(|r| r.contains(inp.press_pos))
            {
                // 按在笔记浮窗本体上（按钮 / 标题栏 / 输入区）：画布不接手势。
                return;
            }
            let note_open = self.note_edit.is_some();
            let sel_present = self.reader.as_ref().is_some_and(|r| r.sel.is_some());
            let mut layer = 0u8;
            let mut hl_idx = None;
            let mut zone = 2u8;
            let mut handled = false;
            self.long_sel = false;
            self.drag_down = None;
            self.v_drag = None;
            self.stretch_back = None;
            if sel_present {
                if let Some(r) = self.reader.as_mut() {
                    if let Some(((x0, y0), (x1, y1))) = r.handle_points() {
                        let sy0 = y0 - r.scroll;
                        let sy1 = y1 - r.scroll;
                        let d0 = ((lx - x0).powi(2) + (ly - sy0).powi(2)).sqrt();
                        let d1 = ((lx - x1).powi(2) + (ly - sy1).powi(2)).sqrt();
                        if d0 <= HANDLE_HIT && d0 <= d1 {
                            self.sel_handle = Some(0);
                            self.sel_fixed = r.sel.map(|(_, b)| b);
                            layer = 2;
                            handled = true;
                        } else if d1 <= HANDLE_HIT {
                            self.sel_handle = Some(1);
                            self.sel_fixed = r.sel.map(|(a, _)| a);
                            layer = 2;
                            handled = true;
                        }
                    }
                    if !handled {
                        let (a, b) = r.sel.unwrap_or((0, 0));
                        let off = r.offset_at(lx, ly);
                        if off >= a && off <= b && r.hit_at(lx, ly).is_some() {
                            r.begin_press_select(lx, ly, now);
                            layer = 3;
                            handled = true;
                        } else if note_open {
                            // 笔记浮窗开着且按在选区外：不接画布手势，留给浮窗「点外自动保存」。
                        } else {
                            r.sel = None;
                            r.anchor = None;
                            layer = 5;
                            handled = true;
                        }
                    }
                }
            }
            if !handled {
                if note_open {
                    // 浮窗内 / 浮窗外都交给 draw_note_edit：按钮照常点，点外面自动保存提交。
                    return;
                }
                // 点中弹注锚点 / 链接 / 划线 → 松手时弹注释 / 跳转 / 打开笔记编辑或简易笔记弹窗。
                let ch = self.chapter_now();
                let hl = self.notes.ranges(&self.cur_key, ch);
                let hit_hl: Option<(u8, usize)> = match self.reader.as_ref() {
                    Some(r) => {
                        let ly_s = ly + r.scroll;
                        let mut h: Option<(u8, usize)> = None;
                        // 弹注锚点优先（它与 noteref 同源，通常也带链接，不能被链接抢走）：
                        // 只按锚点自身的矩形命中（`offset_at` 会把行下方留白也映到末行，
                        // 行尾的注标导致下面全都能触发）。
                        if let Some(i) = r.view.noterefs.iter().position(|(a, b, _)| {
                            r.layout.hit_range(*a, *b, lx, ly_s)
                        }) {
                            h = Some((7, i));
                        }
                        if h.is_none() {
                            // 链接（蓝字下划线）：命中范围是文字行矩形
                            for (i, (a, b, _)) in r.view.links.iter().enumerate() {
                                if r.layout.hit_range(*a, *b, lx, ly_s) {
                                    h = Some((6, i));
                                    break;
                                }
                            }
                            // 划线：以画出来的那条线为中心（上下 16px / 左右 8px），不是整行文字都能触发
                            if h.is_none() {
                                for (i, x) in hl.iter().enumerate() {
                                    if r.layout.hit_underline(x.0, x.1, lx, ly_s) {
                                        h = Some((4, i));
                                        break;
                                    }
                                }
                            }
                        }
                        h
                    }
                    None => None,
                };
                if let Some((lay, i)) = hit_hl {
                    layer = lay;
                    hl_idx = Some(i);
                } else if self.bars_shown {
                    // 菜单 / 面板展开时页面区域由 draw_bars 的透明遮罩接管点击，画布不接手势
                    return;
                } else {
                    if let Some(r) = self.reader.as_mut() {
                        r.begin_press(lx, ly, now);
                        zone = match r.zone_at(lx) {
                            Zone::Left => 0,
                            Zone::Right => 1,
                            Zone::Middle => 2,
                        };
                    }
                    layer = 0;
                }
            }
            if flushed_drag && matches!(layer, 0 | 4) {
                // 旧翻页已在这次按下时落位：这次若只是轻点不要再算成翻页/点划线；
                // 若接着拖动仍按 layer 5 正常跟手翻页。
                layer = 5;
                hl_idx = None;
            }
            if layer != 2 {
                self.sel_handle = None;
                self.sel_fixed = None;
            }
            self.press = Some(CanvasPress {
                x0: ptr.x,
                y0: ptr.y,
                t0: now,
                zone,
                layer,
                axis: 0,
                moved: false,
                long_fired: false,
                hl_idx,
            });
        }

        // 按住中
        if down {
            if let Some(p) = self.press.clone() {
                let dx = ptr.x - p.x0;
                let dy = ptr.y - p.y0;
                let dist = (dx * dx + dy * dy).sqrt();
                let dt = now - p.t0;
                let moved = p.moved || dist > 6.0;
                if p.layer == 2 {
                    if dist > 1.5 {
                        if let (Some(r), Some(fixed)) = (self.reader.as_mut(), self.sel_fixed) {
                            r.drag_handle(fixed, lx, ly);
                        }
                        self.sync_note_range();
                    }
                    if let Some(pp) = self.press.as_mut() {
                        pp.moved = moved;
                    }
                    return;
                }
                if p.layer == 3 {
                    // 按住选区时只有真的拖动了才改选区：否则在选区里轻点一下，
                    // 下一帧就会把整段选区裁成「锚点→手指」只剩半截。
                    if dist > 1.5 {
                        if let Some(r) = self.reader.as_mut() {
                            r.drag_to(lx, ly);
                        }
                        self.sync_note_range();
                    }
                    if let Some(pp) = self.press.as_mut() {
                        pp.moved = moved;
                    }
                    return;
                }
                if p.long_fired {
                    if self.long_sel && moved {
                        if let Some(r) = self.reader.as_mut() {
                            r.drag_to(lx, ly);
                        }
                        self.sync_note_range();
                    }
                    return;
                }
                // 长按：图片放大（0.45s 内按排版统一 0.40s 触发）/ 选中段落
                if !moved && dt >= 0.40 && (p.layer == 0 || p.layer == 4) {
                    if p.layer == 0 {
                        let mut fire = false;
                        let mut zoom_src: Option<String> = None;
                        if let Some(r) = self.reader.as_mut() {
                            if let Some((ix, iy)) = r.tick_long_press(now) {
                                fire = true;
                                if let Some(src) = r.image_at(ix, iy) {
                                    zoom_src = Some(src);
                                } else if r.sel.is_some() {
                                    self.long_sel = true;
                                }
                            }
                        }
                        if let Some(src) = zoom_src {
                            self.open_zoom(&src);
                            // 放大视图接管后清掉按压态，松手时不要再落成选区 / 点击（旧 egui 同逻辑）
                            self.press = None;
                            self.long_sel = false;
                            return;
                        }
                        if fire {
                            if let Some(pp) = self.press.as_mut() {
                                pp.long_fired = true;
                            }
                            // 长按已自动选中整段：直接弹出浮动「划线笔记」窗（可再拖手柄微调）
                            if let Some((a, b)) = self.reader.as_ref().and_then(|r| r.sel) {
                                let pos = ui_pos(ptr.x, ptr.y);
                                self.open_note_at(a, b, String::new(), Some(pos), false, None);
                            }                        }
                    }
                    return;
                }
                let mut axis = p.axis;
                // 划线区域（layer 4）也允许拖动翻页：轻点仍是打开划线弹窗，横向/纵向拖动照常翻页 / 上下滑
                if axis == 0 && moved && matches!(p.layer, 0 | 4 | 5) {
                    if dx.abs() > dy.abs() * 1.05 && dx.abs() >= DRAG_START {
                        axis = 1;
                    } else if dy.abs() > dx.abs() * 1.15 && dy.abs() >= DRAG_START {
                        axis = 2;
                    } else if dist >= DRAG_START * 2.0 {
                        axis = 3;
                    }
                }
                if axis == 1 && matches!(p.layer, 0 | 4 | 5) {
                    if self.drag_turn.is_none() {
                        let dir = if dx < 0.0 { 1i8 } else { -1i8 };
                        // 连点 / 快划衔接：上一拍点击动画还没落位就起拖时，先按阈值落位，
                        // 再从新页起手拖动，避免快速连续翻页时第二次拖动被动画挡住。
                        if let Some(t) = self.turn.take() {
                            self.apply_turn(t.dir);
                        }
                        if self.can_turn(dir) {
                            let scale = self.density.max(0.5);
                            // 邻页正在后台画就复用成品，避免起手同步重画一遍卡住手指。
                            let (neighbor, key) = self.neighbor_wait_pic(dir, scale, 40);
                            // 反方向邻页先看内存/已完成队列（不阻塞），拖动中途拖回起点另一侧时直接换向。
                            let (alt, alt_key) = self.neighbor_take_cached(-dir, scale);
                            let nt = self.time.max(self.now());
                            self.time = nt;
                            self.nb_lbl = None;
                            if let Some(p) = self.prefetcher.as_mut() {
                                p.clear_pending();
                            }
                            self.prefetch_last = 0.0;
                            self.drag_turn = Some(DragTurn {
                                dir,
                                fx: 0.0,
                                apex: 0.0,
                                vx: 0.0,
                                vx_t: nt,
                                // 仿真统一为纵向卷轴剥页（贯穿全高的竖直圆柱带，不再分上下角卷边）：
                                // 右→左拖下一页（右侧揭起）、左→右拖上一页（左侧揭起）；触摸点仅作调试记录
                                touch_x: ptr.x,
                                touch_y: ptr.y,
                                is_bottom: false,
                                neighbor,
                                neighbor_key: key,
                                alt,
                                alt_key,
                                switched: false,
                                wait_start: nt,
                                release: None,
                            });
                        }
                        // 当前方向到边（首/末页）时不锁死整次手势：不建 drag_turn，但保持 axis=1，
                        // 手指反向滑到另一侧就能直接拖另一页（旧 egui 每帧按 dx 符号决定方向）。
                    }
                    // 已起拖：手指越过起点另一侧 2dp 就换向（旧 egui FLIP_BACK_SLOP），
                    // 「前一页 / 后一页随便拖」而不需要在边沿松手重来。
                    let want = match self.drag_turn.as_ref() {
                        Some(d) if d.dir > 0 => {
                            if dx > 2.0 { Some(-1i8) } else { None }
                        }
                        Some(d) if d.dir < 0 => {
                            if dx < -2.0 { Some(1i8) } else { None }
                        }
                        Some(_) => None,
                        None => None,
                    };
                    if let Some(want) = want {
                        if self.can_turn(want) {
                            let nt = self.time.max(self.now());
                            self.time = nt;
                            if let Some(d) = self.drag_turn.as_mut() {
                                d.dir = want;
                                std::mem::swap(&mut d.neighbor, &mut d.alt);
                                std::mem::swap(&mut d.neighbor_key, &mut d.alt_key);
                                d.apex = 0.0;
                                d.vx = 0.0;
                                d.switched = true;
                                d.release = None;
                                d.wait_start = nt;
                            }
                            // 下一帧 paint 末尾的 prefetch_pages 会按新方向优先发邻页任务。
                            self.prefetch_last = 0.0;
                            self.nb_lbl = None;
                        }
                    }
                    if let Some(d) = self.drag_turn.as_mut() {
                        let fx = if d.dir > 0 { dx.min(0.0) } else { dx.max(0.0) };
                        let prev = d.fx;
                        d.fx = fx;
                        d.touch_x = ptr.x;
                        d.touch_y = ptr.y;
                        if fx.abs() > d.apex.abs() {
                            d.apex = fx;
                        }
                        let dtf = (now - p.t0).max(0.016) as f32;
                        let inst = (fx - prev) / dtf;
                        d.vx = d.vx * 0.55 + inst * 0.45;
                        d.vx_t = now;
                    }
                } else if axis == 2 && matches!(p.layer, 0 | 4 | 5) {
                    if dy < 0.0 && self.settings.swipe_back && self.drag_turn.is_none() {
                        // 上拉过伸：从下拉切换过来时清掉 drag_down，模式无缝切换
                        self.v_drag = Some(dy);
                        self.drag_down = None;
                        self.bars_shown = false;
                    } else if dy > 0.0 && self.drag_turn.is_none() {
                        // 下拉手势：显示「添加 / 取消书签」提示，松手才落书签；从上拉切回来同样无缝
                        self.drag_down = Some(dy);
                        self.v_drag = None;
                        self.bars_shown = false;
                    } else if dy == 0.0 && self.drag_turn.is_none() {
                        self.drag_down = None;
                        self.v_drag = None;
                    }
                }
                if let Some(pp) = self.press.as_mut() {
                    pp.moved = moved;
                    pp.axis = axis;
                }
            }
            return;
        }

        // 抬指
        if inp.released {
            if let Some(p) = self.press.take() {
                let dx = ptr.x - p.x0;
                let dy = ptr.y - p.y0;
                match p.layer {
                    2 => {
                        self.sel_handle = None;
                        self.sel_fixed = None;
                    }
                    3 => {}
                    // 点划线：点笔记小标记 → 简易笔记弹窗（note_peek）；点划线本体 → 编辑浮窗；
                    // 在划线上拖动则按翻页 / 上下滑手势处理（不再被划线吞掉）。
                    4 => {
                        if !p.moved {
                            // 翻页刚落地的一小段时间内忽略点划线，防误触弹窗
                            if now >= self.turn_tap_guard {
                                if let Some(i) = p.hl_idx {
                                    let z = self.settings.ui_scale.clamp(0.5, 3.0);
                                    let ly_s = ly + self.reader.as_ref().map(|r| r.scroll).unwrap_or(0.0);
                                    self.hl_tap(i, lx, ly_s, z);
                                }
                            }
                        } else {
                            self.settle_canvas_drags(p, dx, dy, w, h, now);
                        }
                    }
                    // 点链接：跳转并在底部弹出章节 / 页码提示（带返回按钮，5 秒后自动消失）
                    6 => {
                        if !p.moved {
                            if let Some(i) = p.hl_idx {
                                self.follow_link(i);
                            }
                        }
                    }
                    // 点弹注锚点：弹出注释正文浮窗（不按链接跳转）
                    7 => {
                        if !p.moved {
                            if let Some(i) = p.hl_idx {
                                let text = self
                                    .reader
                                    .as_ref()
                                    .and_then(|r| r.view.noterefs.get(i))
                                    .map(|(_, _, t)| t.clone());
                                if let Some(text) = text {
                                    self.aside = Some((text, now, ui_pos(ptr.x, ptr.y)));
                                    self.redraw();
                                }
                            }
                        }
                    }
                    // 点选区外：选区已在按下时清掉；拖动（翻页 / 下拉书签 / 上滑返回）照常，轻点不翻页
                    5 => {
                        self.settle_canvas_drags(p, dx, dy, w, h, now);
                    }
                    _ => {
                        let (tap_ok, zone) = (p.axis == 0 && !p.moved, p.zone);
                        if self.long_sel {
                            self.long_sel = false;
                        } else if !self.settle_canvas_drags(p, dx, dy, w, h, now) && tap_ok {
                            self.canvas_tap(zone, inp.tap_count, lx, ly);
                        }
                    }
                }
                if let Some(r) = &mut self.reader {
                    r.press = None;
                }
            }
        }
    }

    /// 抬指时结算拖动类手势（跟手翻页 / 上滑返回 / 下拉书签）。返回是否有手势被消费。
    fn settle_canvas_drags(&mut self, p: CanvasPress, dx: f32, dy: f32, w: f32, h: f32, now: f64) -> bool {
        if let Some(mut d) = self.drag_turn.take() {
            let w = w.max(1.0);
            if d.neighbor.is_none() {
                // 换向后另一方向还没就绪：松手补完前再取一次（优先后台成品），保证补完动画不空页。
                let nt = self.time.max(self.now());
                self.time = nt;
                let scale = self.density.max(0.5);
                let (n, k) = self.neighbor_wait_pic(d.dir, scale, 50);
                if n.is_some() {
                    d.neighbor = n;
                    d.neighbor_key = k;
                }
            }
            let dist = d.fx.abs();
            // 一旦页面已经跟手出动画，松手就翻页（只有明显回拉超过 50dp 才取消）。
            // 微微滑动（过了起拖阈值）松手即完成翻页；滑动 / 仿真统一这条手感。
            // 换向后刚过起点就松手不算翻页（避免指头稍微越界就误翻反方向）。
            let pulled_back = d.apex.abs() - dist > 50.0;
            let commit = !pulled_back && dist > 0.5 && (!d.switched || dist >= 8.0);
            let _ = w;
            let pr = (dist / w).clamp(0.0, 1.0);
            // 仿真（纵向卷轴剥页）：完成时折线继续加速滑出屏外，终点 = 位移 ±(屏宽 + 末端带宽)；
            // 回弹/完成都是 220ms ease-out cubic（手册实测 200~250ms）。滑动 / 覆盖沿用原来的短时长。
            let peel = self.settings.anim == 1;
            let to = if commit {
                // 位移方向与拖动一致：下一页（dir=+1）为负（向左滑出），上一页为正。
                // （滑动 / 覆盖终点 = ∓屏宽；仿真终点 = ∓(屏宽 + 末端带宽)，圆柱带彻底离屏）
                let reach = if peel { peel_sweep_dp(w) } else { w };
                -(d.dir as f32) * reach
            } else {
                0.0
            };
            let dur = if peel {
                0.22
            } else if commit {
                // 滑动：多给几帧（0.18~0.30s），避免快甩时短时长只有 5~6 帧看起来像跳页。
                0.18 + 0.12 * (1.0 - pr) as f64
            } else {
                0.18
            };
            // 松手初速度（停手后指数衰减），Hermite 补完曲线起点速度与手指连续。
            let age = (now - d.vx_t).max(0.0) as f32;
            let vx = d.vx * (-age / 0.06).exp();
            let span = to - d.fx;
            let v0 = if vx * span > 0.0 {
                let vmax = 3.0 * span.abs() / dur as f32;
                vx.signum() * vx.abs().min(vmax)
            } else {
                0.0
            };
            d.release = Some(ReleaseAnim { t0: now, from: d.fx, to, commit, dur, v0 });
            if self.settings.anim == 2 {
                if commit {
                    self.apply_turn(d.dir);
                }
            } else {
                if commit {
                    // 松手确认翻页的瞬间就把页眉/页脚切到目标页（页码 + 章节名即时刷新）
                    if let Some(r) = self.reader.as_mut() {
                        let (t, c, tot) = r.neighbor_labels(d.dir as i32);
                        self.nb_lbl = Some((d.dir, t, page_label(c, tot), false));
                    }
                } else {
                    self.nb_lbl = None;
                }
                self.drag_turn = Some(d);
            }
            return true;
        }
        if let Some(vy) = self.v_drag.take() {
            if dy < -(h * 0.20) && p.axis == 2 {
                self.exit_anim = Some((now, vy));
            } else if vy.abs() > 1.0 {
                // 未达返回阈值：页面回弹到原位
                self.stretch_back = Some((-1, now, vy));
            }
            return true;
        }
        if let Some(dd) = self.drag_down.take() {
            if dd > 36.0 && dd > dx.abs() * 1.6 {
                self.toggle_mark_here();
            }
            if dd.abs() > 1.0 {
                // 下拉过伸回弹
                self.stretch_back = Some((1, now, dd));
            }
            return true;
        }
        false
    }

    /// 画布轻点（`_tap_count` 不再参与判定：双击/三击选词选段已按用户要求禁用，划线与选词只走长按）。
    fn canvas_tap(&mut self, zone: u8, _tap_count: u8, _lx: f32, _ly: f32) {
        if self.aside.is_some() {
            self.aside = None;
            return;
        }
        match zone {
            0 => {
                self.turn_by_tap(-1);
            }
            1 => {
                self.turn_by_tap(1);
            }
            _ => {
                self.bars_shown = !self.bars_shown;
                self.panel_t = 0.0;
                self.show_panel = false;
                if self.bars_shown {
                    self.bars_t = self.bars_t.max(0.02);
                }
            }
        }
    }

    // ---------------- 画布绘制 ----------------

    fn paint_pages(&mut self, ui: &mut Ui, th: &Theme) {
        let (sw, sh) = ui.surface.size();
        let (w_px, h_px) = (sw as i32, sh as i32);
        let bg = Color::rgb(th.bg[0], th.bg[1], th.bg[2]);
        // 纵向过伸区域：偏黑的灰（不是深黑，也不是浅灰），上下两种手势共用同一底色，切换时无跳色
        let over_bg = Color::rgb(0x38, 0x38, 0x3C);
        // 纵向拖动：整页平移过伸
        if let Some((t0, from)) = self.exit_anim {
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), over_bg);
            if let Some(c) = self.canvas.clone() {
                let p = ((self.time - t0) / 0.22).clamp(0.0, 1.0) as f32;
                let dy_ui = from + (-ui.h - from) * ease_out(p);
                paint_static(ui, &c, 0, (dy_ui * ui.scale).round() as i32);
            }
            return;
        }
        if let Some(dy) = self.v_drag {
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), over_bg);
            if let Some(c) = self.canvas.clone() {
                paint_static(ui, &c, 0, (dy * ui.scale).round() as i32);
            }
            return;
        }
        if let Some(dy) = self.drag_down {
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), over_bg);
            if let Some(c) = self.canvas.clone() {
                paint_static(ui, &c, 0, (dy * ui.scale).round() as i32);
            }
            return;
        }
        let Some(cur) = self.canvas.clone() else {
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), bg);
            return;
        };
        // 点按翻页动画
        if self.turn.is_some() {
            let now = self.time;
            let scale = self.density.max(0.5);
            let miss = self
                .turn
                .as_ref()
                .map(|t| (t.dir, t.neighbor_key, t.wait_start, t.neighbor.is_none()));
            if let Some((dir, key, wait_start, true)) = miss {
                let mut got: Option<(u64, Arc<Pic>)> = None;
                if let Some(k) = key {
                    if let Some(p) = self.cached_or_take(k) {
                        got = Some((k, p));
                    }
                }
                let failed = key.is_some_and(|k| self.prefetch_fail.contains(&k));
                let timed_out = now - wait_start >= 0.12;
                if got.is_none() && (timed_out || failed) {
                    if let Some((k, p)) = self.ensure_neighbor_pic(dir, scale, false) {
                        got = Some((k, p));
                    }
                }
                match got {
                    Some((k, p)) => {
                        if let Some(t) = self.turn.as_mut() {
                            t.neighbor = Some(p);
                            t.neighbor_key = Some(k);
                            // 邻页到位才真正开始计时：此前一直停在静页，不会出现半截动画/回抖。
                            t.t0 = now;
                            t.wait_start = now;
                        }
                        self.set_turn_labels(dir);
                    }
                    None => {
                        if timed_out {
                            // 同步兜底也拿不到：取消这次翻页，保持当前页不动。
                            self.turn = None;
                            self.nb_lbl = None;
                        }
                        paint_static(ui, &cur, 0, 0);
                        return;
                    }
                }
            }
            let t = self.turn.as_ref().unwrap();
            let p = ((now - t.t0) / t.dur).clamp(0.0, 1.0) as f32;
            let dir = t.dir;
            let anim = self.settings.anim;
            // 点按翻页从静止开始，统一用 smoothstep：起步/落地都有缓冲，不会像 ease-out 那样首帧就跳 20% 屏宽。
            // 跟手拖动的松手补完仍用 ease-out（延续手指甩出的末速度）。
            let e = ease_smooth(p);
            if anim == 0 {
                // 滑动：两页一起横移；两张整页正好铺满屏幕，不再额外整屏填底色（省一屏内存写）
                let shift = (e * w_px as f32).round() as i32;
                if dir > 0 {
                    if let Some(n) = t.neighbor.as_deref() {
                        blit_pic(ui.surface, n, w_px - shift, 0, 0, w_px, 0, h_px);
                    }
                    blit_pic(ui.surface, &cur, -shift, 0, 0, w_px, 0, h_px);
                } else {
                    if let Some(n) = t.neighbor.as_deref() {
                        blit_pic(ui.surface, n, -w_px + shift, 0, 0, w_px, 0, h_px);
                    }
                    blit_pic(ui.surface, &cur, shift, 0, 0, w_px, 0, h_px);
                }
            } else {
                // 仿真：纵向卷轴剥页。折线从起揭边（下一页=右边界、上一页=左边界）以 ease-out cubic
                // 扫到屏幕外 `屏宽+末端带宽`，圆柱带贯穿全高、宽度随行程增长（手册 §4.2）。
                let sc = ui.scale.max(0.1);
                let sweep = peel_sweep_dp(ui.w);
                let d_dp = e * sweep;
                let fx_dp = if dir > 0 { -d_dp } else { d_dp };
                let fold_px = peel_fold_px(w_px as f32, dir, fx_dp, sc);
                let band_px = peel_band_px(d_dp, sc);
                paint_peel(ui, &cur, t.neighbor.as_deref(), dir, fold_px, band_px, sc, th);
            }
            return;
        }
        // 跟手翻页
        if self.drag_turn.is_some() {
            let now = self.time;
            let scale = self.density.max(0.5);
            let miss = self
                .drag_turn
                .as_ref()
                .map(|d| (d.dir, d.neighbor_key, d.wait_start, d.neighbor.is_none()));
            if let Some((dir, key, wait_start, true)) = miss {
                let mut got: Option<(u64, Arc<Pic>)> = None;
                if let Some(k) = key {
                    if let Some(p) = self.cached_or_take(k) {
                        got = Some((k, p));
                    }
                }
                let failed = key.is_some_and(|k| self.prefetch_fail.contains(&k));
                let timed_out = now - wait_start >= 0.10;
                if got.is_none() && (timed_out || failed) {
                    if let Some((k, p)) = self.ensure_neighbor_pic(dir, scale, false) {
                        got = Some((k, p));
                    }
                }
                if let Some((k, p)) = got {
                    if let Some(d) = self.drag_turn.as_mut() {
                        d.neighbor = Some(p);
                        d.neighbor_key = Some(k);
                    }
                }
            }
        }
        if let Some(d) = self.drag_turn.as_ref() {
            // 换向后另一方向邻页还在后台画：先保持当前页不动（不闪白页），到位后按当前手指位移继续跟手。
            if d.neighbor.is_none() {
                paint_static(ui, &cur, 0, 0);
                return;
            }
            let fx_px = (d.fx * ui.scale).round() as i32;
            let peeled = fx_px.abs().min(w_px);
            let anim = self.settings.anim;
            if anim == 1 {
                // 仿真（参考阅读器纵向卷轴剥页）：折线 1:1 跟手——下一页从右边界向左（fx<0），
                // 上一页从左边界向右（fx>0）；带宽 clamp(20+0.22·拖动距离, 24, 120)dp；
                // 松手后 d.fx 由 ui_tick 按 ease-out 补完到屏外（±(w+带宽)）或回弹到 0。
                let sc = ui.scale.max(0.1);
                let fold_px = peel_fold_px(w_px as f32, d.dir, d.fx, sc);
                let band_px = peel_band_px(d.fx.abs(), sc);
                paint_peel(ui, &cur, d.neighbor.as_deref(), d.dir, fold_px, band_px, sc, th);
            } else {
                // 滑动：两张整页铺满屏幕，无需先整屏填底色
                if d.dir > 0 {
                    if let Some(n) = d.neighbor.as_deref() {
                        blit_pic(ui.surface, n, w_px - peeled, 0, 0, w_px, 0, h_px);
                    }
                    blit_pic(ui.surface, &cur, -peeled, 0, 0, w_px, 0, h_px);
                } else {
                    if let Some(n) = d.neighbor.as_deref() {
                        blit_pic(ui.surface, n, -w_px + peeled, 0, 0, w_px, 0, h_px);
                    }
                    blit_pic(ui.surface, &cur, peeled, 0, 0, w_px, 0, h_px);
                }
            }
            return;
        }
        // 静止页
        paint_static(ui, &cur, 0, 0);
    }

fn draw_page_text(&mut self, ui: &mut Ui, th: &Theme) {
        let w = ui.w;
        let h = ui.h;
        if self.exit_anim.is_some() || self.v_drag.is_some() || self.drag_down.is_some() {
            return;
        }
        if self.turn.is_none() && self.drag_turn.is_none() {
            self.nb_lbl = None;
        }
        let key = self.cur_key.clone();
        let marks = self.marks.list(&key).to_vec();
        let (mut title0, mut pages0, marked0) = {
            let Some(r) = self.reader.as_mut() else { return };
            // 页眉章节名直接取章节标题：目录条目为空标题时就显示空白，不拿书名顶替。
            let t = r.chapter_title().to_string();
            let (cur, total) = r.book_page();
            let marked = r.page_marked(&marks);
            (t, page_label(cur, total), marked)
        };
        // 翻页动画进行中：页眉/页脚已切到目标页（start_turn / 松手确认时算好），页码标题即时更新不滞后
        if (self.turn.is_some() || self.drag_turn.is_some()) && self.nb_lbl.is_some() {
            if let Some((_, t, p, _)) = &self.nb_lbl {
                title0 = t.clone();
                pages0 = p.clone();
            }
        }
        let ink = Color::rgb(th.rt_fg[0], th.rt_fg[1], th.rt_fg[2]);
        // 页脚始终沿用纸面文字色：底栏展开时会被深灰底盖住，不需要提前切成白色，
        // 否则栏体滑出的一瞬间纸面页脚会闪成白字。
        let foot_col = ink;
        // 上下边距被压进文字带时页眉页脚跟着淡出（菜单展开时不淡出）
        let bars_hidden = !self.bars_shown && self.bars_t <= 0.02;
        let band_k = if bars_hidden {
            let py = self.reader.as_ref().map(|r| r.pad_y()).unwrap_or(24.0);
            ((py - 18.0) / 6.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let pad_x = crate::reader::HEAD_PAD;
        // 页脚右：时间 | 电量（状态信息钉在右角，桌面 / 安卓同一口径）
        let (clock, bat) = crate::platform::status::info();
        let right = match (clock.is_empty(), bat) {
            (false, Some(b)) => format!("{clock} | {b}"),
            (false, None) => clock,
            _ => String::new(),
        };
        // 画某一页的页眉 / 页脚 / 书签缎带：整组随纸面水平偏移 dx，clip 限定可见区域。
        // 翻页动画期间把「静态侧」与「揭开侧」各画各自那一页的页眉页脚，全程不消失、不换字、不闪烁。
        let draw_one = |ui: &mut Ui, dx: f32, clip: Option<Rect>, title: &str, pages: &str, marked: bool| {
            if let Some(c) = clip {
                if c.w <= 0.5 {
                    return;
                }
                ui.push_clip(c);
            }
            if bars_hidden && band_k > 0.01 {
                let shown = ui.fit_text(title, (w - 2.0 * pad_x).max(60.0), 13.0, false);
                ui.text_left(&shown, pad_x + dx, 11.0, 13.0, ink.fade(band_k), false);
            }
            if band_k > 0.01 {
                ui.text_left(pages, pad_x + dx, h - 12.0, 10.5, foot_col.fade(band_k), false);
                if !right.is_empty() {
                    ui.text_right(&right, w - pad_x + dx, h - 12.0, 10.5, foot_col.fade(band_k), false);
                }
            }
            if marked {
                let x1 = w - pad_x + dx;
                let x0 = x1 - 13.0;
                let (y0, y1) = (0.0f32, 24.0f32);
                let mx = (x0 + x1) * 0.5;
                let red = Color::rgb(214, 48, 49);
                ui.fill_poly(&[(x0, y0), (x1, y0), (x1, y1), (mx, y1 - 7.0), (x0, y1)], red);
            }
            if clip.is_some() {
                ui.pop_clip();
            }
        };
        let full = Rect::new(0.0, 0.0, w, h);
        // 翻页动画（滑动 / 仿真）期间：页眉、页脚、书签缎带固定按当前页画一次，不随纸面横移、也不跟着
        // 卷轴裁剪切换（避免重影与闪烁）；落页后 `apply_turn` 刷新为新页页眉页脚。
        let _ = self.settings.anim;
        draw_one(ui, 0.0, Some(full), &title0, &pages0, marked0);
    }

    /// 选区底色（画在正文下面一层；手柄与放大镜见 `draw_selection_overlay`，最后画在最上层）。
    fn draw_selection(&mut self, ui: &mut Ui, th: &Theme, _st: &Style) {
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        let Some(r) = self.reader.as_ref() else { return };
        let Some((a, b)) = r.sel else { return };
        let sel_col = Color::rgba(0x65, 0xA7, 0xFF, if th.dark { 96 } else { 72 });
        let rects = r.layout.rects_for_range(a, b);
        for rc in &rects {
            let ur = Rect::new(rc.0 / z, (rc.1 - r.scroll) / z, rc.2 / z, rc.3 / z);
            if ur.bottom() < 0.0 || ur.y > ui.h {
                continue;
            }
            ui.fill_rect(ur, sel_col);
        }
    }

    /// 选区手柄 + 拖动时的放大镜（对照旧 egui 版）：手柄画在浮窗之上，放大镜里是
    /// 当前页面的实际像素（2.2 倍）并带居中竖线，而不是只把单个字放大成气泡。
    pub(super) fn draw_selection_overlay(&mut self, ui: &mut Ui, _th: &Theme) {
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        let Some(r) = self.reader.as_ref() else { return };
        if r.sel.is_none() {
            return;
        }
        let Some(((x0, y0), (x1, y1))) = r.handle_points() else { return };
        let p0 = (x0 / z, (y0 - r.scroll) / z);
        let p1 = (x1 / z, (y1 - r.scroll) / z);
        // 手柄：白色圆环 + 主题蓝圆心 + 向上小竖线（旧版样式）。
        for (i, (hx, hy)) in [p0, p1].iter().enumerate() {
            let active = self.sel_handle == Some(i as u8);
            ui.line(*hx, *hy - 9.5, *hx, *hy, 1.8, ACCENT);
            ui.fill_circle(*hx, *hy, 7.4, Color::white());
            ui.fill_circle(*hx, *hy, if active { 6.2 } else { 5.6 }, ACCENT);
        }
        // 拖动放大镜：手柄上方显示 2.2 倍局部画面 + 居中竖线。
        let Some(h) = self.sel_handle else { return };
        let (hx, hy) = if h == 0 { p0 } else { p1 };
        const MW: f32 = 150.0;
        const MH: f32 = 58.0;
        const MZ: f32 = 2.2;
        let s = ui.scale.max(0.1);
        let dx = (hx - MW * 0.5).clamp(4.0, (ui.w - MW - 4.0).max(4.0));
        let dy = (hy - MH - 20.0).clamp(4.0, (ui.h - MH - 4.0).max(4.0));
        let out_w = (MW * s).round().max(1.0) as u32;
        let out_h = (MH * s).round().max(1.0) as u32;
        if let Some(src) = self.canvas.clone() {
            if let Some(mag) = magnifier_pic(&src, hx * s, (hy - MH * 0.12) * s, out_w, out_h, MZ) {
                ui.draw_pic(&mag, Rect::new(dx, dy, MW, MH), 12.0, 1.0);
            }
        }
        let cx = dx + MW * 0.5;
        ui.line(cx, dy + 7.0, cx, dy + MH - 7.0, 1.6, ACCENT);
        let r = Rect::new(dx, dy, MW, MH);
        ui.stroke_round_rect(Rect::new(r.x - 1.2, r.y - 1.2, r.w + 2.4, r.h + 2.4), 13.2, 2.2, Color::white());
        ui.stroke_round_rect(Rect::new(r.x - 2.4, r.y - 2.4, r.w + 4.8, r.h + 4.8), 14.4, 1.2, Color::rgba(0, 0, 0, 90));
        ui.stroke_round_rect(r, 12.0, 1.0, Color::rgba(0, 0, 0, 70));
    }

    /// 点中已有划线：点笔记小标记 → 简易笔记弹窗（note_peek）；点划线本体 → 编辑浮窗。
    fn hl_tap(&mut self, idx: usize, lx: f32, ly_s: f32, z: f32) {
        let ch = self.chapter_now();
        let hl = self.notes.ranges(&self.cur_key, ch);
        let Some(&(a, b, _, _, has_note)) = hl.get(idx) else { return };
        let badge = self.reader.as_ref().and_then(|r| crate::render::note_badge_rect(&r.layout, a, b));
        let on_badge = has_note
            && badge.is_some_and(|(bx, by, bw, bh)| {
                lx >= bx - 6.0 && lx <= bx + bw + 6.0 && ly_s >= by - 6.0 && ly_s <= by + bh + 6.0
            });
        let scroll = self.reader.as_ref().map(|r| r.scroll).unwrap_or(0.0);
        let pos = ui_pos(lx / z, (ly_s - scroll) / z);
        if on_badge {
            let note = self
                .notes
                .list(&self.cur_key)
                .iter()
                .find(|h| h.chapter == ch && h.start == a && h.end == b)
                .map(|h| h.note.clone())
                .unwrap_or_default();
            self.note_peek = Some((a, b, note, pos));
            self.bars_shown = false;
            self.show_panel = false;
            self.redraw();
        } else {
            self.note_peek = None;
            self.open_note_edit_for_hl(idx, Some(pos));
        }
    }

    /// 链接跳转：内链跳到目标章节（可带 #锚点）；跳转后底部弹出「章节 + 页码 + 返回」浮窗，
    /// 5 秒后自动消失（见 `SEEK_BACK_SECS`），点返回回到跳转前的位置。
    fn follow_link(&mut self, idx: usize) {
        let Some((href, cur_ch, cur_pg)) = self.reader.as_ref().and_then(|r| {
            r.view.links.get(idx).map(|(_, _, h)| (h.clone(), r.chapter, r.page))
        }) else {
            return;
        };
        let href = href.trim().to_string();
        if href.is_empty() {
            return;
        }
        let lower = href.to_ascii_lowercase();
        if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:") {
            self.toast("外部链接暂不支持打开");
            return;
        }
        let (path_part, anchor) = match href.split_once('#') {
            Some((p, a)) => (p, a.to_string()),
            None => (href.as_str(), String::new()),
        };
        let target_ch: Option<usize> = if path_part.is_empty() {
            Some(cur_ch)
        } else {
            self.reader.as_ref().and_then(|r| r.book.chapter_by_href(path_part))
        };
        let Some(ch) = target_ch else {
            self.toast("链接目标不在本书内");
            return;
        };
        if ch == cur_ch && anchor.is_empty() {
            return;
        }
        let before = self.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
        let ok = match self.reader.as_mut() {
            Some(r) => r.load_chapter_at(ch, if anchor.is_empty() { None } else { Some(anchor.as_str()) }),
            None => false,
        };
        if !ok {
            self.toast("链接目标打不开");
            return;
        }
        let now = self.time;
        self.seek_from = Some((cur_ch, cur_pg, now));
        self.seek_drag = None;
        self.sel_handle = None;
        self.sel_fixed = None;
        // 同章同页的锚点跳转只定位，不重新渲染 / 排版。
        let after = self.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
        let changed = match (before, after) {
            (Some(a), Some(b)) => a.0 != b.0 || a.1 != b.1 || (a.2 - b.2).abs() > 0.01,
            _ => true,
        };
        if changed {
            self.after_page_change();
        }
    }

    /// 跳回指定章节 / 页（浮窗返回按钮用）。
    fn jump_to_pos(&mut self, ch: usize, pg: usize) {
        if let Some(r) = self.reader.as_mut() {
            if r.chapter != ch {
                r.load_chapter(ch);
            }
            r.goto_page(pg);
        }
        self.after_page_change();
    }

    /// 沉浸阅读（底栏收起）时的跳转提示浮窗：章节名 + 页码 + 返回按钮（5 秒后自动消失）。
    pub(super) fn draw_seek_popup(&mut self, ui: &mut Ui) {
        let now = self.time;
        let Some((_, _, t0)) = self.seek_from else { return };
        if now - t0 >= SEEK_BACK_SECS {
            self.seek_from = None;
            return;
        }
        let Some((ptitle, pnum)) = self.reader.as_mut().map(|r| {
            let t = r.chapter_title().to_string();
            let t = if t.is_empty() { r.book.title.clone() } else { t };
            let (cur, total) = r.book_page();
            let num = match (cur, total) {
                (Some(c), Some(n)) => format!("{c}/{n}"),
                (Some(c), None) => format!("{c}/…"),
                _ => "…".to_string(),
            };
            (truncate_chars(&t, 24), num)
        }) else {
            return;
        };
        let w = ui.w;
        let h = ui.h;
        let fg = Color::white();
        let dim = Color::rgba(255, 255, 255, 220);
        let tw = ui.text_w(&ptitle, 12.5, false);
        let nw = ui.text_w(&pnum, 14.0, false);
        let btn_w = 26.0f32;
        let padx = 11.0f32;
        let pady = 7.0f32;
        let bw = tw.max(nw) + btn_w + padx * 2.0 + 2.0;
        let bh = 12.5 + 3.0 + 14.0 + pady * 2.0 + 4.0;
        let pop = Rect::new(((w - bw) * 0.5).max(6.0), h - bh - 26.0, bw, bh);
        let br = Rect::new(pop.x + padx, pop.y + pady, btn_w - 4.0, 22.0);
        let rb = ui.hit(wid("seek_back2", 0), br);
        ui.fill_round_rect(pop, 5.0, Color::rgba(24, 24, 24, 235));
        if rb.hover {
            ui.fill_round_rect(br, 4.0, Color::rgba(255, 255, 255, 28));
        }
        let (ux, uy) = (br.cx(), br.cy());
        ui.line(ux + 4.6, uy, ux - 3.2, uy, 1.3, fg);
        ui.line(ux - 0.4, uy - 3.4, ux - 3.9, uy, 1.3, fg);
        ui.line(ux - 3.9, uy, ux - 0.4, uy + 3.4, 1.3, fg);
        let left = pop.x + padx + btn_w;
        ui.text_left(&ptitle, left, pop.y + pady + 7.0, 12.5, dim, false);
        ui.text_left(&pnum, left, pop.y + pady + 12.5 + 3.0 + 8.0, 14.0, fg, false);
        if rb.clicked {
            if let Some((ch, pg, _)) = self.seek_from.take() {
                self.jump_to_pos(ch, pg);
            }
        }
    }

    /// 点中已有划线（idx 为本章第几条）→ 打开浮动编辑窗；位置取点击处。
    fn open_note_edit_for_hl(&mut self, idx: usize, pos: Option<crate::ui::Pos>) {
        let ch = self.chapter_now();
        let hl: Vec<_> = self.notes.list(&self.cur_key).to_vec();
        let cur = hl.iter().filter(|h| h.chapter == ch).cloned().collect::<Vec<_>>();
        let Some(h) = cur.get(idx) else { return };
        let mut edit = crate::ui::Edit::default();
        edit.set(&h.note);
        self.note_edit = Some(NoteEdit {
            ch: h.chapter,
            a: h.start,
            b: h.end,
            seed: Some((h.start, h.end)),
            text: edit,
            color: h.color,
            style: h.style,
            scroll: 0.0,
            carried: true,
            active: true,
        });
        self.note_pos = pos;
        self.note_win = None;
        self.note_peek = None;
        self.note_focus = false;
        self.note_cursor_t = self.time;
        self.bars_shown = false;
        self.show_panel = false;
        self.redraw();
    }

    /// 打开一条新的划线（或从长按 / 上下文菜单打开）：沿用已有划线的颜色样式，附注空白。
    fn open_note_at(&mut self, a: usize, b: usize, note: String, pos: Option<crate::ui::Pos>, carried: bool, seed: Option<(usize, usize)>) {
        let ch = self.chapter_now();
        let old = self
            .notes
            .list(&self.cur_key)
            .iter()
            .find(|h| h.chapter == ch && h.start < b && a < h.end)
            .map(|h| (h.start, h.end, h.color, h.style));
        let (seed, color, style, carried) = if carried {
            old.map(|(sa, sb, c, s)| (Some((sa, sb)), c, s, true))
                .unwrap_or((seed, self.settings.hl_color, self.settings.hl_style, false))
        } else {
            match old {
                Some((sa, sb, c, s)) => (Some((sa, sb)), c, s, false),
                None => (seed, self.settings.hl_color, self.settings.hl_style, false),
            }
        };
        let mut edit = crate::ui::Edit::default();
        edit.set(&note);
        self.note_edit = Some(NoteEdit {
            ch,
            a,
            b,
            seed,
            text: edit,
            color,
            style,
            scroll: 0.0,
            carried,
            // 新选区默认只选中文字；点样式栏任意一格后才激活成划线。
            active: carried,
        });
        self.note_pos = pos;
        self.note_win = None;
        self.note_peek = None;
        self.note_focus = false;
        self.note_cursor_t = self.time;
        self.bars_shown = false;
        self.show_panel = false;
        self.redraw();
    }

    /// 划线笔记浮窗开着时，拖选区手柄 / 在选区里拖动后把最新选区同步给浮窗，
                /// 和旧 egui 版 `sync_note_range` 一样：预览划线、提交区间都跟着实时变。
    fn sync_note_range(&mut self) {
        if self.note_edit.is_none() {
            return;
        }
        let ch = self.chapter_now();
        let sel = self.reader.as_ref().and_then(|r| r.sel);
        if let (Some(ne), Some((a, b))) = (self.note_edit.as_mut(), sel) {
            if ne.ch == ch && b > a && (ne.a, ne.b) != (a, b) {
                ne.a = a;
                ne.b = b;
            }
        }
    }

    /// 这条待保存划线最终会落在哪一段：从选区里挖掉已有划线占的段，取剩下最长的一段
    /// （并列取靠前的）；点已有划线编辑时它自己那条不算「被占」。
    pub(super) fn preview_span(&self, ch: usize, n: &NoteEdit) -> Option<(usize, usize)> {
        let taken: Vec<(usize, usize)> = self
            .notes
            .list(&self.cur_key)
            .iter()
            .filter(|h| {
                h.chapter == ch
                    && !(n.carried && n.seed == Some((h.start, h.end)))
            })
            .map(|h| (h.start, h.end))
            .collect();
        let (mut a, mut b) = (n.a, n.b);
        if b <= a {
            return None;
        }
        // 挖掉被占区间，取最长空闲段
        loop {
            let hit = taken.iter().find(|(sa, sb)| *sa < b && a < *sb).copied();
            match hit {
                None => break,
                Some((sa, sb)) => {
                    let left = (a, sa.min(b));
                    let right = (sb.max(a), b);
                    let l = left.1.saturating_sub(left.0);
                    let r = right.1.saturating_sub(right.0);
                    if l == 0 && r == 0 {
                        return None;
                    }
                    if l >= r {
                        b = left.1;
                        a = left.0;
                    } else {
                        a = right.0;
                        b = right.1;
                    }
                }
            }
        }
        if b > a {
            Some((a, b))
        } else {
            None
        }
    }

    /// 提交当前划线笔记浮窗（关闭浮窗时自动调用），随后收起选区。
    pub(crate) fn commit_note(&mut self) {
        let Some(n) = self.note_edit.take() else {
            self.note_pos = None;
            self.note_win = None;
            return;
        };
        self.note_pos = None;
        self.note_win = None;
        self.note_focus = false;
        self.note_cursor_t = self.time;
        self.invalidate_canvas();
        let ch = match &self.reader {
            Some(r) => r.chapter,
            None => return,
        };
        if n.active && n.b > n.a {
            let key = self.cur_key.clone();
            // 点划线开出来的编辑：区间被微调过仍算同一条划线，附注跟着一起挪。
            if n.carried {
                if let Some((sa, sb)) = n.seed {
                    if (sa, sb) != (n.a, n.b) {
                        self.notes.remove(&key, ch, sa, sb);
                    }
                }
            }
            let text: String = n.text.buf.clone();
            if let Some((a, b)) = self.preview_span(ch, &n) {
                let quote = self
                    .reader
                    .as_ref()
                    .filter(|r| r.chapter == ch)
                    .map(|r| super::quote_markup(&r.view, a, b))
                    .unwrap_or_default();
                if self.notes.add(&key, ch, a, b, text, n.color, n.style, quote) {
                    self.settings.hl_color = n.color;
                    self.settings.hl_style = n.style;
                    self.queue_settings_save();
                }
            }
        }
        if let Some(r) = &mut self.reader {
            r.sel = None;
            r.anchor = None;
            r.press = None;
        }
        self.long_sel = false;
        self.redraw();
    }

        pub(crate) fn open_zoom(&mut self, src: &str) {
        let bytes = match &self.reader {
            Some(r) => r.book.read_relative(r.chapter, src),
            None => return,
        };
        let t = self.settings.theme();
        let Some(pm) = bytes.and_then(|b| crate::render::decode_pixmap(&b, Some((t.fg, t.bg)))) else {
            return;
        };
        let (w, h) = (pm.width(), pm.height());
        if w == 0 || h == 0 {
            return;
        }
        // 默认按物理像素 1:1 显示：一个图像像素铺满一颗屏幕物理像素，不放大也不缩小；
        // 只有超出屏幕的大图才等比缩到能完整显示（沿用旧 egui open_zoom 逻辑）。
        let ppp = (self.density * self.settings.ui_scale.clamp(0.5, 3.0)).max(1.0);
        let unit = 1.0 / ppp;
        let (sw, sh) = self
            .gfx
            .as_ref()
            .map(|g| g.surface.size())
            .unwrap_or((0, 0));
        let (vw, vh) = (sw as f32 / ppp, sh as f32 / ppp);
        let fit = w as f32 * unit > vw || h as f32 * unit > vh;
        self.zoom = Some(ZoomView {
            src: Arc::new(pm),
            tex: None,
            tex_size: (0, 0),
            mips: Vec::new(),
            natural: (w, h),
            scale: unit,
            fit,
            offset: (0.0, 0.0),
            ui_until: self.time + 1.0,
            bar_shown: true,
            await_release: true,
        });
        self.bars_shown = false;
        self.show_panel = false;
        self.redraw();
    }

    /// 图片放大视图（1:1 复刻旧 egui）：滚轮缩放、拖动平移、底部工具栏
    /// （－ / ＋ / 原尺寸 / 适配窗口 / 百分比 / 关闭），点图片刷新工具条、点图外 / 返回关闭。
    pub fn draw_zoom(&mut self, ui: &mut Ui, _st: &Style) {
        let Some(mut z) = self.zoom.take() else { return };
        let now = ui.input.time;
        let base = Rect::new(0.0, 0.0, ui.w, ui.h);
        ui.fill(Color::rgb(0x53, 0x53, 0x53));

        let ppp = ui.scale.max(1.0);
        let unit = 1.0 / ppp;
        let max_scale = unit * 8.0;
        let min_scale = unit * 0.05;
        let (nw, nh) = (z.natural.0.max(1) as f32, z.natural.1.max(1) as f32);
        if z.fit {
            // 只缩不放：大图等比缩到正好铺满屏幕；小图保持物理像素 1:1。
            z.scale = (ui.w / nw).min(ui.h / nh).min(unit);
            z.offset = (0.0, 0.0);
        }

        let mut show_bar = now < z.ui_until;
        let mut next_scale: Option<f32> = None;
        let mut do_fit = false;
        let mut close = false;
        // 长按打开时指针尚未抬起：松手这一帧也不算「点图刷新」，避免工具条被拖长到数秒。
        let release_guard = z.await_release;
        if release_guard && !ui.input.down {
            z.await_release = false;
        }

        // 整屏拖拽/点击层；工具栏按钮随后登记，位于它上层。
        let resp = ui.blocker(wid("zoom_bg", 0), base);
        if ui.input.back {
            self.zoom = None;
            return;
        }
        if !release_guard && resp.dragging && (resp.drag_dx != 0.0 || resp.drag_dy != 0.0) {
            z.offset.0 += resp.drag_dx;
            z.offset.1 += resp.drag_dy;
            z.fit = false;
            z.ui_until = now + 1.0;
            show_bar = true;
        }
        if !release_guard && resp.hover {
            let wheel = -ui.input.scroll;
            if wheel.abs() > 0.5 {
                // 滚轮缩放当场应用到本帧（不等下一次输入事件），缩放才跟手。
                z.scale = (z.scale * (1.0 + wheel * 0.002)).clamp(min_scale, max_scale);
                z.fit = false;
                z.ui_until = now + 1.0;
                show_bar = true;
            }
        }
        let cur_scale = z.scale;

        // 显示纹理按当前缩放尺寸用快速双线性重采样（原图 1/2、1/4… mip 链上取最贴近的一层），
// 只在变化超过 ±8% 时重算；不再每档从原图跑 Lanczos（大图一帧上百 ms，滚轮缩放明显卡）。
        let want = (
            ((nw * cur_scale * ppp).round() as u32).clamp(1, z.natural.0.max(1)),
            ((nh * cur_scale * ppp).round() as u32).clamp(1, z.natural.1.max(1)),
        );
        let (tw, th) = z.tex_size;
        let stale = tw == 0
            || th == 0
            || want.0 > (tw as f32 * 1.08) as u32
            || want.1 > (th as f32 * 1.08) as u32
            || want.0 < (tw as f32 * 0.92) as u32
            || want.1 < (th as f32 * 0.92) as u32;
        if stale {
            let want_w = want.0 as usize;
            let want_h = want.1 as usize;
            let nat_w = z.natural.0 as usize;
            let nat_h = z.natural.1 as usize;
            let mut made = false;
            if want_w.saturating_mul(2) <= nat_w && want_h.saturating_mul(2) <= nat_h {
                if z.mips.is_empty() {
                    if let Some((d, mw, mh)) = crate::render::mip_half(z.src.data(), nat_w, nat_h) {
                        z.mips.push(Arc::new(Pic::new(mw, mh, d)));
                    }
                }
                // 目标更小时继续往下建 1/2 层；只保留到「刚好不小于目标尺寸」的一层。
                while let Some(last) = z.mips.last().cloned() {
                    let lw = last.w as usize;
                    let lh = last.h as usize;
                    if lw / 2 >= want_w && lh / 2 >= want_h && lw / 2 >= 4 && lh / 2 >= 4 {
                        if let Some((d, mw, mh)) = crate::render::mip_half(&last.data, lw, lh) {
                            z.mips.push(Arc::new(Pic::new(mw, mh, d)));
                            continue;
                        }
                    }
                    break;
                }
                if let Some(m) = z
                    .mips
                    .iter()
                    .rev()
                    .find(|m| m.w as usize >= want_w && m.h as usize >= want_h)
                {
                    if let Some(out) = crate::render::fast_resize_rgba(
                        &m.data,
                        m.w as usize,
                        m.h as usize,
                        want_w,
                        want_h,
                    ) {
                        z.tex = Some(Arc::new(Pic::new(want.0, want.1, out)));
                        z.tex_size = want;
                        made = true;
                    }
                }
            }
            if !made {
                if let Some(out) =
                    crate::render::fast_resize_rgba(z.src.data(), nat_w, nat_h, want_w, want_h)
                {
                    z.tex = Some(Arc::new(Pic::new(want.0, want.1, out)));
                    z.tex_size = want;
                }
            }
        }

        // 位置/尺寸贴物理像素网格：1:1 显示时落在半像素上会被双线性糊掉。
        let cx = ui.w * 0.5 + z.offset.0;
        let cy = ui.h * 0.5 + z.offset.1;
        let (rw, rh) = (nw * cur_scale, nh * cur_scale);
        let snap = |v: f32| (v / unit).round() * unit;
        let dst = Rect::new(
            snap(cx - rw * 0.5),
            snap(cy - rh * 0.5),
            snap(rw),
            snap(rh),
        );
        if let Some(tex) = &z.tex {
            ui.push_clip(base);
            ui.draw_pic(tex, dst, 0.0, 1.0);
            ui.pop_clip();
        }
        if !release_guard && resp.clicked {
            // 点图片内只刷新工具条；点图片外关闭。
            if dst.contains(ui.input.tap_pos) {
                z.ui_until = now + 1.0;
                show_bar = true;
            } else {
                close = true;
            }
        }

        // 底部工具条位置：悬停到屏幕底部区域时自动唤出，并在鼠标停在工具条上时保持显示。
        let bw = (ui.w - 16.0).clamp(240.0, 420.0);
        let bar = Rect::new((ui.w - bw) * 0.5, ui.h - 39.0, bw, 26.0);
        let hover_bottom = Rect::new(0.0, ui.h - 64.0, ui.w, 64.0);
        if !release_guard && !ui.input.down && hover_bottom.contains(ui.input.ptr) {
            z.ui_until = now + 1.0;
            show_bar = true;
        }
        if show_bar && bar.contains(ui.input.ptr) {
            z.ui_until = now + 1.0;
        }

        if show_bar {
            let bid = wid("zoom_bar", 0);
            let _ = ui.blocker(bid, bar);
            let btn_bg = Color::rgba(0, 0, 0, 165);
            let btn_fg = Color::rgba(255, 255, 255, 245);
            let (bh, gap, pad) = (26.0, 4.0, 6.0);
            let mut x = bar.x + pad;
            let by = bar.y;
            let make = |ui: &mut Ui, x: &mut f32, id: u64, label: &str, w: f32| -> bool {
                let r = Rect::new(*x, by, w, bh);
                *x += w + gap;
                ui.button(id, r, label, btn_bg, btn_fg, 12.0, 4.0)
            };

            if make(ui, &mut x, wid("zoom_minus", 0), "－", 34.0) {
                next_scale = Some((cur_scale - unit * 0.10).max(min_scale));
            }
            if make(ui, &mut x, wid("zoom_plus", 0), "＋", 34.0) {
                next_scale = Some((cur_scale + unit * 0.10).min(max_scale));
            }
            if make(ui, &mut x, wid("zoom_native", 0), "原尺寸", 62.0) {
                next_scale = Some(unit);
            }
            if make(ui, &mut x, wid("zoom_fit", 0), "适配窗口", 74.0) {
                do_fit = true;
            }
            // 百分比标签：浅灰底签、深字，不可点，不响应悬停。
            let txt = format!("{}%", (cur_scale / unit * 100.0).round() as i32);
            let pr = Rect::new(x, by, 54.0, bh);
            x += 54.0 + gap;
            ui.fill_round_rect(pr, 4.0, Color::rgb(0xDC, 0xDC, 0xDC));
            ui.text_center(&txt, pr.x + pr.w * 0.5, pr.y + pr.h * 0.5, 12.0, Color::rgb(0x26, 0x26, 0x26), false);
            if make(ui, &mut x, wid("zoom_close", 0), "关闭", 46.0) {
                close = true;
            }
        }

        if let Some(s) = next_scale {
            z.scale = s;
            z.fit = false;
            z.ui_until = now + 1.0;
            show_bar = true;
            self.redraw();
        }
        if do_fit {
            z.fit = true;
            z.ui_until = now + 1.0;
            show_bar = true;
            self.redraw();
        }
        if close {
            self.zoom = None;
            return;
        }
        z.bar_shown = show_bar;
        self.zoom = Some(z);
    }

    // ---------------- 顶栏 / 底栏 ----------------

fn draw_bars(&mut self, ui: &mut Ui, _th: &Theme, _st: &Style) {
        let t = self.bars_t;
        if t <= 0.002 {
            return;
        }
        let w = ui.w;
        let h = ui.h;
        let now = self.time;
        let slide = ease_out(t);
        // 工具栏收起时顺带收起设置面板与进度浮窗（旧版逻辑）
        if !self.bars_shown {
            self.show_panel = false;
            self.seek_drag = None;
            self.seek_from = None;
        }
        let pt = self.panel_t;
        let (y_bot, panel_px, prog_h, tool_h) = bar_layout(h, pt, slide);
        // 页面区域透明遮罩：菜单 / 设置面板展开时点一下就收起（旧版 mask 行为；
        // 原先靠画布手势 layer 6，点底栏按钮也会连带触发，面板一开就被关掉）
        let mask_top = BAR_TOP_H.min(y_bot.max(0.0));
        if y_bot > mask_top + 1.0 {
            let mr = ui.hit(wid("rbar_mask", 0), Rect::new(0.0, mask_top, w, y_bot - mask_top));
            if mr.clicked {
                self.bars_shown = false;
                self.show_panel = false;
                self.font_pick_open = false;
                self.typo_edit = false;
                self.seek_drag = None;
            }
        }
        let a = (255.0 * t) as u8;
        // 参考阅读器菜单底色是中性深灰 #2C2C2C，不是纯黑
        let bar_c = Color::rgba(44, 44, 44, a);
        let fg = Color::rgba(255, 255, 255, a);
        let dim = Color::rgba(255, 255, 255, (255.0 * t * 0.88) as u8);
        let faint = Color::rgba(255, 255, 255, (255.0 * t * 0.30) as u8);
        let hover = Color::rgba(255, 255, 255, (255.0 * t * 0.10) as u8);
        let sel = ACCENT;

        // ---- 顶栏：返回 + 居中章节名 + 置顶 + 搜索（56dp）
        let ty = -(1.0 - slide) * BAR_TOP_H;
        let tr = Rect::new(0.0, ty, w, BAR_TOP_H);
        ui.fill_rect(tr, bar_c);
        let _ = ui.blocker(wid("rbar_top", 0), tr);
        let back_r = Rect::new(0.0, ty, 50.0, BAR_TOP_H);
        let br = ui.hit(wid("rbar_back", 0), back_r);
        if br.hover {
            ui.fill_rect(back_r, hover);
        }
        let bc = (25.0, ty + BAR_TOP_H * 0.5);
        ui.polyline(&[(bc.0 + 5.5, bc.1 - 7.5), (bc.0 - 2.0, bc.1), (bc.0 + 5.5, bc.1 + 7.5)], 1.9, fg);
        if br.clicked {
            self.close_book();
            return;
        }
        let pinned = self.settings.top;
        let head = match self.reader.as_ref() {
            // 顶栏章节名同样不排除空白标题（不再回退书名），保证与目录当前条目一致。
            Some(r) => r.chapter_title().to_string(),
            None => String::new(),
        };
        // 安卓不显示「窗口置顶」：只保留返回 + 搜索，标题可用宽度 w-100 居中不被遮。
        let is_android = cfg!(target_os = "android");
        let pin_r = Rect::new(w - 100.0, ty, 50.0, BAR_TOP_H);
        let title_w = if is_android { (w - 100.0).max(60.0) } else { (w - 150.0).max(60.0) };
        let shown = ui.fit_text(&head, title_w, 17.0, false);
        ui.text_center(&shown, w * 0.5, ty + BAR_TOP_H * 0.5, 17.0, fg, false);
        let search_r = Rect::new(w - 50.0, ty, 50.0, BAR_TOP_H);
        let sr = ui.hit(wid("rbar_search", 0), search_r);
        if sr.hover {
            ui.fill_rect(search_r, hover);
        }
        bar_icon(ui, 2, search_r.cx(), ty + BAR_TOP_H * 0.5, fg);
        if sr.clicked {
            self.open_search();
            return;
        }
        if !is_android {
            let pr = ui.hit(wid("rbar_pin", 0), pin_r);
            if pr.hover {
                ui.fill_rect(pin_r, hover);
            }
            bar_icon(ui, 3, pin_r.cx(), ty + BAR_TOP_H * 0.5, if pinned { sel } else { fg });
            if pr.clicked {
                self.settings.top = !self.settings.top;
                self.queue_settings_save();
                self.apply_top();
            }
            // PC 端：右键「置顶」按钮切换无标题栏（保持当前页面大小不变；长按拖动可移动窗口）
            if ui.input.right_click.is_some_and(|p| pin_r.contains(p)) {
                self.settings.borderless = !self.settings.borderless;
                self.queue_settings_save();
                self.apply_window_border();
                self.toast(if self.settings.borderless {
                    "已隐藏标题栏（长按拖动可移动窗口，右键置顶恢复）"
                } else {
                    "已恢复系统标题栏"
                });
            }
        }

        // ---- 底部：面板（draw_panel 单独画） + 进度行 + 工具栏，面板展开时两行一起让位
        let bottom_h = (panel_px + prog_h + tool_h).max(1.0);
        ui.fill_rect(Rect::new(0.0, y_bot, w, (h - y_bot).max(0.0)), bar_c);
        let _ = ui.blocker(wid("rbar_bot", 0), Rect::new(0.0, y_bot, w, bottom_h));

        let mut go_toc = false;
        let mut go_night = false;
        let mut go_panel = false;
        let mut ch_prev = false;
        let mut ch_next = false;

        // —— 进度条行：◀ | 可拖动进度条 + 滑钮 | ▶（章节名 + 当前页码浮窗）
        let prog_top = y_bot + panel_px;
                if prog_h > 0.5 {
            let pa = (prog_h / BAR_PROG_H).clamp(0.0, 1.0);
            let pf = fg.fade(pa);
            let pd = dim.fade(pa);
            let pfaint = faint.fade(pa);
            let phov = hover.fade(pa);
            let live = pa > 0.99 && slide > 0.99;
            let cy = prog_top + prog_h * 0.5;
            let (percent, _pending) = match self.reader.as_mut() {
                Some(r) => (r.book_percent().clamp(0.0, 1.0), r.pages_pending()),
                None => (0.0, false),
            };
            let arrow = 40.0;
            let prev_r = Rect::new(10.0, cy - 16.0, arrow, 32.0);
            let next_r = Rect::new(w - 10.0 - arrow, cy - 16.0, arrow, 32.0);
            let track = Rect::new(prev_r.right() + 8.0, cy - 2.0, (next_r.x - prev_r.right() - 16.0).max(10.0), 4.0);
            let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
            let pr = ui.hit(wid("bar_ch_prev", 0), if live { prev_r } else { dead });
            if pr.hover {
                ui.fill_rect(prev_r, phov);
            }
            let pcx = prev_r.cx();
            ui.fill_poly(&[(pcx + 4.0, cy - 7.0), (pcx + 4.0, cy + 7.0), (pcx - 4.0, cy)], pd);
            if pr.clicked {
                ch_prev = true;
            }
            let nr = ui.hit(wid("bar_ch_next", 0), if live { next_r } else { dead });
            if nr.hover {
                ui.fill_rect(next_r, phov);
            }
            let ncx = next_r.cx();
            ui.fill_poly(&[(ncx - 4.0, cy - 7.0), (ncx - 4.0, cy + 7.0), (ncx + 4.0, cy)], pd);
            if nr.clicked {
                ch_next = true;
            }
            ui.fill_round_rect(track, 2.0, pfaint);
            let shown_f = self.seek_drag.unwrap_or(percent);
            let fill_x = track.x + track.w * shown_f.clamp(0.0, 1.0);
            ui.fill_round_rect(Rect::new(track.x, track.y, (fill_x - track.x).max(0.0), 4.0), 2.0, pf);
            ui.fill_circle(fill_x, cy, 7.0, pf);
            let seek_hit = if live {
                Rect::new(track.x - 10.0, cy - 16.0, track.w + 20.0, 32.0)
            } else {
                dead
            };
            let sr = ui.hit(wid("bar_seek", 0), seek_hit);
            // 拖动中只更新滑钮与浮窗，松手才跳页（每帧跳页要重排目标章，会一跳一跳）
            if live {
                if sr.dragging {
                    let f = ((ui.input.ptr.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
                    self.seek_drag = Some(f);
                } else if sr.clicked {
                    let f = ((ui.input.ptr.x - track.x) / track.w.max(1.0)).clamp(0.0, 1.0);
                    if let Some(r) = self.reader.as_ref() {
                        self.seek_from = Some((r.chapter, r.page, now));
                    }
                    if let Some(r) = self.reader.as_mut() {
                        r.jump_to_percent(f);
                    }
                    self.canvas_key = None;
                    self.canvas_missing = None;
                    self.seek_drag = None;
                } else if self.seek_drag.is_some() && !ui.input.down {
                    // 松手：落位跳转
                    if let Some(f) = self.seek_drag.take() {
                        if let Some(r) = self.reader.as_ref() {
                            self.seek_from = Some((r.chapter, r.page, now));
                        }
                        if let Some(r) = self.reader.as_mut() {
                            r.jump_to_percent(f);
                        }
                        self.canvas_key = None;
                        self.canvas_missing = None;
                    }
                }
            }
            // 浮窗：拖动中显示「章节名 + 当前页码/总页码」，松手后留 3 秒并多一个返回按钮
            let mut preview: Option<(String, String, f32, bool)> = None;
            if let Some(f) = self.seek_drag {
                if let Some(r) = self.reader.as_mut() {
                    if let Some((pg, total, title)) = r.peek_percent(f) {
                        preview = Some((truncate_chars(&title, 24), format!("{pg}/{total}"), f, false));
                    }
                }
            } else if let Some((_ch, _pg, t0)) = self.seek_from {
                if now - t0 < SEEK_BACK_SECS {
                    if let Some(r) = self.reader.as_mut() {
                        let f = r.book_percent().clamp(0.0, 1.0);
                        let (cur, total) = r.book_page();
                        let t = r.chapter_title().to_string();
                        let t = if t.is_empty() { r.book.title.clone() } else { t };
                        let num = match (cur, total) {
                            (Some(c), Some(n)) => format!("{c}/{n}"),
                            (Some(c), None) => format!("{c}/…"),
                            _ => "…".to_string(),
                        };
                        preview = Some((truncate_chars(&t, 24), num, f, true));
                    }
                } else {
                    self.seek_from = None;
                }
            }
            if let Some((ptitle, pnum, f, show_back)) = preview {
                let tw_ = ui.text_w(&ptitle, 12.5, false);
                let nw_ = ui.text_w(&pnum, 14.0, false);
                let btn_w = if show_back { 26.0 } else { 0.0 };
                let padx = 11.0;
                let pady = 7.0;
                let bw = tw_.max(nw_) + btn_w + padx * 2.0 + 2.0;
                let bh = 12.5 + 3.0 + 14.0 + pady * 2.0 + 4.0;
                let hx = track.x + track.w * f;
                let bx = (hx - bw * 0.5).clamp(6.0, (w - bw - 6.0).max(6.0));
                let by = (cy - 18.0 - bh).max(8.0);
                let pop = Rect::new(bx, by, bw, bh);
                ui.fill_round_rect(pop, 5.0, Color::rgba(24, 24, 24, 235));
                let mut left = pop.x + padx;
                if show_back {
                    let br = Rect::new(left, pop.y + pady, btn_w - 4.0, 22.0);
                    let rb = ui.hit(wid("seek_back", 0), br);
                    if rb.hover {
                        ui.fill_round_rect(br, 4.0, Color::rgba(255, 255, 255, 28));
                    }
                    let ux = br.cx();
                    let uy = br.cy();
                    ui.line(ux + 4.6, uy, ux - 3.2, uy, 1.3, fg);
                    ui.line(ux - 0.4, uy - 3.4, ux - 3.9, uy, 1.3, fg);
                    ui.line(ux - 3.9, uy, ux - 0.4, uy + 3.4, 1.3, fg);
                    if rb.clicked {
                        if let Some((ch, pg, _)) = self.seek_from.take() {
                            if let Some(r) = self.reader.as_mut() {
                                if r.chapter != ch {
                                    r.load_chapter(ch);
                                }
                                r.goto_page(pg);
                            }
                            self.canvas_key = None;
                            self.canvas_missing = None;
                        }
                    }
                    left += btn_w;
                }
                ui.text_left(&ptitle, left, pop.y + pady + 7.0, 12.5, dim, false);
                ui.text_left(&pnum, left, pop.y + pady + 12.5 + 3.0 + 8.0, 14.0, fg, false);
            }
        }

        // —— 工具栏：目录 / 日间·夜间 / 设置（3 项，旧版样式）
        let tool_top = prog_top + prog_h;
        if tool_h > 0.5 {
            let ta = (tool_h / BAR_TOOL_H).clamp(0.0, 1.0);
            let live = ta > 0.99 && slide > 0.99;
            let tf = fg.fade(ta);
            let td = dim.fade(ta);
            let thov = hover.fade(ta);
            let night = self.settings.night_mode;
            let names = ["目录", if night { "日间" } else { "夜间" }, "设置"];
            let iw = (w / 3.0).min(140.0);
            let total_w = iw * 3.0;
            let x0 = w * 0.5 - total_w * 0.5;
            let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
            for i in 0..3 {
                let r = Rect::new(x0 + iw * i as f32, tool_top, iw, tool_h);
                let resp = ui.hit(wid("rbar_btn", i as i64), if live { r } else { dead });
                if resp.hover {
                    ui.fill_round_rect(Rect::new(r.x + 8.0, r.y + 6.0, r.w - 16.0, r.h - 12.0), 6.0, thov);
                }
                let on = match i {
                    1 => night,
                    2 => self.show_panel,
                    _ => false,
                };
                let col = if on { sel } else { tf };
                let kind = match i {
                    0 => 0,
                    1 => {
                        if night {
                            5
                        } else {
                            6
                        }
                    }
                    _ => 4,
                };
                bar_icon(ui, kind, r.cx(), r.y + 26.0, col);
                ui.text_center(names[i], r.cx(), r.y + 54.0, 12.0, td, false);
                if resp.clicked {
                    match i {
                        0 => go_toc = true,
                        1 => go_night = true,
                        _ => go_panel = true,
                    }
                }
            }
        }

        if go_toc {
            if self.sidebar {
                self.drawer_close(0.0);
            } else {
                self.toc_tab = 2; // 默认选中「目录」（书签 0 / 笔记 1 / 目录 2）
                self.toc_scroll = 0.0;
                self.drawer_open(Some(2));
            }
        }
        if go_night {
            self.toggle_night();
        }
        if go_panel {
            self.show_panel = !self.show_panel;
            if self.show_panel {
                self.panel_page = (self.settings.panel_page as usize).min(PANEL_PAGES - 1);
                self.panel_prev = self.panel_page;
            }
        }
        if ch_prev || ch_next {
            let ch = self.reader.as_ref().map(|r| r.chapter).unwrap_or(0);
            let target = if ch_prev {
                ch.checked_sub(1)
            } else {
                let n = self.reader.as_ref().map(|r| r.chapter_count()).unwrap_or(0);
                if ch + 1 < n { Some(ch + 1) } else { None }
            };
            if let Some(target) = target {
                if let Some(r) = self.reader.as_mut() {
                    r.jump_to(target, 0);
                }
                self.after_page_change();
            }
        }
    }

        pub(crate) fn toggle_night(&mut self) {
        self.settings.night_mode = !self.settings.night_mode;
        self.queue_settings_save();
        self.page_cache.clear();
        self.canvas = None;
        self.invalidate_canvas();
        self.redraw();
    }

    fn open_search(&mut self) {
        self.show_search = true;
        self.stifle_search();
        self.search_focus = true;
        self.search_q.clear();
        self.search_edit = crate::ui::Edit::default();
        self.search_hits.clear();
        self.search_idx = 0;
        self.search_ch = None;
        self.search_dirty = true;
        self.search_scroll = 0.0;
        self.bars_shown = false;
        self.show_panel = false;
        self.sidebar = false;
        if let Some(r) = &mut self.reader {
            r.sel = None;
            r.anchor = None;
        }
        self.redraw();
    }

    fn stifle_search(&mut self) {
        self.search_focus = false;
    }
}