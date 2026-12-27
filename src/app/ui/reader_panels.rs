//! 阅读页的浮层与整屏页：总绘制入口、底部设置面板（按 参考阅读器三页：亮度主题 /
//! 字号排版 / 翻页操作，展开时盖住底栏两行）、目录抽屉（目录/书签/笔记，目录带层级
//! 折叠）、整屏搜索、划线笔记浮窗。

use super::super::{chapter_name, ease_out, hl_color, pg_label, wid, ACCENT, HL_PRESETS};
use super::{bar_layout, PANEL_CONTENT_H, PANEL_PAGES, PANEL_TABS_H};
use crate::app::{App, PendingJump, TocPress, TocRow};
use crate::epub::{Book, TocNode};
use crate::render::theme::Theme;
use crate::settings::{
    FONT_SIZE_MAX, FONT_SIZE_MIN, INDENT_MAX, INDENT_MIN, PAD_X_MAX, PAD_X_MIN, PAD_Y_MAX, PAD_Y_MIN, PARA_GAP_MAX, PARA_GAP_MIN,
    SPACING_MAX, SPACING_MIN, TYPO_PRESETS, TYPO_SLOTS, UI_SCALE_MAX, UI_SCALE_MIN, ZONE_MAX, ZONE_MIN,
};
use crate::ui::{Color, Icon, Pos, Rect, Style, Ui};

/// 侧边栏当前选中项颜色（tab 选中态 / 目录当前条目标题）：明亮的暖红 #E8554D。
const DRAWER_SELECTED: Color = Color::rgb(0xE8, 0x55, 0x4D);

/// 面板展开时的一行设置项：标签 + 中间滑条（粗调） + 深色步进器（精确微调），返回新值（未改动为 None）。
/// `step` 即步进器精度：显示两位小数用 0.01、一位小数用 0.1、整数用 1；滑条拖动结果也按 step 量化。
#[allow(clippy::too_many_arguments)]
fn dark_item(
    ui: &mut Ui,
    y: f32,
    left: f32,
    right: f32,
    label: &str,
    id: u64,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    fmt: u8,
    live: bool,
    fg: Color,
    faint: Color,
    hover: Color,
) -> Option<f32> {
    let vstr = match fmt {
        0 => format!("{:.0}", value),
        1 => format!("{:.1}", value),
        2 => format!("{:.2}", value),
        _ => format!("{}%", (value * 100.0).round() as i32),
    };
    let can_dec = value > min + step * 0.4;
    let can_inc = value < max - step * 0.4;
    let stepper_w = 132.0f32.min((right - left - 104.0).max(112.0));
    let sr = Rect::new(right - stepper_w, y + 7.0, stepper_w, 36.0);
    ui.text_left(label, left, y + 25.0, 14.5, fg, false);
    // 中间滑条：与亮度条同款（轨道 + 圆形把手），拖动即时改值并按 step 吸附
    let sl_x = left + 72.0;
    let sl_w = (sr.x - 12.0 - sl_x).max(20.0);
    let sl = Rect::new(sl_x, y + 12.0, sl_w, 26.0);
    let raw = ui.slider(
        id ^ 0x5200,
        sl,
        value.clamp(min, max),
        min,
        max,
        ACCENT,
        Color::rgba(255, 255, 255, 60),
        Color::white(),
        live && sl_w > 20.0,
    );
    let quant = min + ((raw - min) / step.max(1e-6)).round() * step;
    let quant = ((quant.clamp(min, max)) * 1000.0).round() / 1000.0;
    let act = dark_stepper(ui, id, sr, &vstr, can_dec, can_inc, fg, faint, hover, live);
    if act != 0 {
        let nv = (value + act as f32 * step).clamp(min, max);
        Some((nv * 1000.0).round() / 1000.0)
    } else if (quant - value).abs() > 1e-5 {
        Some(quant)
    } else {
        None
    }
}

/// 深色栏上的步进器：`[ − ] 数值 [ + ]`（阅读面板底色固定深灰，不跟主题变）。
#[allow(clippy::too_many_arguments)]
fn dark_stepper(ui: &mut Ui, id: u64, r: Rect, val: &str, can_dec: bool, can_inc: bool, fg: Color, faint: Color, hover: Color, live: bool) -> i8 {
    let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
    ui.fill_round_rect(r, 8.0, hover);
    let bw = (r.h * 1.15).min(52.0).max(40.0);
    let lr = Rect::new(r.x, r.y, bw, r.h);
    let rr = Rect::new(r.right() - bw, r.y, bw, r.h);
    let rl = ui.hit(id ^ 0x5100, if live { lr } else { dead });
    let rs = ui.hit(id ^ 0x5101, if live { rr } else { dead });
    if rl.down {
        ui.fill_round_rect(lr.inset(2.0), 6.0, Color::rgba(255, 255, 255, 46));
    }
    if rs.down {
        ui.fill_round_rect(rr.inset(2.0), 6.0, Color::rgba(255, 255, 255, 46));
    }
    ui.fill_rect(Rect::new(lr.right(), r.y + 8.0, 1.0, r.h - 16.0), faint);
    ui.fill_rect(Rect::new(rr.x - 1.0, r.y + 8.0, 1.0, r.h - 16.0), faint);
    ui.icon(Icon::Minus, lr.cx(), lr.cy(), r.h * 0.36, if can_dec { fg } else { faint }, 2.0);
    ui.icon(Icon::Plus, rr.cx(), rr.cy(), r.h * 0.36, if can_inc { fg } else { faint }, 2.0);
    ui.text_center(val, r.cx(), r.cy(), (r.h * 0.40).clamp(13.0, 16.0), fg, true);
    if rl.clicked && can_dec {
        -1
    } else if rs.clicked && can_inc {
        1
    } else {
        0
    }
}

/// 深色栏上的胶囊分段按钮（选中：蓝底淡蓝框 + 蓝字）。
#[allow(clippy::too_many_arguments)]
fn pill(ui: &mut Ui, id: u64, r: Rect, label: &str, on: bool, fg: Color, _dim: Color, faint: Color, hover: Color, live: bool) -> bool {
    let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
    let resp = ui.hit(id, if live { r } else { dead });
    ui.fill_round_rect(r, 6.0, if on { Color::rgba(101, 167, 255, 46) } else { hover });
    ui.stroke_round_rect(r, 6.0, 1.0, if on { ACCENT } else { faint });
    let col = if on { ACCENT } else { fg };
    let shown = ui.fit_text(label, r.w - 8.0, 13.0, on);
    ui.text_center(&shown, r.cx(), r.cy(), 13.0, col, on);
    resp.clicked
}

/// 设置面板底部的分页图标：0 太阳（亮度主题）/ 1 大写 A（字号排版）/ 2 左右箭头（翻页操作）。
fn panel_tab_icon(ui: &mut Ui, i: usize, cx: f32, cy: f32, col: Color) {
    let lw = 1.7;
    match i {
        0 => {
            ui.stroke_circle(cx, cy, 5.0, lw, col);
            for k in 0..8 {
                let a = std::f32::consts::FRAC_PI_4 * k as f32;
                let (s, c) = a.sin_cos();
                ui.line(cx + c * 7.4, cy + s * 7.4, cx + c * 9.6, cy + s * 9.6, lw, col);
            }
        }
        1 => {
            ui.line(cx - 5.6, cy + 6.8, cx, cy - 7.2, lw, col);
            ui.line(cx, cy - 7.2, cx + 5.6, cy + 6.8, lw, col);
            ui.line(cx - 2.9, cy + 1.6, cx + 2.9, cy + 1.6, lw, col);
        }
        _ => {
            ui.line(cx - 8.0, cy, cx - 1.2, cy, lw, col);
            ui.line(cx - 1.2, cy, cx - 4.4, cy - 3.8, lw, col);
            ui.line(cx - 1.2, cy, cx - 4.4, cy + 3.8, lw, col);
            ui.line(cx + 1.2, cy, cx + 8.0, cy, lw, col);
            ui.line(cx + 8.0, cy, cx + 4.4, cy - 3.8, lw, col);
            ui.line(cx + 8.0, cy, cx + 4.4, cy + 3.8, lw, col);
        }
    }
}

/// 目录树里是否存在某个标题（含被折叠隐藏的子项）：折叠后用于判断当前章条目是否被藏起来。
fn toc_has_title(nodes: &[TocNode], title: &str) -> bool {
    nodes
        .iter()
        .any(|n| n.title.trim() == title || toc_has_title(&n.children, title))
}

/// 在完整目录树里找当前章条目的祖先路径（不含目标自身），返回各祖先节点的折叠 key。
/// `require_ch=false` 时只按标题匹配（用于同章多条目或沿用前章标题的章节）。
fn toc_find_path(
    nodes: &[TocNode],
    book: &Book,
    depth: usize,
    head: &str,
    cur_ch: usize,
    require_ch: bool,
    ancestors: &mut Vec<String>,
) -> Option<Vec<String>> {
    for (i, n) in nodes.iter().enumerate() {
        let title = if n.title.is_empty() {
            "（无标题）".to_string()
        } else {
            n.title.clone()
        };
        let raw = if n.href.is_empty() {
            format!("{}#{}#{}", depth, i, title)
        } else {
            n.href.clone()
        };
        let key = format!("{}::{}", book.id, raw);
        let ch_ok = book.chapter_by_href(&n.href) == Some(cur_ch);
        let is_target = if head.is_empty() {
            ch_ok
        } else {
            n.title.trim() == head && (!require_ch || ch_ok)
        };
        if is_target {
            return Some(ancestors.clone());
        }
        ancestors.push(key);
        if let Some(p) = toc_find_path(&n.children, book, depth + 1, head, cur_ch, require_ch, ancestors) {
            ancestors.pop();
            return Some(p);
        }
        ancestors.pop();
    }
    None
}

fn toc_find_ancestors(book: &Book, head: &str, cur_ch: usize) -> Option<Vec<String>> {
    let mut anc = Vec::new();
    if let Some(p) = toc_find_path(&book.toc, book, 0, head, cur_ch, !head.is_empty(), &mut anc) {
        return Some(p);
    }
    if !head.is_empty() {
        anc.clear();
        if let Some(p) = toc_find_path(&book.toc, book, 0, head, cur_ch, false, &mut anc) {
            return Some(p);
        }
    }
    None
}

/// 目录树里的一行（扁平化后的显示行）：定义见 `crate::app::TocRow`。

/// 把目录树按折叠表展开成显示行（旧 egui 版同款 key：`book.id::href`，空 href 退化成路径）。
fn collect_toc(book: &Book, nodes: &[TocNode], depth: usize, collapsed: &std::collections::HashSet<String>, out: &mut Vec<TocRow>) {
    for (i, n) in nodes.iter().enumerate() {
        let idx = book.chapter_by_href(&n.href);
        let anchor = n.href.split_once('#').map(|(_, a)| a.to_string()).unwrap_or_default();
        let title = if n.title.is_empty() { "（无标题）".to_string() } else { n.title.clone() };
        let raw = if n.href.is_empty() {
            format!("{}#{}#{}", depth, i, title)
        } else {
            n.href.clone()
        };
        let key = format!("{}::{}", book.id, raw);
        let uniq = format!("{key}#{depth}#{i}#{title}");
        let has_kids = !n.children.is_empty();
        let open = has_kids && !collapsed.contains(&key);
        out.push(TocRow {
            depth,
            title,
            ch: idx,
            anchor,
            key,
            uniq,
            has_kids,
            open,
        });
        if has_kids && open {
            collect_toc(book, &n.children, depth + 1, collapsed, out);
        }
    }
}

/// 侧边目录绘制时的一套配色（由 draw_drawer 按当前主题算好传进来）。
struct DrawerLook {
    /// 条目正文 / 未选中 tab 文字。
    text: Color,
    /// 目录未选中条目颜色：日间用纯黑（不跟正文一起变浅），夜间跟随主题前景色。
    toc_text: Color,
    /// 章节名 / 日期（#666666 / 夜间弱化文字色）。
    meta: Color,
    /// 时间 / 次要提示（#999999）。
    hint: Color,
    /// 按压态 #17565656。
    press: Color,
    /// 强调色（日 #65A7FF / 夜 #B24997）。
    #[allow(dead_code)]
    accent: Color,
    /// 10% 文字色发丝线。
    hairline: Color,
    /// 是否深色主题（滚动条配色用）。
    dark: bool,
}

/// 原文摘录里的一个排版单元：普通单字（`rt` 为空）或整段 ruby 底字 + 注音。
#[derive(Clone)]
struct RtSeg {
    base: String,
    rt: String,
}

/// 解析 `\x01底字数:注音\x02` 标记；返回单元列表与是否含 ruby。
fn parse_quote_markup(s: &str) -> (Vec<RtSeg>, bool) {
    let chars: Vec<char> = s.chars().collect();
    let mut segs: Vec<RtSeg> = Vec::new();
    let mut normal: Vec<char> = Vec::new();
    let mut has_ruby = false;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\u{1}' {
            let mut j = i + 1;
            let mut spec = String::new();
            while j < chars.len() && chars[j] != '\u{2}' {
                spec.push(chars[j]);
                j += 1;
            }
            if let Some((len_s, rt_s)) = spec.split_once(':') {
                let len: usize = len_s.trim().parse().unwrap_or(0);
                let rt = rt_s.to_string();
                if len > 0 && !rt.is_empty() {
                    let take = len.min(normal.len());
                    let split_at = normal.len() - take;
                    let head: String = normal.drain(..split_at).collect();
                    for ch in head.chars() {
                        segs.push(RtSeg { base: ch.to_string(), rt: String::new() });
                    }
                    let base: String = normal.drain(..).collect();
                    if !base.is_empty() {
                        has_ruby = true;
                        segs.push(RtSeg { base, rt });
                    }
                }
            }
            i = if j < chars.len() { j + 1 } else { j };
        } else {
            normal.push(c);
            i += 1;
        }
    }
    for ch in normal {
        segs.push(RtSeg { base: ch.to_string(), rt: String::new() });
    }
    (segs, has_ruby)
}

fn strip_ruby_markup(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0usize;
    while i < chars.len() {
        if chars[i] == '\u{1}' {
            i += 1;
            while i < chars.len() && chars[i] != '\u{2}' {
                i += 1;
            }
            i = (i + 1).min(chars.len());
        } else if chars[i] != '\u{2}' {
            out.push(chars[i]);
            i += 1;
        } else {
            i += 1;
        }
    }
    out
}

fn rt_seg_w(ui: &Ui, s: &RtSeg, px: f32) -> f32 {
    let bw = ui.text_w(&s.base, px, false);
    if s.rt.is_empty() {
        bw
    } else {
        bw.max(ui.text_w(&s.rt, px * 0.5, false))
    }
}

/// 按 ruby 单元换行：首行宽度可单独扣除前缀（原文：/笔记：）宽度，最多 `max_lines` 行。
fn wrap_rt_lines(ui: &Ui, segs: &[RtSeg], max_w_first: f32, max_w_rest: f32, px: f32, max_lines: usize) -> Vec<Vec<usize>> {
    let mut lines: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut w = 0.0f32;
    let mut limit = max_w_first;
    for (i, s) in segs.iter().enumerate() {
        let sw = rt_seg_w(ui, s, px);
        if !cur.is_empty() && w + sw > limit + 0.5 {
            lines.push(std::mem::take(&mut cur));
            if lines.len() >= max_lines {
                break;
            }
            w = 0.0;
            limit = max_w_rest;
        }
        cur.push(i);
        w += sw;
    }
    if !cur.is_empty() && lines.len() < max_lines {
        lines.push(cur);
    }
    lines
}

/// 逐行绘制 ruby 文本：注音小字画在底字上方；`x_first` 为首行起点（让出前缀宽度）。
#[allow(clippy::too_many_arguments)]
fn draw_rt_lines(
    ui: &mut Ui,
    segs: &[RtSeg],
    lines: &[Vec<usize>],
    x: f32,
    x_first: f32,
    cy: f32,
    line_h: f32,
    px: f32,
    color: Color,
    rt_color: Color,
) {
    let rt_px = (px * 0.5).max(7.0);
    for (li, line) in lines.iter().enumerate() {
        let mut cx = if li == 0 { x_first } else { x };
        let y = cy + li as f32 * line_h;
        let mut k = 0usize;
        while k < line.len() {
            let s = &segs[line[k]];
            if s.rt.is_empty() {
                // 连续普通字符合并成一段整串绘制，保持与普通正文相同的字形/字重观感。
                let mut run = String::new();
                while k < line.len() && segs[line[k]].rt.is_empty() {
                    run.push_str(&segs[line[k]].base);
                    k += 1;
                }
                let rw = ui.text_w(&run, px, false);
                ui.text_left(&run, cx, y, px, color, false);
                cx += rw;
            } else {
                let bw = ui.text_w(&s.base, px, false);
                let sw = rt_seg_w(ui, s, px);
                let bx = cx + (sw - bw) * 0.5;
                if !s.base.is_empty() {
                    ui.text_left(&s.base, bx, y, px, color, false);
                }
                let rw = ui.text_w(&s.rt, rt_px, false);
                let rx = cx + (sw - rw) * 0.5;
                ui.text_left(&s.rt, rx, y - px * 0.62, rt_px, rt_color, false);
                cx += sw;
                k += 1;
            }
        }
    }
}

/// 列表行命中裁切到内容区：滚动后第一行会伸到顶部页签栏下面，
/// 不裁切的话点「目录/书签/划线」页签会被这一行的点击/长按抢走。
fn clipped_row_hit(ui: &mut Ui, id: u64, body: Rect, y: f32, h: f32) -> crate::ui::Response {
    let y0 = y.max(body.y);
    let y1 = (y + h).min(body.bottom());
    if y1 <= y0 {
        return crate::ui::Response::default();
    }
    ui.hit(id, Rect::new(body.x, y0, body.w, y1 - y0))
}

/// 侧边目录抽屉的背景：沿用主题背景（纯色 + 主题底图，和阅读页同一张底图对齐）。
fn fill_drawer_bg(ui: &mut Ui, r: Rect, th: &Theme, w: f32, h: f32) {
    ui.fill_rect(r, Color::rgb(th.bg[0], th.bg[1], th.bg[2]));
    if let Some(bg) = th.bg_img {
        let (sw, sh) = ui.surface.size();
        if let Some(pic) = crate::render::background_pic(bg, sw, sh) {
            ui.push_clip(r);
            ui.draw_pic(&pic, Rect::new(0.0, 0.0, w, h), 0.0, 1.0);
            ui.pop_clip();
        }
    }
}

