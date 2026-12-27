//! `_transform` / `_normalize_breaks` / `_indent_lines`：轻量标签扫描 + 实体解码 + 空白归一化。

use super::*;

const BLOCK_TAGS: &[&str] = &[
    "p", "div", "section", "article", "blockquote", "pre", "h1", "h2", "h3", "h4", "h5", "h6",
    "ul", "ol", "li", "dl", "dt", "dd", "table", "thead", "tbody", "tfoot", "tr", "td", "th",
    "figure", "figcaption", "details", "summary", "main", "header", "footer", "html", "head",
    "body",
];

const VOID_TAGS: &[&str] = &[
    "img", "image", "br", "hr", "meta", "link", "input", "source", "area", "base", "col", "embed",
    "param", "track", "wbr", "path", "use", "circle", "rect", "line", "polygon", "polyline",
    "ellipse",
];

const KEEP_TAGS: &[&str] = &["img", "image"];
const SUPPRESS_TAGS: &[&str] = &["rp", "title"];
const HEADING_TAGS: &[&str] = &["h1", "h2", "h3", "h4", "h5", "h6"];

const PARAGRAPH_TAGS: &[&str] = &[
    "p", "div", "section", "article", "blockquote", "pre", "h1", "h2", "h3", "h4", "h5", "h6",
    "li", "dd", "dt", "figure", "figcaption", "details", "summary", "main", "header", "footer",
];

const EMPH_CLASS: &[&str] = &[
    "em-sesame", "em-dot", "em-kenten", "emph", "emphasis", "kenten", "sesame", "bouten", "dot",
    "dots", "dotted", "sesame-dot",
];

fn tag_style_of(name: &str) -> &'static [&'static str] {
    match name {
        "b" | "strong" => &["bold"],
        "i" | "em" | "cite" => &["italic"],
        "u" | "ins" => &["underline"],
        "s" | "del" | "strike" => &["strike"],
        _ => &[],
    }
}

fn class_styles(cls: &str) -> Vec<&'static str> {
    let mut out = Vec::new();
    for tok in cls.to_lowercase().replace('_', "-").split_whitespace() {
        if tok.is_empty() {
            continue;
        }
        if EMPH_CLASS.contains(&tok) || tok.contains("sesame") || tok.contains("kenten") || tok.ends_with("-dot") {
            out.push("emph");
        }
        if tok.contains("bold") {
            out.push("bold");
        }
        if tok.contains("italic") || tok.contains("oblique") {
            out.push("italic");
        }
        if tok.contains("underline") {
            out.push("underline");
        }
        if tok.contains("strike") || tok.contains("line-through") {
            out.push("strike");
        }
    }
    out
}

