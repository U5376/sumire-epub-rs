//! 字体加载（fontdb）与字形 outline（ab_glyph → tiny-skia Path）。
//!
//! 字形查找与参考实现（Tk 的逐字字体回退）同口径：正文字体缺字时按候选表
//! 逐个尝试系统字体（CJK 扩展 / 符号字体优先），命中后缓存，偏僻字也能显示。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ab_glyph::{Font, FontArc, FontRef, FontVec, OutlineCurve, ScaleFont};
use ab_glyph_rasterizer::{point, Rasterizer};
use tiny_skia::{Path, PathBuilder};

pub struct Fonts {
    pub cjk: FontArc,
    pub latin: Option<FontArc>,
    pub emoji: Option<FontArc>,
    pub cjk_bold: Option<FontArc>,
    pub latin_bold: Option<FontArc>,
    pub px: f32,
    fallback: Mutex<Fallback>,
    /// 字形覆盖率位图缓存（键见 `mask_at`）。
    ///
    /// 光栅化结果与颜色无关，同一字形在不同主题、不同颜色下共用一份；
    /// 缓存挂在共享的 `Fonts` 上，预载线程先画过的页在 UI 线程上直接命中。
    masks: Mutex<HashMap<MaskKey, Option<Arc<GlyphMask>>>>,
}

/// 字形位图缓存键：(物理 em 字号位模式, 字符, 粗体/斜体/亚像素档位)。
type MaskKey = (u32, char, u8);

/// 一个字形光栅化后的覆盖率位图（灰度 0~255，行优先）。
///
/// 直接贴覆盖率位图而不是把字形轮廓交给 tiny-skia 填充：tiny-skia 的抗锯齿
/// 填充开销按**路径包围盒**面积算（先算一整块 mask 再合成），一页上千字就是
/// 把整页面积反复算几十遍；覆盖率位图只按字形的墨迹范围算，且能缓存复用。
pub struct GlyphMask {
    pub w: u32,
    pub h: u32,
    /// 位图左上角相对字形原点（基线左端）的物理像素偏移。
    pub ox: i32,
    pub oy: i32,
    pub cov: Vec<u8>,
}

/// 光栅化一个字形到覆盖率位图。
///
/// `px` 是物理像素下的 em 尺寸（排版坐标 * 渲染倍率），`sub` 是横向亚像素
/// 偏移（0 / 0.25 / 0.5 / 0.75 像素），`italic` 走合成斜体（水平错切 0.18）。
fn rasterize_face(face: &FontArc, px: f32, ch: char, italic: bool, sub: f32) -> Option<GlyphMask> {
    let outline = face.outline(face.glyph_id(ch))?;
    rasterize_outline(&outline, face.units_per_em().unwrap_or(1000.0), px, italic, sub)
}

