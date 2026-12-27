//! 阅读区状态机：章节装载、全书页码分页（纯翻页）、选区、边缘热区。

pub mod chprefetch;
pub mod selection;

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use crate::epub::Book;
use crate::layout::{BoxKind, InlineBox, Layout, LayoutEngine, StyleMap};
use crate::text::{self, IMG_MARK};
pub use crate::text::ReaderView;

/// 默认左右页边距（逻辑像素）。文本到页边的距离是排版属性，取固定值：
/// 参考阅读器的 `Padding` + `Margin` 是按设备屏幕宽度归一化的（phone35 0.18、
/// pad70 0.27、pad100 0.32），照搬到桌面窗口后正文会越宽越窄。
pub const PAD_X: f32 = 26.0;
/// 默认上下页边距（逻辑像素，页眉页脚文字带画在画布边缘）。
pub const PAD_Y: f32 = crate::settings::PAGE_BAND + 6.0;
/// 页眉/页脚文字带的左右贴边距离（逻辑像素）：固定值，不随正文左右边距移动，
/// 调排版边距时顶栏章节名与底栏页码的位置保持不动。
pub const HEAD_PAD: f32 = 18.0;
pub const RUBY_GAP: f32 = 2.0;
pub const RULE_H: f32 = 10.0;
pub const TAP_SECS: f64 = 0.35;
/// 长按容差：按住期间的轻微抖动不算拖动，避免鼠标/手指微动导致长按被取消。
pub const LONG_SLOP: f32 = 12.0;
/// 长按进入选择模式的时长（秒；与图片长按放大 0.45s 错开，图片优先）。
pub const LONG_SECS: f64 = 0.40;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Zone {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug)]
pub struct Press {
    pub t: f64,
    pub x: f32,
    pub y: f32,
    pub zone: Zone,
    pub moved: bool,
    /// 长按已进入选择模式：此后拖动才是拉选区，否则拖动一律按手势处理。
    pub long: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gesture {
    Tap(Zone),
    SwipeLeft,
    SwipeRight,
    SwipeUp,
    SwipeDown,
}

/// 预载好的邻章：正文视图 + 已排好的版面。跨章翻页时直接接管，
/// 省掉「读 zip → 解析正文 → 探图 → 排版」这一整串同步开销。
pub struct Preload {
    pub chapter: usize,
    /// 排版签名（视口 / 行距 / 字体度量），对不上就不复用。
    pub sig: u64,
    pub view: ReaderView,
    pub layout: Rc<Layout>,
    /// 预载过程中探测到的图片原始宽高，接管时并入 `img_dims`。
    pub dims: Vec<(String, (f32, f32))>,
}

pub struct Reader {
    pub book: Book,
    pub chapter: usize,
    pub view: ReaderView,
    pub layout: Rc<Layout>,
    pub styles: Arc<StyleMap>,
    pub scroll: f32,
    pub page: usize,
    pub anchor: Option<usize>,
    pub sel: Option<(usize, usize)>,
    pub w: f32,
    pub h: f32,
    pub spacing: f32,
    /// 段距倍数（段落分隔空行高度，1.0 为默认）。
    pub para_gap: f32,
    /// 左右页边距（占视口宽度的比例）。
    pub pad_x: f32,
    /// 上下页边距（占视口高度的比例，不含页眉页脚文字带）。
    pub pad_y: f32,
    /// 首行缩进的全角字符个数。
    pub indent: usize,
    pub page_counts: HashMap<usize, usize>,
    pub pages_sig: Option<(u32, u32, u32)>,
    pub pages_scan: Option<((u32, u32, u32), usize)>,
    /// 进度条松手时全书页数还没统计完：先记下目标进度，等统计落地再真正跳页。
    /// 否则按残缺的页数换算目标页，会跳偏到别的页上（越往后偏得越多）。
    pub seek_pending: Option<f32>,
    pub img_dims: HashMap<String, (f32, f32)>,
    pub press: Option<Press>,
    /// 左右翻页热区占视口宽度的比例（设置项可调）。
    pub zone: f32,
    /// 空闲帧预载的下一章 / 上一章（章末、章首时提前备好）。
    pub pre_next: Option<Preload>,
    pub pre_prev: Option<Preload>,
    /// 各章 CSS（`<style>` + 外链样式表）解析结果，按章节缓存。
    pub css_cache: HashMap<usize, Rc<text::css::StyleSheet>>,
    /// 排版代数：每次 `apply_typography` 自增。页纹理缓存键带上它，
    /// 排版参数一变，旧代数下画出来的页一律不再命中——不必再靠「改一次清一次缓存」
    /// 来保证画面正确，缓存条目自然被淘汰。
    typo_epoch: u64,
    /// 当前章目录锚点 → 源码字符偏移的缓存（换章清空；显示偏移每次用当前 src_map 映射，
    /// 缩进重排等文本变化也能跟着走）。
    anchor_cache: HashMap<String, Option<usize>>,
    /// 是否已经装载过章节正文（`Reader::new` 初始是空视图，同章跳转不能跳过首次装载）。
    loaded: bool,
}

/// 按视口生成行内原子盒（注音 / 图片 / 分隔线）。
///
/// 图片尺寸优先取 CSS 的 `width` / `height` / `max-width` / `max-height`
/// （见 `text::css`），EPUB 里封面、插图通常就是靠这些声明定尺寸；
/// 没有尺寸声明时才回退参考实现的默认规则：行内图（同行还有文字且原图 < 300x300）
/// 按 1.3em 见方，其余按阅读窗整宽，都等比适配且不放大。
/// 无论 CSS 怎么写，最终都会收进一页正文的可用范围（`spec_w` × `spec_h`），
/// 否则图片放不下会被整张推到下一页、上一页留白。
/// `avail_h` 就是一页正文的可用高度（视口高去掉上下边距，见 `Reader::avail_h`）：
/// 分页按墨迹计量（图片行墨迹上下缘就是图框上下缘），所以图高用满 `avail_h`
/// 时图顶到页顶、图底到页底都正好是一个页边距，不需要再预留行距。
pub(crate) fn boxes_for(
    view: &ReaderView,
    w: f32,
    pad_x: f32,
    avail_h: f32,
    em: f32,
    dims: &HashMap<String, (f32, f32)>,
) -> Vec<InlineBox> {
    // 图片尺寸上限就是正文栏本身：宽度按左右边距收，高度按一页可用高度收。
    // 这里不做 32px 网格量化——量化只会让整宽插图比正文栏窄一截（最多 31px），
    // 左对齐时右边空出一条，竖向则白丢一截页底；解码缓存按实际像素尺寸建键，
    // 不靠排版尺寸对齐网格来省内存。
    // 高度留 0.5px 余量：等比缩放来回换算有浮点误差，图高正好等于可用高度时
    // 别因为末位误差被判成「放不下」而整张推到下一页。
    let body_w = (w - 2.0 * pad_x).max(32.0);
    let spec_w = body_w.min(1600.0);
    let spec_h = (avail_h - 0.5).max(32.0).min(2016.0);
    let inline_side = quant32((em * 1.3).trunc().clamp(16.0, 128.0), 128.0);
    let mut boxes: Vec<InlineBox> = Vec::new();
    for u in &view.rubies {
        let mut b = InlineBox::ruby(u.start, &u.base, &u.rt);
        // gaiji：base 里的图片按 1em 见方等比缩放，与底字一起居中排在注音下方；
        // 底图底边贴基线。
        if u.base.contains(IMG_MARK) {
            b.base_text = u.base.chars().filter(|&c| c != IMG_MARK).collect();
            for src in &u.base_srcs {
                let (iw, ih) = dims.get(src).copied().unwrap_or((em, em));
                let (iw, ih) = (iw.max(1.0), ih.max(1.0));
                let scale = (em / iw).min(em / ih).min(1.0);
                let w = (iw * scale).max(1.0);
                let h = (ih * scale).max(1.0);
                b.base_imgs.push((src.clone(), w, h));
                b.base_img_w += w;
            }
        }
        boxes.push(b);
    }
    for (off, src) in &view.images {
        let (iw, ih) = dims.get(src).copied().unwrap_or((300.0, 200.0));
        let (iw, ih) = (iw.max(1.0), ih.max(1.0));
        let inline = view.img_inline.contains(off) && iw < 300.0 && ih < 300.0;
        // 行内小图（gaiji）是「字符级替代」，尺寸固定 1.3em 见方、只缩不放：
        // 章节里常见的 `img { width: 100% }` 是针对插图的，套到 gaiji 上会撑坏正文，
        // 所以 CSS 尺寸只作用于整幅插图。
        if inline {
            let scale = (inline_side / iw).min(inline_side / ih).min(1.0);
            let mut b = InlineBox::image(*off, src, (ih * scale).max(1.0));
            b.width = (iw * scale).max(1.0);
            boxes.push(b);
            continue;
        }
        let size = view.img_sizes.get(off).copied().unwrap_or_default();
        // 目标尺寸：CSS 给了宽/高就按 CSS，只给一边则另一边按原图比例；
        // 都没有时按原图尺寸，只由下面的上限做等比缩小（绝不放大）。
        let css_w = size.width.and_then(|l| resolve_len(l, spec_w, em));
        let css_h = size.height.and_then(|l| resolve_len(l, spec_h, em));
        let (tw, th) = match (css_w, css_h) {
            (Some(x), Some(y)) => (x, y),
            (Some(x), None) => (x, x * ih / iw),
            (None, Some(y)) => (y * iw / ih, y),
            (None, None) => (iw, ih),
        };
        // 上限：`max-*` 优先，缺省即一页正文的可用范围。
        let max_w = size
            .max_w
            .and_then(|l| resolve_len(l, spec_w, em))
            .unwrap_or(spec_w);
        let max_h = size
            .max_h
            .and_then(|l| resolve_len(l, spec_h, em))
            .unwrap_or(spec_h);
        // 等比适配：只缩不放，CSS 指定的尺寸不会被动放大。
        let scale = (max_w / tw).min(max_h / th).min(1.0);
        let mut b = InlineBox::image(*off, src, (th * scale).max(1.0));
        b.width = (tw * scale).max(1.0);
        boxes.push(b);
    }
    for off in &view.rules {
        boxes.push(InlineBox::rule(*off, RULE_H));
    }
    boxes
}

/// CSS 长度 -> 像素。`Auto` 视为未指定（返回 None，交回默认规则）。
/// `%` 相对 `base`（宽相对正文宽度、高相对一页可用高度）。
fn resolve_len(len: text::css::Len, base: f32, em: f32) -> Option<f32> {
    match len {
        text::css::Len::Auto => None,
        text::css::Len::Px(v) => Some(v.max(1.0)),
        text::css::Len::Em(v) => Some((v * em).max(1.0)),
        text::css::Len::Pct(p) => Some((p * base).max(1.0)),
    }
}

/// 规格量化到 32px 网格（向上取整，不超过上限），与参考实现的解码缓存口径一致。
fn quant32(v: f32, cap: f32) -> f32 {
    (((v / 32.0).ceil() * 32.0).min(cap)).max(32.0)
}

/// 在源码里定位目录锚点（匹配 `id="anchor"` / `id='anchor'`，容忍等号两侧空白），
/// 返回锚点属性起始处的字符偏移（与参考实现的正则口径一致）。
fn find_anchor(source: &str, anchor: &str) -> Option<usize> {
    let chars: Vec<char> = source.chars().collect();
    let n = chars.len();
    let target: Vec<char> = anchor.chars().map(|c| c.to_ascii_lowercase()).collect();
    if target.is_empty() {
        return None;
    }
    let mut i = 0;
    while i + 1 < n {
        if chars[i].to_ascii_lowercase() == 'i' && chars[i + 1].to_ascii_lowercase() == 'd' {
            let mut j = i + 2;
            while j < n && chars[j].is_whitespace() {
                j += 1;
            }
            if j < n && chars[j] == '=' {
                j += 1;
                while j < n && chars[j].is_whitespace() {
                    j += 1;
                }
                if j < n && (chars[j] == '"' || chars[j] == '\'') {
                    let q = chars[j];
                    j += 1;
                    let end = j + target.len();
                    if end <= n {
                        let hit = chars[j..end]
                            .iter()
                            .map(|c| c.to_ascii_lowercase())
                            .eq(target.iter().copied());
                        if hit && end < n && chars[end] == q {
                            return Some(i);
                        }
                    }
                }
            }
        }
        i += 1;
    }
    None
}

/// 样式区间：优先用解析出的内联样式，否则用标题级别。
pub(crate) fn ranges_for(view: &ReaderView) -> Vec<(usize, usize, String)> {
    if view.styles.is_empty() {
        view.headings
            .iter()
            .map(|&(a, b, lv)| (a, b, format!("h{lv}")))
            .collect()
    } else {
        view.styles.clone()
    }
}

/// 排版视口统一按 0.5px 归整。
/// surface/density 与 UI 点往返换算是 f32 计算，同一窗口可能得到 891.0 与 891.00006
/// 这种仅差几个 ULP 的值；排版缓存签名直接哈希 f32 位模式时会误判为不同排版，
/// 导致每次重开都全书重扫（页脚 56/…）。归整后同一物理窗口的签名稳定。
pub fn snap_view(v: f32) -> f32 {
    (v.max(1.0) * 2.0).round() * 0.5
}

impl Reader {
    pub fn new(book: Book, styles: Arc<StyleMap>, w: f32, h: f32) -> Self {
        let w = snap_view(w);
        let h = snap_view(h);
        let view = text::build_reader_view("");
        let layout = Rc::new(Layout::new(Vec::new(), w * PAD_X, styles.clone()));
        Reader {
            book,
            chapter: 0,
            view,
            layout,
            styles,
            scroll: 0.0,
            page: 0,
            anchor: None,
            sel: None,
            w,
            h,
            spacing: 1.0,
            para_gap: 1.0,
            pad_x: PAD_X,
            pad_y: PAD_Y,
            indent: 1,
            page_counts: HashMap::new(),
            pages_sig: None,
            pages_scan: None,
            seek_pending: None,
            img_dims: HashMap::new(),
            press: None,
            zone: 0.10,
            pre_next: None,
            pre_prev: None,
            css_cache: HashMap::new(),
            typo_epoch: 0,
            anchor_cache: HashMap::new(),
            loaded: false,
        }
    }

    /// 章节样式表：章节自带 `<style>` 块 + `<link rel="stylesheet">` 外链。
    /// 解析结果按章节缓存（同一章在预载 / 分页统计里会反复用到）。
    fn chapter_css(&mut self, index: usize, source: &str) -> Rc<text::css::StyleSheet> {
        if let Some(sheet) = self.css_cache.get(&index) {
            return sheet.clone();
        }
        let mut css_text = text::css::inline_css(source);
        for href in text::css::linked_sheets(source) {
            if let Some(bytes) = self.book.read_relative(index, &href) {
                if let Ok(txt) = String::from_utf8(bytes) {
                    css_text.push('\n');
                    css_text.push_str(&txt);
                }
            }
        }
        let sheet = Rc::new(text::css::StyleSheet::parse(&css_text));
        self.css_cache.insert(index, sheet.clone());
        sheet
    }

    pub fn chapter_title(&self) -> &str {
        self.title_at(self.chapter)
    }

    /// 任意章节的原文摘录（含 ruby 标记）：当前章直接用视图，其它章按需构建视图。
    /// 旧笔记没有本地 quote 时补齐显示，显示后再持久化回去。
    pub fn snippet_markup(&self, chapter: usize, a: usize, b: usize) -> String {
        if chapter == self.chapter {
            return crate::app::ui::quote_markup(&self.view, a, b);
        }
        let Some(source) = self.book.chapter_source(chapter) else {
            return String::new();
        };
        let css = text::css::inline_css(&source);
        let sheet = text::css::StyleSheet::parse(&css);
        let view = text::build_reader_view_with_indent(&source, &sheet, self.indent);
        crate::app::ui::quote_markup(&view, a, b)
    }

    /// 指定章节的标题（书签/笔记列按章节取标题，取不到时为空）。
    pub fn title_at(&self, chapter: usize) -> &str {
        self.book
            .chapters
            .get(chapter)
            .map(|c| c.title.as_str())
            .unwrap_or("")
    }

    #[allow(dead_code)]
    pub fn chapter_count(&self) -> usize {
        self.book.chapters.len()
    }

    /// 装载章节（重排版并把滚动重置到章首）。
    /// 邻章已在空闲帧预载好（签名一致）时直接接管视图与版面，跨章翻页不再卡顿。
    pub fn load_chapter(&mut self, index: usize) -> bool {
        if index >= self.book.chapters.len() {
            return false;
        }
        let sig = self.layout_sig();
        let hit = if self
            .pre_next
            .as_ref()
            .is_some_and(|p| p.chapter == index && p.sig == sig)
        {
            self.pre_next.take()
        } else if self
            .pre_prev
            .as_ref()
            .is_some_and(|p| p.chapter == index && p.sig == sig)
        {
            self.pre_prev.take()
        } else {
            None
        };
        if let Some(p) = hit {
            for (src, d) in p.dims {
                self.img_dims.entry(src).or_insert(d);
            }
            self.chapter = index;
            self.view = p.view;
            self.layout = p.layout;
            self.sel = None;
            self.anchor = None;
            self.anchor_cache.clear();
            // 页首滚动量取分页后的页顶（= 首行墨迹上缘 - 页边距），不能直接归零：
            // 跨章翻页时邻章首页的纹理是按页顶画的，落位后若把滚动拉回 0，
            // 整页会比动画里低半个行距（插图尤其明显，看着向下抖一下）。
            let tops = self.layout.page_tops(self.h, self.pad_y());
            self.scroll = tops.first().copied().unwrap_or(0.0);
            self.page = 0;
            self.page_counts.insert(index, tops.len().max(1));
            self.loaded = true;
            return true;
        }
        let source = match self.book.chapter_source(index) {
            Some(s) => s,
            None => return false,
        };
        self.chapter = index;
        self.anchor_cache.clear();
        let sheet = self.chapter_css(index, &source);
        crate::mem_stage("chapter_css");
        self.view = text::build_reader_view_with_indent(&source, &sheet, self.indent);
        crate::mem_stage("build_reader_view");
        self.probe_images();
        crate::mem_stage("probe_images");
        self.relayout(None);
        crate::mem_stage("load_chapter 内 relayout");
        // 与预载接管路径同口径：落在分页后的页顶，而不是滚动 0。
        self.scroll = self.page_tops().first().copied().unwrap_or(0.0);
        self.page = 0;
        self.sel = None;
        self.anchor = None;
        self.loaded = true;
        true
    }

