//! 显示文本变换（1:1 移植 `reader_view.py` 的 build_reader_view 管线）。
//!
//! 文本以「字符」为单位索引（`Vec<char>`），`src_map` 的值是源码中的**字符偏移**，
//! 与 Python 版一致（Python 字符串下标同样是字符）。

pub mod css;
pub mod ruby;
pub mod rules;
pub mod styles;
pub mod tags;

use std::collections::{HashMap, HashSet};

pub const RB_START: char = '\u{2}';
pub const RB_END: char = '\u{3}';
pub const RT_START: char = '\u{4}';
pub const RT_END: char = '\u{5}';
pub const H_END: char = '\u{14}';
pub const IMG_MARK: char = '\u{15}';
pub const PARA_MARK: char = '\u{16}';
pub const BR_MARK: char = '\u{17}';
/// 块级标签（div/table/html/head/body…）闭合产生的断行：与真实 `<br>` 区分，
/// 章首（尚无正文）时忽略，不产生前导空行。
pub const BR_BLOCK_MARK: char = '\u{11}';
pub const HR_MARK: char = '\u{18}';
pub const SOFT_BREAK: char = '\u{19}';

pub const SO_BOLD_OPEN: char = '\u{1a}';
pub const SO_BOLD_CLOSE: char = '\u{1b}';
pub const SO_ITALIC_OPEN: char = '\u{1c}';
pub const SO_ITALIC_CLOSE: char = '\u{1d}';
pub const SO_UNDER_OPEN: char = '\u{1e}';
pub const SO_UNDER_CLOSE: char = '\u{1f}';
pub const SO_STRIKE_OPEN: char = '\u{7}';
pub const SO_STRIKE_CLOSE: char = '\u{8}';
pub const SO_EMPH_OPEN: char = '\u{6}';
pub const SO_EMPH_CLOSE: char = '\u{1}';

pub const IMG_PH: char = '\u{FFFC}';
pub const RULE_PH: char = '\u{FFFD}';

/// 管线内部标记（构建视图末尾统一剥离，不会进入排版文本）：
/// 弹注锚点（`a[epub:type=noteref]` / zy-footnote 图标）与折叠标签摘要。
pub const NOTEREF_START: char = '\u{E000}';
pub const NOTEREF_END: char = '\u{E001}';
/// 普通超链接（`<a href>`）内容起止标记：渲染端按 参考阅读器样式上蓝字 + 下划线。
pub const LINK_START: char = '\u{E002}';
pub const LINK_END: char = '\u{E003}';
/// 标记序号编码起始码位（私有区，剥离前不参与排版）。
pub const MARK_IDX_BASE: u32 = 0xE100;

pub fn mark_idx_char(i: usize) -> char {
    char::from_u32(MARK_IDX_BASE + i as u32).unwrap_or('\u{E0FF}')
}

pub fn mark_idx_of(ch: char) -> Option<usize> {
    let v = ch as u32;
    if v >= MARK_IDX_BASE && v < MARK_IDX_BASE + 0x1000 {
        Some((v - MARK_IDX_BASE) as usize)
    } else {
        None
    }
}

pub const H_CHARS: [char; 6] = [
    '\u{0e}', '\u{0f}', '\u{10}', '\u{11}', '\u{12}', '\u{13}',
];

#[derive(Clone, Debug)]
pub struct RubyUnit {
    pub start: usize,
    pub base: String,
    /// base 里 gaiji 图片的 src（按出现顺序，与 base 中的 IMG_MARK 一一对应）。
    pub base_srcs: Vec<String>,
    pub rt: String,
    pub src: u32,
    pub src_end: u32,
}

#[derive(Clone, Debug, Default)]
pub struct ReaderView {
    pub text: Vec<char>,
    pub src_map: Vec<u32>,
    pub rubies: Vec<RubyUnit>,
    pub headings: Vec<(usize, usize, u8)>,
    pub images: Vec<(usize, String)>,
    pub rules: Vec<usize>,
    pub img_inline: HashSet<usize>,
    /// 每张图的 CSS 尺寸约束（key 为显示偏移，缺省时按默认适配规则）。
    pub img_sizes: HashMap<usize, css::ImgSize>,
    pub styles: Vec<(usize, usize, String)>,
    pub deco: Vec<(usize, usize, String)>,
    pub emph: Vec<(usize, usize)>,
    /// 弹注锚点：(起, 止, 注释正文)。
    pub noterefs: Vec<(usize, usize, String)>,
    /// 超链接内容区间（蓝字 + 下划线）。
    pub links: Vec<(usize, usize, String)>,
}

