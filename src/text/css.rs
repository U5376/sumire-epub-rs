//! 轻量 CSS 子集：选择器匹配 + 少量可映射到现有样式词表的声明。
//!
//! 对齐参考实现的最小口径：不做盒模型 / flex / 定位，只解析
//! 「字重 / 字形 / 装饰 / 隐藏」这几类能直接落到 `bold/italic/underline/strike/emph`
//! 词表上的声明，其余属性一律忽略。

use std::cmp::Ordering;

/// 一组声明解析结果：`None` 表示该属性未出现（继承上一层的结果）。
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Decl {
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
    pub strike: Option<bool>,
    pub emph: Option<bool>,
    pub hide: Option<bool>,
    pub width: Option<Len>,
    pub height: Option<Len>,
    pub max_w: Option<Len>,
    pub max_h: Option<Len>,
}

/// CSS 长度：图片尺寸只认这几种最常用的写法。
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Len {
    Auto,
    Px(f32),
    Em(f32),
    Pct(f32),
}

/// 一张图的尺寸约束（`width` / `height` / `max-width` / `max-height`）。
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct ImgSize {
    pub width: Option<Len>,
    pub height: Option<Len>,
    pub max_w: Option<Len>,
    pub max_h: Option<Len>,
}

impl ImgSize {
    pub fn is_empty(&self) -> bool {
        self.width.is_none()
            && self.height.is_none()
            && self.max_w.is_none()
            && self.max_h.is_none()
    }
}

impl Decl {
    pub fn is_empty(&self) -> bool {
        self.bold.is_none()
            && self.italic.is_none()
            && self.underline.is_none()
            && self.strike.is_none()
            && self.emph.is_none()
            && self.hide.is_none()
            && self.img_size().is_empty()
    }

    /// 本元素声明的图片尺寸约束。
    pub fn img_size(&self) -> ImgSize {
        ImgSize {
            width: self.width,
            height: self.height,
            max_w: self.max_w,
            max_h: self.max_h,
        }
    }

    /// 只合并尺寸声明：`width/height/max-*` 不继承，行内 style 仍优先级最高。
    pub fn merge_sizes(&mut self, other: &Decl) {
        for (dst, src) in [
            (&mut self.width, other.width),
            (&mut self.height, other.height),
            (&mut self.max_w, other.max_w),
            (&mut self.max_h, other.max_h),
        ] {
            if src.is_some() {
                *dst = src;
            }
        }
    }

    /// 用更内层的声明覆盖当前结果（内联 style 最后 merge，优先级最高）。
    pub fn merge(&mut self, other: &Decl) {
        for (dst, src) in [
            (&mut self.bold, other.bold),
            (&mut self.italic, other.italic),
            (&mut self.underline, other.underline),
            (&mut self.strike, other.strike),
            (&mut self.emph, other.emph),
            (&mut self.hide, other.hide),
        ] {
            if src.is_some() {
                *dst = src;
            }
        }
        self.merge_sizes(other);
    }

    /// 把声明叠加到样式词表上（`Some(true)` 添加，`Some(false)` 移除）。
    pub fn apply(&self, styles: &mut Vec<&'static str>) {
        fn set(styles: &mut Vec<&'static str>, name: &'static str, v: Option<bool>) {
            match v {
                Some(true) => {
                    if !styles.contains(&name) {
                        styles.push(name);
                    }
                }
                Some(false) => styles.retain(|s| *s != name),
                None => {}
            }
        }
        set(styles, "bold", self.bold);
        set(styles, "italic", self.italic);
        set(styles, "underline", self.underline);
        set(styles, "strike", self.strike);
        set(styles, "emph", self.emph);
    }

    pub fn hidden(&self) -> bool {
        self.hide == Some(true)
    }
}

/// 元素快照（供选择器匹配祖先链用）。
#[derive(Clone, Debug, Default)]
pub struct Elem {
    pub tag: String,
    pub id: String,
    pub classes: Vec<String>,
}

/// 单个复合选择器（`p.note#x`）。
#[derive(Clone, Debug, Default)]
struct Part {
    tag: Option<String>,
    id: Option<String>,
    classes: Vec<String>,
}

/// 后代组合选择器（`div > p` / `div p` 一并按后代处理）。
#[derive(Clone, Debug, Default)]
struct Selector {
    parts: Vec<Part>,
    /// 特异性 (id, class, tag)。
    spec: (u16, u16, u16),
}

