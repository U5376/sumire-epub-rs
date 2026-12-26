//! `_extract_rubies` / `_kenten_to_emph`：注音单元提取与傍点还原。

use super::*;

fn ruby_src_end(source: &[char], src: u32) -> u32 {
    if !source.is_empty() {
        let from = (src as usize).min(source.len());
        if let Some(p) = source[from..].iter().position(|&c| c == '>') {
            return (from + p + 1) as u32;
        }
    }
    src + 1
}

fn rt_space_ok(prev: char, nxt: char) -> bool {
    prev.is_ascii() && nxt.is_ascii()
}

/// 管线内部标记（链接 / 弹注边界与序号）：绝不进入注音的 base / rt 文本。
fn is_pipeline_mark(c: char) -> bool {
    matches!(c, NOTEREF_START | NOTEREF_END | LINK_START | LINK_END)
        || mark_idx_of(c).is_some()
}

/// 去掉 ruby 标记；每个 base+rt 配对单独生成注音单元。
pub fn extract_rubies(
    text: &[char],
    mapping: &[u32],
    source: &[char],
) -> (Vec<char>, Vec<u32>, Vec<RubyUnit>) {
    if !text.iter().any(|&c| matches!(c, RB_START | RT_START | RT_END | RB_END)) {
        return (text.to_vec(), mapping.to_vec(), Vec::new());
    }

    let n = text.len();
    let mut out: Vec<char> = Vec::with_capacity(n);
    let mut out_map: Vec<u32> = Vec::with_capacity(n);
    let mut rubies: Vec<RubyUnit> = Vec::new();

    let mut in_ruby = false;
    let mut base_buf: Vec<char> = Vec::new();
    let mut base_map: Vec<u32> = Vec::new();
    let mut rt_buf = String::new();
    let mut rt_mode = false;
    let mut rt_pend_space = false;
    let mut ruby_src = 0u32;
    let mut group_idx: Vec<usize> = Vec::new();
    let mut pos = 0usize;

    macro_rules! flush_text {
        ($chunk:expr, $slice:expr) => {{
            let chunk: &[char] = $chunk;
            if !chunk.is_empty() {
                out.extend_from_slice(chunk);
                out_map.extend_from_slice($slice);
            }
        }};
    }

    while pos < n {
        let ch = text[pos];
        if !matches!(ch, RB_START | RB_END | RT_START | RT_END) {
            let mut end = pos + 1;
            while end < n && !matches!(text[end], RB_START | RB_END | RT_START | RT_END) {
                end += 1;
            }
            let chunk = &text[pos..end];
            if in_ruby {
                if rt_mode {
                    for &c in chunk {
                        if is_so_char(c) || is_pipeline_mark(c) {
                            continue;
                        }
                        if c.is_whitespace() {
                            rt_pend_space = true;
                            continue;
                        }
                        if rt_pend_space {
                            if let Some(prev) = rt_buf.chars().last() {
                                if rt_space_ok(prev, c) {
                                    rt_buf.push(' ');
                                }
                            }
                            rt_pend_space = false;
                        }
                        rt_buf.push(c);
                    }
                } else {
                    for (k, &c) in chunk.iter().enumerate() {
                        if is_so_char(c) || is_pipeline_mark(c) {
                            continue;
                        }
                        if c.is_whitespace() && c != '\u{a0}' {
                            continue;
                        }
                        base_buf.push(c);
                        base_map.push(mapping[pos + k]);
                    }
                }
            } else {
                flush_text!(chunk, &mapping[pos..end]);
            }
            pos = end;
            continue;
        }

        let src = mapping[pos];
        match ch {
            RB_START => {
                in_ruby = true;
                base_buf.clear();
                base_map.clear();
                rt_buf.clear();
                rt_mode = false;
                rt_pend_space = false;
                ruby_src = src;
                group_idx.clear();
            }
            RT_START => {
                rt_mode = true;
                rt_buf.clear();
                rt_pend_space = false;
            }
            RT_END => {
                let rt_text = rt_buf.clone();
                if !base_buf.is_empty() && !rt_text.is_empty() {
                    // base（文字 / gaiji 图片 / 两者混合）与 rt 合成一个注音单元，
                    // 注音整体居中挂在 base 下方。
                    let mut srcs: Vec<String> = Vec::new();
                    for (i, &c) in base_buf.iter().enumerate() {
                        if c == IMG_MARK {
                            let s = rules::img_src_of(source, base_map[i] as usize);
                            if !s.is_empty() {
                                srcs.push(s);
                            }
                        }
                    }
                    rubies.push(RubyUnit {
                        start: out.len(),
                        base: base_buf.iter().collect(),
                        base_srcs: srcs,
                        rt: rt_text,
                        src: ruby_src,
                        src_end: ruby_src + 1,
                    });
                    group_idx.push(rubies.len() - 1);
                    out.push(IMG_PH);
                    out_map.push(base_map[0]);
                } else if !rt_text.is_empty() {
                    rubies.push(RubyUnit {
                        start: out.len(),
                        base: String::new(),
                        base_srcs: Vec::new(),
                        rt: rt_text,
                        src: ruby_src,
                        src_end: ruby_src + 1,
                    });
                    group_idx.push(rubies.len() - 1);
                    out.push(IMG_PH);
                    let m = match out_map.last() {
                        Some(&last) => src.max(last),
                        None => src,
                    };
                    out_map.push(m);
                } else if !base_buf.is_empty() {
                    flush_text!(&base_buf.clone(), &base_map.clone());
                }
                base_buf.clear();
                base_map.clear();
                rt_buf.clear();
                rt_mode = false;
                rt_pend_space = false;
            }
            _ => {
                // RB_END
                if !base_buf.is_empty() {
                    let b: String = base_buf.iter().collect();
                    let chars: Vec<char> = b.chars().collect();
                    flush_text!(&chars, &base_map.clone());
                }
                if !group_idx.is_empty() {
                    let end = ruby_src_end(source, src);
                    for &i in &group_idx {
                        rubies[i].src_end = end;
                    }
                }
                in_ruby = false;
                base_buf.clear();
                base_map.clear();
                rt_buf.clear();
                rt_mode = false;
                group_idx.clear();
            }
        }
        pos += 1;
    }

    if pos < n {
        let chunk = &text[pos..];
        if in_ruby {
            if !base_buf.is_empty() {
                let b: String = base_buf.iter().collect();
                let chars: Vec<char> = b.chars().collect();
                let maps = base_map.clone();
                flush_text!(&chars, &maps);
            }
        }
        flush_text!(chunk, &mapping[pos..]);
    }

    (out, out_map, rubies)
}

