//! 样式度量与宽度缓存（1:1 移植 `reader_view.py` 的 `StyleMetrics`）。
//!
//! 宽度缓存挂在度量对象上（而不是排版引擎上）：引擎会随阅读窗重建，
//! 缓存放这里才能跨窗口/跨章复用。

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;

use crate::text::{is_wide, is_zero_w};

// 章节预载线程会和 UI 线程共用同一份 StyleMap / Layout（排版结果直接跨线程交回），
// 所有量宽 / 墨迹缓存必须是线程安全的。量宽闭包与缓存一起做成 Send + Sync。
pub type MeasureFn = Box<dyn Fn(&str) -> f32 + Send + Sync>;
/// 按字符串量取字形墨迹 (上缘, 下缘)（相对基线，均为正值）。
pub type InkFn = Box<dyn Fn(&str) -> (f32, f32) + Send + Sync>;
/// 按单字量取字形墨迹横向范围 (左缘, 右缘)（相对字身原点）。
pub type InkXFn = Box<dyn Fn(char) -> (f32, f32) + Send + Sync>;

/// 样式名 -> 度量。引擎与版面共享同一份（宽度缓存跨章/跨窗口复用）。
pub type StyleMap = HashMap<String, StyleMetrics>;

/// 一种样式（正文/粗体/注音）的度量。
pub struct StyleMetrics {
    /// 该样式的字号（逻辑像素），用于按 em 估算字形实际占位高度。
    pub px: f32,
    pub ascent: f32,
    pub descent: f32,
    pub linespace: f32,
    /// 字形墨迹上缘（基线之上，正值）。字身 ascent 通常比墨迹高出 20%~25%，
    /// 注音带按墨迹排才不会在注音与正文之间空出半行。
    pub ink_ascent: f32,
    /// 字形墨迹下缘（基线之下，正值）。
    pub ink_descent: f32,
    measure_fn: MeasureFn,
    /// 按实际字符串量墨迹（渲染端提供；缺失时退回采样的 ink_ascent / ink_descent）。
    ink_fn: Option<InkFn>,
    ink_cache: Mutex<HashMap<String, (f32, f32)>>,
    /// 按单字量墨迹横向范围（渲染端提供；缺失时退回整格字身）。
    ink_x_fn: Option<InkXFn>,
    ink_x_cache: Mutex<HashMap<char, (f32, f32)>>,
    pub char_w: Mutex<HashMap<char, f32>>,
    pub str_w: Mutex<HashMap<String, f32>>,
    /// 全角字宽一致性探测结果（预填缓存用；Rust 端当前按需量宽，保留字段供后续加速）。
    #[allow(dead_code)]
    wide_ok: Mutex<Option<bool>>,
    #[allow(dead_code)]
    wide_w: Mutex<f32>,
}

impl StyleMetrics {
    pub fn new(
        px: f32,
        ascent: f32,
        descent: f32,
        linespace: f32,
        measure: impl Fn(&str) -> f32 + Send + Sync + 'static,
    ) -> Self {
        StyleMetrics {
            px,
            ascent,
            descent,
            linespace,
            ink_ascent: ascent,
            ink_descent: descent,
            measure_fn: Box::new(measure),
            ink_fn: None,
            ink_cache: Mutex::new(HashMap::new()),
            ink_x_fn: None,
            ink_x_cache: Mutex::new(HashMap::new()),
            char_w: Mutex::new(HashMap::new()),
            str_w: Mutex::new(HashMap::new()),
            wide_ok: Mutex::new(None),
            wide_w: Mutex::new(0.0),
        }
    }

    /// 写入实测字形墨迹高度（渲染端按字体 outline 采样得到）。
    pub fn set_ink(&mut self, ascent: f32, descent: f32) {
        if ascent > 0.0 {
            self.ink_ascent = ascent;
        }
        if descent > 0.0 {
            self.ink_descent = descent;
        }
    }