pub(crate) fn find_attr(token: &[char], name: &str) -> Option<String> {
    let n = token.len();
    let name_chars: Vec<char> = name.chars().collect();
    let mut i = 0;
    while i + name_chars.len() <= n {
        let boundary = i == 0 || token[i - 1].is_whitespace() || token[i - 1] == '<';
        if boundary {
            let head: String = token[i..i + name_chars.len()].iter().flat_map(|c| c.to_lowercase()).collect();
            if head == name {
                let mut j = i + name_chars.len();
                while j < n && token[j].is_whitespace() {
                    j += 1;
                }
                if j < n && token[j] == '=' {
                    j += 1;
                    while j < n && token[j].is_whitespace() {
                        j += 1;
                    }
                    if j < n && (token[j] == '"' || token[j] == '\'') {
                        let quote = token[j];
                        let mut k = j + 1;
                        while k < n && token[k] != quote {
                            k += 1;
                        }
                        return Some(token[j + 1..k].iter().collect());
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn tag_styles(name: &str, token: &[char], css_decl: &css::Decl) -> Vec<&'static str> {
    let mut styles: Vec<&'static str> = tag_style_of(name).to_vec();
    if let Some(cls) = find_attr(token, "class") {
        for s in class_styles(&cls) {
            if !styles.contains(&s) {
                styles.push(s);
            }
        }
    }
    // 级联顺序：标签/class 硬编码 < 样式表规则 < 行内 style（行内优先级最高）。
    css_decl.apply(&mut styles);
    if let Some(val) = find_attr(token, "style") {
        css::parse_decl_text(&val).apply(&mut styles);
    }
    if styles.contains(&"emph") {
        styles.retain(|s| *s != "italic");
    }
    styles.sort();
    styles
}

fn so_open_char(st: &str) -> char {
    match st {
        "bold" => SO_BOLD_OPEN,
        "italic" => SO_ITALIC_OPEN,
        "underline" => SO_UNDER_OPEN,
        "strike" => SO_STRIKE_OPEN,
        _ => SO_EMPH_OPEN,
    }
}

fn so_close_char(st: &str) -> char {
    match st {
        "bold" => SO_BOLD_CLOSE,
        "italic" => SO_ITALIC_CLOSE,
        "underline" => SO_UNDER_CLOSE,
        "strike" => SO_STRIKE_CLOSE,
        _ => SO_EMPH_CLOSE,
    }
}

fn decode_entity(name: &str) -> Option<char> {
    if let Some(num) = name.strip_prefix('#') {
        let v = if let Some(hex) = num.strip_prefix('x').or_else(|| num.strip_prefix('X')) {
            u32::from_str_radix(hex, 16).ok()?
        } else {
            num.parse::<u32>().ok()?
        };
        return char::from_u32(v);
    }
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => '\u{a0}',
        "shy" => '\u{ad}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "hellip" => '\u{2026}',
        "middot" => '\u{b7}',
        "bull" => '\u{2022}',
        "ldquo" => '\u{201c}',
        "rdquo" => '\u{201d}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "laquo" => '\u{ab}',
        "raquo" => '\u{bb}',
        "lsaquo" => '\u{2039}',
        "rsaquo" => '\u{203a}',
        "copy" => '\u{a9}',
        "reg" => '\u{ae}',
        "trade" => '\u{2122}',
        "times" => '\u{d7}',
        "divide" => '\u{f7}',
        "deg" => '\u{b0}',
        "plusmn" => '\u{b1}',
        "frac12" => '\u{bd}',
        "frac14" => '\u{bc}',
        "frac34" => '\u{be}',
        "sup2" => '\u{b2}',
        "sup3" => '\u{b3}',
        "micro" => '\u{b5}',
        "para" => '\u{b6}',
        "sect" => '\u{a7}',
        "euro" => '\u{20ac}',
        "pound" => '\u{a3}',
        "yen" => '\u{a5}',
        "cent" => '\u{a2}',
        "larr" => '\u{2190}',
        "rarr" => '\u{2192}',
        "uarr" => '\u{2191}',
        "darr" => '\u{2193}',
        "harr" => '\u{2194}',
        "zwsp" => '\u{200b}',
        "ensp" => '\u{2002}',
        "emsp" => '\u{2003}',
        "thinspace" => '\u{2009}',
        _ => return None,
    };
    Some(c)
}

/// 追加一段源码文本：CRLF 合并为一个换行，实体解码后所有字符映射到实体起点。
pub fn append_text(out: &mut Vec<char>, out_map: &mut Vec<u32>, seg: &[char], base: u32) {
    let mut i = 0usize;
    let n = seg.len();
    while i < n {
        let ch = seg[i];
        if ch == '\r' && i + 1 < n && seg[i + 1] == '\n' {
            out.push('\n');
            out_map.push(base + i as u32);
            i += 2;
            continue;
        }
        if ch == '&' {
            let mut j = i + 1;
            let mut is_num = false;
            if j < n && seg[j] == '#' {
                is_num = true;
                j += 1;
                if j < n && (seg[j] == 'x' || seg[j] == 'X') {
                    j += 1;
                }
            }
            let start_name = j;
            while j < n && j - start_name < 32 {
                let c = seg[j];
                let ok = if is_num { c.is_ascii_alphanumeric() } else { c.is_alphanumeric() || c == '.' || c == '-' || c == '_' };
                if !ok {
                    break;
                }
                j += 1;
            }
            if j < n && seg[j] == ';' && j > start_name {
                let name: String = seg[i + 1..j].iter().collect();
                if let Some(c) = decode_entity(&name) {
                    out.push(c);
                    out_map.push(base + i as u32);
                    i = j + 1;
                    continue;
                }
            }
        }
        out.push(ch);
        out_map.push(base + i as u32);
        i += 1;
    }
}

fn find_seq(body: &[char], from: usize, needle: &str) -> Option<usize> {
    let pat: Vec<char> = needle.chars().collect();
    let n = body.len();
    if from >= n || pat.len() > n {
        return None;
    }
    let mut i = from;
    while i + pat.len() <= n {
        if body[i..i + pat.len()] == pat[..] {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_ci(body: &[char], from: usize, needle: &str) -> Option<usize> {
    let pat: Vec<char> = needle.chars().flat_map(|c| c.to_lowercase()).collect();
    let n = body.len();
    let mut i = from;
    while i + pat.len() <= n {
        let mut ok = true;
        for k in 0..pat.len() {
            if body[i + k].to_ascii_lowercase() != pat[k] {
                ok = false;
                break;
            }
        }
        if ok {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_char(body: &[char], from: usize, ch: char) -> Option<usize> {
    body.iter().skip(from).position(|&c| c == ch).map(|p| p + from)
}

fn trim_chars(seg: &[char]) -> &[char] {
    let mut s = 0;
    let mut e = seg.len();
    while s < e && seg[s].is_whitespace() {
        s += 1;
    }
    while e > s && seg[e - 1].is_whitespace() {
        e -= 1;
    }
    &seg[s..e]
}

pub(crate) struct TagInfo {
    pub(crate) name: String,
    pub(crate) closing: bool,
    pub(crate) selfclose: bool,
}

pub(crate) fn tag_info(token: &[char]) -> Option<TagInfo> {
    let mut i = 1usize;
    let n = token.len();
    while i < n && token[i].is_whitespace() {
        i += 1;
    }
    let closing = i < n && token[i] == '/';
    if closing {
        i += 1;
    }
    while i < n && token[i].is_whitespace() {
        i += 1;
    }
    if i >= n || !token[i].is_ascii_alphabetic() {
        return None;
    }
    let start = i;
    while i < n && (token[i].is_alphanumeric() || token[i] == ':' || token[i] == '.' || token[i] == '-') {
        i += 1;
    }
    let name: String = token[start..i].iter().collect::<String>().to_lowercase();
    let mut end = n;
    while end > 0 && token[end - 1].is_whitespace() {
        end -= 1;
    }
    let selfclose = end >= 2 && token[end - 1] == '>' && token[end - 2] == '/';
    Some(TagInfo { name, closing, selfclose })
}

/// 标签变换的跨调用上下文（弹注正文 + CSS 元素链）。
pub struct TransformCtx<'a> {
    /// 弹注锚点正文：`id\u{1F}回退文字`（id 为空时用回退文字）。
    pub notes: &'a mut Vec<String>,
    /// 普通链接的 href 表（与 LINK_START 后紧跟的序号字符配对）。
    pub links: &'a mut Vec<String>,
    /// 章节 CSS（`<style>` 块 + 外链样式表解析结果）。
    pub css: &'a css::StyleSheet,
    /// 元素祖先链（跨 `transform` 分段调用保持，`body p` 之类才能命中）。
    pub elems: Vec<css::Elem>,
    /// 每个 `IMG_MARK` 对应的 CSS 尺寸约束（按标记出现顺序，与 `extract_images` 配对）。
    pub img_sizes: &'a mut Vec<css::ImgSize>,
}

/// 折叠标签的箭头：折叠正文默认展开，只保留一个下三角提示「下面还有内容」。
const FOLD_ARROW: char = '▼';

/// 区间里是否有可见正文（图片、换行、样式与管线标记都不算）。
fn has_visible_text(seq: &[char]) -> bool {
    seq.iter().any(|&c| {
        !c.is_whitespace()
            && c != IMG_MARK
            && c != IMG_PH
            && c != NOTEREF_START
            && c != NOTEREF_END
            && !(('\u{1}'..='\u{1f}').contains(&c))
            && mark_idx_of(c).is_none()
    })
}

/// 剥离标签，产出显示文本 + 源码偏移映射；图片留占位标记，ruby/标题/段落边界转控制字符。
pub fn transform(
    body: &[char],
    body_start: u32,
    ctx: &mut TransformCtx,
    out: &mut Vec<char>,
    out_map: &mut Vec<u32>,
) {
    let n = body.len();
    let mut pos = 0usize;
    let mut ruby_depth = 0usize;
    let mut rt_depth = 0usize;
    let mut suppress_depth = 0usize;
    let mut suppress_kind: Option<String> = None;
    let mut heading_depth = 0usize;
    let mut style_stack: Vec<(String, Vec<&'static str>)> = Vec::new();
    // 弹注锚点状态：`<a>` 栈（Some(k) 为锚点序号，None 为普通链接）与锚点起始输出位置
    // （用于判断锚点内是否有可见内容）。
    let mut a_stack: Vec<Option<usize>> = Vec::new();
    let mut a_len: Vec<usize> = Vec::new();

    while pos < n {
        if body[pos] != '<' {
            let end = find_char(body, pos, '<').unwrap_or(n);
            let seg = &body[pos..end];
            if suppress_depth == 0 {
                let use_seg = if ruby_depth > 0 { trim_chars(seg) } else { seg };
                if !use_seg.is_empty() {
                    append_text(out, out_map, use_seg, body_start + pos as u32);
                }
            }
            pos = end;
            continue;
        }

        // 注释 / 处理指令 / CDATA / DOCTYPE / script / style：整段丢弃
        let lower = lower_prefix(body, pos, 9);
        if lower.starts_with("<!--") {
            if let Some(e) = find_seq(body, pos + 4, "-->") {
                pos = e + 3;
                continue;
            }
        } else if lower.starts_with("<?") {
            if let Some(e) = find_seq(body, pos + 2, "?>") {
                pos = e + 2;
                continue;
            }
        } else if lower.starts_with("<![cdata[") {
            if let Some(e) = find_seq(body, pos + 9, "]]>") {
                pos = e + 3;
                continue;
            }
        } else if lower.starts_with("<!doctype") {
            if let Some(e) = find_char(body, pos, '>') {
                pos = e + 1;
                continue;
            }
        }

        let gt = match find_char(body, pos, '>') {
            Some(g) => g,
            None => {
                // 没有闭合的尖括号：剩余部分按文本处理
                let seg = &body[pos..];
                if suppress_depth == 0 {
                    let use_seg = if ruby_depth > 0 { trim_chars(seg) } else { seg };
                    if !use_seg.is_empty() {
                        append_text(out, out_map, use_seg, body_start + pos as u32);
                    }
                }
                break;
            }
        };
        let token_start = pos;
        let token = &body[pos..=gt];
        pos = gt + 1;

        let info = match tag_info(token) {
            Some(i) => i,
            None => continue,
        };
        let name = info.name.clone();
        let closing = info.closing;
        let selfclose = info.selfclose;
        let at = body_start + token_start as u32;

        // script/style 整段跳过
        if !closing && (name == "script" || name == "style") {
            let close_tag = format!("</{}", name);
            if let Some(cs) = find_ci(body, pos, &close_tag) {
                if let Some(e) = find_char(body, cs, '>') {
                    pos = e + 1;
                } else {
                    pos = n;
                }
            } else {
                pos = n;
            }
            continue;
        }

        if suppress_depth > 0 {
            if closing {
                suppress_depth -= 1;
                if suppress_depth == 0 && suppress_kind.as_deref() == Some(name.as_str()) {
                    suppress_kind = None;
                }
            } else if !selfclose && !VOID_TAGS.contains(&name.as_str()) {
                suppress_depth += 1;
            }
            continue;
        }

        if SUPPRESS_TAGS.contains(&name.as_str()) {
            if !closing {
                suppress_kind = Some(name.clone());
                suppress_depth = 1;
            }
            continue;
        }

        // ruby 内的 `<a id="..."></a>` 多为停点锚（无 href、非弹注），既无链接语义，
        // 又会往 rt/base 注入 LINK_START / NOTEREF_START 等管线标记污染注音。
        // 开合标签一律无视：a_stack、ctx.links 都不动，正文里的正常链接不受影响。
        if ruby_depth > 0 && name == "a" {
            continue;
        }

        // CSS 子集：维护元素祖先链，按级联解析当前标签的声明。
        // `display:none` 的元素连同整棵子树都不进正文（复用 suppress 的深度计数，
        // 因此这类元素不入栈，子元素同样不入栈，栈深度保持自洽）；
        // 空元素（img/hr 等）没有子树，命中隐藏时直接跳过本标签。
        let mut css_decl = css::Decl::default();
        if closing {
            if let Some(k) = ctx.elems.iter().rposition(|e| e.tag == name) {
                ctx.elems.truncate(k);
            }
        } else {
            let elem = css::Elem {
                tag: name.clone(),
                id: find_attr(token, "id").unwrap_or_default().trim().to_string(),
                classes: find_attr(token, "class")
                    .unwrap_or_default()
                    .split_whitespace()
                    .map(|c| c.to_lowercase())
                    .collect(),
            };
            let own = {
                let mut chain: Vec<&css::Elem> = ctx.elems.iter().collect();
                chain.push(&elem);
                ctx.css.resolve(&chain)
            };
            let has_subtree = !selfclose && !VOID_TAGS.contains(&name.as_str());
            if own.hidden() {
                if has_subtree {
                    suppress_kind = Some(name.clone());
                    suppress_depth = 1;
                }
                continue;
            }
            if has_subtree {
                ctx.elems.push(elem);
            }
            css_decl = own;
            // 行内 style 里的尺寸声明优先级最高（`<img style="width:100%">` 很常见）。
            if let Some(val) = find_attr(token, "style") {
                css_decl.merge_sizes(&css::parse_decl_text(&val));
            }
        }

        // 折叠标签 summary：摘要永远显示，末尾加下三角箭头提示「下面还有内容」。
        // 折叠功能已移除：正文默认展开、完整参与排版，折叠/展开不再影响分页。
        if name == "summary" {
            if closing {
                out.push(FOLD_ARROW);
                out_map.push(at);
                out.push(PARA_MARK);
                out_map.push(at);
            } else if !selfclose {
                out.push(PARA_MARK);
                out_map.push(at);
            }
            continue;
        }

        // 折叠标签 details：只是块级容器，内容照常进入排版。
        if name == "details" {
            if !selfclose {
                out.push(PARA_MARK);
                out_map.push(at);
            }
            continue;
        }

        // 弹注锚点：epub:type="noteref" 与多看 / 掌阅的 class 约定。
        // `<a>` 开合标签按栈配对：Some(k) 为弹注锚点，None 为普通链接。
        if name == "a" {
            if closing {
                match a_stack.pop() {
                    Some(Some(_)) => {
                        let start_len = a_len.pop().unwrap_or(out.len());
                        if out.len() <= start_len {
                            // 锚点里没有任何内容（空链接）：补一个可见注标，否则点不到。
                            out.push('※');
                            out_map.push(at);
                        } else if has_visible_text(&out[start_len..]) {
                            // 注标按 参考阅读器样式：蓝色 + 粗体 + 下划线
                            // （颜色由渲染端按弹注区间上色，图片注标不受影响）。
                            out.insert(start_len, SO_UNDER_OPEN);
                            out_map.insert(start_len, at);
                            out.insert(start_len, SO_BOLD_OPEN);
                            out_map.insert(start_len, at);
                            out.push(SO_UNDER_CLOSE);
                            out_map.push(at);
                            out.push(SO_BOLD_CLOSE);
                            out_map.push(at);
                            for v in a_len.iter_mut() {
                                if *v >= start_len {
                                    *v += 2;
                                }
                            }
                        }
                        out.push(NOTEREF_END);
                        out_map.push(at);
                        continue;
                    }
                    // 普通链接闭合：先收下划线再把 LINK_END 入文本流（样式栈照常 style_close）。
                    Some(None) => {
                        out.push(SO_UNDER_CLOSE);
                        out_map.push(at);
                        out.push(LINK_END);
                        out_map.push(at);
                    }
                    _ => {}
                }
            } else if !selfclose {
                let epub = find_attr(token, "epub:type").unwrap_or_default().to_lowercase();
                let cls = find_attr(token, "class").unwrap_or_default().to_lowercase();
                if epub.contains("noteref") || cls.contains("footnote") {
                    let id = find_attr(token, "href")
                        .unwrap_or_default()
                        .trim()
                        .trim_start_matches('#')
                        .to_string();
                    ctx.notes.push(format!("{id}\u{1F}"));
                    let k = ctx.notes.len() - 1;
                    a_stack.push(Some(k));
                    out.push(NOTEREF_START);
                    out_map.push(at);
                    out.push(mark_idx_char(k));
                    out_map.push(at);
                    a_len.push(out.len());
                    continue;
                }
                a_stack.push(None);
                let href = find_attr(token, "href").unwrap_or_default().trim().to_string();
                ctx.links.push(href);
                let k = ctx.links.len() - 1;
                out.push(LINK_START);
                out_map.push(at);
                out.push(mark_idx_char(k));
                out_map.push(at);
                // 链接内容统一加下划线（参考阅读器样式）：
                // 由样式管线生成 deco 区间，绘制端按链接区间上蓝色。
                out.push(SO_UNDER_OPEN);
                out_map.push(at);
            }
        }

        if name == "rt" {
            if closing {
                if rt_depth > 0 {
                    out.push(RT_END);
                    out_map.push(at);
                    rt_depth -= 1;
                }
            } else {
                out.push(RT_START);
                out_map.push(at);
                rt_depth += 1;
            }
            continue;
        }

        if name == "ruby" {
            if closing {
                if ruby_depth > 0 {
                    out.push(RB_END);
                    out_map.push(at);
                    ruby_depth -= 1;
                }
            } else {
                out.push(RB_START);
                out_map.push(at);
                ruby_depth += 1;
            }
            continue;
        }

        if name == "rb" {
            continue;
        }

        if HEADING_TAGS.contains(&name.as_str()) {
            if closing {
                if heading_depth > 0 {
                    out.push(H_END);
                    out_map.push(at);
                    out.push(PARA_MARK);
                    out_map.push(at);
                    heading_depth -= 1;
                }
                style_close(&mut style_stack, &name, at, out, out_map);
            } else if !selfclose {
                style_open(&mut style_stack, &name, token, &css_decl, at, out, out_map);
                out.push(PARA_MARK);
                out_map.push(at);
                let level = name.as_bytes()[1] as usize - b'0' as usize;
                out.push(H_CHARS[level - 1]);
                out_map.push(at);
                heading_depth += 1;
            }
            continue;
        }

        if KEEP_TAGS.contains(&name.as_str()) && !closing {
            // 掌阅式注标图标：`<img zy-footnote="id=xxx"/>`，正文取 aside 或属性文字。
            // 图标本身保留（可点击、可长按预览），不再替换成 ※。
            if let Some(raw) = find_attr(token, "zy-footnote") {
                let raw = raw.trim().to_string();
                if let Some(Some(k)) = a_stack.last().copied() {
                    // 锚点内：属性文字作为正文回退。
                    if let Some(entry) = ctx.notes.get_mut(k) {
                        let (id, fb) = match entry.split_once('\u{1F}') {
                            Some((a, b)) => (a.to_string(), b.to_string()),
                            None => (entry.clone(), String::new()),
                        };
                        let fb2 = if raw.starts_with("id=") || raw.is_empty() {
                            fb
                        } else {
                            raw.clone()
                        };
                        *entry = format!("{id}\u{1F}{fb2}");
                    }
                    ctx.img_sizes.push(css_decl.img_size());
                    out.push(IMG_MARK);
                    out_map.push(at);
                } else {
                    let (id, fb) = match raw.strip_prefix("id=") {
                        Some(rest) => (rest.trim().to_string(), String::new()),
                        None => (String::new(), raw.clone()),
                    };
                    ctx.notes.push(format!("{id}\u{1F}{fb}"));
                    let k = ctx.notes.len() - 1;
                    out.push(NOTEREF_START);
                    out_map.push(at);
                    out.push(mark_idx_char(k));
                    out_map.push(at);
                    ctx.img_sizes.push(css_decl.img_size());
                    out.push(IMG_MARK);
                    out_map.push(at);
                    out.push(NOTEREF_END);
                    out_map.push(at);
                }
                continue;
            }
            ctx.img_sizes.push(css_decl.img_size());
            out.push(IMG_MARK);
            out_map.push(at);
            continue;
        }

        if name == "br" {
            out.push(BR_MARK);
            out_map.push(at);
            continue;
        }

        if name == "hr" {
            out.push(PARA_MARK);
            out_map.push(at);
            out.push(HR_MARK);
            out_map.push(at);
            out.push(PARA_MARK);
            out_map.push(at);
            continue;
        }

        if PARAGRAPH_TAGS.contains(&name.as_str()) {
            if closing {
                out.push(PARA_MARK);
                out_map.push(at);
                style_close(&mut style_stack, &name, at, out, out_map);
            } else {
                if !selfclose {
                    style_open(&mut style_stack, &name, token, &css_decl, at, out, out_map);
                }
                out.push(PARA_MARK);
                out_map.push(at);
            }
            continue;
        }

        if BLOCK_TAGS.contains(&name.as_str()) && (closing || selfclose) {
            out.push(BR_BLOCK_MARK);
            out_map.push(at);
            if closing {
                style_close(&mut style_stack, &name, at, out, out_map);
            }
            continue;
        }

        if closing {
            style_close(&mut style_stack, &name, at, out, out_map);
        } else {
            style_open(&mut style_stack, &name, token, &css_decl, at, out, out_map);
        }
    }
}

fn style_open(
    stack: &mut Vec<(String, Vec<&'static str>)>,
    name: &str,
    token: &[char],
    css_decl: &css::Decl,
    at: u32,
    out: &mut Vec<char>,
    out_map: &mut Vec<u32>,
) {
    if VOID_TAGS.contains(&name) {
        return;
    }
    let mut end = token.len();
    while end > 0 && token[end - 1].is_whitespace() {
        end -= 1;
    }
    if end >= 2 && token[end - 1] == '>' && token[end - 2] == '/' {
        return;
    }
    let styles = tag_styles(name, token, css_decl);
    if styles.is_empty() {
        return;
    }
    for &st in &styles {
        out.push(so_open_char(st));
        out_map.push(at);
    }
    stack.push((name.to_string(), styles));
}

fn style_close(
    stack: &mut Vec<(String, Vec<&'static str>)>,
    name: &str,
    at: u32,
    out: &mut Vec<char>,
    out_map: &mut Vec<u32>,
) {
    for k in (0..stack.len()).rev() {
        if stack[k].0 == name {
            for (_t, styles) in stack[k..].iter().rev() {
                for &st in styles {
                    out.push(so_close_char(st));
                    out_map.push(at);
                }
            }
            stack.truncate(k);
            return;
        }
    }
}

/// 按 HTML 规则折叠源码排版空白，并归一化换行标记。
pub fn normalize_breaks(text: &[char], mapping: &[u32]) -> (Vec<char>, Vec<u32>) {
    let n = text.len();
    let mut out: Vec<char> = Vec::with_capacity(n);
    let mut out_map: Vec<u32> = Vec::with_capacity(n);
    let mut pos = 0usize;
    #[derive(PartialEq, Clone, Copy)]
    enum Pending {
        None,
        Space,
        Break,
    }
    let mut pending = Pending::None;
    let mut pend_src = 0u32;
    let mut pend_paras = 0usize;
    let mut pend_brs = 0usize;
    // 是否已输出过正文文本：还没有时处于「章首」，
    // 段落标记产生的间隔不计换行，只保留 <br> 的换行（章首空段留白不能被吞）。
    let mut saw_text = false;

    fn emit_break(
        out: &mut Vec<char>,
        out_map: &mut Vec<u32>,
        src: u32,
        leading: bool,
        pend_paras: usize,
        pend_brs: usize,
    ) {
        while matches!(out.last(), Some(' ') | Some('\t')) {
            out.pop();
            out_map.pop();
        }
        // 换行数按 HTML 语义：
        // - 章首（前面还没有正文）：只有 <br> 产生换行，段落间隔不算；
        // - 段界（闭+开 至少成对出现）：1 个段落间隔（2 个换行），每个 <br> 再 +1；
        // - 其余（段内 / 单个段落标记）：每个 <br> 1 个换行，至少 1。
        let want = if leading {
            pend_brs
        } else if pend_paras >= 2 {
            (1 + pend_brs).max(2)
        } else {
            pend_brs.max(1)
        };
        let mut have = 0usize;
        let mut k = out.len();
        while k > 0 {
            let c = out[k - 1];
            if c == '\n' || c == SOFT_BREAK {
                have += 1;
                k -= 1;
            } else {
                break;
            }
        }
        for _ in 0..want.saturating_sub(have) {
            out.push(if want == 1 { SOFT_BREAK } else { '\n' });
            out_map.push(src);
        }
    }

    while pos < n {
        let ch = text[pos];
        if ch == BR_BLOCK_MARK {
            // 块级闭合断行：章首（还没有正文文本）时是 head/body 等结构噪声，直接消费掉；
            // 正文中等价一个 <br>。
            if saw_text {
                if pending != Pending::Break {
                    pending = Pending::Break;
                    pend_paras = 0;
                    pend_brs = 0;
                }
                pend_brs += 1;
                pend_src = mapping[pos];
            }
            pos += 1;
            continue;
        }
        if ch == PARA_MARK || ch == BR_MARK {
            if pending != Pending::Break {
                pending = Pending::Break;
                pend_paras = 0;
                pend_brs = 0;
            }
            if ch == PARA_MARK {
                pend_paras += 1;
            } else {
                pend_brs += 1;
            }
            pend_src = mapping[pos];
            pos += 1;
            continue;
        }
        if ch == ' ' || ch == '\t' || ch == '\r' || ch == '\n' {
            let mut end = pos + 1;
            while end < n && matches!(text[end], ' ' | '\t' | '\r' | '\n') {
                end += 1;
            }
            if pending == Pending::None {
                pending = Pending::Space;
            }
            pend_src = mapping[pos];
            pos = end;
            continue;
        }
        // 普通文本
        let end = text[pos..]
            .iter()
            .position(|&c| c == PARA_MARK || c == BR_MARK || matches!(c, ' ' | '\t' | '\r' | '\n'))
            .map(|p| p + pos)
            .unwrap_or(n);
        match pending {
            Pending::None => {}
            Pending::Space => {
                out.push(' ');
                out_map.push(pend_src);
            }
            Pending::Break => {
                emit_break(&mut out, &mut out_map, pend_src, !saw_text, pend_paras, pend_brs);
            }
        }
        pending = Pending::None;
        out.extend_from_slice(&text[pos..end]);
        out_map.extend_from_slice(&mapping[pos..end]);
        saw_text = true;
        pos = end;
    }
    match pending {
        Pending::None => {}
        Pending::Space => {
            out.push(' ');
            out_map.push(pend_src);
        }
        Pending::Break => {
            emit_break(&mut out, &mut out_map, pend_src, !saw_text, pend_paras, pend_brs);
        }
    }

    // 前导只裁空白：换行归一化后章首不再有段落间隔换行，剩下的是
    // <br> / 空段落产生的正文留白，必须保留（之前全裁导致多组 br 归零）。
    let mut s = 0usize;
    let mut e = out.len();
    while s < e && matches!(out[s], ' ' | '\t') {
        s += 1;
    }
    while e > s && matches!(out[e - 1], ' ' | '\t' | '\n' | SOFT_BREAK) {
        e -= 1;
    }
    (out[s..e].to_vec(), out_map[s..e].to_vec())
}

/// 非空行首行缩进 `indent` 个全角空格（0 表示不缩进）；
/// 软换行的续行、独占一行的图片/分隔线不缩进。
pub fn indent_lines(raw: &[char], raw_map: &[u32], indent: usize) -> (Vec<char>, Vec<u32>) {
    let mut display: Vec<char> = Vec::with_capacity(raw.len() + 64);
    let mut mapping: Vec<u32> = Vec::with_capacity(raw.len() + 64);
    let n = raw.len();
    let mut cursor = 0usize;
    let mut soft_before = false;

    while cursor <= n {
        let line_end = raw[cursor..]
            .iter()
            .position(|&c| c == '\n' || c == SOFT_BREAK)
            .map(|p| p + cursor)
            .unwrap_or(n);
        let line = &raw[cursor..line_end];
        let line_map = &raw_map[cursor..line_end];
        let sep = if line_end < n { Some(raw[line_end]) } else { None };

        let mut k = 0usize;
        while k < line.len() && matches!(line[k], ' ' | '\t' | '\u{3000}') {
            k += 1;
        }
        let stripped = &line[k..];
        if stripped.is_empty() {
            // 空行
        } else {
            let lead = if k < line_map.len() {
                line_map[k]
            } else if !line_map.is_empty() {
                line_map[0]
            } else {
                0
            };
            let is_img = stripped.len() == 1 && stripped[0] == IMG_MARK;
            let is_hr = stripped.len() == 1 && stripped[0] == HR_MARK;
            let add_indent = !soft_before && !is_img && !is_hr;
            if add_indent {
                for _ in 0..indent {
                    display.push('\u{3000}');
                    mapping.push(lead);
                }
            }
            display.extend_from_slice(stripped);
            mapping.extend_from_slice(&line_map[k..]);
        }

        if let Some(sep) = sep {
            display.push('\n');
            let end = line_end;
            if end < raw_map.len() {
                mapping.push(raw_map[end]);
            } else if !line_map.is_empty() {
                mapping.push(line_map[line_map.len() - 1]);
            } else {
                mapping.push(*raw_map.last().unwrap_or(&0));
            }
            soft_before = sep == SOFT_BREAK;
            cursor = line_end + 1;
            continue;
        }
        break;
    }
    (display, mapping)
}