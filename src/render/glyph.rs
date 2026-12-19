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
fn rasterize_mask(face: &FontArc, px: f32, ch: char, italic: bool, sub: f32) -> Option<GlyphMask> {
    let outline = face.outline(face.glyph_id(ch))?;
    if outline.curves.is_empty() {
        return None;
    }
    let upem = face.units_per_em().unwrap_or(1000.0);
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

/// 回退状态：候选字体按优先级排列，命中过的字体保留复用，缺字结果按字符缓存。
struct Fallback {
    db: Arc<fontdb::Database>,
    ids: Vec<fontdb::ID>,
    faces: Vec<FontArc>,
    cache: HashMap<char, Option<usize>>,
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

fn load_id(db: &fontdb::Database, id: fontdb::ID) -> Option<FontArc> {
    let (data, index) = db.with_face_data(id, |data, index| (data.to_vec(), index))?;
    FontVec::try_from_vec_and_index(data, index)
        .ok()
        .map(FontArc::new)
}

fn load_face(db: &fontdb::Database, family: &str) -> Option<(fontdb::ID, FontArc)> {
    let id = db.query(&fontdb::Query {
        families: &[fontdb::Family::Name(family)],
        ..Default::default()
    })?;
    load_id(db, id).map(|f| (id, f))
}

fn first_face(db: &fontdb::Database) -> Option<(fontdb::ID, FontArc)> {
    let id = db.faces().next()?.id;
    load_id(db, id).map(|f| (id, f))
}

/// 取同一字族下的粗体字面（没有粗体时返回 None，绘制端退回合成粗体）。
fn load_bold_of(db: &fontdb::Database, id: fontdb::ID) -> Option<FontArc> {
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
    load_id(db, bid)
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
    let cjk = cjk_family
        .and_then(|f| load_face(&db, f))
        .or_else(|| CJK_STACK.iter().find_map(|f| load_face(&db, *f)))
        .or_else(|| first_face(&db))?;
    let cjk_id = cjk.0;
    let cjk = cjk.1;
    let latin = latin_family
        .and_then(|f| load_face(&db, f))
        .or_else(|| LATIN_STACK.iter().find_map(|f| load_face(&db, *f)));
    let emoji = EMOJI_STACK.iter().find_map(|f| load_face(&db, *f));
    let cjk_bold = load_bold_of(&db, cjk_id);
    let latin_bold = latin.as_ref().and_then(|(id, _)| load_bold_of(&db, *id));
    let mut skip = vec![cjk_id];
    if let Some((id, _)) = &latin {
        skip.push(*id);
    }
    if let Some((id, _)) = &emoji {
        skip.push(*id);
    }
    let ids = candidate_ids(&db, &skip);
    Some(Fonts {
        cjk,
        latin: latin.map(|x| x.1),
        emoji: emoji.map(|x| x.1),
        cjk_bold,
        latin_bold,
        px,
        fallback: Mutex::new(Fallback {
            db,
            ids,
            faces: Vec::new(),
            cache: HashMap::new(),
        }),
        masks: Mutex::new(HashMap::new()),
    })
}

impl Fonts {
    fn face_for(&self, ch: char) -> FontArc {
        self.face_pick(ch, false)
    }

    /// 按是否粗体挑选字面：粗体优先用同族粗体字面（缺字时退回常规字面）。
    fn face_pick(&self, ch: char, bold: bool) -> FontArc {
        let latin = if bold {
            self.latin_bold.as_ref().or(self.latin.as_ref())
        } else {
            self.latin.as_ref()
        };
        if let Some(latin) = latin {
            if (ch as u32) < 0x2000 && !is_cjk_punct(ch) {
                let id = latin.glyph_id(ch);
                if id.0 != 0 {
                    return latin.clone();
                }
            }
        }
        let cjk = if bold {
            self.cjk_bold.as_ref().unwrap_or(&self.cjk)
        } else {
            &self.cjk
        };
        if cjk.glyph_id(ch).0 != 0 {
            return cjk.clone();
        }
        if let Some(e) = &self.emoji {
            if e.glyph_id(ch).0 != 0 {
                return e.clone();
            }
        }
        if !ch.is_control() && !is_zero_width_format(ch) {
            if let Some(f) = self.fallback_face(ch) {
                return f;
            }
        }
        cjk.clone()
    }

    /// 缺字时遍历候选系统字体（先用已命中字体，再按优先级加载剩余候选）。
    fn fallback_face(&self, ch: char) -> Option<FontArc> {
        let mut fb = self.fallback.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(v) = fb.cache.get(&ch) {
            return v.and_then(|i| fb.faces.get(i).cloned());
        }
        let mut found: Option<usize> = None;
        for i in 0..fb.faces.len() {
            if fb.faces[i].glyph_id(ch).0 != 0 {
                found = Some(i);
                break;
            }
        }
        if let Some(i) = found {
            let face = fb.faces[i].clone();
            fb.cache.insert(ch, Some(i));
            return Some(face);
        }
        let mut k = 0usize;
        while k < fb.ids.len() {
            let id = fb.ids[k];
            k += 1;
            let hit = fb.db.with_face_data(id, |data, index| {
                FontRef::try_from_slice_and_index(data, index)
                    .map(|f| f.glyph_id(ch).0 != 0)
                    .unwrap_or(false)
            });
            if hit == Some(true) {
                if let Some(face) = load_id(&fb.db, id) {
                    fb.faces.push(face.clone());
                    let idx = fb.faces.len() - 1;
                    fb.cache.insert(ch, Some(idx));
                    return Some(face);
                }
            }
        }
        fb.cache.insert(ch, None);
        None
    }

    pub fn advance_at(&self, px: f32, ch: char) -> f32 {
        let face = self.face_for(ch);
        let scaled = face.as_scaled(em_scale(&face, px));
        scaled.h_advance(face.glyph_id(ch))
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
        let m = rasterize_mask(
            &self.face_pick(ch, bold),
            px,
            ch,
            italic,
            (sub & 3) as f32 * 0.25,
        )
        .map(Arc::new);
        let mut g = self.masks.lock().unwrap_or_else(|e| e.into_inner());
        // 位图按字形 × 字号 × 4 档亚像素缓存，单页工作集不过一两千条，整本也就几千条；
        // 真超限就整表清空——清空后重算一页的字形约 20ms，比重算每个字的淘汰顺序便宜。
        if g.len() > 16384 {
            g.clear();
        }
        g.insert(key, m.clone());
        m
    }

    pub fn outline_at(&self, px: f32, ch: char) -> Option<Path> {
        let face = self.face_for(ch);
        glyph_path(&face, px, ch)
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
    let upem = font.units_per_em().unwrap_or(1000.0);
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