/// 光栅化一份字形轮廓（与具体字体来源无关，回退字体提取出来的轮廓同样走这里）。
fn rasterize_outline(
    outline: &ab_glyph::Outline,
    upem: f32,
    px: f32,
    italic: bool,
    sub: f32,
) -> Option<GlyphMask> {
    if outline.curves.is_empty() {
        return None;
    }
    let k = px / upem;
    let shear = if italic { -0.18 } else { 0.0 };
    // 字体单位 → 物理像素（y 翻到屏幕方向），再按合成斜体水平错切、加亚像素偏移。
    let tf = |p: &ab_glyph::Point| {
        let y = -p.y * k;
        point(p.x * k + shear * y + sub, y)
    };
    // 控制点包围盒包含整条曲线，按它取位图范围（略保守，但不会漏画）。
    let (mut minx, mut miny, mut maxx, mut maxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let mut grow = |p: ab_glyph_rasterizer::Point| {
        minx = minx.min(p.x);
        miny = miny.min(p.y);
        maxx = maxx.max(p.x);
        maxy = maxy.max(p.y);
    };
    for c in outline.curves.iter() {
        match c {
            OutlineCurve::Line(p0, p1) => {
                grow(tf(p0));
                grow(tf(p1));
            }
            OutlineCurve::Quad(p0, p1, p2) => {
                grow(tf(p0));
                grow(tf(p1));
                grow(tf(p2));
            }
            OutlineCurve::Cubic(p0, p1, p2, p3) => {
                grow(tf(p0));
                grow(tf(p1));
                grow(tf(p2));
                grow(tf(p3));
            }
        }
    }
    if !(minx <= maxx && miny <= maxy) {
        return None;
    }
    // 各向外扩 1 像素：抗锯齿的覆盖会溢出曲线包围盒半个像素。
    let ox = minx.floor() as i32 - 1;
    let oy = miny.floor() as i32 - 1;
    let w = (maxx.ceil() as i32 - ox + 1).max(1) as usize;
    let h = (maxy.ceil() as i32 - oy + 1).max(1) as usize;
    if w > 4096 || h > 4096 {
        return None;
    }
    let mut r = Rasterizer::new(w, h);
    let (dx, dy) = (ox as f32, oy as f32);
    let mv = |p: &ab_glyph::Point| {
        let q = tf(p);
        point(q.x - dx, q.y - dy)
    };
    for c in outline.curves.iter() {
        match c {
            OutlineCurve::Line(p0, p1) => r.draw_line(mv(p0), mv(p1)),
            OutlineCurve::Quad(p0, p1, p2) => r.draw_quad(mv(p0), mv(p1), mv(p2)),
            OutlineCurve::Cubic(p0, p1, p2, p3) => {
                r.draw_cubic(mv(p0), mv(p1), mv(p2), mv(p3))
            }
        }
    }
    let mut cov = vec![0u8; w * h];
    r.for_each_pixel(|i, a| {
        cov[i] = (a.min(1.0) * 255.0 + 0.5) as u8;
    });
    Some(GlyphMask {
        w: w as u32,
        h: h as u32,
        ox,
        oy,
        cov,
    })
}

/// 从系统字体里按需提取出来的单个字形。
///
/// 只留轮廓与字宽，不留字体文件：SimSun-ExtB 21MB、MS Gothic 8.6MB 这类大字体
/// 常常只为正文里一两个偏僻字出场，整份常驻比正文本身还贵。提取后同一字形在
/// 各字号、各亚像素档位间复用，渲染结果与整份加载完全一致。
struct SparseGlyph {
    upem: f32,
    /// 字体单位下的水平 advance。
    advance: f32,
    outline: Option<ab_glyph::Outline>,
}

impl SparseGlyph {
    fn advance_px(&self, px: f32) -> f32 {
        if self.upem > 0.0 {
            self.advance * px / self.upem
        } else {
            px
        }
    }
}

/// 回退状态：候选字体按优先级排列，命中过的字形按字符缓存（缺字结果同样缓存）。
struct Fallback {
    db: Arc<fontdb::Database>,
    ids: Vec<fontdb::ID>,
    cache: HashMap<char, Option<Arc<SparseGlyph>>>,
}

/// 一次字形挑选的结果：直接来自常驻字面，或来自回退字体的按需提取。
enum Pick {
    Face(FontArc),
    Sparse(Arc<SparseGlyph>),
}

const CJK_STACK: &[&str] = &[
    "Microsoft YaHei",
    "Microsoft YaHei UI",
    "SimSun",
    "宋体",
    "Noto Sans CJK SC",
    "Source Han Sans SC",
    "Yu Mincho",
    "Meiryo",
    "MS Gothic",
    "Segoe UI",
    "Arial",
];

const LATIN_STACK: &[&str] = &[
    "Cambria",
    "Georgia",
    "Times New Roman",
    "Segoe UI",
    "Arial",
    "Verdana",
];

const EMOJI_STACK: &[&str] = &[
    "Segoe UI Emoji",
    "Segoe UI Symbol",
    "Noto Color Emoji",
    "Noto Emoji",
    "Apple Color Emoji",
];

/// 缺字回退候选（按顺序尝试）：先 CJK 扩展/生僻字字体，再符号/数学字体，最后其余系统字体。
const FALLBACK_STACK: &[&str] = &[
    "SimSun-ExtB",
    "SimSun-ExtG",
    "MingLiU-ExtB",
    "MingLiU_HKSCS-ExtB",
    "PMingLiU-ExtB",
    "MingLiU",
    "PMingLiU",
    "MS Gothic",
    "MS Mincho",
    "MS UI Gothic",
    "Yu Gothic",
    "Yu Mincho",
    "Meiryo",
    "Meiryo UI",
    "KaiTi",
    "FangSong",
    "DFKai-SB",
    "BiauKai",
    "標楷體",
    "SimSun",
    "宋体",
    "Noto Sans CJK SC",
    "Noto Sans CJK TC",
    "Noto Sans CJK JP",
    "Noto Serif CJK SC",
    "Source Han Sans SC",
    "Source Han Serif SC",
    "Microsoft YaHei",
    "Hanazono Mincho",
    "BabelStone Han",
    "Segoe UI Symbol",
    "Segoe UI Historic",
    "Cambria Math",
    "Arial Unicode MS",
    "Symbol",
    "Segoe UI Emoji",
    "Noto Color Emoji",
    "Noto Emoji",
];

fn be_u16(b: &[u8], at: usize) -> Option<u16> {
    let v = b.get(at..at + 2)?;
    Some(u16::from_be_bytes([v[0], v[1]]))
}

fn be_u32(b: &[u8], at: usize) -> Option<u32> {
    let v = b.get(at..at + 4)?;
    Some(u32::from_be_bytes([v[0], v[1], v[2], v[3]]))
}

/// sfnt 表目录起点（TTC 集合按 face index 取偏移）。
fn sfnt_dir(data: &[u8], index: u32) -> Option<usize> {
    if !data.starts_with(b"ttcf") {
        return Some(0);
    }
    let n = be_u32(data, 8)? as usize;
    if index as usize >= n {
        return None;
    }
    Some(be_u32(data, 12 + index as usize * 4)? as usize)
}

/// 字体文件是否带矢量轮廓表（glyf / CFF / CFF2）。
///
/// 彩色位图字体（Noto Color Emoji 这类只有 CBDT/CBLC 的）没有任何轮廓，
/// ab_glyph 与 fontdue 都画不出字形，把十几 MB 的字体读进内存纯属白占。
///
/// 只读 sfnt 表目录（文件头 + 每表 16 字节记录），不做全文件扫描：系统里有
/// 20MB 级别的 CJK 扩展字体，全扫一遍会把整份字体都拉进工作集。
pub(crate) fn has_outline(data: &[u8], index: u32) -> bool {
    let Some(dir) = sfnt_dir(data, index) else {
        return false;
    };
    let Some(num) = be_u16(data, dir + 4) else {
        return false;
    };
    (0..num as usize).any(|i| {
        let at = dir + 12 + i * 16;
        match data.get(at..at + 4) {
            Some(t) => t == b"glyf" || t == b"CFF " || t == b"CFF2",
            None => false,
        }
    })
}

/// 共享的字体字节（通常是一份只读的 mmap），克隆只加引用计数。
pub(crate) type Blob = Arc<dyn AsRef<[u8]> + Send + Sync>;

/// 取字面的共享（mmap）字节：不把整份字体文件拷进堆。
///
/// 字体文件动辄十几 MB（微软雅黑 18MB、Segoe UI Emoji 10MB），整份拷贝
/// 进堆后正文渲染和界面字体各占一份；映射成只读共享数据后，堆里只留
/// 引用，工作集只按实际读到的页增长。
pub(crate) fn shared_blob(db: &fontdb::Database, id: fontdb::ID) -> Option<(Blob, u32)> {
    let face = db.face(id)?;
    if let fontdb::Source::SharedFile(_, data) = &face.source {
        return Some((data.clone(), face.index));
    }
    // 数据库是 `Arc` 共享的：在元数据副本上做映射（副本只含路径与名字，
    // 不含字体字节），返回的 Arc 与副本无关，可以长期持有。
    // SAFETY: 系统字体文件在运行期不会被改写，映射按只读使用。
    let mut tmp = db.clone();
    unsafe { tmp.make_shared_face_data(id) }
}

/// 自持有字节的字面：`FontRef` 借用的字节由同一个结构持有，
/// 所以 `FontArc` 克隆出去后字节仍然存活，不需要外部再管生命周期。
struct BlobFont {
    #[allow(dead_code)]
    blob: Blob,
    face: FontRef<'static>,
}

macro_rules! delegate {
    ($($fn:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(
            #[inline]
            fn $fn(&self, $($arg: $ty),*) -> $ret { self.face.$fn($($arg),*) }
        )*
    };
}

impl Font for BlobFont {
    fn units_per_em(&self) -> Option<f32> {
        self.face.units_per_em()
    }

    delegate! {
        ascent_unscaled() -> f32;
        descent_unscaled() -> f32;
        line_gap_unscaled() -> f32;
        glyph_id(c: char) -> ab_glyph::GlyphId;
        h_advance_unscaled(id: ab_glyph::GlyphId) -> f32;
        h_side_bearing_unscaled(id: ab_glyph::GlyphId) -> f32;
        v_advance_unscaled(id: ab_glyph::GlyphId) -> f32;
        v_side_bearing_unscaled(id: ab_glyph::GlyphId) -> f32;
        kern_unscaled(first: ab_glyph::GlyphId, second: ab_glyph::GlyphId) -> f32;
        outline(id: ab_glyph::GlyphId) -> Option<ab_glyph::Outline>;
        glyph_count() -> usize;
    }

    fn codepoint_ids(&self) -> ab_glyph::CodepointIdIter<'_> {
        self.face.codepoint_ids()
    }

    fn glyph_raster_image2(
        &self,
        id: ab_glyph::GlyphId,
        pixel_size: u16,
    ) -> Option<ab_glyph::v2::GlyphImage<'_>> {
        self.face.glyph_raster_image2(id, pixel_size)
    }
}

