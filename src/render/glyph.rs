//! 字体加载（fontdb）与字形 outline（ab_glyph → tiny-skia Path）。
//!
//! 字形查找与参考实现（Tk 的逐字字体回退）同口径：正文字体缺字时按候选表
//! 逐个尝试系统字体（CJK 扩展 / 符号字体优先），命中后缓存，偏僻字也能显示。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use ab_glyph::{Font, FontArc, FontRef, FontVec, OutlineCurve, ScaleFont};
use tiny_skia::{Path, PathBuilder};

pub struct Fonts {
    pub cjk: FontArc,
    pub latin: Option<FontArc>,
    pub emoji: Option<FontArc>,
    pub cjk_bold: Option<FontArc>,
    pub latin_bold: Option<FontArc>,
    pub px: f32,
    fallback: Mutex<Fallback>,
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

    pub fn outline_at(&self, px: f32, ch: char) -> Option<Path> {
        let face = self.face_for(ch);
        glyph_path(&face, px, ch)
    }

    /// 粗体字面的 outline（无同族粗体时返回 None，由绘制端做合成加粗）。
    pub fn outline_bold_at(&self, px: f32, ch: char) -> Option<Path> {
        let face = self.face_pick(ch, true);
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