/// 4×1 点状虚线（`repeat_line.png` 平铺效果）：每 2dp 画 1dp 的点。
fn dotted_line(ui: &mut Ui, x0: f32, x1: f32, y: f32, col: Color) {
    let mut x = x0;
    while x < x1 {
        ui.fill_rect(Rect::new(x, y, 1.0, 1.0), col);
        x += 2.0;
    }
}

/// HSV(色相 0..360, 饱和 0..1, 明度 0..1) → RGB。
fn hsv_to_rgb(h: f32, s: f32, v: f32) -> [u8; 3] {
    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let hp = h / 60.0;
    let x = c * (1.0 - ((hp % 2.0) - 1.0).abs());
    let (r, g, b) = match hp as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [
        ((r + m) * 255.0 + 0.5) as u8,
        ((g + m) * 255.0 + 0.5) as u8,
        ((b + m) * 255.0 + 0.5) as u8,
    ]
}

/// RGB → HSV(色相 0..360, 饱和 0..1, 明度 0..1)。
fn rgb_to_hsv(c: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let d = mx - mn;
    let h = if d < 1e-6 {
        0.0
    } else if mx == r {
        60.0 * (((g - b) / d) % 6.0)
    } else if mx == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    let h = ((h % 360.0) + 360.0) % 360.0;
    let s = if mx < 1e-6 { 0.0 } else { d / mx };
    (h, s, mx)
}

impl App {
    // ========================================================================
    // 总入口
    // ========================================================================