/// 用共享字节构造字面。
fn font_from_blob(blob: Blob, index: u32) -> Option<FontArc> {
    let bytes: &[u8] = blob.as_ref().as_ref();
    // SAFETY: 字节由返回的 `FontArc`（内部 `BlobFont`）持有，其存活期间
    // 映射不会释放、字节不会移动，因此延长到 'static 是安全的。
    let bytes: &'static [u8] = unsafe { std::mem::transmute(bytes) };
    let face = FontRef::try_from_slice_and_index(bytes, index).ok()?;
    Some(FontArc::new(BlobFont { blob, face }))
}

fn load_id(db: &fontdb::Database, id: fontdb::ID) -> Option<FontArc> {
    if let Some((blob, index)) = shared_blob(db, id) {
        if !has_outline(blob.as_ref().as_ref(), index) {
            return None;
        }
        if let Some(f) = font_from_blob(blob, index) {
            return Some(f);
        }
    }
    // 映射不可用时退回拷贝整份字体。
    let (data, index) = db.with_face_data(id, |data, index| {
        if !has_outline(data, index) {
            return None;
        }
        Some((data.to_vec(), index))
    })??;
    FontVec::try_from_vec_and_index(data, index).ok().map(FontArc::new)
}

/// 该字面是否自带 CJK 字形（借看原始字节判定，不拷贝字体文件）。
/// 界面用它判断「已选正文字体」是否还需要再挂一个 CJK 回退字体。
pub(crate) fn has_cjk(db: &fontdb::Database, id: fontdb::ID) -> bool {
    db.with_face_data(id, |data, index| {
        FontRef::try_from_slice_and_index(data, index)
            .map(|f| f.glyph_id('中').0 != 0 && f.glyph_id('あ').0 != 0)
            .unwrap_or(false)
    })
    .unwrap_or(false)
}

