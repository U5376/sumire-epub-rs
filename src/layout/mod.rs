//! 排版引擎（1:1 移植 `reader_view.py` 的 `LayoutEngine` / `Layout`）。
//!
//! 输入：显示文本（字符数组）、原子盒（注音/图片/分隔线）、样式区间、宽度与间距；
//! 输出：行盒（`Vec<Line>`），行内按同样式文本 run 或原子盒切成 `Cell`。

pub mod metrics;
pub mod page;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crate::text::emph_dot_radius;
pub use metrics::{StyleMetrics, StyleMap};

/// 断行比较的容差（宽度超出 0.5px 以内不换行）。
pub const EPS: f32 = 0.5;

/// 行首禁则：这些字符不出现在行首。
pub const NO_START: &str = "、。，．,.!?！？：；:;)]}）〕】》」』〉”’々〻…―ー～%‰℃";
/// 行尾禁则：这些字符不留在行尾。
pub const NO_END: &str = "([{（〔【《「『〈“‘";

/// 字符分类码：0=换行 1=空白 2=西文词 3=其它（逐字排）。
pub const KIND_BR: u8 = 0;
pub const KIND_SPACE: u8 = 1;
pub const KIND_WORD: u8 = 2;
pub const KIND_CHAR: u8 = 3;

/// 整段文本一次分类成 0=换行/1=空白/2=西文词/3=其它 的码表。
pub fn kind_seq(text: &[char]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for &ch in text {
        let code = if ch == '\n' {
            KIND_BR
        } else if ch.is_whitespace() {
            KIND_SPACE
        } else if ch.is_ascii() && (ch.is_ascii_alphanumeric() || matches!(ch, '\'' | '-' | '_'))
        {
            KIND_WORD
        } else {
            KIND_CHAR
        };
        out.push(code);
    }
    out
}

/// 西文词尾可并入词块的 ASCII 标点（不含已是 KIND_WORD 的 "'-_"）。
pub fn is_ascii_punct(ch: char) -> bool {
    let o = ch as u32;
    (0x21..0x7f).contains(&o) && !ch.is_ascii_alphanumeric() && !matches!(ch, '\'' | '-' | '_')
}