impl ReaderView {
    pub fn text_string(&self) -> String {
        self.text.iter().collect()
    }
}

const WIDE_RANGES: &[(u32, u32)] = &[
    (0x1100, 0x115F),
    (0x2E80, 0x303E),
    (0x3041, 0x33FF),
    (0x3400, 0x4DBF),
    (0x4E00, 0x9FFF),
    (0xA000, 0xA4CF),
    (0xAC00, 0xD7A3),
    (0xF900, 0xFAFF),
    (0xFE30, 0xFE4F),
    (0xFF00, 0xFF60),
    (0xFFE0, 0xFFE6),
    (0x20000, 0x3FFFD),
];

/// 全角（CJK/假名/全角标点）判定：这类字符同一样式下 advance 恒为 1em。
pub fn is_wide(ch: char) -> bool {
    let o = ch as u32;
    WIDE_RANGES.iter().any(|&(lo, hi)| lo <= o && o <= hi)
}

/// 零宽字符（控制符/换行/变体选择符/双向控制等）：advance 恒为 0，不进入字形光栅。
pub fn is_zero_w(ch: char) -> bool {
    let o = ch as u32;
    o < 0x09
        || (0x0A..0x20).contains(&o)
        || o == 0x7F
        || o == 0xAD
        || (0x200B..0x2010).contains(&o)
        || (0x2028..0x202F).contains(&o)
        || (0x2060..0x2065).contains(&o)
        || (0xFE00..0xFE10).contains(&o)
        || o == 0xFEFF
}

pub fn so_chars() -> &'static [char] {
    &[
        SO_BOLD_OPEN,
        SO_BOLD_CLOSE,
        SO_ITALIC_OPEN,
        SO_ITALIC_CLOSE,
        SO_UNDER_OPEN,
        SO_UNDER_CLOSE,
        SO_STRIKE_OPEN,
        SO_STRIKE_CLOSE,
        SO_EMPH_OPEN,
        SO_EMPH_CLOSE,
    ]
}

pub fn is_so_char(ch: char) -> bool {
    so_chars().contains(&ch)
}

pub fn is_line_blank_char(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\r' | '\n' | '\u{3000}' | '\u{a0}' | IMG_PH | RULE_PH | HR_MARK)
        || is_so_char(ch)
}

/// 傍点半径：随正文行高微调（12pt 正文行高 16px → 半径约 2.2px）。
///
/// 系数乘法走 f64（参考实现为 Python 双精度），f32 直接乘会因 0.14 的表示误差
/// 让 17.25 * 0.14 落到 2.41499996 而不是 2.415，两位小数显示差 0.01。
pub fn emph_dot_radius(linespace: f32) -> f32 {
    (linespace as f64 * 0.14).max(1.6) as f32
}

/// 生成阅读视图：显示文本 + 源码偏移映射 + 注音/标题/图片/样式区间。
pub fn build_reader_view(source: &str) -> ReaderView {
    // 无外链样式表时，只用章节自带的 `<style>` 块。
    let sheet = css::StyleSheet::parse(&css::inline_css(source));
    build_reader_view_with(source, &sheet)
}

/// 同 `build_reader_view`，但使用调用方准备好的样式表（章节 `<style>` + 外链 CSS）。
pub fn build_reader_view_with(source: &str, sheet: &css::StyleSheet) -> ReaderView {
    build_reader_view_with_indent(source, sheet, 1)
}