fn face_id(db: &fontdb::Database, family: &str) -> Option<fontdb::ID> {
    db.query(&fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..Default::default()
    })
}

/// 同一个字面只解析一份：正文字体、拉丁字体、粗体常常指向同一族的不同字面，
/// 分别加载会把同一份字体文件在内存里复制好几遍。
fn shared_face(
    db: &fontdb::Database,
    id: fontdb::ID,
    cache: &mut HashMap<fontdb::ID, FontArc>,
) -> Option<FontArc> {
    if let Some(f) = cache.get(&id) {
        return Some(f.clone());
    }
    let f = load_id(db, id)?;
    cache.insert(id, f.clone());
    Some(f)
}

/// 取同一字族下的粗体字面（没有粗体时返回 None，绘制端退回合成粗体）。
fn bold_of(db: &fontdb::Database, id: fontdb::ID) -> Option<fontdb::ID> {
    let family = db
        .face(id)
        .and_then(|f| f.families.first().map(|(n, _)| n.clone()))?;
    let bid = db.query(&fontdb::Query {
        families: &[fontdb::Family::Name(&family)],
        weight: fontdb::Weight::BOLD,
        ..Default::default()
    })?;
    if bid == id {
        return None;
    }
    Some(bid)
}

/// 候选字体排序：栈内字体按栈序在前，其余按系统扫描顺序在后。
fn candidate_ids(db: &fontdb::Database, skip: &[fontdb::ID]) -> Vec<fontdb::ID> {
    let mut v: Vec<(usize, usize, fontdb::ID)> = Vec::new();
    for (i, f) in db.faces().enumerate() {
        if skip.contains(&f.id) {
            continue;
        }
        let mut rank = FALLBACK_STACK.len();
        for (r, name) in FALLBACK_STACK.iter().enumerate() {
            if f.families
                .iter()
                .any(|(fam, _)| fam.eq_ignore_ascii_case(name))
            {
                rank = r;
                break;
            }
        }
        v.push((rank, i, f.id));
    }
    v.sort_by_key(|x| (x.0, x.1));
    v.into_iter().map(|x| x.2).collect()
}

