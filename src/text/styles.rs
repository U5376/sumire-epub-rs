//! `_extract_headings` / `_extract_inline_styles` / `_merge_font_ranges`：标题与行内样式区间。

use super::*;

fn is_h_char(ch: char) -> bool {
    H_CHARS.contains(&ch)
}

/// 去掉 h1-h6 标记字符，返回标题区间；同步平移注音显示索引。
pub fn extract_headings(
    text: &[char],
    mapping: &[u32],
    rubies: &[RubyUnit],
) -> (Vec<char>, Vec<u32>, Vec<RubyUnit>, Vec<(usize, usize, u8)>) {
    let n = text.len();
    let mut out: Vec<char> = Vec::with_capacity(n);
    let mut out_map: Vec<u32> = Vec::with_capacity(n);
    let mut headings: Vec<(usize, usize, u8)> = Vec::new();
    let mut deleted: Vec<usize> = Vec::new();
    let mut level: u8 = 0;
    let mut start: Option<usize> = None;
    let mut outlen = 0usize;
    let mut pos = 0usize;

    while pos < n {
        let ch = text[pos];
        if ch == H_END || is_h_char(ch) {
            deleted.push(pos);
            if ch == H_END {
                if let Some(st) = start {
                    if st < outlen {
                        headings.push((st, outlen, level));
                    }
                }
                start = None;
                level = 0;
            } else {
                level = H_CHARS.iter().position(|&c| c == ch).unwrap() as u8 + 1;
                start = Some(outlen);
            }
            pos += 1;
            continue;
        }
        let mut end = pos;
        while end < n && text[end] != H_END && !is_h_char(text[end]) {
            end += 1;
        }
        out.extend_from_slice(&text[pos..end]);
        out_map.extend_from_slice(&mapping[pos..end]);
        outlen += end - pos;
        pos = end;
    }

    let new_rubies: Vec<RubyUnit> = rubies
        .iter()
        .map(|u| {
            let mut u2 = u.clone();
            u2.start = u.start.saturating_sub(bisect_left_usize(&deleted, u.start));
            u2
        })
        .collect();
    (out, out_map, new_rubies, headings)
}

fn so_style_of_open(ch: char) -> Option<&'static str> {
    match ch {
        SO_BOLD_OPEN => Some("bold"),
        SO_ITALIC_OPEN => Some("italic"),
        SO_UNDER_OPEN => Some("underline"),
        SO_STRIKE_OPEN => Some("strike"),
        SO_EMPH_OPEN => Some("emph"),
        _ => None,
    }
}

fn so_style_of_close(ch: char) -> Option<&'static str> {
    match ch {
        SO_BOLD_CLOSE => Some("bold"),
        SO_ITALIC_CLOSE => Some("italic"),
        SO_UNDER_CLOSE => Some("underline"),
        SO_STRIKE_CLOSE => Some("strike"),
        SO_EMPH_CLOSE => Some("emph"),
        _ => None,
    }
}

