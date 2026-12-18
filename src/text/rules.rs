//! `_extract_images` / `_extract_rules`：图片与分隔线占位。

use super::*;
use std::collections::HashSet;

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

fn match_attr(chars: &[char], at: usize, name: &str) -> Option<String> {
    let n = chars.len();
    let name_chars: Vec<char> = name.chars().flat_map(|c| c.to_lowercase()).collect();
    if at + name_chars.len() > n {
        return None;
    }
    for k in 0..name_chars.len() {
        if chars[at + k].to_ascii_lowercase() != name_chars[k] {
            return None;
        }
    }
    let mut j = at + name_chars.len();
    while j < n && chars[j].is_whitespace() {
        j += 1;
    }
    if j >= n || chars[j] != '=' {
        return None;
    }
    j += 1;
    while j < n && chars[j].is_whitespace() {
        j += 1;
    }
    if j >= n || (chars[j] != '"' && chars[j] != '\'') {
        return None;
    }
    let quote = chars[j];
    let mut k = j + 1;
    while k < n && chars[k] != quote {
        k += 1;
    }
    if k >= n {
        return None;
    }
    Some(chars[j + 1..k].iter().collect())
}

pub(crate) fn img_src_of(source: &[char], src_pos: usize) -> String {
    let n = source.len();
    if src_pos >= n || source[src_pos] != '<' {
        return String::new();
    }
    let mut name_len = 0usize;
    if lower_prefix(source, src_pos + 1, 3) == "img"
        && (src_pos + 4 >= n || !is_word_char(source[src_pos + 4]))
    {
        name_len = 3;
    } else if lower_prefix(source, src_pos + 1, 5) == "image"
        && (src_pos + 6 >= n || !is_word_char(source[src_pos + 6]))
    {
        name_len = 5;
    }
    if name_len == 0 {
        return String::new();
    }
    let mut end = src_pos + 1 + name_len;
    while end < n && source[end] != '>' {
        end += 1;
    }
    if end >= n {
        return String::new();
    }
    let token = &source[src_pos..=end];
    let mut i = 1 + name_len;
    while i < token.len() {
        if lower_prefix(token, i, 3) == "src" {
            let boundary = i == 0 || !is_word_char(token[i - 1]);
            if boundary {
                if let Some(v) = match_attr(token, i, "src") {
                    let t = v.trim().to_string();
                    if !t.is_empty() {
                        return t;
                    }
                }
            }
        }
        if lower_prefix(token, i, 10) == "xlink:href" {
            if let Some(v) = match_attr(token, i, "xlink:href") {
                let t = v.trim().to_string();
                if !t.is_empty() {
                    return t;
                }
            }
        }
        i += 1;
    }
    String::new()
}

/// 图片标记 -> 对象替换符（保持 1 个索引位），返回 [(显示偏移, 图片src)]、
/// 「行内图」标记与每张图的 CSS 尺寸约束（按显示偏移索引）。
#[allow(clippy::type_complexity)]
pub fn extract_images(
    text: &[char],
    mapping: &[u32],
    source: &[char],
    rubies: &[RubyUnit],
    headings: &[(usize, usize, u8)],
    sizes: &[crate::text::css::ImgSize],
) -> (
    Vec<char>,
    Vec<u32>,
    Vec<RubyUnit>,
    Vec<(usize, usize, u8)>,
    Vec<(usize, String)>,
    HashSet<usize>,
    std::collections::HashMap<usize, crate::text::css::ImgSize>,
) {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut out_map: Vec<u32> = Vec::with_capacity(mapping.len());
    let mut images: Vec<(usize, String)> = Vec::new();
    let mut img_sizes: std::collections::HashMap<usize, crate::text::css::ImgSize> =
        std::collections::HashMap::new();
    let mut pos = 0usize;
    let mut outlen = 0usize;
    // `sizes` 与 `IMG_MARK` 一一对应（tags 侧按标记顺序记录）。
    let mut mark_idx = 0usize;

    loop {
        let s = match text[pos..].iter().position(|&c| c == IMG_MARK) {
            Some(p) => pos + p,
            None => break,
        };
        let chunk = &text[pos..s];
        if !chunk.is_empty() {
            out.extend_from_slice(chunk);
            out_map.extend_from_slice(&mapping[pos..s]);
            outlen += chunk.len();
        }
        let src_pos = mapping[s] as usize;
        let src = img_src_of(source, src_pos);
        let size = sizes.get(mark_idx).copied().unwrap_or_default();
        mark_idx += 1;
        if !src.is_empty() {
            images.push((outlen, src));
            if !size.is_empty() {
                img_sizes.insert(outlen, size);
            }
            out.push(IMG_PH);
            out_map.push(src_pos as u32);
            outlen += 1;
        }
        pos = s + 1;
    }
    if pos < text.len() {
        out.extend_from_slice(&text[pos..]);
        out_map.extend_from_slice(&mapping[pos..]);
    }

    let mut img_inline: HashSet<usize> = HashSet::new();
    if !images.is_empty() {
        let mut starts: Vec<usize> = vec![0];
        let mut ends: Vec<usize> = Vec::new();
        let mut k = 0usize;
        while k < out.len() {
            if out[k] == '\n' {
                ends.push(k);
                starts.push(k + 1);
            }
            k += 1;
        }
        ends.push(out.len());

        let mut per_line: std::collections::HashMap<usize, Vec<usize>> =
            std::collections::HashMap::new();
        for (off, _src) in &images {
            let line = bisect_right_usize(&starts, *off).saturating_sub(1);
            per_line.entry(line).or_default().push(*off);
        }
        for (li, offs) in per_line {
            let st = starts[li];
            let en = ends[li];
            for i in st..en {
                if !is_line_blank_char(out[i]) {
                    for off in &offs {
                        img_inline.insert(*off);
                    }
                    break;
                }
            }
        }
    }

    (
        out,
        out_map,
        rubies.to_vec(),
        headings.to_vec(),
        images,
        img_inline,
        img_sizes,
    )
}

/// 分隔线标记 -> 1 个占位符（保持 1 个索引位），返回显示偏移。
pub fn extract_rules(text: &[char], mapping: &[u32]) -> (Vec<char>, Vec<u32>, Vec<usize>) {
    let mut out: Vec<char> = Vec::with_capacity(text.len());
    let mut out_map: Vec<u32> = Vec::with_capacity(mapping.len());
    let mut rules: Vec<usize> = Vec::new();
    let mut pos = 0usize;
    let mut outlen = 0usize;

    loop {
        let s = match text[pos..].iter().position(|&c| c == HR_MARK) {
            Some(p) => pos + p,
            None => break,
        };
        let chunk = &text[pos..s];
        if !chunk.is_empty() {
            out.extend_from_slice(chunk);
            out_map.extend_from_slice(&mapping[pos..s]);
            outlen += chunk.len();
        }
        rules.push(outlen);
        out.push(RULE_PH);
        out_map.push(mapping[s]);
        outlen += 1;
        pos = s + 1;
    }
    if pos < text.len() {
        out.extend_from_slice(&text[pos..]);
        out_map.extend_from_slice(&mapping[pos..]);
    }
    (out, out_map, rules)
}

pub fn bisect_right_usize(arr: &[usize], v: usize) -> usize {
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