fn is_bold_style(name: &str) -> bool {
    matches!(name, "bold" | "bold_italic" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BoxKind {
    Ruby,
    Image,
    Hr,
}

/// 插在文本流里的原子盒（注音、图片或分隔线）。
#[derive(Clone, Debug)]
pub struct InlineBox {
    pub kind: BoxKind,
    pub offset: usize,
    pub span: usize,
    pub width: f32,
    pub base_text: String,
    pub base_width: f32,
    /// 作为 ruby 底字绘制的图片（gaiji）：(src, 宽, 高)，按 base 顺序横向排列。
    pub base_imgs: Vec<(String, f32, f32)>,
    /// base 内图片的总宽度（base_width 由文字量宽 + 该值组成）。
    pub base_img_w: f32,
    pub rt_text: String,
    pub rt_width: f32,
    pub rt_height: f32,
    pub height: f32,
    pub src: String,
}

impl InlineBox {
    pub fn ruby(offset: usize, base: &str, rt: &str) -> Self {
        InlineBox {
            kind: BoxKind::Ruby,
            offset,
            span: 1,
            width: 0.0,
            base_text: base.to_string(),
            base_width: 0.0,
            base_imgs: Vec::new(),
            base_img_w: 0.0,
            rt_text: rt.to_string(),
            rt_width: 0.0,
            rt_height: 0.0,
            height: 0.0,
            src: String::new(),
        }
    }

    pub fn image(offset: usize, src: &str, height: f32) -> Self {
        InlineBox {
            kind: BoxKind::Image,
            offset,
            span: 1,
            width: 0.0,
            base_text: String::new(),
            base_width: 0.0,
            base_imgs: Vec::new(),
            base_img_w: 0.0,
            rt_text: String::new(),
            rt_width: 0.0,
            rt_height: 0.0,
            height,
            src: src.to_string(),
        }
    }

    pub fn rule(offset: usize, height: f32) -> Self {
        InlineBox {
            kind: BoxKind::Hr,
            offset,
            span: 1,
            width: 0.0,
            base_text: String::new(),
            base_width: 0.0,
            base_imgs: Vec::new(),
            base_img_w: 0.0,
            rt_text: String::new(),
            rt_width: 0.0,
            rt_height: 0.0,
            height,
            src: String::new(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CellKind {
    Text,
    Box,
}

/// 行内的一个绘制单元：一段同样式文本，或一个原子盒。
#[derive(Debug)]
pub struct Cell {
    pub kind: CellKind,
    pub x: f32,
    pub width: f32,
    pub start: usize,
    pub end: usize,
    pub style: String,
    pub text: String,
    pub r#box: Option<InlineBox>,
    pub top: f32,
    pub bottom: f32,
    pub rt_baseline: f32,
    /// 字符边界 x 坐标（首次命中测试时按需计算并缓存）。
    /// 用 `Mutex` 而不是 `RefCell`：预载工作线程持有的是页面行的副本，
    /// 行数据必须能跨线程搬运（`Send`），只读副本上仍可各自算各自的缓存。
    pub xs: Mutex<Option<Arc<Vec<f32>>>>,
}

impl Clone for Cell {
    fn clone(&self) -> Self {
        Cell {
            kind: self.kind,
            x: self.x,
            width: self.width,
            start: self.start,
            end: self.end,
            style: self.style.clone(),
            text: self.text.clone(),
            r#box: self.r#box.clone(),
            top: self.top,
            bottom: self.bottom,
            rt_baseline: self.rt_baseline,
            xs: Mutex::new(self.xs.lock().unwrap_or_else(|e| e.into_inner()).clone()),
        }
    }
}

impl Cell {
    fn text(x: f32, width: f32, start: usize, end: usize, style: String, text: String) -> Self {
        Cell {
            kind: CellKind::Text,
            x,
            width,
            start,
            end,
            style,
            text,
            r#box: None,
            top: 0.0,
            bottom: 0.0,
            rt_baseline: 0.0,
            xs: Mutex::new(None),
        }
    }

    fn atomic(x: f32, width: f32, start: usize, end: usize, style: String, b: InlineBox) -> Self {
        Cell {
            kind: CellKind::Box,
            x,
            width,
            start,
            end,
            style,
            text: String::new(),
            r#box: Some(b),
            top: 0.0,
            bottom: 0.0,
            rt_baseline: 0.0,
            xs: Mutex::new(None),
        }
    }
}

/// 排版后的一行：行高、基线、显示偏移区间与行内绘制单元。
#[derive(Clone, Debug)]
pub struct Line {
    pub index: usize,
    pub y_top: f32,
    pub baseline: f32,
    pub height: f32,
    pub cells: Vec<Cell>,
    pub start: usize,
    pub end: usize,
    /// 傍点圆心 y（< 0 表示本行没有傍点）。
    pub emph_y: f32,
    /// 傍点半径（与排版预留的带宽同源，绘制端不另算）。
    pub emph_r: f32,
    /// 本行墨迹上缘（已含注音 / 图片 / 傍点预留的高度）。
    /// 分页按它算页顶留白：页边距的含义是「墨迹到页边的距离」，
    /// 行盒顶上方那半截行距是行内空隙，不该算进页边距。
    pub ink_top: Option<f32>,
    /// 本行墨迹下缘（正文按基线，图片按盒底）。空行（纯段距）没有墨迹，为 None。
    pub ink_bottom: Option<f32>,
}

impl Default for Line {
    fn default() -> Self {
        Line {
            index: 0,
            y_top: 0.0,
            baseline: 0.0,
            height: 0.0,
            cells: Vec::new(),
            start: 0,
            end: 0,
            emph_y: -1.0,
            emph_r: 0.0,
            ink_top: None,
            ink_bottom: None,
        }
    }
}

/// 把矩形并入列表：同行且水平相邻的矩形合并成一条（少画 item，选区更干净）。
fn push_rect(out: &mut Vec<(f32, f32, f32, f32)>, rect: (f32, f32, f32, f32)) {
    if let Some(&(px, py, pw, ph)) = out.last() {
        let (x, y, w, h) = rect;
        if (py - y).abs() < 0.6 && (ph - h).abs() < 0.6 && ((px + pw) - x).abs() < 0.6 {
            let last = out.last_mut().unwrap();
            *last = (px, py, pw + w, ph);
            return;
        }
    }
    out.push(rect);
}

fn bisect_right_f32(arr: &[f32], v: f32) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if arr[mid] <= v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

fn style_metrics_in<'a>(styles: &'a StyleMap, style: &str) -> Option<&'a StyleMetrics> {
    styles
        .get(style)
        .or_else(|| styles.get("base"))
        .or_else(|| styles.values().next())
}

fn char_width_in(styles: &StyleMap, style: &str, ch: char) -> f32 {
    style_metrics_in(styles, style)
        .map(|m| m.char_width(ch))
        .unwrap_or(0.0)
}

fn xs_of_cell(styles: &StyleMap, cell: &Cell) -> Arc<Vec<f32>> {
    if let Some(xs) = cell.xs.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return xs.clone();
    }
    let count = cell.text.chars().count();
    let widths: Vec<f32> = cell
        .text
        .chars()
        .map(|ch| char_width_in(styles, &cell.style, ch))
        .collect();
    let total: f32 = widths.iter().sum();
    let xs = if total > 0.0 {
        let k = cell.width / total;
        let mut v = Vec::with_capacity(widths.len() + 1);
        v.push(cell.x);
        for w in &widths {
            let last = *v.last().unwrap();
            v.push(last + w * k);
        }
        v
    } else {
        vec![cell.x; count + 1]
    };
    let rc = Arc::new(xs);
    *cell.xs.lock().unwrap_or_else(|e| e.into_inner()) = Some(rc.clone());
    rc
}

fn x_of_offset_in_cell(styles: &StyleMap, cell: &Cell, offset: usize) -> f32 {
    let xs = xs_of_cell(styles, cell);
    if xs.len() < 2 {
        return cell.x;
    }
    let i = (offset.saturating_sub(cell.start)).min(xs.len() - 1);
    xs[i]
}

fn line_of_offset_in(lines: &[Line], offset: usize) -> Option<usize> {
    if lines.is_empty() {
        return None;
    }
    let mut lo = 0usize;
    let mut hi = lines.len() - 1;
    let mut ans = 0usize;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let ln = &lines[mid];
        if offset < ln.start {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        } else if offset >= ln.end && mid < lines.len() - 1 {
            lo = mid + 1;
        } else {
            ans = mid;
            break;
        }
    }
    Some(ans)
}

/// 显示偏移区间 -> 矩形列表 (x, y, w, h)。`lines` 可以是整章行表，也可以是一页的行快照：
/// 行坐标与显示偏移都是绝对值，两条路径算出来的矩形完全一致。
fn rects_in_lines(
    lines: &[Line],
    pad_x: f32,
    styles: &StyleMap,
    start: usize,
    end: usize,
    to_descent: bool,
) -> Vec<(f32, f32, f32, f32)> {
    let mut out = Vec::new();
    if end <= start || lines.is_empty() {
        return out;
    }
    let begin = match line_of_offset_in(lines, start) {
        Some(i) => i,
        None => return out,
    };
    for li in begin..lines.len() {
        let ln = &lines[li];
        if ln.start > end {
            break;
        }
        if ln.end < start {
            continue;
        }
        if ln.cells.is_empty() {
            if start <= ln.start && ln.start < end {
                let h = if ln.height > 0.0 { ln.height } else { 1.0 };
                push_rect(&mut out, (pad_x, ln.y_top, 3.0, h));
            }
            continue;
        }
        for cell in &ln.cells {
            if cell.kind == CellKind::Text {
                let mut s = start.max(cell.start);
                if to_descent && li == begin {
                    // 划线不包含行首空格（首行缩进），从第一个实字起画。
                    while s < end.min(cell.end) {
                        match cell.text.chars().nth(s - cell.start) {
                            Some(c) if matches!(c, ' ' | '\t' | '\u{3000}' | '\u{a0}') => {
                                s += 1;
                            }
                            _ => break,
                        }
                    }
                }
                let e = end.min(cell.end);
                if e <= s {
                    continue;
                }
                let x0 = x_of_offset_in_cell(styles, cell, s);
                let mut x1 = x_of_offset_in_cell(styles, cell, e);
                if x1 - x0 < 0.5 {
                    x1 = x0 + 1.0;
                }
                // 选区按字形实际占位取高度（ascent/descent 含 hhea 行距余量，
                // 直接用会让文字贴在色块底端），改为按 em 比例贴着基线取带。
                let (top, h) = match style_metrics_in(styles, &cell.style) {
                    Some(m) if m.px > 0.0 => {
                        let baseline = cell.bottom - m.descent;
                        let t = baseline - m.px * 0.88;
                        let b = if to_descent {
                            cell.bottom
                        } else {
                            baseline + m.px * 0.16
                        };
                        (t, (b - t).max(1.0))
                    }
                    _ => (cell.top, (cell.bottom - cell.top).max(1.0)),
                };
                push_rect(&mut out, (x0, top, x1 - x0, h));
            } else {
                let b = match &cell.r#box {
                    Some(b) => b,
                    None => continue,
                };
                if b.kind == BoxKind::Ruby {
                    if start <= cell.start && cell.start <= end {
                        push_rect(
                            &mut out,
                            (cell.x, cell.top, cell.width, cell.bottom - cell.top),
                        );
                    }
                } else if cell.start < end && cell.start + 1 > start {
                    push_rect(
                        &mut out,
                        (cell.x, cell.top, cell.width, cell.bottom - cell.top),
                    );
                }
            }
        }
    }
    out
}

/// 一次排版的结果（不可变几何 + 可查询结构）。
pub struct Layout {
    pub lines: Vec<Line>,
    pub pad_x: f32,
    pub total_height: f32,
    tops: Vec<f32>,
    styles: Arc<StyleMap>,
    page_cache: RefCell<Option<(f32, f32, Rc<Vec<(usize, usize)>>)>>,
}

impl Layout {
    pub fn new(
        lines: Vec<Line>,
        pad_x: f32,
        styles: Arc<StyleMap>,
    ) -> Self {
        let total_height = lines
            .last()
            .map(|l| l.y_top + l.height)
            .unwrap_or(0.0);
        let tops: Vec<f32> = lines.iter().map(|l| l.y_top).collect();
        Layout {
            lines,
            pad_x,
            total_height,
            tops,
            styles,
            page_cache: RefCell::new(None),
        }
    }

    /// 按画布 y 坐标二分定位所在行（越界钳到首行/末行）。
    pub fn line_index_at_y(&self, y: f32) -> Option<usize> {
        if self.lines.is_empty() {
            return None;
        }
        if y <= 0.0 {
            return Some(0);
        }
        let mut i = bisect_right_f32(&self.tops, y) as isize - 1;
        if i < 0 {
            i = 0;
        }
        if i as usize >= self.lines.len() {
            i = self.lines.len() as isize - 1;
        }
        Some(i as usize)
    }

    /// 按显示偏移二分定位所在行（空行也占一个区间）。
    pub fn line_of_offset(&self, offset: usize) -> Option<usize> {
        line_of_offset_in(&self.lines, offset)
    }

    /// 返回覆盖 [top, bottom] 可见范围的行下标区间（上下各留 1 行余量）。
    pub fn visible_range(&self, top: f32, bottom: f32) -> (usize, usize) {
        if self.lines.is_empty() {
            return (0, 0);
        }
        let a = self.line_index_at_y(top).unwrap_or(0);
        let b = self.line_index_at_y(bottom).unwrap_or(0);
        (
            a.saturating_sub(1),
            (b + 1).min(self.lines.len() - 1),
        )
    }

    fn style_metrics(&self, style: &str) -> Option<&StyleMetrics> {
        style_metrics_in(&self.styles, style)
    }

    fn char_width(&self, style: &str, ch: char) -> f32 {
        char_width_in(&self.styles, style, ch)
    }

    /// 画布坐标 -> 显示偏移。
    pub fn offset_at(&self, x: f32, y: f32) -> usize {
        let li = match self.line_index_at_y(y) {
            Some(i) => i,
            None => return 0,
        };
        let ln = &self.lines[li];
        let mut best = ln.start;
        for cell in &ln.cells {
            if x < cell.x {
                return best;
            }
            if x <= cell.x + cell.width {
                if cell.kind == CellKind::Text {
                    return self.offset_in_text(cell, x);
                }
                return cell.start;
            }
            best = cell.end;
        }
        best
    }

    /// 画布坐标 -> 显示偏移（严格命中版）。
    /// 只有落在字形实际覆盖的横 / 纵范围内才算命中：空行、行首缩进、
    /// 行尾余白、页面上下留白都返回 `None`，点空白不会再弹选词 / 划线浮窗。
    pub fn hit_at(&self, x: f32, y: f32) -> Option<usize> {
        let li = self.line_index_at_y(y)?;
        let ln = &self.lines[li];
        // 行内字形覆盖范围：跳过纯空白 run 与分隔线，只取真有字 / 图的部分。
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        let mut style: Option<&str> = None;
        for cell in &ln.cells {
            if cell.kind == CellKind::Text && cell.text.trim().is_empty() {
                continue;
            }
            if let Some(b) = cell.r#box.as_ref() {
                if b.kind == BoxKind::Hr {
                    continue;
                }
            }
            if cell.width <= 0.0 {
                continue;
            }
            lo = lo.min(cell.x);
            hi = hi.max(cell.x + cell.width);
            if style.is_none() && !cell.style.is_empty() {
                style = Some(cell.style.as_str());
            }
        }
        if hi <= lo {
            return None;
        }
        // 横向容差：半个字宽，正好贴边点也能命中。
        let tol = style.map_or(0.0, |s| self.char_width(s, '中') * 0.5);
        if x < lo - tol || x > hi + tol {
            return None;
        }
        // 纵向以文字行本身为准（与选区同口径：基线上下 0.88em / 0.16em），
        // 再各放宽 3px；行盒上下留白、行间距都不算命中，避免整行高度都能触发。
        let em = self
            .style_metrics(style.unwrap_or("base"))
            .map(|m| m.px)
            .unwrap_or(0.0);
        let (band_top, band_bottom) = if em > 0.0 {
            (ln.baseline - em * 0.88, ln.baseline + em * 0.16)
        } else {
            (ln.y_top, ln.y_top + ln.height)
        };
        if y < band_top - 3.0 || y > band_bottom + 3.0 {
            return None;
        }
        Some(self.offset_at(x, y))
    }

    fn xs_of(&self, cell: &Cell) -> Arc<Vec<f32>> {
        xs_of_cell(&self.styles, cell)
    }

    fn offset_in_text(&self, cell: &Cell, x: f32) -> usize {
        let xs = self.xs_of(cell);
        if xs.len() < 2 {
            return cell.start;
        }
        let mut i = bisect_right_f32(&xs, x) as isize - 1;
        if i < 0 {
            i = 0;
        }
        if i > xs.len() as isize - 2 {
            i = xs.len() as isize - 2;
        }
        cell.start + i as usize
    }

    /// 显示偏移区间 -> 选区矩形列表 (x, y, w, h)。同行相邻的矩形会合并。
    pub fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        self.rects_for_range_impl(start, end, false)
    }

    /// 划线下缘用的矩形：底边取字形下缘（descent），与 ruby 行口径一致，
    /// 这样普通正文与带注音的行的划线不会一高一低。
    pub fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        self.rects_for_range_impl(start, end, true)
    }

    /// 划线命中：以画出来的那条线为中心，上下 16px、左右 8px。
    /// 线在字形下缘再往下 0.6px 处落笔，命中范围以线为中心上下对称：
    /// 上 16px 盖住整行字形（小字号也只有 20px 高，手指才按得中），
    /// 下 16px 容忍手指落在行间距里。
    pub fn hit_underline(&self, start: usize, end: usize, x: f32, y: f32) -> bool {
        for (rx, ry, rw, rh) in self.underline_rects_for_range(start, end) {
            let line_y = ry + rh + 0.6;
            if x >= rx - 8.0 && x <= rx + rw + 8.0 && (y - line_y).abs() <= 16.0 {
                return true;
            }
        }
        false
    }

    /// 点是否落在某个显示区间的行矩形内（用于折叠标签等可点击文字）。
    pub fn hit_range(&self, start: usize, end: usize, x: f32, y: f32) -> bool {
        for (rx, ry, rw, rh) in self.rects_for_range(start, end) {
            if x >= rx - 2.0 && x <= rx + rw + 2.0 && y >= ry - 4.0 && y <= ry + rh + 4.0 {
                return true;
            }
        }
        false
    }

    fn rects_for_range_impl(
        &self,
        start: usize,
        end: usize,
        to_descent: bool,
    ) -> Vec<(f32, f32, f32, f32)> {
        rects_in_lines(&self.lines, self.pad_x, &self.styles, start, end, to_descent)
    }

    /// 返回指定显示偏移所在行的顶部 y。
    pub fn offset_y(&self, offset: usize) -> f32 {
        match self.line_of_offset(offset) {
            Some(i) => self.lines[i].y_top,
            None => 0.0,
        }
    }
}