    /// 写入「按字符串量墨迹」的实现（渲染端持有字体，排版端只能通过这个闭包问）。
    pub fn set_ink_fn(&mut self, f: impl Fn(&str) -> (f32, f32) + Send + Sync + 'static) {
        self.ink_fn = Some(Box::new(f));
        self.ink_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// 该字符串的实际墨迹 (上缘, 下缘)；量不出字形时退回采样值。
    ///
    /// 采样值是固定字集的最大值，逐串用实际字形量才能让注音与底字的
    /// 视觉间距处处一致（否则有的行偏松、有的行偏紧）。
    pub fn string_ink(&self, text: &str) -> (f32, f32) {
        if text.is_empty() {
            return (self.ink_ascent, self.ink_descent);
        }
        if let Some(v) = self.ink_cache.lock().unwrap_or_else(|e| e.into_inner()).get(text).copied() {
            return v;
        }
        let f = match &self.ink_fn {
            Some(f) => f,
            None => return (self.ink_ascent, self.ink_descent),
        };
        let (a, d) = f(text);
        let v = if a <= 0.0 && d <= 0.0 {
            (self.ink_ascent, self.ink_descent)
        } else {
            (if a > 0.0 { a } else { self.ink_ascent }, d)
        };
        self.ink_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(text.to_string(), v);
        v
    }

    /// 写入「按单字量墨迹横向范围」的实现（渲染端持有字体，排版端只能通过这个闭包问）。
    pub fn set_ink_x_fn(&mut self, f: impl Fn(char) -> (f32, f32) + Send + Sync + 'static) {
        self.ink_x_fn = Some(Box::new(f));
        self.ink_x_cache.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// 单字墨迹的横向范围 (左缘, 右缘)，相对字身原点。
    ///
    /// 全角标点的墨迹只占字身一半（《（ 墨迹偏右、）》。墨迹偏左），排版要靠
    /// 实测值把行首的标点往左挂出半格，墨迹才与正文左缘对齐；行尾不挂，放不下的标点
    /// 整字落到下一行。量不出字形（或渲染端没给实现）时退回整格字身，挂出量为 0。
    pub fn char_ink_x(&self, ch: char) -> (f32, f32) {
        if let Some(v) = self.ink_x_cache.lock().unwrap_or_else(|e| e.into_inner()).get(&ch).copied() {
            return v;
        }
        let w = self.char_width(ch);
        let v = match &self.ink_x_fn {
            Some(f) => {
                let (l, r) = f(ch);
                if r <= l {
                    (0.0, w)
                } else {
                    (l, r)
                }
            }
            None => (0.0, w),
        };
        self.ink_x_cache.lock().unwrap_or_else(|e| e.into_inner()).insert(ch, v);
        v
    }

    /// 单字宽度（查缓存，缺失时量一次并填缓存；零宽字符直接给 0，不发起量宽）。
    pub fn char_width(&self, ch: char) -> f32 {
        if let Some(w) = self.char_w.lock().unwrap_or_else(|e| e.into_inner()).get(&ch).copied() {
            return w;
        }
        let w = if is_zero_w(ch) {
            0.0
        } else {
            self.raw_measure(&ch.to_string())
        };
        self.char_w.lock().unwrap_or_else(|e| e.into_inner()).insert(ch, w);
        w
    }

    /// 量取（样式, 文本）宽度：单字查缓存，多字在字符宽度齐全时直接求和，否则整串量并缓存。
    pub fn measure(&self, text: &str) -> f32 {
        if text.is_empty() {
            return 0.0;
        }
        let mut it = text.chars();
        let c0 = it.next().unwrap();
        if it.next().is_none() {
            return self.char_width(c0);
        }
        if let Some(w) = self.str_w.lock().unwrap_or_else(|e| e.into_inner()).get(text).copied() {
            return w;
        }
        let mut total = 0.0f32;
        let mut complete = true;
        {
            let cw = self.char_w.lock().unwrap_or_else(|e| e.into_inner());
            for ch in text.chars() {
                match cw.get(&ch) {
                    Some(w) => total += *w,
                    None => {
                        complete = false;
                        break;
                    }
                }
            }
        }
        if complete {
            self.store_str(text, total);
            return total;
        }
        let w = self.raw_measure(text);
        self.store_str(text, w);
        w
    }

    fn store_str(&self, text: &str, w: f32) {
        let mut sw = self.str_w.lock().unwrap_or_else(|e| e.into_inner());
        if sw.len() > 40000 {
            sw.clear();
        }
        sw.insert(text.to_string(), w);
    }

    fn raw_measure(&self, text: &str) -> f32 {
        (self.measure_fn)(text)
    }

    /// 批量预填字符宽度（移植 `prewarm_chars_iter` 的同步版）。
    ///
    /// 全角字符在 CJK 字体里 advance 恒为 1em，用一个代表值整批填，只对少量窄字符逐字实测；
    /// 再用第二个全角字符复核，比例字体（全角不等宽）就保守逐字量。
    #[allow(dead_code)]
    pub fn prewarm(&self, chars: impl IntoIterator<Item = char>) {
        let chars: Vec<char> = chars.into_iter().collect();
        let mut todo: Vec<char> = Vec::new();
        let mut seen: HashSet<char> = HashSet::new();
        {
            let cw = self.char_w.lock().unwrap_or_else(|e| e.into_inner());
            for &c in &chars {
                if cw.contains_key(&c) {
                    continue;
                }
                if seen.insert(c) {
                    todo.push(c);
                }
            }
        }
        if todo.is_empty() {
            return;
        }
        let mut zero = Vec::new();
        let mut wide = Vec::new();
        let mut narrow = Vec::new();
        for c in todo {
            if is_zero_w(c) {
                zero.push(c);
            } else if is_wide(c) {
                wide.push(c);
            } else {
                narrow.push(c);
            }
        }
        if !zero.is_empty() {
            let mut cw = self.char_w.lock().unwrap_or_else(|e| e.into_inner());
            for c in zero {
                cw.insert(c, 0.0);
            }
        }
        if !wide.is_empty() {
            match *self.wide_ok.lock().unwrap_or_else(|e| e.into_inner()) {
                Some(true) => {
                    let w0 = *self.wide_w.lock().unwrap_or_else(|e| e.into_inner());
                    let mut cw = self.char_w.lock().unwrap_or_else(|e| e.into_inner());
                    for c in wide {
                        cw.insert(c, w0);
                    }
                }
                Some(false) => {
                    for c in wide {
                        let w = self.raw_measure(&c.to_string());
                        self.char_w.lock().unwrap_or_else(|e| e.into_inner()).insert(c, w);
                    }
                }
                None => {
                    let mut wide = wide;
                    if wide.len() > 1 {
                        let mut cnt: HashMap<char, usize> = HashMap::new();
                        for &c in &chars {
                            *cnt.entry(c).or_insert(0) += 1;
                        }
                        wide.sort_by_key(|c| std::cmp::Reverse(cnt.get(c).copied().unwrap_or(0)));
                    }
                    let w0 = self.raw_measure(&wide[0].to_string());
                    let equal = if wide.len() > 1 {
                        (self.raw_measure(&wide[1].to_string()) - w0).abs() <= 0.5
                    } else {
                        true
                    };
                    if equal {
                        *self.wide_ok.lock().unwrap_or_else(|e| e.into_inner()) = Some(true);
                        *self.wide_w.lock().unwrap_or_else(|e| e.into_inner()) = w0;
                        let mut cw = self.char_w.lock().unwrap_or_else(|e| e.into_inner());
                        for c in &wide {
                            cw.insert(*c, w0);
                        }
                    } else {
                        *self.wide_ok.lock().unwrap_or_else(|e| e.into_inner()) = Some(false);
                        self.char_w.lock().unwrap_or_else(|e| e.into_inner()).insert(wide[0], w0);
                        for &c in &wide[1..] {
                            let w = self.raw_measure(&c.to_string());
                            self.char_w.lock().unwrap_or_else(|e| e.into_inner()).insert(c, w);
                        }
                    }
                }
            }
        }
        for c in narrow {
            let w = self.raw_measure(&c.to_string());
            self.char_w.lock().unwrap_or_else(|e| e.into_inner()).insert(c, w);
        }
    }
}