pub fn load(
    db: Arc<fontdb::Database>,
    px: f32,
    cjk_family: Option<&str>,
    latin_family: Option<&str>,
) -> Option<Fonts> {
    // 正文 / 拉丁 / 粗体常指向同一族甚至同一字面（界面里选的是「微软雅黑」，
    // 拉丁栈也落到它），按字面 ID 共享一份解析结果，避免同族字体被解析多遍。
    let mut cache: HashMap<fontdb::ID, FontArc> = HashMap::new();
    let cjk_id = cjk_family
        .and_then(|f| face_id(&db, f))
        .or_else(|| CJK_STACK.iter().find_map(|f| face_id(&db, *f)))
        .or_else(|| db.faces().next().map(|f| f.id))?;
    let cjk = shared_face(&db, cjk_id, &mut cache)?;
    let latin_id = latin_family
        .and_then(|f| face_id(&db, f))
        .or_else(|| LATIN_STACK.iter().find_map(|f| face_id(&db, *f)));
    let latin = latin_id.and_then(|id| shared_face(&db, id, &mut cache));
    let emoji_id = EMOJI_STACK.iter().find_map(|f| face_id(&db, *f));
    let emoji = emoji_id.and_then(|id| shared_face(&db, id, &mut cache));
    let cjk_bold = bold_of(&db, cjk_id).and_then(|id| shared_face(&db, id, &mut cache));
    let latin_bold = latin_id
        .and_then(|id| bold_of(&db, id))
        .and_then(|id| shared_face(&db, id, &mut cache));
    let mut skip = vec![cjk_id];
    if let Some(id) = latin_id {
        skip.push(id);
    }
    if let Some(id) = emoji_id {
        skip.push(id);
    }
    // 用户指定了字体、且它自带汉字字形：只认这一款，不再挂回退栈。
    // 这是「指定该字体就只使用这个字体」的落点——回退栈里任何一款系统字体
    // 都会让版面出现两三种笔形混排，观感就不统一了。
    // 字体本身没有汉字字形时（用户塞了个拉丁字体）仍然保留回退，
    // 否则整页正文会变成空白豆腐块。
    let strict = cjk_family.is_some() && cjk.glyph_id('中').0 != 0;
    let ids = if strict {
        Vec::new()
    } else {
        candidate_ids(&db, &skip)
    };
    Some(Fonts {
        cjk,
        latin,
        emoji,
        cjk_bold,
        latin_bold,
        px,
        fallback: Mutex::new(Fallback {
            db,
            ids,
            cache: HashMap::new(),
        }),
        masks: Mutex::new(HashMap::new()),
    })
}

impl Fonts {
    /// 按是否粗体挑选字面：粗体优先用同族粗体字面（缺字时退回常规字面）。
    fn pick(&self, ch: char, bold: bool) -> Pick {
        let latin = if bold {
            self.latin_bold.as_ref().or(self.latin.as_ref())
        } else {
            self.latin.as_ref()
        };
        if let Some(latin) = latin {
            if (ch as u32) < 0x2000 && !is_cjk_punct(ch) {
                let id = latin.glyph_id(ch);
                if id.0 != 0 {
                    return Pick::Face(latin.clone());
                }
            }
        }
        let cjk = if bold {
            self.cjk_bold.as_ref().unwrap_or(&self.cjk)
        } else {
            &self.cjk
        };
        if cjk.glyph_id(ch).0 != 0 {
            return Pick::Face(cjk.clone());
        }
        if let Some(e) = &self.emoji {
            if e.glyph_id(ch).0 != 0 {
                return Pick::Face(e.clone());
            }
        }
        if !ch.is_control() && !is_zero_width_format(ch) {
            if let Some(g) = self.fallback_glyph(ch) {
                return Pick::Sparse(g);
            }
        }
        Pick::Face(cjk.clone())
    }