/// 同上，并指定首行缩进的全角字符个数（0 表示不缩进）。
pub fn build_reader_view_with_indent(
    source: &str,
    sheet: &css::StyleSheet,
    indent: usize,
) -> ReaderView {
    let src: Vec<char> = source.chars().collect();
    if src.is_empty() {
        return ReaderView::default();
    }

    // 弹注正文（aside）先抽出并从源码里抹掉（等长替换，偏移不变），
    // 这样注释内容不会混进正文流，点锚点时再按 id 取正文。
    let (src, footnotes) = blank_footnotes(&src);
    let mut note_srcs: Vec<String> = Vec::new();
    let mut link_srcs: Vec<String> = Vec::new();
    let mut img_sizes: Vec<css::ImgSize> = Vec::new();

    let body_open = find_body_open(&src);
    let mut raw: Vec<char> = Vec::new();
    let mut raw_map: Vec<u32> = Vec::new();
    let mut ctx = tags::TransformCtx {
        notes: &mut note_srcs,
        links: &mut link_srcs,
        css: sheet,
        elems: Vec::new(),
        img_sizes: &mut img_sizes,
    };

    match body_open {
        None => tags::transform(&src, 0, &mut ctx, &mut raw, &mut raw_map),
        Some((open_end, _)) => {
            tags::transform(&src[..open_end], 0, &mut ctx, &mut raw, &mut raw_map);
            let close = find_body_close(&src, open_end);
            let body_end = close.unwrap_or(src.len());
            tags::transform(&src[open_end..body_end], open_end as u32, &mut ctx, &mut raw, &mut raw_map);
            if close.is_some() {
                tags::transform(&src[body_end..], body_end as u32, &mut ctx, &mut raw, &mut raw_map);
            }
        }
    }

    let (raw, raw_map) = tags::normalize_breaks(&raw, &raw_map);
    let (text, map) = tags::indent_lines(&raw, &raw_map, indent);
    let (text, map, rubies) = ruby::extract_rubies(&text, &map, &src);
    let (text, map, rubies, headings) = styles::extract_headings(&text, &map, &rubies);
    let (text, map, rubies, headings, font_ranges, deco, emph) =
        styles::extract_inline_styles(&text, &map, &rubies, &headings);
    let (text, map, rubies, headings, font_ranges, deco, emph) =
        ruby::kenten_to_emph(&text, &map, &rubies, &headings, &font_ranges, &deco, &emph);

    let mut font_ranges_all = font_ranges;
    for &(a, b, lv) in &headings {
        font_ranges_all.push((a, b, format!("h{}", lv)));
    }
    let merged = styles::merge_font_ranges(&font_ranges_all);

    let (text, map, rubies, headings, images, img_inline, img_sizes) =
        rules::extract_images(&text, &map, &src, &rubies, &headings, &img_sizes);
    let (text, map, rules) = rules::extract_rules(&text, &map);

    let mut view = ReaderView {
        text,
        src_map: map,
        rubies,
        headings,
        images,
        rules,
        img_inline,
        img_sizes,
        styles: merged,
        deco,
        emph,
        noterefs: Vec::new(),
        links: Vec::new(),
    };
    // 剥离内部标记并把标记区间换成真正的显示偏移。
    strip_markers(&mut view, &note_srcs, &footnotes, &link_srcs);
    view
}