/// 渲染端只读的几何查询接口。
///
/// `Layout`（整章，UI 线程）与 `PageGeom`（单页副本，可跨线程）都实现它，
/// 绘制代码因此不必区分「整章版面」还是「预载页快照」。
pub trait Geom {
    fn lines(&self) -> &[Line];
    fn visible_range(&self, top: f32, bottom: f32) -> (usize, usize);
    fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)>;
    fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)>;
}

impl Geom for Layout {
    fn lines(&self) -> &[Line] {
        &self.lines
    }

    fn visible_range(&self, top: f32, bottom: f32) -> (usize, usize) {
        Layout::visible_range(self, top, bottom)
    }

    fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        Layout::rects_for_range(self, start, end)
    }

    fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        Layout::underline_rects_for_range(self, start, end)
    }
}

impl<T: Geom + ?Sized> Geom for std::rc::Rc<T> {
    fn lines(&self) -> &[Line] {
        (**self).lines()
    }

    fn visible_range(&self, top: f32, bottom: f32) -> (usize, usize) {
        (**self).visible_range(top, bottom)
    }

    fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        (**self).rects_for_range(start, end)
    }

    fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        (**self).underline_rects_for_range(start, end)
    }
}

impl<T: Geom + ?Sized> Geom for std::sync::Arc<T> {
    fn lines(&self) -> &[Line] {
        (**self).lines()
    }

    fn visible_range(&self, top: f32, bottom: f32) -> (usize, usize) {
        (**self).visible_range(top, bottom)
    }

    fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        (**self).rects_for_range(start, end)
    }

    fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        (**self).underline_rects_for_range(start, end)
    }
}

/// 一页的行快照：预载工作线程按它绘制，不依赖 UI 线程的版面缓存。
///
/// 行下标在快照内从 0 起，行坐标（`y_top` / `baseline` / `cell.x`）仍是整章的绝对值，
/// 绘制端照常按 `scroll` 平移，因此与 UI 线程现场绘制的成品逐像素一致。
pub struct PageGeom {
    lines: Vec<Line>,
    pad_x: f32,
    styles: Arc<StyleMap>,
}

impl PageGeom {
    /// 直接给出行表与样式：工作线程按任务下发的行数据构造。
    pub fn new(lines: Vec<Line>, pad_x: f32, styles: Arc<StyleMap>) -> Self {
        PageGeom {
            lines,
            pad_x,
            styles,
        }
    }
}

impl Geom for PageGeom {
    fn lines(&self) -> &[Line] {
        &self.lines
    }

    /// 快照只装一页：可见范围恒为整段（调用方总会显式给出 `page`）。
    fn visible_range(&self, _top: f32, _bottom: f32) -> (usize, usize) {
        (0, self.lines.len().saturating_sub(1))
    }

    fn rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        rects_in_lines(&self.lines, self.pad_x, &self.styles, start, end, false)
    }

    fn underline_rects_for_range(&self, start: usize, end: usize) -> Vec<(f32, f32, f32, f32)> {
        rects_in_lines(&self.lines, self.pad_x, &self.styles, start, end, true)
    }
}

/// 把 (文本, 原子盒, 样式区间) 排成行盒。
pub struct LayoutEngine {
    pub styles: Arc<StyleMap>,
    pub latin: HashMap<String, String>,
    latin_names: HashSet<String>,
}

impl LayoutEngine {
    pub fn new(styles: StyleMap) -> Self {
        Self::from_arc(Arc::new(styles))
    }

    /// 用共享的样式表构造（宽度缓存跨章复用）。
    pub fn from_arc(styles: Arc<StyleMap>) -> Self {
        LayoutEngine {
            styles,
            latin: HashMap::new(),
            latin_names: HashSet::new(),
        }
    }

    /// 设置「样式名 -> 西文样式名」映射（西文词块改用独立拉丁字体的度量量宽）。
    ///
    /// 参考实现只在用户配置了拉丁字体时才启用；Rust 端当前默认不区分西文，
    /// 保留接口以便后续接配置。
    #[allow(dead_code)]
    pub fn set_latin(&mut self, latin: HashMap<String, String>) {
        self.latin_names = latin.values().cloned().collect();
        self.latin = latin;
    }

    fn style_metrics(&self, name: &str) -> Option<&StyleMetrics> {
        self.styles
            .get(name)
            .or_else(|| self.styles.get("base"))
            .or_else(|| self.styles.values().next())
    }

    /// 量取（样式, 文本）宽度。
    pub fn measure(&self, style: &str, text: &str) -> f32 {
        match self.style_metrics(style) {
            Some(m) => m.measure(text),
            None => 0.0,
        }
    }

    /// 单字宽度（热循环直接查缓存）。
    pub fn char_width(&self, style: &str, ch: char) -> f32 {
        match self.style_metrics(style) {
            Some(m) => m.char_width(ch),
            None => 0.0,
        }
    }

    /// 批量预填某样式的字符宽度缓存（性能优化路径，参考实现排版前会预填）。
    #[allow(dead_code)]
    pub fn prewarm_chars(&self, style: &str, chars: impl IntoIterator<Item = char>) {
        if let Some(m) = self.style_metrics(style) {
            m.prewarm(chars);
        }
    }

    /// 一次排完全文并合成 Layout。
    #[allow(clippy::too_many_arguments)]
    pub fn layout(
        &self,
        text: &[char],
        boxes: &[InlineBox],
        style_ranges: &[(usize, usize, String)],
        width: f32,
        default_style: &str,
        rt_style: &str,
        ruby_gap: f32,
        pad_x: f32,
        pad_y: f32,
        line_spacing: f32,
        // 段距（段落分隔空行的高度倍数，1.0 为默认）。
        para_gap: f32,
        emph_ranges: &[(usize, usize)],
    ) -> Layout {
        let base = self.style_metrics(default_style);
        let ascent = base.map(|m| m.ascent).unwrap_or(0.0);
        let descent = base.map(|m| m.descent).unwrap_or(0.0);
        let linespace = base.map(|m| m.linespace).unwrap_or(0.0);

        let spacing = if line_spacing <= 0.0 { 1.0 } else { line_spacing };
        let spacing = spacing.clamp(0.8, 3.0);

        let n = text.len();
        let limit = (width - pad_x).max(1.0);

        let mut emph_flags: Option<Vec<u8>> = None;
        if !emph_ranges.is_empty() {
            let mut flags = vec![0u8; n];
            for &(a, b) in emph_ranges {
                let a = a.min(n);
                let b = b.min(n);
                if b > a {
                    flags[a..b].fill(1);
                }
            }
            emph_flags = Some(flags);
        }

        let mut boxes: Vec<InlineBox> = boxes.to_vec();
        let mut box_map: HashMap<usize, usize> = HashMap::new();
        for (idx, b) in boxes.iter().enumerate() {
            box_map.insert(b.offset, idx);
        }
        let mut box_offsets: Vec<usize> = box_map.keys().copied().collect();
        box_offsets.sort_unstable();

        let mut ranges: Vec<(usize, usize, String)> = style_ranges.to_vec();
        ranges.sort_by_key(|r| r.0);

        let mut b = LineBuilder {
            engine: self,
            text,
            kinds: kind_seq(text),
            boxes: &mut boxes,
            box_offsets,
            box_map,
            ranges,
            ri: 0,
            default_style,
            rt_style,
            ruby_gap,
            pad_x,
            ascent,
            descent,
            linespace,
            spacing,
            para_gap: para_gap.max(0.0),
            limit,
            lines: Vec::new(),
            cells: Vec::new(),
            x: pad_x,
            y: pad_y,
            prev_text_bottom: None,
            last_char: '\0',
            run_text: String::new(),
            run_len: 0,
            run_start: 0,
            run_style: default_style.to_string(),
            run_w: 0.0,
            emph_flags,
        };
        b.run();
        let cells: usize = b.lines.iter().map(|l| l.cells.len()).sum();
        let txt: usize = b
            .lines
            .iter()
            .flat_map(|l| l.cells.iter())
            .map(|c| c.text.len() + c.style.len() + c.r#box.as_ref().map(|b| b.base_text.len() + b.rt_text.len()).unwrap_or(0))
            .sum();
        crate::mem_stage(&format!(
            "layout b.run ({} 行 {} 单元 文本 {:.1}MB)",
            b.lines.len(),
            cells,
            txt as f64 / (1 << 20) as f64
        ));
        let lay = Layout::new(b.lines, pad_x, self.styles.clone());
        crate::mem_stage("layout Layout::new");
        lay
    }
}

struct LineBuilder<'a> {
    engine: &'a LayoutEngine,
    text: &'a [char],
    kinds: Vec<u8>,
    boxes: &'a mut Vec<InlineBox>,
    box_offsets: Vec<usize>,
    box_map: HashMap<usize, usize>,
    ranges: Vec<(usize, usize, String)>,
    ri: usize,
    default_style: &'a str,
    rt_style: &'a str,
    ruby_gap: f32,
    pad_x: f32,
    ascent: f32,
    descent: f32,
    linespace: f32,
    spacing: f32,
    para_gap: f32,
    limit: f32,
    lines: Vec<Line>,
    cells: Vec<Cell>,
    x: f32,
    y: f32,
    /// 上一行正文的底边（无正文的空行为 `None`）：注音带不许压到上一行的正文，
    /// 段内自动换行时只能把本行撑高。
    prev_text_bottom: Option<f32>,
    last_char: char,
    run_text: String,
    run_len: usize,
    run_start: usize,
    run_style: String,
    run_w: f32,
    emph_flags: Option<Vec<u8>>,
}

