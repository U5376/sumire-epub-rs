//! 选区辅助：三级映射（屏幕 ↔ 显示偏移 ↔ 源码偏移）与词边界扩展。

use crate::text::{is_line_blank_char, ReaderView};

pub fn sel_range(anchor: usize, focus: usize) -> Option<(usize, usize)> {
    if anchor == focus {
        return None;
    }
    Some((anchor.min(focus), anchor.max(focus)))
}

fn is_indent_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{3000}' | '\u{a0}')
}

/// 选区不包含行首缩进空格：起点落在某行行首的整段空白里（或正好从行首开始）时，
/// 把起点推到这段缩进后的第一个字；只影响行首缩进，不动行内空格。
pub fn trim_line_lead(text: &[char], a: usize, b: usize) -> (usize, usize) {
    if b <= a || a >= text.len() {
        return (a, b);
    }
    let mut ls = a;
    while ls > 0 && text[ls - 1] != '\n' {
        ls -= 1;
    }
    if text[ls..a].iter().all(|&c| is_indent_space(c)) {
        let mut t = a;
        while t < b && t < text.len() && is_indent_space(text[t]) {
            t += 1;
        }
        if t < b {
            return (t, b);
        }
    }
    (a, b)
}

/// 双击选词：西文按词边界，CJK 取单字。
pub fn word_at(text: &[char], off: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let off = off.min(text.len() - 1);
    let is_word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '\'' | '-' | '_');
    if is_word(text[off]) {
        let mut a = off;
        while a > 0 && is_word(text[a - 1]) {
            a -= 1;
        }
        let mut b = off + 1;
        while b < text.len() && is_word(text[b]) {
            b += 1;
        }
        return (a, b);
    }
    (off, off + 1)
}

/// 三击选段：按空行切分。
pub fn para_at(text: &[char], off: usize) -> (usize, usize) {
    if text.is_empty() {
        return (0, 0);
    }
    let off = off.min(text.len() - 1);
    let mut a = off;
    while a > 0 {
        if text[a - 1] == '\n' && (a < 2 || text[a - 2] == '\n' || is_line_blank_char(text[a - 2])) {
            break;
        }
        a -= 1;
    }
    let mut b = off + 1;
    while b < text.len() {
        if text[b] == '\n' && (b + 1 >= text.len() || text[b + 1] == '\n') {
            break;
        }
        b += 1;
    }
    (a, b)
}

/// 选区文本（注音按 base 原文，与显示一致）。
/// 注音在显示文本里只占一个占位符（`IMG_PH`），复制时要把 base 原文补回来，
/// 否则选中带注音的词，复制出来会缺字。
pub fn selection_text(view: &ReaderView, sel: (usize, usize)) -> String {
    let (a, b) = sel;
    let a = a.min(view.text.len());
    let b = b.min(view.text.len());
    if b <= a {
        return String::new();
    }
    let mut out = String::new();
    for (i, &ch) in view.text[a..b].iter().enumerate() {
        let off = a + i;
        if ch == crate::text::IMG_PH {
            if let Some(u) = view.rubies.iter().find(|u| u.start == off) {
                for c in u.base.chars() {
                    // base 里的 gaiji 图片标记不进正文，其余按原文照抄。
                    if c != crate::text::IMG_MARK && !is_line_blank_char(c) {
                        out.push(c);
                    }
                }
                continue;
            }
        }
        if ch == '\n' {
            out.push('\n');
        } else if !is_line_blank_char(ch) {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_line_lead_drops_paragraph_indent_only() {
        let text: Vec<char> = "\u{3000}\u{3000}第一段 a b\n\u{3000}\u{3000}第二段".chars().collect();
        // 从行首 / 缩进内部开始：起点推到第一个字
        let (a, b) = trim_line_lead(&text, 0, 10);
        assert_eq!(a, 2);
        assert_eq!(b, 10);
        // 第二段行首缩进也排除
        let ls = text.iter().position(|&c| c == '\n').unwrap() + 1;
        let (a, b) = trim_line_lead(&text, ls, text.len());
        assert_eq!(a, ls + 2);
        assert_eq!(b, text.len());
        // 行内空格不受影响
        let mid = text.iter().position(|&c| c == 'a').unwrap();
        let (a, b) = trim_line_lead(&text, mid, mid + 4);
        assert_eq!((a, b), (mid, mid + 4));
    }
}