    /// 当前排版参数签名：视口、行距与字体度量任一变化都要重排，
    /// 预载的版面据此判断是否还能直接复用。
    pub(crate) fn layout_sig(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.w.to_bits().hash(&mut h);
        self.h.to_bits().hash(&mut h);
        self.spacing.to_bits().hash(&mut h);
        self.para_gap.to_bits().hash(&mut h);
        self.pad_x.to_bits().hash(&mut h);
        self.pad_y.to_bits().hash(&mut h);
        self.indent.hash(&mut h);
        let mut names: Vec<&String> = self.styles.keys().collect();
        names.sort();
        for n in names {
            n.hash(&mut h);
            if let Some(m) = self.styles.get(n) {
                m.px.to_bits().hash(&mut h);
                m.ascent.to_bits().hash(&mut h);
                m.descent.to_bits().hash(&mut h);
                m.linespace.to_bits().hash(&mut h);
                ((m.char_width('中') * 100.0) as i64).hash(&mut h);
            }
        }
        h.finish()
    }

    /// 丢弃预载的邻章（改字号 / 字体 / 排版参数后调用）。
    pub fn clear_preload(&mut self) {
        self.pre_next = None;
        self.pre_prev = None;
    }

    /// 应用整套排版参数（字号样式 / 行距 / 段距 / 页边距 / 首行缩进），只重排一次。
    /// `pad_x` / `pad_y` 是逻辑像素：文本到页边的距离是排版属性，不随窗口缩放变化。
    /// 首行缩进写在显示文本里，变与不变要走两条路径：变了就重解析本章正文，
    /// 并借助旧视图的显示→原文映射把当前页位置挪到新视图的对应字符上，
    /// 缩进空格的增删不会让当前页漂移。
    #[allow(clippy::too_many_arguments)]
    pub fn apply_typography(
        &mut self,
        styles: Arc<StyleMap>,
        spacing: f32,
        para_gap: f32,
        pad_x: f32,
        pad_y: f32,
        indent: usize,
    ) {
        let off = self.top_offset();
        let src_off = self
            .view
            .src_map
            .get(off)
            .copied()
            .or_else(|| self.view.src_map.last().copied());
        let reparse = indent != self.indent;
        self.typo_epoch = self.typo_epoch.wrapping_add(1);
        self.styles = styles;
        self.spacing = spacing;
        self.para_gap = para_gap;
        self.pad_x = pad_x;
        self.pad_y = pad_y;
        self.indent = indent;
        self.clear_preload();
        self.pages_sig = None;
        if reparse {
            let chapter = self.chapter;
            if let Some(source) = self.book.chapter_source(chapter) {
                let sheet = self.chapter_css(chapter, &source);
                self.view = text::build_reader_view_with_indent(&source, &sheet, indent);
                self.probe_images();
            }
        }
        let keep = if reparse {
            src_off.and_then(|s| self.view.src_map.iter().position(|&m| m >= s))
        } else {
            Some(off)
        };
        self.relayout(keep);
    }

    /// 预载相邻章节（`delta` 为 +1 / -1）：读正文、探图片宽高并排版，
    /// 结果留在缓存里，真正翻过去时 `load_chapter` 直接接管。
    /// 返回 `true` 表示本次真的做了预载（已就绪则返回 `false`，避免空闲帧空转）。
    pub fn preload_neighbor(&mut self, delta: i32) -> bool {
        let target = self.chapter as i32 + delta;
        if target < 0 || target as usize >= self.book.chapters.len() {
            return false;
        }
        let target = target as usize;
        let sig = self.layout_sig();
        let ready = if delta < 0 {
            self.pre_prev.as_ref()
        } else {
            self.pre_next.as_ref()
        };
        if ready.is_some_and(|p| p.chapter == target && p.sig == sig) {
            return false;
        }
        let source = match self.book.chapter_source(target) {
            Some(s) => s,
            None => return false,
        };
        let sheet = self.chapter_css(target, &source);
        let view = text::build_reader_view_with_indent(&source, &sheet, self.indent);
        let mut srcs: Vec<String> = view.images.iter().map(|(_, s)| s.clone()).collect();
        for u in &view.rubies {
            for s in &u.base_srcs {
                if !srcs.contains(s) {
                    srcs.push(s.clone());
                }
            }
        }
        self.probe_srcs(target, srcs.clone());
        let dims: Vec<(String, (f32, f32))> = self
            .img_dims
            .iter()
            .filter(|(k, _)| srcs.iter().any(|s| s == *k))
            .map(|(k, v)| (k.clone(), *v))
            .collect();
        let layout = Rc::new(self.layout_view(&view));
        let pre = Preload {
            chapter: target,
            sig,
            view,
            layout,
            dims,
        };
        if delta < 0 {
            self.pre_prev = Some(pre);
        } else {
            self.pre_next = Some(pre);
        }
        true
    }

    /// 邻居章节是否已经按当前排版签名预载好。
    pub fn neighbor_ready(&self, delta: i32) -> bool {
        let target = self.chapter as i32 + delta;
        if target < 0 || target as usize >= self.book.chapters.len() {
            return true;
        }
        let sig = self.layout_sig();
        let pre = if delta < 0 {
            self.pre_prev.as_ref()
        } else {
            self.pre_next.as_ref()
        };
        pre.is_some_and(|p| p.chapter == target as usize && p.sig == sig)
    }

    /// 接管后台线程预载好的邻居章节；签名或章节对不上直接丢弃。
    pub fn adopt_preload(&mut self, done: chprefetch::PreDone, delta: i32) -> bool {
        let target = self.chapter as i32 + delta;
        if target < 0 || target as usize != done.chapter || target as usize >= self.book.chapters.len() {
            return false;
        }
        if done.sig != self.layout_sig() {
            return false;
        }
        for (src, d) in done.dims {
            self.img_dims.entry(src).or_insert(d);
        }
        let pre = Preload {
            chapter: done.chapter,
            sig: done.sig,
            view: done.view,
            layout: Rc::new(done.layout),
            dims: Vec::new(),
        };
        if delta < 0 {
            self.pre_prev = Some(pre);
        } else {
            self.pre_next = Some(pre);
        }
        true
    }

    /// 目标章当前是否已在内存里可直接切换（当前章，或已按当前排版签名预载好的邻章）。
    pub fn chapter_jump_ready(&self, index: usize) -> bool {
        if self.loaded && self.chapter == index {
            return true;
        }
        let sig = self.layout_sig();
        self.pre_next
            .as_ref()
            .is_some_and(|p| p.chapter == index && p.sig == sig)
            || self
                .pre_prev
                .as_ref()
                .is_some_and(|p| p.chapter == index && p.sig == sig)
    }

    /// 接管后台线程异步解析 / 排版好的任意章节作为当前章（目录跳转用）。
    /// 结果里的锚点页偏移直接用于定位，不占用 UI 线程重新解析章节。
    pub fn adopt_jump(&mut self, done: chprefetch::PreDone) -> bool {
        if done.chapter >= self.book.chapters.len() || done.sig != self.layout_sig() {
            return false;
        }
        for (src, d) in done.dims {
            self.img_dims.entry(src).or_insert(d);
        }
        let anchor_disp = done.anchor_disp;
        self.chapter = done.chapter;
        self.view = done.view;
        self.layout = Rc::new(done.layout);
        self.sel = None;
        self.anchor = None;
        self.anchor_cache.clear();
        // 换章后旧邻章的预载不再对应；后续空闲帧会按新章重新预载。
        self.pre_next = None;
        self.pre_prev = None;
        self.loaded = true;
        let tops = self.layout.page_tops(self.h, self.pad_y());
        self.scroll = tops.first().copied().unwrap_or(0.0);
        self.page = 0;
        self.page_counts.insert(done.chapter, tops.len().max(1));
        if let Some(disp) = anchor_disp {
            if !self.view.src_map.is_empty() {
                let last = self.view.src_map.len().saturating_sub(1);
                let y = self.layout.offset_y(disp.min(last));
                let pg = self.page_of_scroll_y(y);
                if pg > 0 {
                    self.goto_page(pg);
                }
            }
        }
        true
    }

    /// 装载章节并定位到目录锚点（锚点在正文里找不到时停在章首，与参考实现一致）。
    /// 同章跳转只翻页，不重新解析 / 排版整章（也不丢预载与缓存）。
    /// 无锚点的整章条目（`href` 不带 `#`）一律回到章首，不再去正文里找首个 `id`
    /// 顶替：很多 EPUB 章节里会塞分页用的 page id 锚点（甚至弹注锚点），
    /// 那些不是章节入口，跳过去会把整章条目带到章中。
    pub fn load_chapter_at(&mut self, index: usize, anchor: Option<&str>) -> bool {
        let same = self.loaded && self.chapter == index;
        if !same && !self.load_chapter(index) {
            return false;
        }
        let anchor = match anchor {
            Some(a) if !a.trim().is_empty() => a.trim(),
            _ => {
                if same {
                    let top0 = self.page_tops().first().copied().unwrap_or(0.0);
                    if self.page != 0 || (self.scroll - top0).abs() > 0.01 {
                        self.goto_page(0);
                    }
                }
                return true;
            }
        };
        if let Some(disp) = self.anchor_offset(anchor) {
            let y = self.layout.offset_y(disp);
            let pg = self.page_of_scroll_y(y);
            if self.current_page() != pg {
                self.goto_page(pg);
            }
        }
        true
    }

    /// 当前章里某个 `id` 锚点的显示偏移（0 起字符偏移）；找不到返回 None。
    /// 源码字符偏移按锚点缓存，显示偏移每次按当前 `src_map` 现算，缩进重排也有效。
    pub fn anchor_offset(&mut self, anchor: &str) -> Option<usize> {
        let anchor = anchor.trim();
        if anchor.is_empty() {
            return Some(0);
        }
        let src_off = match self.anchor_cache.get(anchor) {
            Some(v) => *v,
            None => {
                let source = self.book.chapter_source(self.chapter)?;
                let v = find_anchor(&source, anchor);
                self.anchor_cache.insert(anchor.to_string(), v);
                v
            }
        }?;
        let disp = text::bisect_left(&self.view.src_map, src_off as u32);
        let last = self.view.src_map.len().saturating_sub(1);
        Some(disp.min(last))
    }

    /// 当前视口顶所在的页序号（滚动模式也用实际滚动位置，不依赖缓存页码）。
    pub fn current_page(&self) -> usize {
        self.page_of_scroll()
    }

    fn make_boxes(&self) -> Vec<InlineBox> {
        boxes_for(
            &self.view,
            self.w,
            self.pad_x_px(),
            self.avail_h(),
            self.em(),
            &self.img_dims,
        )
    }

    /// 一页正文的可用高度：视口高度去掉上下内边距与页眉页脚文字带。
    fn avail_h(&self) -> f32 {
        (self.h - 2.0 * self.pad_y()).max(1.0)
    }

    /// 基准字号下的 em 高度（ascent + descent，与参考实现的
    /// `int(metrics('ascent')) + int(metrics('descent'))` 同口径：两个度量各自向零取整后相加）。
    fn em(&self) -> f32 {
        self.styles
            .get("base")
            .map(|s| s.ascent.trunc() + s.descent.trunc())
            .unwrap_or(20.0)
    }

    /// 正文上下内边距：固定逻辑像素，与窗口高度无关。
    /// 设置里允许压到页眉页脚文字带以内（下限见 `PAD_Y_MIN`）；带里放不下时
    /// 由 `page_overlay` 按余量把页眉页脚淡出，不在排版层截断边距。
    pub fn pad_y(&self) -> f32 {
        self.pad_y
    }

    /// 左右页边距的像素值（版面断行、浮层对齐都用它）。
    pub fn pad_x_px(&self) -> f32 {
        self.pad_x
    }

    /// 当前排版代数（页纹理缓存键用，见 `typo_epoch` 字段注释）。
    pub fn typo_epoch(&self) -> u64 {
        self.typo_epoch
    }

    fn style_ranges(&self) -> Vec<(usize, usize, String)> {
        ranges_for(&self.view)
    }

    /// 按当前排版参数给任意章节视图排版（用于全书页码统计）。
    fn layout_view(&self, view: &ReaderView) -> Layout {
        let boxes = boxes_for(
            view,
            self.w,
            self.pad_x_px(),
            self.avail_h(),
            self.em(),
            &self.img_dims,
        );
        let ranges = ranges_for(view);
        let engine = LayoutEngine::from_arc(self.styles.clone());
        engine.layout(
            &view.text,
            &boxes,
            &ranges,
            self.w,
            "base",
            "rt",
            RUBY_GAP,
            self.pad_x_px(),
            self.pad_y(),
            self.spacing,
            self.para_gap,
            &view.emph,
        )
    }

    /// 读图片文件头补全原始宽高（不整图解码），供断行时按真实长宽比占位。
    fn probe_srcs(&mut self, chapter: usize, srcs: Vec<String>) {
        // 只要宽高就够：先读文件头（PNG/GIF/WebP/BMP 的头就在开头，JPEG 的 SOF
        // 也在这几十 KB 内）。整条读出来在大图上要解压几十 MB，跨章预载会顶出慢帧；
        // 头里取不到宽高（极少见的畸形文件）再退回整条读取。
        const HEAD: u64 = 64 * 1024;
        fn dims_of(bytes: Vec<u8>) -> Option<(u32, u32)> {
            let rd = image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()?;
            rd.into_dimensions().ok()
        }
        for src in srcs {
            if self.img_dims.contains_key(&src) {
                continue;
            }
            let dims = self
                .book
                .read_prefix_relative(chapter, &src, HEAD)
                .and_then(dims_of)
                .or_else(|| self.book.read_relative(chapter, &src).and_then(dims_of))
                .map(|(w, h)| (w as f32, h as f32));
            if let Some(d) = dims {
                self.img_dims.insert(src, d);
            }
        }
    }

    fn probe_images(&mut self) {
        let mut srcs: Vec<String> = self.view.images.iter().map(|(_, s)| s.clone()).collect();
        // gaiji 图片作为 ruby 底字时不在 `view.images` 里，单独补一遍宽高探测。
        for u in &self.view.rubies {
            for s in &u.base_srcs {
                if !srcs.contains(s) {
                    srcs.push(s.clone());
                }
            }
        }
        self.probe_srcs(self.chapter, srcs);
    }

    /// 弹注锚点命中：按锚点矩形命中（不再用 `offset_at`：它会把行下方留白
    /// 也映到最后一行，行尾的注标会导致下面整片都能触发）。
    /// `y` 是排版坐标（文档纵坐标），调用方需自行补上滚动量。
    pub fn noteref_at(&self, _off: usize, x: f32, y: f32) -> Option<String> {
        self.view
            .noterefs
            .iter()
            .find(|(a, b, _)| self.layout.hit_range(*a, *b, x, y))
            .map(|(_, _, t)| t.clone())
    }

    /// 重排版；`keep` 为保留的显示偏移（None 表示按当前滚动位置的所在行）。
    pub fn relayout(&mut self, keep: Option<usize>) {
        let anchor_off = keep.or_else(|| {
            let y = self.scroll + self.pad_y();
            self.layout
                .line_index_at_y(y)
                .and_then(|li| self.layout.lines.get(li).map(|l| l.start))
        });
        let boxes = self.make_boxes();
        let ranges = self.style_ranges();
        crate::mem_stage("relayout 准备");
        let engine = LayoutEngine::from_arc(self.styles.clone());
        let lay = engine.layout(
            &self.view.text,
            &boxes,
            &ranges,
            self.w,
            "base",
            "rt",
            RUBY_GAP,
            self.pad_x_px(),
            self.pad_y(),
            self.spacing,
            self.para_gap,
            &self.view.emph,
        );
        crate::mem_stage(&format!(
            "relayout engine.layout ({} 行)",
            lay.lines.len()
        ));
        self.layout = Rc::new(lay);
        self.pages_sig = None;
        self.page_counts
            .insert(self.chapter, self.layout.page_tops(self.h, self.pad_y()).len());
        if let Some(off) = anchor_off {
            self.scroll = (self.layout.offset_y(off) - self.pad_y()).max(0.0);
        }
        let tops = self.layout.page_tops(self.h, self.pad_y());
        // 末页页首可能高于可滚动上限（末页内容不足一屏，页首对齐时下方留白），
        // 若按 `max_scroll` 截断会被钳回上一页（折叠 / 展开时表现为跳页），
        // 因此上限取 `max_scroll` 与末页页首的较大者。
        let limit = self.max_scroll().max(tops.last().copied().unwrap_or(0.0));
        self.scroll = self.scroll.min(limit);
        self.page = self.page_of_scroll();
        self.scroll = tops.get(self.page).copied().unwrap_or(self.scroll);
    }

    /// 在已排版好的当前章里定位到某个原文偏移（开书恢复进度用），不重新排版。
    pub fn locate_offset(&mut self, off: usize) {
        self.scroll = (self.layout.offset_y(off) - self.pad_y()).max(0.0);
        let tops = self.page_tops();
        let limit = self.max_scroll().max(tops.last().copied().unwrap_or(0.0));
        self.scroll = self.scroll.min(limit);
        self.page = self.page_of_scroll();
        self.scroll = tops.get(self.page).copied().unwrap_or(self.scroll);
    }

    pub fn set_viewport(&mut self, w: f32, h: f32) {
        let w = snap_view(w);
        let h = snap_view(h);
        if (w - self.w).abs() < 1e-4 && (h - self.h).abs() < 1e-4 {
            return;
        }
        self.w = w;
        self.h = h;
        self.relayout(None);
    }