impl<'a> LineBuilder<'a> {
    /// 返回偏移 off 处的样式名（ri 指针单调前进，不回头扫描；未知样式退回正文样式）。
    fn style_at(&mut self, off: usize) -> String {
        while self.ri < self.ranges.len() && self.ranges[self.ri].1 <= off {
            self.ri += 1;
        }
        if self.ri < self.ranges.len() && self.ranges[self.ri].0 <= off {
            let st = &self.ranges[self.ri].2;
            if self.engine.styles.contains_key(st) {
                return st.clone();
            }
        }
        self.default_style.to_string()
    }

    /// 返回当前样式区间的结束偏移（当前位置不在区间内时返回 None）。
    fn range_end(&mut self, off: usize) -> Option<usize> {
        if self.ri < self.ranges.len() && self.ranges[self.ri].0 <= off {
            Some(self.ranges[self.ri].1)
        } else {
            None
        }
    }

    /// 把累积的同样式文本 run 合并成一个 text cell。
    fn flush_run(&mut self) {
        if self.run_len == 0 {
            return;
        }
        let txt = std::mem::take(&mut self.run_text);
        let start = self.run_start;
        let end = start + self.run_len;
        let w = self.run_w;
        let style = std::mem::take(&mut self.run_style);
        self.cells
            .push(Cell::text(self.x - w, w, start, end, style, txt));
        self.run_style = self.default_style.to_string();
        self.run_len = 0;
        self.run_w = 0.0;
    }

    /// 收掉当前行：有 cell 就成行，空行按 blank_at 记一个可点击偏移。
    /// `hard` 表示这行是被硬换行（`<br>` / 段落结束）收掉的，下一行属于新段落。
    fn flush_line(&mut self, blank_at: Option<usize>, hard: bool) {
        self.flush_run();
        if self.cells.is_empty() {
            if blank_at.is_none() {
                return;
            }
            let cells = Vec::new();
            self.y = self.finish_line(cells, blank_at, hard);
            self.x = self.pad_x;
            self.run_w = 0.0;
            return;
        }
        let cells = std::mem::take(&mut self.cells);
        self.y = self.finish_line(cells, blank_at, hard);
        self.x = self.pad_x;
        self.run_w = 0.0;
    }

    /// 解析注音实际使用的样式名（粗体底字用 rt_bold，与 `box_width` 同口径）。
    fn rt_style_name(&self, style: &str) -> &str {
        let base = if self.engine.styles.contains_key(style) {
            style
        } else {
            "base"
        };
        if is_bold_style(base) && self.engine.styles.contains_key("rt_bold") {
            return "rt_bold";
        }
        if self.engine.styles.contains_key(self.rt_style) {
            self.rt_style
        } else if self.engine.styles.contains_key("rt") {
            "rt"
        } else {
            "base"
        }
    }

    /// 底字样式的墨迹上缘（基线之上）；`text` 非空时按实际字形量，否则用采样值。
    fn ink_ascent(&self, style: &str, text: &str) -> f32 {
        self.engine
            .style_metrics(style)
            .map(|m| m.string_ink(text).0)
            .unwrap_or(self.ascent)
    }

    /// 注音样式的墨迹上缘 / 下缘（相对基线，正值）；按实际注音字形量。
    fn rt_ink(&self, style: &str, text: &str) -> (f32, f32) {
        self.engine
            .style_metrics(self.rt_style_name(style))
            .map(|m| m.string_ink(text))
            .unwrap_or((self.ascent, self.descent))
    }

    /// 注音墨迹带在基线之上的总高：底字墨迹上缘 + 间隙 + 注音墨迹高。
    ///
    /// 按墨迹（而不是字身 ascent + 字身 descent）算，注音才贴着正文排；
    /// 字身盒比墨迹高出 20% 以上，按字身排会在注音与底字之间空出半行。
    ///
    /// 这里用采样墨迹（字集最大值）而不是逐串实测值：采样值对所有注音行都一样，
    /// 行高才处处一致（逐串量会让行高随注音字形起伏，行距忽松忽紧）。
    fn ruby_band(&self, style: &str) -> f32 {
        let (ra, rd) = self
            .engine
            .style_metrics(self.rt_style_name(style))
            .map(|m| (m.ink_ascent, m.ink_descent))
            .unwrap_or((self.ascent, self.descent));
        let ba = self
            .engine
            .style_metrics(style)
            .map(|m| m.ink_ascent)
            .unwrap_or(self.ascent);
        ba + self.ruby_gap + rd + ra
    }

    /// 取原子盒（注音/图片/分隔线）宽度：首次计算后缓存到盒子上。
    fn box_width(&self, b: &mut InlineBox, style: &str, _rt_style: &str) -> f32 {
        let default_style = if self.engine.styles.contains_key(style) {
            style
        } else {
            "base"
        };
        let rt_style = self.rt_style_name(default_style);
        if b.width != 0.0 {
            return b.width;
        }
        if b.kind == BoxKind::Ruby {
            if b.base_width == 0.0 {
                b.base_width = self.engine.measure(default_style, &b.base_text) + b.base_img_w;
            }
            if b.rt_width == 0.0 {
                b.rt_width = self.engine.measure(rt_style, &b.rt_text);
            }
            b.rt_height = if b.rt_text.is_empty() {
                0.0
            } else if b.rt_height == 0.0 {
                // 注音带只占「字身」高度（ascent + descent）。这里若取 linespace，
                // 会把行间余量、行距倍数一起算进注音带，整行被抬高一大截，
                // 注音和正文之间空出一整行，看起来像多插了一个 <br>。
                self.engine
                    .styles
                    .get(rt_style)
                    .map(|m| m.ascent + m.descent)
                    .unwrap_or(0.0)
            } else {
                b.rt_height
            };
            b.width = b.base_width.max(b.rt_width);
        }
        b.width
    }