    /// 缺字时遍历候选系统字体，命中后只把该字形的轮廓与字宽提取出来缓存。
    ///
    /// 不把命中的字体整份读进内存：系统字体动辄十几 MB，而正文里的偏僻字
    /// 每个往往只出现一两次，整份加载的代价远高于按字形提取。
    fn fallback_glyph(&self, ch: char) -> Option<Arc<SparseGlyph>> {
        let mut fb = self.fallback.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = fb.cache.get(&ch) {
            return v.clone();
        }
        let mut found: Option<Arc<SparseGlyph>> = None;
        for &id in fb.ids.iter() {
            let hit = fb
                .db
                .with_face_data(id, |data, index| {
                    if !has_outline(data, index) {
                        return None;
                    }
                    let face = FontRef::try_from_slice_and_index(data, index).ok()?;
                    let gid = face.glyph_id(ch);
                    if gid.0 == 0 {
                        return None;
                    }
                    Some(Arc::new(SparseGlyph {
                        upem: face.units_per_em().unwrap_or(1000.0),
                        advance: face.h_advance_unscaled(gid),
                        outline: face.outline(gid),
                    }))
                })
                .flatten();
            if let Some(g) = hit {
                if crate::mem_heap_on() {
                    let fam = fb
                        .db
                        .face(id)
                        .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
                        .unwrap_or_default();
                    eprintln!("fallback-glyph: U+{:04X} <- {fam}（只提取字形，不常驻字体）", ch as u32);
                }
                found = Some(g);
                break;
            }
        }
        fb.cache.insert(ch, found.clone());
        found
    }

    pub fn advance_at(&self, px: f32, ch: char) -> f32 {
        match self.pick(ch, false) {
            Pick::Face(face) => {
                let scaled = face.as_scaled(em_scale(&face, px));
                scaled.h_advance(face.glyph_id(ch))
            }
            Pick::Sparse(g) => g.advance_px(px),
        }
    }

    /// 取字形覆盖率位图（`px` 为物理像素下的 em 尺寸，`sub` 为 0~3 的亚像素档位）。
    ///
    /// 字形按 1/4 像素量化横向位置：字距仍按真实 advance 累加（不逐字取整，
    /// 免得整行慢慢漂），贴图时只把量化后的偏移算进去。
    pub fn mask_at(&self, px: f32, ch: char, bold: bool, italic: bool, sub: u8) -> Option<Arc<GlyphMask>> {
        let key = (
            px.to_bits(),
            ch,
            (bold as u8) | ((italic as u8) << 1) | ((sub & 3) << 2),
        );
        {
            let g = self.masks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(v) = g.get(&key) {
                return v.clone();
            }
        }
        let m = {
            let sub_px = (sub & 3) as f32 * 0.25;
            match self.pick(ch, bold) {
                Pick::Face(face) => rasterize_face(&face, px, ch, italic, sub_px),
                Pick::Sparse(g) => g
                    .outline
                    .as_ref()
                    .and_then(|o| rasterize_outline(o, g.upem, px, italic, sub_px)),
            }
        }
        .map(Arc::new);
        let mut g = self.masks.lock().unwrap_or_else(|e| e.into_inner());
        // 位图按字形 × 字号 × 4 档亚像素缓存，单页工作集不过一两千条，整本也就几千条；
        // 真超限就整表清空——清空后重算一页的字形约 20ms，比重算每个字的淘汰顺序便宜。
        if g.len() > crate::budget::current().glyph_masks {
            g.clear();
        }
        g.insert(key, m.clone());
        m
    }

    pub fn outline_at(&self, px: f32, ch: char) -> Option<Path> {
        match self.pick(ch, false) {
            Pick::Face(face) => glyph_path(&face, px, ch),
            Pick::Sparse(g) => g
                .outline
                .as_ref()
                .and_then(|o| path_from_outline(o, g.upem, px)),
        }
    }

    pub fn ascent_at(&self, px: f32) -> f32 {
        let s = em_scale(&self.cjk, px);
        self.cjk.as_scaled(s).ascent()
    }