/// 抽取 aside 弹注正文（id -> 纯文本），并把源码里的 aside 整段抹成空白
/// （等长替换，`src_map` 的源码偏移保持有效）。
fn blank_footnotes(src: &[char]) -> (Vec<char>, HashMap<String, String>) {
    let mut out = src.to_vec();
    let mut map: HashMap<String, String> = HashMap::new();
    let n = src.len();
    let mut i = 0usize;
    while i < n {
        if src[i] != '<' {
            i += 1;
            continue;
        }
        let gt = match src[i..].iter().position(|&c| c == '>') {
            Some(p) => i + p,
            None => break,
        };
        let info = match tags::tag_info(&src[i..=gt]) {
            Some(v) => v,
            None => {
                i = gt + 1;
                continue;
            }
        };
        if info.closing || info.selfclose || info.name != "aside" {
            i = gt + 1;
            continue;
        }
        let token = &src[i..=gt];
        let kind = tags::find_attr(token, "epub:type").unwrap_or_default().to_lowercase();
        let cls = tags::find_attr(token, "class").unwrap_or_default().to_lowercase();
        if !kind.contains("footnote") && !cls.contains("footnote") {
            i = gt + 1;
            continue;
        }
        // 找配对的 </aside>
        let mut depth = 1usize;
        let mut j = gt + 1;
        let mut close_at: Option<usize> = None;
        while j < n {
            if src[j] == '<' {
                if let Some(p) = src[j..].iter().position(|&c| c == '>') {
                    let g2 = j + p;
                    if let Some(ti) = tags::tag_info(&src[j..=g2]) {
                        if ti.name == "aside" {
                            if ti.closing {
                                depth -= 1;
                                if depth == 0 {
                                    close_at = Some(g2);
                                    break;
                                }
                            } else if !ti.selfclose {
                                depth += 1;
                            }
                        }
                    }
                    j = g2 + 1;
                    continue;
                }
                break;
            }
            j += 1;
        }
        let close = match close_at {
            Some(c) => c,
            None => {
                i = gt + 1;
                continue;
            }
        };
        let id = tags::find_attr(token, "id").unwrap_or_default();
        let id = id.trim().to_string();
        let text = plain_text(&src[gt + 1..close]);
        if !id.is_empty() && !text.is_empty() {
            map.insert(id, text);
        }
        for k in i..=close {
            if out[k] != '\n' {
                out[k] = ' ';
            }
        }
        i = close + 1;
    }
    (out, map)
}