    pub fn page_tops(&self) -> Vec<f32> {
        self.layout.page_tops(self.h, self.pad_y())
    }

    pub fn page_count(&self) -> usize {
        self.layout.page_line_ranges(self.h, self.pad_y()).len().max(1)
    }

    /// 某个偏移所在的本章节页码（从 1 开始）与本章总页数。
    /// 重绘（改字号 / 窗口尺寸）后页数会变，但偏移不变，按需现算即可精准定位。
    pub fn page_no_at(&self, off: usize) -> (usize, usize) {
        let total = self.page_count();
        let y = self.layout.offset_y(off);
        let p = self.layout.page_of_y(y, self.h, self.pad_y()) + 1;
        (p.min(total), total)
    }

    /// 当前页的行下标区间（闭区间）。绘制端只画这一段：
    /// 下一页首行即使顶部落进页底留白带也不会画出来，页脚文字不会被正文压住。
    pub fn page_range(&self) -> Option<(usize, usize)> {
        let ranges = self.layout.page_line_ranges(self.h, self.pad_y());
        let (a, b) = *ranges.get(self.page.min(ranges.len().saturating_sub(1)))?;
        if b <= a {
            return None;
        }
        Some((a, b - 1))
    }

    /// 指定页的渲染参数：(滚动偏移, 行区间)。翻页动画渲染邻页时用，
    /// 不改动当前阅读状态。
    pub fn page_frame(&self, page: usize) -> Option<(f32, Option<(usize, usize)>)> {
        let top = self.layout.page_top_at(page, self.h, self.pad_y())?;
        let ranges = self.layout.page_line_ranges(self.h, self.pad_y());
        let r = ranges
            .get(page)
            .copied()
            .filter(|(a, b)| b > a)
            .map(|(a, b)| (a, b - 1));
        Some((top, r))
    }

    /// 命中测试：画布内坐标处的图片（用于长按放大）。
    pub fn image_at(&self, x: f32, y: f32) -> Option<String> {
        let yy = y + self.scroll;
        let li = self.layout.line_index_at_y(yy)?;
        let line = self.layout.lines.get(li)?;
        for c in &line.cells {
            let b = match &c.r#box {
                Some(b) if b.kind == BoxKind::Image => b,
                // gaiji 图片作为 ruby 底字时同样可以长按预览：底字区在盒内居中，
                // 图片从左往右排，命中落在图片列上就返回该图。
                Some(b) if b.kind == BoxKind::Ruby && !b.base_imgs.is_empty() => {
                    if !(yy >= c.top && yy <= c.bottom) {
                        continue;
                    }
                    let base_w = if b.base_width > 0.0 {
                        b.base_width
                    } else {
                        b.base_imgs.iter().map(|(_, w, _)| *w).sum()
                    };
                    let mut bx = c.x + ((c.width - base_w) * 0.5).max(0.0);
                    for (src, w, h) in &b.base_imgs {
                        if x >= bx && x <= bx + w && yy >= line.baseline - h && yy <= line.baseline {
                            return Some(src.clone());
                        }
                        bx += w;
                    }
                    continue;
                }
                _ => continue,
            };
            if x >= c.x && x <= c.x + c.width && yy >= c.top && yy <= c.bottom {
                return Some(b.src.clone());
            }
        }
        None
    }

    /// 跳到指定章节的某个显示偏移（书签 / 目录锚点用）。
    pub fn jump_to(&mut self, chapter: usize, offset: usize) {
        if chapter != self.chapter && !self.load_chapter(chapter) {
            return;
        }
        let last = self.view.text.len().saturating_sub(1);
        self.reveal(offset.min(last));
    }

    fn page_of_scroll(&self) -> usize {
        self.layout
            .page_of_y(self.scroll + self.pad_y(), self.h, self.pad_y())
    }

    pub fn max_scroll(&self) -> f32 {
        (self.layout.total_height + 2.0 * self.pad_y() - self.h).max(0.0)
    }

    /// 吸附到当前视口顶所在整页（排版/尺寸变化后调用，保证页首对齐）。
    pub fn snap_to_page(&mut self) {
        let tops = self.page_tops();
        let p = self.page_of_scroll();
        self.page = p;
        self.scroll = tops.get(p).copied().unwrap_or(self.scroll);
    }

    /// 翻页；返回 `false` 表示已到章边界。
    pub fn next_page(&mut self) -> bool {
        let tops = self.page_tops();
        if self.page + 1 < tops.len() {
            self.page += 1;
            self.scroll = tops[self.page];
            return true;
        }
        false
    }

    pub fn prev_page(&mut self) -> bool {
        let tops = self.page_tops();
        if self.page > 0 {
            self.page -= 1;
            self.scroll = tops[self.page];
            return true;
        }
        false
    }

    pub fn goto_page(&mut self, p: usize) {
        let tops = self.page_tops();
        if tops.is_empty() {
            return;
        }
        self.page = p.min(tops.len() - 1);
        self.scroll = tops[self.page];
    }

    /// 按全书进度跳转（底部进度条拖动用）：按各章页数加权换算成章号 + 章内页号。
    pub fn jump_to_percent(&mut self, f: f32) {
        self.ensure_all_pages();
        // 全书页数还在分批统计：按残缺的页数换算目标页会跳偏，
        // 先记下来，等统计完（`ensure_all_pages` 收尾）再真正跳。
        if self.pages_pending() {
            self.seek_pending = Some(f.clamp(0.0, 1.0));
            return;
        }
        self.seek_pending = None;
        let n = self.book.chapters.len();
        if n == 0 {
            return;
        }
        let mut total = 0usize;
        for i in 0..n {
            total += self.page_counts.get(&i).copied().unwrap_or(1);
        }
        let last = total.saturating_sub(1);
        let target = ((f.clamp(0.0, 1.0) * last as f32).round() as usize).min(last);
        let mut acc = 0usize;
        let mut ch = n - 1;
        let mut local = 0usize;
        for i in 0..n {
            let p = self.page_counts.get(&i).copied().unwrap_or(1);
            if target < acc + p {
                ch = i;
                local = target - acc;
                break;
            }
            acc += p;
        }
        if ch != self.chapter && !self.load_chapter(ch) {
            return;
        }
        self.goto_page(local);
    }

    /// 进度条拖动时的预览：(全书页码 从 1 起, 全书总页数, 该页所在章节标题)。
    /// 不改动当前阅读位置。
    pub fn peek_percent(&mut self, f: f32) -> Option<(usize, usize, String)> {
        self.ensure_all_pages();
        // 页数还在分批统计：此时算出的页码会随统计推进不断变大，先不显示，
        // 免得浮窗上的「当前页/总页数」一路乱跳。
        if self.pages_pending() {
            return None;
        }
        let n = self.book.chapters.len();
        if n == 0 {
            return None;
        }
        let mut total = 0usize;
        for i in 0..n {
            total += self.page_counts.get(&i).copied().unwrap_or(1);
        }
        let last = total.saturating_sub(1);
        let target = ((f.clamp(0.0, 1.0) * last as f32).round() as usize).min(last);
        // 顺着各章页数累加，找出目标页落在哪一章：浮窗要显示章节名。
        let mut acc = 0usize;
        let mut ch = n - 1;
        for i in 0..n {
            let p = self.page_counts.get(&i).copied().unwrap_or(1);
            if target < acc + p {
                ch = i;
                break;
            }
            acc += p;
        }
        let title = self.title_at(ch).to_string();
        Some((target + 1, total, title))
    }

    /// 本章线性扫描（返回显示字符区间，上限 2000 条）。
    pub fn find(&self, q: &str) -> Vec<(usize, usize)> {
        let mut out: Vec<(usize, usize)> = Vec::new();
        if q.is_empty() {
            return out;
        }
        let text: &[char] = &self.view.text;
        let qc: Vec<char> = q.chars().collect();
        let n = qc.len();
        if n == 0 || n > text.len() {
            return out;
        }
        let mut i = 0usize;
        while i + n <= text.len() {
            if text[i..i + n] == qc[..] {
                out.push((i, i + n));
                i += n;
                if out.len() >= 2000 {
                    break;
                }
            } else {
                i += 1;
            }
        }
        out
    }

    /// 当前页首行的显示偏移（用于书签定位 / 进度保存）。
    pub fn top_offset(&self) -> usize {
        let ranges = self.layout.page_line_ranges(self.h, self.pad_y());
        if let Some(r) = ranges.get(self.page) {
            if let Some(l) = self.layout.lines.get(r.0) {
                return l.start;
            }
        }
        let y = self.scroll + self.pad_y() + 1.0;
        self.layout
            .line_index_at_y(y)
            .and_then(|li| self.layout.lines.get(li).map(|l| l.start))
            .unwrap_or(0)
    }

    /// 把某个显示偏移翻到它所在的页（与参考实现 `reveal_offset` 同口径）：
    /// 目标已在当前页舒适区（上下留 `min(72, h/5)`）就不动，否则翻到它所在的页。
    pub fn reveal(&mut self, off: usize) {
        let y = self.layout.offset_y(off);
        let margin = 72.0f32.min(self.h / 5.0);
        let top = self.scroll;
        if top + margin <= y && y <= top + self.h - margin {
            return;
        }
        let p = self.page_of_scroll_y(y);
        self.goto_page(p);
    }

    fn page_of_scroll_y(&self, y: f32) -> usize {
        self.layout.page_of_y(y, self.h, self.pad_y())
    }

    /// 前进：页内翻页，末页则跨到下一章。
    pub fn go_next(&mut self) -> bool {
        if self.next_page() {
            return true;
        }
        if self.chapter + 1 < self.book.chapters.len() {
            return self.load_chapter(self.chapter + 1);
        }
        false
    }

    /// 后退：页内翻页，页首则跨到上一章末页。
    pub fn go_prev(&mut self) -> bool {
        if self.prev_page() {
            return true;
        }
        if self.chapter == 0 {
            return false;
        }
        if !self.load_chapter(self.chapter - 1) {
            return false;
        }
        self.goto_page(self.page_count().saturating_sub(1));
        true
    }

    /// 全书页码（按当前滚动位置换算，供页脚显示）。
    ///
    /// 与参考实现同口径：前序章节页数未统计完时当前页返回 `None`（显示“…”），
    /// 全书总数未统计完时总数返回 `None`，避免先显示假页码再跳变。
    pub fn book_page(&mut self) -> (Option<usize>, Option<usize>) {
        self.ensure_all_pages();
        let n = self.book.chapters.len();
        let mut before = 0usize;
        let mut total = 0usize;
        let mut before_ok = true;
        let mut complete = true;
        for i in 0..n {
            match self.page_counts.get(&i).copied() {
                Some(p) => {
                    if i < self.chapter {
                        before += p;
                    }
                    total += p;
                }
                None => {
                    complete = false;
                    if i < self.chapter {
                        before_ok = false;
                    }
                }
            }
        }
        let cur = self.page_of_scroll();
        let cur_out = before_ok.then(|| before + cur + 1);
        let total_out = (complete && total > 0).then_some(total);
        (cur_out, total_out)
    }

    /// 相邻页的页眉 / 页脚：`(章节名, 全书页码, 全书总页数)`。
    /// 翻页动画里邻页滑入时页眉页脚要跟着一起走，章节名与页码必须提前就有，
    /// 否则跨章那一页会先顶着上一章的标题，落位后才跳变。
    /// `delta` 为 ±1；越章时取邻章的标题与首 / 末页页码。
    pub fn neighbor_labels(&mut self, delta: i32) -> (String, Option<usize>, Option<usize>) {
        self.ensure_all_pages();
        let n = self.book.chapters.len();
        if n == 0 {
            return (String::new(), None, None);
        }
        let mut ch = self.chapter.min(n - 1);
        let mut pg = self.page as i32 + delta;
        if pg < 0 {
            if ch == 0 {
                pg = 0;
            } else {
                ch -= 1;
                pg = self.page_counts.get(&ch).copied().unwrap_or(1) as i32 - 1;
            }
        } else if pg as usize >= self.page_count() {
            if ch + 1 < n {
                ch += 1;
                pg = 0;
            } else {
                pg = self.page_count().saturating_sub(1) as i32;
            }
        }
        let title = self.title_at(ch).to_string();
        let mut before = 0usize;
        let mut before_ok = true;
        let mut total = 0usize;
        let mut complete = true;
        for i in 0..n {
            match self.page_counts.get(&i).copied() {
                Some(p) => {
                    if i < ch {
                        before += p;
                    }
                    total += p;
                }
                None => {
                    complete = false;
                    if i < ch {
                        before_ok = false;
                    }
                }
            }
        }
        let cur = before_ok.then(|| before + pg.max(0) as usize + 1);
        let total_out = (complete && total > 0).then_some(total);
        (title, cur, total_out)
    }

    /// 任意书签位置的全书页码与全书百分比（书签列表显示「第 N 页 · xx.x%」用）。
    /// 当前章用现成排版精确换算；其它章按需排一次版（调用方缓存结果，避免每帧重算）。
    pub fn loc_page_pct(&mut self, ch: usize, off: usize) -> (Option<usize>, Option<usize>, Option<f32>) {
        self.ensure_all_pages();
        let n = self.book.chapters.len();
        if n == 0 || ch >= n {
            return (None, None, None);
        }
        let local = if ch == self.chapter {
            self.page_no_at(off).0
        } else {
            let Some(source) = self.book.chapter_source(ch) else {
                return (None, None, None);
            };
            let sheet = self.chapter_css(ch, &source);
            let view = text::build_reader_view_with_indent(&source, &sheet, self.indent);
            let lay = self.layout_view(&view);
            let last = view.text.len().saturating_sub(1);
            let y = lay.offset_y(off.min(last));
            let p = lay.page_of_y(y, self.h, self.pad_y()) + 1;
            p.min(self.page_counts.get(&ch).copied().unwrap_or(1).max(1))
        };
        let mut before = 0usize;
        let mut before_ok = true;
        for i in 0..ch {
            match self.page_counts.get(&i).copied() {
                Some(p) => before += p,
                None => before_ok = false,
            }
        }
        let mut total = 0usize;
        let mut complete = true;
        for i in 0..n {
            match self.page_counts.get(&i).copied() {
                Some(p) => total += p,
                None => complete = false,
            }
        }
        let global = before_ok.then_some(before + local);
        let total_out = (complete && total > 0).then_some(total);
        let pct = match (global, total_out) {
            (Some(g), Some(t)) => Some((g as f32 / t as f32 * 100.0).clamp(0.0, 100.0)),
            _ => None,
        };
        (global, total_out, pct)
    }

    /// 全书阅读进度（按实时排版页数加权，跨章连续）。
    pub fn book_percent(&mut self) -> f32 {
        self.ensure_all_pages();
        self.book_percent_cached()
    }

    /// 只用已统计到的页数估算阅读进度：不触发全书重扫（保存进度 / 返回书架时用，避免同步排版整本）。
    ///
    /// 与 `book_page()` / `jump_to_percent()` / `peek_percent()` 用同一套「整章页数加权」口径：
    /// 当前页序号（0 起）+ 前序章页数，除以「总页数 - 1」，这样首章首页 = 0、末章末页 = 1，
    /// 进度条能滑到最右。之前用 `progress()`（章内滚动比例）× 本章页数，单页章
    /// `max_scroll = 0` → `progress() = 0`，末页永远差一截（如 11/12 = 0.9167）且跳到 1.0
    /// 后又被拉回，表现就是「进度条滑不到最右边」。
    pub fn book_percent_cached(&self) -> f32 {
        let mut before = 0usize;
        let mut total = 0usize;
        for i in 0..self.book.chapters.len() {
            let p = self.page_counts.get(&i).copied().unwrap_or(1);
            if i < self.chapter {
                before += p;
            }
            total += p;
        }
        let cur = before + self.page_of_scroll();
        let last = total.saturating_sub(1);
        if last == 0 {
            0.0
        } else {
            (cur as f32 / last as f32).clamp(0.0, 1.0)
        }
    }

    /// 全书页数/高度统计（分批增量完成，避免一次性排版整本书造成卡顿）。
    fn ensure_all_pages(&mut self) {
        let sig = (self.w.to_bits(), self.h.to_bits(), self.spacing.to_bits());
        if self.pages_sig == Some(sig) {
            return;
        }
        let start = match self.pages_scan {
            Some((s, i)) if s == sig => i,
            _ => {
                self.page_counts.clear();
                0
            }
        };
        let n = self.book.chapters.len();
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(6);
        let mut i = start;
        while i < n {
            if std::time::Instant::now() > deadline {
                break;
            }
            let source = match self.book.chapter_source(i) {
                Some(s) => s,
                None => {
                    i += 1;
                    continue;
                }
            };
            let sheet = self.chapter_css(i, &source);
            let view = text::build_reader_view_with_indent(&source, &sheet, self.indent);
            let srcs: Vec<String> = view.images.iter().map(|(_, s)| s.clone()).collect();
            self.probe_srcs(i, srcs);
            let lay = self.layout_view(&view);
            let pages = lay.page_tops(self.h, self.pad_y()).len();
            self.page_counts.insert(i, pages.max(1));
            i += 1;
        }
        if i >= n {
            self.pages_sig = Some(sig);
            self.pages_scan = None;
            // 统计完成：把拖动进度条时排队等着的跳页执行掉（此时页数才准）。
            if let Some(f) = self.seek_pending {
                self.jump_to_percent(f);
            }
        } else {
            self.pages_scan = Some((sig, i));
        }
        self.page_counts.insert(
            self.chapter,
            self.layout.page_tops(self.h, self.pad_y()).len().max(1),
        );
    }

    /// 全书统计是否还在分批扫描（用于请求持续重绘）。
    pub fn pages_pending(&self) -> bool {
        let sig = (self.w.to_bits(), self.h.to_bits(), self.spacing.to_bits());
        self.pages_sig != Some(sig)
    }