    /// 采样一组代表字形，返回该字号下字形的墨迹上缘 / 下缘（相对基线，均为正值）。
    ///
    /// 字身 ascent 比真实墨迹高出 20% 以上（字体为容纳符号/变音留的余量），
    /// 注音带按字身排会在注音与正文之间空出一大截；排版端用这里的实测值定位注音。
    pub fn ink_extents(&self, px: f32) -> (f32, f32) {
        const SAMPLE: &[char] = &['漢', 'あ', 'ゃ', 'ふ', 'A', 'ー', '。'];
        let mut asc = 0.0f32;
        let mut desc = 0.0f32;
        for &ch in SAMPLE {
            if let Some(p) = self.outline_at(px, ch) {
                let b = p.bounds();
                asc = asc.max(-b.top());
                desc = desc.max(b.bottom());
            }
        }
        (asc, desc)
    }

    pub fn descent_at(&self, px: f32) -> f32 {
        let s = em_scale(&self.cjk, px);
        self.cjk.as_scaled(s).descent()
    }

    pub fn line_gap_at(&self, px: f32) -> f32 {
        let s = em_scale(&self.cjk, px);
        self.cjk.as_scaled(s).line_gap()
    }
}

/// ab_glyph 的 `as_scaled(f32)` 以「字体总高（ascent-descent）」为像素尺度，
/// 这里换算成「em 尺寸 = px」对应的总高，保证字号口径与 Tk 的 `size=pt` 一致。
fn em_scale(face: &FontArc, px: f32) -> f32 {
    let upem = face.units_per_em().unwrap_or(0.0);
    let height = face.height_unscaled();
    if upem > 0.0 && height > 0.0 {
        px * height / upem
    } else {
        px
    }
}

fn is_cjk_punct(ch: char) -> bool {
    let o = ch as u32;
    (0x3000..=0x303F).contains(&o) || (0xFF00..=0xFFEF).contains(&o)
}

/// 零宽格式字符（ZWSP / 方向标记 / 零宽连字 / BOM 等）：没有字形，不必触发回退扫描。
fn is_zero_width_format(ch: char) -> bool {
    matches!(
        ch,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{FEFF}'
    )
}

/// 取字形轮廓，坐标以基线原点、y 轴向上翻转为屏幕方向。
/// `px` 是 em 尺寸（字形按 upem 缩放到 `px`），与 `advance_at` 的口径一致。
fn glyph_path(font: &FontArc, px: f32, ch: char) -> Option<Path> {
    let id = font.glyph_id(ch);
    let outline = font.outline(id)?;
    path_from_outline(&outline, font.units_per_em().unwrap_or(1000.0), px)
}

/// 把一份字形轮廓转成 tiny-skia 路径（回退字体提取出来的轮廓同样走这里）。
fn path_from_outline(outline: &ab_glyph::Outline, upem: f32, px: f32) -> Option<Path> {
    let k = px / upem;
    let mut b = PathBuilder::new();
    let mut started = false;
    let mut last: Option<(f32, f32)> = None;
    for c in outline.curves.iter() {
        match c {
            OutlineCurve::Line(p0, p1) => {
                if last != Some((p0.x, p0.y)) {
                    b.move_to(p0.x * k, -p0.y * k);
                    started = true;
                }
                b.line_to(p1.x * k, -p1.y * k);
                last = Some((p1.x, p1.y));
            }
            OutlineCurve::Quad(p0, p1, p2) => {
                if last != Some((p0.x, p0.y)) {
                    b.move_to(p0.x * k, -p0.y * k);
                    started = true;
                }
                b.quad_to(p1.x * k, -p1.y * k, p2.x * k, -p2.y * k);
                last = Some((p2.x, p2.y));
            }
            OutlineCurve::Cubic(p0, p1, p2, p3) => {
                if last != Some((p0.x, p0.y)) {
                    b.move_to(p0.x * k, -p0.y * k);
                    started = true;
                }
                b.cubic_to(
                    p1.x * k,
                    -p1.y * k,
                    p2.x * k,
                    -p2.y * k,
                    p3.x * k,
                    -p3.y * k,
                );
                last = Some((p3.x, p3.y));
            }
        }
    }
    if !started {
        return None;
    }
    b.finish()
}