/// 去标签、解实体后的纯文本（弹注正文）。
fn plain_text(seg: &[char]) -> String {
    let mut out: Vec<char> = Vec::new();
    let mut map: Vec<u32> = Vec::new();
    let mut i = 0usize;
    while i < seg.len() {
        if seg[i] == '<' {
            match seg[i..].iter().position(|&c| c == '>') {
                Some(p) => {
                    i = i + p + 1;
                    continue;
                }
                None => break,
            }
        }
        let end = seg[i..]
            .iter()
            .position(|&c| c == '<')
            .map(|p| i + p)
            .unwrap_or(seg.len());
        tags::append_text(&mut out, &mut map, &seg[i..end], 0);
        i = end;
    }
    out.iter()
        .map(|&c| if c == '\n' || c == '\t' || c == '\r' { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// 剥离管线内部标记，生成弹注锚点与折叠标签摘要的显示区间，并同步修正所有偏移。
fn strip_markers(
    view: &mut ReaderView,
    note_srcs: &[String],
    footnotes: &HashMap<String, String>,
    link_srcs: &[String],
) {
    let n = view.text.len();
    let mut deleted: Vec<usize> = Vec::new();
    let mut noterefs: Vec<(usize, usize, String)> = Vec::new();

    let mut i = 0usize;
    while i < n {
        if view.text[i] != NOTEREF_START {
            i += 1;
            continue;
        }
        let idx = view.text.get(i + 1).copied().and_then(mark_idx_of);
        let mut j = i + 1;
        let mut end_at: Option<usize> = None;
        while j < n {
            if view.text[j] == NOTEREF_END {
                end_at = Some(j);
                break;
            }
            j += 1;
        }
        deleted.push(i);
        if idx.is_some() {
            deleted.push(i + 1);
        }
        if let (Some(e), Some(k)) = (end_at, idx) {
            deleted.push(e);
            let content = note_srcs.get(k).cloned().unwrap_or_default();
            let (id, fb) = match content.split_once('\u{1F}') {
                Some((a, b)) => (a.to_string(), b.to_string()),
                None => (content, String::new()),
            };
            let text = match footnotes.get(&id) {
                Some(t) => t.clone(),
                None if !fb.is_empty() => fb,
                None => String::new(),
            };
            if !text.is_empty() {
                noterefs.push((i, e, text));
            }
            i = e + 1;
        } else {
            i += 1;
        }
    }
    let mut links: Vec<(usize, usize, String)> = Vec::new();
    {
        let mut i = 0usize;
        while i < n {
            if view.text[i] != LINK_START {
                i += 1;
                continue;
            }
            let start = i;
            let mut j = i + 1;
            // 紧跟 LINK_START 的私用区字符是链接 href 序号：记下后一并删掉
            let mut kidx: Option<usize> = None;
            if j < n {
                if let Some(k) = mark_idx_of(view.text[j]) {
                    kidx = Some(k);
                    deleted.push(j);
                    j += 1;
                }
            }
            let content_start = j;
            let mut end_at: Option<usize> = None;
            while j < n {
                if view.text[j] == LINK_START {
                    // 嵌套 / 未闭合：放弃外层，按内层重新起算
                    deleted.push(start);
                    i = j;
                    break;
                }
                if view.text[j] == LINK_END {
                    end_at = Some(j);
                    break;
                }
                j += 1;
            }
            if i == start && end_at.is_none() && j < n && view.text[j] == LINK_START {
                // 已按内层重新起算
                continue;
            }
            match end_at {
                Some(e) => {
                    deleted.push(start);
                    deleted.push(e);
                    if e > content_start {
                        let href = kidx.and_then(|k| link_srcs.get(k).cloned()).unwrap_or_default();
                        links.push((start, e, href));
                    }
                    i = e + 1;
                }
                None => {
                    if i == start {
                        deleted.push(start);
                        i += 1;
                    }
                }
            }
        }
    }
    if deleted.is_empty() {
        return;
    }
    // 兜底：嵌套标记（如 summary 里的弹注锚点）残留的起止标记与序号一并删除。
    for i in 0..n {
        if matches!(view.text[i], NOTEREF_START | NOTEREF_END | LINK_START | LINK_END) {
            deleted.push(i);
            if i + 1 < n && mark_idx_of(view.text[i + 1]).is_some() {
                deleted.push(i + 1);
            }
        }
    }
    // 标记若独占一行，剥离后这一行只剩缩进空白，会多出一行排版；整行一并删掉，
    // 并合并两侧的段落间隔。只认明确的标记字符，避免误删私用区文字（外字）。
    let mut line_start = 0usize;
    let mut i = 0usize;
    while i <= n {
        let at_end = i == n;
        if at_end || view.text[i] == '\n' {
            let line = &view.text[line_start..i];
            let mut only_marks = !line.is_empty();
            let mut has_mark = false;
            let mut k = 0usize;
            while k < line.len() {
                let c = line[k];
                if matches!(
                    c,
                    NOTEREF_START
                        | NOTEREF_END
                        | LINK_START
                        | LINK_END
                ) {
                    has_mark = true;
                    k += 1;
                    if k < line.len() && mark_idx_of(line[k]).is_some() {
                        k += 1;
                    }
                    continue;
                }
                if matches!(c, ' ' | '\t' | '\u{3000}') {
                    k += 1;
                    continue;
                }
                only_marks = false;
                break;
            }
            if has_mark && only_marks {
                for d in line_start..i {
                    deleted.push(d);
                }
                if at_end {
                    // 末尾残留行：连前面的段落间隔一起去掉，等价于排版末尾裁掉空行。
                    let mut j = line_start;
                    while j > 0 && view.text[j - 1] == '\n' {
                        j -= 1;
                        deleted.push(j);
                    }
                } else {
                    deleted.push(i);
                    // 行后紧跟的段落间隔合并成一个，避免多出空行。
                    if i + 1 < n && view.text[i + 1] == '\n' {
                        deleted.push(i + 1);
                    }
                }
            }
            line_start = i + 1;
        }
        i += 1;
    }
    deleted.sort_unstable();
    deleted.dedup();
    let shift = |v: usize| v.saturating_sub(bisect_left_usize(&deleted, v));
    let mut text: Vec<char> = Vec::with_capacity(n);
    let mut map: Vec<u32> = Vec::with_capacity(n);
    let mut k = 0usize;
    for i in 0..n {
        if k < deleted.len() && deleted[k] == i {
            k += 1;
            continue;
        }
        text.push(view.text[i]);
        map.push(*view.src_map.get(i).unwrap_or(&0));
    }
    view.text = text;
    view.src_map = map;

    for u in &mut view.rubies {
        u.start = shift(u.start);
    }
    for h in &mut view.headings {
        h.0 = shift(h.0);
        h.1 = shift(h.1);
    }
    for r in &mut view.styles {
        r.0 = shift(r.0);
        r.1 = shift(r.1);
    }
    for r in &mut view.deco {
        r.0 = shift(r.0);
        r.1 = shift(r.1);
    }
    for r in &mut view.emph {
        r.0 = shift(r.0);
        r.1 = shift(r.1);
    }
    for im in &mut view.images {
        im.0 = shift(im.0);
    }
    for r in &mut view.rules {
        *r = shift(*r);
    }
    let inline = std::mem::take(&mut view.img_inline);
    view.img_inline = inline.into_iter().map(shift).collect();
    let sizes = std::mem::take(&mut view.img_sizes);
    view.img_sizes = sizes.into_iter().map(|(k, v)| (shift(k), v)).collect();
    view.noterefs = noterefs
        .into_iter()
        .map(|(a, b, t)| (shift(a), shift(b), t))
        .collect();
    view.links = links
        .into_iter()
        .map(|(a, b, h)| (shift(a), shift(b), h))
        .collect();
}

fn find_body_open(src: &[char]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i < src.len() {
        if src[i] == '<' {
            let rest = lower_prefix(src, i, 5);
            if rest == "<body" {
                let mut j = i + 5;
                while j < src.len() && src[j] != '>' {
                    j += 1;
                }
                if j < src.len() {
                    return Some((i, j + 1));
                }
                return None;
            }
            if let Some(gt) = src[i..].iter().position(|&c| c == '>') {
                i = i + gt + 1;
                continue;
            }
            return None;
        }
        i += 1;
    }
    None
}

fn find_body_close(src: &[char], from: usize) -> Option<usize> {
    let mut i = from;
    while i < src.len() {
        if src[i] == '<' {
            if lower_prefix(src, i, 7) == "</body" {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

pub fn lower_prefix(src: &[char], at: usize, len: usize) -> String {
    src[at..(at + len).min(src.len())]
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect()
}

pub fn bisect_left(arr: &[u32], v: u32) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if arr[mid] < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

pub fn bisect_left_usize(arr: &[usize], v: usize) -> usize {
    let mut lo = 0usize;
    let mut hi = arr.len();
    while lo < hi {
        let mid = (lo + hi) / 2;
        if arr[mid] < v {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    lo
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 普通超链接：href 跟着 links 区间走（点击跳转用），标记字符全部剥离、原文与链接文字都在。
    #[test]
    fn link_markers_keep_href() {
        let html = r#"<html><body><p>前文<a href="Section0004.xhtml#sigil_toc_id_1">链接文字</a>后文</p></body></html>"#;
        let v = build_reader_view(html);
        assert_eq!(v.links.len(), 1, "links={:?}", v.links);
        let (a, b, href) = &v.links[0];
        assert_eq!(href, "Section0004.xhtml#sigil_toc_id_1");
        let shown: String = v.text[*a..*b].iter().collect();
        assert!(shown.contains("链接文字"), "shown={shown:?}");
        let all: String = v.text.iter().collect();
        assert!(all.contains("前文") && all.contains("后文"), "all={all:?}");
        assert!(
            !v.text.iter().any(|c| *c == LINK_START || *c == LINK_END || mark_idx_of(*c).is_some()),
            "标记字符未剥净"
        );
    }

    /// 多个链接各自带自己的 href，序号不会串位。
    #[test]
    fn multiple_links_keep_order() {
        let html = r##"<html><body><p><a href="#a1">一</a>中间<a href="ch2.xhtml">二</a></p></body></html>"##;
        let v = build_reader_view(html);
        let hrefs: Vec<&str> = v.links.iter().map(|(_, _, h)| h.as_str()).collect();
        assert_eq!(hrefs, vec!["#a1", "ch2.xhtml"], "links={:?}", v.links);
    }

    /// rt 里的 `•` 与 `·` 不并入统一傍点大小：保留为普通注音按各自字形绘制；
    /// 标准圏点 `・` 仍按傍点转换。
    #[test]
    fn ruby_dot_markers_keep_distinct_sizes() {
        let html = r#"<html><body><p><ruby>こ<rt>•</rt>の<rt>·</rt>身<rt>・</rt></ruby></p></body></html>"#;
        let v = build_reader_view(html);
        let rts: Vec<&str> = v.rubies.iter().map(|u| u.rt.as_str()).collect();
        assert_eq!(rts, vec!["•", "·"], "rubies={:?}", v.rubies);
        assert_eq!(v.emph.len(), 1, "emph={:?}", v.emph);
    }

    /// ruby 内 `<a id="..."></a>` 停点锚：注音不混入管线标记，也不污染链接表；
    /// 正文里正常链接与弹注锚点不受影响。
    #[test]
    fn ruby_ignores_bare_anchor_tags() {
        let html = r##"<html><body>
<p>組曲『<ruby>沈黙の魔女<rt><a id="GBS.0228.01"></a>サイレント・ウイツチ</rt></ruby>』が完成するわ</p>
<p>調理器具は一応一通り<ruby>揃<rt><a id="GBS.0258.01"></a>そろ</rt></ruby>っているが、<ruby>殆<rt>ほとん</rt></ruby>ど使った形跡がない。</p>
<p>本文<a href="ch2.xhtml">リンク</a>と<a epub:type="noteref" href="#n1">注</a></p>
<aside epub:type="footnote" id="n1"><p>注释内容。</p></aside>
</body></html>"##;
        let v = build_reader_view(html);
        let rts: Vec<&str> = v.rubies.iter().map(|u| u.rt.as_str()).collect();
        assert_eq!(rts, vec!["サイレント・ウイツチ", "そろ", "ほとん"], "rubies={:?}", v.rubies);
        assert!(
            v.rubies.iter().all(|u| !u.rt.chars().any(|c| {
                matches!(c, NOTEREF_START | NOTEREF_END | LINK_START | LINK_END)
                    || mark_idx_of(c).is_some()
            })),
            "注音里残留管线标记"
        );
        assert_eq!(v.links.len(), 1, "links={:?}", v.links);
        assert_eq!(v.links[0].2, "ch2.xhtml");
        assert_eq!(v.noterefs.len(), 1, "noterefs={:?}", v.noterefs);
    }

    /// 多组 `<br>` 换行语义：br 数 = 换行数（HTML），章首空段留白不被吞，
    /// head/body 等块级闭合标记不产生前导空行。
    #[test]
    fn br_multiline_semantics() {
        let cases: Vec<(String, usize)> = vec![
            // 段内 3 个 br = 3 次换行（2 个空行）；各种写法（/ 空格 属性 大写 无斜杠）等价
            (r#"<html><body><p>a<br/><br/><br/>b</p></body></html>"#.into(), 3),
            (r#"<html><body><p>a<br />
<br />
<br />
b</p></body></html>"#.into(), 3),
            (r#"<html><body><p>a<br class="x"/><br class="x"/><br class="x"/>b</p></body></html>"#.into(), 3),
            (r#"<html><body><p>a<BR/><BR/><BR/>b</p></body></html>"#.into(), 3),
            (r#"<html><body><p>a<br><br><br>b</p></body></html>"#.into(), 3),
            // head 里的块级闭合不产生前导换行
            (r#"<html><head><title>标题</title><style>p{}</style></head><body><p>x</p></body></html>"#.into(), 0),
            // 章首连续空段落：留白保留（此前被前导修剪全部吞掉）
            (r#"<html><body><p><br/></p><p><br/></p><p><br/></p><p>x</p></body></html>"#.into(), 3),
            // 段落间空段：a、2 空行、b
            (r#"<html><body><p>a</p><p><br/></p><p><br/></p><p>b</p></body></html>"#.into(), 3),
            // br 挂在段尾 + 段界：a、2 空行、b
            (r#"<html><body><p>a<br/><br/></p><p>b</p></body></html>"#.into(), 3),
            // 普通段界：1 个空行
            (r#"<html><body><p>a</p><p>b</p></body></html>"#.into(), 2),
            // 单 br：1 次换行（软换行经 indent_lines 归一为 '\n'）
            (r#"<html><body><p>a<br/>b</p></body></html>"#.into(), 1),
        ];
        for (html, want) in cases {
            let v = build_reader_view(&html);
            let s: String = v.text.iter().collect();
            assert_eq!(s.matches('\n').count(), want, "text={s:?}");
        }
    }
}