struct Rule {
    selectors: Vec<Selector>,
    decl: Decl,
}

#[derive(Default)]
pub struct StyleSheet {
    rules: Vec<Rule>,
}

impl StyleSheet {
    pub fn parse(css: &str) -> StyleSheet {
        let mut rules = Vec::new();
        parse_into(css, &mut rules);
        StyleSheet { rules }
    }

    /// 按级联顺序（特异性 → 出现顺序）合并命中声明。`chain` 由外到内，末尾是当前元素。
    pub fn resolve(&self, chain: &[&Elem]) -> Decl {
        let mut hits: Vec<(usize, (u16, u16, u16))> = Vec::new();
        for (idx, rule) in self.rules.iter().enumerate() {
            let best = rule
                .selectors
                .iter()
                .filter(|s| matches_selector(s, chain))
                .map(|s| s.spec)
                .max();
            if let Some(spec) = best {
                hits.push((idx, spec));
            }
        }
        hits.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)).then(Ordering::Equal));
        let mut decl = Decl::default();
        for (idx, _) in hits {
            decl.merge(&self.rules[idx].decl);
        }
        decl
    }
}

/// 解析一段声明文本（用于 `style="..."` 内联属性）。
pub fn parse_decl_text(text: &str) -> Decl {
    parse_decls(text)
}

/// 抽出源码里所有 `<style>` 块的正文（不含标签本身）。
pub fn inline_css(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let mut out = String::new();
    let mut i = 0usize;
    while i < n {
        if chars[i] != '<' {
            i += 1;
            continue;
        }
        if tag_name_at(&chars, i).as_deref() != Some("style") {
            i += 1;
            continue;
        }
        let Some(open_end) = find_char(&chars, i, '>') else {
            break;
        };
        let close = find_tag(&chars, open_end + 1, "style").unwrap_or(n);
        let body: String = chars[open_end + 1..close].iter().collect();
        out.push_str(&body);
        out.push('\n');
        i = find_char(&chars, close, '>').map(|e| e + 1).unwrap_or(n);
    }
    out
}

/// 抽出源码里 `<link rel="stylesheet" href="...">` 的目标路径。
pub fn linked_sheets(source: &str) -> Vec<String> {
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < n {
        if chars[i] != '<' {
            i += 1;
            continue;
        }
        if tag_name_at(&chars, i).as_deref() != Some("link") {
            i += 1;
            continue;
        }
        let Some(end) = find_char(&chars, i, '>') else {
            break;
        };
        let token = &chars[i..=end];
        let rel = attr_of(token, "rel").unwrap_or_default().to_lowercase();
        if let Some(href) = attr_of(token, "href") {
            let href = href.trim().to_string();
            if !href.is_empty() && (rel.contains("stylesheet") || href.to_lowercase().ends_with(".css"))
            {
                out.push(href);
            }
        }
        i = end + 1;
    }
    out
}

fn tag_name_at(chars: &[char], at: usize) -> Option<String> {
    let n = chars.len();
    let mut i = at + 1;
    if i < n && chars[i] == '/' {
        i += 1;
    }
    while i < n && chars[i].is_whitespace() {
        i += 1;
    }
    if i >= n || !chars[i].is_ascii_alphabetic() {
        return None;
    }
    let start = i;
    while i < n && (chars[i].is_alphanumeric() || chars[i] == '-') {
        i += 1;
    }
    Some(chars[start..i].iter().map(|c| c.to_ascii_lowercase()).collect())
}

fn find_char(chars: &[char], from: usize, target: char) -> Option<usize> {
    chars[from.min(chars.len())..]
        .iter()
        .position(|&c| c == target)
        .map(|p| p + from)
}