/// `rt` 是否整段都是标准圏点（兼容模式：把只含 `・` / `･` / `●` 的注音还原成傍点）。
/// `•`（bullet）与 `·`（middot）不是同一种点号，原字形大小本就不同，不能一起归一成
/// 统一半径的傍点圆点，所以留在 ruby 里按各自字形绘制。
fn is_kenten_rt(rt: &str) -> bool {
    !rt.is_empty()
        && rt.chars()
            .all(|c| matches!(c, '・' | '･' | '●') || c.is_whitespace())
}

/// 把「注音整段只是点」的 ruby（兼容模式傍点）还原成普通文字 + 傍点区间。
pub fn kenten_to_emph(
    text: &[char],
    mapping: &[u32],
    rubies: &[RubyUnit],
    headings: &[(usize, usize, u8)],
    font_ranges: &[(usize, usize, String)],
    deco: &[(usize, usize, String)],
    emph: &[(usize, usize)],
) -> (
    Vec<char>,
    Vec<u32>,
    Vec<RubyUnit>,
    Vec<(usize, usize, u8)>,
    Vec<(usize, usize, String)>,
    Vec<(usize, usize, String)>,
    Vec<(usize, usize)>,
) {
    let hit_idx: Vec<usize> = rubies
        .iter()
        .enumerate()
        .filter(|(_, u)| {
            !u.base.trim_matches(|c: char| c == '\u{a0}' || c == ' ' || c == '\t').is_empty()
                && is_kenten_rt(&u.rt)
        })
        .map(|(i, _)| i)
        .collect();
    if hit_idx.is_empty() {
        return (
            text.to_vec(),
            mapping.to_vec(),
            rubies.to_vec(),
            headings.to_vec(),
            font_ranges.to_vec(),
            deco.to_vec(),
            emph.to_vec(),
        );
    }

    let mut sorted = hit_idx.clone();
    sorted.sort_by_key(|&i| rubies[i].start);

    let mut out: Vec<char> = Vec::new();
    let mut out_map: Vec<u32> = Vec::new();
    let mut prev = 0usize;
    let mut positions: Vec<usize> = Vec::new();
    let mut pos_lens: Vec<usize> = Vec::new();
    let mut converted: Vec<usize> = Vec::new();

    for &i in &sorted {
        let u = &rubies[i];
        let p = u.start;
        if p < prev || p >= text.len() || text[p] != IMG_PH {
            continue;
        }
        out.extend_from_slice(&text[prev..p]);
        out_map.extend_from_slice(&mapping[prev..p]);
        let base: Vec<char> = u.base.chars().collect();
        let src0 = mapping[p];
        out.extend_from_slice(&base);
        out_map.push(src0);
        for k in 1..base.len() {
            out_map.push(src0 + k as u32);
        }
        positions.push(p);
        pos_lens.push(base.len());
        converted.push(i);
        prev = p + 1;
    }
    out.extend_from_slice(&text[prev..]);
    out_map.extend_from_slice(&mapping[prev..]);

    let mut prefix: Vec<usize> = Vec::new();
    let mut acc = 0usize;
    for &ln in &pos_lens {
        acc += ln.saturating_sub(1);
        prefix.push(acc);
    }

    let shift = |off: usize| -> usize {
        let k = bisect_left_usize(&positions, off);
        if k > 0 {
            off + prefix[k - 1]
        } else {
            off
        }
    };

    let new_rubies: Vec<RubyUnit> = rubies
        .iter()
        .enumerate()
        .filter(|(i, _)| !converted.contains(i))
        .map(|(_, u)| {
            let mut u2 = u.clone();
            u2.start = shift(u.start);
            u2
        })
        .collect();
    let new_headings: Vec<(usize, usize, u8)> =
        headings.iter().map(|&(a, b, lv)| (shift(a), shift(b), lv)).collect();
    let new_font: Vec<(usize, usize, String)> = font_ranges
        .iter()
        .map(|(a, b, st)| (shift(*a), shift(*b), st.clone()))
        .collect();
    let new_deco: Vec<(usize, usize, String)> =
        deco.iter().map(|(a, b, st)| (shift(*a), shift(*b), st.clone())).collect();
    let mut new_emph: Vec<(usize, usize)> = emph.iter().map(|&(a, b)| (shift(a), shift(b))).collect();
    for (k, &p) in positions.iter().enumerate() {
        let start = shift(p);
        new_emph.push((start, start + pos_lens[k]));
    }

    (
        out,
        out_map,
        new_rubies,
        new_headings,
        new_font,
        new_deco,
        new_emph,
    )
}