    /// 收尾一行：定基线/行高/注音上浮空间，写入 Line 并返回下一行的 y。
    fn finish_line(
        &mut self,
        mut cells: Vec<Cell>,
        blank_at: Option<usize>,
        hard: bool,
    ) -> f32 {
        let mut y = self.y;
        let mut ascent = self.ascent;
        let mut descent = self.descent;
        let mut linespace = self.linespace;
        for cell in &cells {
            if cell.style.starts_with("latin") {
                continue;
            }
            if let Some(m) = self.engine.styles.get(&cell.style) {
                if m.ascent > ascent {
                    ascent = m.ascent;
                }
                if m.descent > descent {
                    descent = m.descent;
                }
                if m.linespace > linespace {
                    linespace = m.linespace;
                }
            }
        }
        let extra_gap = (linespace * self.spacing - linespace).max(0.0);
        let half_gap = extra_gap / 2.0;
        let mut extra_top = half_gap;
        let extra_bottom = half_gap;
        // 注音带：按墨迹高度整体排进本行（行顶抬高注音带越出行顶的那部分）。
        // 段内自动换行与段落首行用同一套规则，注音行的行高处处一致；
        // 只有上一行的墨迹（图片/分隔线等）伸到本行行顶以下时，才额外再抬高，
        // 保证注音带顶不压到上一行墨迹。
        let clearance = match self.prev_text_bottom {
            Some(pb) => (pb + 2.0 - y).max(0.0),
            None => 0.0,
        };
        for cell in &cells {
            if cell.kind == CellKind::Box {
                if let Some(b) = &cell.r#box {
                    if b.kind == BoxKind::Ruby && !b.rt_text.is_empty() {
                        let want = (self.ruby_band(&cell.style) - ascent).max(0.0) + clearance;
                        if want > extra_top {
                            extra_top = want;
                        }
                    }
                }
            }
        }
        // 注音带多占的高度如果正好落在「段落分隔的空行」下面，就从那行空行里扣掉：
        // 空行只是段间距，被注音吃掉一部分不会挤到正文，段与段的视觉间距也不会被撑大。
        if extra_top > half_gap {
            if let Some(last) = self.lines.last_mut() {
                if last.cells.is_empty() {
                    let keep = self.linespace * 0.4;
                    let spare = (last.height - keep).max(0.0);
                    let steal = (extra_top - half_gap).min(spare);
                    last.height -= steal;
                    y -= steal;
                }
            }
        }
        let mut baseline = y + extra_top + ascent;
        let mut top_shift = 0.0f32;
        for cell in &cells {
            if cell.kind != CellKind::Box {
                continue;
            }
            if let Some(b) = &cell.r#box {
                if b.kind == BoxKind::Ruby || b.height <= 0.0 {
                    continue;
                }
                let over = (y + extra_top) - (baseline + descent - b.height);
                if over > top_shift {
                    top_shift = over;
                }
            }
        }
        if top_shift > 0.0 {
            baseline += top_shift;
            extra_top += top_shift;
        }
        let bottom_edge = baseline + descent;
        for cell in &mut cells {
            if cell.kind == CellKind::Text {
                cell.top = baseline - ascent;
                cell.bottom = baseline + descent;
                *cell.xs.lock().unwrap_or_else(|e| e.into_inner()) = None;
                continue;
            }
            let b = match &cell.r#box {
                Some(b) => b.clone(),
                None => continue,
            };
            if b.kind == BoxKind::Ruby {
                if b.rt_text.is_empty() {
                    cell.rt_baseline = baseline;
                    cell.top = baseline - ascent;
                    cell.bottom = baseline + descent;
                } else {
                    // 注音墨迹底边压在底字墨迹顶边之上 `ruby_gap` 处：
                    // rt 基线 = 底字墨迹顶 - 间隙 - 注音墨迹下缘，盒顶即墨迹上缘。
                    let (ra, rd) = self.rt_ink(&cell.style, &b.rt_text);
                    let rt_top = baseline
                        - self.ink_ascent(&cell.style, &b.base_text)
                        - self.ruby_gap
                        - rd
                        - ra;
                    cell.rt_baseline = rt_top + ra;
                    cell.top = rt_top;
                    cell.bottom = baseline + descent;
                }
            } else {
                cell.top = bottom_edge - b.height;
                cell.bottom = bottom_edge;
            }
        }
        let mut emph_y = -1.0f32;
        let mut emph_r = 0.0f32;
        if let Some(flags) = &self.emph_flags {
            let mut has_emph = false;
            for cell in &cells {
                let s = cell.start.min(flags.len());
                let e = cell.end.min(flags.len());
                if s < e && flags[s..e].iter().any(|&v| v != 0) {
                    has_emph = true;
                    break;
                }
            }
            if has_emph {
                emph_r = emph_dot_radius(linespace);
                let has_ruby = cells.iter().any(|c| {
                    c.kind == CellKind::Box
                        && c.r#box
                            .as_ref()
                            .map_or(false, |b| b.kind == BoxKind::Ruby && !b.rt_text.is_empty())
                });
                let (need, dot_off) = if has_ruby {
                    // 着重点落在注音带正中：注音带顶就是行顶，从行顶往下半个注音带高。
                    let (ra, rd) = self.rt_ink(self.default_style, "");
                    let off = ((baseline - ascent - y) - (ra + rd) / 2.0).max(0.0);
                    (y + emph_r + 1.0, off)
                } else {
                    (y + emph_r * 2.0 + 2.0, emph_r + 1.0)
                };
                let cur = baseline - ascent;
                if cur < need {
                    let shift = need - cur;
                    baseline += shift;
                    extra_top += shift;
                    for c in &mut cells {
                        c.top += shift;
                        c.bottom += shift;
                        if c.kind == CellKind::Box {
                            c.rt_baseline += shift;
                        }
                    }
                }
                emph_y = baseline - ascent - dot_off;
            }
        }
        // 记下本行正文的墨迹底边：下一行的注音带据此判断能上浮多少。
        // 正文按基线算（CJK 字形基本贴基线收笔，只让到 descent 里仍会蹭到字），
        // 图片 / 分隔线按盒底边算；空行与硬换行后的新段落记 None（头顶是段间距）。
        let mut ink_bottom: Option<f32> = None;
        for c in &cells {
            let bottom = if c.kind == CellKind::Box {
                match &c.r#box {
                    Some(b) if b.kind != BoxKind::Ruby => c.bottom,
                    _ => baseline,
                }
            } else {
                if c.text.is_empty() {
                    continue;
                }
                baseline
            };
            ink_bottom = Some(match ink_bottom {
                Some(v) => v.max(bottom),
                None => bottom,
            });
        }
        self.prev_text_bottom = if hard { None } else { ink_bottom };
        // 段落分隔的空行只承载段距：高度按段距倍数缩放，正文行不受影响。
        let height = if cells.is_empty() {
            (extra_top + linespace + extra_bottom) * self.para_gap
        } else {
            extra_top + linespace + extra_bottom
        };
        let (start, end) = if !cells.is_empty() {
            (cells[0].start, cells[cells.len() - 1].end)
        } else {
            let s = blank_at.unwrap_or(0);
            (s, s + 1)
        };
        let index = self.lines.len();
        let has_ink = !cells.is_empty();
        self.lines.push(Line {
            index,
            y_top: y,
            baseline,
            height,
            cells,
            start,
            end,
            emph_y,
            emph_r,
            ink_top: if has_ink { Some(y + extra_top) } else { None },
            ink_bottom,
        });
        y + height
    }

    fn run(&mut self) {
        let n = self.text.len();
        let mut i = 0usize;
        let mut bi = 0usize;
        let nb = self.box_offsets.len();
        while i < n {
            while bi < nb && self.box_offsets[bi] < i {
                bi += 1;
            }
            if bi < nb && self.box_offsets[bi] == i {
                let b_idx = self.box_map[&i];
                let mut bx = self.boxes[b_idx].clone();
                self.flush_run();
                if bx.kind == BoxKind::Hr {
                    if !self.cells.is_empty() {
                        self.flush_line(None, true);
                    }
                    bx.width = (self.limit - self.pad_x).max(1.0);
                }
                let st = self.style_at(i);
                let w = self.box_width(&mut bx, &st, self.rt_style);
                if !self.cells.is_empty() && self.x + w > self.limit + EPS {
                    self.flush_line(None, false);
                }
                let span = bx.span;
                let cell = Cell::atomic(self.x, w, bx.offset, bx.offset + span, st, bx);
                self.cells.push(cell);
                self.x += w;
                i += span;
                bi += 1;
                continue;
            }

            let k = self.kinds[i];
            if k == KIND_BR {
                self.flush_run();
                if !self.cells.is_empty() {
                    self.cells.push(Cell::text(
                        self.x,
                        0.0,
                        i,
                        i + 1,
                        self.default_style.to_string(),
                        String::new(),
                    ));
                    self.flush_line(None, true);
                } else {
                    self.flush_line(Some(i), true);
                }
                i += 1;
                self.last_char = '\0';
                continue;
            }

            let mut j = i;
            match k {
                KIND_WORD => {
                    while j < n && self.kinds[j] == KIND_WORD {
                        if bi < nb && self.box_offsets[bi] == j {
                            break;
                        }
                        j += 1;
                    }
                    if !self.engine.latin.is_empty() {
                        while j < n && is_ascii_punct(self.text[j]) {
                            if bi < nb && self.box_offsets[bi] == j {
                                break;
                            }
                            j += 1;
                        }
                    }
                }
                KIND_SPACE => {
                    while j < n && self.kinds[j] == KIND_SPACE {
                        if bi < nb && self.box_offsets[bi] == j {
                            break;
                        }
                        j += 1;
                    }
                }
                _ => {
                    j = i + 1;
                    while j < n && self.kinds[j] == KIND_CHAR {
                        if bi < nb && self.box_offsets[bi] == j {
                            break;
                        }
                        j += 1;
                    }
                }
            }
            if j <= i {
                j = i + 1;
            }

            let mut pos = i;
            while pos < j {
                let mut st = self.style_at(pos);
                let mut nxt = j;
                if let Some(re) = self.range_end(pos) {
                    if re < nxt {
                        nxt = re;
                    }
                }
                if nxt <= pos {
                    nxt = pos + 1;
                }
                if k == KIND_CHAR {
                    let mut p = pos;
                    while p < nxt {
                        let piece = self.text[p];
                        let w = self.engine.char_width(&st, piece);
                        if (!self.cells.is_empty() || self.run_len > 0)
                            && self.x + w > self.limit + EPS
                            && !NO_START.contains(piece)
                            && !NO_END.contains(self.last_char)
                        {
                            self.flush_run();
                            self.flush_line(None, false);
                        }
                        if self.run_len > 0 && self.run_style != st {
                            self.flush_run();
                        }
                        if self.run_len == 0 {
                            self.run_start = p;
                            self.run_style = st.clone();
                        }
                        self.run_text.push(piece);
                        self.run_len += 1;
                        self.run_w += w;
                        self.x += w;
                        self.last_char = piece;
                        p += 1;
                    }
                    pos = nxt;
                    continue;
                }

                let piece: String = self.text[pos..nxt].iter().collect();
                if piece.is_empty() {
                    break;
                }
                if k == KIND_WORD && !self.engine.latin.is_empty() {
                    if let Some(lat) = self.engine.latin.get(&st) {
                        st = lat.clone();
                    }
                } else if k == KIND_SPACE
                    && self.run_len > 0
                    && self.engine.latin_names.contains(&self.run_style)
                {
                    st = self.run_style.clone();
                }
                let w = self.engine.measure(&st, &piece);
                if (!self.cells.is_empty() || self.run_len > 0)
                    && self.x + w > self.limit + EPS
                {
                    if piece.trim().is_empty() {
                        self.flush_run();
                        let end = pos + piece.chars().count();
                        self.cells.push(Cell::text(
                            self.x,
                            w,
                            pos,
                            end,
                            st.clone(),
                            piece.clone(),
                        ));
                        self.x += w;
                        self.flush_line(None, false);
                        pos = nxt;
                        continue;
                    }
                    let first = piece.chars().next().unwrap_or('\0');
                    if !NO_START.contains(first) && !NO_END.contains(self.last_char) {
                        self.flush_run();
                        self.flush_line(None, false);
                    }
                }
                if self.run_len > 0 && self.run_style != st {
                    self.flush_run();
                }
                if self.run_len == 0 {
                    self.run_start = pos;
                    self.run_style = st.clone();
                }
                self.run_text.push_str(&piece);
                self.run_len += piece.chars().count();
                self.run_w += w;
                self.x += w;
                self.last_char = piece.chars().last().unwrap_or('\0');
                pos = nxt;
            }
            i = j;
        }
        self.flush_line(None, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 构造测试样式表：全角 16px / 半角 8px，行距 21.85。
    fn styles() -> StyleMap {
        let mut m = StyleMap::new();
        m.insert(
            "base".to_string(),
            StyleMetrics::new(16.0, 16.0, 4.0, 21.85, |s: &str| {
                s.chars()
                    .map(|c| if crate::text::is_wide(c) { 16.0 } else { 8.0 })
                    .sum()
            }),
        );
        m.insert(
            "rt".to_string(),
            StyleMetrics::new(10.0, 10.0, 2.0, 14.0, |s: &str| {
                s.chars()
                    .map(|c| if crate::text::is_wide(c) { 10.0 } else { 5.0 })
                    .sum()
            }),
        );
        m.insert(
            "h4".to_string(),
            StyleMetrics::new(19.0, 19.0, 5.0, 25.0, |s: &str| {
                s.chars()
                    .map(|c| if crate::text::is_wide(c) { 19.0 } else { 9.5 })
                    .sum()
            }),
        );
        m
    }

    fn layout(text: &str, boxes: Vec<InlineBox>, ranges: Vec<(usize, usize, String)>) -> Layout {
        layout_with(styles(), text, boxes, ranges)
    }

    fn layout_with(
        styles: StyleMap,
        text: &str,
        boxes: Vec<InlineBox>,
        ranges: Vec<(usize, usize, String)>,
    ) -> Layout {
        let engine = LayoutEngine::new(styles);
        let chars: Vec<char> = text.chars().collect();
        engine.layout(
            &chars,
            &boxes,
            &ranges,
            600.0,
            "base",
            "rt",
            1.0,
            15.0,
            0.0,
            1.0,
            1.0,
            &[],
        )
    }

    /// 注音底字量宽必须用该偏移处的样式（标题里的底字按标题字号量），否则绘制时底字变宽会压字。
    #[test]
    fn ruby_base_width_follows_offset_style() {
        let lay = layout(
            "\u{fffc}尾",
            vec![InlineBox::ruby(0, "茉莉花", "まつりか")],
            vec![(0, 1, "h4".to_string())],
        );
        let cell = &lay.lines[0].cells[0];
        let b = cell.r#box.as_ref().unwrap();
        assert_eq!(b.kind, BoxKind::Ruby);
        // 底字 3 个全角字按 h4(19px) 量宽 -> 57；注音 4 个半角假名按 rt(10px) -> 40
        assert!((b.base_width - 57.0).abs() < 0.01, "base_width={}", b.base_width);
        assert!((b.rt_width - 40.0).abs() < 0.01, "rt_width={}", b.rt_width);
        assert!((cell.width - 57.0).abs() < 0.01);
    }

    /// 图片盒底端对齐基线（基线+descent），高度即图片高度，不额外抬升。
    #[test]
    fn image_box_sits_on_baseline() {
        let mut img = InlineBox::image(0, "a.png", 32.0);
        img.width = 26.67;
        let lay = layout("\u{fffc}", vec![img], Vec::new());
        let line = &lay.lines[0];
        let cell = &line.cells[0];
        assert!((cell.bottom - (line.baseline + 4.0)).abs() < 0.01);
        assert!((cell.top - (cell.bottom - 32.0)).abs() < 0.01);
        assert!((cell.width - 26.67).abs() < 0.01);
    }

    /// 注音盒抬高行顶：rt_top = baseline - 底字墨迹顶 - gap - 注音墨迹高。
    /// 注音带整体排进本行（行顶抬到注音带顶），行高只多出注音带越出字身的那部分。
    #[test]
    fn ruby_box_raises_line_top() {
        let lay = layout("\u{fffc}", vec![InlineBox::ruby(0, "雨", "あめ")], Vec::new());
        let line = &lay.lines[0];
        let cell = &line.cells[0];
        let b = cell.r#box.as_ref().unwrap();
        // 测试样式墨迹 = 字身高度：盒顶 = 基线 - 底字墨迹顶(16) - gap(1) - rt 墨迹高(12)
        let expect_top = line.baseline - 16.0 - 1.0 - b.rt_height;
        assert!((cell.top - expect_top).abs() < 0.01);
        // 注音带顶正好落在行顶：行高只多出注音带越出字身 ascent 的那部分。
        assert!(
            (cell.top - line.y_top).abs() < 0.01,
            "注音带顶 {} 应贴行顶 {}",
            cell.top,
            line.y_top
        );
        let normal = 21.85;
        let band = 1.0 + b.rt_height;
        assert!(
            (line.height - (normal + band)).abs() < 0.01,
            "注音行高 {} 应为 {}",
            line.height,
            normal + band
        );
    }

    /// 段内自动换行的注音行：上一行正文就在头顶，注音带不许压上去，
    /// 只能把本行撑高（行高变大，注音带顶仍在上一行正文之下）。
    #[test]
    fn wrapped_ruby_line_does_not_overlap_previous_text() {
        let text = format!("{}\u{fffc}{}", "甲".repeat(36), "乙".repeat(8));
        let lay = layout(
            &text,
            vec![InlineBox::ruby(36, "雨", "あめ")],
            Vec::new(),
        );
        assert!(lay.lines.len() >= 2, "样本必须换行");
        let prev = &lay.lines[0];
        let cur = &lay.lines[1];
        let ruby = cur
            .cells
            .iter()
            .find(|c| {
                c.r#box
                    .as_ref()
                    .is_some_and(|b| b.kind == BoxKind::Ruby && !b.rt_text.is_empty())
            })
            .expect("换行行首应为注音盒");
        assert!(
            ruby.top >= prev.baseline - 0.01,
            "注音带顶 {} 压到了上一行正文基线 {}",
            ruby.top,
            prev.baseline
        );
        // 撑高后行高必须大于普通行，注音带才装得进本行。
        let normal = 21.85;
        assert!(
            cur.height > normal + 0.5,
            "注音行高 {} 没撑开，注音带无处安放",
            cur.height
        );
    }

    /// 段落（硬换行）首行带注音 vs 段内自动换行带注音：两种情形行高必须一致，
    /// 否则相邻注音行的注音与底字间距、行距看上去一高一低。
    #[test]
    fn ruby_line_height_same_wrapped_or_paragraph_start() {
        // 真实字体的字身 ascent/descent 比字形墨迹大得多（为符号/变音留余量），
        // 这里按实测墨迹重建样式：注音带必须按墨迹排，rt 才会贴着 rb。
        fn styles_with_ink() -> StyleMap {
            let mut m = styles();
            m.get_mut("base").unwrap().set_ink(12.8, 1.6);
            m.get_mut("rt").unwrap().set_ink(8.0, 1.0);
            m
        }
        let wrapped = format!("{}\u{fffc}{}", "甲".repeat(36), "乙".repeat(8));
        let lay1 = layout_with(
            styles_with_ink(),
            &wrapped,
            vec![InlineBox::ruby(36, "雨", "あめ")],
            Vec::new(),
        );
        assert!(lay1.lines.len() >= 2, "样本必须换行");
        let para = format!("{}\n\u{fffc}", "甲".repeat(8));
        let lay2 = layout_with(
            styles_with_ink(),
            &para,
            vec![InlineBox::ruby(9, "雨", "あめ")],
            Vec::new(),
        );
        assert_eq!(lay2.lines.len(), 2, "硬换行必须分成两行");
        let h1 = lay1.lines[1].height;
        let h2 = lay2.lines[1].height;
        assert!(
            (h1 - h2).abs() < 0.01,
            "段内换行注音行高 {h1} 与段首注音行高 {h2} 不一致"
        );
        // 行高一致还不够：注音与底字之间的实际间距也必须一样。
        for (name, lay) in [("段内换行", &lay1), ("段首", &lay2)] {
            let line = &lay.lines[1];
            let cell = line
                .cells
                .iter()
                .find(|c| {
                    c.r#box
                        .as_ref()
                        .is_some_and(|b| b.kind == BoxKind::Ruby && !b.rt_text.is_empty())
                })
                .expect("第二行应有注音盒");
            let base_ink_top = line.baseline - 12.8;
            let rt_ink_bottom = cell.rt_baseline + 1.0;
            let gap = base_ink_top - rt_ink_bottom;
            assert!(
                (gap - 1.0).abs() < 0.01,
                "{name}的 rt 与 rb 墨迹间距为 {gap}，应与 ruby_gap=1.0 一致"
            );
        }
    }

    /// 选区带按字号贴基线：不覆盖整行行距余量，底端略低于基线。
    #[test]
    fn selection_band_hugs_baseline() {
        let text = "天地玄黄".repeat(4);
        let lay = layout(&text, Vec::new(), Vec::new());
        let line = &lay.lines[0];
        let rects = lay.rects_for_range(line.start, line.start + (line.end - line.start));
        assert!(!rects.is_empty(), "整行选中应产生选区矩形");
        let (_, top, _, h) = rects[0];
        let baseline = line.baseline;
        assert!(
            (top - (baseline - 16.0 * 0.88)).abs() < 0.01,
            "选区顶应贴基线之上 0.88em: top={top} baseline={baseline}"
        );
        assert!(
            (top + h - (baseline + 16.0 * 0.16)).abs() < 0.01,
            "选区底应略低于基线 0.16em"
        );
        assert!(h < line.height, "选区高度应小于行高，不覆盖行距余量");
    }

    /// 严格命中：只有字形覆盖的位置才算命中。
    /// 行尾余白、行首缩进之外、空行都不该返回偏移，否则整行只有头几个字
    /// 也能在后面一大片空白处长按唤出选词 / 划线浮窗。
    #[test]
    fn hit_at_skips_trailing_blank() {
        let lay = layout("天地玄黄\n\n宇宙洪荒日月盈昃", Vec::new(), Vec::new());
        let l0 = &lay.lines[0];
        let mid = l0.baseline;
        // 首行 4 个全角字：覆盖 15..79，行尾空白不命中
        assert!(lay.hit_at(200.0, mid).is_none(), "行尾空白不该命中");
        // 行首缩进之外（半个字容差以外）不命中
        assert!(lay.hit_at(0.0, mid).is_none(), "行首左侧不该命中");
        // 字形上命中，偏移落在首字
        assert_eq!(lay.hit_at(23.0, mid), Some(0), "首字上应命中");
        // 纵向按文字行 ±3px：字形带内命中，行盒上缘之外（行距留白）不命中。
        let glyph_top = l0.baseline - 16.0 * 0.88;
        assert_eq!(
            lay.hit_at(23.0, glyph_top + 2.0),
            Some(0),
            "字形带内应命中"
        );
        assert!(
            lay.hit_at(23.0, glyph_top - 5.0).is_none(),
            "字形带上方 5px 不该命中"
        );
        // 空行（只有换行）整行不命中
        let l1 = &lay.lines[1];
        let y1 = l1.baseline;
        assert!(lay.hit_at(23.0, y1).is_none(), "空行不该命中");
    }

    /// 行内文本不越界：任何 text cell 的右缘不得超过排版宽度。
    #[test]
    fn text_cells_stay_inside_width() {
        let text = "天地玄黄宇宙洪荒日月盈昃辰宿列张寒来暑往秋收冬藏闰余成岁律吕调阳".repeat(6);
        let lay = layout(&text, Vec::new(), Vec::new());
        for line in &lay.lines {
            for cell in &line.cells {
                assert!(
                    cell.x + cell.width <= 600.0 - 15.0 + 0.01,
                    "cell 越界: x={} w={}",
                    cell.x,
                    cell.width
                );
            }
        }
    }
}