/// 找闭合标签 `</name ...>`。
fn find_tag(chars: &[char], from: usize, name: &str) -> Option<usize> {
    let n = chars.len();
    let mut i = from;
    while i < n {
        if chars[i] != '<' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        if j >= n || chars[j] != '/' {
            i += 1;
            continue;
        }
        j += 1;
        let start = j;
        while j < n && chars[j].is_alphanumeric() {
            j += 1;
        }
        let got: String = chars[start..j].iter().map(|c| c.to_ascii_lowercase()).collect();
        if got == name {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn attr_of(token: &[char], name: &str) -> Option<String> {
    let n = token.len();
    let want: Vec<char> = name.chars().collect();
    let mut i = 0usize;
    while i + want.len() <= n {
        let boundary = i == 0 || token[i - 1].is_whitespace() || token[i - 1] == '<';
        if boundary {
            let head: String = token[i..i + want.len()].iter().map(|c| c.to_ascii_lowercase()).collect();
            if head == name {
                let mut j = i + want.len();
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

fn parse_into(css: &str, rules: &mut Vec<Rule>) {
    let chars: Vec<char> = css.chars().collect();
    let n = chars.len();
    let mut prelude = String::new();
    let mut i = 0usize;
    while i < n {
        match chars[i] {
            '{' => {
                let sel_text = prelude.trim().to_string();
                prelude.clear();
                let start = i + 1;
                let mut depth = 1usize;
                let mut j = start;
                while j < n {
                    if chars[j] == '{' {
                        depth += 1;
                    } else if chars[j] == '}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    j += 1;
                }
                let body: String = chars[start..j.min(n)].iter().collect();
                if sel_text.starts_with('@') {
                    // @media / @supports：内部规则照样展开；@font-face 等其余 at-rule 跳过。
                    let head = sel_text.to_lowercase();
                    if head.starts_with("@media") || head.starts_with("@supports") {
                        parse_into(&body, rules);
                    }
                } else if !sel_text.is_empty() {
                    let decl = parse_decls(&body);
                    if !decl.is_empty() {
                        for sel in sel_text.split(',') {
                            if let Some(s) = parse_selector(sel) {
                                rules.push(Rule { selectors: vec![s], decl });
                            }
                        }
                    }
                }
                i = j + 1;
            }
            ';' | '}' => {
                prelude.clear();
                i += 1;
            }
            c => {
                prelude.push(c);
                i += 1;
            }
        }
    }
}

fn parse_decls(text: &str) -> Decl {
    let mut decl = Decl::default();
    let text = strip_comments(text);
    for part in text.split(';') {
        let Some((prop, val)) = part.split_once(':') else {
            continue;
        };
        let prop = prop.trim().to_lowercase();
        let val = val.trim().to_lowercase();
        if prop.is_empty() || val.is_empty() {
            continue;
        }
        match prop.as_str() {
            "font-weight" => decl.bold = Some(is_bold_weight(&val)),
            "font-style" => decl.italic = Some(val.contains("italic") || val.contains("oblique")),
            "font" => {
                if val.contains("italic") || val.contains("oblique") {
                    decl.italic = Some(true);
                }
                if val.split_whitespace().any(is_bold_weight) {
                    decl.bold = Some(true);
                }
            }
            "text-decoration" | "text-decoration-line" => {
                decl.underline = Some(val.contains("underline"));
                decl.strike = Some(val.contains("line-through"));
            }
            "display" => decl.hide = Some(val == "none"),
            "width" => decl.width = Some(parse_len(&val)),
            "height" => decl.height = Some(parse_len(&val)),
            "max-width" => decl.max_w = Some(parse_len(&val)),
            "max-height" => decl.max_h = Some(parse_len(&val)),
            "visibility" => {
                if val == "hidden" || val == "collapse" {
                    decl.hide = Some(true);
                } else if val == "visible" {
                    decl.hide = Some(false);
                }
            }
            _ => {}
        }
    }
    decl
}

/// 解析长度值：`auto` / `px` / `em` / `%`，另兼容 `pt/cm/mm/in` 这些排版常用单位。
/// 无法识别的写法按 `Auto` 处理（当作未指定，交回默认的适配规则）。
fn parse_len(val: &str) -> Len {
    let v = val.trim().to_lowercase();
    if v == "auto" || v.is_empty() {
        return Len::Auto;
    }
    let num: String = v
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+')
        .collect();
    let Ok(n) = num.parse::<f32>() else {
        return Len::Auto;
    };
    let unit = v[num.len()..].trim();
    match unit {
        "%" => Len::Pct(n / 100.0),
        "em" | "rem" => Len::Em(n),
        "" | "px" => Len::Px(n),
        // 视口单位按「正文宽 / 一页可用高」的比例折算（排版里两者近似同一视口）。
        "vw" | "vh" => Len::Pct(n / 100.0),
        // 1in = 96px，1pt = 1/72in，1pc = 12pt，1cm = 96/2.54px，1mm = 1/10cm。
        "pt" => Len::Px(n * 96.0 / 72.0),
        "pc" => Len::Px(n * 16.0),
        "in" => Len::Px(n * 96.0),
        "cm" => Len::Px(n * 96.0 / 2.54),
        "mm" => Len::Px(n * 96.0 / 25.4),
        _ => Len::Auto,
    }
}

fn is_bold_weight(val: &str) -> bool {
    if val.contains("bold") {
        return true;
    }
    let digits: String = val.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<u32>().map(|w| w >= 600).unwrap_or(false)
}

fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("/*") {
        out.push_str(&rest[..start]);
        match rest[start + 2..].find("*/") {
            Some(end) => rest = &rest[start + 2 + end + 2..],
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

fn parse_selector(text: &str) -> Option<Selector> {
    let mut parts: Vec<Part> = Vec::new();
    let mut cur = Part::default();
    let mut buf = String::new();
    let mut mode = 0u8; // 0 无 / 1 类 / 2 id / 3 标签

    fn flush(cur: &mut Part, buf: &mut String, mode: u8) {
        if buf.is_empty() {
            return;
        }
        match mode {
            1 => cur.classes.push(buf.clone()),
            2 => cur.id = Some(buf.clone()),
            _ => cur.tag = Some(buf.clone()),
        }
        buf.clear();
    }

    fn has_pending(cur: &Part) -> bool {
        cur.tag.is_some() || cur.id.is_some() || !cur.classes.is_empty()
    }

    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    while i < n {
        let c = chars[i];
        match c {
            '.' | '#' => {
                // 同一复合选择器内继续累积（`p.note` 仍是一个 Part）。
                flush(&mut cur, &mut buf, mode);
                mode = if c == '.' { 1 } else { 2 };
                i += 1;
            }
            ':' => {
                // 伪类 / 伪元素：忽略（含 `(...)` 参数）。
                flush(&mut cur, &mut buf, mode);
                i += 1;
                while i < n && chars[i] == ':' {
                    i += 1;
                }
                while i < n && (chars[i].is_alphanumeric() || chars[i] == '-' || chars[i] == '_') {
                    i += 1;
                }
                if i < n && chars[i] == '(' {
                    let mut depth = 1usize;
                    i += 1;
                    while i < n && depth > 0 {
                        if chars[i] == '(' {
                            depth += 1;
                        } else if chars[i] == ')' {
                            depth -= 1;
                        }
                        i += 1;
                    }
                }
            }
            '[' => {
                // 属性选择器：忽略。
                flush(&mut cur, &mut buf, mode);
                while i < n && chars[i] != ']' {
                    i += 1;
                }
                i += 1;
            }
            '*' => {
                flush(&mut cur, &mut buf, mode);
                i += 1;
            }
            ' ' | '\t' | '\r' | '\n' | '>' | '+' | '~' => {
                flush(&mut cur, &mut buf, mode);
                if has_pending(&cur) {
                    parts.push(std::mem::take(&mut cur));
                }
                mode = 0;
                i += 1;
            }
            _ => {
                if mode == 0 {
                    mode = 3;
                }
                buf.push(c.to_ascii_lowercase());
                i += 1;
            }
        }
    }
    flush(&mut cur, &mut buf, mode);
    if has_pending(&cur) {
        parts.push(cur);
    }
    if parts.is_empty() {
        return None;
    }
    let spec = (
        parts.iter().filter(|p| p.id.is_some()).count() as u16,
        parts.iter().map(|p| p.classes.len()).sum::<usize>() as u16,
        parts.iter().filter(|p| p.tag.is_some()).count() as u16,
    );
    Some(Selector { parts, spec })
}

fn part_matches(part: &Part, el: &Elem) -> bool {
    if let Some(tag) = &part.tag {
        if *tag != el.tag {
            return false;
        }
    }
    if let Some(id) = &part.id {
        if *id != el.id {
            return false;
        }
    }
    part.classes.iter().all(|c| el.classes.contains(c))
}

/// 从右往左匹配：最右侧复合选择器必须命中当前元素，其余逐级向上找祖先。
fn matches_selector(sel: &Selector, chain: &[&Elem]) -> bool {
    let mut ci = chain.len() as isize - 1;
    for part in sel.parts.iter().rev() {
        let mut found = false;
        while ci >= 0 {
            if part_matches(part, chain[ci as usize]) {
                found = true;
                ci -= 1;
                break;
            }
            ci -= 1;
        }
        if !found {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn el(tag: &str, id: &str, classes: &[&str]) -> Elem {
        Elem {
            tag: tag.to_string(),
            id: id.to_string(),
            classes: classes.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn class_and_tag_rules() {
        let css = StyleSheet::parse("p { font-weight: bold } .x { font-style: italic }");
        let p = el("p", "", &["x"]);
        let d = css.resolve(&[&p]);
        assert_eq!(d.bold, Some(true));
        assert_eq!(d.italic, Some(true));
    }

    #[test]
    fn specificity_order() {
        let css = StyleSheet::parse(".x { font-weight: bold } #a { font-weight: normal }");
        let p = el("p", "a", &["x"]);
        assert_eq!(css.resolve(&[&p]).bold, Some(false));
    }

    #[test]
    fn later_rule_wins() {
        let css = StyleSheet::parse(".x { font-style: italic } .x { font-style: normal }");
        let p = el("span", "", &["x"]);
        assert_eq!(css.resolve(&[&p]).italic, Some(false));
    }

    #[test]
    fn descendant_selector() {
        let css = StyleSheet::parse("div p { text-decoration: underline }");
        let div = el("div", "", &[]);
        let p = el("p", "", &[]);
        let sec = el("section", "", &[]);
        assert_eq!(css.resolve(&[&div, &p]).underline, Some(true));
        assert_eq!(css.resolve(&[&sec, &p]).underline, None);
    }

    #[test]
    fn hidden_and_media() {
        let css = StyleSheet::parse("@media screen { .h { display: none } }");
        let h = el("span", "", &["h"]);
        let s = el("span", "", &[]);
        assert!(css.resolve(&[&h]).hidden());
        assert!(!css.resolve(&[&s]).hidden());
    }

    #[test]
    fn pseudo_and_attr_ignored() {
        // 伪类 / 属性选择器不参与匹配，退化成纯标签选择器；@font-face 整块跳过。
        let css = StyleSheet::parse("p:hover { font-weight: bold } @font-face { src: url(x.woff) }");
        let p = el("p", "", &[]);
        let d = css.resolve(&[&p]);
        assert_eq!(d.bold, Some(true));
        assert!(css.resolve(&[&el("span", "", &[])]).bold.is_none());
    }

    #[test]
    fn compound_selector() {
        let css = StyleSheet::parse("p.note { font-style: italic } .note { font-weight: bold }");
        let p = el("p", "", &["note"]);
        let d = css.resolve(&[&p]);
        assert_eq!(d.italic, Some(true));
        assert_eq!(d.bold, Some(true));
        let span = el("span", "", &["note"]);
        assert_eq!(css.resolve(&[&span]).italic, None);
    }

    #[test]
    fn inline_decl() {
        let d = parse_decl_text("font: italic 700 12px serif; display:none");
        assert_eq!(d.italic, Some(true));
        assert_eq!(d.bold, Some(true));
        assert!(d.hidden());
        assert_eq!(parse_decl_text("font-weight: 500").bold, Some(false));
    }

    #[test]
    fn decl_applies_to_words() {
        let mut styles = vec!["italic"];
        let d = parse_decl_text("font-weight: bold; font-style: normal");
        d.apply(&mut styles);
        assert_eq!(styles, vec!["bold"]);
    }

    #[test]
    fn inline_and_linked() {
        let html = r#"<head><style>p { text-decoration: underline }</style>
<link rel="stylesheet" href="style.css"/></head>"#;
        assert!(inline_css(html).contains("text-decoration"));
        assert_eq!(linked_sheets(html), vec!["style.css".to_string()]);
    }

    #[test]
    fn pipeline_applies_stylesheet() {
        // 端到端：`<style>` 块里的规则要真的作用到正文（隐藏子树 + 加粗区间）。
        let html = r#"<html><body>
<style>.hide { display: none } .b { font-weight: bold }</style>
<p>可见</p><div class="hide"><p>隐藏段落</p></div><p class="b">加粗</p></body></html>"#;
        let view = crate::text::build_reader_view(html);
        assert!(!view.text_string().contains('隐'));
        assert!(view.styles.iter().any(|(_, _, s)| s.contains("bold")));
    }
}