    pub fn draw_reader(&mut self, ui: &mut Ui, th: &Theme, st: &Style) {
        // 与 open_path 用同一口径（物理 surface / density）计算排版视口。
        // 之前用 ui.w * ui_scale 往返换算，891 / 1.2 * 1.2 会变成 891.00006，
        // 与开书时的 891.0 相差几个 ULP，导致页数缓存签名永远对不上、每次重开全书重扫。
        let (sw, sh) = ui.surface.size();
        let d = self.density.max(0.5);
        let (lw, lh) = (sw.max(1) as f32 / d, sh.max(1) as f32 / d);
        if let Some(r) = &mut self.reader {
            if (r.zone - self.settings.zone).abs() > 1e-4 {
                r.zone = self.settings.zone;
            }
            r.set_viewport(lw, lh);
        }
        if self.reader.is_none() {
            return;
        }
        // 画布是最底层控件：先登记，浮层 / 工具栏后画会自然盖在上面。
        let _ = ui.hit(super::CANVAS_ID, Rect::new(0.0, 0.0, ui.w, ui.h));
        {
            let inp: &crate::ui::Input = ui.input;
            self.reader_gesture(inp, ui.w, ui.h);
        }
        let _ = self.ensure_canvas(th);
        self.paint_pages(ui, th);
        self.draw_selection(ui, th, st);
        self.draw_page_text(ui, th);
        // 阅读亮度（只压暗/提亮正文层，不压暗浮层）：<1 叠黑压暗，>1 叠白提亮
        let b = self.settings.effective_bright();
        if b < 0.999 {
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), Color::rgba(0, 0, 0, ((1.0 - b) * 200.0) as u8));
        } else if b > 1.001 {
            let a = ((b - 1.0) * 180.0).clamp(0.0, 96.0) as u8;
            ui.fill_rect(Rect::new(0.0, 0.0, ui.w, ui.h), Color::rgba(255, 255, 255, a));
        }
        // 纵向过伸手势提示：画在页面平移后露出的浅灰区域里（不是浮窗胶囊）
        if let Some(d) = self.drag_down {
            if d >= 26.0 {
                let k = ((d - 20.0) / 28.0).clamp(0.0, 1.0);
                let key = self.cur_key.clone();
                let marks = self.marks.list(&key).to_vec();
                let marked = self.reader.as_ref().is_some_and(|r| r.page_marked(&marks));
                let txt = if marked { "↓  取消书签" } else { "↓  添加书签" };
                self.drag_hint(ui, txt, k, (d * 0.5).max(18.0));
            }
        } else if let Some(v) = self.v_drag {
            let band = -v;
            if band >= 26.0 {
                let k = ((band - 20.0) / 28.0).clamp(0.0, 1.0);
                self.drag_hint(ui, "↑  返回书架", k, ui.h - (band * 0.5).max(18.0));
            }
        } else if self.exit_anim.is_some() {
            self.drag_hint(ui, "↑  返回书架", 1.0, ui.h - 30.0);
        }
        if self.show_search {
            self.draw_search(ui, st);
            return;
        }
        self.draw_bars(ui, th, st);
        // 底栏收起时：链接 / 进度跳转后的章节页码浮窗单独画在底部
        if !self.bars_shown && self.bars_t <= 0.02 && self.seek_from.is_some() {
            self.draw_seek_popup(ui);
        }
        if self.panel_t > 0.002 {
            self.draw_panel(ui, th, st);
        }
        if self.font_pick_open {
            if self.show_panel && self.panel_t > 0.002 {
                self.draw_font_pick(ui);
            } else {
                self.font_pick_open = false;
            }
        }
        if self.sidebar_t > 0.002 {
            if !self.sidebar {
                // 收起动画中：抽屉只剩残影，不再吃掉底下底栏按钮的点击
                ui.freeze_hits();
            }
            self.draw_drawer(ui, th, st);
        }
        if self.note_edit.is_some() {
            self.draw_note_edit(ui, th, st);
        }
        if self.note_peek.is_some() {
            self.draw_note_peek(ui);
        }
        if self.aside.is_some() {
            self.draw_aside(ui);
        }
        // 选区手柄与放大镜是前景层：压在笔记浮窗 / 其它浮层之上，拖手柄时永远看得见。
        self.draw_selection_overlay(ui, th);
    }

    /// 简易笔记弹窗（对照旧 egui 版 note_peek_popup）：暖黄便签底 + 深橄榄字，
    /// 点笔记小标记时弹出，只显示笔记正文（空笔记退回显示划线原文），再点一下关闭。
    fn draw_note_peek(&mut self, ui: &mut Ui) {
        let Some((a, b, note, at)) = self.note_peek.clone() else { return };
        const FONT: f32 = 14.0;
        let bg = Color::rgb(0xFF, 0xF7, 0xC2);
        let ink = Color::rgb(0x6B, 0x64, 0x44);
        let edge = Color::rgb(0xE8, 0xDC, 0x93);
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        let pad_ui = self.reader.as_ref().map(|r| r.pad_x_px() / z).unwrap_or(24.0);
        let body = if note.trim().is_empty() {
            let quote = match &self.reader {
                Some(r) => crate::reader::selection::selection_text(&r.view, (a, b)),
                None => String::new(),
            };
            quote.split_whitespace().collect::<Vec<_>>().join(" ")
        } else {
            note.trim().to_string()
        };
        // 估算单行内容宽度（CJK 全角、西文半角）决定便签宽度
        let ink_w: f32 = body
            .lines()
            .map(|l| {
                l.chars()
                    .map(|c| if crate::text::is_wide(c) { FONT } else { FONT * 0.55 })
                    .sum::<f32>()
            })
            .fold(0.0_f32, f32::max);
        let max_w = (ui.w - 2.0 * pad_ui).clamp(160.0, 420.0);
        let want = (ink_w + 26.0).clamp(96.0, max_w);
        let inner_w = (want - 20.0).max(40.0);
        let lines = ui.wrap_text(&body, inner_w, FONT, false);
        let lh = FONT * 1.45;
        let est_h = lines.len().max(1) as f32 * lh + 18.0;
        let px = at.x.clamp(8.0, (ui.w - want - 8.0).max(8.0));
        let py = (at.y + 18.0).clamp(8.0, (ui.h - est_h - 8.0).max(8.0));
        let win = Rect::new(px, py, want, est_h);
        // 轻微投影 + 便签底 + 1px 描边（#E8DC93）
        ui.fill_round_rect(Rect::new(win.x, win.y + 3.0, win.w, win.h), 6.0, Color::rgba(0, 0, 0, 36));
        ui.fill_round_rect(win, 6.0, bg);
        ui.stroke_round_rect(win, 6.0, 1.0, edge);
        for (i, l) in lines.iter().enumerate() {
            ui.text_left(l, win.x + 10.0, win.y + 9.0 + lh * (i as f32 + 0.5), FONT, ink, false);
        }
        self.note_rect = Some(win);
    }

    /// 弹注浮窗（对照旧 egui 版 aside_popup）：只显示 aside 注释正文，再点一下任意处关闭。
    /// 日间夜间统一配色：浅黄气泡 + 深橄榄字，无边框无阴影，带指向锚点的小三角。
    /// 位置按触发所在行的位置自动上下展开，避免遮住触发当行，并整体夹在屏幕内。
    fn draw_aside(&mut self, ui: &mut Ui) {
        let Some((text, at)) = self
            .aside
            .as_ref()
            .map(|(t, _, p)| (t.trim().to_string(), *p))
        else {
            return;
        };
        const FONT: f32 = 14.0;
        const PAD: f32 = 10.0;
        const TAIL_H: f32 = 7.0;
        const TAIL_W: f32 = 7.0;
        const GAP: f32 = 5.0;
        let bg = Color::rgb(0xFF, 0xF7, 0xC2);
        let ink_col = Color::rgb(0x7F, 0x7B, 0x61);
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        // 触发所在行在屏幕上的上下边界（UI 点）；定位不到时退回点击点附近。
        let (line_top, line_bot) = self
            .reader
            .as_ref()
            .and_then(|r| {
                let ly = at.y * z + r.scroll;
                let li = r.layout.line_index_at_y(ly)?;
                let ln = &r.layout.lines[li];
                Some((
                    (ln.y_top - r.scroll) / z,
                    (ln.y_top + ln.height - r.scroll) / z,
                ))
            })
            .unwrap_or((at.y - 12.0, at.y + 12.0));
        // 估算单行内容宽度（CJK 全角、西文半角），只用来定浮层宽度。
        let ink: f32 = text
            .chars()
            .map(|c| if crate::text::is_wide(c) { FONT } else { FONT * 0.55 })
            .sum();
        let max_w = (ui.w - 16.0).clamp(120.0, 420.0);
        let want = (ink + 2.0 * PAD + 8.0).clamp(120.0, max_w);
        let lines = ui.wrap_text(&text, (want - 2.0 * PAD).max(40.0), FONT, false);
        let lh = FONT * 1.35;
        let body_h = lines.len().max(1) as f32 * lh + 2.0 * PAD;
        let px = (at.x - want * 0.5).clamp(8.0, (ui.w - want - 8.0).max(8.0));
        // 正文在屏幕上半 → 气泡往下方显示；在下半 → 往上方显示。
        // 下方：三角在上（占 TAIL_H），气泡顶 = line_bot + GAP + TAIL_H，底 = 顶 + body_h。
        // 上方：气泡底 = line_top - GAP - TAIL_H，三角在下（占 TAIL_H），气泡顶 = 底 - body_h。
        let half = ui.h * 0.5;
        let line_cy = (line_top + line_bot) * 0.5;
        let mut below = line_cy < half;
        let below_y = line_bot + GAP + TAIL_H;
        let above_y = line_top - GAP - TAIL_H - body_h;
        let fits_below = below_y + body_h <= ui.h - 8.0;
        let fits_above = above_y >= 8.0;
        if below && !fits_below && fits_above {
            below = false;
        } else if !below && !fits_above && fits_below {
            below = true;
        }
        let py = if below {
            below_y.clamp(8.0 + TAIL_H, (ui.h - body_h - 8.0).max(8.0 + TAIL_H))
        } else {
            above_y.clamp(8.0, (ui.h - body_h - TAIL_H - 8.0).max(8.0))
        };
        let win = Rect::new(px, py, want, body_h);
        // 小三角指向锚点横坐标（夹在气泡内，避免跑到圆角外）。
        let tx = at.x.clamp(win.x + 12.0, win.right() - 12.0);
        if below {
            // 气泡在下方：三角朝上，底边贴气泡顶边
            ui.fill_poly(
                &[
                    (tx - TAIL_W, win.y + 1.0),
                    (tx + TAIL_W, win.y + 1.0),
                    (tx, win.y - TAIL_H),
                ],
                bg,
            );
        } else {
            // 气泡在上方：三角朝下，底边贴气泡底边
            let by = win.bottom() - 1.0;
            ui.fill_poly(
                &[
                    (tx - TAIL_W, by),
                    (tx + TAIL_W, by),
                    (tx, by + TAIL_H),
                ],
                bg,
            );
        }
        ui.fill_round_rect(win, 10.0, bg);
        for (i, l) in lines.iter().enumerate() {
            ui.text_left(
                l,
                win.x + PAD,
                win.y + PAD + lh * (i as f32 + 0.5),
                FONT,
                ink_col,
                false,
            );
        }
    }

    /// 过伸区域内的内联手势提示（偏黑灰底上的浅色字，不用浮窗胶囊）。
    fn drag_hint(&self, ui: &mut Ui, txt: &str, k: f32, cy: f32) {
        let a = (236.0 * k.clamp(0.0, 1.0)) as u8;
        ui.text_center(txt, ui.w * 0.5, cy, 15.0, Color::rgba(0xEC, 0xEC, 0xEF, a), false);
    }

    // ========================================================================
    // 底部设置面板（三页：亮度主题 / 字号排版 / 翻页操作）
    // ========================================================================

    fn draw_panel(&mut self, ui: &mut Ui, _th: &Theme, _st: &Style) {
        let t = self.panel_t;
        if t <= 0.002 {
            return;
        }
        let w = ui.w;
        let h = ui.h;
        let slide = ease_out(self.bars_t);
        let (y_bot, panel_px, _prog_h, _tool_h) = bar_layout(h, t, slide);
        let panel_px = panel_px.min((h - y_bot).max(0.0));
        if panel_px < 2.0 {
            return;
        }
        // 面板底色与底栏同色（#2C2C2C），由 draw_bars 已铺；这里只画内容。
        let fg = Color::rgba(255, 255, 255, 255);
        let dim = Color::rgba(255, 255, 255, 228);
        let faint = Color::rgba(255, 255, 255, 78);
        let hover = Color::rgba(255, 255, 255, 24);
        let sel = ACCENT;
        let clip_r = Rect::new(0.0, y_bot, w, panel_px);
        let _ = ui.blocker(wid("panel_bg", 0), clip_r);
        ui.fill_rect(Rect::new(0.0, y_bot, w, 0.5), faint);
        let mut page = self.panel_page.min(PANEL_PAGES - 1);
        // 设置面板三页支持左右拖动切换（子面板展开时禁用，避免和取色 / 滚动冲突）
        let sub_open = (page == 1 && self.typo_edit)
            || (page == 0 && self.theme_edit)
            || self.font_pick_open;
        let dt = if ui.input.dt > 0.0 { ui.input.dt } else { 0.016 };
        // ---- 松手吸附动画：平滑滑到相邻页 / 弹回原页 ----
        if self.panel_slide_anim {
            let k = 1.0 - (-dt * 20.0).exp();
            self.panel_slide += (self.panel_slide_target - self.panel_slide) * k;
            if (self.panel_slide_target - self.panel_slide).abs() < 0.8 {
                let tgt = self.panel_slide_target;
                self.panel_slide = 0.0;
                self.panel_slide_target = 0.0;
                self.panel_slide_anim = false;
                let np = if tgt < 0.0 && page + 1 < PANEL_PAGES {
                    Some(page + 1)
                } else if tgt > 0.0 && page > 0 {
                    Some(page - 1)
                } else {
                    None
                };
                if let Some(np) = np {
                    page = np;
                    self.panel_page = np;
                    self.settings.panel_page = np as u8;
                    self.queue_settings_save();
                    self.typo_edit = false;
                    self.theme_edit = false;
                    self.panel_scroll = 0.0;
                }
            }
        } else if !(t > 0.99 && slide > 0.99) || sub_open {
            self.panel_swipe_on = false;
            self.panel_swipe_axis = 0;
            self.panel_swipe_dx = 0.0;
            self.panel_slide = 0.0;
            self.panel_slide_target = 0.0;
        } else {
            // 整个内容区跟手横拖切页：只有横向位移占优才开始；亮度滑块 / 主题条等横向控件除外。
            let inh = &*ui.input;
            let content_r = Rect::new(0.0, y_bot, w, PANEL_CONTENT_H);
            if !self.panel_swipe_on {
                if inh.press_started && content_r.contains(inh.press_pos) {
                    self.panel_swipe_on = true;
                    self.panel_swipe_axis = 0;
                    self.panel_swipe_dx = 0.0;
                }
            } else if !inh.down {
                let dx = self.panel_swipe_dx;
                self.panel_swipe_on = false;
                self.panel_swipe_axis = 0;
                self.panel_swipe_dx = 0.0;
                let can_next = dx < 0.0 && page + 1 < PANEL_PAGES;
                let can_prev = dx > 0.0 && page > 0;
                // 整页跟手滑动：拖动时当前页与相邻页一起横向平移，松手按速度/阈值吸附到目标页；
                // 滚动条、开关、按钮都按原位随页面一起绘制（禁用交互但不再被空矩形搬到屏外）。
                self.panel_slide = dx;
                if (can_next || can_prev) && dx.abs() > w * 0.06 {
                    self.panel_slide_target = if dx < 0.0 { -w } else { w };
                    self.panel_slide_anim = true;
                } else if dx.abs() > 0.01 {
                    self.panel_slide_target = 0.0;
                    self.panel_slide_anim = true;
                } else {
                    // 普通点按（没有横向位移）：不触发吸附动画，否则抬手帧 live=false 会吞掉按钮点击
                    self.panel_slide = 0.0;
                    self.panel_slide_target = 0.0;
                }
            } else if self.panel_swipe_axis == 0 {
                let dx = inh.ptr.x - inh.press_pos.x;
                let dy = inh.ptr.y - inh.press_pos.y;
                let a = inh.active;
                let excl = a == Some(wid("pb_bright", 0))
                    || a == Some(wid("pb_strip", 0))
                    || a == Some(wid("ptr_zone", 0) ^ 0x5200);
                if excl {
                    self.panel_swipe_axis = 3;
                } else if dx.abs() > 5.0 && dx.abs() > dy.abs() * 1.15 {
                    self.panel_swipe_axis = 2;
                    self.panel_swipe_dx = dx.clamp(-w, w);
                } else if dy.abs() > 10.0 && dy.abs() > dx.abs() * 1.15 {
                    self.panel_swipe_axis = 3;
                }
            } else if self.panel_swipe_axis == 2 {
                let mut dx = inh.ptr.x - inh.press_pos.x;
                let at_edge = (dx > 0.0 && page == 0) || (dx < 0.0 && page + 1 >= PANEL_PAGES);
                if at_edge {
                    dx *= 0.22;
                }
                self.panel_swipe_dx = dx.clamp(-w, w);
            }
        }
        let animating = self.panel_slide_anim || (self.panel_swipe_on && self.panel_swipe_axis == 2);
        let ox = if self.panel_slide_anim {
            self.panel_slide
        } else if self.panel_swipe_on && self.panel_swipe_axis == 2 {
            self.panel_swipe_dx
        } else {
            0.0
        };
        let live = t > 0.99 && slide > 0.99 && !animating;
        ui.push_clip(clip_r);
        // 内容只裁到「内容区」高度（240*pt），子面板滚动内容不会从底部页签后面露出来
        let content_clip = Rect::new(0.0, y_bot, w, (PANEL_CONTENT_H * t).min(panel_px));
        ui.push_clip(content_clip);
        // 相邻页跟手滑入：跟当前页并排画，观感是整条横向页面带在移动
        if animating && !sub_open {
            let nb = if ox < 0.0 { page + 1 } else if page > 0 { page - 1 } else { PANEL_PAGES };
            if nb < PANEL_PAGES {
                let n_ox = ox + (nb as f32 - page as f32) * w;
                let nb_rect = Rect::new(n_ox, y_bot, w, PANEL_CONTENT_H);
                match nb {
                    0 => self.panel_bright_page(ui, nb_rect, false, fg, dim, faint, hover),
                    1 => self.panel_font_page(ui, nb_rect, false, fg, dim, faint, hover),
                    _ => self.panel_turn_page(ui, nb_rect, false, fg, dim, faint, hover),
                }
            }
        }
        let base = Rect::new(ox, y_bot, w, PANEL_CONTENT_H);
        match page {
            0 => self.panel_bright_page(ui, base, live, fg, dim, faint, hover),
            1 => self.panel_font_page(ui, base, live, fg, dim, faint, hover),
            _ => self.panel_turn_page(ui, base, live, fg, dim, faint, hover),
        }
        ui.pop_clip();
        let tabs_y = y_bot + PANEL_CONTENT_H;
        let tabs_h = (PANEL_TABS_H * t).min((y_bot + panel_px - tabs_y).max(0.0));
        if tabs_h > 8.0 {
            if self.typo_edit && page == 1 {
                // 自定义排版子面板：整条底栏当「返回」按钮
                let rb = Rect::new(16.0, tabs_y + 6.0, w - 32.0, tabs_h - 12.0);
                let resp = ui.hit(wid("typo_back", 0), rb);
                ui.fill_round_rect(rb, 8.0, hover);
                ui.text_center("‹ 返回字号排版", w * 0.5, rb.cy(), 14.5, fg, false);
                if resp.clicked {
                    self.typo_edit = false;
                    self.panel_scroll = 0.0;
                }
            } else if self.theme_edit && page == 0 {
                // 自定义主题子面板：整条底栏当「返回」按钮
                let rb = Rect::new(16.0, tabs_y + 6.0, w - 32.0, tabs_h - 12.0);
                let resp = ui.hit(wid("theme_back", 0), rb);
                ui.fill_round_rect(rb, 8.0, hover);
                ui.text_center("‹ 返回亮度主题", w * 0.5, rb.cy(), 14.5, fg, false);
                if resp.clicked {
                    self.theme_edit = false;
                    self.panel_scroll = 0.0;
                }
            } else {
                let labels = ["亮度主题", "字号排版", "翻页操作"];
                let tw = ((w - 32.0) / PANEL_PAGES as f32).clamp(72.0, 150.0);
                let total = tw * PANEL_PAGES as f32;
                let tx0 = w * 0.5 - total * 0.5;
                for i in 0..PANEL_PAGES {
                    let r = Rect::new(tx0 + tw * i as f32, tabs_y, tw, tabs_h);
                    let on = i == page;
                    let resp = ui.hit(wid("panel_tab", i as i64), r);
                    if on {
                        ui.fill_round_rect(Rect::new(r.x + 6.0, r.y + 4.0, r.w - 12.0, r.h - 8.0), 6.0, hover);
                    }
                    let col = if on { sel } else { dim };
                    panel_tab_icon(ui, i, r.cx(), r.y + r.h * 0.34, col);
                    ui.text_center(labels[i], r.cx(), r.y + r.h * 0.73, 13.0, col, on);
                    if resp.clicked && !on {
                        self.panel_page = i;
                        self.settings.panel_page = i as u8;
                        self.queue_settings_save();
                        self.typo_edit = false;
                        self.theme_edit = false;
                        self.panel_scroll = 0.0;
                    }
                }
            }
        }
        ui.pop_clip();
    }

    /// 第 1 页：亮度主题。
    /// * 第一行：「系统 / 滑条」按钮 + 亮度滑条；
    /// * 第二行：日间 / 夜间切换 + 主题条（最多显示 5 个，其余横向拖动，末位「自定义」按钮）；
    /// * 第三行：显示信息（预留位）。
    /// 点「自定义」进入子面板：背景 / 字体色板 + 3 个保存槽（日间 / 夜间分开保存）。
    fn panel_bright_page(&mut self, ui: &mut Ui, base: Rect, live: bool, fg: Color, dim: Color, faint: Color, hover: Color) {
        let row_h = 52.0;
        let w = (base.w - 48.0).clamp(220.0, 420.0);
        let left = base.cx() - w * 0.5;
        let right = left + w;
        let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);

        if self.theme_edit {
            self.panel_theme_edit(ui, base, live, fg, dim, faint, hover, w, left, right);
            return;
        }

        // 第一行：左「系统 / 滑条」模式按钮 + 右侧亮度滑条；滑条上方只加一行小字号百分比。
        // 行高与位置保持原样（三行均分 240dp），不动其它行，避免和底部分隔线 / Tab 重叠。
        let r0 = Rect::new(left, base.y + (PANEL_CONTENT_H - row_h * 3.0) * 0.5, w, row_h);
        let cy0 = r0.y + row_h * 0.5;
        let sys_on = self.settings.sys_bright;
        let btn_r = Rect::new(r0.x, cy0 - 16.0, 86.0, 32.0);
        let br = ui.hit(wid("pb_sys", 0), if live { btn_r } else { dead });
        ui.fill_round_rect(btn_r, 6.0, if sys_on { Color::rgba(101, 167, 255, 40) } else { hover });
        ui.stroke_round_rect(btn_r, 6.0, 1.0, if sys_on { ACCENT } else { faint });
        let icx = btn_r.x + 17.0;
        if sys_on {
            super::bar_icon(ui, 5, icx, cy0, ACCENT);
        } else {
            ui.line(icx - 8.0, cy0, icx + 8.0, cy0, 1.6, dim);
            ui.fill_circle(icx + 2.0, cy0, 3.4, dim);
        }
        ui.text_left(if sys_on { "系统" } else { "滑条" }, btn_r.x + 30.0, cy0, 13.5, if sys_on { ACCENT } else { fg }, false);
        if br.clicked {
            self.settings.sys_bright = !sys_on;
            self.queue_settings_save();
            if self.settings.sys_bright {
                self.toast("已开启跟随系统亮度（设备不支持时按 100% 显示）");
            }
        }
        let cur = self.settings.bright.clamp(crate::settings::BRIGHT_MIN, crate::settings::BRIGHT_MAX);
        let live_br = live && !sys_on;
        // 滑条左右各一个 − / + 按钮，每次 ±10%；最大亮度 100%
        let dec_r = Rect::new(btn_r.right() + 8.0, cy0 - 14.0, 28.0, 28.0);
        let inc_r = Rect::new(right - 28.0, cy0 - 14.0, 28.0, 28.0);
        let can_dec = cur > crate::settings::BRIGHT_MIN + 0.001;
        let can_inc = cur < crate::settings::BRIGHT_MAX - 0.001;
        for (bid, br, icon, can, col) in [
            ("pb_bright_dec", dec_r, Icon::Minus, can_dec, if sys_on { faint } else if can_dec { fg } else { faint }),
            ("pb_bright_inc", inc_r, Icon::Plus, can_inc, if sys_on { faint } else if can_inc { fg } else { faint }),
        ] {
            let hr = ui.hit(wid(bid, 0), if live_br && can { br } else { dead });
            ui.fill_round_rect(br, 6.0, if live_br && can { hover } else { Color::rgba(255, 255, 255, 14) });
            ui.icon(icon, br.cx(), br.cy(), 9.0, col, 2.0);
            if hr.clicked {
                let delta = if icon == Icon::Minus { -0.10 } else { 0.10 };
                let nv = (cur + delta).clamp(crate::settings::BRIGHT_MIN, crate::settings::BRIGHT_MAX);
                self.settings.bright = (nv * 100.0).round() / 100.0;
                self.settings.sys_bright = false;
                self.queue_settings_save();
            }
        }
        let sr = Rect::new(dec_r.right() + 6.0, cy0 - 16.0, (inc_r.x - 6.0 - (dec_r.right() + 6.0)).max(40.0), 32.0);
        // 滑条上方百分比（贴着行顶画，不移动滑条和其它文本）
        let pct = (cur * 100.0).round() as i32;
        let pct_txt = format!("亮度 {pct}%");
        ui.text_center(&pct_txt, sr.cx(), r0.y + 7.0, 11.0, if sys_on { faint } else { dim }, false);
        let nv = ui.slider(wid("pb_bright", 0), sr, cur, crate::settings::BRIGHT_MIN, crate::settings::BRIGHT_MAX, ACCENT, Color::rgba(255, 255, 255, 60), Color::white(), live_br);
        if (nv - cur).abs() > 0.0005 {
            self.settings.bright = (nv * 100.0).round() / 100.0;
            self.settings.sys_bright = false;
            self.queue_settings_save();
        }

        // 第二行：日间 / 夜间 + 主题条（最多 5 个可见，可横向拖动，末位自定义）
        let y1 = r0.bottom();
        let cy1 = y1 + row_h * 0.5;
        let night = self.settings.night_mode;
        let seg_w = 84.0;
        let seg_r = Rect::new(left, cy1 - 16.0, seg_w, 32.0);
        for i in 0..2 {
            let hr = Rect::new(seg_r.x + seg_w * 0.5 * i as f32, seg_r.y, seg_w * 0.5, seg_r.h);
            let on = (i == 1) == night;
            let resp = ui.hit(wid("pb_dn", i as i64), if live { hr } else { dead });
            ui.fill_round_rect(hr, 5.0, if on { Color::rgba(101, 167, 255, 40) } else { hover });
            if on {
                ui.stroke_round_rect(hr, 5.0, 1.0, ACCENT);
            }
            ui.text_center(if i == 0 { "日间" } else { "夜间" }, hr.cx(), hr.cy(), 13.0, if on { ACCENT } else { dim }, on);
            if resp.clicked && !on {
                self.settings.night_mode = i == 1;
                self.theme_scroll = 0.0;
                self.queue_settings_save();
                self.apply_theme_change();
            }
        }
        let list: &[Theme] = if night { &crate::render::theme::NIGHT } else { &crate::render::theme::DAY };
        let n = list.len() + 1;
        let cur_idx = if night { self.settings.night } else { self.settings.theme } as usize;
        let x_start = seg_r.right() + 10.0;
        let avail = (right - x_start).max(40.0);
        let gap = 6.0f32;
        let side = ((avail - gap * 4.0) / 5.0).floor().clamp(14.0, 34.0).min(row_h - 10.0);
        let total = side * n as f32 + gap * (n as f32 - 1.0);
        let max_scroll = (total - avail).max(0.0);
        let strip = Rect::new(x_start, cy1 - side * 0.5 - 4.0, avail, side + 8.0);
        ui.push_clip(strip);
        // 整条主题条作为一个按压 / 横拖热区（格子不再单独注册 hit，否则按压被格子抢走，
        // 主题多于 5 个时横向滚动永远起不了手，右侧看起来就像超出边框被截断）。
        self.theme_scroll = self.theme_scroll.clamp(0.0, max_scroll);
        let sr_resp = ui.hit(wid("pb_strip", 0), if live { strip } else { dead });
        if sr_resp.dragging {
            self.theme_scroll = (self.theme_scroll - sr_resp.drag_dx).clamp(0.0, max_scroll);
        }
        let x0 = x_start - self.theme_scroll;
        let mut pick: Option<usize> = None;
        for i in 0..n {
            let cr = Rect::new(x0 + (side + gap) * i as f32, cy1 - side * 0.5, side, side);
            if cr.right() < strip.x || cr.x > strip.right() {
                continue;
            }
            let on = cur_idx == i;
            if i < list.len() {
                let t = &list[i];
                ui.fill_round_rect(cr, 5.0, Color::rgb(t.bg[0], t.bg[1], t.bg[2]));
                let lh = (side / 9.0).max(1.5);
                for k in 0..3 {
                    let y = cr.y + side * 0.28 + lh * 2.0 * k as f32;
                    ui.line(cr.x + side * 0.22, y, cr.right() - side * 0.22, y, lh, Color::rgb(t.fg[0], t.fg[1], t.fg[2]));
                }
            } else {
                // 末位：自定义按钮（虚线框 + 加号）
                ui.fill_round_rect(cr, 5.0, hover);
                let dashes = 5;
                for k in 0..dashes {
                    let t0 = k as f32 / dashes as f32;
                    let t1 = (k as f32 + 0.55) / dashes as f32;
                    ui.line(cr.x + cr.w * t0, cr.y, cr.x + cr.w * t1, cr.y, 1.2, dim);
                    ui.line(cr.x + cr.w * t0, cr.bottom(), cr.x + cr.w * t1, cr.bottom(), 1.2, dim);
                    ui.line(cr.x, cr.y + cr.h * t0, cr.x, cr.y + cr.h * t1, 1.2, dim);
                    ui.line(cr.right(), cr.y + cr.h * t0, cr.right(), cr.y + cr.h * t1, 1.2, dim);
                }
                ui.icon(Icon::Plus, cr.cx(), cr.cy(), side * 0.5, if on { ACCENT } else { dim }, 2.0);
            }
            ui.stroke_round_rect(cr, 5.0, if on { 2.0 } else { 0.0 }, if on { ACCENT } else { faint });
            if on {
                ui.stroke_round_rect(cr.inset(-1.5), 6.5, 1.5, ACCENT);
            }
        }
        // 没有拖动的一段点击：按按下位置换算成第几格
        if sr_resp.clicked && live {
            let px = ui.input.press_pos.x;
            let fi = ((px - x0) / (side + gap)).floor();
            if fi >= 0.0 && (fi as usize) < n {
                let idx = fi as usize;
                let cr = Rect::new(x0 + (side + gap) * idx as f32, cy1 - side * 0.5, side, side);
                if px >= cr.x - 3.0 && px <= cr.right() + 3.0 {
                    pick = Some(idx);
                }
            }
        }
        ui.pop_clip();
        if let Some(i) = pick {
            if i < list.len() {
                if night {
                    self.settings.night = i as u8;
                    self.settings.night_mode = true;
                } else {
                    self.settings.theme = i as u8;
                    self.settings.night_mode = false;
                }
                self.queue_settings_save();
                self.apply_theme_change();
            } else {
                // 自定义：进入子面板（当前自定义配色立刻生效并作为取色起点；日间 / 夜间各一套）
                let cur = self.settings.custom_colors(night);
                let (h, s, v) = rgb_to_hsv(cur.0);
                self.theme_h = h;
                self.theme_s = s;
                self.theme_v = v;
                self.theme_pick_fg = false;
                self.settings.set_custom(night, cur.0, cur.1);
                self.theme_edit = true;
                self.panel_scroll = 0.0;
                if !self.settings.theme_slots(night).iter().any(|s| s.used) {
                    self.settings.theme_slot = 0;
                }
                self.apply_theme_change();
            }
        }

        // 第三行：显示信息（预留位）
        let r2 = Rect::new(left, y1 + row_h, w, row_h);
        ui.text_left("显示信息", r2.x, r2.cy(), 14.5, fg, false);
        ui.text_right("预留", r2.right(), r2.cy(), 13.0, faint, false);
        for k in 1..3 {
            ui.fill_rect(Rect::new(left, r0.y + row_h * k as f32, w, 1.0), faint.fade(0.5));
        }
    }

    /// 自定义主题子面板（对照 参考阅读器）：日间 / 夜间各 3 个保存槽 + 背景 / 字体色板 +
    /// 自选颜色（HSV 色域方块 + 色相条）+ 即时预览（任何改动立刻套到阅读页并重绘，无需再点「应用」）。
    #[allow(clippy::too_many_arguments)]
    fn panel_theme_edit(&mut self, ui: &mut Ui, base: Rect, live: bool, fg: Color, dim: Color, faint: Color, hover: Color, w: f32, left: f32, right: f32) {
        use crate::settings::{THEME_BG_PALETTE, THEME_FG_PALETTE, THEME_SLOTS};
        let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
        let night = self.settings.night_mode;
        let (mut bg, mut fgk) = self.settings.custom_colors(night);
        let before = (bg, fgk);
        let slot = (self.settings.theme_slot as usize).min(THEME_SLOTS - 1);
        let content_h = 452.0;
        {
            let mut sc = self.panel_scroll;
            self.list_scroll(ui, base, content_h, &mut sc);
            self.panel_scroll = sc;
        }
        let mut y = base.y + 4.0 - self.panel_scroll;
        let ptr = ui.input.ptr;

        // 第一行：保存槽（点槽位 = 套用该槽颜色并即时预览；「存入」= 当前颜色写进槽）
        ui.text_left("保存到槽", left, y + 18.0, 14.5, fg, false);
        let bw = 54.0;
        let gap = 6.0;
        let x0 = right - (bw + gap) * THEME_SLOTS as f32 + gap;
        let mut slot_apply: Option<usize> = None;
        for i in 0..THEME_SLOTS {
            let r = Rect::new(x0 + (bw + gap) * i as f32, y + 2.0, bw, 32.0);
            let resp = ui.hit(wid("pte_slot", i as i64), if live { r } else { dead });
            let used = self.settings.theme_slots(night).get(i).map(|s| s.used).unwrap_or(false);
            let on = i == slot;
            ui.fill_round_rect(r, 6.0, if on { Color::rgba(101, 167, 255, 40) } else { hover });
            ui.stroke_round_rect(r, 6.0, 1.0, if on { ACCENT } else { faint });
            let slab = if used { format!("槽{}", i + 1) } else { "空槽".to_string() };
            ui.text_center(&slab, r.cx(), r.cy(), 12.0, if used || on { fg } else { dim }, on);
            if resp.clicked {
                self.settings.theme_slot = i as u8;
                slot_apply = Some(i);
            }
        }
        let sv_btn = Rect::new(x0 - 58.0, y + 2.0, 52.0, 32.0);
        if ui.text_button(wid("pte_save", 0), if live { sv_btn } else { dead }, "存入", ACCENT, hover, 13.0, false) {
            self.settings.save_theme_slot(slot, bg, fgk);
            self.queue_settings_save();
            self.toast(format!("已保存到{}槽{}", if night { "夜间" } else { "日间" }, slot + 1));
        }
        y += 40.0;

        // 第二行：背景色板（12 色）
        ui.text_left("背景", left, y + 16.0, 14.5, fg, false);
        let px0 = left + 44.0;
        let ncol = THEME_BG_PALETTE.len() as f32;
        let cell = ((right - px0 - (ncol - 1.0) * 4.0) / ncol).floor().clamp(14.0, 26.0);
        for (i, c) in THEME_BG_PALETTE.iter().enumerate() {
            let r = Rect::new(px0 + (cell + 4.0) * i as f32, y + 1.0, cell, cell);
            let resp = ui.hit(wid("pte_bg", i as i64), if live { r } else { dead });
            ui.fill_round_rect(r, 4.0, Color::rgb(c[0], c[1], c[2]));
            let on = bg == *c && !self.theme_pick_fg;
            ui.stroke_round_rect(r, 4.0, if on { 2.0 } else { 1.0 }, if on { ACCENT } else { faint });
            if resp.clicked {
                bg = *c;
                self.theme_pick_fg = false;
                let (h, s, v) = rgb_to_hsv(bg);
                self.theme_h = h;
                self.theme_s = s;
                self.theme_v = v;
            }
        }
        y += cell + 8.0;
        // 第三行：字体色板（12 色）
        ui.text_left("字体", left, y + 16.0, 14.5, fg, false);
        for (i, c) in THEME_FG_PALETTE.iter().enumerate() {
            let r = Rect::new(px0 + (cell + 4.0) * i as f32, y + 1.0, cell, cell);
            let resp = ui.hit(wid("pte_fg", i as i64), if live { r } else { dead });
            ui.fill_round_rect(r, 4.0, Color::rgb(c[0], c[1], c[2]));
            let on = fgk == *c && self.theme_pick_fg;
            ui.stroke_round_rect(r, 4.0, if on { 2.0 } else { 1.0 }, if on { ACCENT } else { faint });
            if resp.clicked {
                fgk = *c;
                self.theme_pick_fg = true;
                let (h, s, v) = rgb_to_hsv(fgk);
                self.theme_h = h;
                self.theme_s = s;
                self.theme_v = v;
            }
        }
        y += cell + 10.0;

        // 第四块：自选颜色（目标：背景 / 字体；HSV 色域方块 + 色相条，拖动即时预览）
        let hdr_y = y;
        ui.text_left("自选颜色", left, hdr_y + 14.0, 14.5, fg, false);
        let pw = 54.0;
        let px_start = left + 72.0;
        for t in 0..2usize {
            let r = Rect::new(px_start + (pw + 6.0) * t as f32, hdr_y, pw, 28.0);
            let on = self.theme_pick_fg == (t == 1);
            if pill(ui, wid("pte_target", t as i64), if live { r } else { dead }, if t == 0 { "背景" } else { "字体" }, on, fg, dim, faint, hover, live) {
                self.theme_pick_fg = t == 1;
                let (h, s, v) = rgb_to_hsv(if t == 0 { bg } else { fgk });
                self.theme_h = h;
                self.theme_s = s;
                self.theme_v = v;
            }
        }
        let cur_t = if self.theme_pick_fg { fgk } else { bg };
        let hex = format!("#{:02X}{:02X}{:02X}", cur_t[0], cur_t[1], cur_t[2]);
        ui.text_right(&hex, right, hdr_y + 14.0, 13.0, dim, false);
        y += 34.0;
        let sv = Rect::new(left, y, w, 104.0);
        let sv_resp = ui.hit(wid("pte_sv", 0), if live { sv } else { dead });
        if sv_resp.down {
            let s = ((ptr.x - sv.x) / sv.w).clamp(0.0, 1.0);
            let v = (1.0 - (ptr.y - sv.y) / sv.h).clamp(0.0, 1.0);
            self.theme_s = s;
            self.theme_v = v;
            let c = hsv_to_rgb(self.theme_h, s, v);
            if self.theme_pick_fg {
                fgk = c;
            } else {
                bg = c;
            }
        }
        let hue_col = hsv_to_rgb(self.theme_h, 1.0, 1.0);
        ui.fill_rect(sv, Color::rgb(hue_col[0], hue_col[1], hue_col[2]));
        ui.hgrad(sv, Color::rgba(255, 255, 255, 255), Color::rgba(255, 255, 255, 0));
        ui.vgrad(sv, Color::rgba(0, 0, 0, 0), Color::rgba(0, 0, 0, 255));
        let mkx = sv.x + self.theme_s * sv.w;
        let mky = sv.y + (1.0 - self.theme_v) * sv.h;
        ui.stroke_circle(mkx, mky, 6.0, 1.8, Color::white());
        ui.stroke_circle(mkx, mky, 7.5, 1.0, Color::rgba(0, 0, 0, 130));
        y += sv.h + 8.0;
        let hb = Rect::new(left, y, w, 16.0);
        let hb_resp = ui.hit(wid("pte_hue", 0), if live { hb } else { dead });
        if hb_resp.down {
            self.theme_h = (((ptr.x - hb.x) / hb.w).clamp(0.0, 0.9999)) * 360.0;
            let c = hsv_to_rgb(self.theme_h, self.theme_s, self.theme_v);
            if self.theme_pick_fg {
                fgk = c;
            } else {
                bg = c;
            }
        }
        for k in 0..6usize {
            let xa = hb.x + hb.w * k as f32 / 6.0;
            let xb = hb.x + hb.w * (k + 1) as f32 / 6.0;
            let ca = hsv_to_rgb(k as f32 * 60.0, 1.0, 1.0);
            let cb = hsv_to_rgb((k + 1) as f32 * 60.0, 1.0, 1.0);
            ui.hgrad(Rect::new(xa, hb.y, xb - xa + 0.5, hb.h), Color::rgb(ca[0], ca[1], ca[2]), Color::rgb(cb[0], cb[1], cb[2]));
        }
        let hx = hb.x + hb.w * (self.theme_h / 360.0);
        ui.fill_round_rect(Rect::new(hx - 2.0, hb.y - 2.0, 4.0, hb.h + 4.0), 2.0, Color::white());
        y += hb.h + 12.0;
        // 预览条 + 完成
        let pv = Rect::new(left, y, (w - 108.0).max(120.0), 38.0);
        ui.fill_round_rect(pv, 6.0, Color::rgb(bg[0], bg[1], bg[2]));
        let th = crate::render::theme::custom(bg, fgk, night);
        let tcol = Color::rgb(th.fg[0], th.fg[1], th.fg[2]);
        ui.text_left("预览 Aa 123", pv.x + 12.0, pv.cy(), 14.0, tcol, false);
        ui.text_right("09:41", pv.right() - 10.0, pv.cy(), 11.0, Color::rgb(th.rt_fg[0], th.rt_fg[1], th.rt_fg[2]), false);
        let done = Rect::new(pv.right() + 8.0, y, 100.0, 38.0);
        if ui.button(wid("pte_apply", 0), if live { done } else { dead }, "完成", ACCENT, Color::white(), 14.0, 8.0) {
            self.theme_edit = false;
            self.panel_scroll = 0.0;
            self.queue_settings_save();
        }
        // 点已有槽：取出槽里的颜色，同步取色器并即时预览
        if let Some(i) = slot_apply {
            if let Some(sl) = self.settings.theme_slots(night).get(i).copied() {
                if sl.used {
                    bg = sl.bg;
                    fgk = sl.fg;
                    self.theme_pick_fg = false;
                    let (h, s, v) = rgb_to_hsv(bg);
                    self.theme_h = h;
                    self.theme_s = s;
                    self.theme_v = v;
                }
            }
        }
        // 即时预览：任何颜色改动立刻写进设置、切到自定义主题并重绘阅读页
        if (bg, fgk) != before {
            self.settings.set_custom(night, bg, fgk);
            self.apply_theme_change();
        }
    }


    /// 第 2 页：字号排版（字号 / 字体 / 排版预设 / 方案；「自定义」进入子面板）。
    fn panel_font_page(&mut self, ui: &mut Ui, base: Rect, live: bool, fg: Color, dim: Color, faint: Color, hover: Color) {
        let w = (base.w - 48.0).clamp(220.0, 420.0);
        let left = base.cx() - w * 0.5;
        let right = left + w;
        let dead = Rect::new(-8.0, -8.0, 0.0, 0.0);
        let now = self.time;

        if self.typo_edit {
            // 自定义排版子面板：行距 / 段距 / 首行缩进 / 上下边距 / 左右边距 + 保存槽位
            // 每行中间是滑条（粗调），右侧 +- 按显示精度精确步进：两位小数 0.01、一位小数 0.1、整数 1。
            let content_h = 50.0 * 6.0 + 8.0;
            { let mut __sc = self.panel_scroll; self.list_scroll(ui, base, content_h, &mut __sc); self.panel_scroll = __sc; }
            let mut y = base.y + 6.0 - self.panel_scroll;
            let mut changed = false;
            if let Some(v) = dark_item(ui, y, left, right, "行距", wid("pt_sp", 0), self.settings.spacing, SPACING_MIN, SPACING_MAX, 0.01, 2, live, fg, faint, hover) {
                self.settings.spacing = v;
                self.settings.mark_typo_custom();
                changed = true;
            }
            y += 50.0;
            if let Some(v) = dark_item(ui, y, left, right, "段距", wid("pt_pg", 0), self.settings.para_gap, PARA_GAP_MIN, PARA_GAP_MAX, 0.1, 1, live, fg, faint, hover) {
                self.settings.para_gap = v;
                self.settings.mark_typo_custom();
                changed = true;
            }
            y += 50.0;
            if let Some(v) = dark_item(ui, y, left, right, "首行缩进", wid("pt_in", 0), self.settings.indent, INDENT_MIN, INDENT_MAX, 1.0, 0, live, fg, faint, hover) {
                self.settings.indent = v;
                self.settings.mark_typo_custom();
                changed = true;
            }
            y += 50.0;
            if let Some(v) = dark_item(ui, y, left, right, "上下边距", wid("pt_py", 0), self.settings.pad_y, PAD_Y_MIN, PAD_Y_MAX, 1.0, 0, live, fg, faint, hover) {
                self.settings.pad_y = v;
                self.settings.mark_typo_custom();
                changed = true;
            }
            y += 50.0;
            if let Some(v) = dark_item(ui, y, left, right, "左右边距", wid("pt_px", 0), self.settings.pad_x, PAD_X_MIN, PAD_X_MAX, 1.0, 0, live, fg, faint, hover) {
                self.settings.pad_x = v;
                self.settings.mark_typo_custom();
                changed = true;
            }
            y += 50.0;
            ui.text_left("保存为方案", left, y + 25.0, 14.5, fg, false);
            let bw = 54.0;
            let gap = 6.0;
            let x0 = right - bw * 3.0 - gap * 2.0;
            let mut save_slot: Option<usize> = None;
            for i in 0..TYPO_SLOTS {
                let r = Rect::new(x0 + (bw + gap) * i as f32, y + 8.0, bw, 34.0);
                let resp = ui.hit(wid("pt_save", i as i64), if live { r } else { dead });
                ui.fill_round_rect(r, 6.0, hover);
                ui.stroke_round_rect(r, 6.0, 1.0, faint);
                let used = self.settings.typo_slot_name(i).is_some();
                let name = self.settings.typo_slot_name(i).map(|s| s.to_string()).unwrap_or_else(|| format!("槽{}", i + 1));
                let shown = ui.fit_text(&name, bw - 8.0, 12.0, false);
                ui.text_center(&shown, r.cx(), r.cy(), 12.0, if used { fg } else { dim }, false);
                if resp.clicked {
                    save_slot = Some(i);
                }
            }
            if let Some(i) = save_slot {
                self.settings.save_typo_slot(i);
                self.queue_settings_save();
                let n = self.settings.typo_slot_name(i).unwrap_or("").to_string();
                self.toast(format!("已保存排版方案：{n}"));
                self.mark_read_style(now);
            }
            if changed {
                self.queue_settings_save();
                self.mark_read_style(now);
            }
            return;
        }

        let row_h = 52.0;
        let y0 = base.y + (PANEL_CONTENT_H - row_h * 4.0) * 0.5;
        // 第一行：字号（步进器）
        let r0 = Rect::new(left, y0, w, row_h);
        let vstr = format!("{:.0}", self.settings.size);
        let sr = Rect::new(right - 196.0, r0.y + 8.0, 196.0, 36.0);
        ui.text_left("字号", r0.x, r0.cy(), 14.5, fg, false);
        let act = dark_stepper(
            ui,
            wid("pf_size", 0),
            sr,
            &vstr,
            self.settings.size > FONT_SIZE_MIN + 0.01,
            self.settings.size < FONT_SIZE_MAX - 0.01,
            fg,
            faint,
            hover,
            live,
        );
        if act != 0 {
            self.settings.size = (self.settings.size + act as f32).clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
            self.queue_settings_save();
            self.mark_read_style(now);
        }

        // 第二行：字体（点击展开下拉列表，选「自动」或字体库里的某个字体族）
        let r1 = Rect::new(left, y0 + row_h, w, row_h);
        ui.text_left("字体", r1.x, r1.cy(), 14.5, fg, false);
        let fname = if self.settings.font.is_empty() { "自动".to_string() } else { self.settings.font.clone() };
        let fr = Rect::new(right - 176.0, r1.y + 8.0, 176.0, 36.0);
        let fresp = ui.hit(wid("pf_font", 0), if live { fr } else { dead });
        ui.fill_round_rect(fr, 7.0, hover);
        ui.stroke_round_rect(fr, 7.0, 1.0, faint);
        let shown = ui.fit_text(&fname, fr.w - 42.0, 13.5, false);
        ui.text_left(&shown, fr.x + 10.0, fr.cy(), 13.5, fg, false);
        // 向下小箭头提示可展开下拉
        let ax = fr.right() - 14.0;
        ui.fill_poly(&[(ax - 4.5, fr.cy() - 2.0), (ax + 4.5, fr.cy() - 2.0), (ax, fr.cy() + 3.5)], dim);
        if fresp.clicked {
            self.font_pick_open = !self.font_pick_open;
            self.font_pick_scroll = 0.0;
        }

        // 第三行：排版预设（紧凑 / 标准 / 宽松 / 自定义）
        let r2 = Rect::new(left, y0 + row_h * 2.0, w, row_h);
        ui.text_left("排版", r2.x, r2.cy(), 14.5, fg, false);
        let pw = 60.0;
        let gap = 8.0;
        let px0 = right - pw * 4.0 - gap * 3.0;
        let cur_preset = self.settings.preset_index();
        let labels = [TYPO_PRESETS[0].name, TYPO_PRESETS[1].name, TYPO_PRESETS[2].name, "自定义"];
        let mut act_preset: Option<usize> = None;
        for i in 0..4 {
            let r = Rect::new(px0 + (pw + gap) * i as f32, r2.cy() - 15.0, pw, 30.0);
            let on = if i < 3 { cur_preset == Some(i) && !self.settings.typo_custom } else { self.settings.typo_custom };
            if pill(ui, wid("pf_preset", i as i64), r, labels[i], on, fg, dim, faint, hover, live) {
                act_preset = Some(i);
            }
        }
        if let Some(i) = act_preset {
            if i < 3 {
                if cur_preset != Some(i) {
                    self.settings.apply_preset(i);
                    self.queue_settings_save();
                    self.mark_read_style(now);
                }
            } else {
                self.typo_edit = true;
                self.panel_scroll = 0.0;
            }
        }

        // 第四行：已存方案槽位
        let r3 = Rect::new(left, y0 + row_h * 3.0, w, row_h);
        ui.text_left("方案", r3.x, r3.cy(), 14.5, fg, false);
        let x_start = r3.x + 40.0;
        let gap = 8.0;
        let cw = (((right - x_start) - gap * 2.0) / 3.0).clamp(44.0, 112.0);
        let mut shown_n = 0usize;
        let mut act_slot: Option<usize> = None;
        for i in 0..TYPO_SLOTS {
            let Some(name) = self.settings.typo_slot_name(i).map(|s| s.to_string()) else { continue };
            let r = Rect::new(x_start + (cw + gap) * shown_n as f32, r3.cy() - 15.0, cw, 30.0);
            let on = self.settings.matches_typo_slot(i);
            if pill(ui, wid("pf_slot", i as i64), r, &name, on, fg, dim, faint, hover, live) {
                act_slot = Some(i);
            }
            shown_n += 1;
        }
        if shown_n == 0 {
            ui.text_right("暂无方案（自定义里保存）", r3.right(), r3.cy(), 12.5, faint, false);
        }
        if let Some(i) = act_slot {
            if self.settings.apply_typo_slot(i) {
                self.queue_settings_save();
                self.mark_read_style(now);
            }
        }
        for k in 1..4 {
            ui.fill_rect(Rect::new(left, y0 + row_h * k as f32, w, 1.0), faint.fade(0.5));
        }
    }

    /// 字体下拉选择窗：锚在面板「字体」行上方，列出「自动」+ fonts_list，
    /// 点选项即切换正文字体；点窗外或返回键关闭。
    fn draw_font_pick(&mut self, ui: &mut Ui) {
        let w = ui.w;
        let h = ui.h;
        // 全屏遮罩先登记（在下层），点窗外归它收起下拉；选项行后登记压在遮罩之上。
        let outside = ui.blocker(wid("font_pick_mask", 0), Rect::new(0.0, 0.0, w, h)).clicked;
        // 与 panel_font_page 同一套几何，定位「字体」按钮，下拉窗右对齐并向上展开。
        let slide = ease_out(self.bars_t);
        let (y_bot, _panel_px, _prog_h, _tool_h) = bar_layout(h, self.panel_t, slide);
        let panel_w = (w - 48.0).clamp(220.0, 420.0);
        let right = w * 0.5 + panel_w * 0.5;
        let fr = Rect::new(right - 176.0, y_bot + 16.0 + 52.0 + 8.0, 176.0, 36.0);
        let pop_w = fr.w.max(200.0);
        let row_h = 44.0;
        let n = self.fonts_list.len() + 1;
        let visible = ((fr.y - 16.0) / row_h).floor().max(1.0) as usize;
        let show = n.min(visible.max(1).min(8));
        let pop_h = show as f32 * row_h + 8.0;
        let pop_x = (fr.right() - pop_w).clamp(8.0, (w - pop_w - 8.0).max(8.0));
        let pop_y = (fr.y - 6.0 - pop_h).clamp(8.0, (h - pop_h - 8.0).max(8.0));
        let win = Rect::new(pop_x, pop_y, pop_w, pop_h);
        ui.fill_round_rect(Rect::new(win.x, win.y + 3.0, win.w, win.h), 8.0, Color::rgba(0, 0, 0, 60));
        ui.fill_round_rect(win, 8.0, Color::rgb(38, 38, 40));
        ui.stroke_round_rect(win, 8.0, 1.0, Color::rgba(255, 255, 255, 78));
        let list = Rect::new(win.x + 4.0, win.y + 4.0, win.w - 8.0, win.h - 8.0);
        ui.push_clip(list);
        let content_h = n as f32 * row_h;
        { let mut __sc = self.font_pick_scroll; self.list_scroll(ui, list, content_h, &mut __sc); self.font_pick_scroll = __sc; }
        let y0 = list.y - self.font_pick_scroll;
        let mut pick: Option<String> = None;
        for i in 0..n {
            let y = y0 + i as f32 * row_h;
            if y + row_h < list.y || y > list.bottom() {
                continue;
            }
            let (fam, label) = if i == 0 {
                (String::new(), "自动".to_string())
            } else {
                let f = self.fonts_list[i - 1].clone();
                (f.clone(), f)
            };
            let on = self.settings.font == fam;
            let rr = Rect::new(list.x, y, list.w, row_h);
            let resp = ui.hit(wid("font_pick_row", i as i64), rr);
            if resp.down {
                ui.fill_rect(rr, Color::rgba(255, 255, 255, 32));
            } else if on {
                ui.fill_rect(rr, Color::rgba(255, 255, 255, 18));
            }
            let shown = ui.fit_text(&label, rr.w - 44.0, 14.0, on);
            ui.text_left(&shown, rr.x + 12.0, rr.cy(), 14.0, if on { ACCENT } else { Color::white() }, on);
            if on {
                ui.icon(Icon::Check, rr.right() - 18.0, rr.cy(), 16.0, ACCENT, 2.2);
            }
            ui.fill_rect(Rect::new(rr.x + 8.0, rr.bottom() - 0.5, rr.w - 16.0, 0.5), Color::rgba(255, 255, 255, 20));
            if resp.clicked {
                pick = Some(fam);
            }
        }
        ui.pop_clip();
        if outside || pick.is_some() {
            self.font_pick_open = false;
        }
        if let Some(f) = pick {
            if self.settings.font != f {
                self.settings.font = f;
                self.queue_settings_save();
                self.reload_fonts();
                self.mark_read_style(self.time);
                let name = if self.settings.font.is_empty() { "自动".to_string() } else { self.settings.font.clone() };
                self.toast(format!("正文字体：{name}"));
            }
        }
    }

    /// 第 3 页：翻页操作（翻页动画 / 翻页热区 / 上滑返回书架 / 界面大小）。
    fn panel_turn_page(&mut self, ui: &mut Ui, base: Rect, live: bool, fg: Color, dim: Color, faint: Color, hover: Color) {
        let row_h = 52.0;
        let w = (base.w - 48.0).clamp(220.0, 420.0);
        let left = base.cx() - w * 0.5;
        let right = left + w;
        let y0 = base.y + (PANEL_CONTENT_H - row_h * 4.0) * 0.5;

        // 翻页动画：滑动 / 仿真 / 无动作
        let r0 = Rect::new(left, y0, w, row_h);
        ui.text_left("翻页动画", r0.x, r0.cy(), 14.5, fg, false);
        let pw = 62.0;
        let gap = 8.0;
        let px0 = right - pw * 3.0 - gap * 2.0;
        for (i, name) in ["滑动", "仿真", "无动作"].iter().enumerate() {
            let r = Rect::new(px0 + (pw + gap) * i as f32, r0.cy() - 15.0, pw, 30.0);
            let on = self.settings.anim as usize == i;
            if pill(ui, wid("ptr_anim", i as i64), r, name, on, fg, dim, faint, hover, live) && !on {
                self.settings.anim = i as u8;
                self.queue_settings_save();
                if i == 2 {
                    self.turn = None;
                    self.drag_turn = None;
                }
            }
        }

        // 翻页热区：1% 一档
        let r1 = Rect::new(left, y0 + row_h, w, row_h);
        if let Some(v) = dark_item(ui, r1.y, left, right, "翻页热区", wid("ptr_zone", 0), self.settings.zone, ZONE_MIN, ZONE_MAX, 0.01, 3, live, fg, faint, hover) {
            self.settings.zone = v.clamp(ZONE_MIN, ZONE_MAX);
            if let Some(r) = &mut self.reader {
                r.zone = self.settings.zone;
            }
            self.queue_settings_save();
        }

        // 上滑返回书架
        let r2 = Rect::new(left, y0 + row_h * 2.0, w, row_h);
        ui.text_left("上滑返回书架", r2.x, r2.cy(), 14.5, fg, false);
        let tr = Rect::new(right - 64.0, r2.cy() - 16.0, 60.0, 32.0);
        let nv = ui.toggle_enabled(wid("ptr_swipe", 0), tr, self.settings.swipe_back, ACCENT, live);
        if nv != self.settings.swipe_back {
            self.settings.swipe_back = nv;
            self.queue_settings_save();
        }

        // 界面大小：步进 5%（显示待应用值；实际 scale 走 80ms 防抖，连续点不卡）
        let r3 = Rect::new(left, y0 + row_h * 3.0, w, row_h);
        let scale = self.ui_scale_shown();
        let vstr = format!("{}%", (scale * 100.0).round() as i32);
        let sr = Rect::new(right - 196.0, r3.y + 8.0, 196.0, 36.0);
        ui.text_left("界面大小", r3.x, r3.cy(), 14.5, fg, false);
        let act = dark_stepper(
            ui,
            wid("ptr_scale", 0),
            sr,
            &vstr,
            scale > UI_SCALE_MIN + 0.005,
            scale < UI_SCALE_MAX - 0.005,
            fg,
            faint,
            hover,
            live,
        );
        if act != 0 {
            let nv = ((scale + act as f32 * 0.05) * 20.0).round() / 20.0;
            let nv = nv.clamp(UI_SCALE_MIN, UI_SCALE_MAX);
            if (nv - scale).abs() > 1e-3 {
                self.queue_ui_scale(nv);
            }
        }
        for k in 1..4 {
            ui.fill_rect(Rect::new(left, y0 + row_h * k as f32, w, 1.0), faint.fade(0.5));
        }
    }

    fn apply_theme_change(&mut self) {
        self.page_cache.clear();
        self.prefetch_slots.clear();
        self.canvas = None;
        self.canvas_key = None;
        self.canvas_missing = None;
        self.prefetch_last = 0.0;
        self.redraw();
    }