/// 剥离行内样式标记，返回字体样式 / 装饰 / 傍点区间（均为显示偏移）。
#[allow(clippy::type_complexity)]
pub fn extract_inline_styles(
    text: &[char],
    mapping: &[u32],
    rubies: &[RubyUnit],
    headings: &[(usize, usize, u8)],
) -> (
    Vec<char>,
    Vec<u32>,
    Vec<RubyUnit>,
    Vec<(usize, usize, u8)>,
    Vec<(usize, usize, String)>,
    Vec<(usize, usize, String)>,
    Vec<(usize, usize)>,
) {
    if !text.iter().any(|&c| is_so_char(c)) {
        return (
            text.to_vec(),
            mapping.to_vec(),
            rubies.to_vec(),
            headings.to_vec(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
        );
    }

    let n = text.len();
    let mut out: Vec<char> = Vec::with_capacity(n);
    let mut out_map: Vec<u32> = Vec::with_capacity(n);
    let mut deleted: Vec<usize> = Vec::new();
    let mut stack: Vec<(&'static str, usize)> = Vec::new();
    let mut font_ranges: Vec<(usize, usize, String)> = Vec::new();
    let mut deco_ranges: Vec<(usize, usize, String)> = Vec::new();
    let mut emph_ranges: Vec<(usize, usize)> = Vec::new();
    let mut outlen = 0usize;
    let mut pos = 0usize;

    fn emit(
        style: &str,
        start: usize,
        end: usize,
        font: &mut Vec<(usize, usize, String)>,
        deco: &mut Vec<(usize, usize, String)>,
        emph: &mut Vec<(usize, usize)>,
    ) {
        if end <= start {
            return;
        }
        match style {
            "emph" => emph.push((start, end)),
            "underline" | "strike" => deco.push((start, end, style.to_string())),
            _ => font.push((start, end, style.to_string())),
        }
    }

    while pos < n {
        let ch = text[pos];
        if !is_so_char(ch) {
            let mut end = pos;
            while end < n && !is_so_char(text[end]) {
                end += 1;
            }
            out.extend_from_slice(&text[pos..end]);
            out_map.extend_from_slice(&mapping[pos..end]);
            outlen += end - pos;
            pos = end;
            continue;
        }
        deleted.push(pos);
        if let Some(st) = so_style_of_open(ch) {
            stack.push((st, outlen));
        } else if let Some(st) = so_style_of_close(ch) {
            if let Some(k) = stack.iter().rposition(|(s, _)| *s == st) {
                let tail: Vec<(&'static str, usize)> = stack[k..].to_vec();
                for &(s, start) in tail.iter().rev() {
                    emit(s, start, outlen, &mut font_ranges, &mut deco_ranges, &mut emph_ranges);
                }
                stack.truncate(k);
            }
        }
        pos += 1;
    }
    for &(s, start) in stack.iter().rev() {
        emit(s, start, outlen, &mut font_ranges, &mut deco_ranges, &mut emph_ranges);
    }

    let shift = |v: usize| v.saturating_sub(bisect_left_usize(&deleted, v));
    let new_rubies: Vec<RubyUnit> = rubies
        .iter()
        .map(|u| {
            let mut u2 = u.clone();
            u2.start = shift(u.start);
            u2
        })
        .collect();
    let new_headings: Vec<(usize, usize, u8)> =
        headings.iter().map(|&(a, b, lv)| (shift(a), shift(b), lv)).collect();

    (
        out,
        out_map,
        new_rubies,
        new_headings,
        font_ranges,
        deco_ranges,
        emph_ranges,
    )
}

fn is_heading_style(st: &str) -> bool {
    matches!(st, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
}

/// 把重叠/相邻的字体样式区间合并成互不重叠的区间；标题样式优先。
pub fn merge_font_ranges(ranges: &[(usize, usize, String)]) -> Vec<(usize, usize, String)> {
    if ranges.is_empty() {
        return Vec::new();
    }
    let mut events: Vec<(usize, i8, &str)> = Vec::new();
    for (s, e, st) in ranges {
        if *e > *s {
            events.push((*s, 1, st.as_str()));
            events.push((*e, -1, st.as_str()));
        }
    }
    events.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));

    let mut out: Vec<(usize, usize, String)> = Vec::new();
    let mut active: Vec<&str> = Vec::new();
    let mut prev: Option<usize> = None;
    for (off, delta, st) in events {
        if let Some(p) = prev {
            if off > p && !active.is_empty() {
                let head = active.iter().find(|s| is_heading_style(*s)).copied();
                let name = if let Some(h) = head {
                    h
                } else if active.contains(&"bold") && active.contains(&"italic") {
                    "bold_italic"
                } else if active.contains(&"bold") {
                    "bold"
                } else {
                    "italic"
                };
                out.push((p, off, name.to_string()));
            }
        }
        if delta > 0 {
            if !active.contains(&st) {
                active.push(st);
            }
        } else if let Some(k) = active.iter().position(|s| *s == st) {
            active.remove(k);
        }
        prev = Some(off);
    }
    out
}