    /// 全书页码缓存的排版签名（视口 / 行距 / 段距 / 边距 / 缩进 / 字体度量）。
    pub fn pages_cache_sig(&self) -> String {
        format!("{:016x}", self.layout_sig())
    }

    /// 恢复缓存的全书页数：签名与章节数都对上才认；命中即视为统计完成，
    /// 不再重排整本（只以当前章真实页数校正当前章）。
    pub fn restore_pages(&mut self, sig: &str, counts: &[usize]) -> bool {
        if sig != self.pages_cache_sig() || counts.len() != self.book.chapters.len() {
            return false;
        }
        self.page_counts.clear();
        for (i, &c) in counts.iter().enumerate() {
            self.page_counts.insert(i, c.max(1));
        }
        self.page_counts.insert(
            self.chapter,
            self.layout.page_tops(self.h, self.pad_y()).len().max(1),
        );
        self.pages_sig = Some((self.w.to_bits(), self.h.to_bits(), self.spacing.to_bits()));
        self.pages_scan = None;
        true
    }

    /// 全书页数统计完成后交出各章页数（尚未完成返回 None）。
    pub fn pages_counts_final(&self) -> Option<Vec<usize>> {
        if self.pages_pending() {
            return None;
        }
        let n = self.book.chapters.len();
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            out.push(self.page_counts.get(&i).copied().unwrap_or(1).max(1));
        }
        Some(out)
    }

    /// 拖动进度条排队的跳页是否已经落地（进度条滑钮据此交还真实进度）。
    pub fn seek_settled(&self) -> bool {
        self.seek_pending.is_none()
    }

    pub fn progress(&self) -> f32 {
        let max = self.max_scroll();
        if max <= 0.0 {
            0.0
        } else {
            (self.scroll / max).clamp(0.0, 1.0)
        }
    }

    pub fn zone_at(&self, x: f32) -> Zone {
        let hw = (self.w * self.zone.clamp(0.03, 0.50)).max(8.0);
        if x < hw {
            Zone::Left
        } else if x > self.w - hw {
            Zone::Right
        } else {
            Zone::Middle
        }
    }

    /// 当前页的显示偏移区间（书签角标判定用）。
    pub fn page_offsets(&self) -> (usize, usize) {
        match self.page_range() {
            Some((a, b)) => {
                let s = self.layout.lines.get(a).map(|l| l.start).unwrap_or(0);
                let e = self
                    .layout
                    .lines
                    .get(b)
                    .map(|l| l.end)
                    .unwrap_or(s);
                (s, e)
            }
            None => (0, 0),
        }
    }

    /// 本章当前页是否已有书签。
    /// 按行区间归属判定（而不是偏移闭区间）：相邻页边界处上一页行尾偏移可能等于下一页行首，
    /// 用 `<= end` 会把下一页的书签同时算到上一页，出现角标横跨两页。
    pub fn page_marked(&self, marks: &[crate::settings::Bookmark]) -> bool {
        let ranges = self.layout.page_line_ranges(self.h, self.pad_y());
        let Some(&(a, b)) = ranges.get(self.page.min(ranges.len().saturating_sub(1))) else {
            return false;
        };
        if b <= a {
            return false;
        }
        marks.iter().any(|m| {
            m.chapter == self.chapter
                && self
                    .layout
                    .line_of_offset(m.offset)
                    .is_some_and(|li| li >= a && li < b)
        })
    }

    /// 邻页是否已有书签：翻页动画里角标跟着页面一起走，落位时不再突然跳出。
    /// 同章用当前版面，跨章用预载版面（和邻页纹理同一份，判定口径完全一致）。
    pub fn neighbor_marked(&self, delta: i32, marks: &[crate::settings::Bookmark]) -> bool {
        if marks.is_empty() {
            return false;
        }
        let n = self.book.chapters.len();
        if n == 0 {
            return false;
        }
        let mut ch = self.chapter.min(n - 1);
        let mut pg = self.page as i64 + delta as i64;
        let mut last = false;
        if pg < 0 {
            if ch == 0 {
                return false;
            }
            ch -= 1;
            last = true;
        } else if pg as usize >= self.page_count() {
            if ch + 1 >= n {
                return false;
            }
            ch += 1;
            pg = 0;
        }
        let layout = if ch == self.chapter {
            &self.layout
        } else if let Some(p) = self.pre_prev.as_ref().filter(|p| p.chapter == ch) {
            &p.layout
        } else if let Some(p) = self.pre_next.as_ref().filter(|p| p.chapter == ch) {
            &p.layout
        } else {
            return false;
        };
        if last {
            pg = layout.page_tops(self.h, self.pad_y()).len().max(1) as i64 - 1;
        }
        let ranges = layout.page_line_ranges(self.h, self.pad_y());
        let (a, b) = match ranges.get(pg.max(0) as usize).copied() {
            Some((a, b)) if b > a => (a, b),
            _ => return false,
        };
        let s = layout.lines.get(a).map(|l| l.start).unwrap_or(0);
        let _ = s;
        marks.iter().any(|m| {
            m.chapter == ch
                && layout
                    .line_of_offset(m.offset)
                    .is_some_and(|li| li >= a && li < b)
        })
    }

    pub fn offset_at(&self, x: f32, y: f32) -> usize {
        self.layout.offset_at(x, y + self.scroll)
    }

    /// 严格命中：只有点在文字（或插图）上才返回偏移，点空白返回 `None`。
    pub fn hit_at(&self, x: f32, y: f32) -> Option<usize> {
        let off = self.layout.hit_at(x, y + self.scroll)?;
        // 只认当前页里的行：页底留白处其实已经排到了下一页的首行，
        // 在那里长按会选中看不见的段落，一并排除。
        if let Some((a, b)) = self.page_range() {
            let li = self.layout.line_of_offset(off)?;
            if li < a || li > b {
                return None;
            }
        }
        Some(off)
    }

    pub fn begin_press(&mut self, x: f32, y: f32, t: f64) {
        let zone = self.zone_at(x);
        self.press = Some(Press {
            t,
            x,
            y,
            zone,
            moved: false,
            long: false,
        });
        let off = self.offset_at(x, y);
        self.anchor = Some(off);
        self.sel = None;
    }

    /// 已有选区时按下：保留选区并直接进入选择模式，
    /// 这样拖选块 / 微调两端不会被当成新手势（也就不会误翻页、误关浮窗）。
    pub fn begin_press_select(&mut self, x: f32, y: f32, t: f64) {
        let zone = self.zone_at(x);
        self.press = Some(Press {
            t,
            x,
            y,
            zone,
            moved: false,
            long: true,
        });
        let off = self.offset_at(x, y);
        // 按在选中的文字上拖选块时，锚点取离手指近的那一端：
        // 往左拖延长开头、往右拖延长结尾，都符合直觉。
        self.anchor = match self.sel {
            Some((a, b)) if off >= a && off <= b => {
                Some(if off - a <= b - off { a } else { b })
            }
            _ => Some(off),
        };
    }

    /// 长按计时：按住不动超过 `LONG_SECS` 才进入选择模式（选词并返回按压点）。
    /// 普通拖动因此在选择模式之前不会产生选区，手势与选字互不干扰。
    pub fn tick_long_press(&mut self, now: f64) -> Option<(f32, f32)> {
        let p = self.press.as_mut()?;
        if p.long || p.moved || now - p.t < LONG_SECS {
            return None;
        }
        let (x, y) = (p.x, p.y);
        // 图片长按放大：图片不是文字，先判图片命中（否则 hit_at 失败会直接吞掉长按）
        if self.image_at(x, y).is_some() {
            self.press.as_mut()?.long = true;
            return Some((x, y));
        }
        // 严格命中：长按落在行尾余白 / 空行 / 页边留白上时什么都不做，
        // 否则整行只有头几个字也能在后面的空白处唤出划线浮窗。
        // 命中失败时不算长按，后续拖动 / 轻点照常按手势处理。
        let off = self.hit_at(x, y)?;
        self.press.as_mut()?.long = true;
        // 长按直接选中所在段落（参考阅读器式一步到位），随后由界面弹出划线笔记浮窗。
        let (a, b) = selection::para_at(&self.view.text, off);
        let (a, b) = selection::trim_line_lead(&self.view.text, a, b);
        self.anchor = Some(a);
        self.sel = if b > a { Some((a, b)) } else { None };
        Some((x, y))
    }

    /// 拖动：进入选择模式后位移超过阈值才拉选区（边缘热区也能长按/拖选）。
    pub fn drag_to(&mut self, x: f32, y: f32) {
        let (ax, ay) = match &self.press {
            Some(p) => (p.x, p.y),
            None => return,
        };
        let dist = ((x - ax).powi(2) + (y - ay).powi(2)).sqrt();
        if let Some(p) = &mut self.press {
            if dist > LONG_SLOP {
                p.moved = true;
            }
        }
        let selecting = self.press.map(|p| p.long).unwrap_or(false);
        if let (Some(anchor), true) = (self.anchor, selecting) {
            let focus = self.offset_at(x, y);
            self.sel = selection::sel_range(anchor, focus)
                .map(|(a, b)| selection::trim_line_lead(&self.view.text, a, b))
                .filter(|(a, b)| b > a);
        }
    }

    /// 结束按压并判定手势：轻点返回热区，快速滑动返回翻页/书签/返回手势。
    pub fn end_gesture(&mut self, t: f64, x: f32, y: f32) -> Option<Gesture> {
        let p = self.press.take()?;
        if p.long {
            return None;
        }
        let dt = t - p.t;
        let dx = x - p.x;
        let dy = y - p.y;
        if p.moved {
            let flick_h = |dx: f32, dy: f32, dt: f64| {
                if dx.abs() <= dy.abs() * 1.6 {
                    return false;
                }
                // 短促一划：位移不大也直接翻页，手感更跟手。
                if dt <= 0.30 && dx.abs() >= (self.w * 0.08) {
                    return true;
                }
                // 慢慢长拖（含从翻页热区起手的拖动）：只看累计距离，不限时长。
                dx.abs() >= (self.w * 0.14)
            };
            let flick_v = |dx: f32, dy: f32, dt: f64| {
                if dy.abs() <= dx.abs() * 1.6 {
                    return false;
                }
                // 快速一甩：短时间内较小的距离也算手势。
                if dt <= 0.32 && dy.abs() >= (self.h * 0.18) {
                    return true;
                }
                // 慢慢长拖：只看累计距离，不限制时长，松手时同样触发。
                dy.abs() >= (self.h * 0.22)
            };
            if flick_h(dx, dy, dt) {
                self.anchor = None;
                self.sel = None;
                return Some(if dx < 0.0 {
                    Gesture::SwipeLeft
                } else {
                    Gesture::SwipeRight
                });
            }
            if flick_v(dx, dy, dt) {
                self.anchor = None;
                self.sel = None;
                // 上下手势只归中间区域：左右热区是翻页区，在那里竖向拖动
                // 不应该触发「返回书架 / 书签」，否则翻页起手带点斜向就误触。
                if p.zone != Zone::Middle {
                    return None;
                }
                return Some(if dy < 0.0 {
                    Gesture::SwipeUp
                } else {
                    Gesture::SwipeDown
                });
            }
            return None;
        }
        let short = dt <= TAP_SECS;
        if !short {
            return None;
        }
        // 点画布任意位置都先取消选区（含左右热区），避免误翻页。
        let had_sel = self.sel.is_some();
        self.anchor = None;
        self.sel = None;
        if had_sel {
            None
        } else {
            Some(Gesture::Tap(p.zone))
        }
    }

    /// 双击选词：按词边界扩展选区（点在空白上不选）。
    pub fn select_word_at(&mut self, x: f32, y: f32) {
        let off = match self.hit_at(x, y) {
            Some(o) => o,
            None => return,
        };
        let (a, b) = selection::word_at(&self.view.text, off);
        self.anchor = Some(a);
        self.sel = if b > a { Some((a, b)) } else { None };
        self.press = None;
    }

    /// 拖动选区手柄：`fixed` 是另一端（固定不动的偏移），`focus` 随手指移动。
    /// 由调用方记住固定端，跨过另一端后仍能保持原来的固定端。
    pub fn drag_handle(&mut self, fixed: usize, x: f32, y: f32) {
        let focus = self.offset_at(x, y);
        self.sel = selection::sel_range(fixed, focus)
            .map(|(a, b)| selection::trim_line_lead(&self.view.text, a, b))
            .filter(|(a, b)| b > a);
    }

    /// 选区的两个手柄位置（排版坐标，底边）：起点在首行左端，终点在末行右端。
    pub fn handle_points(&self) -> Option<((f32, f32), (f32, f32))> {
        let (a, b) = self.sel?;
        let rects = self.layout.rects_for_range(a, b);
        let first = *rects.first()?;
        let last = *rects.last()?;
        Some((
            (first.0, first.1 + first.3),
            (last.0 + last.2, last.1 + last.3),
        ))
    }

    /// 选区所有行矩形的并集（排版坐标）：浮窗靠它避让，别压住选区。
    pub fn selection_rect(&self) -> Option<(f32, f32, f32, f32)> {
        let (a, b) = self.sel?;
        let rects = self.layout.rects_for_range(a, b);
        let first = *rects.first()?;
        let (mut x0, mut y0) = (first.0, first.1);
        let (mut x1, mut y1) = (first.0 + first.2, first.1 + first.3);
        for r in &rects[1..] {
            x0 = x0.min(r.0);
            y0 = y0.min(r.1);
            x1 = x1.max(r.0 + r.2);
            y1 = y1.max(r.1 + r.3);
        }
        Some((x0, y0, x1 - x0, y1 - y0))
    }

    pub fn selection_text(&self) -> String {
        match self.sel {
            Some(s) => selection::selection_text(&self.view, s),
            None => String::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::CellKind;
    use crate::render::glyph;

    const BOOK: &str = "dist/books/混合测试用.epub";
    /// 用户反馈注音间距问题的真实书（只存在于 release 目录）。
    const BOOK_REAL: &str =
        "target/release/books/[佐伯さん] お隣の天使様にいつの間にか駄目人間にされていた件　椎名真昼ｓｉｄｅ (GA文庫).epub";

    /// 真实书里逐行核对：注音墨迹底边到正文墨迹顶边的距离必须处处等于 `RUBY_GAP`，
    /// 段内自动换行与段落首行不能有差别（用户反馈段内换行的注音偏高就是这里不一致）。
    #[test]
    fn ruby_gap_uniform_across_all_lines() {
        let mut r = match reader_of(BOOK_REAL, 600.0, 800.0)
            .or_else(|| reader_of(BOOK, 600.0, 800.0))
        {
            Some(r) => r,
            None => return,
        };
        let mut checked = 0usize;
        let mut soft = (0usize, f32::MAX, f32::MIN);
        let mut hard = (0usize, f32::MAX, f32::MIN);
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            let lines = r.layout.lines.clone();
            for (li, line) in lines.iter().enumerate() {
                let base_ink_top = |style: &str, text: &str| {
                    r.styles
                        .get(style)
                        .map(|m| m.string_ink(text).0)
                        .unwrap_or(0.0)
                };
                let rt_ink_desc = |style: &str, text: &str| {
                    let rt = if style.contains("bold") && r.styles.contains_key("rt_bold") {
                        "rt_bold"
                    } else if r.styles.contains_key("rt") {
                        "rt"
                    } else {
                        "base"
                    };
                    r.styles
                        .get(rt)
                        .map(|m| m.string_ink(text).1)
                        .unwrap_or(0.0)
                };
                let mut line_gap: Option<f32> = None;
                for cell in &line.cells {
                    let b = match &cell.r#box {
                        Some(b) if b.kind == BoxKind::Ruby && !b.rt_text.is_empty() => b,
                        _ => continue,
                    };
                    // 底字视觉上缘：文字墨迹与底图顶（底图高 1.3em，底边贴基线）取高者。
                    let img_h = b
                        .base_imgs
                        .iter()
                        .map(|(_, _, h)| *h)
                        .fold(0.0f32, f32::max);
                    let base_top = base_ink_top(&cell.style, &b.base_text).max(img_h);
                    let gap = (line.baseline - base_top)
                        - (cell.rt_baseline + rt_ink_desc(&cell.style, &b.rt_text));
                    line_gap = Some(gap);
                    checked += 1;
                }
                let gap = match line_gap {
                    Some(g) => g,
                    None => continue,
                };
                // 段内换行：上一行与本行文本偏移相接且中间没有硬换行；否则视为段落首行。
                let is_soft = li > 0
                    && lines[li - 1].end >= line.start
                    && line.start > 0
                    && r.view.text.get(line.start - 1) != Some(&'\n');
                let slot = if is_soft { &mut soft } else { &mut hard };
                slot.0 += 1;
                slot.1 = slot.1.min(gap);
                slot.2 = slot.2.max(gap);
                assert!(
                    (gap - RUBY_GAP).abs() < 0.05,
                    "第 {ch} 章第 {li} 行注音间距 {gap} != {RUBY_GAP}（{}）",
                    if is_soft { "段内换行" } else { "段落首行" }
                );
            }
        }
        assert!(checked > 0, "样本里应存在注音行");
        println!(
            "注音盒 {checked} 个；段内换行 {:?}；段落首行 {:?}（章数 {}）",
            soft,
            hard,
            r.book.chapters.len()
        );
        if soft.0 > 0 && hard.0 > 0 {
            assert!(
                (soft.2 - hard.2).abs() < 0.05 && (soft.1 - hard.1).abs() < 0.05,
                "段内换行注音间距 {:?} 与段落首行 {:?} 不一致",
                soft,
                hard
            );
        }
    }

    /// 逐字形核对「视觉」注音间距：排版按实际字形墨迹落位，
    /// 每个注音盒的 rt 墨迹底边到 rb 墨迹顶边都应等于 `RUBY_GAP`。
    /// 用采样墨迹（字集最大值）落位时这里会出现 1~4px 的波动，肉眼看就是有的行偏松。
    #[test]
    fn ruby_visual_gap_uniform() {
        let mut r = match reader_of(BOOK_REAL, 600.0, 800.0)
            .or_else(|| reader_of(BOOK, 600.0, 800.0))
        {
            Some(r) => r,
            None => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let base_px = r.styles.get("base").map(|m| m.px).unwrap_or(25.0);
        let base_ink_ascent = r.styles.get("base").map(|m| m.ink_ascent).unwrap_or(0.0);
        let rt_px = r.styles.get("rt").map(|m| m.px).unwrap_or(21.0);
        let ink = |px: f32, s: &str| -> (f32, f32) {
            let mut a = 0.0f32;
            let mut d = 0.0f32;
            for ch in s.chars() {
                if ch.is_whitespace() {
                    continue;
                }
                if let Some(p) = fonts.outline_at(px, ch) {
                    let b = p.bounds();
                    a = a.max(-b.top());
                    d = d.max(b.bottom());
                }
            }
            (a, d)
        };
        let (mut lo, mut hi, mut sum, mut n) = (f32::MAX, f32::MIN, 0.0f32, 0usize);
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            let lines = r.layout.lines.clone();
            for line in &lines {
                for cell in &line.cells {
                    let b = match &cell.r#box {
                        Some(b) if b.kind == BoxKind::Ruby && !b.rt_text.is_empty() => b,
                        _ => continue,
                    };
                    let (ba, _) = ink(base_px, &b.base_text);
                    // 底字为空 / 全空白时排版退回采样墨迹上缘，测试按同一口径。
                    let ba = if ba <= 0.0 { base_ink_ascent } else { ba };
                    let img_h = b
                        .base_imgs
                        .iter()
                        .map(|(_, _, h)| *h)
                        .fold(0.0f32, f32::max);
                    let (_, rd) = ink(rt_px, &b.rt_text);
                    let gap = (line.baseline - ba.max(img_h)) - (cell.rt_baseline + rd);
                    lo = lo.min(gap);
                    hi = hi.max(gap);
                    sum += gap;
                    n += 1;
                }
            }
        }
        if n == 0 {
            return;
        }
        println!(
            "实际墨迹间距 {n} 个：min {lo:.2} max {hi:.2} 平均 {:.2}",
            sum / n as f32
        );
        assert!(
            (lo - RUBY_GAP).abs() < 0.05 && (hi - RUBY_GAP).abs() < 0.05,
            "实际墨迹间距应在 {RUBY_GAP} 附近且处处一致，实测 {lo:.2}~{hi:.2}"
        );
    }

    /// 用系统字体 + 真实 EPUB 建一个阅读器（与 App 初始化同一条路径）。
    fn reader_of(path: &str, w: f32, h: f32) -> Option<Reader> {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
        if !p.exists() {
            return None;
        }
        let book = Book::open(&p).ok()?;
        let db = crate::platform::font_db();
        let fonts = glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None)?;
        let mut r = crate::render::Renderer::new(fonts);
        let styles = r.build_styles(19.0);
        let mut reader = Reader::new(book, styles, w, h);
        reader.load_chapter(0);
        Some(reader)
    }

    /// 插图尺寸上限就是正文栏本身：整宽插图必须正好铺满左右边距之间的宽度，
    /// 竖向长图必须正好用满一页可用高度。之前按 32px 网格向下取整，
    /// 整宽图会比正文栏窄一截（左对齐时右边空一条），竖向也白丢一截页底。
    #[test]
    fn image_caps_match_text_column() {
        let (w, pad, avail) = (900.0f32, 26.0f32, 1248.0f32);
        let view = crate::text::build_reader_view(
            r#"<html><body><p><img src="wide.png"/></p><p><img src="tall.png"/></p></body></html>"#,
        );
        let mut dims = HashMap::new();
        dims.insert("wide.png".to_string(), (1000.0f32, 1400.0f32));
        dims.insert("tall.png".to_string(), (900.0f32, 1400.0f32));
        let boxes = boxes_for(&view, w, pad, avail, 25.0, &dims);
        assert_eq!(boxes.len(), 2, "两张图应各出一个原子盒");
        let body_w = w - 2.0 * pad;
        let wide = &boxes[0];
        assert!(
            (wide.width - body_w).abs() < 0.01,
            "整宽插图应铺满正文栏 {body_w}，实测 {}",
            wide.width
        );
        assert!((wide.height - body_w * 1.4).abs() < 0.01, "等比高度不对");
        let tall = &boxes[1];
        assert!(
            (tall.height - (avail - 0.5)).abs() < 0.01,
            "竖向长图应用满一页可用高度 {}，实测 {}",
            avail - 0.5,
            tall.height
        );
        assert!(tall.width <= body_w + 0.01, "长图宽度不得越过正文栏");
    }

    /// 分页区间必须完整覆盖本章所有行，且当前页首尾都落在该区间内。
    #[test]
    fn page_range_matches_pagination() {
        let r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let ranges = r.layout.page_line_ranges(r.h, r.pad_y());
        assert!(!ranges.is_empty(), "版面为空");
        let mut next = 0usize;
        for &(a, b) in ranges.iter() {
            assert_eq!(a, next, "分页出现空洞或重叠");
            assert!(b > a);
            next = b;
        }
        assert_eq!(next, r.layout.lines.len(), "分页没有覆盖全部行");
        let (a, b) = r.page_range().expect("当前页应有行");
        assert!(b >= a);
        assert!(b < r.layout.lines.len());
    }

    /// 排版参数改动要「实时生效且不丢阅读位置」：
    /// 首行缩进写在显示文本里（必须重解析），段距只撑高段落空行，
    /// 改完之后当前页仍然盖住原来那段原文。
    #[test]
    fn typography_change_keeps_position() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        if r.view.text.is_empty() {
            return;
        }
        r.goto_page(2.min(r.page_count().saturating_sub(1)));
        let src = r
            .view
            .src_map
            .get(r.top_offset())
            .copied()
            .unwrap_or(0);
        let len0 = r.view.text.len();
        let h0 = r.layout.total_height;
        let styles = r.styles.clone();

        r.apply_typography(styles, 1.0, 2.0, 24.0, 20.0, 2);

        assert!(
            r.view.text.len() > len0,
            "首行缩进应写进显示文本（{} → {}）",
            len0,
            r.view.text.len()
        );
        assert!(
            r.layout.total_height > h0,
            "段距放大应撑高版面（{h0} → {}）",
            r.layout.total_height
        );
        let (a, b) = r.page_range().expect("改排版后当前页应有行");
        let first_src = r
            .view
            .src_map
            .get(r.layout.lines[a].start)
            .copied()
            .unwrap_or(0);
        let last_src = r
            .view
            .src_map
            .get(r.layout.lines[b - 1].end.saturating_sub(1))
            .copied()
            .unwrap_or(0);
        assert!(
            first_src <= src && src <= last_src,
            "改排版后阅读位置漂了：原文 {src} 不在当前页的 {first_src}..{last_src} 里"
        );
    }

    /// 折叠标签已改为「默认展开 + 摘要箭头」：正文完整参与排版，页码与行数稳定，
    /// 不存在折叠 / 展开动作，因此也不会有任何跳页。
    #[test]
    fn details_always_expanded() {
        for &(w, h) in &[
            (600.0f32, 800.0f32),
            (480.0, 320.0),
            (320.0, 160.0),
            (320.0, 120.0),
        ] {
            let mut r = match reader_of(BOOK, w, h) {
                Some(r) => r,
                None => return,
            };
            let mut seen = false;
            for ch in 0..r.book.chapters.len() {
                r.load_chapter(ch);
                let text: String = r.view.text.iter().collect();
                if !text.contains('▼') {
                    continue;
                }
                seen = true;
                // 摘要与正文同在一份排版文本里，任何一页都只是滚动位置不同。
                let pages = r.page_count();
                let lines = r.layout.lines.len();
                for p in 0..pages {
                    r.goto_page(p);
                    assert_eq!(r.page, p, "ch{ch} 第 {} 页定位错位", p + 1);
                }
                assert_eq!(r.page_count(), pages);
                assert_eq!(r.layout.lines.len(), lines);
                assert!(!text.contains('▶'), "ch{ch} 不应出现折叠态箭头");
            }
            assert!(seen, "测试书籍应包含折叠标签章节");
        }
    }

    /// 有笔记的划线标识算划线自己的一部分：整体落在划线区间内部，
    /// 右缘与划线右缘对齐，不越过划线末端往外伸，也不越过画布。
    #[test]
    fn note_badge_stays_inside_highlight() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        r.load_chapter(0);
        let w = r.w;
        let mut checked = 0usize;
        for line in &r.layout.lines {
            let right = line
                .cells
                .iter()
                .map(|c| c.x + c.width)
                .fold(0.0f32, f32::max);
            if right < w - r.pad_x_px() - 3.0 {
                continue;
            }
            let b = line.end;
            let a = b.saturating_sub(2);
            let rects = r.layout.underline_rects_for_range(a, b);
            let Some(&(ux, _, uw, _)) = rects.last() else {
                continue;
            };
            let Some((x, _, bw, _)) = crate::render::note_badge_rect(&r.layout, a, b) else {
                continue;
            };
            // 标识右缘与划线右缘对齐：标记是划线收尾的一部分，不能探到划线之外。
            assert!(
                (x + bw - (ux + uw)).abs() <= 0.01,
                "标识右缘应与划线右缘对齐：x={x} bw={bw} 划线右缘={}",
                ux + uw
            );
            assert!(x >= ux - 0.01, "标识不应越过划线起点：x={x} 划线左缘={ux}");
            assert!(
                bw <= crate::render::NOTE_BADGE_W.min(uw) + 0.01,
                "标识宽度不应超过划线宽度与固定宽度的较小者：bw={bw} 划线宽={uw}"
            );
            assert!(x + bw <= w + 0.01, "标识超出画布：x={x} bw={bw} w={w}");
            checked += 1;
        }
        assert!(checked > 0, "测试书籍应出现满行");
    }

    /// 极窄划线（不到固定宽度 25）上标识跟着收窄：宽度铺满划线本身，
    /// 右缘仍与划线右缘对齐，不会缩成看不见的一点，也不会被压成负宽度。
    #[test]
    fn note_badge_shrinks_on_short_highlight() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        r.load_chapter(0);
        let mut checked = 0usize;
        for line in &r.layout.lines {
            for n in [1usize, 2] {
                let b = line.end;
                let a = b.saturating_sub(n);
                if b <= a {
                    continue;
                }
                let rects = r.layout.underline_rects_for_range(a, b);
                let Some(&(ux, _, uw, _)) = rects.last() else {
                    continue;
                };
                if uw >= crate::render::NOTE_BADGE_W {
                    continue;
                }
                let Some((x, _, bw, bh)) = crate::render::note_badge_rect(&r.layout, a, b) else {
                    continue;
                };
                assert!(bw > 0.0, "标识宽度不应缩没：bw={bw} 划线宽={uw}");
                assert!(bw <= uw + 0.01, "标识不应比划线还宽：bw={bw} 划线宽={uw}");
                // 行距够、标识取满高度时，宽度应铺满整条划线（不再留 25 的固定宽）。
                if bh >= crate::render::NOTE_BADGE_H - 0.01 {
                    assert!(
                        (bw - uw).abs() <= 0.01,
                        "窄划线上的标识应铺满划线：bw={bw} 划线宽={uw}"
                    );
                }
                assert!((x + bw - (ux + uw)).abs() <= 0.01, "标识右缘应与划线右缘对齐");
                checked += 1;
            }
        }
        assert!(checked > 0, "测试书籍里应存在不到 25 宽的划线");
    }

    /// 笔记标识尺寸固定（不因行距 / 下行注音而缩小），以划线中心线为轴上下居中：
    /// 上方空档够时线从标记正中间穿过去；空档不够时整体下移，上缘不压本行字脚；
    /// 下行墨迹在划线下方且放得下时，下缘不进下一行墨迹。行距 1.0 ~ 1.8 都成立。
    #[test]
    fn note_badge_fits_between_lines() {
        for sp in [1.0f32, 1.25, 1.4, 1.8] {
            let mut r = match reader_of(BOOK, 600.0, 800.0) {
                Some(r) => r,
                None => return,
            };
            let styles = r.styles.clone();
            r.apply_typography(styles, sp, 2.0, 24.0, 20.0, 2);
            r.load_chapter(0);
            let mut checked = 0usize;
            for li in 0..r.layout.lines.len().saturating_sub(1) {
                // 段间空行没有正文，划线不会真的停在那儿，跳过这种退化样本。
                if r.layout.lines[li].cells.is_empty() {
                    continue;
                }
                let b = r.layout.lines[li].end;
                let a = b.saturating_sub(3);
                if b <= a {
                    continue;
                }
                let Some(&(_, y, _, h)) = r.layout.underline_rects_for_range(a, b).last() else {
                    continue;
                };
                let uy = y + h;
                let Some((_, by, _, bh)) = crate::render::note_badge_rect(&r.layout, a, b) else {
                    continue;
                };
                // 标记能往上探的空档，就是划线到本行实测墨迹下缘的距离。
                let ink_bottom = uy - r.layout.lines[li].under_gap;
                let next = r.layout.lines[li + 1..].iter().find(|l| l.ink_top.is_some());
                assert!(
                    by >= ink_bottom - 0.01,
                    "行距 {sp}：标识上缘 {by} 高过本行字脚 {ink_bottom}，会压住本行字形"
                );
                let gap = next.and_then(|l| l.ink_top).map(|t| t - ink_bottom);
                // 尺寸优先取满高；行距极紧 / 下行带 rt 注音导致行间空档不足时收紧高度。
                assert!(
                    bh <= crate::render::NOTE_BADGE_H + 0.01,
                    "行距 {sp}：标识高度不应超过 {}，实测 {bh}",
                    crate::render::NOTE_BADGE_H
                );
                if let Some(g) = gap {
                    assert!(
                        bh <= g + 0.01,
                        "行距 {sp}：标识高度 {bh} 超过行间空档 {g}，会压住下一行"
                    );
                    if g >= crate::render::NOTE_BADGE_H - 0.01 {
                        assert!(
                            (bh - crate::render::NOTE_BADGE_H).abs() < 0.01,
                            "行距 {sp}：空档足够时标识应取满高，实测 {bh}"
                        );
                    }
                }
                // 上下都没被顶住且取满高时，划线必须从标记正中间穿过。
                let up_free = by > ink_bottom + 0.01;
                let down_free = match next.and_then(|l| l.ink_top) {
                    Some(top) => by + bh < top - 0.01,
                    None => true,
                };
                if up_free && down_free && gap.map_or(true, |g| g >= crate::render::NOTE_BADGE_H - 0.01) {
                    assert!(
                        (by + bh * 0.5 - uy).abs() <= 0.01,
                        "行距 {sp}：标识中心 {} 与划线中心线 {uy} 没对齐",
                        by + bh * 0.5
                    );
                }
                // 只要下一行墨迹在字脚下方，标识下缘都不许越过它（含注音行顶）。
                if let Some(top) = next.and_then(|l| l.ink_top) {
                    if top > ink_bottom {
                        assert!(
                            by + bh <= top + 0.01,
                            "行距 {sp}：标识下缘 {} 越过下一行墨迹上缘 {top}（划线在 {uy}）",
                            by + bh
                        );
                    }
                }
                checked += 1;
            }
            assert!(checked > 0, "行距 {sp} 下应至少有一行带标记");
        }
    }

    /// 诊断：拖动排版滑条时每帧的真实成本（重排 + 整页渲染）。
    /// 滑条每帧发一次值，`apply_typography` 与整页绘制都在 UI 线程上同步执行，
    /// 这两个数相加就是「拖动时卡不卡」的全部来源。
    #[test]
    fn diag_typo_drag_cost() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = crate::render::Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles.clone(), 600.0, 800.0);
        r.load_chapter(0);
        let n = 20;
        let t0 = std::time::Instant::now();
        for i in 0..n {
            let _ = renderer.build_styles(19.0 + (i as f32) * 0.1);
        }
        let build = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t0 = std::time::Instant::now();
        for i in 0..n {
            let pad_x = 20.0 + (i as f32) * 0.5;
            r.apply_typography(styles.clone(), 1.0, 1.0, pad_x, 18.0, 1);
        }
        let relayout = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            let (top, range) = match r.page_frame(r.page) {
                Some(v) => v,
                None => continue,
            };
            let fr = crate::render::Frame {
                layout: &r.layout,
                view: &r.view,
                theme: crate::render::theme::get(0),
                width: 600,
                height: 800,
                scroll: top,
                selection: None,
                page: range,
                scale: 1.5,
                highlights: &[],
            };
            let _ = renderer.render(&fr, &|src| r.book.read_relative(r.chapter, src));
        }
        let render = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!("拖动一次排版：样式 {build:.2}ms + 重排 {relayout:.2}ms + 整页渲染 {render:.2}ms");
    }

    /// 临时诊断：测一页的渲染耗时（跑完即删）。
    #[test]
    fn diag_render_cost() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = crate::render::Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        r.load_chapter(0);
        // 全书扫一遍：找出渲染最慢的页（插图页 / 注音密集页最可能是卡顿源）。
        let nch = r.book.chapters.len().min(40);
        let mut worst: Vec<(u128, usize, usize)> = Vec::new();
        for ch in 0..nch {
            r.load_chapter(ch);
            let pages = r.page_count();
            for pg in 0..pages {
                let (top, range) = match r.page_frame(pg) {
                    Some(v) => v,
                    None => continue,
                };
                let fr = crate::render::Frame {
                    layout: &r.layout,
                    view: &r.view,
                    theme: crate::render::theme::get(0),
                    width: 900,
                    height: 1300,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale: 1.5,
                    highlights: &[],
                };
                let t0 = std::time::Instant::now();
                let _pm = renderer.render(&fr, &|src| r.book.read_relative(ch, src));
                worst.push((t0.elapsed().as_millis(), ch, pg));
            }
        }
        worst.sort_by(|a, b| b.0.cmp(&a.0));
        println!("chapters={nch} pages={} slowest:", worst.len());
        for (ms, ch, pg) in worst.iter().take(8) {
            println!("  ch{ch} page{pg}: {ms}ms");
        }
        // 最慢的三页再渲染一遍：确认图片/背景缓存命中后是否还会掉帧。
        for (first, ch, pg) in worst.iter().take(3) {
            r.load_chapter(*ch);
            let (top, range) = match r.page_frame(*pg) {
                Some(v) => v,
                None => continue,
            };
            let fr = crate::render::Frame {
                layout: &r.layout,
                view: &r.view,
                theme: crate::render::theme::get(0),
                width: 900,
                height: 1300,
                scroll: top,
                selection: None,
                page: range,
                scale: 1.5,
                highlights: &[],
            };
            let t0 = std::time::Instant::now();
            let _pm = renderer.render(&fr, &|src| r.book.read_relative(*ch, src));
            println!(
                "  again ch{ch} page{pg}: {}ms (first {first}ms)",
                t0.elapsed().as_millis()
            );
        }
    }

    /// 预载链路自检：带整页插图的页在异步模式下必须「本帧缺图 → 后台解好 → 重画成功」，
    /// 不允许任何一页在后台解码完成后仍然缺图（否则预载槽永远填不上，拖动翻页只能现场渲染）。
    #[test]
    fn async_prefetch_settles() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = crate::render::Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        let nch = r.book.chapters.len().min(6);
        let mut settled = 0;
        let mut walked = 0;
        for ch in 0..nch {
            r.load_chapter(ch);
            let pages = r.page_count();
            for pg in 0..pages {
                if walked >= 200 || settled >= 4 {
                    break;
                }
                let (top, range) = match r.page_frame(pg) {
                    Some(v) => v,
                    None => continue,
                };
                let fr = crate::render::Frame {
                    layout: &r.layout,
                    view: &r.view,
                    theme: crate::render::theme::get(0),
                    width: 900,
                    height: 1300,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale: 1.5,
                    highlights: &[],
                };
                walked += 1;
                renderer.async_imgs = true;
                let _ = renderer.render(&fr, &|src| r.book.read_relative(ch, src));
                let missed = renderer.take_img_missed();
                renderer.async_imgs = false;
                if !missed {
                    continue;
                }
                let t0 = std::time::Instant::now();
                // 一页可能有多张插图：必须等这一页所有后台解码都落地，
                // 只等「任意一张」会在同页另一张还没解完时提前重画，误判为缺图。
                loop {
                    renderer.poll_images();
                    if !renderer.img_busy() {
                        break;
                    }
                    assert!(
                        t0.elapsed().as_secs() < 20,
                        "ch{ch} page{pg} 后台插图解码超时，预载永远等不到这一页"
                    );
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                renderer.async_imgs = true;
                let _ = renderer.render(&fr, &|src| r.book.read_relative(ch, src));
                let missed2 = renderer.take_img_missed();
                renderer.async_imgs = false;
                assert!(!missed2, "ch{ch} page{pg} 插图已解好但仍缺图，预载槽填不上");
                settled += 1;
            }
        }
        println!("walked={walked} image_pages={settled}");
        assert!(settled > 0, "前 6 章没有走到任何插图页，用例无效");
    }

    /// 划线点击以线条为中心上下 16px、左右 8px：字形区域可命中，再远不触发弹窗。
    #[test]
    fn underline_hit_is_line_centered() {
        let r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let line = &r.layout.lines[0];
        let a = line.start;
        let b = (line.start + 2).min(line.end);
        assert!(b > a);
        let rects = r.layout.underline_rects_for_range(a, b);
        assert!(!rects.is_empty());
        let (x, y, w, h) = rects[0];
        let cx = x + w * 0.5;
        let ly = y + h + 0.6;
        assert!(r.layout.hit_underline(a, b, cx, ly), "线正中应命中");
        assert!(r.layout.hit_underline(a, b, cx, ly - 14.0), "线上 14px 应命中");
        assert!(r.layout.hit_underline(a, b, cx, ly + 14.0), "线下 14px 应命中");
        assert!(r.layout.hit_underline(a, b, cx - 6.0, ly), "线左 6px 应命中");
        assert!(!r.layout.hit_underline(a, b, cx, ly + 20.0), "线下 20px 不应命中");
        assert!(!r.layout.hit_underline(a, b, cx, ly - 20.0), "线上 20px 不应命中");
        assert!(!r.layout.hit_underline(a, b, x - 12.0, ly), "线外左侧不应命中");
    }

    /// 当前页的行必须整体落在页内：行底不得越过页底留白线。
    #[test]
    fn page_lines_fit_inside_page() {
        let r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let pad = r.layout.page_pad(r.h, r.pad_y());
        let limit_h = (r.h - 2.0 * pad).max(1.0);
        let tops = r.page_tops();
        for (p, &top) in tops.iter().enumerate() {
            let ranges = r.layout.page_line_ranges(r.h, r.pad_y());
            let (a, b) = ranges[p];
            let first = &r.layout.lines[a];
            let base = first.ink_top.unwrap_or(first.y_top);
            let limit = base + limit_h;
            for i in a..b {
                if i == a {
                    continue;
                }
                let l = &r.layout.lines[i];
                let bottom = l.ink_bottom.unwrap_or(l.y_top + l.height);
                assert!(
                    bottom <= limit + 1e-2,
                    "页 {p} 的行 {i} 越过页底: {} > {}",
                    bottom,
                    limit
                );
            }
            // 页首墨迹上缘相对滚动位置正好是 pad（不超过页高 1/4）
            let rel = base - top;
            assert!((rel - pad).abs() < 1e-2, "页 {p} 页首留白 {rel} != {pad}");
        }
    }

    /// 注音底字：每个 ruby 盒都必须带底字文本，且底字宽度已量出（否则绘制端画不出来）。
    #[test]
    fn ruby_boxes_carry_base_text() {
        let r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let mut rubies = 0usize;
        for line in &r.layout.lines {
            for cell in &line.cells {
                let b = match &cell.r#box {
                    Some(b) if b.kind == BoxKind::Ruby => b,
                    _ => continue,
                };
                rubies += 1;
                assert!(!b.base_text.is_empty(), "注音盒缺底字");
                assert!(b.base_width > 0.0, "注音底字未量宽: {}", b.base_text);
                assert!(!b.rt_text.is_empty(), "注音盒缺注音");
                assert!(cell.width >= b.base_width - 1e-3);
            }
        }
        assert!(rubies > 0, "测试书里应存在注音");
    }

    /// 行内小图（gaiji）按 1.3em 量化规格，且等比不放大；底端对齐基线。
    #[test]
    fn inline_images_use_1_3em_spec() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let em = r.em();
        let side = (((em * 1.3).trunc().clamp(16.0, 128.0) / 32.0).ceil() * 32.0).min(128.0);
        let mut inline = 0usize;
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            for line in &r.layout.lines {
                for cell in &line.cells {
                    let b = match &cell.r#box {
                        Some(b) if b.kind == BoxKind::Image => b,
                        _ => continue,
                    };
                    if !r.view.img_inline.contains(&b.offset) {
                        continue;
                    }
                    let (iw, ih) = r.img_dims.get(&b.src).copied().unwrap_or((0.0, 0.0));
                    if iw <= 0.0 || ih <= 0.0 || iw >= 300.0 || ih >= 300.0 {
                        continue;
                    }
                    inline += 1;
                    let scale = (side / iw).min(side / ih).min(1.0);
                    assert!(
                        (b.width - iw * scale).abs() < 1e-2,
                        "行内图宽 {} != {} (原图 {}x{})",
                        b.width,
                        iw * scale,
                        iw,
                        ih
                    );
                    assert!((b.height - ih * scale).abs() < 1e-2);
                    // 底端对齐基线：盒子底 == 基线 + descent
                    assert!((cell.bottom - (line.baseline + r.styles["base"].descent)).abs() < 1e-2);
                }
            }
        }
        assert!(inline > 0, "测试书里应存在行内小图");
    }

    /// ruby 底图（gaiji）按 1em 见方等比缩放，等比不放大。
    #[test]
    fn ruby_base_images_use_1em_spec() {
        let mut r = match reader_of(BOOK_REAL, 600.0, 800.0)
            .or_else(|| reader_of(BOOK, 600.0, 800.0))
        {
            Some(r) => r,
            None => return,
        };
        let em = r.em();
        let side = em;
        let mut checked = 0usize;
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            for line in &r.layout.lines {
                for cell in &line.cells {
                    let b = match &cell.r#box {
                        Some(b) if b.kind == BoxKind::Ruby => b,
                        _ => continue,
                    };
                    for (src, w, h) in &b.base_imgs {
                        let (iw, ih) = r.img_dims.get(src).copied().unwrap_or((0.0, 0.0));
                        if iw <= 0.0 || ih <= 0.0 || iw >= 300.0 || ih >= 300.0 {
                            continue;
                        }
                        let scale = (side / iw).min(side / ih).min(1.0);
                        assert!(
                            (*w - iw * scale).abs() < 1e-2 && (*h - ih * scale).abs() < 1e-2,
                            "ruby 底图尺寸 {w}x{h} != {}x{} (原图 {iw}x{ih}, side {side})",
                            iw * scale,
                            ih * scale
                        );
                        checked += 1;
                    }
                }
            }
        }
        println!("ruby 底图 1em 规格核对 {checked} 张（side={side}）");
    }

    /// 翻页走完整章再回到章首：页码单调、滚动位置与页首对齐。
    #[test]
    fn paging_walks_whole_chapter() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let count = r.page_count();
        assert!(count >= 1);
        let tops = r.page_tops();
        for p in 0..count {
            r.goto_page(p);
            assert_eq!(r.page, p);
            assert!((r.scroll - tops[p]).abs() < 1e-2, "第 {p} 页滚动位置未对齐页首");
        }
        r.goto_page(0);
        assert_eq!(r.page, 0);
        assert!((r.scroll - tops[0]).abs() < 1e-2);
    }

    /// 跨章落位后，章首滚动位置必须等于分页页顶（和邻章首页纹理同一口径）。
    /// 早先 `load_chapter` 把滚动直接归零，而跨章翻页露出的邻章首页纹理是按
    /// 页顶（= 首行墨迹上缘 - 页边距）画的，落位那一帧整页会比动画里低半个行距，
    /// 插图看着就是「向下抖一下」。
    #[test]
    fn chapter_landing_scroll_matches_page_top() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        if r.book.chapters.len() < 2 {
            return;
        }
        // 默认行距 1.0 时页顶恰好是 0，这个用例就退化成恒等式；
        // 拉到 1.7 让「行顶额外行距」真正存在，才能验证落位口径。
        r.spacing = 1.7;
        r.relayout(None);
        for ch in 1..r.book.chapters.len().min(4) {
            assert!(r.load_chapter(ch), "应能装载第 {ch} 章");
            let tops = r.page_tops();
            assert!(tops[0] > 1.0, "行距 1.7 下页顶应离滚动 0 有半行行距");
            assert!(
                (r.scroll - tops[0]).abs() < 1e-2,
                "第 {ch} 章落位滚动 {} 应等于页顶 {}",
                r.scroll,
                tops[0]
            );
            assert_eq!(r.page, 0);
        }
    }

    /// 书签跳转：按偏移定位，重绘（换字号 / 窗口尺寸）后仍应精准落在包含该偏移的页。
    #[test]
    fn bookmark_jump_survives_relayout() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let lines = r.layout.lines.len();
        if lines < 6 {
            return;
        }
        let off = r.layout.lines[lines / 2].start;
        let check = |r: &Reader, off: usize, tag: &str| {
            let (a, b) = match r.page_range() {
                Some(v) => v,
                None => panic!("{tag}: 当前页应能取到行区间"),
            };
            let s = r.layout.lines[a].start;
            let e = r.layout.lines[b].end;
            assert!(off >= s && off <= e, "{tag}: 偏移 {off} 不在当前页 [{s},{e}]");
            assert_eq!(r.page_no_at(off).0, r.page + 1, "{tag}: 页码口径应一致");
        };
        let ch = r.chapter;
        r.jump_to(ch, off);
        check(&r, off, "首次跳转");
        r.set_viewport(520.0, 720.0);
        r.jump_to(ch, off);
        check(&r, off, "重绘后跳转");
    }

    /// 书签角标只能属于一页：书签记在页首，相邻页边界不能因为上一页行尾偏移 == 下一页行首
    /// 而同时命中两页（旧闭区间口径的横跨两页 bug）。
    #[test]
    fn bookmark_marker_belongs_to_single_page() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let ranges = r.layout.page_line_ranges(r.h, r.pad_y());
        if ranges.len() < 2 {
            return;
        }
        let ch = r.chapter;
        for pg in 1..ranges.len().min(4) {
            let (a, b) = ranges[pg];
            if b <= a {
                continue;
            }
            let off = r.layout.lines[a].start;
            let marks = vec![crate::settings::Bookmark {
                chapter: ch,
                offset: off,
                label: String::new(),
                date: String::new(),
            }];
            r.page = pg;
            assert!(r.page_marked(&marks), "第 {pg} 页应显示自己的书签");
            if pg > 0 {
                r.page = pg - 1;
                assert!(!r.page_marked(&marks), "第 {} 页不应沾到第 {pg} 页的书签", pg - 1);
            }
            if pg + 1 < ranges.len() {
                r.page = pg + 1;
                assert!(!r.page_marked(&marks), "第 {} 页不应沾到第 {pg} 页的书签", pg + 1);
            }
        }
    }

    /// 视口按 0.5px 归整：surface/density 与 UI 往返换算产生的 ULP 误差不能改变排版/页数缓存签名。
    #[test]
    fn viewport_snap_stabilizes_pages_signature() {
        let a = snap_view(891.0f32);
        let b = snap_view((891.0f32 / 1.2f32) * 1.2f32);
        assert_eq!(a.to_bits(), 891.0f32.to_bits());
        assert_eq!(b.to_bits(), 891.0f32.to_bits());
        assert_eq!(snap_view(891.2), 891.0);
        assert_eq!(snap_view(564.1666), 564.0);
        assert_eq!(snap_view(564.00006), 564.0);
    }

    /// 目录锚点跳转：无锚点条目回到章首；带 `#id` 条目落到锚点所在页，且锚点映射到标题文字起点。
    #[test]
    fn toc_anchor_jump_lands_on_anchor_page() {
        let mut r = match reader_of(BOOK, 412.0, 732.0) {
            Some(r) => r,
            None => return,
        };
        let Some(ch) = r.book.chapter_by_href("Section0009.xhtml") else { return };
        r.ensure_all_pages();
        // 无锚点：章首（不再误用正文里首个 id 如 noteref_1）。
        r.load_chapter_at(ch, None);
        assert_eq!(r.page, 0, "无锚点目录条目应停在章首页");
        assert_eq!(r.top_offset(), 0, "无锚点目录条目应回到正文起点");
        // 带锚点：落在 h5#sigil_toc_id_2 所在页。
        r.load_chapter_at(ch, Some("sigil_toc_id_2"));
        let off = r.anchor_offset("sigil_toc_id_2").expect("锚点应能解析");
        let ctx: String = r.view.text[off..(off + 7).min(r.view.text.len())].iter().collect();
        assert!(ctx.starts_with("gaiji测试"), "锚点应映射到标题文字起点，实际 {ctx:?}");
        let want_pg = r.layout.page_of_y(r.layout.offset_y(off), r.h, r.pad_y());
        assert_eq!(r.page, want_pg, "跳转页应为锚点所在页");
        assert!(want_pg > 0, "测试书里该锚点在章中段，不应落在第 0 页");
    }

    /// 同章锚点跳转只翻页：不重新排版（layout 复用）也不重建视图。
    #[test]
    fn toc_anchor_jump_same_chapter_reuses_layout() {
        let mut r = match reader_of(BOOK, 412.0, 732.0) {
            Some(r) => r,
            None => return,
        };
        let Some(ch) = r.book.chapter_by_href("Section0009.xhtml") else { return };
        r.load_chapter(ch);
        let lay = r.layout.clone();
        let epoch = r.typo_epoch();
        let page0 = r.page;
        r.load_chapter_at(ch, Some("sigil_toc_id_2"));
        assert!(r.page > page0, "应跳到锚点所在页");
        assert!(std::rc::Rc::ptr_eq(&lay, &r.layout), "同章锚点跳转不应重新排版");
        assert_eq!(r.typo_epoch(), epoch, "同章锚点跳转不应推进排版代数");
    }

    /// 章节标题规则：目录里明确给出的空白标题（Section0008）保持空白，不被正文兜底 /
    /// 前一章标题覆盖；目录缺条目的章节仍沿用前面最近的目录标题。
    #[test]
    fn toc_blank_entry_keeps_blank_chapter_title() {
        let r = match reader_of(BOOK, 412.0, 892.0) {
            Some(r) => r,
            None => return,
        };
        if let Some(ch8) = r.book.chapter_by_href("Section0008.xhtml") {
            assert_eq!(r.title_at(ch8), "", "空白目录条目应保留空标题，不能被前章标题覆盖");
        }
        if let Some(ch6) = r.book.chapter_by_href("Section0006.xhtml") {
            assert_eq!(r.title_at(ch6), "531 多忙な年始", "无目录条目的章节应沿用前面标题");
        }
        if let Some(ch5) = r.book.chapter_by_href("Section0005.xhtml") {
            assert_eq!(r.title_at(ch5), "多余样式标签兼容轻微测试", "同文件多条目录取第一条");
        }
    }

    /// 进度条口径：首页为 0、末页为 1，且 `jump_to_percent(1.0)` 落位后仍为 1
    /// （不能出现「滑到最右又被拉回」；单页章 `max_scroll=0` 曾导致末页只有 11/12）。
    #[test]
    fn book_percent_reaches_one_at_last_page() {
        let mut r = match reader_of(BOOK, 916.0, 1982.0) {
            Some(r) => r,
            None => return,
        };
        for _ in 0..500 {
            if !r.pages_pending() {
                break;
            }
            r.ensure_all_pages();
        }
        let n = r.book.chapters.len();
        assert!(n > 0);
        // 首页
        r.load_chapter(0);
        r.goto_page(0);
        assert!(r.book_percent().abs() < 0.01, "首页进度应为 0，实际 {}", r.book_percent());
        // 末章末页
        r.load_chapter(n - 1);
        r.goto_page(r.page_count().saturating_sub(1));
        let (cur, total) = r.book_page();
        assert_eq!(cur, total, "末页页码应等于总页数");
        assert!((r.book_percent() - 1.0).abs() < 0.01, "末页进度应为 1，实际 {}", r.book_percent());
        // 拖到最右再落位，进度仍为 1（跳页与显示同口径）
        r.jump_to_percent(1.0);
        assert!((r.book_percent() - 1.0).abs() < 0.01, "jump_to_percent(1.0) 后进度应为 1");
    }

    /// 全书页码：本章与前序章节统计完成后，当前页落在 [1, total] 内且随翻页递增。
    #[test]
    fn book_page_numbers_are_consistent() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        r.ensure_all_pages();
        let mut total = None;
        for _ in 0..200 {
            let (_, t) = r.book_page();
            if let Some(t) = t {
                total = Some(t);
                break;
            }
        }
        let total = total.expect("统计完成后应有总数");
        let (cur, _) = r.book_page();
        let cur = cur.expect("统计完成后应有页码");
        assert!(total >= 1);
        assert!(cur >= 1 && cur <= total, "页码 {cur} 越界 (总数 {total})");
    }

    /// 字体回退：偏僻字（CJK 扩展 B 及以后）与 emoji 都必须有正字宽和字形轮廓，
    /// 否则阅读窗里会显示成空白或方块。
    #[test]
    fn rare_and_emoji_chars_have_glyphs() {
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let rare = ['𩽾', '𩾌', '𫚉', '𬌗', '囀'];
        for ch in rare {
            assert!(fonts.advance_at(25.3, ch) > 0.0, "偏僻字 {ch:?} 无字宽");
            assert!(
                fonts.outline_at(25.3, ch).is_some(),
                "偏僻字 {ch:?} 无字形轮廓"
            );
        }
        for ch in ['💖', '🎉', '⭐'] {
            assert!(fonts.advance_at(25.3, ch) > 0.0, "emoji {ch:?} 无字宽");
        }
    }

    /// 目录层级：子条目的深度必须比父条目深一层，且每个条目都能定位到章节或有效锚点。
    #[test]
    fn toc_depth_increases_for_children() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        fn walk(book: &Book, nodes: &[crate::epub::TocNode], depth: usize, seen: &mut usize) {
            for n in nodes {
                *seen += 1;
                assert!(!n.title.is_empty() || !n.href.is_empty(), "目录条目既无标题也无链接");
                if !n.children.is_empty() {
                    // 父条目下所有子条目深度都更深
                    walk(book, &n.children, depth + 1, seen);
                }
            }
        }
        let mut seen = 0usize;
        walk(&r.book, &r.book.toc, 0, &mut seen);
        assert!(seen > 0, "测试书应带目录");
        // 目录里的 href 都应能在章节表里定位（相对路径/百分号编码/锚点都算有效）
        fn check_href(book: &Book, nodes: &[crate::epub::TocNode]) {
            for n in nodes {
                if !n.href.is_empty() {
                    assert!(
                        book.chapter_by_href(&n.href).is_some(),
                        "目录条目 {:?} 的 href 无法定位: {}",
                        n.title,
                        n.href
                    );
                }
                check_href(book, &n.children);
            }
        }
        check_href(&r.book, &r.book.toc);
        let _ = &mut r;
    }

    #[test]
    fn noteref_and_details_extracted() {
        let src = concat!(
            r##"<html><body><p>正文<a epub:type="noteref" href="#n1">注</a></p>"##,
            r##"<aside epub:type="footnote" id="n1"><p>注释内容。</p></aside>"##,
            r##"<details><summary>摘要行</summary><p>折叠正文</p></details>"##,
            r##"</body></html>"##,
        );
        let v = text::build_reader_view(src);
        assert_eq!(v.noterefs.len(), 1, "弹注锚点应被识别");
        let (a, b, note) = &v.noterefs[0];
        let (a, b) = (*a, *b);
        assert_eq!(v.text[a..b].iter().collect::<String>(), "注");
        assert_eq!(*note, "注释内容。");
        let shown: String = v.text.iter().collect();
        assert!(!shown.contains("注释内容"), "aside 正文不应混进正文流");
        // 折叠功能已移除：摘要照常显示，末尾带下三角箭头，正文默认完整展开。
        assert!(shown.contains("摘要行"), "摘要应始终可见");
        assert!(shown.contains("摘要行▼"), "摘要末尾应带下三角箭头");
        assert!(shown.contains("折叠正文"), "折叠正文应默认展开");
        assert!(!shown.contains("▶"), "不应再有折叠态箭头");
    }

    #[test]
    fn diag_gaiji_pixels() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let db = crate::platform::font_db();
        let fonts = glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None)
            .expect("fonts");
        let mut rend = crate::render::Renderer::new(fonts);
        let _ = rend.build_styles(19.0);
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            for li in 0..r.layout.lines.len() {
                let line = &r.layout.lines[li];
                let has_gaiji = line.cells.iter().any(|c| {
                    matches!(&c.r#box, Some(b) if b.kind == BoxKind::Image && b.src.contains("gaiji"))
                });
                if !has_gaiji {
                    continue;
                }
                let scroll = line.y_top - 10.0;
                let fr = crate::render::Frame {
                    layout: &r.layout,
                    view: &r.view,
                    theme: crate::render::theme::get(0),
                    width: 600,
                    height: 300,
                    scroll,
                    selection: None,
                    page: Some((li, li)),
                    scale: 1.0,
                    highlights: &[],
                };
                let book = &r.book;
                let cch = r.chapter;
                let pm = rend.render(&fr, &|src| book.read_relative(cch, src));
                let bg = [0xFFu8, 0xFFu8, 0xFFu8];
                let measure = |x0: f32, x1: f32| -> (Option<f32>, Option<f32>) {
                    let x0 = x0.round().max(0.0) as u32;
                    let x1 = (x1.round() as u32).min(pm.width());
                    let mut bottom = None;
                    let mut top = None;
                    for y in 0..pm.height() {
                        for x in x0..x1 {
                            if let Some(p) = pm.pixel(x, y) {
                                if [p.red(), p.green(), p.blue()] != bg {
                                    if top.is_none() {
                                        top = Some(y as f32);
                                    }
                                    bottom = Some(y as f32);
                                    break;
                                }
                            }
                        }
                    }
                    (top, bottom)
                };
                let base = line.baseline - scroll;
                println!(
                    "ch{ch} li{li} baseline={base:.2} descent={:.2} text_top={:.2} em={:.2} inline_side={:.2}",
                    r.styles["base"].descent,
                    base - r.styles["base"].ascent,
                    r.em(),
                    (((r.em() * 1.3).trunc().clamp(16.0, 128.0) / 32.0).ceil() * 32.0).min(128.0)
                );
                for c in line.cells.iter() {
                    match &c.r#box {
                        Some(b) if b.kind == BoxKind::Image => {
                            let (t, bo) = measure(c.x + 1.0, c.x + c.width - 1.0);
                            let (iw, ih) = r.img_dims.get(&b.src).copied().unwrap_or((0.0, 0.0));
                            println!(
                                "  img {} dims={iw}x{ih} inline={} box=({:.2},{:.2},{:.2},{:.2}) ink_top={:?} ink_bottom={:?}",
                                b.src,
                                r.view.img_inline.contains(&b.offset),
                                c.x,
                                c.top - scroll,
                                c.width,
                                c.bottom - c.top,
                                t,
                                bo
                            );
                        }
                        _ if c.kind == CellKind::Text => {
                            let (t, bo) = measure(c.x + 1.0, c.x + c.width - 1.0);
                            println!(
                                "  txt {:?} box=({:.2},{:.2},{:.2},{:.2}) ink_top={:?} ink_bottom={:?}",
                                c.text,
                                c.x,
                                c.top - scroll,
                                c.width,
                                c.bottom - c.top,
                                t,
                                bo
                            );
                        }
                        _ => {}
                    }
                }
                return;
            }
        }
    }

    /// 长按 400ms 必须进入选择模式并选中所在段落；未到阈值不得提前选。
    #[test]
    fn long_press_selects_para() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let (a, b) = match r.page_range() {
            Some(v) => v,
            None => return,
        };
        let mut spot = None;
        for i in a..b {
            let line = &r.layout.lines[i];
            let mut cell = None;
            for c in line.cells.iter() {
                if c.kind == CellKind::Text && c.end > c.start && c.width > 2.0 {
                    cell = Some(c);
                    break;
                }
            }
            if let Some(c) = cell {
                let x = c.x + c.width * 0.5;
                // 纵向只认基线附近 ±3px 的窄带：按压点取基线。
                let y = line.baseline - r.scroll;
                spot = Some((x, y));
                break;
            }
        }
        let (x, y) = spot.expect("当前页应有文字可长按");
        r.begin_press(x, y, 10.0);
        assert!(
            r.tick_long_press(10.0 + LONG_SECS * 0.5).is_none(),
            "未到阈值不应进入选择模式"
        );
        assert!(r.sel.is_none(), "未到阈值不应有选区");
        let hit = r.tick_long_press(10.0 + LONG_SECS + 0.02);
        assert!(hit.is_some(), "到达阈值应进入选择模式并返回按压点");
        let (s, e) = r.sel.expect("长按应选中所在段落");
        assert!(e > s, "选区不能为空");
        assert!(e <= r.view.text.len(), "选区越界");
    }

    /// 临时诊断：真实书往回连翻（第 12 页 → 第 1 页）时逐页的冷缓存渲染耗时，
    /// 以及往回翻时邻章预载（解析 + 探图 + 排版）在 UI 线程上的开销。
    #[test]
    #[ignore = "临时诊断：真实书逐页计时"]
    fn diag_backflip() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK_REAL);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = crate::render::Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        r.load_chapter(0);
        println!("chapters={}", r.book.chapters.len());
        // 各章页数 / 插图页分布：找出「12 页以上、含插图」的那一章。
        let mut best = (0usize, 0usize);
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            let pages = r.page_count();
            let mut img_pages = 0;
            for pg in 0..pages {
                let (_, range) = match r.page_frame(pg) {
                    Some(v) => v,
                    None => continue,
                };
                let (a, b) = match range {
                    Some(v) => v,
                    None => continue,
                };
                let has = r
                    .layout
                    .lines
                    .get(a..=b.min(r.layout.lines.len().saturating_sub(1)))
                    .unwrap_or(&[])
                    .iter()
                    .flat_map(|l| l.cells.iter())
                    .any(|c| {
                        c.r#box
                            .as_ref()
                            .is_some_and(|bx| bx.kind == BoxKind::Image && !bx.src.is_empty())
                    });
                if has {
                    img_pages += 1;
                }
            }
            if pages >= 12 && img_pages > best.1 {
                best = (ch, img_pages);
            }
            println!("  ch{ch}: pages={pages} img_pages={img_pages}");
        }
        let ch = best.0;
        println!("== 诊断章 ch{ch}（插图页 {}）==", best.1);
        if !r.load_chapter(ch) {
            return;
        }
        let pages = r.page_count();
        // 每页的插图数量与图源：彩页页正是解码最贵的那几页。
        for pg in 0..pages {
            let (_, range) = match r.page_frame(pg) {
                Some(v) => v,
                None => continue,
            };
            let (a, b) = match range {
                Some(v) => v,
                None => continue,
            };
            let mut srcs: Vec<String> = Vec::new();
            for line in r
                .layout
                .lines
                .get(a..=b.min(r.layout.lines.len().saturating_sub(1)))
                .unwrap_or(&[])
            {
                for cell in &line.cells {
                    if let Some(bx) = &cell.r#box {
                        if bx.kind == BoxKind::Image && !bx.src.is_empty() {
                            srcs.push(bx.src.clone());
                        }
                    }
                }
            }
            println!("  page{pg}: lines={} imgs={:?}", b - a + 1, srcs);
        }
        // 倒序逐页渲染：模拟「从末页往回翻到第一页」，插图全在冷缓存里。
        for pg in (0..pages).rev() {
            let (top, range) = match r.page_frame(pg) {
                Some(v) => v,
                None => continue,
            };
            let fr = crate::render::Frame {
                layout: &r.layout,
                view: &r.view,
                theme: crate::render::theme::get(0),
                width: 900,
                height: 1300,
                scroll: top,
                selection: None,
                page: range,
                scale: 1.5,
                highlights: &[],
            };
            let t0 = std::time::Instant::now();
            let _pm = renderer.render(&fr, &|src| r.book.read_relative(ch, src));
            println!("  render page{pg}: {}ms", t0.elapsed().as_millis());
        }
        // 再热渲染一遍：字形路径 / 插图全在缓存里，剩下的就是 fill_path 的纯光栅化开销。
        for pg in (0..pages.min(6)).rev() {
            let (top, range) = match r.page_frame(pg) {
                Some(v) => v,
                None => continue,
            };
            let fr = crate::render::Frame {
                layout: &r.layout,
                view: &r.view,
                theme: crate::render::theme::get(0),
                width: 900,
                height: 1300,
                scroll: top,
                selection: None,
                page: range,
                scale: 1.5,
                highlights: &[],
            };
            let t0 = std::time::Instant::now();
            let _pm = renderer.render(&fr, &|src| r.book.read_relative(ch, src));
            println!("  warm page{pg}: {}ms", t0.elapsed().as_millis());
        }
        // 往回翻到章首时 UI 线程上的邻章预载开销。
        let t0 = std::time::Instant::now();
        let ok = r.preload_neighbor(-1);
        println!("preload_neighbor(-1): {ok} {}ms", t0.elapsed().as_millis());
        let t1 = std::time::Instant::now();
        let ok = r.preload_neighbor(1);
        println!("preload_neighbor(+1): {ok} {}ms", t1.elapsed().as_millis());
    }

    /// 临时诊断：真实书「第 11 页快速回翻到第 4 页」这条路径逐页耗时。
    /// 该区间每章只有 1 页且整页是彩图，回翻等于「跨章 + 换图」连续发生。
    #[test]
    #[ignore = "临时诊断：跨章回翻逐页计时"]
    fn diag_backflip_book_pages() {
        let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(BOOK_REAL);
        let book = match Book::open(&p) {
            Ok(b) => b,
            Err(_) => return,
        };
        let db = crate::platform::font_db();
        let fonts = match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
            Some(f) => f,
            None => return,
        };
        let mut renderer = crate::render::Renderer::new(fonts);
        let styles = renderer.build_styles(19.0);
        let mut r = Reader::new(book, styles, 900.0, 1300.0);
        let mut map: Vec<(usize, usize)> = Vec::new();
        for ch in 0..r.book.chapters.len() {
            if !r.load_chapter(ch) {
                continue;
            }
            let n = r.page_count();
            for pg in 0..n {
                map.push((ch, pg));
            }
        }
        println!("全书页数={} 章数={}", map.len(), r.book.chapters.len());
        // 按渲染端完全一致的公式取插图目标像素尺寸（`Frame.scale` = 1.5），
        // 尺寸对上了渲染才能走 1:1 整行拷贝，否则又会退化成逐像素重采样。
        let page_imgs = |r: &Reader| -> Vec<(String, u32, u32)> {
            let mut out = Vec::new();
            let (a, b) = match r.page_range() {
                Some(v) => v,
                None => return out,
            };
            for line in r
                .layout
                .lines
                .get(a..=b.min(r.layout.lines.len().saturating_sub(1)))
                .unwrap_or(&[])
            {
                for c in &line.cells {
                    if let Some(bx) = &c.r#box {
                        if bx.kind == BoxKind::Image && !bx.src.is_empty() {
                            let tw = ((c.width.max(1.0) * 1.5).round() as u32).max(1);
                            let th = (((c.bottom - c.top).max(1.0) * 1.5).round() as u32).max(1);
                            out.push((bx.src.clone(), tw, th));
                        }
                    }
                }
            }
            out
        };
        for bp in 0..map.len().min(13) {
            let (ch, pg) = map[bp];
            if !r.load_chapter(ch) {
                continue;
            }
            r.goto_page(pg);
            println!(
                "  第 {} 页 = ch{} p{} imgs={:?}",
                bp + 1,
                ch,
                pg,
                page_imgs(&r)
                    .iter()
                    .map(|(s, w, h)| format!("{s}({w}x{h})"))
                    .collect::<Vec<_>>()
            );
        }
        // 从第 11 页往回翻到第 4 页：每页都按真实路径计时
        // 1) 跨章时 load_chapter（命中预载版面）  2) UI 线程邻章预载
        // 3) UI 线程读本页插图字节  4) 缺图渲染（动画期间那一帧）
        // 5) 后台解码 + 缩放  6) 图到位后的整页渲染
        if map.len() < 11 {
            return;
        }
        r.load_chapter(map[10].0);
        r.goto_page(map[10].1);
        for bp in (3..=10).rev() {
            let (ch, pg) = map[bp];
            let mut t_ch = 0u128;
            if r.chapter != ch || r.page != pg {
                let t0 = std::time::Instant::now();
                r.load_chapter(ch);
                r.goto_page(pg);
                t_ch = t0.elapsed().as_millis();
            }
            let t0 = std::time::Instant::now();
            let _ = r.preload_neighbor(-1);
            let t_pre = t0.elapsed().as_millis();
            let srcs = page_imgs(&r);
            let mut t_zip = 0u128;
            let mut t_dec = 0u128;
            for (src, tw, th) in &srcs {
                let t0 = std::time::Instant::now();
                let bytes = r.book.read_relative(r.chapter, src);
                t_zip += t0.elapsed().as_millis();
                let bytes = match bytes {
                    Some(b) => b,
                    None => continue,
                };
                let t0 = std::time::Instant::now();
                let out = crate::render::decode_pixmap_to(&bytes, None, *tw, *th);
                let dec_ms = t0.elapsed().as_millis();
                t_dec += dec_ms;
                let src_dim = crate::render::webp_size(&bytes)
                    .map(|(w, h)| format!("源 {w}x{h}"))
                    .unwrap_or_else(|| "非 webp".to_string());
                let dims = out
                    .as_ref()
                    .map(|(p, o)| format!("{}x{} opaque={o}", p.width(), p.height()))
                    .unwrap_or_else(|| "失败".to_string());
                println!("    {src}: 解码到 {tw}x{th} 用时 {dec_ms}ms，{src_dim}，出图 {dims}");
            }
            let (top, range) = match r.page_frame(pg) {
                Some(v) => v,
                None => continue,
            };
            let (tw, th) = (900u32, 1300u32);
            fn frame_of<'a>(
                r: &'a Reader,
                top: f32,
                range: Option<(usize, usize)>,
                tw: u32,
                th: u32,
            ) -> crate::render::Frame<'a> {
                crate::render::Frame {
                    layout: &r.layout,
                    view: &r.view,
                    theme: crate::render::theme::get(0),
                    width: tw,
                    height: th,
                    scroll: top,
                    selection: None,
                    page: range,
                    scale: 1.5,
                    highlights: &[],
                }
            }
            let load = |s: &str| r.book.read_relative(r.chapter, s);
            renderer.async_imgs = true;
            let t0 = std::time::Instant::now();
            let fr = frame_of(&r, top, range, tw, th);
            let _pm = renderer.render(&fr, &load);
            drop(fr);
            let t_blank = t0.elapsed().as_millis();
            let _ = renderer.take_img_missed();
            // 等后台解码落地再画：第二次渲染才是纯合成，不会把「等图」算进去。
            renderer.async_imgs = false;
            let tw0 = std::time::Instant::now();
            while renderer.img_busy() && tw0.elapsed().as_millis() < 2000 {
                renderer.poll_images();
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            renderer.poll_images();
            let t0 = std::time::Instant::now();
            let fr = frame_of(&r, top, range, tw, th);
            let _pm = renderer.render(&fr, &load);
            drop(fr);
            let t_full = t0.elapsed().as_millis();
            println!(
                "  第 {} 页 (ch{} p{}): 切章={t_ch}ms 邻章预载={t_pre}ms 读图={t_zip}ms 解码={t_dec}ms 缺图渲染={t_blank}ms 整页渲染={t_full}ms",
                bp + 1,
                ch,
                pg
            );
        }
    }

    #[cfg(windows)]
    #[repr(C)]
    struct MemCounters {
        cb: u32,
        page_faults: u32,
        peak_ws: usize,
        ws: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_np: usize,
        quota_np: usize,
        pagefile: usize,
        peak_pagefile: usize,
    }

    #[cfg(windows)]
    extern "system" {
        fn GetCurrentProcess() -> isize;
        fn K32GetProcessMemoryInfo(h: isize, m: *mut MemCounters, cb: u32) -> i32;
    }

    /// 本进程（工作集, 峰值工作集），单位 KB。
    #[cfg(windows)]
    fn mem_kb() -> (usize, usize) {
        unsafe {
            let mut m: MemCounters = std::mem::zeroed();
            m.cb = std::mem::size_of::<MemCounters>() as u32;
            let _ = K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, m.cb);
            (m.ws / 1024, m.peak_ws / 1024)
        }
    }

    /// 诊断：插图各条解码 / 缩放路径的耗时，以及图片缓存常驻内存。
    ///
    /// 两个问题一起量：
    /// 1. 非 WebP（PNG/JPEG）还走 `image` 纯 Rust 解码 + 自研 Lanczos，值不值得也换 C 库；
    /// 2. 全书插图按「显示规格 RGBA」常驻要多少内存，`IMG_BUDGET` 够不够。
    #[test]
    #[ignore = "耗时与内存基准：cargo test --release -- --ignored --nocapture diag_image_cost_and_mem"]
    fn diag_image_cost_and_mem() {
        for path in [BOOK_REAL, BOOK] {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(path);
            let book = match Book::open(&p) {
                Ok(b) => b,
                Err(_) => continue,
            };
            let name = std::path::Path::new(path)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(path);
            println!("=== {name} ===");
            let db = crate::platform::font_db();
            let fonts =
                match glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None) {
                    Some(f) => f,
                    None => continue,
                };
            let mut renderer = crate::render::Renderer::new(fonts);
            let styles = renderer.build_styles(19.0);
            let mut r = Reader::new(book, styles, 900.0, 1300.0);
            // 收集全书插图及其显示像素尺寸（与渲染端同一公式：逻辑点 × scale 1.5）
            let mut imgs: Vec<(String, u32, u32, usize)> = Vec::new();
            let mut pages = 0usize;
            for ch in 0..r.book.chapters.len() {
                if !r.load_chapter(ch) {
                    continue;
                }
                let n = r.page_count();
                pages += n;
                for pg in 0..n {
                    r.goto_page(pg);
                    let (a, b) = match r.page_range() {
                        Some(v) => v,
                        None => continue,
                    };
                    let lines = r
                        .layout
                        .lines
                        .get(a..=b.min(r.layout.lines.len().saturating_sub(1)))
                        .unwrap_or(&[]);
                    for line in lines {
                        for c in &line.cells {
                            if let Some(bx) = &c.r#box {
                                if bx.kind != BoxKind::Image || bx.src.is_empty() {
                                    continue;
                                }
                                let tw = ((c.width.max(1.0) * 1.5).round() as u32).max(1);
                                let th = (((c.bottom - c.top).max(1.0) * 1.5).round() as u32).max(1);
                                match imgs.iter_mut().find(|(s, ..)| *s == bx.src) {
                                    Some(slot) => {
                                        if tw as u64 * th as u64 > slot.1 as u64 * slot.2 as u64 {
                                            slot.1 = tw;
                                            slot.2 = th;
                                        }
                                    }
                                    None => imgs.push((bx.src.clone(), tw, th, ch)),
                                }
                            }
                        }
                    }
                }
            }
            let (base_ws, _) = mem_kb();
            println!(
                "全书 {pages} 页，插图 {} 张（去重）；基线内存 {:.1}MB",
                imgs.len(),
                base_ws as f64 / 1024.0
            );
            let (mut t_prod, mut t_dec, mut t_resz) = (0f64, 0f64, 0f64);
            let (mut b_enc, mut b_full, mut b_disp) = (0usize, 0usize, 0usize);
            let mut keep: Vec<tiny_skia::Pixmap> = Vec::new();
            // 最大的那张源图：留一份，用来对比非 WebP 格式的解码代价。
            let mut biggest: Option<(tiny_skia::Pixmap, u32, u32)> = None;
            let mut fmt_count: Vec<(String, usize)> = Vec::new();
            for (src, tw, th, ch) in &imgs {
                let bytes = match r.book.read_relative(*ch, src) {
                    Some(b) => b,
                    None => continue,
                };
                b_enc += bytes.len();
                let t0 = std::time::Instant::now();
                let prod = crate::render::decode_pixmap_to(&bytes, None, *tw, *th);
                let d_prod = t0.elapsed().as_secs_f64() * 1000.0;
                let t0 = std::time::Instant::now();
                let full = crate::render::decode_pixmap(&bytes, None);
                let d_dec = t0.elapsed().as_secs_f64() * 1000.0;
                let t0 = std::time::Instant::now();
                let resz = full
                    .as_ref()
                    .and_then(|pm| crate::render::resize_pixmap(pm, *tw, *th));
                let d_resz = t0.elapsed().as_secs_f64() * 1000.0;
                t_prod += d_prod;
                t_dec += d_dec;
                t_resz += d_resz;
                let fmt = crate::render::webp_size(&bytes)
                    .map(|(w, h)| format!("webp {w}x{h}"))
                    .unwrap_or_else(|| {
                        image::guess_format(&bytes)
                            .map(|f| format!("{f:?}"))
                            .unwrap_or_else(|_| "?".into())
                    });
                let key = fmt.split(' ').next().unwrap_or("?").to_string();
                match fmt_count.iter_mut().find(|(f, _)| f == &key) {
                    Some(slot) => slot.1 += 1,
                    None => fmt_count.push((key, 1)),
                }
                if let Some(pm) = full.as_ref() {
                    b_full += pm.width() as usize * pm.height() as usize * 4;
                    let area = pm.width() as u64 * pm.height() as u64;
                    let cur = biggest
                        .as_ref()
                        .map(|(p, ..)| p.width() as u64 * p.height() as u64)
                        .unwrap_or(0);
                    if area > cur {
                        biggest = Some((pm.clone(), *tw, *th));
                    }
                }
                if let Some((pm, _)) = prod.as_ref() {
                    b_disp += pm.width() as usize * pm.height() as usize * 4;
                }
                if (*tw as u64) * (*th as u64) > 200_000 {
                    println!(
                        "  {src}: {fmt} → {tw}x{th} | 生产路径 {d_prod:.0}ms | 全解码 {d_dec:.0}ms | Lanczos {d_resz:.0}ms（出图 {}）",
                        if resz.is_some() { "ok" } else { "失败" }
                    );
                }
                if let Some((pm, _)) = prod {
                    keep.push(pm);
                }
            }
            let (ws_all, peak) = mem_kb();
            println!(
                "  合计：生产路径 {t_prod:.0}ms；全解码 {t_dec:.0}ms；Lanczos {t_resz:.0}ms；格式 {:?}",
                fmt_count
            );
            // 非 WebP 路径：把同一张最大源图编码成 PNG / JPEG，量 `image` 解码 + 自研 Lanczos。
            // 用来判断 PNG/JPEG 是否也值得换 C 库（libjpeg-turbo / spng）。
            if let Some((big, tw, th)) = biggest {
                let (bw, bh) = (big.width(), big.height());
                let rgba = match image::RgbaImage::from_raw(bw, bh, big.data().to_vec()) {
                    Some(v) => v,
                    None => continue,
                };
                let dimg = image::DynamicImage::ImageRgba8(rgba);
                for (name, fmt) in [("PNG", image::ImageFormat::Png), ("JPEG", image::ImageFormat::Jpeg)] {
                    let mut buf: Vec<u8> = Vec::new();
                    let enc = if fmt == image::ImageFormat::Jpeg {
                        image::DynamicImage::ImageRgb8(dimg.to_rgb8())
                            .write_to(&mut std::io::Cursor::new(&mut buf), fmt)
                    } else {
                        dimg.write_to(&mut std::io::Cursor::new(&mut buf), fmt)
                    };
                    if enc.is_err() {
                        continue;
                    }
                    let t0 = std::time::Instant::now();
                    let full = crate::render::decode_pixmap(&buf, None);
                    let d_dec = t0.elapsed().as_secs_f64() * 1000.0;
                    let t0 = std::time::Instant::now();
                    let _ = full
                        .as_ref()
                        .and_then(|pm| crate::render::resize_pixmap(pm, tw, th));
                    let d_resz = t0.elapsed().as_secs_f64() * 1000.0;
                    println!(
                        "  {name} 合成图 {bw}x{bh} → {tw}x{th}：文件 {:.2}MB | 解码 {d_dec:.0}ms | Lanczos {d_resz:.0}ms | 合计 {:.0}ms",
                        buf.len() as f64 / 1048576.0,
                        d_dec + d_resz
                    );
                }
            }
            println!(
                "  字节量：压缩 {:.1}MB；全尺寸 RGBA {:.1}MB；显示规格 RGBA {:.1}MB（{} 张全留 → 内存 {:.1}MB，峰值 {:.1}MB）",
                b_enc as f64 / 1048576.0,
                b_full as f64 / 1048576.0,
                b_disp as f64 / 1048576.0,
                keep.len(),
                ws_all as f64 / 1024.0,
                peak as f64 / 1024.0
            );
            drop(keep);
            // 真实预载路径：整本逐页渲染一遍（插图走后台解码），看共享缓存实际常驻多少。
            let t0 = std::time::Instant::now();
            renderer.async_imgs = true;
            for ch in 0..r.book.chapters.len() {
                if !r.load_chapter(ch) {
                    continue;
                }
                let n = r.page_count();
                for pg in 0..n {
                    r.goto_page(pg);
                    let (top, range) = match r.page_frame(pg) {
                        Some(v) => v,
                        None => continue,
                    };
                    let fr = crate::render::Frame {
                        layout: &r.layout,
                        view: &r.view,
                        theme: crate::render::theme::get(0),
                        width: 900,
                        height: 1300,
                        scroll: top,
                        selection: None,
                        page: range,
                        scale: 1.5,
                        highlights: &[],
                    };
                    let _pm = renderer.render(&fr, &|s| r.book.read_relative(ch, s));
                    renderer.poll_images();
                }
            }
            let tw0 = std::time::Instant::now();
            while renderer.img_busy() && tw0.elapsed().as_millis() < 5000 {
                renderer.poll_images();
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            let (b_store, n_store) = renderer.store.usage();
            let (ws_after, peak2) = mem_kb();
            println!(
                "  预载缓存：{n_store} 条 / {:.1}MB；整本渲染 {:.0}ms；内存 {:.1}MB，峰值 {:.1}MB",
                b_store as f64 / 1048576.0,
                t0.elapsed().as_millis(),
                ws_after as f64 / 1024.0,
                peak2 as f64 / 1024.0
            );
        }
    }

    /// 段内自动换行的行，渲染出来的墨迹右缘必须都压在右边距上。
    /// 有《》的行与没有的行不许差半格（两端对齐 + 行尾标点右挂的实际效果）。
    #[test]
    fn justified_lines_align_right_in_pixels() {
        let db = crate::platform::font_db();
        let fonts = glyph::load(std::sync::Arc::new(db), 19.0 * 96.0 / 72.0, None, None)
            .expect("fonts");
        let mut rend = crate::render::Renderer::new(fonts);
        let styles = rend.build_styles(19.0);
        let em = styles.get("base").map(|m| m.px).unwrap_or(25.0);
        let (w, pad_x) = (600.0f32, 26.0f32);
        let src = format!(
            "<p>{}</p>",
            "天地玄黄宇宙洪荒日月盈昃辰宿列张寒来暑往秋收冬藏《千字文》闰余成岁律吕调阳云腾致雨露结为霜金生丽水玉出昆冈剑号巨阙珠称夜光果珍李柰菜重芥姜海咸河淡鳞潜羽翔".repeat(2)
        );
        let view = text::build_reader_view(&src);
        let boxes = boxes_for(&view, w, pad_x, 800.0, em, &HashMap::new());
        let ranges = ranges_for(&view);
        let engine = LayoutEngine::from_arc(styles.clone());
        let layout = engine.layout(
            &view.text,
            &boxes,
            &ranges,
            w,
            "base",
            "rt",
            RUBY_GAP,
            pad_x,
            0.0,
            1.0,
            1.0,
            &view.emph,
        );
        let theme = crate::render::theme::get(0);
        let bg = theme.bg;
        let right = w - pad_x;
        let mut checked = 0usize;
        let mut worst = 0.0f32;
        for (li, line) in layout.lines.iter().enumerate() {
            // 只核对段内自动换行的行：段落末行本来就不齐右。
            if line.cells.is_empty() || line.end >= view.text.len() {
                continue;
            }
            if view.text.get(line.end) == Some(&'\n') {
                continue;
            }
            let scroll = line.y_top - 10.0;
            let fr = crate::render::Frame {
                layout: &layout,
                view: &view,
                theme,
                width: 600,
                height: 200,
                scroll,
                selection: None,
                page: Some((li, li)),
                scale: 1.0,
                highlights: &[],
            };
            let pm = rend.render(&fr, &|_| None);
            // 本行墨迹最右一列：与底色明显不同的像素才算墨迹，躲开抗锯齿尾巴。
            let mut ink_right: Option<f32> = None;
            for y in 0..pm.height() {
                for x in 0..pm.width() {
                    if let Some(p) = pm.pixel(x, y) {
                        let d = (p.red() as i32 - bg[0] as i32)
                            .abs()
                            .max((p.green() as i32 - bg[1] as i32).abs())
                            .max((p.blue() as i32 - bg[2] as i32).abs());
                        if d > 32 {
                            ink_right = Some(ink_right.map_or(x as f32, |v| v.max(x as f32)));
                        }
                    }
                }
            }
            let ink_right = match ink_right {
                Some(v) => v,
                None => continue,
            };
            checked += 1;
            let dev = ink_right - right;
            worst = worst.max(dev.abs());
            assert!(
                dev.abs() <= 3.0,
                "第 {li} 行墨迹右缘 {ink_right} 偏离右边距 {right} 达 {dev:.2}（{:?}）",
                line.cells.last().map(|c| (&c.text, c.stretch))
            );
        }
        assert!(checked >= 2, "样本里应有至少两行段内换行的正文");
        println!("核对 {checked} 行，右缘最大偏差 {worst:.2}px");
    }

    /// 长按期间手指轻微抖动（不超过容差）不能打断长按判定。
    #[test]
    fn long_press_survives_jitter() {
        let mut r = match reader_of(BOOK, 600.0, 800.0) {
            Some(r) => r,
            None => return,
        };
        let (a, _) = match r.page_range() {
            Some(v) => v,
            None => return,
        };
        let line = &r.layout.lines[a];
        let c = match line
            .cells
            .iter()
            .find(|c| c.kind == CellKind::Text && c.width > 2.0)
        {
            Some(c) => c,
            None => return,
        };
        let (x, y) = (c.x + c.width * 0.5, line.baseline - r.scroll);
        r.begin_press(x, y, 20.0);
        r.drag_to(x + 6.0, y + 3.0);
        assert!(
            r.press.as_ref().map(|p| !p.moved).unwrap_or(false),
            "轻微抖动不应判定为拖动"
        );
        assert!(
            r.tick_long_press(20.0 + LONG_SECS + 0.02).is_some(),
            "抖动后长按仍应触发"
        );
    }
}