// ========================================================================
    // 侧边目录（参考阅读器`WindowUIChapList` 1:1）
    // 面板宽 0.8875W（横屏 0.618W）；400ms Decelerate 开合 + 1:1 拖拽；
    // 遮罩 alpha = 露出比例 * 0.7；右侧 5dp 投影；标题 17sp / 作者 12sp；
    // ZYTabView 55dp 三等宽（书签 / 笔记 / 目录，默认目录）+ 全宽 2dp 指示条（250ms 橡皮筋）。
    // ========================================================================

    fn draw_drawer(&mut self, ui: &mut Ui, th: &Theme, st: &Style) {
        let w = ui.w;
        let h = ui.h;
        let dw = self.drawer_w(w, h);
        self.drawer_panel_w = dw;
        let fg_c = Color::rgb(th.fg[0], th.fg[1], th.fg[2]);
        let accent = Color::rgb(th.accent[0], th.accent[1], th.accent[2]);
        let night = th.night;
        let hairline = Color::rgba(th.fg[0], th.fg[1], th.fg[2], 26); // 10% 文字色
        // 所有抽屉文字都从主题主色（页面正文色 `th.fg`）派生：
        // 正文用主色原色（不再硬编码 #000/#585858），次要文字用主色半透明；
        // 这样浅色主题、纸纹底图主题、深底日间主题（苍劲/海蓝）都能保持正确对比与一致观感。
        let item_text = fg_c;
        let toc_text = fg_c;
        let press_c = Color::rgba(0x56, 0x56, 0x56, 0x17); // color_chap_select #17565656
        let meta_c = if night {
            Color::rgba(th.fg[0], th.fg[1], th.fg[2], 170)
        } else {
            Color::rgba(th.fg[0], th.fg[1], th.fg[2], 200)
        };
        let hint_c = if night {
            Color::rgba(th.fg[0], th.fg[1], th.fg[2], 130)
        } else {
            Color::rgba(th.fg[0], th.fg[1], th.fg[2], 165)
        };

        // ---- 1:1 跟手拖拽（AbsGestureWindow：|dx|>slop 且 |dy/dx|<0.8；left clamp 在 [-panelW, 0]）----
        let (pstart, ptr, down, press_pos, now) = {
            let i: &crate::ui::Input = ui.input;
            (i.press_started, i.ptr, i.down, i.press_pos, self.time)
        };
        // 滑轨命中带：在这里按下是拖滑块，不启动左右收起手势（用上一帧真实命中带）。
        let on_scrollbar = self.drawer_sb_band.is_some_and(|b| b.contains(press_pos));
        if pstart && !on_scrollbar && self.sidebar_t > 0.002 && self.drawer_drag.is_none() {
            self.drawer_drag = Some((press_pos.x, press_pos.y, self.sidebar_t, now));
            self.drawer_dragging = false;
        }
        if let Some((x0, y0, t0, time0)) = self.drawer_drag {
            let dx = ptr.x - x0;
            let dy = ptr.y - y0;
            // 加大触发收起的横向阈值：向左累计拖过一大段距离才启动收起手势，
            // 阈值之前抽屉纹丝不动；触发后的跟手速率与松手判定保持原样。
            const TRIGGER: f32 = 60.0;
            let horiz = (-dx) >= TRIGGER && dy.abs() < dx.abs() * 0.6;
            if down {
                if horiz || self.drawer_dragging {
                    self.drawer_dragging = true;
                    self.sidebar_anim = false;
                    // 补偿触发前那段位移，使启动瞬间 sidebar_t 仍等于 t0（不跳变/不闪烁），
                    // 之后仍按原速率 dx/dw 1:1 跟手。
                    self.sidebar_t = (t0 + (dx + TRIGGER) / dw).clamp(0.0, 1.0);
                }
            } else {
                self.drawer_drag = None;
                if self.drawer_dragging {
                    self.drawer_dragging = false;
                    let vx = dx / ((now - time0).max(0.016) as f32);
                    let open_side = if vx.abs() > 100.0 { vx > 0.0 } else { self.sidebar_t >= 0.5 };
                    let from = self.sidebar_t;
                    let to = if open_side { 1.0 } else { 0.0 };
                    self.sidebar = open_side;
                    self.sidebar_from = from;
                    self.sidebar_to = to;
                    self.sidebar_t0 = now;
                    let dist = (to - from).abs() * dw;
                    self.sidebar_dur = if vx.abs() > 100.0 {
                        (4.0 * dist / vx.abs()).clamp(0.12, 0.4)
                    } else {
                        0.4
                    };
                    self.sidebar_anim = true;
                }
            }
        }
        let t = self.sidebar_t.clamp(0.0, 1.0);
        if t <= 0.002 {
            return;
        }
        let x = -dw * (1.0 - t);
        let edge = x + dw;

        // ---- 遮罩：alpha = clamp(panel.right / panelW, 0, 1) * 0.7 * 255 ----
        let dim = (t * 0.7 * 255.0).round() as u8;
        if dim > 0 {
            ui.fill_rect(Rect::new(0.0, 0.0, w, h), Color::rgba(0, 0, 0, dim));
        }
        let mask_x = edge.max(0.0);
        if mask_x < w - 1.0 && self.sidebar && !self.drawer_dragging {
            // 点右侧露出的遮罩关闭（收起动画期间不登记，免得吃掉底栏按钮）
            if ui.hit(wid("drawer_mask", 0), Rect::new(mask_x, 0.0, w - mask_x, h)).clicked {
                self.drawer_close(0.0);
                // 不能 return：这一帧 sidebar_t 还是打开位置，提前返回会让抽屉先消失、
                // 下一帧动画再冒出来，收起瞬间闪一下。继续画完本帧，下一帧起平滑滑出。
            }
        }
        // ---- 右侧 5dp 投影：贴边 #55333333 → 向右透明 ----
        let sh = 5.0;
        if edge > -sh && edge < w {
            ui.hgrad(Rect::new(edge, 0.0, sh, h), Color::rgba(0x33, 0x33, 0x33, 0x55), Color::rgba(0x33, 0x33, 0x33, 0));
        }
        let pr = Rect::new(x, 0.0, dw, h);
        fill_drawer_bg(ui, pr, th, w, h);
        let _ = ui.blocker(wid("drawer_bg", 0), pr);

        // ---- 标题 / 作者 ----
        let (title, creator) = match self.reader.as_ref() {
            Some(r) => {
                let t = if r.book.title.trim().is_empty() { "未命名".to_string() } else { r.book.title.trim().to_string() };
                (t, r.book.creator.trim().to_string())
            }
            None => (String::new(), String::new()),
        };
        let pad = 17.0;
        let tl = ui.wrap_text(&title, (dw - pad * 2.0).max(40.0), 17.0, false);
        let mut y = 22.0;
        for line in tl.iter().take(2) {
            ui.text_left(line, x + pad, y + 11.0, 17.0, fg_c, false);
            y += 24.0;
        }
        let has_author = !creator.is_empty();
        if has_author {
            y += 4.0;
            let cs = ui.fit_text(&creator, (dw - pad * 2.0).max(40.0), 12.0, false);
            ui.text_left(&cs, x + pad, y + 8.0, 12.0, fg_c, false);
            y += 16.0 + 4.0;
        } else {
            y += 16.0;
        }
        let div_y = y;
        ui.fill_rect(Rect::new(x, div_y, dw, 1.0), hairline);

        // ---- ZYTabView：55dp，书签 / 划线/笔记 / 目录 ----
        let tabs_y = div_y + 1.0;
        let tabs_h = 55.0;
        let tw = dw / 3.0;
        let labels = ["书签", "划线/笔记", "目录"];
        let cur = (self.toc_tab as usize).min(2);
        for i in 0..3usize {
            let r = Rect::new(x + tw * i as f32, tabs_y, tw, tabs_h);
            let resp = ui.hit(wid("drawer_tab", i as i64), r);
            if resp.clicked && i != cur {
                self.drawer_select_tab(i as u8);
            }
        }
        // 选中指示条：宽度比选中文字略长（文字宽 + 12dp，居中于 tab），高 3dp（原 2dp +1px）；
        // 250ms 橡皮筋（左 acc(t,3) / 右 dec(t,3)）。
        let bar_ws = [
            (ui.text_w(labels[0], 15.0, false) + 12.0).clamp(16.0, tw - 8.0),
            (ui.text_w(labels[1], 15.0, false) + 12.0).clamp(16.0, tw - 8.0),
            (ui.text_w(labels[2], 15.0, false) + 12.0).clamp(16.0, tw - 8.0),
        ];
        let bar_span = |i: f32| -> (f32, f32) {
            let i = i.round().clamp(0.0, 2.0) as usize;
            let bw = bar_ws[i];
            let cx = x + tw * (i as f32 + 0.5);
            (cx - bw * 0.5, cx + bw * 0.5)
        };
        for (i, label) in labels.iter().enumerate() {
            let on = i == cur;
            let col = if on { DRAWER_SELECTED } else { fg_c };
            ui.text_center(label, x + tw * (i as f32 + 0.5), tabs_y + tabs_h * 0.5 - 1.0, 15.0, col, false);
        }
        let (ix0, ix1) = if self.tab_ind_t0 >= 0.0 {
            let p = ((self.time - self.tab_ind_t0) / 0.25).clamp(0.0, 1.0) as f32;
            let acc = p * p * p;
            let dec = 1.0 - (1.0 - p) * (1.0 - p) * (1.0 - p);
            let (ol, or) = bar_span(self.tab_ind_from);
            let (nl, nr) = bar_span(self.tab_ind_to);
            // 前缘用 decelerate 先走、后缘用 accelerate 慢跟：向右移动时右缘领跑，
            // 向左移动时左缘领跑，否则左移会让右缘越过左缘把宽度挤成负数导致指示条消失。
            let (kl, kr) = if self.tab_ind_to > self.tab_ind_from {
                (acc, dec)
            } else {
                (dec, acc)
            };
            (ol + (nl - ol) * kl, or + (nr - or) * kr)
        } else {
            bar_span(cur as f32)
        };
        let ind_h = 3.0;
        let ind_y = tabs_y + tabs_h - ind_h;
        ui.fill_rect(Rect::new(x, tabs_y + tabs_h - 1.0, dw, 1.0), hairline);
        let bx0 = ix0.clamp(x, x + dw);
        let bx1 = ix1.clamp(x, x + dw);
        if bx1 - bx0 > 1.0 {
            ui.fill_round_rect(
                Rect::new(bx0, ind_y, bx1 - bx0, ind_h),
                ind_h * 0.5,
                DRAWER_SELECTED,
            );
        }

        // ---- 内容区 ----
        let body_top = tabs_y + tabs_h;
        let export_h = if cur == 1 { 50.0 } else { 0.0 };
        let body = Rect::new(x, body_top, dw, (h - body_top - export_h).max(1.0));
        ui.push_clip(body);
        match cur {
            0 => self.draw_marks_list(ui, st, body, &DrawerLook { text: item_text, toc_text, meta: meta_c, hint: hint_c, press: press_c, accent, hairline, dark: th.dark }),
            1 => self.draw_notes_list(ui, st, body, &DrawerLook { text: item_text, toc_text, meta: meta_c, hint: hint_c, press: press_c, accent, hairline, dark: th.dark }),
            _ => self.draw_toc_list(ui, st, body, &DrawerLook { text: item_text, toc_text, meta: meta_c, hint: hint_c, press: press_c, accent, hairline, dark: th.dark }),
        }
        ui.pop_clip();
        self.drawer_scroll_to_current = false;

        // ---- 笔记 tab 底部导出条：50dp，顶线 0.5dp，蓝字 ----
        if cur == 1 {
            let er = Rect::new(x, h - export_h, dw, export_h);
            fill_drawer_bg(ui, er, th, w, h);
            ui.fill_rect(Rect::new(x, er.y, dw, 0.5), hairline);
            let resp = ui.hit(wid("notes_export", 0), er);
            if resp.down {
                ui.fill_rect(er, press_c);
            }
            let lbl = "导出全部笔记";
            let lw = ui.text_w(lbl, 14.0, false);
            let icx = er.cx() - lw * 0.5 - 14.0;
            // 导出条日间 / 夜间统一沿用目录当前项 / 选中页签的暖红 DRAWER_SELECTED。
            let ex_col = DRAWER_SELECTED;
            // 导出图标：方框 + 向下箭头
            ui.stroke_round_rect(Rect::new(icx - 6.0, er.cy() - 5.0, 12.0, 12.0), 2.0, 1.5, ex_col);
            ui.line(icx, er.cy() - 2.5, icx, er.cy() + 2.0, 1.5, ex_col);
            ui.line(icx - 3.0, er.cy() - 0.5, icx, er.cy() + 2.5, 1.5, ex_col);
            ui.line(icx + 3.0, er.cy() - 0.5, icx, er.cy() + 2.5, 1.5, ex_col);
            ui.text_left(lbl, icx + 10.0, er.cy(), 14.0, ex_col, false);
            if resp.clicked {
                self.export_notes(&title);
            }
        }
    }

    /// 导出当前书的全部划线 / 笔记为 txt，写到数据目录并提示路径。
    fn export_notes(&mut self, title: &str) {
        let key = self.cur_key.clone();
        let items: Vec<crate::settings::Highlight> = self.notes.list(&key).to_vec();
        if items.is_empty() {
            self.toast("暂无笔记可导出");
            return;
        }
        let mut out = format!("《{title}》笔记\n\n");
        for h in &items {
            let chn = match self.reader.as_ref() {
                Some(r) => chapter_name(r, h.chapter),
                None => format!("第 {} 章", h.chapter + 1),
            };
            let text = if !h.quote.trim().is_empty() {
                strip_ruby_markup(&h.quote).replace('\n', " ")
            } else {
                match self.reader.as_ref() {
                    Some(r) if h.chapter == r.chapter && h.end <= r.view.text.len() && h.end > h.start => {
                        strip_ruby_markup(&super::super::quote_markup(&r.view, h.start, h.end)).replace('\n', " ")
                    }
                    _ => String::new(),
                }
            };
            out.push_str(&format!("[{chn}] {}", h.date));
            out.push('\n');
            if !text.trim().is_empty() {
                out.push_str(&format!("原文：{}\n", text.trim()));
            }
            if !h.note.trim().is_empty() {
                out.push_str(&format!("笔记：{}\n", h.note.trim()));
            }
            out.push('\n');
        }
        let dir = crate::settings::data_dir().join("export");
        let _ = std::fs::create_dir_all(&dir);
        let safe: String = title.chars().map(|c| if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c }).collect();
        let path = dir.join(format!("{safe}_笔记.txt"));
        match std::fs::write(&path, out) {
            Ok(_) => self.toast(format!("已导出：{}", path.display())),
            Err(e) => self.toast(format!("导出失败：{e}")),
        }
    }

    /// 空态图标（参考阅读器的三个空态位图用矢量占位近似）：w×h 的描边图标 + 下方 14sp 文案。
    fn drawer_empty(ui: &mut Ui, body: Rect, w: f32, h: f32, text: &str, icon: u8, glyph: Color, txt: Color) {
        // 垂直居中：图标 (h) + 10 + 文字行高(20) + 10
        let total = h + 10.0 + 20.0 + 10.0;
        let y0 = body.y + (body.h - total).max(0.0) * 0.5;
        let cx = body.cx();
        let x0 = cx - w * 0.5;
        let lw = 2.0;
        match icon {
            0 => {
                // 书签 / 书页：竖版圆角框 + 右上折角 + 2 条横线
                ui.stroke_round_rect(Rect::new(x0 + w * 0.16, y0, w * 0.68, h), 4.0, lw, glyph);
                ui.line(x0 + w * 0.3, y0 + h * 0.34, x0 + w * 0.7, y0 + h * 0.34, lw, glyph);
                ui.line(x0 + w * 0.3, y0 + h * 0.52, x0 + w * 0.7, y0 + h * 0.52, lw, glyph);
                ui.line(x0 + w * 0.3, y0 + h * 0.70, x0 + w * 0.56, y0 + h * 0.70, lw, glyph);
            }
            1 => {
                // 笔记：便签纸 + 右下折角 + 两行字
                ui.stroke_round_rect(Rect::new(x0 + w * 0.08, y0, w * 0.84, h), 4.0, lw, glyph);
                ui.line(x0 + w * 0.24, y0 + h * 0.34, x0 + w * 0.76, y0 + h * 0.34, lw, glyph);
                ui.line(x0 + w * 0.24, y0 + h * 0.54, x0 + w * 0.76, y0 + h * 0.54, lw, glyph);
                ui.line(x0 + w * 0.24, y0 + h * 0.74, x0 + w * 0.56, y0 + h * 0.74, lw, glyph);
            }
            _ => {
                // 目录：三行列表（圆点 + 横线）
                for k in 0..3 {
                    let ly = y0 + h * (0.22 + 0.28 * k as f32);
                    ui.fill_circle(x0 + w * 0.18, ly, 2.4, glyph);
                    ui.line(x0 + w * 0.32, ly, x0 + w * 0.86, ly, lw, glyph);
                }
            }
        }
        ui.text_center(text, cx, y0 + h + 10.0 + 10.0, 14.0, txt, false);
    }

    /// 目录树：按 depth 缩进 20dp/级，行高 52.7dp，15sp；当前条目强调色；有子项标题追加 ▼/▶；
    /// 行间 4×1 点状虚线；按压整行 #17565656；当前条目打开时自动滚到可见。
    ///
    /// 当前条目按「目标页」判定（无锚点条目指向章首页，有锚点解析到锚点所在页），
    /// 同一章里多个目录条目分别指向不同页时只高亮当前阅读位置对应的那一条；
    /// 目标页相同的并列条目（例：同一章开头重复登记）由 `toc_active_key` 记住上次点击项。
    fn draw_toc_list(&mut self, ui: &mut Ui, _st: &Style, body: Rect, lk: &DrawerLook) {
        // 折叠集哈希：只在折叠 / 展开或换书时重建扁平表，避免每帧深拷贝整个目录树
        // 且逐条 chapter_by_href 扫描（大目录时这就是展开 / 折叠很卡的根因）。
        let sig_hash = {
            let mut h = 0u64;
            for k in &self.settings.toc_collapsed {
                for b in k.bytes() {
                    h = h.wrapping_mul(131).wrapping_add(b as u64);
                }
                h = h.wrapping_mul(131).wrapping_add(1);
            }
            h
        };
        let need_rebuild = self.toc_flat_sig.as_ref() != Some(&(self.cur_key.clone(), sig_hash));
        if need_rebuild {
            let mut flat = Vec::new();
            {
                let Some(r) = self.reader.as_ref() else { return };
                collect_toc(&r.book, &r.book.toc, 0, &self.settings.toc_collapsed, &mut flat);
            }
            self.toc_flat = flat;
            self.toc_flat_sig = Some((self.cur_key.clone(), sig_hash));
        }
        let row_h = 52.7;
        if self.toc_flat.is_empty() {
            Self::drawer_empty(ui, body, 57.0, 49.0, "智能断章完成，本书无章节信息", 2, lk.hairline.fade(1.0).mix(lk.text, 0.25), lk.hint);
            return;
        }
        let active_i = self.toc_active_index();
        let content_h = self.toc_flat.len() as f32 * row_h + 8.0;
        // 打开时把当前条目滚到可见（只做一次）
        if self.drawer_scroll_to_current {
            self.drawer_scroll_to_current = false;
            // 当前条目被折叠隐藏时（active_i=None）不拿同章其它条目顶替，避免滚动条/高亮下移。
            let target_i = active_i;
            if let Some(i) = target_i {
                let want = i as f32 * row_h - (body.h - row_h) * 0.5;
                self.toc_scroll = want.clamp(0.0, (content_h - body.h).max(0.0));
            }
        }
        { let mut __sc = self.toc_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.toc_scroll = __sc; }
        let y0 = body.y - self.toc_scroll;
        let mut jump: Option<(usize, String, String)> = None;
        let press_started = ui.input.press_started;
        let press_pos = ui.input.press_pos;
        let mut press_pick: Option<String> = None;
        let lp_done = self.toc_lp_done;
        if ui.input.released && self.toc_lp_done {
            self.toc_lp_done = false;
        }
        if press_started {
            self.toc_lp_done = false;
        }
        for (i, row) in self.toc_flat.iter().enumerate() {
            let y = y0 + i as f32 * row_h;
            if y + row_h < body.y || y > body.bottom() {
                continue;
            }
            let rr = Rect::new(body.x, y, body.w, row_h);
            let resp = clipped_row_hit(ui, wid("toc_row", i as i64), body, y, row_h);
            let on = active_i == Some(i);
            if resp.down {
                ui.fill_rect(rr, lk.press);
            }
            let indent = row.depth as f32 * 20.0;
            // 折叠后隐藏了当前章条目的情况不标选中色（由 toc_active_index 返回 None 处理）；
            // 选中章仍用目录强调色，未选中用目录条目色（日间纯黑）。
            let col = if on { DRAWER_SELECTED } else { lk.toc_text };
            let tx = rr.x + indent + 20.0;
            // 有子项的行右侧预留箭头位，箭头单独画、不拼进标题文本（避免影响换行位置）。
            let mark_reserve = if row.has_kids { 22.0 } else { 0.0 };
            let max_w = (rr.right() - 20.0 - tx - mark_reserve).max(30.0);
            let lines = ui.wrap_text(&row.title, max_w, 15.0, false);
            let mut last_w = 0.0f32;
            let mut last_cy = rr.cy();
            let mut first_cy = rr.cy();
            if lines.len() > 1 {
                // 最多两行，放不下就省略
                let s = ui.fit_text(&row.title, max_w * 2.0, 15.0, false);
                let l2: Vec<String> = ui.wrap_text(&s, max_w, 15.0, false);
                let show: Vec<String> = l2.into_iter().take(2).collect();
                let lh = 19.0;
                let sy = rr.cy() - (show.len() as f32 - 1.0) * lh * 0.5;
                first_cy = sy;
                for (k, l) in show.iter().enumerate() {
                    let ly = sy + k as f32 * lh;
                    ui.text_left(l, tx, ly, 15.0, col, false);
                    if k + 1 == show.len() {
                        last_w = ui.text_w(l, 15.0, false);
                        last_cy = ly;
                    }
                }
            } else {
                ui.text_left(&row.title, tx, rr.cy(), 15.0, col, false);
                last_w = ui.text_w(&row.title, 15.0, false);
            }
            // 一级目录条目前的中点标记：画在标题左侧的基础缩进留白里，不占用标题文本宽度，
            // 二级 / 三级仍保持每级 20px 的缩进差；颜色跟随该行文字色（随主题 / 选中态变化）。
            if row.depth == 0 {
                ui.fill_circle(rr.x + 11.0, first_cy, 2.6, col);
            }
            if row.has_kids {
                // 折叠箭头：向量实心大三角（展开向下 / 折叠向右，同一尺寸旋转对应，
                // 不用 Unicode 三角字符——◀▶ 等在系统字体里会出方框或框内小三角）。
                let cx = (tx + last_w + 11.0).min(rr.right() - 15.0);
                let ay = last_cy;
                if row.open {
                    ui.fill_poly(
                        &[
                            (cx - 5.5, ay - 4.5),
                            (cx + 5.5, ay - 4.5),
                            (cx, ay + 5.5),
                        ],
                        col,
                    );
                } else {
                    ui.fill_poly(
                        &[
                            (cx - 4.5, ay - 5.5),
                            (cx + 5.5, ay),
                            (cx - 4.5, ay + 5.5),
                        ],
                        col,
                    );
                }
            }
            // 底部点状虚线：用很淡的文字色（10% 不透明度）而不是灰白线，避免太显眼
            dotted_line(ui, rr.x + indent + 10.0, rr.right() - 10.0, rr.bottom() - 0.5, lk.hairline);
            // 长按标题或标记（整行）开始计时，由 ui_tick 判定 0.45s 后折叠 / 展开。
            if press_started && press_pick.is_none() && row.has_kids && rr.contains(press_pos) {
                press_pick = Some(row.key.clone());
            }
            // 点击一律跳转（不再用点击做折叠，避免与跳转冲突）；长按抬指那一下不算点击。
            if resp.clicked && !lp_done {
                if let Some(ch) = row.ch {
                    jump = Some((ch, row.anchor.clone(), row.uniq.clone()));
                }
            }
        }
        if press_started {
            if let Some(key) = press_pick {
                self.toc_press = Some(TocPress { key, t0: self.time });
            } else {
                self.toc_press = None;
            }
        }
        if let Some((ch, anchor, key)) = jump {
            let ready = self.reader.as_ref().is_some_and(|r| r.chapter_jump_ready(ch));
            if !ready && self.start_async_chapter_jump(ch, &anchor, None, key.clone()) {
                // 目标章没预载：后台线程解析 / 排版，本帧只收起抽屉；结果到达后
                // 由 poll_chapter_preloads 接管并翻页，抽屉收起动画不再被同步排版拖顿。
                self.drawer_close(0.0);
            } else {
                let before = self.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
                if let Some(r) = self.reader.as_mut() {
                    // 无锚点的整章目录条目直接回到章首：章节正文里可能塞着分页 page id 锚点
                    // 或弹注锚点，它们不是目录入口，不能当首个 id 跳过去。
                    let anchor = if anchor.is_empty() { None } else { Some(anchor) };
                    r.load_chapter_at(ch, anchor.as_deref());
                }
                self.toc_active_key = Some(key);
                self.drawer_close(0.0);
                // 列表滚动量等收起动画结束再归零（见 ui_tick）；这里立刻归零会让收起动画中
                // 面板内容先跳回顶部再滑出，看起来像闪一下。
                // 同章同页锚点跳转（目标就在当前页）：不触发画布重绘 / 重排，只收起抽屉。
                let after = self.reader.as_ref().map(|r| (r.chapter, r.page, r.scroll));
                let changed = match (before, after) {
                    (Some(a), Some(b)) => a.0 != b.0 || a.1 != b.1 || (a.2 - b.2).abs() > 0.01,
                    _ => true,
                };
                if changed {
                    self.after_page_change();
                }
            }
        }
        // 滚动条（最后画：细线轨道 + 半透明胶囊，0.5 秒后 0.2 秒渐隐，可拖动）
        if let Some(ns) = self.drawer_scrollbar(ui, body, content_h, self.toc_scroll, lk.dark) {
            self.toc_scroll = ns;
        }
    }

    /// 发起异步章节跳转：把未预载目标章交给后台预载线程解析 / 排版，返回是否成功入队。
    /// 不是当前章、也不是已预载邻章时调用；完成后由 `poll_chapter_preloads` 接管。
    pub(crate) fn start_async_chapter_jump(
        &mut self,
        ch: usize,
        anchor: &str,
        offset: Option<usize>,
        key: String,
    ) -> bool {
        let Some(r) = self.reader.as_ref() else { return false };
        let sig = r.layout_sig();
        let Some(job) = crate::reader::chprefetch::jump_job(r, ch, sig, anchor) else { return false };
        let Some(pf) = self.chapter_prefetch.as_mut() else { return false };
        let seq = pf.submit(job);
        if seq == 0 {
            return false;
        }
        self.pending_jump = Some(PendingJump {
            seq,
            chapter: ch,
            anchor: anchor.trim().to_string(),
            offset,
            sig,
            key,
        });
        // 旧邻章预载结果对即将切走的新章没有意义，清掉等待表避免误接管。
        self.pre_pending.clear();
        true
    }

    /// 打开书籍 / 重启恢复阅读位置后：如果当前（标蓝）目录条目的祖先被折叠隐藏，
    /// 自动展开到该条目所在路径。只移除这条路径上的折叠 key，其它折叠状态保持不动；
    /// 当前条目自身若带子项并处于折叠态也保持折叠（它本身已经可见）。
    pub(crate) fn expand_toc_to_current(&mut self) {
        let path = {
            let Some(r) = self.reader.as_ref() else { return };
            toc_find_ancestors(&r.book, r.chapter_title().trim(), r.chapter)
        };
        let Some(path) = path else { return };
        let mut changed = false;
        for k in path {
            if self.settings.toc_collapsed.remove(&k) {
                changed = true;
            }
        }
        if changed {
            self.toc_flat_sig = None;
            self.queue_settings_save();
        }
    }

    /// 当前阅读位置对应的目录条目在 `toc_flat` 中的下标。
    /// 优先与顶栏 / 页眉显示的章节标题对齐（同一章多个目录条目、以及目录缺条目而
    /// 沿用前一章标题的章节都以顶栏显示为准）；章节标题为空（目录给的空白标题条目）
    /// 时再退回按当前章 + 目标页匹配。并列条目优先上次点击项 `toc_active_key`。
    pub(crate) fn toc_active_index(&mut self) -> Option<usize> {
        let (cur_ch, head) = {
            let r = self.reader.as_ref()?;
            (r.chapter, r.chapter_title().trim().to_string())
        };
        if !head.is_empty() {
            let matched: Vec<usize> = self
                .toc_flat
                .iter()
                .enumerate()
                .filter(|(_, row)| row.title.trim() == head)
                .map(|(i, _)| i)
                .collect();
            if !matched.is_empty() {
                if let Some(&i) = matched.iter().find(|&&i| self.toc_flat[i].ch == Some(cur_ch)) {
                    return Some(i);
                }
                if let Some(k) = self.toc_active_key.as_ref() {
                    if let Some(&i) = matched
                        .iter()
                        .find(|&&i| self.toc_flat.get(i).is_some_and(|row| &row.uniq == k))
                    {
                        return Some(i);
                    }
                }
                return matched.first().copied();
            }
            // 标题在完整目录树里存在但当前被折叠隐藏：不拿同章其它条目顶替
            // （否则折叠父条目后高亮会标蓝下移到同章的别的条目，如 emoji）。
            if self
                .reader
                .as_ref()
                .is_some_and(|r| toc_has_title(&r.book.toc, &head))
            {
                return None;
            }
        }
        let mut cands: Vec<(usize, usize)> = Vec::new(); // (toc_flat 下标, 目标页)
        let cur_pg = {
            let Some(r) = self.reader.as_mut() else { return None };
            let cur_pg = r.current_page();
            for (i, row) in self.toc_flat.iter().enumerate() {
                if row.ch != Some(cur_ch) {
                    continue;
                }
                let off = if row.anchor.is_empty() {
                    0
                } else {
                    r.anchor_offset(&row.anchor).unwrap_or(0)
                };
                let pg = r.layout.page_of_y(r.layout.offset_y(off), r.h, r.pad_y());
                cands.push((i, pg));
            }
            cur_pg
        };
        if cands.is_empty() {
            return None;
        }
        let pick = |tied: &[usize]| -> Option<usize> {
            if let Some(k) = self.toc_active_key.as_ref() {
                if let Some(&i) = tied
                    .iter()
                    .find(|&&i| self.toc_flat.get(i).is_some_and(|row| &row.uniq == k))
                {
                    return Some(i);
                }
            }
            tied.first().copied()
        };
        let same: Vec<usize> = cands.iter().filter(|&&(_, pg)| pg == cur_pg).map(|&(i, _)| i).collect();
        if !same.is_empty() {
            return pick(&same);
        }
        let mut best_pg: Option<usize> = None;
        for &(_, pg) in &cands {
            if pg <= cur_pg {
                best_pg = Some(best_pg.map_or(pg, |b| b.max(pg)));
            }
        }
        if let Some(bp) = best_pg {
            let tied: Vec<usize> = cands.iter().filter(|&&(_, pg)| pg == bp).map(|&(i, _)| i).collect();
            return pick(&tied);
        }
        cands.first().map(|&(i, _)| i)
    }

    /// 书签列表（`pop_read_mark_item.xml`）：标题 13sp #585858 最多 2 行；左下章节名 / 右下日期 13sp #666666；
    /// 分隔线 1px #EEEEEE 左右缩进 15dp；空态「本书暂时没有书签信息」。
    fn draw_marks_list(&mut self, ui: &mut Ui, _st: &Style, body: Rect, lk: &DrawerLook) {
        let key = self.cur_key.clone();
        if self.reader.is_none() {
            return;
        }
        let mut items: Vec<(usize, usize, String, String)> = self
            .marks
            .list(&key)
            .iter()
            .map(|m| (m.chapter, m.offset, m.date.clone(), m.label.clone()))
            .collect();
        items.sort_by_key(|m| (m.0, m.1));
        if items.is_empty() {
            Self::drawer_empty(ui, body, 39.5, 49.0, "本书暂时没有书签信息", 0, lk.hairline.mix(lk.text, 0.25), lk.hint);
            return;
        }
        if ui.input.press_started {
            self.drawer_lp_done = false;
        }
        let lp_done = self.drawer_lp_done;
        // 每行预排版：标题（章节标题，最多 2 行；纯黑）+ 底部左侧「第 N 页 · xx.x%」+ 右下时间
        let pad = 20.0;
        let mut rows: Vec<(usize, usize, Vec<String>, String, String, f32)> = Vec::new();
        let mut total = 0.0f32;
        for (ch, off, date, label) in &items {
            let title = self
                .reader
                .as_ref()
                .map(|r| chapter_name(r, *ch))
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| label.clone());
            let mut tl = ui.wrap_text(&title, body.w - pad * 2.0 - 22.0, 13.0, false);
            if tl.len() > 2 {
                tl.truncate(2);
            }
            let loc = if let Some(v) = self.marks_loc.get(&(*ch, *off)).copied() {
                Some(v)
            } else if let Some(r) = self.reader.as_mut() {
                let (g, tot, pct) = r.loc_page_pct(*ch, *off);
                match (g, tot, pct) {
                    (Some(g), Some(tot), Some(pct)) => {
                        let v = (g, tot, pct);
                        self.marks_loc.insert((*ch, *off), v);
                        Some(v)
                    }
                    _ => None,
                }
            } else {
                None
            };
            let bottom = match loc {
                Some((g, _, pct)) => format!("第 {g} 页 · {pct:.1}%"),
                None => self
                    .reader
                    .as_ref()
                    .map(|r| chapter_name(r, *ch))
                    .unwrap_or_default(),
            };
            let hgt = 13.0 + tl.len() as f32 * 18.0 + 2.0 + 18.0 + 13.0;
            rows.push((*ch, *off, tl, bottom, date.clone(), hgt));
            total += hgt;
        }
        let content_h = total + 8.0;
        { let mut __sc = self.toc_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.toc_scroll = __sc; }
        let y0 = body.y - self.toc_scroll;
        let mut jump: Option<(usize, usize)> = None;
        let mut y = y0;
        for (i, (ch, off, tl, bottom, date, hgt)) in rows.iter().enumerate() {
            if y + *hgt < body.y {
                y += *hgt;
                continue;
            }
            if y > body.bottom() {
                break;
            }
            let rr = Rect::new(body.x, y, body.w, *hgt);
            let resp = clipped_row_hit(ui, wid("mk_row", i as i64), body, y, *hgt);
            if resp.down {
                ui.fill_rect(rr, lk.press);
            }
            // 长按 0.45s 弹出「删除」菜单（不再画易误触的 × 按钮）。
            if resp.down && !lp_done && !ui.input.active_moved && (ui.input.time - ui.input.press_time_ui) >= 0.45 {
                self.drawer_lp_done = true;
                self.drawer_del_menu = Some(crate::app::DrawerDelMenu::Mark {
                    key: key.clone(),
                    ch: *ch,
                    off: *off,
                    x: rr.right() - 112.0,
                    y: rr.bottom() - 4.0,
                    t0: self.time,
                });
                self.redraw();
            }
            let mut ty = y + 13.0 + 9.0;
            for l in tl {
                ui.text_left(l, rr.x + pad, ty, 13.0, lk.text, false);
                ty += 18.0;
            }
            let chs = ui.fit_text(bottom, rr.w - pad * 2.0 - 166.0, 13.0, false);
            ui.text_left(&chs, rr.x + pad, y + *hgt - 13.0 - 9.0, 13.0, lk.meta, false);
            if !date.is_empty() {
                ui.text_right(date, rr.right() - pad, y + *hgt - 13.0 - 9.0, 13.0, lk.hint, false);
            }
            if resp.clicked && !lp_done {
                jump = Some((*ch, *off));
            }
            // 1px #EEEEEE 分隔线，左右缩进 15dp
            ui.fill_rect(Rect::new(rr.x + 15.0, rr.bottom() - 0.5, (rr.w - 30.0).max(1.0), 1.0), lk.hairline);
            y += *hgt;
        }
        if ui.input.released {
            self.drawer_lp_done = false;
        }
        if let Some((ch, off)) = jump {
            let ready = self.reader.as_ref().is_some_and(|r| r.chapter_jump_ready(ch));
            if !ready && self.start_async_chapter_jump(ch, "", Some(off), String::new()) {
                self.drawer_close(0.0);
            } else {
                if let Some(r) = &mut self.reader {
                    r.jump_to(ch, off);
                }
                self.drawer_close(0.0);
                self.after_page_change();
            }
        }
        if let Some(ns) = self.drawer_scrollbar(ui, body, content_h, self.toc_scroll, lk.dark) {
            self.toc_scroll = ns;
        }
    }

    /// 笔记列表：章节名 / 时间 / 标签用较深副色；原文与笔记正文纯黑（日间），原文支持 ruby 显示；
    /// 删除改为长按弹出菜单，不再画垃圾桶按钮。
    fn draw_notes_list(&mut self, ui: &mut Ui, _st: &Style, body: Rect, lk: &DrawerLook) {
        let key = self.cur_key.clone();
        let Some(r) = self.reader.as_ref() else { return };
        let mut items: Vec<crate::settings::Highlight> = self.notes.list(&key).to_vec();
        items.sort_by_key(|h| (h.chapter, h.start));
        if items.is_empty() {
            Self::drawer_empty(ui, body, 53.0, 51.5, "暂无笔记，阅读时长按文字添加", 1, lk.hairline.mix(lk.text, 0.25), lk.hint);
            return;
        }
        if ui.input.press_started {
            self.drawer_lp_done = false;
        }
        let lp_done = self.drawer_lp_done;
        let pad = 20.0;
        let line_h = 19.0;
        let pfx_orig = "原文：";
        let pfx_note = "笔记：";
        let pfx_orig_w = ui.text_w(pfx_orig, 14.0, false);
        let pfx_note_w = ui.text_w(pfx_note, 14.0, false);
        struct NRow {
            h: crate::settings::Highlight,
            chn: String,
            orig_segs: Vec<RtSeg>,
            orig_lines: Vec<Vec<usize>>,
            orig_ruby: bool,
            orig_lh: f32,
            note: Vec<String>,
            hgt: f32,
        }
        let mut rows: Vec<NRow> = Vec::new();
        let mut total = 0.0f32;
        let text_w = body.w - pad * 2.0 - 30.0;
        let mut pending_quotes: Vec<(usize, usize, usize, String)> = Vec::new();
        for h in &items {
            let chn = chapter_name(r, h.chapter);
            // 原文优先用笔记本地保存的摘录（章节未预载也能显示）；
            // 旧记录没有 quote 时按需从书源取出并回填保存。
            let raw_markup = if !h.quote.trim().is_empty() {
                h.quote.trim().replace('\n', " ")
            } else {
                let m = r.snippet_markup(h.chapter, h.start, h.end);
                if !m.trim().is_empty() {
                    pending_quotes.push((h.chapter, h.start, h.end, m.clone()));
                }
                m
            };
            let (orig_segs, orig_ruby) = parse_quote_markup(&raw_markup);
            let orig_lh = if orig_ruby { 21.0 } else { line_h };
            let mut orig_lines = wrap_rt_lines(ui, &orig_segs, (text_w - pfx_orig_w).max(20.0), text_w, 14.0, 3);
            if orig_lines.is_empty() {
                orig_lines.push(Vec::new());
            }
            let mut note: Vec<String> = Vec::new();
            if !h.note.trim().is_empty() {
                let body_note = h.note.trim().replace('\n', " ");
                note = ui.wrap_text(&body_note, (text_w - pfx_note_w).max(20.0), 14.0, false);
                if note.len() > 3 {
                    note.truncate(3);
                }
            }
            let ruby_extra = if orig_ruby { 4.0 } else { 0.0 };
            let hgt = 12.0 + 18.0 + 4.0 + ruby_extra + orig_lines.len() as f32 * orig_lh + 4.0 + note.len() as f32 * line_h + 10.0;
            rows.push(NRow {
                h: h.clone(),
                chn,
                orig_segs,
                orig_lines,
                orig_ruby,
                orig_lh,
                note,
                hgt,
            });
            total += hgt;
        }
        if !pending_quotes.is_empty() {
            self.notes.backfill_quotes(&key, &pending_quotes);
        }
        let content_h = total + 8.0;
        { let mut __sc = self.toc_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.toc_scroll = __sc; }
        let y0 = body.y - self.toc_scroll;
        let mut jump: Option<(usize, usize)> = None;
        let mut y = y0;
        for (i, row) in rows.iter().enumerate() {
            if y + row.hgt < body.y {
                y += row.hgt;
                continue;
            }
            if y > body.bottom() {
                break;
            }
            let rr = Rect::new(body.x, y, body.w, row.hgt);
            let resp = clipped_row_hit(ui, wid("nt_row", i as i64), body, y, row.hgt);
            if resp.down {
                ui.fill_rect(rr, lk.press);
            }
            // 长按 0.45s 弹出「删除」菜单
            if resp.down && !lp_done && !ui.input.active_moved && (ui.input.time - ui.input.press_time_ui) >= 0.45 {
                self.drawer_lp_done = true;
                self.drawer_del_menu = Some(crate::app::DrawerDelMenu::Note {
                    key: key.clone(),
                    ch: row.h.chapter,
                    start: row.h.start,
                    end: row.h.end,
                    x: rr.right() - 112.0,
                    y: rr.bottom() - 4.0,
                    t0: self.time,
                });
                self.redraw();
            }
            // 第一行：圆点 + 章节名 + 右侧时间
            let dot = hl_color(row.h.color);
            ui.fill_circle(rr.x + pad + 3.0, y + 12.0 + 9.0, 3.0, dot);
            let chs = ui.fit_text(&row.chn, text_w - 90.0, 13.0, false);
            ui.text_left(&chs, rr.x + pad + 12.0, y + 12.0 + 9.0, 13.0, lk.meta, false);
            if !row.h.date.is_empty() {
                ui.text_right(&row.h.date, rr.right() - pad, y + 12.0 + 9.0, 13.0, lk.hint, false);
            }
            // 第二段：原文（前缀浅色，正文纯黑，ruby 注音显示在底字上方）
            let ruby_extra = if row.orig_ruby { 4.0 } else { 0.0 };
            let ty0 = y + 12.0 + 18.0 + 4.0 + 9.0 + ruby_extra;
            ui.text_left(pfx_orig, rr.x + pad, ty0, 14.0, lk.meta, false);
            draw_rt_lines(
                ui,
                &row.orig_segs,
                &row.orig_lines,
                rr.x + pad,
                rr.x + pad + pfx_orig_w,
                ty0,
                row.orig_lh,
                14.0,
                lk.text,
                lk.hint,
            );
            let mut ty = ty0 + row.orig_lines.len() as f32 * row.orig_lh;
            // 第三段：笔记（前缀浅色，正文纯黑）
            if !row.note.is_empty() {
                ty += 4.0;
                ui.text_left(pfx_note, rr.x + pad, ty, 14.0, lk.meta, false);
                for (k, l) in row.note.iter().enumerate() {
                    let lx = if k == 0 { rr.x + pad + pfx_note_w } else { rr.x + pad };
                    ui.text_left(l, lx, ty, 14.0, lk.text, false);
                    ty += line_h;
                }
            }
            if resp.clicked && !lp_done {
                jump = Some((row.h.chapter, row.h.start));
            }
            ui.fill_rect(Rect::new(rr.x + 15.0, rr.bottom() - 0.5, (rr.w - 30.0).max(1.0), 1.0), lk.hairline);
            y += row.hgt;
        }
        if ui.input.released {
            self.drawer_lp_done = false;
        }
        if let Some((ch, off)) = jump {
            let ready = self.reader.as_ref().is_some_and(|r| r.chapter_jump_ready(ch));
            if !ready && self.start_async_chapter_jump(ch, "", Some(off), String::new()) {
                self.drawer_close(0.0);
            } else {
                if let Some(r) = &mut self.reader {
                    r.jump_to(ch, off);
                }
                self.drawer_close(0.0);
                self.after_page_change();
            }
        }
        if let Some(ns) = self.drawer_scrollbar(ui, body, content_h, self.toc_scroll, lk.dark) {
            self.toc_scroll = ns;
        }
    }

    // ========================================================================
    // 整屏搜索（只搜本章）
    // ========================================================================

    pub(crate) fn draw_search(&mut self, ui: &mut Ui, st: &Style) {
        let w = ui.w;
        let h = ui.h;
        ui.fill(st.panel);
        // 顶栏：返回 + 输入框 + 搜索键
        let bar_h = 56.0;
        if ui.icon_button(wid("srch_back", 0), Rect::new(0.0, 0.0, 48.0, bar_h), Icon::Back, st.text, 22.0) {
            self.show_search = false;
            self.search_focus = false;
            self.redraw();
            return;
        }
        let mut inp_r = Rect::new(48.0, 9.0, (w - 48.0 - 66.0).max(60.0), 38.0);
        let before = self.search_edit.buf.clone();
        let (clicked, long_pressed) = ui.text_input_ex(wid("srch_input", 0), inp_r, &mut self.search_edit, "搜索本章内容", self.search_focus, st, 15.0);
        if clicked {
            self.search_focus = true;
        }
        if long_pressed {
            self.search_edit.select_all();
            let (px, py) = (inp_r.x, bar_h + 4.0);
            let sel = self.search_edit.selected_text();
            self.open_text_sel(sel, px, py);
        }
        // 清除按钮（输入框内右侧）
        if !self.search_edit.buf.is_empty() {
            let cr = Rect::new(inp_r.right() - 34.0, inp_r.y + 4.0, 30.0, 30.0);
            if ui.icon_button(wid("srch_clear", 0), cr, Icon::Close, st.dim, 12.0) {
                self.search_edit.set("");
                self.search_dirty = true;
                self.search_due = 0.0;
            }
            inp_r.w -= 30.0;
        }
        let enter = self.search_focus && ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Enter));
        if self.search_focus {
            // 输入法焦点跟着输入框走
            self.ime_want = Some(Pos { x: inp_r.x + 12.0, y: bar_h });
            let changed = self.search_edit.handle(&ui.input.keys, &ui.input.text, false);
            let sel = self.search_edit.selected_text();
            self.sync_text_sel(sel);
            if changed || self.search_edit.buf != before {
                self.search_q = self.search_edit.buf.clone();
                self.search_dirty = true;
                // 输入法打字期间每个字只更新文本框；停顿 160ms 后再扫本章，避免连打汉字时逐字卡顿。
                self.search_due = self.time + 0.16;
            }
            if ui.input.keys.iter().any(|k| matches!(k, crate::ui::Key::Escape)) {
                self.search_focus = false;
            }
        }
        let go_r = Rect::new(w - 64.0, 0.0, 64.0, bar_h);
        let go = ui.text_button(wid("srch_go", 0), go_r, "搜索", ACCENT, st.press, 15.0, true) || enter;
        if go {
            self.search_q = self.search_edit.buf.clone();
            self.search_dirty = true;
            self.search_due = 0.0;
        }
        ui.fill_rect(Rect::new(0.0, bar_h, w, 0.5), st.line);

        // 计算命中（防抖到期后才执行；只扫本章文本，不跳页、不重渲染底层页面，打字才不卡）
        if self.search_dirty && self.time >= self.search_due {
            self.search_dirty = false;
            self.search_hits.clear();
            self.search_idx = 0;
            let q = self.search_q.trim().to_string();
            if !q.is_empty() {
                if let Some(r) = self.reader.as_ref() {
                    self.search_hits = r.find(&q);
                }
            }
            self.search_scroll = 0.0;
        }

        let q = self.search_q.trim().to_string();
        let info_y = bar_h + 4.0;
        let body = Rect::new(0.0, info_y + 28.0, w, (h - info_y - 28.0).max(1.0));
        if q.is_empty() {
            ui.text_left("输入关键词搜索本章，结果会列出每处出现的位置。", 16.0, info_y + 14.0, 12.5, st.dim, false);
            return;
        }
        if self.search_dirty {
            ui.text_left("搜索中…", 16.0, info_y + 14.0, 12.5, st.dim, false);
            return;
        }
        let n = self.search_hits.len();
        if n == 0 {
            ui.text_left(&format!("本章没有找到「{}」", ui.fit_text(&q, w - 120.0, 12.5, false)), 16.0, info_y + 14.0, 12.5, st.dim, false);
            return;
        }
        ui.text_left(&format!("共 {n} 处 · 已选第 {} 处", self.search_idx + 1), 16.0, info_y + 14.0, 12.5, st.dim, false);
        // 结果列表
        let row_h = 68.0;
        let content_h = n as f32 * row_h + 16.0;
        ui.push_clip(body);
        { let mut __sc = self.search_scroll; self.list_scroll(ui, body, content_h, &mut __sc); self.search_scroll = __sc; }
        let y0 = body.y - self.search_scroll;
        let mut jump: Option<usize> = None;
        let text_title = self.reader.as_ref().map(|r| chapter_name(r, r.chapter)).unwrap_or_default();
        for (i, (a, b)) in self.search_hits.iter().enumerate() {
            let y = y0 + i as f32 * row_h;
            if y + row_h < body.y || y > body.bottom() {
                continue;
            }
            let rr = Rect::new(0.0, y, w, row_h);
            let resp = ui.hit(wid("srch_row", i as i64), rr);
            if i == self.search_idx || resp.down {
                ui.fill_rect(rr, if resp.down { st.press } else { Color::rgba(0x65, 0xA7, 0xFF, 26) });
            }
            let (snippet, pgl) = match self.reader.as_ref() {
                Some(r) => {
                    let len = r.view.text.len();
                    let (a2, b2) = (*a.min(&len), *b.min(&len));
                    let s = a2.saturating_sub(14);
                    let e2 = (b2 + 22).min(len);
                    let before_s: String = r.view.text[s..a2].iter().collect();
                    let hit_s: String = if b2 > a2 { r.view.text[a2..b2].iter().collect() } else { String::new() };
                    let after_s: String = r.view.text[b2..e2].iter().collect();
                    let sn = format!(
                        "{}{}{}{}{}",
                        if s > 0 { "…" } else { "" },
                        before_s.replace('\n', " "),
                        hit_s.replace('\n', " "),
                        after_s.replace('\n', " "),
                        if e2 < len { "…" } else { "" }
                    );
                    let (pg, tot) = r.page_no_at(a2);
                    (sn, pg_label(pg.saturating_sub(1), tot))
                }
                None => (String::new(), String::new()),
            };
            let shown = ui.fit_text(&snippet, rr.w - 32.0, 14.5, false);
            ui.text_left(&shown, rr.x + 16.0, rr.y + 24.0, 14.5, st.text, false);
            let sub = format!("{text_title} · {pgl}");
            let sub = ui.fit_text(&sub, rr.w - 32.0, 12.0, false);
            ui.text_left(&sub, rr.x + 16.0, rr.y + 48.0, 12.0, st.dim, false);
            ui.fill_rect(Rect::new(16.0, rr.bottom() - 0.5, w - 16.0, 0.5), st.line);
            if resp.clicked {
                jump = Some(i);
            }
        }
        // 滚动条：深色判定按面板文字亮度（自定义深色主题也能取到正确配色）
        let dark = (st.text.r() as u32 + st.text.g() as u32 + st.text.b() as u32) < 384;
        if let Some(ns) = self.drawer_scrollbar(ui, body, content_h, self.search_scroll, dark) {
            self.search_scroll = ns;
        }
        ui.pop_clip();
        if let Some(i) = jump {
            self.search_jump(i);
            self.show_search = false;
            self.search_focus = false;
            self.redraw();
        }
    }

    fn search_jump(&mut self, i: usize) {
        if let Some(&(a, b)) = self.search_hits.get(i) {
            if let Some(r) = self.reader.as_mut() {
                r.sel = Some((a, b));
                r.reveal(a);
            }
            self.search_idx = i;
            self.canvas_key = None;
            self.canvas_missing = None;
            self.toast(format!("第 {} / {} 处", i + 1, self.search_hits.len()));
        }
    }

    // ========================================================================
    // 划线笔记浮窗（跟随选区上方/下方，点窗外自动保存提交）
    // ========================================================================

    pub(crate) fn draw_note_edit(&mut self, ui: &mut Ui, _th: &Theme, st: &Style) {
        let w = ui.w;
        let h = ui.h;
        let Some(mut ne) = self.note_edit.take() else {
            self.note_rect = None;
            return;
        };
        // 浮窗尺寸（与旧 egui 版的 276×214 同一套比例，内容稍放大方便触屏）
        const POP_W: f32 = 286.0;
        const POP_H: f32 = 220.0;
        let exists = ne.active
            && self
                .notes
                .list(&self.cur_key)
                .iter()
                .any(|x| x.chapter == ne.ch && x.start < ne.b && ne.a < x.end);
        // 浮窗位置：以「这次划线的整段选区矩形」为锚点（新划线与编辑已有划线都统一），
        // 水平居中对齐选区，优先贴在选区下方，放不下翻到上方；用户拖动过则沿用拖动后的位置。
        let z = self.settings.ui_scale.clamp(0.5, 3.0);
        let anchor = {
            let span = self.preview_span(ne.ch, &ne).unwrap_or((ne.a, ne.b));
            self.reader.as_ref().and_then(|r| {
                if span.1 <= span.0 {
                    return None;
                }
                let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
                for (x, y, w_, h_) in r.layout.rects_for_range(span.0, span.1) {
                    let ux = x / z;
                    let uy = (y - r.scroll) / z;
                    x0 = x0.min(ux);
                    y0 = y0.min(uy);
                    x1 = x1.max(ux + w_ / z);
                    y1 = y1.max(uy + h_ / z);
                }
                if x1 > x0 && y1 > y0 {
                    Some((x0, y0, x1, y1))
                } else {
                    None
                }
            })
        };
        let (ax0, ay0, ax1, ay1) = anchor.unwrap_or((w * 0.5 - 40.0, h * 0.5 - 8.0, w * 0.5 + 40.0, h * 0.5 + 8.0));
        let mut px = ((ax0 + ax1) * 0.5 - POP_W * 0.5).clamp(8.0, (w - POP_W - 8.0).max(8.0));
        let below = ay1 + 12.0;
        let above = ay0 - 12.0 - POP_H;
        let mut py = if below + POP_H <= h - 8.0 {
            below
        } else if above >= 8.0 {
            above
        } else {
            (h - POP_H - 8.0).max(8.0)
        };
        py = py.clamp(8.0, (h - POP_H - 8.0).max(8.0));
        if let Some((nx, ny)) = self.note_win {
            px = nx.clamp(4.0, (w - POP_W - 4.0).max(4.0));
            py = ny.clamp(4.0, (h - POP_H - 4.0).max(4.0));
        }
        let win = Rect::new(px, py, POP_W, POP_H);
        ui.fill_round_rect(win, 10.0, st.panel);
        ui.stroke_round_rect(win, 10.0, 1.0, st.line);
        let _ = ui.blocker(wid("note_pop", 0), win);
        self.note_rect = Some(win);

        let mut close = false;
        let mut copy = false;
        let mut del = false;
        let mut clear = false;

        // 标题栏可拖动：按住标题区域移动浮窗（× 按钮之外）
        let dr = ui.hit(wid("ne_drag", 0), Rect::new(win.x + 4.0, win.y + 3.0, POP_W - 48.0, 32.0));
        if dr.dragging {
            let nx = (win.x + dr.drag_dx).clamp(4.0, (w - POP_W - 4.0).max(4.0));
            let ny = (win.y + dr.drag_dy).clamp(4.0, (h - POP_H - 4.0).max(4.0));
            self.note_win = Some((nx, ny));
            self.redraw();
        }
        // 三横线拖动手柄 + 标题 + ×（取消，不保存）
        for k in 0..3 {
            ui.fill_rect(Rect::new(win.x + 11.0, win.y + 15.0 + k as f32 * 4.0, 9.0, 1.5), st.dim);
        }
        ui.text_left("划线笔记", win.x + 26.0, win.y + 20.0, 12.5, st.text, true);
        if ui.icon_button(wid("ne_close", 0), Rect::new(win.right() - 38.0, win.y + 4.0, 32.0, 32.0), Icon::Close, st.dim, 13.0) {
            close = true;
        }

        // 多行附注输入框（desired_rows 4；留空表示只划线）
        let tr = Rect::new(win.x + 12.0, win.y + 36.0, POP_W - 24.0, 78.0);
        let tresp = ui.hit(wid("ne_text", 0), tr);
        ui.fill_round_rect(tr, 7.0, st.card);
        if self.note_focus {
            ui.stroke_round_rect(tr, 7.0, 1.5, ACCENT);
        }
        if tresp.clicked {
            self.note_focus = true;
            self.note_cursor_t = ui.input.time;
            self.redraw();
        }
        if self.note_focus {
            self.ime_want = Some(Pos { x: tr.x + 12.0, y: win.bottom() });
            let before = ne.text.buf.clone();
            let changed = ne.text.handle(&ui.input.keys, &ui.input.text, true);
            if changed {
                self.note_cursor_t = ui.input.time;
                let trim_changed = before.trim().is_empty() != ne.text.buf.trim().is_empty();
                if ne.active && trim_changed {
                    self.invalidate_canvas();
                }
                self.redraw();
            }
        }
        let max_w = tr.w - 20.0;
        let max_lines = ((tr.h - 12.0) / 20.0).floor().max(1.0) as usize;
        let lines = if ne.text.buf.is_empty() {
            Vec::new()
        } else {
            ui.wrap_text(&ne.text.buf, max_w, 14.0, false)
        };
        // 光标所在行/列（按前缀折行估算，和正文绘制用同一套换行规则）
        let (cur_li, cur_col) = {
            let c = ne.text.cursor.min(ne.text.buf.len());
            let prefix = &ne.text.buf[..c];
            let pl = ui.wrap_text(prefix, max_w, 14.0, false);
            if prefix.is_empty() {
                (0usize, String::new())
            } else if prefix.ends_with('\n') {
                (pl.len(), String::new())
            } else {
                let mut li = pl.len().saturating_sub(1);
                let mut col = pl.last().cloned().unwrap_or_default();
                if let Some(ch) = ne.text.buf[c..].chars().next() {
                    if ch != '\n' && !col.is_empty() {
                        let cw = ui.text_w(&col, 14.0, false)
                            + ui.text_w(&ch.to_string(), 14.0, false);
                        if cw > max_w + 0.01 {
                            li += 1;
                            col.clear();
                        }
                    }
                }
                (li, col)
            }
        };
        let total_lines = lines.len().max(cur_li + 1);
        let start = if cur_li >= max_lines {
            cur_li + 1 - max_lines
        } else {
            total_lines.saturating_sub(max_lines)
        };
        let blink = self.note_focus
            && ((ui.input.time - self.note_cursor_t).rem_euclid(1.0) < 0.55);
        self.note_cursor_shown = blink;
        ui.push_clip(tr.inset(6.0));
        if ne.text.buf.is_empty() {
            ui.text_left("输入附注，可留空", tr.x + 10.0, tr.y + 20.0, 14.0, st.faint, false);
        } else {
            let mut ly = tr.y + 16.0;
            for line in lines.iter().skip(start) {
                ui.text_left(line, tr.x + 10.0, ly, 14.0, st.text, false);
                ly += 20.0;
            }
        }
        if blink && cur_li >= start {
            let cxp = tr.x + 10.0 + ui.text_w(&cur_col, 14.0, false);
            let cy = tr.y + 16.0 + (cur_li - start) as f32 * 20.0;
            ui.fill_rect(Rect::new(cxp, cy - 8.0, 1.5, 16.0), st.text);
        }
        ui.pop_clip();

        // 颜色行：4 个预设圆点（选中外圈强调色；未激活时也可先选色）
        let cy_col = win.y + 130.0;
        ui.text_left("颜色", win.x + 12.0, cy_col, 12.0, st.dim, false);
        for (i, c) in HL_PRESETS.iter().enumerate() {
            let cx = win.right() - 16.0 - (HL_PRESETS.len() - 1 - i) as f32 * 26.0;
            let cr = Rect::new(cx - 13.0, cy_col - 13.0, 26.0, 26.0);
            let resp = ui.hit(wid("ne_col", i as i64), cr);
            let col = hl_color(*c);
            ui.fill_circle(cx, cy_col, 6.5, col);
            if resp.hover {
                ui.stroke_circle(cx, cy_col, 8.0, 1.0, col);
            }
            if ne.color == *c {
                ui.stroke_circle(cx, cy_col, 9.0, 1.6, ACCENT);
            }
            if resp.clicked {
                ne.color = *c;
                if ne.active {
                    self.invalidate_canvas();
                }
                // 浮窗在页面之后才画：不主动请求重绘的话，新颜色要等下一次鼠标移动才上屏，
                // 体感就是点色块「卡住」。
                self.redraw();
            }
        }

        // 样式行：直线 / 波浪 / 点线（style 0/1/2），直角分段；未激活时不高亮任何一格，
        // 点任意一格才真正激活这条划线（并即时画预览线）。
        let cy_st = win.y + 162.0;
        ui.text_left("样式", win.x + 12.0, cy_st, 12.0, st.dim, false);
        let seg = Rect::new(win.right() - 12.0 - 150.0, cy_st - 13.0, 150.0, 26.0);
        let sel = if ne.active { Some((ne.style as usize).min(2)) } else { None };
        if let Some(i) = ui.segmented_square(
            wid("ne_style", 0),
            seg,
            &["直线", "波浪", "点线"],
            sel,
            st,
        ) {
            ne.active = true;
            ne.style = i as u8;
            self.invalidate_canvas();
            self.redraw();
        }

        // 按钮行：复制 / 删除划线（有交集时）/ 清空笔记（有内容时）
        // 直角、非粗体，并压缩高度和宽度减少占位。
        let by = win.y + 184.0;
        let bh = 26.0;
        let mut bx = win.x + 12.0;
        let copy_r = Rect::new(bx, by, 52.0, bh);
        if ui.button_ex(wid("ne_copy", 0), copy_r, "复制", st.card, st.text, 12.5, 0.0, false) {
            copy = true;
        }
        bx += 58.0;
        if exists {
            let dr = Rect::new(bx, by, 72.0, bh);
            if ui.button_ex(wid("ne_del", 0), dr, "删除划线", st.card, st.text, 12.5, 0.0, false) {
                del = true;
            }
            bx += 78.0;
        }
        if !ne.text.buf.trim().is_empty() && bx + 72.0 <= win.right() - 8.0 {
            let cr = Rect::new(bx, by, 72.0, bh);
            if ui.button_ex(wid("ne_clear", 0), cr, "清空笔记", st.card, st.text, 12.5, 0.0, false) {
                clear = true;
            }
        }

        if clear {
            ne.text.set("");
            self.invalidate_canvas();
            self.redraw();
        }

        let key = self.cur_key.clone();
        if copy {
            let txt = match self.reader.as_ref() {
                Some(r) => crate::reader::selection::selection_text(&r.view, (ne.a, ne.b)),
                None => String::new(),
            };
            self.clip_set(&txt);
            self.note_edit = None;
            self.note_pos = None;
            self.note_win = None;
            self.note_focus = false;
            self.note_cursor_t = ui.input.time;
            self.canvas_key = None;
            self.canvas_missing = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            self.toast("已复制");
            self.redraw();
            return;
        }
        if del {
            // 删除划线：选区覆盖到的整段一起删；没压住任何划线时退回浮窗打开时那条
            let hits: Vec<(usize, usize)> = self
                .notes
                .list(&key)
                .iter()
                .filter(|x| x.chapter == ne.ch && x.start < ne.b && ne.a < x.end)
                .map(|x| (x.start, x.end))
                .collect();
            if hits.is_empty() {
                if let Some((sa, sb)) = ne.seed {
                    self.notes.remove(&key, ne.ch, sa, sb);
                }
            } else {
                for (sa, sb) in hits {
                    self.notes.remove(&key, ne.ch, sa, sb);
                }
            }
            self.note_edit = None;
            self.note_pos = None;
            self.note_win = None;
            self.note_focus = false;
            self.note_cursor_t = ui.input.time;
            self.canvas_key = None;
            self.canvas_missing = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            self.toast("已删除划线");
            self.invalidate_canvas();
            self.redraw();
            return;
        }
        if close {
            // 点 × 是「取消」：不写任何东西，回到浮窗打开时的状态
            self.note_edit = None;
            self.note_pos = None;
            self.note_win = None;
            self.note_focus = false;
            self.note_cursor_t = ui.input.time;
            self.canvas_key = None;
            self.canvas_missing = None;
            if let Some(r) = &mut self.reader {
                r.sel = None;
                r.anchor = None;
                r.press = None;
            }
            self.redraw();
            return;
        }
        // 点浮窗以外的地方即自动保存（没有「保存」按钮）；
        // 但正在拖选区手柄 / 拖选文字（浮窗开着微调范围）不算点外面，先把浮窗留住。
        let sel_drag = self
            .press
            .as_ref()
            .is_some_and(|p| matches!(p.layer, 2 | 3) || p.long_fired);
        if ui.input.press_started && !win.contains(ui.input.press_pos) && !sel_drag {
            self.note_edit = Some(ne);
            self.commit_note();
            self.note_closed = true;
            self.redraw();
            return;
        }
        self.note_edit = Some(ne);
    }
}
