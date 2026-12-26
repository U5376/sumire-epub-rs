//! 排版引擎（1:1 移植 `reader_view.py` 的 `LayoutEngine` / `Layout`）。
//!
//! 输入：显示文本（字符数组）、原子盒（注音/图片/分隔线）、样式区间、宽度与间距；
//! 输出：行盒（`Vec<Line>`），行内按同样式文本 run 或原子盒切成 `Cell`。

pub mod metrics;
pub mod page;

use std::collections::{HashMap, HashSet};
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
    /// 两端对齐（均等割り）给每个字加宽的空隙：绘制时字距按「字宽 + stretch」推进，
    /// `width` 里已包含 `(字数 - 1) * stretch`，两处必须同源，否则字形与命中框错位。
    pub stretch: f32,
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
            stretch: self.stretch,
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
            stretch: 0.0,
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
            stretch: 0.0,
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
    /// 本行划线中心线的绝对 y（落在本行字形墨迹下缘之下，见 [`underline_y`]）。
    ///
    /// 由 [`Layout::new`] 统一算好，随行表一起切进页面快照：
    /// 绘制端若自己去查下一行，页面快照（只有一页的行）就查不到，同一页在
    /// UI 线程直绘与后台预绘之间会差出几个像素。
    pub under_y: f32,
    /// 划线中心线到本行**实测**字形墨迹下缘的距离（行距压紧时会被收回到 0）。
    ///
    /// 存下来是因为划线用的墨迹是按逐字 outline 量的，比 [`Line::ink_bottom`]
    /// （按样式 descent，含 hhea 行距余量）更贴字脚，两个值并不相等。笔记标记
    /// 竖直居中挂在划线上，上缘能往上探多远就得看这个实测空档。
    pub under_gap: f32,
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
            under_y: 0.0,
            under_gap: 0.0,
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
        // 两端对齐时 `width` 里含 `(字数 - 1) * stretch` 的空隙，先把这部分扣掉再
        // 按字宽比例缩放，最后逐字补回 stretch：与绘制端「字宽 + stretch」逐字推进同源。
        // 末字之后不再补 stretch：它属于「与下一个 cell 之间的空隙」，
        // 补上去会让本 cell 的右缘越过自身宽度（行尾多出一截、行末划线伸到边距外）。
        let n = widths.len() as f32;
        let k = ((cell.width - cell.stretch * (n - 1.0).max(0.0)) / total).max(0.0);
        let mut v = Vec::with_capacity(widths.len() + 1);
        v.push(cell.x);
        for (i, w) in widths.iter().enumerate() {
            let last = *v.last().unwrap();
            let st = if i + 1 < widths.len() { cell.stretch } else { 0.0 };
            v.push(last + w * k + st);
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

/// 划线中心线落在字形墨迹下缘之下多远。
///
/// 这个距离不是拍出来的，是从笔记标记的几何反推的下限：标记 11px 高、
/// 以划线中心线为轴上下各露一半，上缘要探出线中心 5.5px，再留 0.5px 视觉空隙，
/// 线中心就必须离字脚 6px 以上，标记上缘才不会顶进本行字形。
/// 划线本身是 2.5px 粗的带子（中心线上下各一半），所以字脚到线之间
/// 视觉上是「5.5px 空隙 + 标记上半截」。
pub const UNDERLINE_GAP: f32 = 6.0;
/// 划线离下一行墨迹至少留出的空隙，压不进去就贴紧本行字脚。
const UNDERLINE_CLEAR: f32 = 2.0;

/// 第 `li` 行划线中心线的绝对 y，以及它离本行实测墨迹下缘的距离。
///
/// 按墨迹（而不是字身 descent）算：descent 含 hhea 的行距余量，多数 CJK 字形
/// 只探到它的一半，按 descent 画线就会在字脚下方空出一条明显的白缝。
/// 行距压紧时自动收回，保证不压到下一行墨迹。结果存在 [`Line::under_y`] /
/// [`Line::under_gap`] 里，页面快照（只带一页的行）因此和整章行表算出一致的值。
fn underline_y(lines: &[Line], li: usize, styles: &StyleMap) -> (f32, f32) {
    let ln = &lines[li];
    // 本行墨迹下缘：逐格量实际字形（注音行里底字是盒，量不到就退回样式采样值）。
    let mut desc = 0.0f32;
    for c in &ln.cells {
        if c.kind != CellKind::Text || c.text.is_empty() {
            continue;
        }
        if let Some(m) = style_metrics_in(styles, &c.style) {
            desc = desc.max(m.string_ink(&c.text).1);
        }
    }
    if desc <= 0.0 {
        let style = ln
            .cells
            .iter()
            .map(|c| c.style.as_str())
            .find(|s| !s.is_empty())
            .unwrap_or("base");
        desc = style_metrics_in(styles, style)
            .map(|m| m.ink_descent)
            .unwrap_or(0.0);
    }
    let ink_bottom = ln.baseline + desc;
    let gap = match lines[li + 1..].iter().find_map(|l| l.ink_top) {
        Some(top) => (top - ink_bottom - UNDERLINE_CLEAR).clamp(0.0, UNDERLINE_GAP),
        None => UNDERLINE_GAP,
    };
    (ink_bottom + gap, gap)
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
        // 区间是半开的 `[start, end)`：`end` 恰好落在换行处时，
        // 下一行（`ln.start == end`）一个字都不该被画进去。
        if ln.start >= end {
            break;
        }
        if ln.end <= start {
            continue;
        }
        if ln.cells.is_empty() {
            if start <= ln.start && ln.start < end {
                let h = if ln.height > 0.0 { ln.height } else { 1.0 };
                push_rect(&mut out, (pad_x, ln.y_top, 3.0, h));
            }
            continue;
        }
        // 划线整体贴着本行字脚：逐行算一条中心线，同一行的各字共用它，
        // 线才不会一行高一行的低，也不会在注音盒处断开。
        //
        // 相邻 cell 之间还留着两端对齐的 stretch（`x += 字宽 + stretch` 逐字推进，
        // 每个 cell 都吞下了尾随那一份）。矩形一律画到「下一个 cell 的左缘」，
        // 把这份空隙并进来：注音盒本身不参与拉伸，不并的话它左右各露一条白缝。
        for (ci, cell) in ln.cells.iter().enumerate() {
            let next_x = ln.cells.get(ci + 1).map(|c| c.x);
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
                let mut x1 = match next_x {
                    // 覆盖到本 cell 末尾时把到下一格的空隙也画上（见上面的说明）。
                    Some(nx) if e >= cell.end => nx.max(x_of_offset_in_cell(styles, cell, e)),
                    _ => x_of_offset_in_cell(styles, cell, e),
                };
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
                            ln.under_y
                        } else {
                            baseline + m.px * 0.16
                        };
                        (t, (b - t).max(1.0))
                    }
                    _ => {
                        let b = if to_descent { ln.under_y } else { cell.bottom };
                        (cell.top, (b - cell.top).max(1.0))
                    }
                };
                push_rect(&mut out, (x0, top, x1 - x0, h));
            } else {
                let b = match &cell.r#box {
                    Some(b) => b,
                    None => continue,
                };
                if b.kind == BoxKind::Ruby {
                    if start <= cell.start && cell.start < end {
                        // 注音盒的矩形从注音上缘到本行划线中心线：底边与同行正文同一条，
                        // 线才不会在注音处断成两截、也不会在注音两侧空出一截。
                        let bot = if to_descent { ln.under_y } else { cell.bottom };
                        let right = next_x.map_or(cell.x + cell.width, |nx| nx);
                        push_rect(
                            &mut out,
                            (cell.x, cell.top, (right - cell.x).max(1.0), bot - cell.top),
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
    // 用 Mutex<Arc> 而不是 RefCell<Rc>：章节版面现在会在后台预载线程里构建后再交回 UI，
// Layout 需要 Send；分页结果仍按 (height, pad) 缓存并跨线程安全共享。
    page_cache: Mutex<Option<(f32, f32, Arc<Vec<(usize, usize)>>)>>,
}

impl Layout {
    pub fn new(
        mut lines: Vec<Line>,
        pad_x: f32,
        styles: Arc<StyleMap>,
    ) -> Self {
        let ys: Vec<(f32, f32)> = (0..lines.len())
            .map(|i| underline_y(&lines, i, &styles))
            .collect();
        for (l, (y, gap)) in lines.iter_mut().zip(ys) {
            l.under_y = y;
            l.under_gap = gap;
        }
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
            page_cache: Mutex::new(None),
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
    /// 线落在字形下缘再往下的行间空白里（见 [`UNDERLINE_GAP`]），命中范围以线为中心对称：
    /// 上 16px 盖住整行字形（小字号也只有 20px 高，手指才按得中），
    /// 下 16px 容忍手指落在行间距里。
    pub fn hit_underline(&self, start: usize, end: usize, x: f32, y: f32) -> bool {
        for (rx, ry, rw, rh) in self.underline_rects_for_range(start, end) {
            // 矩形下缘就是划线的中心线（下移量已在排版里算进矩形高度）。
            let line_y = ry + rh;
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
        let spacing = spacing.clamp(0.5, 3.0);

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
            line_breakable: false,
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
    /// 本行是否已有「实字」（行尾禁则字符以外的可见内容）。整行只有《（「 这类
    /// 标点时，禁则无处可让（挪下去只会让标点独占一行），只能破例留在行尾。
    line_breakable: bool,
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

    /// 把行尾那串行尾禁则字符（《（「 等）挪到下一行开头，返回是否挪动过。
    ///
    /// 行尾禁则字符后面必须再跟一个字，否则它就成了行尾。旧逻辑是允许后面那个
    /// 字越界挂在行外，于是行尾比别的行多出一个整字，右边距看着对不齐。这里改成
    /// 「追い出し」：把行尾那串标点一起挪到下一行，后一个字跟着排进去。整行除了
    /// 这串标点没有别的字时不动——挪下去只会让标点独占一行，还不如留在行尾。
    fn push_kinsoku_tail(&mut self) -> bool {
        if !self.line_breakable {
            return false;
        }
        let mut tail: Vec<char> = Vec::new();
        let mut tail_style = String::new();
        let mut tail_off = self.run_start + self.run_len;
        loop {
            // 先从当前 run 的尾部取：标点通常就排在 run 末
            let run_last = if self.run_len > 0 {
                self.run_text.chars().last()
            } else {
                None
            };
            if let Some(last) = run_last {
                if !NO_END.contains(last) {
                    break;
                }
                if tail_style.is_empty() {
                    tail_style = self.run_style.clone();
                }
                let w = self.engine.char_width(&self.run_style, last);
                self.run_text.pop();
                self.run_len -= 1;
                self.run_w -= w;
                self.x -= w;
                tail.push(last);
                tail_off -= 1;
                continue;
            }
            // run 空了，接着看已经收掉的最后一个 text cell（标点后紧接样式切换）
            let cell_last = match self.cells.last() {
                Some(c) if c.kind == CellKind::Text => c.text.chars().last(),
                _ => None,
            };
            let last = match cell_last {
                Some(c) => c,
                None => break,
            };
            if !NO_END.contains(last) {
                break;
            }
            let cell = match self.cells.last_mut() {
                Some(c) => c,
                None => break,
            };
            if tail_style.is_empty() {
                tail_style = cell.style.clone();
            }
            let w = self.engine.char_width(&cell.style, last);
            cell.text.pop();
            cell.width -= w;
            cell.end -= 1;
            *cell.xs.lock().unwrap_or_else(|e| e.into_inner()) = None;
            tail_off = cell.end;
            self.x -= w;
            tail.push(last);
            if cell.text.is_empty() {
                self.cells.pop();
            }
        }
        if tail.is_empty() {
            return false;
        }
        tail.reverse();
        self.flush_line(None, false);
        // 标点排到新行开头，后面那个字跟着排进来
        self.run_start = tail_off;
        self.run_style = tail_style;
        for ch in tail {
            let w = self.engine.char_width(&self.run_style, ch);
            self.run_text.push(ch);
            self.run_len += 1;
            self.run_w += w;
            self.x += w;
            self.last_char = ch;
        }
        true
    }

    /// 行首标点要往左挂出的量：按实测墨迹左缘算，最多半格。
    ///
    /// 《（「 这类全角标点的墨迹只占字身盒的右半（左半是空白），顶格排版时墨迹
    /// 离左边距还有半格，整行看起来比别的行缩进了一截。把整行按墨迹左缘往外挪，
    /// 墨迹就正好压在左边距上，与别的行的正文左缘对齐（悬挂标点，与 iBooks 同做法）。
    /// 只对全角字符生效：半角字形墨迹本来就贴边，挪了反而参差。
    fn hang_left(&self, cells: &[Cell]) -> Option<f32> {
        let cell = cells.first()?;
        if cell.kind != CellKind::Text {
            return None;
        }
        let m = self.engine.styles.get(&cell.style)?;
        let ch = cell
            .text
            .chars()
            .find(|&c| !c.is_whitespace() && !crate::text::is_zero_w(c))?;
        if !crate::text::is_wide(ch) {
            return None;
        }
        let w = m.char_width(ch);
        if w <= 0.0 {
            return None;
        }
        let (left, _) = m.char_ink_x(ch);
        // 墨迹左缘缩进超过四分之一格才挂：普通汉字两侧留白只有一两像素，不算缩进。
        // 上限给到四分之三格：全角左引号「」的墨迹挤在字身盒右端，留白接近 0.65 格，
        // 卡在半格会挂不到位，段首引号行就比别的行多缩进几个像素。
        let dx = left.clamp(0.0, w * 0.75);
        if dx > w * 0.25 {
            Some(dx)
        } else {
            None
        }
    }

    /// 两端对齐（均等割り）：把行尾余白均分进字与字之间的空隙，让本行墨迹顶到右边距。
    ///
    /// 全角字一格 1em，正文宽度通常不是 1em 的整数倍，行尾必然剩下一截（最多近一格），
    /// 逐行看就是右边参差；行尾还挂着 》。 这类标点时又多出半格空白。中日文正文按惯例
    /// 两端对齐（iBooks / 参考阅读器都是这么排的），段落末行不拉——末行本来就不齐右。
    fn justify(&self, cells: &mut [Cell], limit: f32) {
        let end = match cells.last() {
            Some(c) => c.x + c.width,
            None => return,
        };
        let left = limit - end;
        if left <= EPS {
            return;
        }
        // 可拉伸的空隙数 = 字位总数 - 1：文本 cell 内部每字之间、cell 之间都算一处。
        // 不能按 cell 个数算：一整行同一样式只成 1 个 cell，字间照样能拉。
        let chars: usize = cells
            .iter()
            .map(|c| match c.kind {
                CellKind::Text => c.text.chars().count(),
                CellKind::Box => 1,
            })
            .sum();
        let gaps = chars.saturating_sub(1);
        if gaps == 0 {
            return;
        }
        // 每处最多拉半格：短行（只有两三个字）或含大图的行不会被拉成散字。
        let em = self.engine.char_width(self.default_style, '中');
        let cap = if em > 0.0 { em * 0.5 } else { f32::MAX };
        let per = (left / gaps as f32).min(cap);
        if per <= 0.0 {
            return;
        }
        let n_cells = cells.len();
        let mut add = 0.0f32;
        for (i, c) in cells.iter_mut().enumerate() {
            c.x += add;
            if c.kind == CellKind::Text {
                let n = c.text.chars().count();
                if n > 0 {
                    c.stretch = per;
                    c.width += per * (n as f32 - 1.0);
                    add += per * (n as f32 - 1.0);
                }
            }
            if i + 1 < n_cells {
                add += per;
            }
        }
    }

    /// 收掉当前行：有 cell 就成行，空行按 blank_at 记一个可点击偏移。
    /// `hard` 表示这行是被硬换行（`<br>` / 段落结束）收掉的，下一行属于新段落。
    fn flush_line(&mut self, blank_at: Option<usize>, hard: bool) {
        self.line_breakable = false;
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

    /// ruby 底图顶到基线的高度（底图底边贴基线；多张取最高者）。
    fn ruby_img_h(b: &InlineBox) -> f32 {
        b.base_imgs
            .iter()
            .map(|(_, _, h)| *h)
            .fold(0.0_f32, f32::max)
    }

    /// ruby 底字的视觉上缘（基线之上）：底字墨迹与底图顶取较高者。
    /// 底图按 1.3em 排时比文字墨迹高，注音和行顶都得跟着它上移。
    fn ruby_base_top(&self, style: &str, b: &InlineBox) -> f32 {
        self.ink_ascent(style, &b.base_text)
            .max(Self::ruby_img_h(b))
    }

    /// 注音墨迹带在基线之上的总高：底字视觉上缘 + 间隙 + 注音墨迹高。
    ///
    /// 按墨迹（而不是字身 ascent + 字身 descent）算，注音才贴着正文排；
    /// 字身盒比墨迹高出 20% 以上，按字身排会在注音与底字之间空出半行。
    ///
    /// 底字上缘用采样墨迹（字集最大值）与底图高的较大者，而不是逐串实测值：
    /// 采样值对所有注音行都一样，行高才处处一致（逐串量会让行高随注音字形起伏，
    /// 行距忽松忽紧）；带底图的 ruby 则由底图高决定行顶上移量。
    fn ruby_band(&self, style: &str, img_h: f32) -> f32 {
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
        ba.max(img_h) + self.ruby_gap + rd + ra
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
        // 行高 = 字身行高 × 行距。行距小于 1 时行高会低于字身行高：字身盒
        // （ascent + descent）比字形墨迹高出一截，压到墨迹高度之前都不会叠字，
        // 所以按本行墨迹高度兜底，1 以下既有真正的压缩，又不会把上下两行粘住。
        let mut ink_h = 0.0f32;
        for cell in &cells {
            if cell.kind == CellKind::Box {
                if let Some(b) = &cell.r#box {
                    if b.kind == BoxKind::Ruby
                        && (!b.rt_text.is_empty() || !b.base_imgs.is_empty())
                    {
                        ink_h = ink_h.max(self.ruby_band(&cell.style, Self::ruby_img_h(b)));
                    }
                }
                continue;
            }
            if cell.text.is_empty() || cell.style.starts_with("latin") {
                continue;
            }
            if let Some(m) = self.engine.styles.get(&cell.style) {
                ink_h = ink_h.max(m.ink_ascent + m.ink_descent);
            }
        }
        // 墨迹兜底高度只在本行真有墨迹时才生效；空行（段距）仍按字身行高缩放。
        let ink_floor = if ink_h > 0.0 {
            (ink_h + linespace * 0.06).min(linespace)
        } else {
            linespace
        };
        let line_h = (linespace * self.spacing).max(ink_floor);
        let extra_gap = line_h - linespace;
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
                    if b.kind == BoxKind::Ruby
                        && (!b.rt_text.is_empty() || !b.base_imgs.is_empty())
                    {
                        let want = (self.ruby_band(&cell.style, Self::ruby_img_h(b)) - ascent)
                            .max(0.0)
                            + clearance;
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
                let base_top = self.ruby_base_top(&cell.style, &b);
                if b.rt_text.is_empty() {
                    cell.rt_baseline = baseline;
                    cell.top = baseline - base_top;
                    cell.bottom = baseline + descent;
                } else {
                    // 注音墨迹底边压在底字视觉顶（文字墨迹与底图顶取高者）之上 `ruby_gap` 处：
                    // rt 基线 = 底字视觉顶 - 间隙 - 注音墨迹下缘，盒顶即墨迹上缘。
                    let (ra, rd) = self.rt_ink(&cell.style, &b.rt_text);
                    let rt_top = baseline - base_top - self.ruby_gap - rd - ra;
                    cell.rt_baseline = rt_top + ra;
                    cell.top = rt_top;
                    cell.bottom = baseline + descent;
                }
            } else {
                cell.top = bottom_edge - b.height;
                cell.bottom = bottom_edge;
            }
        }
        // 行首挂出：行首是「）」。、」这类行首禁则字符时，整行按实测墨迹左缘
        // 往外挪，让墨迹压在左边距上，与别的行的正文左缘对齐。
        // 必须先于两端对齐算：左挂把整行左移后右缘短了半格，得由对齐补回来。
        if let Some(dx) = self.hang_left(&cells) {
            for c in &mut cells {
                c.x -= dx;
            }
        }
        // 两端对齐：段内自动换行的行把行尾余白均分到字间，墨迹顶到右边距。
        // 段落末行不拉：末行本来就不齐右。
        if !hard {
            self.justify(&mut cells, self.limit);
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
        // 墨迹上缘取本行所有墨迹的最高处：正文按 `y + extra_top`（行顶额外行距的下沿），
        // 图片 / 分隔线这类原子盒被 `top_shift` 抬到行顶之上时，盒顶才是真正的墨迹上缘。
        // 整页高的插图就属于后一种：盒顶在 `y + extra_top` 之上，盒底才是 `y + extra_top`
        // 附近。早先一律记 `y + extra_top`，图片行被记成「墨迹贴着页底」，分页时页首
        // 直接滚到图片下沿——第一张图整张跑到屏幕外，后面每页的切页位置也各偏一行。
        let mut ink_top: Option<f32> = if has_ink { Some(y + extra_top) } else { None };
        for c in &cells {
            if c.kind != CellKind::Box {
                continue;
            }
            if let Some(b) = &c.r#box {
                // 注音行：`cell.top` 是注音墨迹上缘。注音带顶在「行顶 + 额外行距」之上，
                // 不把它算进墨迹上缘，页首留白就量在正文墨迹上，注音行看着比别的行
                // 更贴页顶（页底量的是基线，注音在上方，不受影响）。
                let ruby = b.kind == BoxKind::Ruby
                    && (!b.rt_text.is_empty() || !b.base_imgs.is_empty());
                if b.height > 0.0 || ruby {
                    ink_top = Some(ink_top.map_or(c.top, |v| v.min(c.top)));
                }
            }
        }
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
            ink_top,
            ink_bottom,
            // 由 `Layout::new` 统一补算（那时才知道下一行墨迹上缘）。
            under_y: 0.0,
            under_gap: 0.0,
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
                    // 行尾是行尾禁则字符时先把它挪到下一行，原子盒跟着排进去
                    if !NO_END.contains(self.last_char) || !self.push_kinsoku_tail() {
                        self.flush_line(None, false);
                    }
                }
                let span = bx.span;
                let cell = Cell::atomic(self.x, w, bx.offset, bx.offset + span, st, bx);
                self.cells.push(cell);
                self.x += w;
                self.line_breakable = true;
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
                        let has_content = !self.cells.is_empty() || self.run_len > 0;
                        if has_content && self.x + w > self.limit + EPS {
                            // 放不下的字一律整字挪到下一行，行首禁则字符也不例外：
                            // 让 。》， 越界挂在行外（哪怕只挂出墨迹那半格），本行右缘
                            // 就比别的行多出一截，与 参考阅读器逐行齐右的观感对不上。
                            // 参考阅读器的实测做法是纯贪心换行：放不下的标点直接落到
                            // 下一行行首（截图里确有以 。，开头的行），行尾从不挂标点。
                            // 行尾是《（「 这类行尾禁则字符时，先把这串标点挪到下一行
                            // （追い出し），本字跟着排进去；挪不动（整行只有标点）才
                            // 破例在标点后换行。
                            if !NO_END.contains(self.last_char) || !self.push_kinsoku_tail() {
                                self.flush_run();
                                self.flush_line(None, false);
                            }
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
                        if !NO_END.contains(piece) {
                            self.line_breakable = true;
                        }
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
                        // 行尾标点是行尾禁则字符时先把它挪到下一行，空白跟着排过去
                        if !(NO_END.contains(self.last_char) && self.push_kinsoku_tail()) {
                            // 行尾空白挂在行外（看不见，不占正文宽度）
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
                    } else {
                        let first = piece.chars().next().unwrap_or('\0');
                        if !NO_START.contains(first)
                            && (!NO_END.contains(self.last_char) || !self.push_kinsoku_tail())
                        {
                            self.flush_run();
                            self.flush_line(None, false);
                        }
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
                self.line_breakable = true;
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

    /// 整页高的插图当行首时，墨迹上缘必须是图框顶，而不是「行顶额外行距」的位置。
    /// 图片盒被 `top_shift` 顶到行顶之上，盒顶才是真正的墨迹上缘；记错的话分页会把
    /// 图片行当成「墨迹贴着页底」，页首滚到图下沿，整张图跑到屏幕外。
    #[test]
    fn full_page_image_ink_top_is_box_top() {
        let mut img = InlineBox::image(0, "page.png", 700.0);
        img.width = 570.0;
        let lay = layout("\u{fffc}后续正文", vec![img], Vec::new());
        let line = &lay.lines[0];
        let cell = &line.cells[0];
        let ink = line.ink_top.expect("图片行有墨迹");
        assert!(
            (ink - cell.top).abs() < 0.01,
            "图片行墨迹上缘 {ink} 应等于图框顶 {}",
            cell.top
        );
        // 图比正文高，行顶被顶到图框顶：页首按图框顶算，图顶正好落在页边距内。
        let (h, pad) = (700.0f32, 15.0f32);
        let tops = lay.page_tops(h, pad);
        assert!(!tops.is_empty());
        let img_y = cell.top - tops[0];
        assert!(
            (-0.01..=pad + 0.01).contains(&img_y),
            "图框顶离页顶 {img_y}px，应落在页边距 {pad}px 内（超出即整张图被滚出屏幕）"
        );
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

    /// ruby 底图高过文字墨迹时：rt 注音与行顶要随底图顶上移，行高同步增加。
    #[test]
    fn ruby_with_base_image_raises_rt_and_line_top() {
        let mut with_img = InlineBox::ruby(0, "", "あめ");
        with_img.base_imgs.push(("gaiji.png".into(), 30.0, 32.0));
        with_img.base_img_w = 30.0;
        let lay = layout("\u{fffc}", vec![with_img], Vec::new());
        let plain = layout("\u{fffc}", vec![InlineBox::ruby(0, "雨", "あめ")], Vec::new());
        let line = &lay.lines[0];
        let cell = &line.cells[0];
        let plain_line = &plain.lines[0];
        let plain_cell = &plain_line.cells[0];
        // 底图顶在 baseline - 32（比文字墨迹顶 16 高 16），注音墨迹底边压在底图顶之上 gap(1)。
        let (ra, rd) = (10.0, 2.0);
        let expect_rt_base = line.baseline - 32.0 - 1.0 - rd;
        assert!((cell.rt_baseline - expect_rt_base).abs() < 0.01);
        assert!((cell.top - (expect_rt_base - ra)).abs() < 0.01);
        assert!((cell.top - line.y_top).abs() < 0.01, "注音顶应贴行顶");
        assert!((line.ink_top.unwrap() - cell.top).abs() < 0.01);
        // 注音相对正文基线抬高 16；同时整行顶部抬高、基线下移 16，行高增加 16。
        let shift = (line.baseline - cell.rt_baseline)
            - (plain_line.baseline - plain_cell.rt_baseline);
        assert!((shift - 16.0).abs() < 0.01, "rt 相对基线应上移 16，实际 {shift}");
        assert!(
            (line.baseline - plain_line.baseline - 16.0).abs() < 0.01,
            "基线应下移 16，实际 {} vs {}",
            line.baseline,
            plain_line.baseline
        );
        assert!(
            (line.height - plain_line.height - 16.0).abs() < 0.01,
            "行高应随底图增加 16，实际 {} vs {}",
            line.height,
            plain_line.height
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

    /// 划线贴着字脚：中心线落在字形墨迹下缘之下 [`UNDERLINE_GAP`]，
    /// 行距压到放不下时自动收回，不会压到下一行墨迹。
    #[test]
    fn underline_drops_into_line_gap() {
        let text = "天地玄黄".repeat(20);
        let chars: Vec<char> = text.chars().collect();
        let engine = LayoutEngine::new(styles());
        // 标准行距 1.4：字脚到下一行墨迹之间有一截空白，划线贴字脚画。
        let lay = engine.layout(
            &chars, &[], &[], 600.0, "base", "rt", 1.0, 15.0, 0.0, 1.4, 1.0, &[],
        );
        let line = &lay.lines[0];
        let glyph_bottom = line.baseline + 4.0;
        assert!(
            (line.under_y - (glyph_bottom + UNDERLINE_GAP)).abs() < 0.01,
            "划线中心应在墨迹下缘之下 {UNDERLINE_GAP}px，实际 {}",
            line.under_y - glyph_bottom
        );
        let rects = lay.underline_rects_for_range(line.start, line.end);
        let &(_, y, _, h) = rects.first().expect("整行划线应有矩形");
        assert!(
            (y + h - (glyph_bottom + UNDERLINE_GAP)).abs() < 0.01,
            "矩形下缘就是划线中心线，应落在墨迹下缘之下 {UNDERLINE_GAP}px"
        );
        // 再紧的行距：字脚下方不足 UNDERLINE_CLEAR 时不再下移，直接贴字脚。
        let tight = engine.layout(
            &chars, &[], &[], 600.0, "base", "rt", 1.0, 15.0, 0.0, 0.9, 1.0, &[],
        );
        let t0 = &tight.lines[0];
        assert!(
            (t0.under_y - (t0.baseline + 4.0)).abs() < 0.01,
            "行距压紧时划线应贴字脚，实际 {}",
            t0.under_y - t0.baseline
        );
        let rects = tight.underline_rects_for_range(t0.start, t0.end);
        let &(_, _, _, h) = rects.first().expect("整行划线应有矩形");
        assert!(
            (h - (4.0 + 16.0 * 0.88)).abs() < 0.01,
            "不下移时矩形高度就是字身下缘到 0.88em 之上，实际 {h}"
        );
    }

    /// 注音行的划线要一条连到底：相邻 cell 之间那份两端对齐的 stretch
    /// 不能露成白缝（注音盒本身不参与拉伸，是最容易露缝的地方），
    /// 行末也不能因为末字补了 stretch 而伸到版心外。
    #[test]
    fn ruby_underline_has_no_seams() {
        let mut text = String::new();
        let mut rubies = Vec::new();
        for _ in 0..8 {
            text.push_str("天地玄黄");
            rubies.push(InlineBox::ruby(text.chars().count(), "茉莉花", "まつりか"));
            text.push('\u{fffc}');
            text.push_str("宇宙洪荒");
        }
        let chars: Vec<char> = text.chars().collect();
        let engine = LayoutEngine::new(styles());
        let lay = engine.layout(
            &chars, &rubies, &[], 600.0, "base", "rt", 1.0, 15.0, 0.0, 1.0, 1.0, &[],
        );
        for ln in &lay.lines {
            let rects = lay.underline_rects_for_range(ln.start, ln.end);
            if rects.is_empty() {
                continue;
            }
            for w in rects.windows(2) {
                let gap = w[1].0 - (w[0].0 + w[0].2);
                assert!(
                    gap.abs() < 0.01,
                    "行 {} 的划线在 {} 处断开了 {gap}px",
                    ln.index,
                    w[0].0 + w[0].2
                );
            }
            let right = rects.last().unwrap().0 + rects.last().unwrap().2;
            assert!(
                right <= 600.0 - 15.0 + 0.01,
                "行 {} 的划线右缘 {right} 伸出了版心",
                ln.index
            );
        }
    }

    /// 注音行的墨迹上缘要量到注音墨迹：页边距的含义是「墨迹到页边的距离」，
    /// 漏掉注音，带注音的首行就会比其他页更贴页顶。
    #[test]
    fn ruby_ink_top_includes_annotation() {
        let text = "\u{fffc}天地玄黄";
        let lay = layout(text, vec![InlineBox::ruby(0, "天", "てん")], Vec::new());
        let line = &lay.lines[0];
        let cell = line
            .cells
            .iter()
            .find(|c| c.r#box.as_ref().is_some_and(|b| b.kind == BoxKind::Ruby))
            .expect("首行应有注音盒");
        let ink_top = line.ink_top.expect("注音行有墨迹");
        assert!(
            (ink_top - cell.top).abs() < 0.01,
            "墨迹上缘 {ink_top} 应等于注音墨迹上缘 {}",
            cell.top
        );
        assert!(
            ink_top < line.baseline - 16.0,
            "墨迹上缘应高于底字墨迹上缘（注音没算进去）"
        );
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

    /// 带标点墨迹的样式表：模拟全角标点只占字身一半（《（ 偏右、》）。 偏左）。
    fn styles_with_punct_ink() -> StyleMap {
        let mut m = styles();
        if let Some(base) = m.get_mut("base") {
            base.set_ink_x_fn(|ch| match ch {
                '《' | '（' => (8.0, 16.0),
                '》' | '）' | '。' | '、' => (0.0, 8.0),
                _ => (0.0, 16.0),
            });
        }
        m
    }

    /// 行首《 要往左挂出半格：墨迹才与别的行正文左缘对齐（否则整行看着缩进半格）。
    #[test]
    fn line_start_open_punct_hangs_left() {
        let lay = layout_with(
            styles_with_punct_ink(),
            "天地玄黄\n《宇宙洪荒",
            Vec::new(),
            Vec::new(),
        );
        let cell = &lay.lines[1].cells[0];
        assert_eq!(cell.text.chars().next(), Some('《'));
        assert!(
            (cell.x - 7.0).abs() < 0.01,
            "行首《 应左挂半格（字身起点 15 → 7），实际 x={}",
            cell.x
        );
    }

    /// 段内自动换行的行要两端对齐：行尾余白均分进字间，墨迹顶到右边距，
    /// 否则每行都短一截，右边看着参差（全角字 1em 一格，正文宽度不是整数格）。
    #[test]
    fn wrapped_lines_end_flush_right() {
        let text = "天地玄黄宇宙洪荒日月盈昃辰宿列张寒来暑往秋收冬藏闰余成岁律吕调阳".repeat(3);
        let lay = layout(&text, Vec::new(), Vec::new());
        let limit = 600.0 - 15.0;
        assert!(lay.lines.len() > 2);
        for (i, line) in lay.lines.iter().enumerate() {
            if i + 1 == lay.lines.len() {
                continue;
            }
            let last = line.cells.last().unwrap();
            let end = last.x + last.width;
            assert!(
                (end - limit).abs() < 0.01,
                "第 {i} 行右缘 {end} 没顶到右边距 {limit}"
            );
        }
    }

    /// 行尾放不下的标点一律整字落到下一行（参考阅读器的做法）：既不越界挂在行外，
    /// 也不把末字字形右挂，本行照常两端对齐顶到右边距。
    #[test]
    fn line_end_punct_wraps_to_next_line() {
        let text = format!("{}。{}", "天".repeat(35), "地".repeat(3));
        let lay = layout_with(styles_with_punct_ink(), &text, Vec::new(), Vec::new());
        let limit = 600.0 - 15.0;
        let last = lay.lines[0].cells.last().unwrap();
        assert_eq!(
            last.text.chars().last(),
            Some('天'),
            "行尾 。 放不下就该整字挪到下一行"
        );
        assert!(
            (last.x + last.width - limit).abs() < 0.01,
            "本行应两端对齐顶到右边距: {}",
            last.x + last.width
        );
        let next = &lay.lines[1].cells[0];
        assert_eq!(
            next.text.chars().next(),
            Some('。'),
            "下一行应以 。 开头（参考阅读器的贪心换行结果）"
        );
        for c in &lay.lines[0].cells {
            assert!(
                c.x + c.width <= limit + EPS,
                "行内字身越过右边距: {} > {}",
                c.x + c.width,
                limit
            );
        }
    }

    /// 行尾《 不许越界挂着：连同后一个字一起挪到下一行（追い出し），
    /// 否则行尾比别的行多出半格墨迹，右边距看着对不齐。
    #[test]
    fn line_end_open_punct_moves_to_next_line() {
        let text = format!("{}{}{}", "天".repeat(34), "《", "地".repeat(3));
        let lay = layout_with(styles_with_punct_ink(), &text, Vec::new(), Vec::new());
        let l0 = &lay.lines[0];
        assert_eq!(l0.cells.last().unwrap().text.chars().last(), Some('天'));
        let l1 = &lay.lines[1];
        assert_eq!(l1.cells[0].text.chars().next(), Some('《'));
        assert_eq!(l1.cells[0].start, 34);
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